//! Verified text editing — type/clear with readbacks.
//!
//! Every rung of the clear ladder and every type is read back from the live
//! editing host (`EditReport`/`ClearResult`); the verdict builders render
//! those readbacks and never claim a value or a clear without one.

use std::time::Duration;

use serde_json::json;

use crate::cdp::CdpSession;
use crate::error::{BladeError, Result};
use crate::page::{perception::JS_PREAMBLE, LivePageModel};

use super::find::{find_by_sig, find_sig_expr, FoundElement};
use super::input::{dispatch_combo, dispatch_key, type_per_char, KeyCombo};
use super::verdict::clip;

/// Kind of edit an `EditReport` describes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum EditKind {
    Type,
    Append,
    Clear,
}

/// What actually happened to an edited field - the authority behind the
/// verdict. The Type/Clear arms fill it; `finalize_edit` re-reads after
/// settle (and runs at most one bounded corrective pass); `compute_verdict`
/// formats it. Every note in the verdict must be backed by a readback here.
#[derive(Debug, Clone)]
pub(super) struct EditReport {
    pub(super) kind: EditKind,
    /// Never echo automatic receipts from a password control.
    pub(super) sensitive: bool,
    /// Typed text (empty for clears).
    pub(super) text: String,
    /// Readback of the effective editing host at verdict time.
    pub(super) final_text: String,
    /// Readback right after the action (diffed against `final_text`).
    pub(super) branch_text: String,
    /// "ce" | "input" | "textarea" | "" - host kind at the last read.
    pub(super) host_kind: String,
    /// The host IS the addressed element (no framework redirect).
    pub(super) host_is_tgt: bool,
    /// The addressed element is gone (framework remounted it); the host
    /// data still describes the live editor.
    pub(super) tgt_missing: bool,
    /// Chars the field held before a replace-clear ran.
    pub(super) pre_text_len: usize,
    /// The field was empty (or verified-cleared) before typing.
    pub(super) pre_cleared: bool,
    /// Exact match (type) / empty (clear) at the last readback.
    pub(super) verified: bool,
    /// A JS setter wrote the value because key events did not register.
    /// Surfaced as an error with `trusted:false`, never as a typed verdict.
    pub(super) set_via_js: bool,
    /// A corrective pass ran (late content / failed clear retried once).
    pub(super) corrected: bool,
}

/// Outcome of a verified clear.
pub(super) struct ClearResult {
    /// The host read empty at the last readback.
    pub(super) ok: bool,
    /// Last readback of the host.
    pub(super) text: String,
    /// The host was already empty (nothing to do).
    pub(super) was_empty: bool,
    /// Why nothing was attempted: the target is disabled, or another field
    /// kept focus ("is disabled" / "did not take focus (X holds it)").
    /// Callers prefix the ref and say what was not done.
    pub(super) blocked: Option<String>,
}

impl ClearResult {
    fn empty(was_empty: bool) -> Self {
        Self {
            ok: true,
            text: String::new(),
            was_empty,
            blocked: None,
        }
    }
}

/// Normalize text for readback comparison (mirrors the JS `_tvr`).
pub(super) fn norm_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Does a host's readback show exactly the typed text? Value fields
/// (input/textarea) read back verbatim, so they must match exactly:
/// normalizing whitespace on both sides read "  x" typed into a field that
/// trims as verified (A-ws). A rich editor's innerText reflows whitespace
/// (nbsp runs, block newlines), so it compares normalized.
pub(super) fn readback_matches(host_kind: &str, got: &str, want: &str) -> bool {
    if matches!(host_kind, "input" | "textarea") {
        got == want
    } else {
        let ng = norm_text(got);
        let nw = norm_text(want);
        if ng.is_empty() && !want.is_empty() && nw.is_empty() {
            // Typing pure spaces into a CE that stayed empty must not read as verified.
            return !got.is_empty();
        }
        ng == nw
    }
}

/// A value field holds the typed content with different whitespace or mask
/// formatting (trimmed whitespace, uppercase promo codes, phone/card masks).
pub(super) fn page_reformatted(host_kind: &str, got: &str, want: &str) -> bool {
    if !matches!(host_kind, "input" | "textarea") || got == want || norm_text(got).is_empty() {
        return false;
    }
    if norm_text(got) == norm_text(want) {
        return true;
    }
    // A formatted phone/card can gain grouping marks, and a code can
    // change case. Dropped signs and decimal points change the value.
    if got.eq_ignore_ascii_case(want) {
        return true;
    }
    want.bytes().all(|b| b.is_ascii_digit())
        && !want.is_empty()
        && !got.trim_start().starts_with('-')
        && got
            .chars()
            .filter(|c| !matches!(c, ' ' | '(' | ')' | '-'))
            .eq(want.chars())
}

/// A missing or unreadable host is never evidence of an empty field.
/// Use a non-healing error after input, so a failed read cannot replay it.
pub(super) async fn check_editor(
    cdp: &CdpSession,
    sig: &str,
    frame: &[usize],
) -> Result<FoundElement> {
    let host = find_by_sig(cdp, sig, frame, "check", None).await?;
    if !host.ok || host.text.is_none() {
        return Err(BladeError::Other(
            "editor readback unverified: the field disappeared or stopped answering; inspect before retrying".into(),
        ));
    }
    Ok(host)
}

fn require_editable(host: &FoundElement) -> Result<()> {
    // A focused, renamed contenteditable can support a final readback,
    // never a destructive shortcut or corrective write to a missing target.
    if host.focused != Some(true)
        || host.tgt_missing == Some(true)
        || host.disabled == Some(true)
        || host.readonly == Some(true)
    {
        return Err(TypingTarget::lost_focus());
    }
    Ok(())
}

/// Refuse an unsupported or locked control before attempting a setter,
/// select-all or delete. A focus or readback failure stops the ladder.
pub(super) async fn clear_editable(
    cdp: &CdpSession,
    sig: &str,
    frame: &[usize],
) -> Result<ClearResult> {
    let focus = find_by_sig(cdp, sig, frame, "focus", None).await?;
    let blocked = if !focus.ok {
        Some("could not be focused".into())
    } else if focus.disabled == Some(true) {
        Some("is disabled".into())
    } else if focus.readonly == Some(true) {
        Some("is readonly".into())
    } else {
        focus
            .away
            .map(|other| format!("did not take focus ({other} holds it)"))
    };
    if blocked.is_some() {
        return Ok(ClearResult {
            ok: false,
            text: String::new(),
            was_empty: false,
            blocked,
        });
    }
    let mut host = check_editor(cdp, sig, frame).await?;
    require_editable(&host)?;
    let value = matches!(host.host_kind.as_deref(), Some("input" | "textarea"));
    if (!value && host.host_kind.as_deref() != Some("ce"))
        || matches!(
            host.input_type.as_deref(),
            Some(
                "radio"
                    | "checkbox"
                    | "button"
                    | "submit"
                    | "reset"
                    | "image"
                    | "color"
                    | "range"
                    | "file"
            )
        )
    {
        return Err(BladeError::NotInteractable(
            "clear requires a text or date field".into(),
        ));
    }
    if host.text.as_deref() == Some("") {
        return Ok(ClearResult::empty(true));
    }
    if value {
        let cleared = find_by_sig(cdp, sig, frame, "clear", None).await?;
        if !cleared.ok {
            return Err(TypingTarget::lost_focus());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        host = check_editor(cdp, sig, frame).await?;
        if host.text.as_deref() == Some("") {
            return Ok(ClearResult::empty(false));
        }
    }
    // Trusted select-all, the editing command, then a JS range selection.
    // A site may move focus on any input or key event. Verify again before
    // deleting anything and stop as soon as one attempt succeeds.
    for rung in 0..3 {
        require_editable(&host)?;
        if rung == 2 {
            let selected = find_by_sig(cdp, sig, frame, "selhost", None).await?;
            if !selected.ok {
                return Err(TypingTarget::lost_focus());
            }
        } else {
            let combo = KeyCombo {
                ctrl: !cfg!(target_os = "macos"),
                alt: false,
                shift: false,
                meta: cfg!(target_os = "macos"),
                key: "a".into(),
            };
            let commands =
                (rung == 1 || cfg!(target_os = "macos")).then(|| vec!["selectAll".to_string()]);
            dispatch_combo(cdp, &combo, commands).await?;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        host = check_editor(cdp, sig, frame).await?;
        if host.sel.unwrap_or(0) == 0 {
            continue;
        }
        require_editable(&host)?;
        dispatch_key(cdp, "Backspace").await?;
        tokio::time::sleep(Duration::from_millis(35)).await;
        host = check_editor(cdp, sig, frame).await?;
        if host.text.as_deref() == Some("") {
            return Ok(ClearResult::empty(false));
        }
    }
    if !value {
        require_editable(&host)?;
        let cleared = find_by_sig(cdp, sig, frame, "clear", None).await?;
        if !cleared.ok {
            return Err(TypingTarget::lost_focus());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        host = check_editor(cdp, sig, frame).await?;
    }
    Ok(ClearResult {
        ok: host.text.as_deref() == Some(""),
        text: host.text.unwrap_or_default(),
        was_empty: false,
        blocked: None,
    })
}

/// A short-lived handle on this edit's host. Each character checks focus
/// without rescanning the DOM. Re-resolve only when a framework remounts
/// the host; a different control taking focus must never inherit text.
pub(super) struct TypingTarget<'a> {
    cdp: &'a CdpSession,
    sig: &'a str,
    frame: &'a [usize],
    id: String,
}

impl<'a> TypingTarget<'a> {
    async fn acquire(
        cdp: &'a CdpSession,
        sig: &'a str,
        frame: &'a [usize],
        append: bool,
    ) -> Result<Self> {
        let expression = find_sig_expr(sig, "guard", append.then_some("append"), frame)?;
        let res = cdp
            .send(
                "Runtime.evaluate",
                Some(json!({"expression": expression, "returnByValue": false})),
            )
            .await?;
        let id = res.pointer("/result/objectId").and_then(|v| v.as_str());
        if let Some(id) = id {
            if res.pointer("/result/subtype").and_then(|v| v.as_str()) == Some("node") {
                return Ok(Self {
                    cdp,
                    sig,
                    frame,
                    id: id.into(),
                });
            }
            cdp.send("Runtime.releaseObject", Some(json!({"objectId":id})))
                .await?;
        }
        if res.get("exceptionDetails").is_some() {
            return Err(BladeError::Other(
                "could not verify the editor or place its caret; typing stopped".into(),
            ));
        }
        Err(Self::lost_focus())
    }

    fn lost_focus() -> BladeError {
        BladeError::NotInteractable(
            "editor lost focus, disappeared or became locked; typing stopped, inspect the field before retrying".into(),
        )
    }

    async fn release(&self) -> Result<()> {
        self.cdp
            .send("Runtime.releaseObject", Some(json!({"objectId":self.id})))
            .await?;
        Ok(())
    }

    pub(super) async fn verify(&mut self) -> Result<()> {
        let response = self
            .cdp
            .send(
                "Runtime.callFunctionOn",
                Some(json!({
                    "objectId": self.id,
                    "functionDeclaration": include_str!("js/typing_focus.js"),
                    "returnByValue": true,
                })),
            )
            .await?;
        match response.pointer("/result/value") {
            Some(serde_json::Value::Bool(true)) => Ok(()),
            Some(serde_json::Value::Null) => {
                let next = Self::acquire(self.cdp, self.sig, self.frame, false).await?;
                let old = std::mem::replace(self, next);
                old.release().await
            }
            _ => Err(Self::lost_focus()),
        }
    }
}

pub(super) enum TypeMode {
    Fresh,
    Replace,
    Append,
}

/// Pin the editor *before* clearing. An unlabeled contenteditable's name
/// can be its own text, so its signature changes as soon as it empties.
pub(super) async fn type_text(
    cdp: &CdpSession,
    sig: &str,
    frame: &[usize],
    text: &str,
    mode: TypeMode,
) -> Result<()> {
    const PER_CHAR_MAX: usize = 80;
    let mut target =
        TypingTarget::acquire(cdp, sig, frame, matches!(mode, TypeMode::Append)).await?;
    let result = async {
        if matches!(mode, TypeMode::Replace) {
            let cl = clear_editable(cdp, sig, frame).await?;
            if !cl.ok {
                return Err(BladeError::NotInteractable(
                    "field could not be cleared; no new text typed".into(),
                ));
            }
            if !text.is_empty() {
                target.verify().await?;
            }
        }
        if text.is_empty() {
            return Ok(());
        }
        // Literal Tab/Enter can focus a different input or submit a form.
        // Commit control characters as text, like a paste.
        if text.len() <= PER_CHAR_MAX && text.bytes().all(|b| matches!(b, b' '..=b'~')) {
            type_per_char(cdp, text, &mut target).await
        } else {
            cdp.send("Input.insertText", Some(json!({ "text": text })))
                .await
                .map(|_| ())
        }
    }
    .await;
    let released = target.release().await;
    result.and(released)
}

/// Finalize only against a live host. A restored draft can require one
/// corrective pass. Never clear and replay an append, rewrite a field
/// that rejected the input, or send keys after focus left the editor.
pub(super) async fn finalize_edit(
    rep: &mut EditReport,
    cdp: &CdpSession,
    sig: &str,
    frame: &[usize],
) -> Result<()> {
    let mut read = check_editor(cdp, sig, frame).await?;
    rep.host_kind = read.host_kind.take().unwrap_or_default();
    rep.host_is_tgt = read.host_is_tgt.unwrap_or(false);
    rep.tgt_missing = read.tgt_missing.unwrap_or(false);
    rep.sensitive |= read.input_type.as_deref() == Some("password");
    rep.final_text = read.text.take().unwrap_or_default();
    match rep.kind {
        EditKind::Type | EditKind::Append => {
            rep.verified = readback_matches(&rep.host_kind, &rep.final_text, &rep.text);
            if !rep.verified
                && rep.kind == EditKind::Type
                && !rep.sensitive
                && !rep.set_via_js
                && !rep.final_text.is_empty()
                && (rep.host_kind == "ce"
                    || rep.branch_text == rep.text
                    || rep.final_text.contains(&rep.text))
                && !page_reformatted(&rep.host_kind, &rep.final_text, &rep.text)
            {
                require_editable(&read)?;
                type_text(cdp, sig, frame, &rep.text, TypeMode::Replace).await?;
                rep.corrected = true;
                for _ in 0..3 {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    let after = check_editor(cdp, sig, frame).await?;
                    rep.sensitive |= after.input_type.as_deref() == Some("password");
                    rep.final_text = after.text.unwrap_or_default();
                    rep.verified = readback_matches(&rep.host_kind, &rep.final_text, &rep.text);
                    if rep.verified {
                        break;
                    }
                }
            }
        }
        EditKind::Clear => {
            if !rep.final_text.is_empty() && rep.branch_text.is_empty() {
                require_editable(&read)?;
                let cl = clear_editable(cdp, sig, frame).await?;
                rep.final_text = cl.text;
                rep.corrected = true;
                rep.verified = cl.ok;
            } else {
                rep.verified = rep.final_text.is_empty();
            }
        }
    }
    Ok(())
}
/// Find a ref (different from `target`) whose captured value equals
/// `final_text` - the "where did the text actually land" lookup for
/// framework editors whose wrapper and editor are separate elements.
pub(super) fn landed_ref_excluding(
    lpm: &LivePageModel,
    target: &str,
    final_text: &str,
) -> Option<String> {
    let want = norm_text(final_text);
    if want.is_empty() {
        return None;
    }
    lpm.elements()
        .iter()
        .find(|e| {
            e.ref_id != target
                && e.raw.role == "textbox"
                && norm_text(e.raw.value.as_deref().unwrap_or("")) == want
        })
        .map(|e| e.ref_id.clone())
}

/// Type verdict from the verified report. `edit: None` callers keep the
/// capture-based fallback in `compute_verdict`.
pub(super) fn type_verdict_text(
    ref_id: &str,
    text: &str,
    rep: &EditReport,
    lpm: &LivePageModel,
) -> String {
    if rep.sensitive {
        return if rep.verified {
            format!("outcome: typed into {ref_id} (password verified, value hidden)")
        } else {
            format!("outcome: password readback mismatch on {ref_id} (value hidden)")
        };
    }
    let want = norm_text(&rep.text);
    let got = norm_text(&rep.final_text);
    if rep.verified && got == want {
        let mut s = format!(
            "outcome: typed \"{}\" → value=\"{}\"",
            clip(text, 40),
            clip(&rep.final_text, 40)
        );
        if rep.kind == EditKind::Append {
            s.push_str(" (appended)");
        } else if rep.pre_text_len > 0 {
            s.push_str(&format!(" (replaced {} chars)", rep.pre_text_len));
        }
        if rep.corrected {
            s.push_str(" (after a retry)");
        }
        if rep.tgt_missing || !rep.host_is_tgt {
            match landed_ref_excluding(lpm, ref_id, &rep.final_text) {
                Some(l) => s.push_str(&format!(" (landed in {l}: the live editor)")),
                None => s.push_str(" (landed in the focused editor)"),
            }
        }
        if !rep.corrected && norm_text(&rep.branch_text) != got {
            s.push_str(" (settled late)");
        }
        s
    } else if !got.is_empty() && got == want {
        // Same words, different whitespace: the page trimmed or reformatted
        // what was typed - not the exact value asked for.
        format!(
            "outcome: typed \"{}\" → value=\"{}\" (whitespace differs: the page reformatted the input)",
            clip(text, 40),
            clip(&rep.final_text, 40)
        )
    } else if page_reformatted(&rep.host_kind, &rep.final_text, &rep.text) {
        format!(
            "outcome: typed \"{}\" → value=\"{}\" (page reformatted the input)",
            clip(text, 40),
            clip(&rep.final_text, 40)
        )
    } else if !got.is_empty() && got.contains(&want) {
        let why = if rep.pre_cleared {
            "content changed after typing (late restore?)"
        } else {
            "field had existing content (clear did not empty it)"
        };
        format!(
            "outcome: typed \"{}\" → value=\"{}\" ({why})",
            clip(text, 40),
            clip(&rep.final_text, 40)
        )
    } else if !got.is_empty() {
        format!(
            "outcome: typed \"{}\" → value=\"{}\" (readback mismatch)",
            clip(text, 40),
            clip(&rep.final_text, 40)
        )
    } else {
        format!(
            "outcome: typed \"{}\" → readback unverified (the editor shows no readable text; it may hydrate late)",
            clip(text, 40)
        )
    }
}

/// Clear verdict from the verified report.
pub(super) fn clear_verdict_text(ref_id: &str, rep: &EditReport) -> String {
    if rep.verified {
        let mut s = format!("outcome: cleared {ref_id} (verified empty)");
        if rep.corrected {
            s.push_str(" (draft restored and was cleared again)");
        } else if !rep.host_is_tgt || rep.tgt_missing {
            s.push_str(" (live editor)");
        }
        s
    } else if rep.sensitive {
        format!("outcome: clear failed on {ref_id} (password value hidden)")
    } else {
        format!(
            "outcome: clear failed - still contains \"{}\" ({} chars)",
            clip(&rep.final_text, 40),
            rep.final_text.chars().count()
        )
    }
}
/// Build the script that derives the CURRENT sig of the focused editable —
/// same algorithm (deepAll order, `role|name|rank`) the model and
/// find-by-sig use, so the result resolves in churn-free terms. Used after a
/// collapsed composer expands: the strip unmounts and rank churn across
/// hydrations would strand the captured strip sig. Descends
/// `shadowRoot.activeElement` chains: a shadow-internal focus resolves to
/// the real editor, not its host.
pub(super) fn editor_sig_expr() -> String {
    "(()=>{const d=document;var a=d.activeElement;var _g=0;while(a&&a.shadowRoot&&a.shadowRoot.activeElement&&_g<20){a=a.shadowRoot.activeElement;_g++;}if(!a)return '';".to_string()
        + &JS_PREAMBLE
        + "try{const ce=a.isContentEditable||(a.getAttribute&&a.getAttribute('contenteditable')==='true');const ta=a.tagName==='TEXTAREA';const ip=a.tagName==='INPUT'&&a.type!=='hidden';if(!ce&&!ta&&!ip)return '';}catch(_e){return '';}"
        + "const all=deepAll(d,sel);const counts={};let hit='';"
        + "for(let i=0;i<all.length;i++){const n=all[i];const r=role(n);if(r==='hidden')continue;const snm=name(n,false);const key=r+'\\u0000'+snm;counts[key]=(counts[key]||0)+1;if(n===a){hit='|'+r+'|'+snm+'|'+counts[key];}}"
        + "return hit;})()"
}
