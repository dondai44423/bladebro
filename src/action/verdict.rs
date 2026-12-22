//! Post-action evidence: measured verdicts, condition checks, change probes.
//!
//! `compute_verdict` classifies what an action actually did (navigation /
//! DOM nodes / state-only / no observable change) from before/after probes;
//! `eval_condition` backs `wait`/`if`/`while`; hit probes and the absence
//! confirm exist so a no-op can never be sold as success.

use serde_json::json;
use std::time::Duration;

use crate::cdp::CdpSession;
use crate::error::{BladeError, Result};
use crate::page::perception::{JS_PREAMBLE, JS_READ_TREE};
use crate::page::{wait_for_settle, LivePageModel, PageDelta};

use super::edit::{clear_verdict_text, type_verdict_text, EditReport};
use super::Action;

/// Build the coordinate hit-probe script: what element actually sits at
/// viewport (x, y) - descending open shadow roots, since
/// `document.elementFromPoint` returns the shadow HOST.
pub(super) fn hit_probe_expr(x: f64, y: f64) -> String {
    "((x,y)=>{const d=document;if(!d)return null;const vw=window.innerWidth||0;const vh=window.innerHeight||0;let el=d.elementFromPoint(x,y);if(!el)return (x<0||y<0||x>vw||y>vh)?('outside the viewport ('+Math.round(vw)+'x'+Math.round(vh)+')'):'nothing at that point';while(el&&el.shadowRoot){let inner=null;try{inner=el.shadowRoot.elementFromPoint(x,y);}catch(_e){}if(!inner||inner===el)break;el=inner;}const t=el.tagName.toLowerCase();const idd=el.id?('#'+el.id):'';const cl=(typeof el.className==='string'&&el.className.trim())?('.'+el.className.trim().split(/\\s+/).slice(0,2).join('.')):'';const ala=(el.getAttribute&&(el.getAttribute('aria-label')||el.getAttribute('title')))||'';const tx=(el.textContent||'').replace(/\\s+/g,' ').trim().slice(0,30);let desc=t+idd+cl+(ala?(' ['+ala+']'):(tx?(' \"'+tx+'\"'):''));try{const cs=getComputedStyle(el);if(cs.pointerEvents==='none')desc+=' (pointer-events:none)';}catch(_e){}return desc;})"
        .to_string()
        + &format!("({x},{y})")
}

/// Describe the topmost element at viewport (x, y) - the diagnostic a
/// coordinate click owes when it does nothing: WHAT is actually there.
pub async fn hit_probe(cdp: &CdpSession, x: f64, y: f64) -> Result<Option<String>> {
    let expression = hit_probe_expr(x, y);
    let res = cdp
        .send(
            "Runtime.evaluate",
            Some(json!({
                "expression": expression,
                "returnByValue": true,
            })),
        )
        .await?;
    Ok(res
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(|v| v.as_str())
        .map(String::from))
}

/// G09 coordinate-click toggle probe: the observable toggle state of the
/// element under (x, y) - descending open shadow roots, then walking composed
/// ancestors (a click on a label's inner span still flips the label's own
/// control). Null when nothing toggle-like sits under the point.
pub(super) fn coord_toggle_expr(x: f64, y: f64) -> String {
    "((x,y)=>{const d=document;if(!d)return null;"
        .to_string()
        + &JS_PREAMBLE
        + "let el=null;try{el=d.elementFromPoint(x,y);}catch(e){}if(!el)return null;"
        + "while(el&&el.shadowRoot){let inner=null;try{inner=el.shadowRoot.elementFromPoint(x,y);}catch(e){}if(!inner||inner===el)break;el=inner;}"
        + "for(let i=0;i<40&&el;i++){const st=stateOf(el);if(st)return st;el=el.parentElement||(el.getRootNode&&el.getRootNode().host)||null;}"
        + "return null;})("
        + &format!("{x},{y})")
}

/// Run [`coord_toggle_expr`]; best-effort (None on any hiccup or when the
/// point carries no toggle state).
pub(super) async fn coord_toggle_probe(cdp: &CdpSession, x: f64, y: f64) -> Option<String> {
    let res = cdp
        .send(
            "Runtime.evaluate",
            Some(json!({
                "expression": coord_toggle_expr(x, y),
                "returnByValue": true,
            })),
        )
        .await
        .ok()?;
    res.get("result")
        .and_then(|r| r.get("value"))
        .and_then(|v| v.as_str())
        .map(String::from)
}

/// Summarize a delta's DOM evidence. Node changes read as `+2 \u{2212}1`
/// (strong evidence a handler ran). State-only changes (surviving elements
/// whose value/checked/disabled flipped) read as `state-only (...)` - they
/// are attribute-level and can be focus/hover paint, so a verdict must not
/// sell them as a real effect. None = nothing observable changed.
pub(super) fn dom_effect_summary(delta: &PageDelta) -> Option<String> {
    if !delta.added.is_empty() || !delta.removed.is_empty() {
        Some(format!(
            "+{} \u{2212}{}",
            delta.added.len(),
            delta.removed.len()
        ))
    } else if !delta.changed.is_empty() {
        let refs: Vec<&str> = delta
            .changed
            .iter()
            .take(3)
            .map(|(r, _)| r.as_str())
            .collect();
        let more = if delta.changed.len() > 3 { ", ..." } else { "" };
        Some(format!(
            "state-only: {} ref{} ({}{}) - no nodes added/removed",
            delta.changed.len(),
            if delta.changed.len() == 1 { "" } else { "s" },
            refs.join(", "),
            more
        ))
    } else {
        None
    }
}
/// Measured evidence of what a scroll actually moved: window scroller plus
/// the scrollable element under the wheel point, sampled before and after
/// the burst. The verdict uses it to stop claiming "scrolled" on a no-op
/// (a wheel burst at the page bottom reported success and burned agent
/// steps doubting the tool).
#[derive(Debug, Clone, Default)]
pub struct ScrollReport {
    pub before_y: f64,
    pub after_y: f64,
    pub max_y: f64,
    /// Descriptor of the scrollable element under the wheel point ("" when
    /// the point is over the page only).
    pub scroller: String,
    pub scroller_before: Option<f64>,
    pub scroller_after: Option<f64>,
    /// Horizontal axis: window scrollLeft before/after and its range, plus
    /// the horizontal scroller under the wheel point (a carousel, a wide
    /// table) - a vertical-only probe reported a carousel that DID scroll as
    /// "no movement - page already at the top".
    pub before_x: f64,
    pub after_x: f64,
    pub max_x: f64,
    pub scroller_x: String,
    pub scroller_x_before: Option<f64>,
    pub scroller_x_after: Option<f64>,
}

/// Build the scroll-position probe: window scroller state on both axes + the
/// deepest vertical and horizontal scrollable elements under (cx, cy). One
/// evaluate, best-effort.
pub(super) fn scroll_probe_expr(cx: f64, cy: f64) -> String {
    let js = "(()=>{var d=document;var se=d.scrollingElement||d.documentElement;var out={y:se?se.scrollTop:0,max:Math.max(0,(se?se.scrollHeight:0)-(window.innerHeight||0)),el:'',elTop:null,x:se?se.scrollLeft:0,maxX:Math.max(0,(se?se.scrollWidth:0)-(window.innerWidth||0)),elx:'',elLeft:null};try{var desc=function(e){return e.tagName.toLowerCase()+((e.getAttribute&&e.getAttribute('id'))?('#'+String(e.getAttribute('id')).slice(0,24)):'');};var can=function(v){return v==='auto'||v==='scroll'||v==='overlay';};var hit=d.elementFromPoint(__X__,__Y__);var hops=0;while(hit&&hops<40&&(out.elTop===null||out.elLeft===null)){if(hit!==d.body&&hit!==d.documentElement){var cs=getComputedStyle(hit);if(out.elTop===null&&can(cs.overflowY)&&hit.scrollHeight>hit.clientHeight+1){out.el=desc(hit);out.elTop=hit.scrollTop;}if(out.elLeft===null&&can(cs.overflowX)&&hit.scrollWidth>hit.clientWidth+1){out.elx=desc(hit);out.elLeft=hit.scrollLeft;}}hit=hit.parentElement||(hit.getRootNode&&hit.getRootNode().host)||null;hops++;}}catch(e){}return out;})()";
    js.replace("__X__", &format!("{cx}"))
        .replace("__Y__", &format!("{cy}"))
}

/// G01/G09: observable toggle state (checked / aria-selected / aria-checked)
/// sampled around a click dispatch. `changed` requires both sides; a
/// one-sided probe still feeds the "targeted state unchanged (…)" note.
#[derive(Debug, Clone, Default)]
pub struct ToggleProbe {
    pub before: Option<String>,
    pub after: Option<String>,
}

impl ToggleProbe {
    pub(super) fn changed(&self) -> bool {
        match (&self.before, &self.after) {
            (Some(b), Some(a)) => a != b,
            _ => false,
        }
    }
}

/// Click evidence threaded into the verdict: the activation lane + attempts +
/// resolved target (ref clicks), the element under the point (coord clicks),
/// whether any lane actually dispatched (R2), and the observable toggle state
/// around the dispatch (G01/G09).
#[derive(Default)]
pub struct ClickEvidence<'a> {
    pub via: Option<(&'a str, &'a [&'a str], &'a str)>,
    /// L3: the inner control a container click was leaf-forwarded to
    /// (`button [Delete]`), so an effect is never credited to the addressed
    /// element when another control received the click.
    pub leaf: Option<&'a str>,
    pub coord_hit: Option<&'a str>,
    pub toggle: Option<&'a ToggleProbe>,
    /// True when a click was actually dispatched (mouse/js/enter/space/coord).
    pub dispatched: bool,
}

/// Verdict tail when the post-action read went unanswered (busy main thread,
/// context mid-transition): nothing was observed, so the effect is neither
/// confirmed nor denied - never "navigated", never "no observable change".
const UNANSWERED_EFFECT: &str = "effect unverified - the page did not answer the post-action read (busy or mid-navigation); observe before repeating";

/// The lane a click went through, naming the inner control when the mouse
/// lane was leaf-forwarded (L3). Only the mouse lane aims at the forwarded
/// box; js/enter/space act on the addressed element itself.
fn click_lane(via: &str, leaf: Option<&str>) -> String {
    match leaf {
        Some(inner) if via == "mouse" => format!("{via} on inner {inner}"),
        _ => via.to_string(),
    }
}

/// Verdict for a click whose only effect was a JS dialog (auto-handled).
/// A forwarded click names its control here too: an inner Delete that asks
/// confirm() is the common destructive case.
pub(super) fn dialog_verdict(via: &str, leaf: Option<&str>) -> String {
    format!(
        "outcome: dialog opened via {} (handled — see ambient)",
        click_lane(via, leaf)
    )
}

/// Compute a one-line outcome verdict from the action + delta + click info.
/// This is the M1 verdict — every act tells the agent what happened.
pub(super) fn compute_verdict(
    action: &Action,
    delta: &PageDelta,
    lpm: &LivePageModel,
    click: ClickEvidence<'_>,
    edit: Option<&EditReport>,
    scroll: Option<&ScrollReport>,
) -> String {
    let (click_via, coord_hit, toggle, dispatched) =
        (click.via, click.coord_hit, click.toggle, click.dispatched);
    match action {
        Action::ClickCoord { x, y } | Action::ClickCoordEx { x, y, .. } => {
            if delta.navigated {
                format!(
                    "outcome: navigated \u{2192} {} via coord-click({x:.0},{y:.0})",
                    shorten_url(&delta.url)
                )
            } else if let Some(eff) = dom_effect_summary(delta) {
                let note = match toggle.filter(|t| t.changed()) {
                    Some(t) => format!(
                        " - control state {} -> {}",
                        t.before.as_deref().unwrap_or("?"),
                        t.after.as_deref().unwrap_or("?")
                    ),
                    None => String::new(),
                };
                format!("outcome: dom-changed ({eff}) via coord-click({x:.0},{y:.0}){note}")
            } else if delta.content_changed {
                format!("outcome: dom-changed (content-only) via coord-click({x:.0},{y:.0})")
            } else if toggle.map(|t| t.changed()).unwrap_or(false) {
                // G09: the click flipped a control under the point (a visible
                // label toggling its hidden checkbox) with no visible DOM
                // change - the measured state IS the effect.
                let t = toggle.unwrap();
                format!(
                    "outcome: state changed ({} -> {}) via coord-click({x:.0},{y:.0}) - no visible DOM change",
                    t.before.as_deref().unwrap_or("?"),
                    t.after.as_deref().unwrap_or("?")
                )
            } else if delta.unanswered {
                format!("outcome: clicked via coord-click at {x:.0},{y:.0} - {UNANSWERED_EFFECT}")
            } else {
                let state_note = toggle
                    .and_then(|t| t.after.as_deref())
                    .map(|s| format!("; targeted state unchanged ({s})"))
                    .unwrap_or_default();
                match coord_hit {
                    Some(h) => format!(
                        "outcome: clicked (no observable DOM change) via coord-click at {x:.0},{y:.0}{state_note}; topmost there: {h}"
                    ),
                    None => format!(
                        "outcome: clicked (no observable DOM change) via coord-click at {x:.0},{y:.0}{state_note}"
                    ),
                }
            }
        }
        Action::Click { .. } | Action::ClickEx { .. } => {
            let (via, tried, tgt_meta) = click_via.unwrap_or(("", &[][..], ""));
            let via = click_lane(via, click.leaf);
            if delta.navigated {
                format!(
                    "outcome: navigated \u{2192} {} via {}",
                    shorten_url(&delta.url),
                    via
                )
            } else if let Some(eff) = dom_effect_summary(delta) {
                let note = match toggle.filter(|t| t.changed()) {
                    Some(t) => format!(
                        " - control state {} -> {}",
                        t.before.as_deref().unwrap_or("?"),
                        t.after.as_deref().unwrap_or("?")
                    ),
                    None => String::new(),
                };
                format!("outcome: dom-changed ({eff}) via {via}{note}")
            } else if delta.content_changed {
                // Mutation watcher saw DOM effects on non-actionable
                // content - text swaps, counters, live regions.
                format!("outcome: dom-changed (content-only) via {via}")
            } else if toggle.map(|t| t.changed()).unwrap_or(false) {
                // G09: the page showed no visible change, but the target's
                // own state flipped (a hidden checkbox toggled through its
                // label, a styled radio selected). That IS the effect.
                let t = toggle.unwrap();
                format!(
                    "outcome: state changed ({} -> {}) via {via} - no visible DOM change",
                    t.before.as_deref().unwrap_or("?"),
                    t.after.as_deref().unwrap_or("?")
                )
            } else if !dispatched {
                // R2: nothing was dispatched at all (every lane skipped: no
                // box, no verified focus) - the one case that earns the word
                // "no-effect". A retry is safe and may be the right move.
                no_effect_verdict(tried, tgt_meta, toggle.and_then(|t| t.after.as_deref()))
            } else if delta.unanswered {
                // Dispatched, but the read after it saw nothing: the quiet
                // verdict below would claim "no observable DOM change".
                let on = if tgt_meta.is_empty() {
                    String::new()
                } else {
                    format!(" on {tgt_meta}")
                };
                format!(
                    "outcome: clicked via {}{on} - {UNANSWERED_EFFECT}",
                    tried.join(", ")
                )
            } else if tgt_meta.is_empty() {
                clicked_quiet_verdict(tried, "", toggle.and_then(|t| t.after.as_deref()))
            } else {
                // The resolved click target is named so consumers can tell a
                // wrong-target / avenue problem from a page that rejected a
                // well-aimed click.
                clicked_quiet_verdict(tried, tgt_meta, toggle.and_then(|t| t.after.as_deref()))
            }
        }
        Action::Drag { .. } => {
            if delta.navigated {
                format!(
                    "outcome: dragged \u{2192} navigated \u{2192} {}",
                    shorten_url(&delta.url)
                )
            } else if let Some(eff) = dom_effect_summary(delta) {
                format!("outcome: dragged \u{2192} dom-changed ({eff})")
            } else if delta.content_changed {
                "outcome: dragged \u{2192} dom-changed (content-only)".to_string()
            } else {
                "outcome: dragged".to_string()
            }
        }
        Action::Check { ref_id, checked } => {
            let label = if *checked { "checked" } else { "unchecked" };
            format!("outcome: {label} {ref_id}")
        }
        Action::Type { ref_id, text } | Action::TypeAppend { ref_id, text } => {
            if let Some(rep) = edit {
                return type_verdict_text(ref_id, text, rep, lpm);
            }
            if lpm
                .element(ref_id)
                .and_then(|e| e.raw.element_type.as_deref())
                == Some("password")
            {
                return format!(
                    "outcome: password input on {ref_id} (readback unverified, value hidden)"
                );
            }
            let actual = lpm
                .element(ref_id)
                .and_then(|e| e.raw.value.as_deref())
                .unwrap_or("");
            if actual == text {
                format!("outcome: typed \u{2192} value=\"{}\"", clip(text, 40))
            } else if !actual.is_empty() {
                format!(
                    "outcome: typed \"{}\" \u{2192} value=\"{}\" (incomplete - framework may mask input)",
                    clip(text, 40), clip(actual, 40)
                )
            } else {
                format!("outcome: typed \"{}\" \u{2192} value empty (input may be framework-controlled)", clip(text, 40))
            }
        }
        Action::Clear { ref_id } => match edit {
            Some(rep) => clear_verdict_text(ref_id, rep),
            None => format!("outcome: cleared {ref_id}"),
        },
        Action::Select { option, .. } => format!("outcome: selected \"{}\"", clip(option, 40)),
        Action::Press { key } => {
            if delta.navigated {
                format!(
                    "outcome: pressed {key} \u{2192} navigated \u{2192} {}",
                    shorten_url(&delta.url)
                )
            } else if let Some(eff) = dom_effect_summary(delta) {
                format!("outcome: pressed {key} \u{2192} dom-changed ({eff})")
            } else if delta.content_changed {
                format!("outcome: pressed {key} \u{2192} dom-changed (content-only)")
            } else if delta.unanswered {
                format!("outcome: pressed {key} - {UNANSWERED_EFFECT}")
            } else {
                format!("outcome: pressed {key}")
            }
        }
        Action::Scroll { dx, dy } | Action::ScrollTarget { dx, dy, .. } => {
            scroll_verdict(*dx, *dy, scroll)
        }
        Action::Read { .. } => "outcome: read".to_string(),
        Action::Wait { condition, .. } => format!("outcome: waited ({condition})"),
        Action::Back => {
            if delta.navigated {
                format!(
                    "outcome: navigated back \u{2192} {}",
                    shorten_url(&delta.url)
                )
            } else if delta.unanswered {
                format!("outcome: back - {UNANSWERED_EFFECT}")
            } else {
                "outcome: back (no navigation)".to_string()
            }
        }
        Action::Forward => {
            if delta.navigated {
                format!(
                    "outcome: navigated forward \u{2192} {}",
                    shorten_url(&delta.url)
                )
            } else if delta.unanswered {
                format!("outcome: forward - {UNANSWERED_EFFECT}")
            } else {
                "outcome: forward (no navigation)".to_string()
            }
        }
        Action::Reload => {
            format!("outcome: reloaded {}", shorten_url(&delta.url))
        }
        Action::Hover { ref_id } => {
            if delta.navigated {
                format!(
                    "outcome: hovered {ref_id} \u{2192} navigated \u{2192} {}",
                    shorten_url(&delta.url)
                )
            } else if let Some(eff) = dom_effect_summary(delta) {
                format!("outcome: hovered {ref_id} \u{2192} dom-changed ({eff})")
            } else if delta.content_changed {
                format!("outcome: hovered {ref_id} \u{2192} dom-changed (content-only)")
            } else if delta.unanswered {
                format!("outcome: hovered {ref_id} - {UNANSWERED_EFFECT}")
            } else {
                format!("outcome: hovered {ref_id}")
            }
        }
        Action::Upload { path, .. } => format!("outcome: uploaded \"{}\"", clip(path, 40)),
        Action::UploadMany { paths, .. } => {
            format!("outcome: uploaded {} file(s)", paths.len())
        }
    }
}

/// Scroll verdict from MEASURED movement. The old unconditional "scrolled
/// (dx, dy)" claimed success when the wheel hit a boundary and nothing
/// moved; agents read the lie as a broken tool. Both axes are measured:
/// page movement first, then the nested scrollers under the wheel point,
/// then the boundary the request ran into.
pub(super) fn scroll_verdict(dx: i64, dy: i64, scroll: Option<&ScrollReport>) -> String {
    // Probe failed on this burst: claim the dispatch, not movement.
    let Some(s) = scroll else {
        return format!(
            "outcome: scroll dispatched ({dx}, {dy}) - movement not measured (probe unavailable)"
        );
    };
    let delta = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => b - a,
        _ => 0.0,
    };
    let moved = s.after_y - s.before_y;
    let moved_x = s.after_x - s.before_x;
    let el_moved = delta(s.scroller_before, s.scroller_after);
    let el_moved_x = delta(s.scroller_x_before, s.scroller_x_after);
    let name = |who: &str| {
        if who.is_empty() {
            "nested scroller".to_string()
        } else {
            who.to_string()
        }
    };
    if moved.abs() >= 1.0 || moved_x.abs() >= 1.0 {
        let mut parts = Vec::new();
        if moved.abs() >= 1.0 {
            parts.push(format!(
                "delta{moved:+.0} (y {:.0} -> {:.0})",
                s.before_y, s.after_y
            ));
        }
        if moved_x.abs() >= 1.0 {
            parts.push(format!(
                "delta x{moved_x:+.0} (x {:.0} -> {:.0})",
                s.before_x, s.after_x
            ));
        }
        format!("outcome: scrolled page {}", parts.join(", "))
    } else if el_moved.abs() >= 1.0 || el_moved_x.abs() >= 1.0 {
        let mut parts = Vec::new();
        if el_moved.abs() >= 1.0 {
            parts.push(format!("{} delta{el_moved:+.0}", name(&s.scroller)));
        }
        if el_moved_x.abs() >= 1.0 {
            parts.push(format!("{} delta x{el_moved_x:+.0}", name(&s.scroller_x)));
        }
        format!(
            "outcome: scrolled {} (page unchanged at y {:.0})",
            parts.join(", "),
            s.after_y
        )
    } else if dy == 0 && dx != 0 {
        // A horizontal-only request reports the horizontal boundary.
        if s.max_x <= 1.0 && s.scroller_x.is_empty() {
            "outcome: no movement - nothing scrolls horizontally here (the page fits the viewport width)".to_string()
        } else if dx > 0 && s.max_x > 1.0 && (s.after_x - s.max_x).abs() < 2.0 {
            format!(
                "outcome: no movement - page already at the right edge (x {:.0} of {:.0})",
                s.after_x, s.max_x
            )
        } else if dx < 0 && s.after_x <= 0.5 {
            "outcome: no movement - page already at the left edge".to_string()
        } else {
            format!(
                "outcome: no movement - wheel dispatched, nothing scrolled (x {:.0} of {:.0})",
                s.after_x, s.max_x
            )
        }
    } else if dy < 0 && s.after_y <= 0.5 {
        "outcome: no movement - page already at the top".to_string()
    } else if s.max_y <= 1.0 && s.scroller.is_empty() {
        "outcome: no movement - page is not scrollable vertically (fits viewport height)"
            .to_string()
    } else if dy > 0 && s.max_y > 1.0 && (s.after_y - s.max_y).abs() < 2.0 {
        format!(
            "outcome: no movement - page already at the bottom (y {:.0} of {:.0})",
            s.after_y, s.max_y
        )
    } else {
        format!(
            "outcome: no movement - wheel dispatched, nothing scrolled (y {:.0} of {:.0})",
            s.after_y, s.max_y
        )
    }
}

pub(super) fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n).collect();
        t.push('\u{2026}');
        t
    }
}

pub(super) fn shorten_url(u: &str) -> String {
    let s = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
        .unwrap_or(u);
    if s.len() > 80 {
        // Char-safe: page URLs can contain raw multi-byte UTF-8 and byte
        // slicing panics mid-char (crash-by-URL).
        format!("{}\u{2026}", crate::platform::truncate_utf8(s, 77))
    } else {
        s.to_string()
    }
}

/// Confirmed-absence window for `if`/`while` condition checks (v3.10). Once
/// the condition has been false this long AND the page has no requests in
/// flight, the check concludes "not present" instead of polling to the full
/// timeout — a false `if` guard or a finished `while` loop exits in ~0.8s.
pub(super) const ABSENCE_CONFIRM: Duration = Duration::from_millis(800);

/// See [`ABSENCE_CONFIRM`]. `probe = None` disables the fast path (used by
/// the `wait` action, whose timeout is a deliberate wait budget).
pub(super) fn absence_confirmed(
    absent_since: &mut Option<std::time::Instant>,
    probe: Option<&std::sync::atomic::AtomicUsize>,
) -> bool {
    let Some(counter) = probe else {
        return false;
    };
    let since = *absent_since.get_or_insert_with(std::time::Instant::now);
    since.elapsed() >= ABSENCE_CONFIRM && counter.load(std::sync::atomic::Ordering::Relaxed) == 0
}

/// Element conditions traverse visible light DOM, shadows and same-origin
/// frames, matching ONLY actionable elements (`sel`) with exact role match or
/// accessible-name match (never raw `<div>`/`<p>`/`<a>` tag substrings).
pub(crate) fn element_condition_expr(needle: &str) -> String {
    let needle_js =
        serde_json::to_string(&needle.to_lowercase()).unwrap_or_else(|_| "\"\"".to_string());
    "(()=>{const d=document;if(!d||!d.body)return false;"
        .to_string()
        + &JS_PREAMBLE
        + JS_READ_TREE
        + "const t="
        + &needle_js
        + ";let found=false;walkReadTree(d.body,n=>{if(n.nodeType!==1||!vis(n))return;if(typeof n.matches==='function'){let ok=false;try{ok=n.matches(sel);}catch(_e){}if(!ok)return;}const r=role(n);if(r==='hidden')return;const nm=name(n,true).toLowerCase();if(r===t||nm.includes(t)){found=true;return false;}});return found;})()"
}

/// Text conditions use rendered light-DOM text first; the bounded fallback
/// traverses visible shadow/iframe text, never script/style or hidden content.
pub(crate) fn text_condition_expr(needle: &str) -> String {
    let needle_js =
        serde_json::to_string(&needle.to_lowercase()).unwrap_or_else(|_| "\"\"".to_string());
    "(()=>{const d=document;if(!d||!d.body)return false;const nd="
        .to_string()
        + &needle_js
        + ";if((d.body.innerText||'').toLowerCase().includes(nd))return true;"
        + JS_READ_TREE
        + "const parts=[];walkReadTree(d.body,n=>{if(n.nodeType===3)parts.push(n.textContent);});return parts.join(' ').replace(/\\s+/g,' ').toLowerCase().includes(nd.replace(/\\s+/g,' '));})()"
}

/// Outcome of an [`eval_condition`] run (G02).
#[derive(Debug)]
pub enum CondOutcome {
    /// The condition was met within the timeout.
    Met,
    /// The timeout elapsed without the condition being met.
    Timeout,
    /// The condition cannot be evaluated deterministically: a js expression
    /// with a syntax error, or one that threw on every attempt. The message
    /// carries the underlying error — callers surface it instead of letting
    /// it masquerade as a plain timeout.
    Error(String),
}

/// First line + syntax classification of a Runtime.evaluate exception.
fn js_exception(details: &serde_json::Value) -> Option<(bool, String)> {
    let class = details
        .get("exception")
        .and_then(|e| e.get("className"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let desc = details
        .get("exception")
        .and_then(|e| e.get("description"))
        .and_then(|d| d.as_str())
        .or_else(|| details.get("text").and_then(|t| t.as_str()))
        .unwrap_or("unknown js error");
    let first = desc.lines().next().unwrap_or(desc).to_string();
    Some((
        class == "SyntaxError" || first.starts_with("SyntaxError"),
        first,
    ))
}

/// The one condition evaluator behind `wait`, `if`, `while` and `wait+else`
/// (G02). Polls until the condition is met or `timeout` elapses.
///
/// Conditions:
/// - `"title"`: page title contains `text` (case-insensitive).
/// - `"element"`: a visible actionable element whose role or name contains
///   `text` exists in the DOM.
/// - `"url"`: current URL contains `text` (case-insensitive).
/// - `"text"`: rendered page text contains `text` (case-insensitive).
/// - `"js"`: `text` evaluated as an expression is truthy. A SYNTAX error can
///   never become true and surfaces immediately ([`CondOutcome::Error`]); a
///   runtime throw before hydration is polled through — if the wait ends
///   with throws and no success, the last error is reported in the failure.
/// - `"settle"` / `"network"`: wait for DOM/network quiet; always met.
/// - anything else: not met (the agent sees an honest timeout, never a
///   false positive).
///
/// `Err` carries transport failures; `Closed` propagates so the MCP
/// self-heal can fire.
pub async fn eval_condition(
    cdp: &CdpSession,
    condition: &str,
    text: &str,
    timeout: Duration,
    absence_probe: Option<&std::sync::atomic::AtomicUsize>,
) -> Result<CondOutcome> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut absent_since: Option<std::time::Instant> = None;
    match condition {
        "title" => {
            let needle = text.to_lowercase();
            loop {
                let res = cdp
                    .send(
                        "Runtime.evaluate",
                        Some(json!({
                            "expression": "document.title",
                            "returnByValue": true,
                        })),
                    )
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    // browser died — bail instead of spinning the full timeout
                    return Err(BladeError::Closed);
                }
                let title = res
                    .ok()
                    .and_then(|r| {
                        r.get("result")
                            .and_then(|result| result.get("value"))
                            .and_then(|v| v.as_str())
                            .map(String::from)
                    })
                    .unwrap_or_default();
                if title.to_lowercase().contains(&needle) {
                    return Ok(CondOutcome::Met);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(CondOutcome::Timeout);
                }
                // v3.10: confirmed-absence fast path — `if`/`while` pass the
                // in-flight counter as the probe; `wait` passes None.
                if absence_confirmed(&mut absent_since, absence_probe) {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "selector" | "selector-gone" => {
            let want_gone = condition == "selector-gone";
            let selector = serde_json::to_string(text)?;
            // Fast path: check light DOM via querySelectorAll(s) before walking
            // shadow/iframe trees with walkReadTree (avoids full-DOM computedStyle
            // 16x/sec when the selector matches in light DOM).
            let expr = "(()=>{const d=document;if(!d||!d.documentElement)return false;".to_string()
                + &JS_PREAMBLE
                + JS_READ_TREE
                + "const s="
                + &selector
                + ";const q=d.querySelectorAll(s);for(let i=0;i<q.length;i++){if(vis(q[i]))return true;}let found=false;walkReadTree(d.documentElement,n=>{if(n.nodeType===1&&n.matches(s)&&vis(n)){found=true;return false;}});return found;})()";
            loop {
                let res = cdp
                    .eval_isolated_with_timeout(&expr, true, false, Duration::from_secs(5))
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    return Err(BladeError::Closed);
                }
                if let Ok(ref r) = res {
                    if let Some((is_syntax, message)) =
                        r.get("exceptionDetails").and_then(js_exception)
                    {
                        if is_syntax || message.contains("not a valid selector") {
                            return Ok(CondOutcome::Error(format!(
                                "selector wait failed: {message}"
                            )));
                        }
                    } else if let Some(present) = r.pointer("/result/value").and_then(|v| v.as_bool())
                    {
                        if present != want_gone {
                            return Ok(CondOutcome::Met);
                        }
                    }
                }
                if tokio::time::Instant::now() >= deadline
                    || absence_confirmed(&mut absent_since, absence_probe)
                {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "element-gone" => {
            let check = element_condition_expr(text);
            loop {
                let res = cdp
                    .eval_isolated_with_timeout(&check, true, false, Duration::from_secs(5))
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    return Err(BladeError::Closed);
                }
                if res
                    .ok()
                    .and_then(|r| r.pointer("/result/value").and_then(|v| v.as_bool()))
                    == Some(false)
                {
                    return Ok(CondOutcome::Met);
                }
                if tokio::time::Instant::now() >= deadline
                    || absence_confirmed(&mut absent_since, absence_probe)
                {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "text-gone" => {
            let check = text_condition_expr(text);
            loop {
                let res = cdp
                    .eval_isolated_with_timeout(&check, true, false, Duration::from_secs(5))
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    return Err(BladeError::Closed);
                }
                if res
                    .ok()
                    .and_then(|r| r.pointer("/result/value").and_then(|v| v.as_bool()))
                    == Some(false)
                {
                    return Ok(CondOutcome::Met);
                }
                if tokio::time::Instant::now() >= deadline
                    || absence_confirmed(&mut absent_since, absence_probe)
                {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "url-change" => {
            let initial = cdp
                .eval_isolated_with_timeout("location.href", true, false, Duration::from_secs(3))
                .await
                .ok()
                .and_then(|r| r.pointer("/result/value").and_then(|v| v.as_str()).map(String::from))
                .unwrap_or_default();
            loop {
                let res = cdp
                    .eval_isolated_with_timeout("location.href", true, false, Duration::from_secs(3))
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    return Err(BladeError::Closed);
                }
                let cur = res
                    .ok()
                    .and_then(|r| r.pointer("/result/value").and_then(|v| v.as_str()).map(String::from))
                    .unwrap_or_default();
                if !cur.is_empty() && cur != initial {
                    return Ok(CondOutcome::Met);
                }
                if tokio::time::Instant::now() >= deadline
                    || absence_confirmed(&mut absent_since, absence_probe)
                {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "element" => {
            let check = element_condition_expr(text);
            loop {
                let res = cdp
                    .send(
                        "Runtime.evaluate",
                        Some(json!({
                            "expression": &check,
                            "returnByValue": true,
                        })),
                    )
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    return Err(BladeError::Closed);
                }
                let found = res
                    .ok()
                    .and_then(|r| {
                        r.get("result")
                            .and_then(|r| r.get("value"))
                            .and_then(|v| v.as_bool())
                    })
                    .unwrap_or(false);
                if found {
                    return Ok(CondOutcome::Met);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(CondOutcome::Timeout);
                }
                // v3.10: confirmed-absence fast path — `if`/`while` pass the
                // in-flight counter as the probe; `wait` passes None.
                if absence_confirmed(&mut absent_since, absence_probe) {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "url" => {
            let needle = text.to_lowercase();
            loop {
                let res = cdp
                    .send(
                        "Runtime.evaluate",
                        Some(json!({
                            "expression": "location.href",
                            "returnByValue": true,
                        })),
                    )
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    return Err(BladeError::Closed);
                }
                let url = res
                    .ok()
                    .and_then(|r| {
                        r.get("result")
                            .and_then(|r| r.get("value"))
                            .and_then(|v| v.as_str())
                            .map(String::from)
                    })
                    .unwrap_or_default();
                if url.to_lowercase().contains(&needle) {
                    return Ok(CondOutcome::Met);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(CondOutcome::Timeout);
                }
                // v3.10: confirmed-absence fast path — `if`/`while` pass the
                // in-flight counter as the probe; `wait` passes None.
                if absence_confirmed(&mut absent_since, absence_probe) {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "text" => {
            let expr = text_condition_expr(text);
            loop {
                let res = cdp
                    .send(
                        "Runtime.evaluate",
                        Some(json!({
                            "expression": &expr,
                            "returnByValue": true,
                        })),
                    )
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    return Err(BladeError::Closed);
                }
                let found = res
                    .ok()
                    .and_then(|r| {
                        r.get("result")
                            .and_then(|r| r.get("value"))
                            .and_then(|v| v.as_bool())
                    })
                    .unwrap_or(false);
                if found {
                    return Ok(CondOutcome::Met);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(CondOutcome::Timeout);
                }
                // v3.10: confirmed-absence fast path — `if`/`while` pass the
                // in-flight counter as the probe; `wait` passes None.
                if absence_confirmed(&mut absent_since, absence_probe) {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "js" => {
            // A js wait ends one of four ways: truthy (met), a syntax error
            // (deterministic — reported immediately), throws + deadline
            // (reported WITH the last throw), or plain falsy + deadline.
            let mut last_throw: Option<String> = None;
            loop {
                let res = cdp
                    .send(
                        "Runtime.evaluate",
                        Some(json!({
                            "expression": text,
                            "returnByValue": true,
                            "awaitPromise": true,
                        })),
                    )
                    .await;
                if matches!(res, Err(BladeError::Closed)) {
                    return Err(BladeError::Closed);
                }
                let resp = res.ok();
                match resp
                    .as_ref()
                    .and_then(|r| r.get("exceptionDetails"))
                    .and_then(js_exception)
                {
                    Some((true, desc)) => {
                        // A syntax error can never become true — failing fast
                        // with the real reason beats a timeout that teaches
                        // nothing.
                        return Ok(CondOutcome::Error(format!(
                            "js expression is not valid JavaScript ({})",
                            clip(&desc, 160)
                        )));
                    }
                    Some((false, desc)) => last_throw = Some(desc),
                    None => {
                        let truthy = resp
                            .and_then(|r| {
                                let res_obj = r.get("result")?;
                                if let Some(v) = res_obj.get("value") {
                                    Some(match v {
                                        serde_json::Value::Bool(b) => *b,
                                        serde_json::Value::Null => false,
                                        serde_json::Value::Number(n) => {
                                            n.as_f64().map(|f| f != 0.0).unwrap_or(false)
                                        }
                                        serde_json::Value::String(s) => !s.is_empty(),
                                        _ => true,
                                    })
                                } else {
                                    // DOM nodes / non-serializable objects / functions have no
                                    // `value` field under returnByValue:true; treat any non-null
                                    // object or function remote object as truthy (e.g.
                                    // `document.querySelector('#ready')`).
                                    let ty = res_obj.get("type").and_then(|t| t.as_str()).unwrap_or("");
                                    let sub = res_obj.get("subtype").and_then(|t| t.as_str());
                                    Some((ty == "object" && sub != Some("null")) || ty == "function")
                                }
                            })
                            .unwrap_or(false);
                        if truthy {
                            return Ok(CondOutcome::Met);
                        }
                    }
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(match last_throw {
                        Some(t) => CondOutcome::Error(format!(
                            "js expression never became truthy and threw - last error: {}",
                            clip(&t, 160)
                        )),
                        None => CondOutcome::Timeout,
                    });
                }
                // v3.10: confirmed-absence fast path — `if`/`while` pass the
                // in-flight counter as the probe; `wait` passes None.
                if absence_confirmed(&mut absent_since, absence_probe) {
                    return Ok(match last_throw {
                        Some(t) => CondOutcome::Error(format!(
                            "js expression never became truthy and threw - last error: {}",
                            clip(&t, 160)
                        )),
                        None => CondOutcome::Timeout,
                    });
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        "network" | "network-idle" => {
            let Some(counter) = absence_probe else {
                return Ok(CondOutcome::Error(
                    "network wait requires the page request tracker".into(),
                ));
            };
            let mut quiet_since = None;
            let mut lowest = counter.load(std::sync::atomic::Ordering::Relaxed);
            let mut last_drop = tokio::time::Instant::now();
            loop {
                let cur = counter.load(std::sync::atomic::Ordering::Relaxed);
                if cur == 0 {
                    let since = *quiet_since.get_or_insert_with(tokio::time::Instant::now);
                    if since.elapsed() >= Duration::from_millis(300) {
                        return Ok(CondOutcome::Met);
                    }
                } else {
                    quiet_since = None;
                    if cur < lowest {
                        lowest = cur;
                        last_drop = tokio::time::Instant::now();
                    } else if last_drop.elapsed() >= Duration::from_millis(1500) {
                        // Plateau fallback for persistent WebSocket/SSE/long-poll
                        // connections so network-idle does not time out forever.
                        return Ok(CondOutcome::Met);
                    }
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(CondOutcome::Timeout);
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        }
        "settle" => {
            wait_for_settle(cdp, timeout).await?;
            Ok(CondOutcome::Met)
        }
        other => Ok(CondOutcome::Error(format!(
            "unknown wait condition '{other}' (valid: text, text-gone, selector, selector-gone, element, element-gone, title, url, url-change, js, settle, network, network-idle)"
        ))),
    }
}

/// Box-mode leaf-targeting: a text-resolved match is often a container (nav,
/// row, role=button wrapper) whose geometric center is empty. If the center
/// point does not land on a native control, find the nearest exposed native
/// control inside the match and click there instead. CL3 fix: the YouTube
/// account-menu / nav-wrapper no-effect bug (#15).
///
/// L3: an addressed node that is itself actionable (a native control, an
/// inline handler, or an interactive role) is clicked where it is; only a
/// same-named inner control may stand in for it (a wrapper around its own
/// button - the #15 class). Redirecting a clickable thread row onto its
/// nested Delete button fired Delete. The role alone counts: React/Vue rows
/// carry role=button with neither tabindex nor an inline handler (listeners
/// are attached from script, invisible here). `_lred` flags a redirect so
/// the verdict names it.
pub(super) const LEAF_TARGET_JS: &str = concat!(
    "var _lClick=_lbx(n);var _lht=(n.getAttribute&&(n.getAttribute('aria-label')||n.getAttribute('title')))||'';var _lhr=(n.getAttribute&&n.getAttribute('role'))||n.tagName.toLowerCase();var _lred=false;",
    "var _ltopN=doc.elementFromPoint(cx,cy);var _lNative=_lnb(_ltopN);",
    "var _lnm=null;try{var _lr0=(n.getAttribute&&n.getAttribute('role'))||'';if(_lnb(n)||typeof n.onclick==='function'||(n.hasAttribute&&n.hasAttribute('onclick'))||(/^(button|link|menuitem|menuitemcheckbox|menuitemradio|tab|option|checkbox|radio|switch|treeitem)$/.test(_lr0))){_lnm=String(name(n,false)||'').toLowerCase();}}catch(e){}",
    "if(!_lNative){var _lbest=null,_lbd=Infinity,_lcands=[];try{_lcands=deepAll(n,'button,a[href],input:not([type=hidden]),select,textarea');}catch(e){}",
    "for(var _lk=0;_lk<_lcands.length;_lk++){var _lc=_lcands[_lk];if(_lnm!==null){var _lcn='';try{_lcn=String(name(_lc,false)||'').toLowerCase();}catch(e){}if(_lcn!==_lnm)continue;}var _lrc=_lc.getBoundingClientRect();if(_lrc.width<2||_lrc.height<2)continue;var _lbn=n.getBoundingClientRect();if(!(_lrc.left<=_lbn.right&&_lrc.right>=_lbn.left))continue;var _lccx=_lrc.x+_lrc.width/2,_lccy=_lrc.y+_lrc.height/2;var _ltc=doc.elementFromPoint(_lccx,_lccy);if(!(_ltc===_lc||(_lc.contains&&_lc.contains(_ltc))))continue;var _ldd=Math.hypot(_lccx-cx,_lccy-cy);if(_ldd<_lbd){_lbd=_ldd;_lbest=_lc;}}",
    "if(_lbest){_lClick=_lbx(_lbest);_lht=(_lbest.getAttribute&&(_lbest.getAttribute('aria-label')||_lbest.textContent||_lbest.getAttribute('title')))||'';_lhr=(_lbest.getAttribute&&_lbest.getAttribute('role'))||_lbest.tagName.toLowerCase();_lred=true;}}",
);

/// Build the verdict for a click where NO activation lane dispatched (every
/// lane was skipped: no box, no verified focus). "no-effect" is reserved for
/// exactly this case (R2) - the dispatch never happened, so a retry is safe.
/// Names the resolved click target so consumers can tell a wrong-target /
/// avenue problem from a page that rejected a well-aimed click.
pub(super) fn no_effect_verdict(
    tried: &[&str],
    target_meta: &str,
    state_after: Option<&str>,
) -> String {
    let state_note = state_after
        .map(|s| format!("; targeted state unchanged ({s})"))
        .unwrap_or_default();
    if target_meta.is_empty() {
        format!(
            "outcome: no-effect (no click was dispatched: tried {}{state_note} - every activation lane was skipped)",
            tried.join(", ")
        )
    } else {
        format!(
            "outcome: no-effect (no click was dispatched: tried {} on {}{state_note} - every activation lane was skipped)",
            tried.join(", "),
            target_meta
        )
    }
}

/// Build the verdict for a click that DID dispatch but produced no observable
/// DOM change (R2). The dispatch is a fact, so the verdict says "clicked" -
/// the quiet DOM is reported as such instead of reading like the click
/// failed. Carries the dispatch-once caution: a blind re-click may be a
/// duplicate submit. The target meta doubles as the occlusion diagnostic.
pub(super) fn clicked_quiet_verdict(
    tried: &[&str],
    target_meta: &str,
    state_after: Option<&str>,
) -> String {
    let state_note = state_after
        .map(|s| format!("; targeted state unchanged ({s})"))
        .unwrap_or_default();
    if target_meta.is_empty() {
        format!(
            "outcome: clicked (no observable DOM change) via {}{state_note} - dispatched once; the element may be disabled, occluded, or hover-gated",
            tried.join(", ")
        )
    } else {
        format!(
            "outcome: clicked (no observable DOM change) via {} on {}{state_note} - dispatched once; verify state before re-clicking",
            tried.join(", "),
            target_meta
        )
    }
}
