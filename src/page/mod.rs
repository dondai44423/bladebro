//! The page layer: a [`Page`] handle ties a [`CdpClient`](crate::cdp::CdpClient)
//! connection to a [`LivePageModel`] and exposes the capture / observe loop.
//!
//! `Page` is what the `act` / `see` / `run` MCP tools operate on.
//! It owns the LPM across captures so refs stay stable and diffs accumulate.
//!
//! Module map: this file is the Page struct + observation accessors and the
//! Drop contract; `attach` builds it, `tabs` / `navigate` / `heal` / `logs` /
//! `route` hold the method families (`route` is the client-side route-
//! transition guard), and `model` / `perception` / `refs` / `intercept` are
//! the capture pipeline.

pub mod intercept;
pub mod model;
pub mod perception;
pub mod refs;

pub mod attach;
pub mod heal;
pub mod logs;
pub mod navigate;
pub mod tabs;

mod gl;
pub(crate) mod network;
pub use network::NetworkActivity;
mod route;

pub(crate) use self::gl::stamp_gl_checked;
pub use self::logs::{http_status_reason, DocResponse, NetEntry, XhrEntry};
pub(crate) use self::navigate::{validate_nav_url, with_scheme};
pub use self::route::{RouteEpoch, RouteSettle, ROUTE_BUDGET};
pub use self::tabs::no_activate_enabled;

use std::time::Duration;

pub use model::{LivePageModel, PageDelta, PageElement};
pub use perception::{
    capture, capture_content, detect_block, dismiss_consent, dismiss_consent_with_stored,
    re_settle, wait_for_load, wait_for_settle, wait_for_settle_with_network, PageCapture,
    RawElement,
};
pub use refs::{RefEntry, StateChange, StateProbe};

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use crate::cdp::{CdpClient, CdpSession};
use crate::error::{BladeError, Result};
use serde_json::{json, Value};

/// Information about a JavaScript dialog (alert/confirm/prompt/beforeunload)
/// that was auto-dismissed by the dialog handler task.
#[derive(Debug, Clone)]
pub struct DialogInfo {
    /// Dialog type: "alert", "confirm", "prompt", or "beforeunload".
    pub kind: String,
    /// The dialog message text.
    pub message: String,
    /// Default prompt value (for `prompt()` dialogs only).
    pub default_prompt: Option<String>,
    /// Whether the dialog was accepted (true) or cancelled (false).
    /// alert=accepted, confirm/prompt/beforeunload=cancelled unless an armed
    /// expectation answered differently.
    pub accepted: bool,
    /// How it was answered: "default" (no matching instruction) or
    /// "expectation" (an armed one-use `act dialog` expectation matched).
    pub via: String,
    /// Extra context for the agent (mismatch reason, expiry note). None for
    /// plain default handling.
    pub note: Option<String>,
}

/// An armed one-use dialog expectation (G03): set with `act dialog` BEFORE
/// the action that opens the dialog. The dialog task consumes it only on a
/// real match; without one, the safe defaults (alert/beforeunload accept,
/// confirm/prompt cancel) are untouched.
#[derive(Debug, Clone)]
pub struct DialogExpect {
    /// "alert" | "confirm" | "prompt" | "beforeunload" | "any".
    pub kind: String,
    /// When set, only dialogs whose message CONTAINS this (case-insensitive)
    /// may match.
    pub message: Option<String>,
    /// Text to type into a matching prompt() when accepting.
    pub prompt_text: Option<String>,
    /// Answer for the matching dialog: accept (true) or cancel (false).
    pub accept: bool,
    /// Expiry — after this the expectation is reported unused and dropped.
    pub deadline: std::time::Instant,
    /// Page origin when armed; a main-frame navigation to a different origin
    /// makes the expectation stop matching (it must not answer a foreign
    /// origin's dialog).
    pub origin: Option<String>,
}

/// Origin (scheme://authority) of an http(s) URL; None for other schemes
/// (about:, file:, data:) or malformed input.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{authority}"))
}

/// Decide whether an opening dialog matches an armed expectation (G03).
/// Pure so the matrix is unit-tested. `Ok((accept, prompt_text))` = consume
/// the expectation and answer with these; `Err(reason)` = keep it armed for
/// a later dialog, apply default handling to this one.
pub fn match_dialog_expect(
    exp: &DialogExpect,
    kind: &str,
    message: &str,
    url_now: Option<&str>,
) -> std::result::Result<(bool, Option<String>), String> {
    if exp.kind != "any" && exp.kind != kind {
        return Err(format!(
            "kind is '{kind}', expectation armed for '{}'",
            exp.kind
        ));
    }
    if let Some(needle) = &exp.message {
        if !message.to_lowercase().contains(&needle.to_lowercase()) {
            return Err("message does not contain the armed text".to_string());
        }
    }
    if let (Some(armed), Some(now_url)) = (exp.origin.as_deref(), url_now) {
        if let (Some(a), Some(b)) = (origin_of(armed), origin_of(now_url)) {
            if a != b {
                return Err(format!("origin changed ({b}; armed on {a})"));
            }
        }
    }
    let prompt = if exp.accept {
        exp.prompt_text.clone()
    } else {
        None
    };
    Ok((exp.accept, prompt))
}

/// A tracked download (V19). Updated by the download-watch task as
/// Page.downloadProgress events arrive.
#[derive(Debug, Clone)]
pub struct DownloadInfo {
    /// CDP download guid.
    pub guid: String,
    /// The URL being downloaded.
    pub url: String,
    /// Suggested filename.
    pub filename: String,
    /// "inProgress" | "completed" | "canceled".
    pub state: String,
    /// Bytes received so far.
    pub received_bytes: u64,
    /// Total bytes (0 if unknown).
    pub total_bytes: u64,
    /// Final path on disk (downloadPath/filename).
    pub path: String,
}

/// A live page session: one CDP connection + its persistent Live Page Model.
///
/// Also owns a background dialog-handler task that auto-dismisses
/// alert()/confirm()/prompt() dialogs so the page never deadlocks.
pub struct Page {
    cdp: CdpSession,
    /// Browser-level connection for target listing in pipe mode (S1). In WS
    /// mode this is `None` and tabs are listed over the HTTP debug endpoint.
    browser_client: Option<CdpClient>,
    lpm: LivePageModel,
    /// Queue of dialogs handled by the dialog task (default handling or an
    /// armed expectation), drained by the MCP server after each tool call
    /// and appended to the agent-facing result.
    dialogs: Arc<Mutex<Vec<DialogInfo>>>,
    /// Armed one-use dialog expectation (G03), shared with the dialog task.
    dialog_expect: Arc<Mutex<Option<DialogExpect>>>,
    /// Handle to the dialog-handler background task. Aborted on Drop so the
    /// task's CdpClient clone is released, allowing the connection to close.
    dialog_task: Option<tokio::task::JoinHandle<()>>,
    /// Count of in-flight network requests (for settle + header display).
    in_flight: NetworkActivity,
    /// Client-side route-transition epoch (see [`route`](self::route)):
    /// bumped by the `Page.navigatedWithinDocument` tap, consumed by the
    /// guard before reads that would otherwise race a router swap.
    route: Arc<RouteEpoch>,
    /// Ring buffer of the last 50 completed/failed requests (V8).
    net_log: Arc<Mutex<std::collections::VecDeque<NetEntry>>>,
    /// Latest main-frame Document HTTP response (status, statusText, Retry-After).
    doc_response: Arc<Mutex<Option<DocResponse>>>,
    /// Ring of the last 128 XHR/fetch requests (start-observed, full URLs) —
    /// API introspection used by site fast paths to read the page's own API
    /// calls (query ids, cursors) and replay them.
    xhr_log: Arc<Mutex<std::collections::VecDeque<XhrEntry>>>,
    /// Handle to the network-tracker background task. Aborted on Drop.
    network_task: Option<tokio::task::JoinHandle<()>>,
    /// Ambient events (consent dismissed, block detected) for the agent.
    ambient: Arc<Mutex<Vec<String>>>,
    /// `host:port` for HTTP target discovery (new-tab detection).
    base: String,
    /// S5: epoch millis of the last action completion — drives pacing.
    last_action_epoch: Arc<AtomicU64>,
    /// S4: true during action execution — hum pauses while busy.
    is_busy: Arc<AtomicBool>,
    /// S4: idle-hum background task. Aborted on Drop.
    hum_task: Option<tokio::task::JoinHandle<()>>,
    /// Worker/OOPIF auto-attach handler (D22 + v3.9): injects the GL spoof
    /// into worker sessions, the full stealth script into out-of-process
    /// iframes, and resumes every attached target. Aborted on Drop.
    worker_task: Option<tokio::task::JoinHandle<()>>,
    /// Live auto-attach config shared with `worker_task`, updated whenever
    /// per-domain profiles swap locale/tz or GL health re-arms the mask.
    auto_attach_cfg: Arc<std::sync::RwLock<attach::AutoAttachConfig>>,
    /// Active stealth-injection registration — swapped (not stacked) when a
    /// per-domain profile changes the locale (S11 coherence).
    stealth_script_id: Option<crate::stealth::ScriptId>,
    /// Locale the current injection bakes in (None = no override).
    active_locale: Option<String>,
    /// Timezone/locale currently overridden over CDP (S11): a per-domain
    /// profile's values are reverted by the next domain that does not set
    /// them, so this is what the next navigation diffs against.
    emulation: navigate::Emulation,
    /// Request-interception state shared with the Fetch task
    /// (block-class bitmask + page domain for third-party checks).
    intercept: intercept::InterceptState,
    /// Request-interception task handle.
    intercept_task: Option<tokio::task::JoinHandle<()>>,
    /// True when the active `intercept` block rules were auto-applied from
    /// domain knowledge rather than an explicit session `state block` call.
    /// Ensures domain A's learned block config reverts cleanly when leaving
    /// for domain B instead of leaking across the rest of the session.
    block_from_knowledge: bool,
    /// Cached bot-detection risk for the current page's domain (drives
    /// lock-free adaptive pacing in `Page::pace`).
    current_domain_risk: crate::knowledge::BotRiskLevel,
    /// Tracked downloads (V19), updated by the download-watch task. Newest
    /// last. `act action=download` waits on the newest entry.
    downloads: std::sync::Arc<Mutex<Vec<DownloadInfo>>>,
    /// Download-watch task handle, aborted on shutdown.
    download_task: Option<tokio::task::JoinHandle<()>>,
    /// Domain knowledge base (consent selectors, block configs, timing).
    /// Set by the MCP server after attach. None during attach (cold start).
    knowledge: Option<crate::knowledge::SharedKnowledge>,
    /// Last mouse position — shared between action dispatch and idle hum.
    /// Used to calculate movementX/movementY deltas for behavioral biometrics.
    /// PerimeterX/HUMAN specifically tracks these coordinate deltas; missing
    /// or always-zero values are an instant bot flag.
    last_mouse: Arc<std::sync::Mutex<Option<(f64, f64)>>>,
    /// Context pruning: how many `act` calls have happened on the current
    /// page without a `see` call or navigation to reset it. Used to
    /// progressively compress responses after turn 3.
    act_count: std::sync::atomic::AtomicU32,
    /// Context pruning: enabled by default, toggled via
    /// `BLADE_NO_COMPRESS=1` env var or `state compress off`.
    compress_enabled: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("cdp", &self.cdp)
            .field("lpm", &self.lpm)
            .finish_non_exhaustive()
    }
}

/// S4+S5: an action in flight. The idle hum stays silent while `is_busy` is
/// set; dropping the guard clears it and stamps the completion time pacing
/// and the hum's idle threshold measure from. A drop guard, not manual
/// resets: an early `?` (a failed heal) or a cancelled future (a timeout
/// around `navigate`) used to leave the flag set, silencing the hum until
/// the next successful action.
struct BusyGuard {
    is_busy: Arc<AtomicBool>,
    last_action_epoch: Arc<AtomicU64>,
}

impl BusyGuard {
    fn new(is_busy: &Arc<AtomicBool>, last_action_epoch: &Arc<AtomicU64>) -> Self {
        is_busy.store(true, std::sync::atomic::Ordering::Relaxed);
        Self {
            is_busy: is_busy.clone(),
            last_action_epoch: last_action_epoch.clone(),
        }
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.is_busy
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.last_action_epoch
            .store(now, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Page {
    /// The download tracker (V19). Newest download last.
    pub fn downloads(&self) -> std::sync::Arc<Mutex<Vec<DownloadInfo>>> {
        self.downloads.clone()
    }

    /// Set the domain knowledge base. Called by the MCP server after attach.
    /// Enables consent auto-apply, visit tracking, and cross-session learning.
    pub fn set_knowledge(&mut self, kb: crate::knowledge::SharedKnowledge) {
        self.knowledge = Some(kb);
    }

    // ---- Context pruning helpers ----

    /// Current act turn count on this page (resets on navigation/see/error).
    pub fn act_turn(&self) -> u32 {
        self.act_count.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Increment the act turn counter (called after each non-navigate act).
    pub fn incr_act_turn(&self) {
        self.act_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Reset the act turn counter to 0 (called on navigation, see, or error).
    pub fn reset_act_turn(&self) {
        self.act_count
            .store(0, std::sync::atomic::Ordering::Relaxed);
    }

    /// Is context pruning enabled?
    pub fn compress_enabled(&self) -> bool {
        self.compress_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Toggle context pruning on/off at runtime.
    pub fn set_compress_enabled(&self, enabled: bool) {
        self.compress_enabled
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Shared last-mouse-position tracker for movementX/movementY calculation.
    /// Used by action dispatch and idle hum to produce realistic mouse deltas.
    pub fn last_mouse(&self) -> Arc<std::sync::Mutex<Option<(f64, f64)>>> {
        self.last_mouse.clone()
    }
}

impl Page {
    /// Route-transition guard (see `route`): when a client-side navigation
    /// landed since the last pass, wait for the new route's content to render
    /// before the caller reads the DOM. One atomic load when nothing moved.
    pub(crate) async fn settle_route(&self, budget: Duration) -> RouteSettle {
        self.route
            .settle(&self.cdp, Some(&self.in_flight), budget)
            .await
    }

    /// Consume a fresh "the page was still rendering a client-side navigation"
    /// observation, so the read it belongs to can say so.
    pub(crate) fn take_route_unsettled(&self) -> bool {
        self.route.take_unsettled()
    }

    /// Re-capture the page and return the delta since the last capture.
    pub async fn recapture(&mut self) -> Result<PageDelta> {
        self.capture_after(false).await
    }

    /// Refresh refs for a plan branch. A successful DOM wait already
    /// measured quiet. A timeout must stay visible during recovery.
    pub(crate) async fn capture_condition(&mut self, condition: &str, met: bool) -> Result<()> {
        if !met && condition != "settle" {
            return self.recapture().await.map(|_| ());
        }
        let settled = if condition == "settle" {
            met
        } else {
            wait_for_settle_with_network(&self.cdp, Duration::from_secs(1), Some(&self.in_flight))
                .await?
        };
        let mut delta = self.capture_after(true).await?;
        if !settled {
            self.lpm.mark_settling(&mut delta);
        }
        Ok(())
    }

    pub(super) async fn capture_after(&mut self, checked_quiet: bool) -> Result<PageDelta> {
        // A router swap keeps the OLD route's DOM mounted while its own fetch
        // and render settle — capturing here would enshrine the previous
        // route's content as the new url's state.
        let route = self.settle_route(ROUTE_BUDGET).await;
        // A successful snapshot alone cannot clear a prior quiet timeout.
        let still_busy = !checked_quiet
            && self.lpm.phase() == "settling"
            && (self.in_flight.snapshot().critical != 0
                || !perception::dom_quiet(&self.cdp, Duration::from_millis(240)).await?);
        let cap = capture(&self.cdp).await?;
        // Keep the interception third-party baseline in sync with the
        // current page (covers SPA navigations that bypass navigate()).
        self.intercept.set_page_url(&cap.url);
        let mut delta = self.lpm.ingest(cap);
        let activity = self.in_flight.snapshot();
        if still_busy
            || route == RouteSettle::Unsettled
            || activity.uncertain
            || activity.critical > 0
        {
            self.lpm.mark_settling(&mut delta);
        }
        if delta.navigated {
            self.sync_domain_chrome_and_risk();
        }
        Ok(delta)
    }

    /// Observe live links on the current URL to learn/refresh confirmed site
    /// chrome hashes and update the cached domain bot-risk for adaptive pacing.
    pub(super) fn sync_domain_chrome_and_risk(&mut self) {
        let url = self.lpm.url().to_string();
        let domain = crate::knowledge::domain_from_url(&url);
        if domain.is_empty() {
            self.current_domain_risk = crate::knowledge::BotRiskLevel::Unknown;
            self.lpm.set_chrome_hashes(std::collections::HashSet::new());
            return;
        }
        let hashes = self.lpm.live_link_hashes();
        let (confirmed, risk) = self
            .knowledge
            .as_ref()
            .and_then(|kb| kb.lock().ok())
            .map(|mut kb| {
                let c = kb.observe_page_links(&domain, &url, &hashes);
                let r = kb.get_bot_risk(&domain);
                (c, r)
            })
            .unwrap_or_else(|| {
                (
                    std::collections::HashSet::new(),
                    crate::knowledge::BotRiskLevel::Unknown,
                )
            });
        self.current_domain_risk = risk;
        self.lpm.set_chrome_hashes(confirmed);
        let folded = self.lpm.learned_chrome_fold_count();
        if folded > 0 {
            if let Some(kb) = self.knowledge.as_ref() {
                if let Ok(mut kb) = kb.lock() {
                    kb.record_chrome_folded(folded);
                }
            }
        }
    }

    /// Set active resource-block classes ("images,fonts,media,trackers").
    /// Empty / "none" clears blocking. Toggles the CDP Fetch domain so
    /// interception adds zero overhead while blocking is off.
    pub async fn set_block_classes(&mut self, spec: &str) -> Result<u32> {
        self.block_from_knowledge = false;
        let mask = if spec.trim().eq_ignore_ascii_case("none")
            || spec.trim().eq_ignore_ascii_case("clear")
        {
            0
        } else {
            intercept::InterceptState::parse_classes(spec)
        };
        self.intercept.apply_rules(&self.cdp, mask).await
    }

    /// Apply a learned per-domain block config from `KnowledgeBase`. Marks the
    /// active rules as knowledge-owned so navigating to a different domain
    /// without a stored config cleanly reverts them to `none`.
    pub(super) async fn apply_knowledge_block_classes(&mut self, spec: &str) -> Result<u32> {
        let mask = intercept::InterceptState::parse_classes(spec);
        let applied = self.intercept.apply_rules(&self.cdp, mask).await?;
        self.block_from_knowledge = applied != 0;
        Ok(applied)
    }

    /// Persist the agent's explicit resource-block choice for the domain of
    /// `url`. `active` = the choice turned blocking on (mask != 0): the raw
    /// spec is stored so later navigations reproduce it. An inactive
    /// clear-word ("", "none", "clear") erases any stored config;
    /// anything else inactive (typo, unknown classes) is ignored.
    pub fn remember_block_choice(&self, url: &str, spec: &str, active: bool) {
        let domain = crate::knowledge::domain_from_url(url);
        if domain.is_empty() {
            return;
        }
        let stored = if active {
            spec.to_string()
        } else if spec.is_empty()
            || spec.eq_ignore_ascii_case("none")
            || spec.eq_ignore_ascii_case("clear")
        {
            String::new()
        } else {
            return;
        };
        if let Some(kb) = self.knowledge.as_ref() {
            if let Ok(mut kb) = kb.lock() {
                kb.learn_block_config(&domain, &stored);
            }
        }
    }

    /// Requests actually refused by this attachment, not estimated savings.
    pub fn blocked_requests(&self) -> u64 {
        self.intercept
            .blocked_requests
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Current block-class bitmask (for `state op=block get`).
    pub fn block_rules(&self) -> u32 {
        self.intercept.rules()
    }

    /// A full agent-facing view of the current model (the `see` output).
    pub fn view(&self, budget: usize) -> String {
        self.lpm.compress(budget, self.in_flight.snapshot().pending)
    }

    pub fn view_filtered(&self, budget: usize, filter: &str) -> String {
        self.lpm
            .compress_filtered(budget, filter, self.in_flight.snapshot().pending)
    }

    /// Extract visible text content from the page body.
    pub async fn content(&self, budget: usize) -> Result<String> {
        self.settle_route(ROUTE_BUDGET).await;
        capture_content(&self.cdp, budget).await
    }

    /// Extract page content as clean markdown (semantic content extraction).
    /// Returns headings, paragraphs, links, lists, code — no ref IDs, no
    /// actionability markers. For reading, not acting.
    pub async fn markdown(&self, budget: usize) -> Result<String> {
        self.settle_route(ROUTE_BUDGET).await;
        crate::page::perception::capture_markdown(&self.cdp, budget).await
    }

    /// Scoped markdown: ONE element's subtree (`see mode=content scope=eN`).
    /// Bypasses site branches; budget is honored inside the subtree.
    pub async fn markdown_scoped(
        &self,
        budget: usize,
        sig: &str,
        frame: &[usize],
    ) -> Result<String> {
        self.settle_route(ROUTE_BUDGET).await;
        crate::page::perception::capture_markdown_scoped(&self.cdp, budget, sig, frame).await
    }

    /// Extract just the page title + heading hierarchy. Ultra-minimal.
    pub async fn outline(&self) -> Result<String> {
        self.settle_route(ROUTE_BUDGET).await;
        crate::page::perception::capture_outline(&self.cdp).await
    }

    /// The delta since the last capture, rendered (the observation).
    pub fn delta_view(&self, d: &PageDelta, budget: usize) -> String {
        self.lpm
            .compress_delta(d, budget, self.in_flight.snapshot().pending)
    }

    /// S5: pacing governor — sleep so the inter-action gap follows a
    /// log-normal distribution matching fast human think-time. Skipped for
    /// the first action, disabled by BLADE_PACE=off.
    async fn pace(&mut self, action: &crate::action::Action) {
        if std::env::var("BLADE_PACE").as_deref() == Ok("off") {
            return;
        }
        let last = self
            .last_action_epoch
            .load(std::sync::atomic::Ordering::Relaxed);
        if last == 0 {
            return; // first action
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let elapsed = now.saturating_sub(last);

        let (median_ms, sigma) = match action {
            crate::action::Action::Click { .. } => (170.0, 0.5),
            crate::action::Action::Type { .. } => (130.0, 0.4),
            crate::action::Action::Scroll { .. } => (90.0, 0.4),
            crate::action::Action::Back => (280.0, 0.6),
            crate::action::Action::Hover { .. } => (150.0, 0.4),
            // Wait/Read are perception, not human actions — no pacing.
            crate::action::Action::Wait { .. } | crate::action::Action::Read { .. } => return,
            _ => (140.0, 0.4),
        };
        let risk_scale = crate::knowledge::pacing_multiplier(self.current_domain_risk);
        let median_ms = median_ms * risk_scale;
        let mut rng = crate::stealth::biometrics::Rng::new();
        // v3.10 (speed pass): medians ~3x faster than the v3.9 pacing, and a
        // 3x-median cap so a rare log-normal tail can't stall an agent flow.
        let target = crate::stealth::biometrics::log_normal(&mut rng, median_ms, sigma);
        let target_ms = (target.as_millis() as u64).min((median_ms * 3.0) as u64);
        if elapsed < target_ms {
            let sleep_for = target_ms - elapsed;
            tokio::time::sleep(std::time::Duration::from_millis(sleep_for)).await;
        }
    }

    /// Perform an action and return the observation delta.
    /// Perform an action, returning (delta, verdict).
    ///
    /// V1: self-healing refs. If the action targets a ref that is not in
    /// the current model (page navigated, DOM re-rendered), the driver
    /// looks up what the ref USED to be (graveyard), re-resolves that
    /// identity against the live DOM, and acts on the healed element —
    /// all invisibly. The agent only finds out via a `[ref healed]` note
    /// in the verdict. If the element is truly gone, the error says what
    /// the ref used to be.
    pub async fn act(&mut self, action: crate::action::Action) -> Result<(PageDelta, String)> {
        self.act_with_key_target(action, None).await
    }

    pub(crate) async fn act_with_key_target(
        &mut self,
        action: crate::action::Action,
        key_target: Option<crate::action::KeyTarget<'_>>,
    ) -> Result<(PageDelta, String)> {
        // Manual-control pause (`rb pause`): the person has the browser.
        // Refuse input-dispatching actions so agent and human never fight
        // over clicks/keys; reads and waits still work.
        if crate::realbrowser::input_paused() && action.disrupts_page() {
            return Err(crate::realbrowser::paused_error());
        }
        // Never rebind a follow-up key to a replacement control.
        let healable = match key_target {
            Some(crate::action::KeyTarget::Focus(id)) => Some(id),
            _ => action.ref_id(),
        };
        let mut heal_note = if let Some(ref_id) = healable {
            self.ensure_ref(ref_id).await?
        } else {
            None
        };
        // Chrome can foreground a popup while our model still belongs to the
        // opener. Activate before input; never replay an input after timeout.
        // Only when the target is not already its window's active tab: on
        // macOS Page.bringToFront raises the window over every other app (#89).
        if action.injects_input() {
            self.activate_if_needed().await?;
        }
        // S5: pacing governor — realistic inter-action gaps.
        self.pace(&action).await;
        // S4+S5: hum pauses until this returns, on every path.
        let _busy = BusyGuard::new(&self.is_busy, &self.last_action_epoch);
        // M5: For clicks, detect new tabs (target=_blank opens a new page).
        let is_click = matches!(
            action,
            crate::action::Action::Click { .. } | crate::action::Action::ClickCoord { .. }
        );
        let before = if is_click {
            let r = self.list_page_targets().await;
            r
        } else {
            Vec::new()
        };
        let is_reload = matches!(action, crate::action::Action::Reload);
        if matches!(
            action,
            crate::action::Action::Reload
                | crate::action::Action::Back
                | crate::action::Action::Forward
        ) {
            self.clear_doc_response();
        }
        let result = crate::action::perform_targeted(
            &self.cdp,
            &mut self.lpm,
            &action,
            Some(&self.in_flight),
            Some(&self.route),
            &self.last_mouse,
            key_target,
        )
        .await;
        // V1b: DOM-drift heal. The model had the ref, but the live
        // DOM moved (SPA re-render between captures). Re-resolve the
        // element's identity and retry ONCE before giving up.
        let (delta, verdict) = match result {
            Ok(v) => v,
            Err(BladeError::ElementNotFound(_)) if healable.is_some() => {
                let ref_id = healable.unwrap().to_string();
                match self.heal_by_identity(&ref_id).await? {
                    Some(note) => {
                        heal_note = Some(note);
                        crate::action::perform_targeted(
                            &self.cdp,
                            &mut self.lpm,
                            &action,
                            Some(&self.in_flight),
                            Some(&self.route),
                            &self.last_mouse,
                            key_target,
                        )
                        .await?
                    }
                    None => {
                        return Err(BladeError::ElementNotFound(format!(
                            "{ref_id} not in the live DOM and cannot be re-resolved"
                        )));
                    }
                }
            }
            Err(e) => return Err(e),
        };
        let mut verdict = match heal_note {
            Some(note) => format!("{verdict} [{note}]"),
            None => verdict,
        };
        if delta.navigated {
            self.sync_domain_chrome_and_risk();
        }
        if delta.navigated || is_reload {
            if let Some(doc) = self.doc_response().filter(|d| d.status >= 400) {
                if let Ok(mut a) = self.ambient.lock() {
                    a.push(doc.ambient_note(delta.url.starts_with("chrome-error://")));
                }
            }
        }
        if is_click {
            let after = self.list_page_targets().await;
            let new_tabs: Vec<_> = after
                .iter()
                .filter(|t| !before.iter().any(|b| b.id == t.id))
                .collect();
            if !new_tabs.is_empty() {
                // Override verdict: a new tab opened even if the current page
                // didn't change. This is the correct outcome for target=_blank
                // links and window.open() calls.
                let tab_info: Vec<String> = new_tabs
                    .iter()
                    .map(|t| {
                        format!(
                            "{} (tab {})",
                            if t.title.is_empty() { &t.url } else { &t.title },
                            t.id
                        )
                    })
                    .collect();
                let new_verdict = format!("outcome: new tab opened — {}", tab_info.join(", "));
                verdict = new_verdict;
                // Keep the opener usable and report the popup once. Finish
                // normal busy/timing cleanup below, even when a tab opened.
                // Honor BLADE_NO_ACTIVATE=1 so a popup click never raises the
                // browser window on macOS (#100).
                if no_activate_enabled() {
                    verdict.push_str(
                        "; opener activation suppressed by BLADE_NO_ACTIVATE; use state switch-tab",
                    );
                } else if let Err(e) = self.activate_if_needed().await {
                    verdict.push_str(&format!(
                        "; opener activation failed: {e}; use state switch-tab"
                    ));
                }
            }
        }
        if delta.phase == "settling" && !delta.unanswered {
            verdict.push_str(" (still settling, wait for the target before acting)");
        }
        // S4+S5: `_busy` drops here — hum resumes, next action paces.
        Ok((delta, verdict))
    }
}

impl Page {
    /// Perform a state operation (cookies/storage/tabs) and return a text result.
    pub async fn state(&self, op: crate::state::StateOp) -> Result<String> {
        crate::state::perform(&self.cdp, &op).await
    }

    /// Borrow the LPM (for inspection / testing).
    pub fn in_flight(&self) -> usize {
        self.in_flight.snapshot().pending
    }

    /// Borrow the in-flight request counter (for network-aware settle).
    pub fn in_flight_ref(&self) -> &NetworkActivity {
        &self.in_flight
    }

    pub fn model(&self) -> &LivePageModel {
        &self.lpm
    }

    /// Mutably borrow the LPM (for text-addressing ref adoption).
    pub fn model_mut(&mut self) -> &mut LivePageModel {
        &mut self.lpm
    }

    /// Borrow the CDP client (for MCP server navigate).
    pub fn cdp_ref(&self) -> &CdpSession {
        &self.cdp
    }

    /// Has the page connection closed (tab detached or browser exited)?
    /// The MCP server checks this before tool calls to self-heal.
    pub fn is_closed(&self) -> bool {
        self.cdp.is_closed()
    }
}
impl Drop for Page {
    fn drop(&mut self) {
        // Abort background tasks so their CdpClient clones are dropped,
        // allowing the WebSocket connection to close cleanly.
        if let Some(handle) = self.dialog_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.network_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.hum_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.worker_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.intercept_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.download_task.take() {
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::navigate::with_scheme;
    use super::BusyGuard;
    use crate::error::BladeError;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
    use std::sync::Arc;

    fn stale_ref() -> crate::error::Result<()> {
        Err(BladeError::StaleRef("e4 gone from the current page".into()))
    }

    /// P-busy: `act`'s heal path returned through `?` with the busy flag
    /// still set, and the idle hum stayed silent until the next successful
    /// action. Every exit path must clear it.
    #[test]
    fn busy_flag_clears_when_an_action_fails_early() {
        let busy = Arc::new(AtomicBool::new(false));
        let last = Arc::new(AtomicU64::new(0));
        let act = || -> crate::error::Result<()> {
            let _busy = BusyGuard::new(&busy, &last);
            assert!(busy.load(Relaxed), "busy while the action runs");
            stale_ref()?;
            Ok(())
        };
        assert!(act().is_err());
        assert!(
            !busy.load(Relaxed),
            "a failed action must not pause the hum"
        );
        assert!(
            last.load(Relaxed) > 0,
            "the failed action is the last action"
        );
    }

    /// A caller's timeout drops the action future mid-flight (profile
    /// warming wraps `navigate` in one): the flag must clear then too.
    #[tokio::test]
    async fn busy_flag_clears_when_the_action_future_is_dropped() {
        let busy = Arc::new(AtomicBool::new(false));
        let last = Arc::new(AtomicU64::new(0));
        let (b, l) = (busy.clone(), last.clone());
        let action = async move {
            let _busy = BusyGuard::new(&b, &l);
            std::future::pending::<()>().await
        };
        let timed_out = tokio::time::timeout(std::time::Duration::from_millis(20), action).await;
        assert!(timed_out.is_err());
        assert!(
            !busy.load(Relaxed),
            "a dropped action must not pause the hum"
        );
    }

    #[test]
    fn with_scheme_handles_all_forms() {
        // Bare public hosts get https.
        assert_eq!(with_scheme("example.com"), "https://example.com");
        assert_eq!(
            with_scheme("example.com/path?q=1"),
            "https://example.com/path?q=1"
        );
        // Local/private targets get http (dev servers rarely have certs).
        assert_eq!(with_scheme("localhost:3000"), "http://localhost:3000");
        assert_eq!(with_scheme("localhost"), "http://localhost");
        assert_eq!(with_scheme("127.0.0.1:8080"), "http://127.0.0.1:8080");
        assert_eq!(with_scheme("192.168.1.5"), "http://192.168.1.5");
        // Explicit ports imply a dev server: http.
        assert_eq!(
            with_scheme("myserver.test:8443"),
            "http://myserver.test:8443"
        );
        // Existing schemes untouched.
        assert_eq!(with_scheme("https://x.com"), "https://x.com");
        assert_eq!(with_scheme("http://x.com"), "http://x.com");
        assert_eq!(with_scheme("file:///tmp/x.html"), "file:///tmp/x.html");
        assert_eq!(with_scheme("about:blank"), "about:blank");
        assert_eq!(with_scheme("data:text/html,hi"), "data:text/html,hi");
        assert_eq!(with_scheme("blob:https://x/abcd"), "blob:https://x/abcd");
    }

    use super::{match_dialog_expect, origin_of, DialogExpect};

    fn exp(kind: &str) -> DialogExpect {
        DialogExpect {
            kind: kind.into(),
            message: None,
            prompt_text: None,
            accept: true,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(30),
            origin: Some("https://shop.example".into()),
        }
    }

    #[test]
    fn dialog_expect_matching_matrix() {
        // Kind gate: wrong kind keeps the expectation armed (Err), right
        // kind passes; "any" matches everything.
        assert!(match_dialog_expect(
            &exp("confirm"),
            "confirm",
            "Delete?",
            Some("https://shop.example/cart")
        )
        .is_ok());
        assert!(match_dialog_expect(&exp("confirm"), "prompt", "x", None).is_err());
        assert!(match_dialog_expect(&exp("any"), "prompt", "x", None).is_ok());
        // Message matcher: case-insensitive substring; a miss is a mismatch.
        let mut e = exp("confirm");
        e.message = Some("delete".into());
        assert!(match_dialog_expect(&e, "confirm", "Really DELETE this?", None).is_ok());
        assert!(match_dialog_expect(&e, "confirm", "Save changes?", None).is_err());
        // Origin gate: same origin ok, foreign origin refuses, unknown url ok.
        assert!(match_dialog_expect(
            &exp("confirm"),
            "confirm",
            "x",
            Some("https://shop.example/cart")
        )
        .is_ok());
        assert!(match_dialog_expect(
            &exp("confirm"),
            "confirm",
            "x",
            Some("https://evil.example/")
        )
        .is_err());
        assert!(match_dialog_expect(&exp("confirm"), "confirm", "x", None).is_ok());
        // prompt_text passes only when accepting.
        let mut p = exp("prompt");
        p.prompt_text = Some("answer".into());
        assert_eq!(
            match_dialog_expect(&p, "prompt", "?", None).unwrap(),
            (true, Some("answer".to_string()))
        );
        p.accept = false;
        assert_eq!(
            match_dialog_expect(&p, "prompt", "?", None).unwrap(),
            (false, None)
        );
    }

    #[test]
    fn origin_of_parses_http_authorities_only() {
        assert_eq!(
            origin_of("https://a.b:8443/path?q=1"),
            Some("https://a.b:8443".into())
        );
        assert_eq!(
            origin_of("http://localhost:3000/x"),
            Some("http://localhost:3000".into())
        );
        assert_eq!(origin_of("about:blank"), None);
        assert_eq!(origin_of("file:///tmp/x.html"), None);
        assert_eq!(origin_of("https://"), None);
    }
}
