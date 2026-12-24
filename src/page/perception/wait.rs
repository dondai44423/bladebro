//! Document readiness and DOM quiet are observed in the isolated world.
//! Request completion wakes the waiter directly, without another CDP poll.

use std::time::Duration;
use tokio::time::{timeout_at, Instant};

use crate::cdp::CdpSession;
use crate::error::{BladeError, Result};
use crate::page::NetworkActivity;

const QUIET_MS: u64 = 110;

async fn wait_document(
    cdp: &CdpSession,
    timeout: Duration,
    quiet_ms: u64,
    watch_ms: u64,
) -> Result<bool> {
    let expr = format!(
        "{}({}, {quiet_ms}, {watch_ms})",
        include_str!("../js/wait_ready.js"),
        timeout.as_millis()
    );
    let response = cdp
        .eval_isolated_with_timeout(&expr, true, true, timeout + Duration::from_secs(3))
        .await?;
    match response.pointer("/result/value").and_then(|v| v.as_str()) {
        Some("ready") if quiet_ms == 0 => Ok(true),
        Some("settled") if quiet_ms != 0 => Ok(true),
        Some("timeout") => Ok(false),
        Some("partial") => Err(BladeError::Other(
            "DOM quiet unverified: more than 2000 document/shadow roots".into(),
        )),
        _ => Err(BladeError::Other(
            "page readiness unverified: browser did not return a document state".into(),
        )),
    }
}

pub async fn wait_for_load(cdp: &CdpSession, timeout: Duration) -> Result<()> {
    if !wait_document(cdp, timeout, 0, 0).await? {
        return Err(BladeError::Other(format!("load unverified: DOMContentLoaded not observed in {timeout:?}; inspect before retrying")));
    }
    Ok(())
}

pub(crate) async fn dom_quiet(cdp: &CdpSession, timeout: Duration) -> Result<bool> {
    wait_document(cdp, timeout, QUIET_MS, 0).await
}

pub async fn wait_for_settle(cdp: &CdpSession, timeout: Duration) -> Result<()> {
    if !dom_quiet(cdp, timeout).await? {
        return Err(BladeError::Other(format!(
            "DOM did not stay quiet for {QUIET_MS}ms within {timeout:?}"
        )));
    }
    Ok(())
}

pub async fn re_settle(cdp: &CdpSession) -> Result<()> {
    wait_for_settle(cdp, Duration::from_millis(700)).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SettleReport {
    pub settled: bool,
    pub net_plateaued: bool,
}

/// Automatic post-action waits are bounded. A continuous feed can still be
/// observed, but a time limit never establishes a successful explicit wait.
pub async fn wait_for_settle_with_network(
    cdp: &CdpSession,
    timeout: Duration,
    in_flight: Option<&NetworkActivity>,
) -> Result<bool> {
    Ok(wait_for_settle_adaptive(cdp, timeout, in_flight, false, 0)
        .await?
        .settled)
}

/// A pending script or data request can mount new content after the first
/// quiet window. Wait for the actual completion and observe its render.
/// Only background resources use the per-site plateau grace.
pub(crate) async fn wait_for_settle_adaptive(
    cdp: &CdpSession,
    timeout: Duration,
    in_flight: Option<&NetworkActivity>,
    chirpy: bool,
    watch_ms: u64,
) -> Result<SettleReport> {
    let deadline = Instant::now() + timeout;
    let Some(net) = in_flight else {
        return Ok(SettleReport {
            settled: wait_document(cdp, timeout, QUIET_MS, watch_ms).await?,
            net_plateaued: false,
        });
    };
    let mut rx = net.0.clone();
    let grace = Duration::from_millis(if chirpy { 110 } else { 280 });
    let incomplete = SettleReport {
        settled: false,
        net_plateaued: false,
    };
    loop {
        // Start the quiet window as soon as the final critical request
        // ends. Starting it earlier would require a second DOM scan.
        let before = loop {
            let state = *rx.borrow_and_update();
            if state.critical == 0 {
                break state;
            }
            match timeout_at(deadline, rx.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Err(BladeError::Closed),
                Err(_) => return Ok(incomplete),
            }
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || !wait_document(cdp, remaining, QUIET_MS, watch_ms).await? {
            return Ok(incomplete);
        }
        // An event may have arrived during the DOM probe. Recheck even if
        // one request finished and another took its place at the same count.
        let plateau = Instant::now() + grace;
        let completed = net.snapshot().completed;
        loop {
            let state = *rx.borrow_and_update();
            if state.uncertain {
                return Ok(incomplete);
            }
            if state.critical != 0
                || state.data_completed != before.data_completed
                || state.completed != completed
            {
                break;
            }
            if state.pending == 0 {
                return Ok(SettleReport {
                    settled: true,
                    net_plateaued: false,
                });
            }
            match timeout_at(plateau.min(deadline), rx.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Err(BladeError::Closed),
                Err(_) => {
                    if rx.has_changed().map_err(|_| BladeError::Closed)? {
                        break;
                    }
                    return Ok(SettleReport {
                        settled: false,
                        net_plateaued: plateau <= deadline,
                    });
                }
            }
        }
        if Instant::now() >= deadline {
            return Ok(incomplete);
        }
    }
}
