//! S4: Idle-hum — background mouse drift during agent think-time.
//!
//! A perfectly idle browser says "no human present." Real users fidget:
//! small mouse movements while reading, thinking, or deciding. The hum
//! thread dispatches occasional `mouseMoved` events during idle periods
//! (no action for >3s), generating the behavioral noise of presence.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::cdp::CdpSession;
use crate::stealth::biometrics::{log_normal, Rng};

/// Idle threshold in ms — start humming after this much inactivity.
const IDLE_THRESHOLD_MS: u64 = 3000;
/// Stop humming after 90s of total inactivity so Chrome's renderer & GPU
/// compositor can go genuinely idle between agent tasks without closing Chrome.
const IDLE_STOP_MS: u64 = 90_000;

/// Spawn the hum background task. Returns a handle that should be aborted
/// when the Page is dropped.
pub fn spawn_hum(
    cdp: CdpSession,
    last_action_epoch: Arc<AtomicU64>,
    is_busy: Arc<AtomicBool>,
    last_mouse: Arc<std::sync::Mutex<Option<(f64, f64)>>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        hum_loop(cdp, last_action_epoch, is_busy, last_mouse).await;
    })
}

async fn hum_loop(
    cdp: CdpSession,
    last_epoch: Arc<AtomicU64>,
    is_busy: Arc<AtomicBool>,
    last_mouse: Arc<std::sync::Mutex<Option<(f64, f64)>>>,
) {
    let mut rng = Rng::new();
    // Random-walk fallback position if no mouse action has run yet.
    let (mut mx, mut my) = (480.0_f64, 270.0_f64);
    // Cached viewport dims. Probing every cycle would put a metronome-
    // regular Runtime.evaluate on the wire — evaluation-timing is an L1
    // fingerprint surface. Probe rarely (first hum, then every ~12 cycles);
    // viewport size changes are rare mid-session.
    let (mut vw, mut vh) = (960.0_f64, 540.0_f64);
    let mut cycle: u32 = 0;

    loop {
        // Check interval — don't spin.
        tokio::time::sleep(Duration::from_secs(2)).await;

        if cdp.is_closed() {
            break;
        }

        // Pause during actions.
        if is_busy.load(Ordering::Relaxed) {
            continue;
        }

        // Manual-control pause / lane config: stay silent.
        if !crate::realbrowser::hum_enabled() {
            continue;
        }

        // Check idle duration.
        let last = last_epoch.load(Ordering::Relaxed);
        if last == 0 {
            continue; // no action yet — silent startup
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let elapsed = now.saturating_sub(last);
        if !(IDLE_THRESHOLD_MS..=IDLE_STOP_MS).contains(&elapsed) {
            continue;
        }

        cycle = cycle.wrapping_add(1);
        if cycle == 1 || cycle % 12 == 0 {
            match cdp
                .eval_isolated_with_timeout(
                    "[window.innerWidth, window.innerHeight]",
                    true,
                    false,
                    Duration::from_secs(3),
                )
                .await
            {
                Ok(r) => {
                    if let Some(arr) = r
                        .get("result")
                        .and_then(|v| v.get("value"))
                        .and_then(|v| v.as_array())
                    {
                        if let (Some(w), Some(h)) = (
                            arr.first().and_then(|v| v.as_f64()),
                            arr.get(1).and_then(|v| v.as_f64()),
                        ) {
                            if w >= 60.0 && h >= 60.0 {
                                vw = w;
                                vh = h;
                            }
                        }
                    }
                }
                Err(crate::error::BladeError::Closed) => break,
                Err(_) => {}
            }
        }

        // Re-check busy/enabled after the await so hum never races an action
        // that started while the viewport query was in flight.
        if is_busy.load(Ordering::Relaxed) || !crate::realbrowser::hum_enabled() || cdp.is_closed()
        {
            continue;
        }

        // Sync from the real cursor position (`last_mouse`) so hum drifts
        // smoothly from where the last click/hover landed instead of
        // teleporting back to viewport center.
        let prev = *last_mouse.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((lx, ly)) = prev {
            mx = lx;
            my = ly;
        }

        // Small jitter (±6px) preserves hover targets while producing realistic
        // micro-drift. Guard clamp bounds for tiny viewports.
        let jx = rng.range(-6, 6) as f64;
        let jy = rng.range(-6, 6) as f64;
        let xmax = (vw - 20.0).max(21.0);
        let ymax = (vh - 20.0).max(21.0);
        let new_x = (mx + jx).clamp(20.0, xmax);
        let new_y = (my + jy).clamp(20.0, ymax);
        // movementX/movementY deltas — PerimeterX/HUMAN tracks these.
        let (dmx, dmy) = prev
            .map(|(lx, ly)| ((new_x - lx).round() as i64, (new_y - ly).round() as i64))
            .unwrap_or((jx as i64, jy as i64));
        if dmx == 0 && dmy == 0 {
            continue;
        }
        match cdp
            .send_with_timeout(
                "Input.dispatchMouseEvent",
                Some(json!({
                    "type": "mouseMoved",
                    "x": new_x,
                    "y": new_y,
                    "movementX": dmx,
                    "movementY": dmy,
                })),
                Duration::from_secs(3),
            )
            .await
        {
            Ok(_) => {
                if !is_busy.load(Ordering::Relaxed) {
                    *last_mouse.lock().unwrap_or_else(|e| e.into_inner()) = Some((new_x, new_y));
                    mx = new_x;
                    my = new_y;
                }
            }
            Err(crate::error::BladeError::Closed) => break,
            Err(_) => {}
        }

        // Next hum (log-normal from persistent profile — same fidgeting pattern every session).
        let interval = log_normal(&mut rng, crate::knowledge::BEHAVIOR.hum_interval_ms, 0.5);
        tokio::time::sleep(interval).await;
    }
}
