//! The action layer (decision D5/D6): the `act` tool.
//!
//! `act` resolves a stable ref to its signature, re-locates the element in the
//! live DOM by that signature, dispatches the action via CDP, waits for the
//! page to settle (navigation or DOM mutation), then recaptures and returns the
//! delta as the observation. This closes the loop: act → observe → act.
//!
//! Design choices:
//! - **Click** uses `Input.dispatchMouseEvent` at the element's center — real
//!   mouse events, not `el.click()`. Better for stealth and for sites that
//!   listen for mousedown/mouseup, not just synthetic click.
//! - **Type** uses `Input.insertText` into a focused element — fires proper
//!   input events, works for text inputs, textareas, and contenteditable.
//! - **Select** sets the `<select>` value in-page and dispatches change —
//!   mouse-based option selection is fragile across select implementations.
//! - **Press** dispatches keyDown + keyUp via `Input.dispatchKeyEvent`.
//! - **Scroll** uses `window.scrollBy` via evaluate.
//!
//! Module map: this file is the shared core — the `Action` enum and its
//! predicates; children: `perform` (the dispatch engine: perform /
//! perform_with_network plus dispatch-time watchers), `find` (element
//! location and miss diagnostics), `input` (mouse/keyboard dispatch and
//! combos), `edit` (type/clear ladders and edit verdicts), `verdict`
//! (conditions and scroll reports).
use std::time::Duration;

mod edit;
mod find;
mod input;
mod perform;
mod upload;
mod verdict;

#[cfg(test)]
mod dom_tests;

pub(crate) use self::find::search_text;
pub use self::find::{
    find_by_selector, find_by_text, find_label_route, find_miss_diag, focus, inspect, locate_text,
    read_checked, read_text, LabelRoute, MissDiag, MissExample, SelectorDiag, SelectorLookup,
    TextLocation, TextMatch,
};
pub(crate) use self::perform::perform_targeted;
pub use self::perform::{perform, perform_with_network, MUT_WATCH};

/// An explicit press may focus its target. After typing, only the editor
/// that still holds focus may receive a follow-up key.
#[derive(Clone, Copy)]
pub(crate) enum KeyTarget<'a> {
    Focus(&'a str),
    RequireFocused(&'a str),
}
#[cfg(test)]
pub(crate) use self::verdict::{element_condition_expr, text_condition_expr};
pub use self::verdict::{eval_condition, CondOutcome};

/// Resolve the actual key before a composed type+press can change a field.
pub(crate) fn validate_key(key: &str) -> crate::error::Result<()> {
    use crate::error::BladeError::Usage;
    if let Some(combo) = input::parse_key_combo(key).map_err(Usage)? {
        input::resolve_combo_key(&combo).map_err(Usage)?;
    } else if key.chars().count() != 1 && input::named_key(key).is_none() {
        return Err(Usage(format!("unsupported key '{key}' (use a character, Enter, Tab, Escape, F1–F12, or a chord like Control+a)")));
    }
    Ok(())
}
/// The act vocabulary — the SINGLE source of truth for the MCP schema enum,
/// the batch-step vocabulary, the CLI parser AND the unknown-action error.
/// It has drifted twice before (batch/run knew only half of act's actions;
/// the CLI carried a private copy), so every consumer reads THIS list.
pub const ACT_ACTIONS: &[&str] = &[
    "click",
    "drag",
    "check",
    "uncheck",
    "type",
    "clear",
    "select",
    "press",
    "scroll",
    "navigate",
    "read",
    "wait",
    "dialog",
    "back",
    "forward",
    "reload",
    "hover",
    "upload",
    "fill",
    "batch",
    "eval",
    "pdf",
    "download",
    "collect",
    "paginate",
    "extract",
    "open-tab",
    "close-tab",
    "switch-tab",
    "save",
    "load",
];

/// The mistake a fresh agent actually makes: `{"action":"url"}` — a step
/// FIELD used as an action name. Each hint spells the correct step verbatim,
/// because "read the docs harder" is not a fix.
const ACTION_FIELD_HINTS: &[(&str, &str)] = &[
    (
        "url",
        "use {\"action\":\"navigate\",\"url\":\"https://…\"} — or pass url= ON another action to navigate first",
    ),
    ("js", "use {\"action\":\"eval\",\"js\":\"document.title\"}"),
    (
        "text",
        "use it ON an action: {\"action\":\"click\",\"text\":\"Sign in\"}",
    ),
    (
        "selector",
        "CSS addressing belongs ON an action: {\"action\":\"click\",\"selector\":\"#submit\"}",
    ),
    (
        "label",
        "use {\"action\":\"fill\",\"fields\":[{\"label\":\"Email\",\"text\":\"…\"}]}",
    ),
    ("key", "use {\"action\":\"press\",\"key\":\"Enter\"}"),
    (
        "option",
        "use {\"action\":\"select\",\"label\":\"Size\",\"option\":\"M\"}",
    ),
    (
        "fields",
        "use {\"action\":\"fill\",\"fields\":[{\"ref\":\"e3\",\"text\":\"…\"}]}",
    ),
    (
        "steps",
        "use {\"action\":\"batch\",\"steps\":[{\"action\":…}]}",
    ),
    (
        "timeout",
        "timeout is a parameter of wait/download/collect, not an action",
    ),
];

/// Build the "unknown action" error: the full vocabulary, the field hint when
/// the word is really a step field, else the nearest action name. A caller
/// that guessed wrong should be able to fix it from the error alone.
pub fn unknown_action_message(name: &str) -> String {
    let mut msg = format!(
        "unknown action: \"{name}\"\nvalid actions: {}",
        ACT_ACTIONS.join(", ")
    );
    let key = name.trim().to_lowercase();
    if let Some((_, how)) = ACTION_FIELD_HINTS.iter().find(|(f, _)| *f == key) {
        msg.push_str(&format!(
            "\nnote: \"{name}\" is a step FIELD, not an action — {how}"
        ));
        return msg;
    }
    if let Some(near) = nearest_action(&key) {
        msg.push_str(&format!("\ndid you mean \"{near}\"?"));
    }
    msg
}

/// Exact after `_`→`-` normalization, else the closest action within edit
/// distance 2 ("clcik"→click, "navigate_to"→navigate, "open tab"→open-tab).
fn nearest_action(name: &str) -> Option<&'static str> {
    let norm = name.replace('_', "-");
    if let Some(exact) = ACT_ACTIONS.iter().copied().find(|a| *a == norm) {
        return Some(exact);
    }
    let collapsed: String = norm.chars().filter(|c| c.is_alphanumeric()).collect();
    ACT_ACTIONS
        .iter()
        .copied()
        .map(|a| {
            let ac: String = a.chars().filter(|c| c.is_alphanumeric()).collect();
            (
                edit_distance(&norm, a).min(edit_distance(&collapsed, &ac)),
                a,
            )
        })
        .filter(|(d, _)| *d <= 2)
        .min_by_key(|(d, _)| *d)
        .map(|(_, a)| a)
}

/// Two-row Levenshtein — small enough to live here rather than pull a crate
/// for a typo suggestion.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

#[cfg(test)]
mod action_vocabulary_tests {
    use super::*;

    #[test]
    fn vocabulary_is_clean_and_never_collides_with_its_field_hints() {
        let mut seen = std::collections::HashSet::new();
        for a in ACT_ACTIONS {
            assert!(!a.is_empty());
            assert!(seen.insert(*a), "duplicate action in the vocabulary: {a}");
        }
        // A field hint must point at a word that is NOT an action — otherwise
        // the field hint shadows a real action and the advice would be wrong.
        for (field, _) in ACTION_FIELD_HINTS {
            assert!(
                !ACT_ACTIONS.contains(field),
                "field hint '{field}' collides with a real action"
            );
        }
    }

    #[test]
    fn unknown_action_error_teaches_the_field_mistake() {
        let msg = unknown_action_message("url");
        assert!(msg.contains("unknown action"), "{msg}");
        assert!(msg.contains("valid actions:"), "{msg}");
        assert!(
            msg.contains("step FIELD") && msg.contains("navigate"),
            "the url mistake must name the correct step: {msg}"
        );
        // Every action is listed, so the caller can pick one.
        for a in ACT_ACTIONS {
            assert!(msg.contains(a), "missing action in the list: {a}");
        }
    }

    #[test]
    fn unknown_action_error_suggests_near_misses() {
        assert!(unknown_action_message("clcik").contains("did you mean \"click\""));
        assert!(unknown_action_message("navigate_to").contains("did you mean \"navigate\""));
        assert!(unknown_action_message("open tab").contains("did you mean \"open-tab\""));
        assert!(unknown_action_message("NAVIGATE").contains("did you mean \"navigate\""));
        // Nothing close: no invented suggestion.
        assert!(!unknown_action_message("zzzzq").contains("did you mean"));
    }

    #[test]
    fn edit_distance_basics() {
        assert_eq!(edit_distance("click", "click"), 0);
        assert_eq!(edit_distance("clcik", "click"), 2);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("abc", ""), 3);
    }
}

/// What the agent can do. Few verbs, full control.
#[derive(Debug, Clone)]
pub enum Action {
    /// Click an element by its ref id.
    Click { ref_id: String },
    /// Extended click: supports right/middle button, double/triple click, and
    /// modifier keys (Alt=1, Control=2, Meta=4, Shift=8).
    ClickEx {
        ref_id: String,
        button: &'static str,
        click_count: u8,
        modifiers: u8,
    },
    /// S10: Click at exact viewport coordinates — works on cross-origin
    /// iframes, canvas, shadow DOM (anything Input-domain can reach).
    ClickCoord { x: f64, y: f64 },
    /// Extended coordinate click (button, click_count, modifiers).
    ClickCoordEx {
        x: f64,
        y: f64,
        button: &'static str,
        click_count: u8,
        modifiers: u8,
    },
    /// Smooth humanized drag-and-drop between elements or viewport coordinates.
    Drag {
        from_ref: Option<String>,
        to_ref: Option<String>,
        from_xy: Option<(f64, f64)>,
        to_xy: Option<(f64, f64)>,
    },
    /// Idempotent checkbox/radio/switch toggle verified by live readback.
    Check { ref_id: String, checked: bool },
    /// Type text into a textbox, replacing existing content.
    Type { ref_id: String, text: String },
    /// Append text into a textbox without clearing existing content first.
    TypeAppend { ref_id: String, text: String },
    /// Clear a textbox.
    Clear { ref_id: String },
    /// Select an option in a `<select>` by value or visible text.
    Select { ref_id: String, option: String },
    /// Press a key (e.g. "Enter", "Tab", "Escape", "ArrowDown").
    Press { key: String },
    /// Scroll by (dx, dy) CSS pixels.
    Scroll { dx: i64, dy: i64 },
    /// Scroll an element into view (`dx == 0 && dy == 0`) or wheel inside a
    /// specific scrollable container element (`dx != 0 || dy != 0`).
    ScrollTarget { ref_id: String, dx: i64, dy: i64 },
    /// Read the text content of a specific element by ref id.
    Read { ref_id: String },
    /// Wait for a condition: "element" (element with matching role/name appears),
    /// "title" (title contains text), "settle" (DOM stabilizes).
    Wait {
        condition: String,
        text: String,
        timeout: Duration,
    },
    /// Go back in browser history.
    Back,
    /// Go forward in browser history.
    Forward,
    /// Reload the current page.
    Reload,
    /// Hover over an element (move mouse to its center, no click).
    /// Triggers CSS :hover, hover-dropdowns, tooltips, hover-cards.
    Hover { ref_id: String },
    /// Upload a file to an `<input type="file">` element.
    Upload { ref_id: String, path: String },
    /// Upload multiple files to an `<input type="file">` element.
    UploadMany { ref_id: String, paths: Vec<String> },
}

impl Action {
    /// Returns the ref id this action targets, if any.
    pub fn ref_id(&self) -> Option<&str> {
        match self {
            Action::ClickCoord { .. } | Action::ClickCoordEx { .. } => None,
            Action::Click { ref_id }
            | Action::ClickEx { ref_id, .. }
            | Action::Check { ref_id, .. }
            | Action::Type { ref_id, .. }
            | Action::TypeAppend { ref_id, .. }
            | Action::Clear { ref_id }
            | Action::Select { ref_id, .. }
            | Action::ScrollTarget { ref_id, .. }
            | Action::Read { ref_id }
            | Action::Hover { ref_id }
            | Action::Upload { ref_id, .. }
            | Action::UploadMany { ref_id, .. } => Some(ref_id),
            Action::Drag { from_ref, .. } => from_ref.as_deref(),
            Action::Press { .. }
            | Action::Scroll { .. }
            | Action::Wait { .. }
            | Action::Back
            | Action::Forward
            | Action::Reload => None,
        }
    }

    /// True for actions that dispatch synthetic input events (or file
    /// uploads) — refused while manual control is claimed (`rb pause`), so
    /// the agent never fights the person using the browser.
    pub fn injects_input(&self) -> bool {
        matches!(
            self,
            Action::Click { .. }
                | Action::ClickEx { .. }
                | Action::ClickCoord { .. }
                | Action::ClickCoordEx { .. }
                | Action::Drag { .. }
                | Action::Check { .. }
                | Action::Type { .. }
                | Action::TypeAppend { .. }
                | Action::Clear { .. }
                | Action::Select { .. }
                | Action::Press { .. }
                | Action::Scroll { .. }
                | Action::ScrollTarget { .. }
                | Action::Hover { .. }
                | Action::Upload { .. }
                | Action::UploadMany { .. }
        )
    }

    /// True for actions the pause must refuse: input dispatch plus the
    /// page-level moves that would yank the user's context out from under
    /// them (history, reload). Reads, waits and eval stay available.
    pub fn disrupts_page(&self) -> bool {
        self.injects_input() || matches!(self, Action::Back | Action::Forward | Action::Reload)
    }
}

#[cfg(test)]
mod action_tests {
    // Regression tests for the CL3 / #15 click fix: leaf-targeting of
    // container-matched controls and the no-effect diagnostic that names the
    // resolved target. These lock the message format (which consumers parse)
    // and the em-dash-free guarantee (public-facing strings use hyphens).

    #[test]
    fn clicked_quiet_verdict_names_target_without_em_dashes() {
        let msg = super::verdict::clicked_quiet_verdict(
            &["mouse", "js", "enter"],
            "button [Account menu] (topmost=true,disabled=false)",
            None,
        );
        assert_eq!(
            msg,
            "outcome: clicked (no observable DOM change) via mouse, js, enter on button [Account menu] (topmost=true,disabled=false) - dispatched once; verify state before re-clicking"
        );
        // R2: a dispatched click must never read as a failure.
        assert!(!msg.contains("no-effect"), "dispatch happened: {msg}");
        assert!(!msg.contains('\u{2014}'), "no em-dash in public verdict");
        // Empty-target variant keeps the cause hint.
        let bare = super::verdict::clicked_quiet_verdict(&["js"], "", None);
        assert!(
            bare.ends_with(
                "- dispatched once; the element may be disabled, occluded, or hover-gated"
            ),
            "{bare}"
        );
    }

    #[test]
    fn no_effect_verdict_says_nothing_was_dispatched() {
        // R2: "no-effect" is reserved for zero dispatch (every lane skipped).
        let msg = super::verdict::no_effect_verdict(
            &["js", "mouse"],
            "button [Account menu] (topmost=true,disabled=false)",
            None,
        );
        assert_eq!(
            msg,
            "outcome: no-effect (no click was dispatched: tried js, mouse on button [Account menu] (topmost=true,disabled=false) - every activation lane was skipped)"
        );
        assert!(!msg.contains('\u{2014}'), "no em-dash in public verdict");
    }

    #[test]
    fn dom_effect_summary_distinguishes_state_only_changes() {
        use super::verdict::dom_effect_summary;
        use crate::page::refs::StateChange;
        use crate::page::PageDelta;
        // Nothing changed → None (the quiet-click path).
        assert!(dom_effect_summary(&PageDelta::default()).is_none());
        // Node change → real counts.
        let mut d = PageDelta::default();
        d.removed.push("e9".into());
        assert_eq!(dom_effect_summary(&d).unwrap(), "+0 \u{2212}1");
        // State-only change (value/checked/disabled flip) → explicitly weak:
        // this is the class that used to print a self-contradictory "(+0 -0)".
        let mut d = PageDelta::default();
        d.changed.push((
            "e2".into(),
            StateChange {
                invalid: None,
                value: None,
                disabled: None,
                checked: Some(true),
            },
        ));
        let s = dom_effect_summary(&d).unwrap();
        assert!(s.starts_with("state-only:"), "{s}");
        assert!(
            s.contains("e2") && s.contains("no nodes added/removed"),
            "{s}"
        );
    }

    /// The post-action capture the page never answered (busy main thread,
    /// context mid-transition) observed nothing: the verdict must say the
    /// effect is unverified - never "navigated" (the old url "" ingest) nor
    /// "no observable DOM change" (an empty delta that read nothing).
    #[test]
    fn verdict_after_an_unanswered_read_is_unverified() {
        use super::verdict::{compute_verdict, ClickEvidence};
        use super::Action;
        use crate::page::perception::PageCapture;
        let mut lpm = crate::page::LivePageModel::new();
        lpm.ingest(PageCapture {
            url: "https://x.test/".into(),
            title: "Fixture".into(),
            ready_state: "complete".into(),
            muts: 0,
            elements: Vec::new(),
        });
        let delta = lpm.ingest(PageCapture {
            url: String::new(),
            title: String::new(),
            ready_state: "loading".into(),
            muts: 0,
            elements: Vec::new(),
        });
        let tried = ["mouse"];
        let cases = [
            (
                Action::Click {
                    ref_id: "e1".into(),
                },
                ClickEvidence {
                    via: Some((
                        "mouse",
                        &tried[..],
                        "button [Save] (topmost=true,disabled=false)",
                    )),
                    dispatched: true,
                    ..Default::default()
                },
            ),
            (
                Action::ClickCoord { x: 5.0, y: 5.0 },
                ClickEvidence {
                    dispatched: true,
                    ..Default::default()
                },
            ),
            (
                Action::Press {
                    key: "Enter".into(),
                },
                ClickEvidence::default(),
            ),
            (Action::Back, ClickEvidence::default()),
        ];
        for (action, click) in cases {
            let v = compute_verdict(&action, &delta, &lpm, click, None, None);
            assert!(v.contains("unverified"), "{v}");
            assert!(!v.contains("navigated"), "{v}");
            assert!(!v.contains("no observable"), "{v}");
            assert!(!v.contains("no navigation"), "{v}");
        }
    }

    #[test]
    fn no_effect_verdict_falls_back_when_target_unknown() {
        let msg = super::verdict::no_effect_verdict(&["mouse"], "", None);
        assert!(
            msg.ends_with("- every activation lane was skipped)"),
            "unexpected fallback: {msg}"
        );
        assert!(!msg.contains('\u{2014}'), "no em-dash in fallback verdict");
    }

    #[test]
    fn clicked_quiet_verdict_carries_measured_state() {
        // G09: when the target's toggle state was measured and did not move,
        // the verdict says so instead of the old absolute "nothing happened".
        let msg = super::verdict::clicked_quiet_verdict(
            &["mouse"],
            "label \"Approve\" (topmost=true,disabled=false)",
            Some("checked=false"),
        );
        assert!(
            msg.contains("targeted state unchanged (checked=false)"),
            "{msg}"
        );
        assert!(msg.contains("no observable DOM change"), "{msg}");
    }

    #[test]
    fn leaf_forwarded_click_names_the_inner_control() {
        // L3: an effect produced by a leaf-forwarded mouse click is credited
        // to the inner control that received it, never silently to the
        // addressed container.
        use super::verdict::{compute_verdict, ClickEvidence};
        let lpm = crate::page::LivePageModel::new();
        let mut d = crate::page::PageDelta::default();
        d.removed.push("e9".into());
        let click = super::Action::Click {
            ref_id: "e5".into(),
        };
        let verdict = |via: &'static str, leaf: Option<&'static str>| {
            compute_verdict(
                &click,
                &d,
                &lpm,
                ClickEvidence {
                    via: Some((via, &[via][..], "")),
                    leaf,
                    coord_hit: None,
                    toggle: None,
                    dispatched: true,
                },
                None,
                None,
            )
        };
        assert_eq!(
            verdict("mouse", Some("button [Delete]")),
            "outcome: dom-changed (+0 \u{2212}1) via mouse on inner button [Delete]"
        );
        // The js lane dispatches on the addressed element itself.
        assert_eq!(
            verdict("js", Some("button [Delete]")),
            "outcome: dom-changed (+0 \u{2212}1) via js"
        );
        assert_eq!(
            verdict("mouse", None),
            "outcome: dom-changed (+0 \u{2212}1) via mouse"
        );
    }

    #[test]
    fn dialog_verdict_names_a_leaf_forwarded_control() {
        // L3: a container click forwarded to an inner Delete that calls
        // confirm() is the common destructive case; its dialog verdict must
        // name the control that received the click, like the other verdicts.
        use super::verdict::dialog_verdict;
        assert_eq!(
            dialog_verdict("mouse", Some("button [Delete]")),
            "outcome: dialog opened via mouse on inner button [Delete] (handled — see ambient)"
        );
        assert_eq!(
            dialog_verdict("js", Some("button [Delete]")),
            "outcome: dialog opened via js (handled — see ambient)"
        );
        assert_eq!(
            dialog_verdict("mouse", None),
            "outcome: dialog opened via mouse (handled — see ambient)"
        );
    }

    #[test]
    fn scroll_verdict_reports_both_axes() {
        // A-hscroll: a carousel / wide page that DID scroll horizontally was
        // reported as "no movement - page already at the top".
        use super::verdict::{scroll_verdict, ScrollReport};
        let at_rest = ScrollReport::default();
        let page_x = ScrollReport {
            after_x: 500.0,
            max_x: 3200.0,
            ..at_rest.clone()
        };
        assert_eq!(
            scroll_verdict(500, 0, Some(&page_x)),
            "outcome: scrolled page delta x+500 (x 0 -> 500)"
        );
        let carousel = ScrollReport {
            scroller_x: "div#car".into(),
            scroller_x_before: Some(0.0),
            scroller_x_after: Some(500.0),
            ..at_rest.clone()
        };
        assert_eq!(
            scroll_verdict(500, 0, Some(&carousel)),
            "outcome: scrolled div#car delta x+500 (page unchanged at y 0)"
        );
        let right_edge = ScrollReport {
            before_x: 3200.0,
            after_x: 3200.0,
            max_x: 3200.0,
            ..at_rest.clone()
        };
        assert_eq!(
            scroll_verdict(500, 0, Some(&right_edge)),
            "outcome: no movement - page already at the right edge (x 3200 of 3200)"
        );
        assert!(scroll_verdict(500, 0, Some(&at_rest)).contains("nothing scrolls horizontally"));
        // The vertical wording is unchanged (qol_probe locks it).
        let page_y = ScrollReport {
            after_y: 300.0,
            max_y: 2000.0,
            ..at_rest.clone()
        };
        assert_eq!(
            scroll_verdict(0, 300, Some(&page_y)),
            "outcome: scrolled page delta+300 (y 0 -> 300)"
        );
        let nested_y = ScrollReport {
            scroller: "div#inner-scroll".into(),
            scroller_before: Some(0.0),
            scroller_after: Some(300.0),
            ..at_rest.clone()
        };
        assert_eq!(
            scroll_verdict(0, 300, Some(&nested_y)),
            "outcome: scrolled div#inner-scroll delta+300 (page unchanged at y 0)"
        );
        let bottom = ScrollReport {
            before_y: 2000.0,
            after_y: 2000.0,
            max_y: 2000.0,
            ..at_rest.clone()
        };
        assert_eq!(
            scroll_verdict(0, 300, Some(&bottom)),
            "outcome: no movement - page already at the bottom (y 2000 of 2000)"
        );
        assert_eq!(
            scroll_verdict(0, -300, Some(&at_rest)),
            "outcome: no movement - page already at the top"
        );
        assert_eq!(
            scroll_verdict(0, 300, Some(&at_rest)),
            "outcome: no movement - page is not scrollable vertically (fits viewport height)"
        );
        assert!(scroll_verdict(0, 300, None).contains("movement not measured"));
    }

    // Guards the leaf-targeting JS fragment: the box-mode resolver must stay
    // wired into the injected script, or container-matched clicks silently
    // regress to the no-effect they were built to fix.
    #[test]
    fn leaf_target_fragment_is_present_and_em_dash_free() {
        let js = super::verdict::LEAF_TARGET_JS;
        assert!(
            js.contains("elementFromPoint"),
            "leaf-target uses hit-testing"
        );
        assert!(
            js.contains("deepAll(n,'button,a[href]"),
            "leaf-target finds native controls (shadow roots included)"
        );
        assert!(
            js.contains("_lbest"),
            "leaf-target selects nearest candidate"
        );
        assert!(js.contains("_lClick"), "leaf-target rewrites the click box");
        assert!(js.contains("_lhr"), "leaf-target rewrites the target label");
        assert!(!js.contains('\u{2014}'), "no em-dash in injected JS");
    }

    // The if/while absence fast path (v3.10): only a QUIET page counts as
    // confirmed absence, and only when a probe is supplied (wait passes None
    // and keeps its full time budget).
    #[test]
    fn absence_confirms_only_when_quiet_and_past_window() {
        let mut since = None;
        assert!(!super::verdict::absence_confirmed(&mut since, None));
        assert!(since.is_none(), "no probe must not start the absence clock");
        let (mut req, counter) = crate::page::network::Requests::new();
        req.start("a", "Fetch");
        since = Some(std::time::Instant::now() - std::time::Duration::from_millis(900));
        assert!(
            !super::verdict::absence_confirmed(&mut since, Some(&counter)),
            "busy page never confirms"
        );
        req.finish("a");
        assert!(
            super::verdict::absence_confirmed(&mut since, Some(&counter)),
            "quiet + past window confirms"
        );
    }

    // The find-by-sig script is built at runtime; a syntax error in it
    // disables every ref-targeted action at once. `node --check` guards it,
    // following the perception.rs script-check pattern (skips without node).
    #[test]
    fn find_sig_script_is_valid_js() {
        let has_node = std::process::Command::new("node")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !has_node {
            eprintln!("node not available — skipping find-sig syntax check");
            return;
        }
        for (mode, text) in [
            ("box", None),
            ("prepare", None),
            ("check", None),
            ("type", Some("hello 'quoted' text")),
            ("clear", None),
            ("selhost", None),
            ("select", Some("opt")),
            ("read", None),
            ("inspect", None),
            ("hover", None),
            ("click", None),
            ("state", None),
        ] {
            let js = super::find::find_sig_expr("0|textbox|Post text|1", mode, text, &[0])
                .expect("find-sig expr builds");
            let path = std::env::temp_dir().join(format!("bladebro-findsig-{mode}.js"));
            std::fs::write(&path, &js).expect("write js fixture");
            let out = std::process::Command::new("node")
                .arg("--check")
                .arg(&path)
                .output()
                .expect("run node --check");
            let _ = std::fs::remove_file(&path);
            assert!(
                out.status.success(),
                "find-sig ({mode}) has a JS syntax error:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        // The find-by-text script powers text addressing AND ref healing;
        // guard it the same way.
        for (q, rf, ih) in [
            ("Post text", None, false),
            ("Join the conversation", Some("textbox"), true),
        ] {
            let js = super::find::find_text_expr(q, rf, ih).expect("find-text expr builds");
            let path = std::env::temp_dir().join("bladebro-findtext.js");
            std::fs::write(&path, &js).expect("write js fixture");
            let out = std::process::Command::new("node")
                .arg("--check")
                .arg(&path)
                .output()
                .expect("run node --check");
            let _ = std::fs::remove_file(&path);
            assert!(
                out.status.success(),
                "find-text has a JS syntax error:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    // The selector matcher, the find-miss diagnostic and the coordinate
    // hit probe are injected into live pages the same way; a syntax error in
    // any of them would silently break addressing or misreport misses.
    // Guarded with node --check (skips without node).
    #[test]
    fn selector_diag_and_probe_scripts_are_valid_js() {
        let has_node = std::process::Command::new("node")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !has_node {
            eprintln!("node not available — skipping selector/diag/probe syntax checks");
            return;
        }
        let cases: Vec<(&str, String)> = vec![
            (
                "bd-select",
                super::find::find_selector_expr("#overflow-trigger").expect("selector expr"),
            ),
            (
                "bd-select2",
                super::find::find_selector_expr("[role=menuitem]").expect("selector expr"),
            ),
            (
                "bd-missdiag",
                super::find::find_miss_expr("Open user actions \"quoted\"").expect("miss expr"),
            ),
            ("bd-hitprobe", super::verdict::hit_probe_expr(216.0, 616.5)),
            (
                "bd-textloc",
                super::find::text_locate_expr("are you sure? yes").expect("text-locate expr"),
            ),
            (
                "bd-scrollprobe",
                super::verdict::scroll_probe_expr(480.0, 270.0),
            ),
            (
                "bd-labelroute",
                super::find::label_route_expr("0|checkbox|Approve|1", &[0])
                    .expect("label-route expr"),
            ),
            (
                "bd-coordtoggle",
                super::verdict::coord_toggle_expr(5.5, 6.5),
            ),
        ];
        for (name, js) in cases {
            let path = std::env::temp_dir().join(format!("bladebro-{name}.js"));
            std::fs::write(&path, &js).expect("write js fixture");
            let out = std::process::Command::new("node")
                .arg("--check")
                .arg(&path)
                .output()
                .expect("run node --check");
            let _ = std::fs::remove_file(&path);
            assert!(
                out.status.success(),
                "{name} has a JS syntax error:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn key_combos_parse_and_reject_junk() {
        use super::input::{parse_key_combo, KeyCombo};
        let c = parse_key_combo("Control+a").unwrap().expect("combo");
        assert_eq!(
            c,
            KeyCombo {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
                key: "a".into()
            }
        );
        let c = parse_key_combo("Meta+Enter").unwrap().expect("combo");
        assert!(c.meta && !c.ctrl && c.key == "Enter");
        let c = parse_key_combo("ctrl+shift+z").unwrap().expect("combo");
        assert!(c.ctrl && c.shift && c.key == "z");
        // Single characters (including '+' itself) are never chords.
        assert!(parse_key_combo("a").unwrap().is_none());
        assert!(parse_key_combo("+").unwrap().is_none());
        // Malformed chords are loud, not silently mis-dispatched.
        assert!(parse_key_combo("Control+").is_err());
        assert!(parse_key_combo("Foo+a").is_err());
    }

    #[test]
    fn combo_events_shape_native_chords() {
        use super::input::{combo_events, parse_key_combo};
        // Ctrl+A: control down, 'a' rawKeyDown (shortcuts carry no text),
        // 'a' up, control up - modifiers as a real keyboard reports them.
        let c = parse_key_combo("Control+a").unwrap().expect("combo");
        let (evs, main) = combo_events(&c).unwrap();
        assert_eq!(evs.len(), 4);
        assert_eq!(evs[0]["key"].as_str(), Some("Control"));
        assert_eq!(evs[0]["modifiers"].as_u64(), Some(2));
        assert_eq!(evs[main]["type"].as_str(), Some("rawKeyDown"));
        assert_eq!(evs[main]["key"].as_str(), Some("a"));
        assert_eq!(evs[main]["code"].as_str(), Some("KeyA"));
        assert_eq!(evs[main]["windowsVirtualKeyCode"].as_u64(), Some(65));
        assert_eq!(evs[main]["modifiers"].as_u64(), Some(2));
        assert!(evs[main].get("text").is_none());
        assert_eq!(evs[3]["key"].as_str(), Some("Control"));
        assert_eq!(evs[3]["modifiers"].as_u64(), Some(0));
        // Shift+A types the shifted glyph.
        let c = parse_key_combo("Shift+a").unwrap().expect("combo");
        let (evs, main) = combo_events(&c).unwrap();
        assert_eq!(evs[main]["type"].as_str(), Some("keyDown"));
        assert_eq!(evs[main]["key"].as_str(), Some("A"));
        assert_eq!(evs[main]["text"].as_str(), Some("A"));
        assert_eq!(evs[main]["modifiers"].as_u64(), Some(8));
        // Meta+Enter is a shortcut: no text, meta bit set.
        let c = parse_key_combo("Meta+Enter").unwrap().expect("combo");
        let (evs, main) = combo_events(&c).unwrap();
        assert_eq!(evs[main]["key"].as_str(), Some("Enter"));
        assert_eq!(evs[main]["type"].as_str(), Some("rawKeyDown"));
        assert!(evs[main].get("text").is_none());
        assert_eq!(evs[main]["modifiers"].as_u64(), Some(4));
    }

    #[test]
    fn shift_chords_report_the_us_layout_glyph() {
        // A-shift: Shift over a digit or punctuation key reports the shifted
        // glyph (US layout, the layout the whole key map assumes) - "Shift+1"
        // used to send key/text "1" with the Shift bit set.
        use super::input::{combo_events, parse_key_combo};
        for (chord, glyph, code, vk) in [
            ("Shift+1", "!", "Digit1", 49),
            ("Shift+2", "@", "Digit2", 50),
            ("Shift+0", ")", "Digit0", 48),
            ("Shift+/", "?", "Slash", 191),
            ("Shift+;", ":", "Semicolon", 186),
            ("Shift+'", "\"", "Quote", 222),
            ("Shift+[", "{", "BracketLeft", 219),
            ("Shift+`", "~", "Backquote", 192),
            ("Shift+=", "+", "Equal", 187),
            ("Shift+-", "_", "Minus", 189),
            ("Shift+a", "A", "KeyA", 65),
        ] {
            let c = parse_key_combo(chord).unwrap().expect("combo");
            let (evs, main) = combo_events(&c).unwrap();
            assert_eq!(evs[main]["key"].as_str(), Some(glyph), "{chord}");
            assert_eq!(evs[main]["text"].as_str(), Some(glyph), "{chord}");
            assert_eq!(evs[main]["code"].as_str(), Some(code), "{chord}");
            assert_eq!(
                evs[main]["windowsVirtualKeyCode"].as_u64(),
                Some(vk),
                "{chord}"
            );
            assert_eq!(evs[main]["modifiers"].as_u64(), Some(8), "{chord}");
        }
        // A shortcut keeps the shifted key name but never types text.
        let c = parse_key_combo("Control+Shift+1").unwrap().expect("combo");
        let (evs, main) = combo_events(&c).unwrap();
        assert_eq!(evs[main]["key"].as_str(), Some("!"));
        assert!(evs[main].get("text").is_none());
    }

    #[test]
    fn value_fields_verify_exact_whitespace() {
        // A-ws: "  x" typed into a field that trims reads back "x"; the
        // normalized comparison called that verified.
        use super::edit::{readback_matches, type_verdict_text, EditKind, EditReport};
        assert!(!readback_matches("input", "x", "  x"));
        assert!(!readback_matches("textarea", "a b", "a  b"));
        assert!(readback_matches("input", "  x", "  x"));
        // Rich editors reflow whitespace in innerText: still normalized.
        assert!(readback_matches("ce", "a b", "a\u{a0} b"));
        let rep = EditReport {
            kind: EditKind::Type,
            sensitive: false,
            text: "  x".into(),
            final_text: "x".into(),
            branch_text: "x".into(),
            host_kind: "input".into(),
            host_is_tgt: true,
            tgt_missing: false,
            pre_text_len: 0,
            pre_cleared: true,
            verified: false,
            set_via_js: false,
            corrected: true,
        };
        let v = type_verdict_text("e1", "  x", &rep, &crate::page::LivePageModel::new());
        assert!(v.contains("whitespace differs"), "{v}");
        assert!(!v.contains("late restore"), "{v}");
    }

    #[test]
    fn verdicts_never_outclaim_the_readback() {
        use super::edit::{clear_verdict_text, type_verdict_text, EditKind, EditReport};
        let lpm = crate::page::LivePageModel::new();
        let base = EditReport {
            kind: EditKind::Type,
            sensitive: false,
            text: "hi".into(),
            final_text: "hi".into(),
            branch_text: "hi".into(),
            host_kind: "ce".into(),
            host_is_tgt: false,
            tgt_missing: false,
            pre_text_len: 4,
            pre_cleared: true,
            verified: true,
            set_via_js: false,
            corrected: false,
        };
        // Clean replace on a framework editor: honest value + where it landed.
        let v = type_verdict_text("e4", "hi", &base, &lpm);
        assert!(v.contains("value=\"hi\""), "{v}");
        assert!(v.contains("replaced 4 chars"), "{v}");
        assert!(v.contains("landed in the focused editor"), "{v}");
        // Unverified: says so, never claims a value.
        let rep = EditReport {
            final_text: String::new(),
            verified: false,
            ..base.clone()
        };
        let v = type_verdict_text("e4", "hi", &rep, &lpm);
        assert!(v.contains("unverified"), "{v}");
        assert!(!v.contains("value=\"hi\""), "{v}");
        // Late restore caught by the final readback.
        let rep = EditReport {
            final_text: "DRAFT hi".into(),
            verified: false,
            ..base.clone()
        };
        let v = type_verdict_text("e4", "hi", &rep, &lpm);
        assert!(v.contains("DRAFT hi"), "{v}");
        assert!(v.contains("late restore"), "{v}");
        // A clear that failed never reads "cleared".
        let rep = EditReport {
            kind: EditKind::Clear,
            text: String::new(),
            final_text: "abc".into(),
            branch_text: "abc".into(),
            host_is_tgt: true,
            pre_text_len: 0,
            pre_cleared: false,
            verified: false,
            ..base.clone()
        };
        let v = clear_verdict_text("e3", &rep);
        assert!(v.contains("clear failed"), "{v}");
        assert!(!v.contains("cleared e3"), "{v}");
        // Verified clear.
        let rep = EditReport {
            final_text: String::new(),
            branch_text: String::new(),
            verified: true,
            ..base.clone()
        };
        let v = clear_verdict_text("e3", &rep);
        assert!(v.contains("cleared e3 (verified empty)"), "{v}");
    }
}

#[cfg(test)]
mod pause_gate_tests {
    use super::*;

    #[test]
    fn pause_refuses_input_and_page_moves_but_not_reads() {
        // Input dispatch.
        assert!(Action::Click {
            ref_id: "e1".into()
        }
        .disrupts_page());
        assert!(Action::ClickCoord { x: 1.0, y: 2.0 }.disrupts_page());
        assert!(Action::Type {
            ref_id: "e1".into(),
            text: "x".into()
        }
        .disrupts_page());
        assert!(Action::Upload {
            ref_id: "e1".into(),
            path: "/tmp/x".into()
        }
        .disrupts_page());
        // Page-level moves (history/reload) — they replace what the person
        // using the browser is looking at.
        assert!(Action::Back.disrupts_page());
        assert!(Action::Forward.disrupts_page());
        assert!(Action::Reload.disrupts_page());
        // Reads and waits stay available while paused.
        assert!(!Action::Read {
            ref_id: "e1".into()
        }
        .disrupts_page());
        assert!(!Action::Wait {
            condition: "settle".into(),
            text: String::new(),
            timeout: std::time::Duration::from_secs(1),
        }
        .disrupts_page());
        // `injects_input` stays exactly the input set (no navigation).
        assert!(!Action::Back.injects_input());
        assert!(!Action::Reload.injects_input());
    }
}
pub(crate) use self::input::dispatch_mouse_click;
