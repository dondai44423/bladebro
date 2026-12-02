//! `act` + `fill` handlers — the interaction surface.

use serde_json::Value;

use crate::action::Action;
use crate::error::{BladeError, Result};
use crate::page::Page;

use super::eval::handle_eval;
use super::extract::handle_collect;
use super::files::{handle_download, handle_pdf};
use super::resolve::{resolve_selector_target, resolve_selector_target_ex, resolve_text_target};
use super::run::resolve_wait_timeout;
use super::see::{handle_see, handle_see_tool};
use super::state::handle_state;

/// `act dialog` (G03): arm a bounded ONE-USE expectation that answers the
/// next matching confirm()/prompt() explicitly, or clear an armed one. The
/// safe defaults (alert/beforeunload accept; confirm/prompt cancel) apply
/// whenever nothing is armed or nothing matches.
fn handle_dialog_expect(args: &Value, page: &Page) -> Result<String> {
    let expect = args
        .get("expect")
        .and_then(|e| e.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if expect.is_empty() {
        return Err(BladeError::Usage(
            "act dialog needs expect=alert|confirm|prompt|beforeunload|any — or clear to disarm"
                .into(),
        ));
    }
    if matches!(expect.as_str(), "clear" | "off" | "none") {
        return Ok(match page.take_dialog_expect() {
            Some(prev) => format!(
                "dialog expectation cleared (was armed for '{}'; it had not fired)",
                prev.kind
            ),
            None => "no dialog expectation was armed".to_string(),
        });
    }
    if !matches!(
        expect.as_str(),
        "alert" | "confirm" | "prompt" | "beforeunload" | "any"
    ) {
        return Err(BladeError::Usage(
            "act dialog: expect must be alert, confirm, prompt, beforeunload, any (or clear)"
                .into(),
        ));
    }
    let message = args
        .get("message")
        .and_then(|m| m.as_str())
        .filter(|m| !m.is_empty())
        .map(String::from);
    if message.as_ref().is_some_and(|m| m.chars().count() > 200) {
        return Err(BladeError::Usage(
            "act dialog: message matcher too long (max 200 chars)".into(),
        ));
    }
    let prompt_text = args
        .get("prompt_text")
        .and_then(|p| p.as_str())
        .filter(|p| !p.is_empty())
        .map(String::from);
    if prompt_text.is_some() && expect != "prompt" && expect != "any" {
        return Err(BladeError::Usage(
            "act dialog: prompt_text only applies to expect=prompt (or any)".into(),
        ));
    }
    let accept = args.get("accept").and_then(|a| a.as_bool()).unwrap_or(true);
    let timeout = resolve_wait_timeout(args, 30)?;
    if timeout.as_secs() > 300 {
        return Err(BladeError::Usage("act dialog: timeout max is 300s".into()));
    }
    let origin = crate::page::origin_of(page.model().url());
    let exp = crate::page::DialogExpect {
        kind: expect.clone(),
        message,
        prompt_text,
        accept,
        deadline: std::time::Instant::now() + timeout,
        origin,
    };
    let replaced = page.set_dialog_expect(exp);
    let mut out = format!(
        "dialog expectation armed: '{}' -> {}, one use, expires in {}s",
        expect,
        if accept { "accept" } else { "cancel" },
        timeout.as_secs()
    );
    if let Some(prev) = replaced {
        out.push_str(&format!(
            " - replaced a previous unused '{}' expectation",
            prev.kind
        ));
    }
    out.push_str(
        ". Trigger the dialog now; without a match the defaults apply (alert/beforeunload accept; confirm/prompt cancel).",
    );
    Ok(out)
}

/// `fill` — multi-field forms in ONE call (type/select/checkbox-aware, with
/// a single submit dispatch). Shared by `act`, `act batch` steps, and `run`
/// steps: the step vocabulary and the act schema had drifted, which is why
/// `fill` used to be "unknown action" inside run and schema-rejected in batch.
pub async fn handle_fill(args: &Value, page: &mut Page) -> Result<String> {
    super::validate::fill(args)?;
    let fields = args
        .get("fields")
        .and_then(|f| f.as_array())
        .ok_or_else(|| BladeError::Other("fill requires 'fields' array".into()))?;
    let submit = args.get("submit").and_then(|s| s.as_str()).unwrap_or("");
    let slim = args.get("slim").and_then(Value::as_bool).unwrap_or(false);
    let mut filled_labels: Vec<String> = Vec::new();
    match handle_fill_inner(fields, submit, slim, page, &mut filled_labels).await {
        Ok(out) => Ok(out),
        Err(err) => Err(wrap_fill_partial_err(err, &filled_labels, fields.len())),
    }
}

async fn handle_fill_inner(
    fields: &[Value],
    submit: &str,
    slim: bool,
    page: &mut Page,
    filled_labels: &mut Vec<String>,
) -> Result<String> {
    let mut last_verdict = String::new();
    let mut count = 0usize;
    for field in fields {
        let f_ref = field.get("ref").and_then(|r| r.as_str()).unwrap_or("");
        let f_label = field.get("label").and_then(|l| l.as_str()).unwrap_or("");
        let f_selector = field.get("selector").and_then(|s| s.as_str()).unwrap_or("");
        let f_role = field
            .get("role")
            .and_then(|r| r.as_str())
            .filter(|r| !r.is_empty());
        let f_nth = field
            .get("nth")
            .and_then(|n| n.as_u64())
            .map(|n| n as usize);
        let f_text = field
            .get("text")
            .and_then(|t| t.as_str())
            .or_else(|| field.get("option").and_then(|o| o.as_str()))
            .unwrap_or("");
        let f_check = field.get("check").and_then(|c| c.as_bool());

        // Resolve the ref — try as-is first, then selector, then label.
        let resolved = if !f_ref.is_empty() {
            f_ref.to_string()
        } else if !f_selector.is_empty() {
            resolve_selector_target(page, f_selector, f_nth).await?
        } else if !f_label.is_empty() {
            // Don't restrict to textbox — the field could be a
            // checkbox or select. Search all actionable elements.
            resolve_text_target(page, f_label, f_role, f_nth).await?
        } else {
            continue;
        };

        page.ensure_ref(&resolved).await?;
        let display_name = if !f_label.is_empty() {
            f_label.to_string()
        } else if !f_selector.is_empty() {
            f_selector.to_string()
        } else {
            resolved.clone()
        };
        // Dispatch the right action based on element type.
        let role = page
            .model()
            .element(&resolved)
            .map(|e| e.raw.role.clone())
            .unwrap_or_default();
        if matches!(role.as_str(), "checkbox" | "radio" | "switch")
            && (field.get("text").is_some() || field.get("option").is_some())
        {
            return Err(BladeError::Usage(format!(
                "fill {resolved}: checkbox, radio and switch require check=true/false; omit all values to toggle (text/option cannot set checked state)"
            )));
        }
        if f_check.is_some() && !matches!(role.as_str(), "checkbox" | "radio" | "switch") {
            return Err(BladeError::Usage(format!(
                "fill {resolved}: check requires a checkbox, radio or switch"
            )));
        }
        if !matches!(role.as_str(), "checkbox" | "radio" | "switch")
            && field.get("text").is_none()
            && field.get("option").is_none()
        {
            return Err(BladeError::Usage(format!(
                "fill {resolved}: text or option is required; use text=\"\" to clear explicitly"
            )));
        }
        let action = match role.as_str() {
            "checkbox" | "radio" | "switch" => {
                // For checkboxes/radios: click to toggle.
                // If 'check' is specified, only click if current
                // state doesn't match desired state.
                let should_click = match f_check {
                    Some(want_checked) => {
                        let is_checked =
                            crate::action::read_checked(page.cdp_ref(), page.model(), &resolved)
                                .await?;
                        if role == "radio" && is_checked && !want_checked {
                            return Err(BladeError::Usage(format!("fill {resolved}: a checked radio cannot be unchecked by clicking it; select another option in its group")));
                        }
                        is_checked != want_checked
                    }
                    None => true, // no 'check' param → just click
                };
                if should_click {
                    Action::Click {
                        ref_id: resolved.clone(),
                    }
                } else {
                    filled_labels.push(display_name);
                    count += 1;
                    continue; // already in desired state
                }
            }
            "combobox" => Action::Select {
                ref_id: resolved.clone(),
                option: f_text.into(),
            },
            _ => {
                // Default: type into text-like fields.
                Action::Type {
                    ref_id: resolved.clone(),
                    text: f_text.into(),
                }
            }
        };
        let (_, verdict) = page.act(action).await?;
        if let Some(want) = f_check {
            if crate::action::read_checked(page.cdp_ref(), page.model(), &resolved).await? != want {
                return Err(BladeError::Other(format!("fill {resolved}: click dispatched once but check={want} was not accepted; verify state before retrying")));
            }
        }
        last_verdict = verdict;
        filled_labels.push(display_name);
        count += 1;
    }
    let last_delta = if !submit.is_empty() {
        // Support explicit selector=/ref=/text=/label= prefixes (matching
        // paginate's `next`), bare refs (`e8`), bare CSS selectors
        // (`input[type=submit]`, `#go`, `button.primary`), and bare visible
        // button text. 'Edit', 'Enter', 'Email' start with 'e' but are text.
        let resolved = if let Some(sel) = submit.strip_prefix("selector=") {
            resolve_selector_target(page, sel, None).await?
        } else if let Some(r) = submit.strip_prefix("ref=") {
            r.to_string()
        } else if let Some(t) = submit
            .strip_prefix("text=")
            .or_else(|| submit.strip_prefix("label="))
        {
            resolve_text_target(page, t, None, None).await?
        } else {
            let is_ref = submit.len() > 1
                && submit.starts_with('e')
                && submit[1..].chars().all(|c| c.is_ascii_digit());
            if is_ref {
                submit.to_string()
            } else if looks_like_css_selector(submit) {
                match resolve_selector_target(page, submit, None).await {
                    Ok(r) => r,
                    Err(BladeError::Closed) => return Err(BladeError::Closed),
                    Err(sel_err) => match resolve_text_target(page, submit, None, None).await {
                        Ok(r) => r,
                        Err(BladeError::Closed) => return Err(BladeError::Closed),
                        Err(_) => return Err(sel_err),
                    },
                }
            } else {
                resolve_text_target(page, submit, None, None).await?
            }
        };
        // Wait briefly for field validation to settle before clicking submit.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let (delta, verdict) = page
            .act(Action::Click {
                ref_id: resolved.clone(),
            })
            .await?;
        last_verdict = verdict;
        delta
    } else {
        page.recapture().await?
    };
    Ok(format!(
        "filled {count} fields\n{last_verdict}\n{}",
        if slim {
            String::new()
        } else {
            page.delta_view(&last_delta, 8000)
        }
    ))
}

/// Heuristic for unprefixed CSS selectors passed to `fill submit="..."`
/// (e.g. `input[type=submit]`, `#submit`, `.btn-primary`, `button.go`,
/// `form > button`). Plain button labels (`Submit`, `Sign in`, `v1.2`,
/// `Mr. Smith`) stay on text resolution.
fn looks_like_css_selector(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with('#') || t.starts_with('.') {
        return true;
    }
    if t.contains('[') && t.contains(']') {
        return true;
    }
    if t.contains(" > ") || t.contains(":nth") || t.contains("::") {
        return true;
    }
    if !t.contains(' ') {
        if let Some((head, tail)) = t.split_once(['.', '#']) {
            if !head.is_empty()
                && !tail.is_empty()
                && head
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && tail
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '-')
            {
                return true;
            }
        }
    }
    false
}

/// Disclose already-applied field mutations when a later field or `submit`
/// fails in `handle_fill`. Preserves `BladeError::Closed` unwrapped for crash
/// self-healing.
fn wrap_fill_partial_err(err: BladeError, filled: &[String], total: usize) -> BladeError {
    if matches!(err, BladeError::Closed) || filled.is_empty() {
        return err;
    }
    let list = filled.join(", ");
    let msg = format!(
        "fill stopped after {} of {total} field(s) were already filled ({list}): {err} (already-filled values remain on the page — inspect or submit without re-filling them)",
        filled.len()
    );
    match err {
        BladeError::Usage(_) => BladeError::Usage(msg),
        BladeError::StaleRef(_) => BladeError::StaleRef(msg),
        BladeError::ElementNotFound(_) => BladeError::ElementNotFound(msg),
        _ => BladeError::Other(msg),
    }
}

pub async fn handle_act(args: &Value, page: &mut Page) -> Result<String> {
    super::validate::act(args)?;
    let action_str = args.get("action").and_then(|a| a.as_str()).unwrap_or("");
    let ref_id = args.get("ref").and_then(|r| r.as_str()).unwrap_or("");
    let text = args.get("text").and_then(|t| t.as_str()).unwrap_or("");
    let key = args.get("key").and_then(|k| k.as_str()).unwrap_or("");
    let url = args.get("url").and_then(|u| u.as_str()).unwrap_or("");
    let dx = args.get("dx").and_then(|d| d.as_i64()).unwrap_or(0);
    let dy = args.get("dy").and_then(|d| d.as_i64()).unwrap_or(0);
    let label = args.get("label").and_then(|l| l.as_str()).unwrap_or("");
    let role_str = args.get("role").and_then(|r| r.as_str()).unwrap_or("");
    let expect = args.get("expect").and_then(|e| e.as_str()).unwrap_or("");
    let press = args.get("press").and_then(|p| p.as_str()).unwrap_or("");
    let nth = args.get("nth").and_then(|n| n.as_u64()).map(|n| n as usize);
    let selector = args.get("selector").and_then(|s| s.as_str()).unwrap_or("");
    // P1: `format:"json"` applies to eval too (it already applied to the
    // extract alias) — the eval result contract is documented on handle_eval.
    let eval_json = args.get("format").and_then(|f| f.as_str()) == Some("json");

    // Navigate first if url is given for a non-navigate action.
    // Previously url was silently ignored for fill/type/click etc.
    // causing the action to run on the wrong page.
    // Skip for actions that handle url themselves (download, collect)
    // and state ops (set-cookie uses url for cookie scope, open-tab for tab URL).
    if !url.is_empty()
        && action_str != "navigate"
        && action_str != "download"
        && action_str != "collect"
        && action_str != "state"
        && action_str != "set-cookie"
        && action_str != "cookies"
        && action_str != "del-cookie"
        && action_str != "open-tab"
        && action_str != "close-tab"
        && action_str != "switch-tab"
        && action_str != "save"
        && action_str != "load"
    {
        // Manual-control pause: this pre-navigation would yank the page out
        // from under the person — and it runs BEFORE the action, whose own
        // pause gate (`Page::act`) would never get the chance to fire.
        if crate::realbrowser::input_paused() {
            return Err(crate::realbrowser::paused_error());
        }
        if let Some(block) = args
            .get("block")
            .and_then(|b| b.as_str())
            .filter(|b| !b.is_empty())
        {
            let mask = page.set_block_classes(block).await?;
            page.remember_block_choice(url, block, mask != 0);
        }
        page.navigate(url).await?;
    }

    // Resource blocking (W1): `act navigate block=images,fonts,...`.
    // Applied before the navigation so the rules are live for the load,
    // and remembered per target domain (knowledge base).
    if action_str == "navigate" {
        if let Some(block) = args.get("block").and_then(|b| b.as_str()) {
            let mask = page.set_block_classes(block).await?;
            let target = if url.is_empty() {
                page.model().url().to_string()
            } else {
                url.to_string()
            };
            page.remember_block_choice(&target, block, mask != 0);
        }
    }

    let action = match action_str {
        "click" => {
            let button: &'static str = match args
                .get("button")
                .and_then(|b| b.as_str())
                .unwrap_or("left")
                .to_ascii_lowercase()
                .as_str()
            {
                "right" => "right",
                "middle" => "middle",
                _ => "left",
            };
            let click_count: u8 = if let Some(n) = args.get("click_count").and_then(|v| v.as_u64())
            {
                n.clamp(1, 3) as u8
            } else if args
                .get("double")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                2
            } else {
                1
            };
            let modifiers: u8 = args
                .get("modifiers")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    let mut mask = 0u8;
                    for m in arr {
                        match m.as_str().unwrap_or("").to_ascii_lowercase().as_str() {
                            "alt" | "option" => mask |= 1,
                            "control" | "ctrl" => mask |= 2,
                            "meta" | "cmd" | "command" => mask |= 4,
                            "shift" => mask |= 8,
                            _ => {}
                        }
                    }
                    mask
                })
                .unwrap_or(0);
            let extended = button != "left" || click_count != 1 || modifiers != 0;
            let cx = args.get("x").and_then(|v| v.as_f64());
            let cy = args.get("y").and_then(|v| v.as_f64());
            if let (Some(x), Some(y)) = (cx, cy) {
                if extended {
                    Action::ClickCoordEx {
                        x,
                        y,
                        button,
                        click_count,
                        modifiers,
                    }
                } else {
                    Action::ClickCoord { x, y }
                }
            } else {
                let resolved = if !ref_id.is_empty() {
                    ref_id.to_string()
                } else if !text.is_empty() {
                    let rf = (!role_str.is_empty()).then_some(role_str);
                    resolve_text_target(page, text, rf, nth).await?
                } else if !label.is_empty() {
                    let rf = (!role_str.is_empty()).then_some(role_str);
                    resolve_text_target(page, label, rf, nth).await?
                } else if !selector.is_empty() {
                    resolve_selector_target(page, selector, nth).await?
                } else {
                    return Err(BladeError::Other(
                        "click requires 'ref', 'text', 'label', 'selector', or 'x'+'y'".into(),
                    ));
                };
                if extended {
                    Action::ClickEx {
                        ref_id: resolved,
                        button,
                        click_count,
                        modifiers,
                    }
                } else {
                    Action::Click { ref_id: resolved }
                }
            }
        }
        "drag" => {
            let mut from_xy = match (
                args.get("x").and_then(|v| v.as_f64()),
                args.get("y").and_then(|v| v.as_f64()),
            ) {
                (Some(x), Some(y)) => Some((x, y)),
                _ => None,
            };
            let from_is_selector = from_xy.is_none()
                && ref_id.is_empty()
                && text.is_empty()
                && label.is_empty()
                && !selector.is_empty();
            let from_ref = if from_xy.is_some() {
                None
            } else if !ref_id.is_empty() {
                Some(ref_id.to_string())
            } else if !text.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                Some(resolve_text_target(page, text, rf, nth).await?)
            } else if !label.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                Some(resolve_text_target(page, label, rf, nth).await?)
            } else if !selector.is_empty() {
                // Drag sources are often non-button elements (cards, `draggable`
                // divs, handles): resolve ANY visible matching DOM element.
                from_xy = Some(resolve_any_selector_center(page, selector, nth).await?.0);
                None
            } else {
                return Err(BladeError::Other(
                    "drag requires source 'ref', 'text', 'label', 'selector', or 'x'+'y'".into(),
                ));
            };
            let mut to_xy = match (
                args.get("to_x").and_then(|v| v.as_f64()),
                args.get("to_y").and_then(|v| v.as_f64()),
            ) {
                (Some(x), Some(y)) => Some((x, y)),
                _ => None,
            };
            let to_ref_s = args.get("to_ref").and_then(|v| v.as_str()).unwrap_or("");
            let to_text_s = args.get("to_text").and_then(|v| v.as_str()).unwrap_or("");
            let to_label_s = args.get("to_label").and_then(|v| v.as_str()).unwrap_or("");
            let to_sel_s = args
                .get("to_selector")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let to_ref = if to_xy.is_some() {
                None
            } else if !to_ref_s.is_empty() {
                Some(to_ref_s.to_string())
            } else if !to_text_s.is_empty() {
                Some(resolve_text_target(page, to_text_s, None, None).await?)
            } else if !to_label_s.is_empty() {
                Some(resolve_text_target(page, to_label_s, None, None).await?)
            } else if !to_sel_s.is_empty() {
                // Dropzones are usually container divs, not buttons: resolve ANY
                // visible matching DOM element. If scrolling the destination
                // moved the viewport, refresh `from_xy` when it came from a
                // selector so the drag starts from its post-scroll position.
                let (pt, scrolled) = resolve_any_selector_center(page, to_sel_s, None).await?;
                to_xy = Some(pt);
                if scrolled && from_is_selector {
                    if let Ok((refreshed, _)) =
                        resolve_any_selector_center(page, selector, nth).await
                    {
                        from_xy = Some(refreshed);
                    }
                }
                None
            } else {
                return Err(BladeError::Other(
                    "drag requires destination 'to_ref', 'to_text', 'to_label', 'to_selector', or 'to_x'+'to_y'"
                        .into(),
                ));
            };
            Action::Drag {
                from_ref,
                to_ref,
                from_xy,
                to_xy,
            }
        }
        "check" | "uncheck" => {
            let resolved = if !ref_id.is_empty() {
                ref_id.to_string()
            } else if !selector.is_empty() {
                resolve_selector_target(page, selector, nth).await?
            } else if !label.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                resolve_text_target(page, label, rf, nth).await?
            } else if !text.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                resolve_text_target(page, text, rf, nth).await?
            } else {
                return Err(BladeError::Other(format!(
                    "{action_str} requires 'ref', 'label', 'selector', or 'text'"
                )));
            };
            Action::Check {
                ref_id: resolved,
                checked: action_str == "check",
            }
        }
        "type" => {
            let resolved = if !ref_id.is_empty() {
                ref_id.to_string()
            } else if !label.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                resolve_text_target(page, label, rf, nth).await?
            } else if !selector.is_empty() {
                resolve_selector_target(page, selector, nth).await?
            } else {
                return Err(BladeError::Other(
                    "type requires 'ref', 'label', or 'selector' + 'text'".into(),
                ));
            };
            if args
                .get("append")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                Action::TypeAppend {
                    ref_id: resolved,
                    text: text.into(),
                }
            } else {
                Action::Type {
                    ref_id: resolved,
                    text: text.into(),
                }
            }
        }
        "clear" => {
            // R3: label addressing works wherever click/type/fill accept it -
            // the asymmetry (label rejected here) forced an extra see call.
            let resolved = if !ref_id.is_empty() {
                ref_id.to_string()
            } else if !selector.is_empty() {
                resolve_selector_target(page, selector, nth).await?
            } else if !label.is_empty() {
                let rf = if !role_str.is_empty() {
                    Some(role_str)
                } else {
                    None
                };
                resolve_text_target(page, label, rf, nth).await?
            } else {
                return Err(BladeError::Other(
                    "clear requires 'ref', 'label', or 'selector'".into(),
                ));
            };
            Action::Clear { ref_id: resolved }
        }
        "select" => {
            let opt = args
                .get("option")
                .and_then(|o| o.as_str())
                .or_else(|| args.get("text").and_then(|t| t.as_str()))
                .unwrap_or("");
            // Label/role/nth addressing works here like click/type. The old
            // arm used ref only, so `act select "Pet" cat` resolved to an
            // EMPTY ref and failed with "stale ref: " (caught live).
            let resolved = if !ref_id.is_empty() {
                ref_id.to_string()
            } else if !label.is_empty() {
                let rf = if !role_str.is_empty() {
                    Some(role_str)
                } else {
                    None
                };
                resolve_text_target(page, label, rf, nth).await?
            } else if !selector.is_empty() {
                resolve_selector_target(page, selector, nth).await?
            } else {
                return Err(BladeError::Other(
                    "select requires 'ref', 'label', or 'selector'".into(),
                ));
            };
            Action::Select {
                ref_id: resolved,
                option: opt.into(),
            }
        }
        "press" => {
            let target = if !ref_id.is_empty() {
                Some(ref_id.to_string())
            } else if !selector.is_empty() {
                Some(resolve_selector_target(page, selector, nth).await?)
            } else if !label.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                Some(resolve_text_target(page, label, rf, nth).await?)
            } else {
                None
            };
            if let Some(target) = target {
                if crate::realbrowser::input_paused() {
                    return Err(crate::realbrowser::paused_error());
                }
                page.ensure_ref(&target).await?;
                page.activate_if_needed().await?;
                crate::action::focus(page.cdp_ref(), page.model(), &target).await?;
            }
            Action::Press { key: key.into() }
        }
        "scroll" => {
            let dir = args
                .get("direction")
                .and_then(|d| d.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let (sdx, sdy) = if dx != 0 || dy != 0 {
                (dx, dy)
            } else {
                match dir.as_str() {
                    "up" => (0, -500),
                    "down" => (0, 500),
                    "left" => (-400, 0),
                    "right" => (400, 0),
                    "top" => (0, -100_000),
                    "bottom" => (0, 100_000),
                    "into-view" => (0, 0),
                    _ => (dx, dy),
                }
            };
            let target = if !ref_id.is_empty() {
                Some(ref_id.to_string())
            } else if !selector.is_empty() {
                Some(resolve_selector_target(page, selector, nth).await?)
            } else if !label.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                Some(resolve_text_target(page, label, rf, nth).await?)
            } else if !text.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                Some(resolve_text_target(page, text, rf, nth).await?)
            } else {
                None
            };
            if let Some(target) = target {
                Action::ScrollTarget {
                    ref_id: target,
                    dx: sdx,
                    dy: sdy,
                }
            } else {
                Action::Scroll { dx: sdx, dy: sdy }
            }
        }
        "reload" => Action::Reload,
        "forward" => Action::Forward,
        "eval" => {
            // V7: JS eval. Handled inline (returns data, not delta).
            let js = args.get("js").and_then(|j| j.as_str()).unwrap_or("");
            if js.is_empty() {
                return Err(BladeError::Other("eval requires 'js'".into()));
            }
            let eval_ref = if !ref_id.is_empty() {
                ref_id.to_string()
            } else if !selector.is_empty() {
                resolve_selector_target(page, selector, nth).await?
            } else {
                String::new()
            };
            return handle_eval(page, js, &eval_ref, eval_json).await;
        }
        "pdf" => {
            // V20: export the current page as a PDF artifact.
            return handle_pdf(page, args).await;
        }
        "download" => {
            if args.get("body").and_then(Value::as_bool).unwrap_or(false) {
                return super::files::handle_body_download(args).await;
            }
            // V19: wait for the most recent download to complete.
            return handle_download(page, args).await;
        }
        "paginate" => return super::paginate::handle_paginate(args, page).await,
        "collect" => {
            // V22: auto-extract + scroll + dedupe loop. Infinite-scroll collection.
            return handle_collect(page, args).await;
        }
        "extract" => {
            // W1: `extract` is a see read, not an act mutation - accepted
            // here as an alias because the docs promise every act action
            // works in run/batch steps, and that is exactly where agents
            // wrote {"action":"extract"} (it used to die as "unknown
            // action", silently consuming an optional:true step). url= was
            // honored by the generic pre-navigation above.
            let mut see_args = args.clone();
            if see_args.get("extract").is_none() {
                if let Some(obj) = see_args.as_object_mut() {
                    obj.insert("extract".into(), serde_json::json!("auto"));
                }
            }
            return handle_see(&see_args, page).await;
        }
        "hover" => {
            let resolved = if !ref_id.is_empty() {
                ref_id.to_string()
            } else if !text.is_empty() {
                let rf = if !role_str.is_empty() {
                    Some(role_str)
                } else {
                    None
                };
                resolve_text_target(page, text, rf, nth).await?
            } else if !label.is_empty() {
                let rf = if !role_str.is_empty() {
                    Some(role_str)
                } else {
                    None
                };
                resolve_text_target(page, label, rf, nth).await?
            } else if !selector.is_empty() {
                resolve_selector_target(page, selector, nth).await?
            } else {
                return Err(BladeError::Other(
                    "hover requires 'ref', 'text', 'label', or 'selector'".into(),
                ));
            };
            Action::Hover { ref_id: resolved }
        }
        "upload" => {
            let resolved = if !ref_id.is_empty() {
                ref_id.to_string()
            } else if !selector.is_empty() {
                resolve_selector_target_ex(page, selector, nth, true).await?
            } else if !label.is_empty() {
                let rf = (!role_str.is_empty()).then_some(role_str);
                resolve_text_target(page, label, rf, nth).await?
            } else {
                return Err(BladeError::Other(
                    "upload requires 'ref', 'selector', or 'label'".into(),
                ));
            };
            if let Some(paths_arr) = args.get("paths").and_then(|v| v.as_array()) {
                let paths: Vec<String> = paths_arr
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
                Action::UploadMany {
                    ref_id: resolved,
                    paths,
                }
            } else {
                Action::Upload {
                    ref_id: resolved,
                    path: text.into(),
                }
            }
        }
        "read" => {
            let ref_id = if !ref_id.is_empty() {
                ref_id.to_string()
            } else if !selector.is_empty() {
                resolve_selector_target(page, selector, nth).await?
            } else if !label.is_empty() {
                let rf = if !role_str.is_empty() {
                    Some(role_str)
                } else {
                    None
                };
                resolve_text_target(page, label, rf, nth).await?
            } else {
                return Err(BladeError::Other(
                    "read requires 'ref' (an element id like e5 from see), 'label', or 'selector'"
                        .into(),
                ));
            };
            // Self-heal: the ref may have died since the agent saw it.
            let heal = page.ensure_ref(&ref_id).await?;
            let mut data = crate::action::inspect(page.cdp_ref(), page.model(), &ref_id).await?;
            let el = page.model().element(&ref_id);
            let role = el.map(|e| e.raw.role.clone()).unwrap_or_default();
            let name = el.map(|e| e.raw.name.clone()).unwrap_or_default();
            data["ref"] = serde_json::json!(ref_id);
            data["role"] = serde_json::json!(role);
            data["name"] = serde_json::json!(name);
            if let Some(ref note) = heal {
                data["note"] = serde_json::json!(note);
            }
            let compact = super::bounded_json(&data)?;
            if args.get("format").and_then(Value::as_str) == Some("json") {
                return Ok(compact);
            }
            if let Some(path) = serde_json::from_str::<Value>(&compact)?
                .get("artifact")
                .and_then(Value::as_str)
            {
                return Ok(format!("read: {compact}\n{}", super::artifact_hint(path)));
            }
            let text_content = data
                .get("value")
                .or_else(|| data.get("text"))
                .cloned()
                .unwrap_or(Value::Null);
            let details = data
                .as_object_mut()
                .map(|o| {
                    for key in ["value", "text", "ref", "role", "name", "note", "tag"] {
                        o.remove(key);
                    }
                    o.is_empty()
                })
                .unwrap_or(true);
            let extra = if details {
                String::new()
            } else {
                format!("  state: {data}\n")
            };
            let note = heal.map(|n| format!(" [{n}]")).unwrap_or_default();
            return Ok(format!(
                "Page: {} | phase: {} | {} actionable\n{} {} \"{}\"{}\n  text: {}\n{}",
                page.model().url(),
                page.model().phase(),
                page.model().actionables(),
                ref_id,
                role,
                name,
                note,
                text_content,
                extra
            ));
        }
        "dialog" => return handle_dialog_expect(args, page),
        "fill" => return handle_fill(args, page).await,
        "wait" => {
            let timeout = resolve_wait_timeout(args, 10)?;
            let (condition, needle) = super::run::condition_from_args(args, "settle")?;
            Action::Wait {
                condition,
                text: needle,
                timeout,
            }
        }
        "back" => Action::Back,
        "batch" => {
            // D49: run each step sequentially in this one MCP call. The key
            // token-efficiency win: the agent does see → batch([click e2,
            // type e3 "user", click e4, type e5 "pass", click e6]) → see
            // instead of 11 calls for a 5-field form. Each nested step
            // recaptures internally (no stale refs), ONE final recapture
            // renders the cumulative delta.
            let steps = args
                .get("steps")
                .and_then(|s| s.as_array())
                .ok_or_else(|| BladeError::Other("batch requires 'steps' array".into()))?;
            if steps.is_empty() {
                return Err(BladeError::Other("batch requires at least one step".into()));
            }
            let mut verdicts: Vec<String> = Vec::new();
            let mut ok_count = 0usize;
            let mut halted: Option<usize> = None;
            let start_url = page.model().url().to_string();
            let mut prev_url = start_url.clone();
            // v3.10: `see` steps turn a batch into navigate+interact+READ in
            // ONE call. Their output collects under a --- read --- section.
            let mut reads: Vec<String> = Vec::new();
            for (i, step) in steps.iter().enumerate() {
                let step_action = step
                    .get("action")
                    .and_then(|a| a.as_str())
                    .unwrap_or("unknown");
                if step_action == "see" || step_action == "extract" {
                    let mut see_args = step.clone();
                    if step_action == "extract" && see_args.get("extract").is_none() {
                        if let Some(obj) = see_args.as_object_mut() {
                            obj.insert("extract".into(), serde_json::json!("auto"));
                        }
                    }
                    if see_args.get("budget").is_none() {
                        if let Some(obj) = see_args.as_object_mut() {
                            obj.insert("budget".into(), serde_json::json!(3000));
                        }
                    }
                    // url= and block= navigate first via handle_see_tool (which
                    // already ran load/settle/capture — no duplicate settle wait).
                    let out_res: Result<String> = Box::pin(handle_see_tool(&see_args, page)).await;
                    match out_res {
                        Ok(out) => {
                            ok_count += 1;
                            let chars = out.chars().count();
                            reads.push(format!("=== {step_action} (step {}) ===\n{out}", i + 1));
                            verdicts.push(format!(
                                "step{}[{}]: {} chars",
                                i + 1,
                                step_action,
                                chars
                            ));
                        }
                        Err(BladeError::Closed) => return Err(BladeError::Closed),
                        Err(e) if super::is_dead_tab_error(&e) => return Err(e),
                        Err(e) => {
                            // optional:true continues past a failed read step
                            // like it does for every other step.
                            if step
                                .get("optional")
                                .and_then(|o| o.as_bool())
                                .unwrap_or(false)
                            {
                                verdicts.push(format!(
                                    "step{}[{}]: failed (optional): {}",
                                    i + 1,
                                    step_action,
                                    e
                                ));
                                prev_url = page.model().url().to_string();
                                continue;
                            }
                            halted = Some(i + 1);
                            verdicts.push(format!("step{}[{}]: HALT: {}", i + 1, step_action, e));
                            break;
                        }
                    }
                    prev_url = page.model().url().to_string();
                    continue;
                }
                let mut nested = step.clone();
                if args.get("slim").and_then(Value::as_bool).unwrap_or(false)
                    && nested.get("slim").is_none()
                {
                    nested["slim"] = serde_json::json!(true);
                }
                match Box::pin(handle_act(&nested, page)).await {
                    Ok(verdict) => {
                        ok_count += 1;
                        let state_op = if step_action == "state" {
                            step.get("op").and_then(Value::as_str).unwrap_or("")
                        } else {
                            step_action
                        };
                        let explicit_read =
                            matches!(step_action, "eval" | "read" | "paginate" | "collect")
                                || (step_action == "download"
                                    && step.get("body").and_then(Value::as_bool) == Some(true))
                                || matches!(
                                    state_op,
                                    "ls" | "ss" | "cookies" | "tabs" | "block" | "compress"
                                );
                        if explicit_read {
                            reads
                                .push(format!("=== {step_action} (step {}) ===\n{verdict}", i + 1));
                        }
                        let vline = if explicit_read {
                            format!("read ({} chars)", verdict.chars().count())
                        } else {
                            verdict.lines().next().unwrap_or("ok").trim().to_string()
                        };
                        let curr_url = page.model().url().to_string();
                        // Auto-settle: if this step caused navigation, give the
                        // SPA time to render and recapture for fresh refs.
                        // Without this, the next step acts on a half-rendered page.
                        if curr_url != prev_url {
                            // Settle-based (typically ~120ms) instead of a
                            // blind 200ms sleep — and content-aware.
                            // Explicit navigation already ran load, settle,
                            // network drain, re-quiet and capture. Repeating
                            // that here adds a quiet window to every page.
                            if step_action != "navigate" {
                                let _ = crate::page::wait_for_settle_with_network(
                                    page.cdp_ref(),
                                    std::time::Duration::from_millis(1200),
                                    Some(page.in_flight_ref()),
                                )
                                .await;
                                let _ = page.recapture().await;
                            }
                            verdicts.push(format!(
                                "step{}[{}]: {} (→ {})",
                                i + 1,
                                step_action,
                                vline,
                                curr_url
                            ));
                        } else {
                            verdicts.push(format!("step{}[{}]: {}", i + 1, step_action, vline));
                        }
                        prev_url = curr_url;
                    }
                    Err(BladeError::Closed) => return Err(BladeError::Closed),
                    Err(e) if super::is_dead_tab_error(&e) => return Err(e),
                    Err(e) => {
                        if step
                            .get("optional")
                            .and_then(|o| o.as_bool())
                            .unwrap_or(false)
                        {
                            verdicts.push(format!(
                                "step{}[{}]: failed (optional): {}",
                                i + 1,
                                step_action,
                                e
                            ));
                            prev_url = page.model().url().to_string();
                            continue;
                        }
                        halted = Some(i + 1);
                        verdicts.push(format!("step{}[{}]: HALT: {}", i + 1, step_action, e));
                        break;
                    }
                }
            }
            // Cumulative final delta — one render, all the changes.
            // Skip the extra DOM capture when slim=true succeeded (the view
            // is discarded anyway) or when an error already embedded state.
            let omit_view = (args.get("slim").and_then(Value::as_bool).unwrap_or(false)
                && halted.is_none())
                || verdicts
                    .iter()
                    .any(|v| v.contains("--- current page state ---"));
            let view = if omit_view {
                String::new()
            } else {
                let final_delta = page.recapture().await?;
                page.delta_view(&final_delta, 8000)
            };
            let summary = if let Some(halt) = halted {
                format!("batch stopped at step {halt} ({ok_count} ok); completed effects remain applied; verify the failed step before retrying")
            } else {
                format!("batch ({} steps, {} ok)", steps.len(), ok_count)
            };
            let reads_block = if reads.is_empty() {
                String::new()
            } else {
                format!("\nread ({}):\n{}\n", reads.len(), reads.join("\n"))
            };
            return Ok(format!(
                "{summary}\n{verdicts}{reads_block}\n{view}",
                summary = summary,
                verdicts = if verdicts.is_empty() {
                    String::new()
                } else {
                    format!("(steps: {})\n", verdicts.join(" | "))
                },
                view = view
            ));
        }
        "navigate" => {
            if crate::realbrowser::input_paused() {
                return Err(crate::realbrowser::paused_error());
            }
            let delta = page.navigate(url).await?;
            page.reset_act_turn();
            let _rt = std::time::Instant::now();
            let verdict = if delta.navigated {
                format!("outcome: navigated \u{2192} {}", page.model().url())
            } else if delta.unanswered {
                // The read after loading saw nothing: "already here" would be
                // a confident claim about a page that never answered.
                "outcome: navigation unverified - the page did not answer the post-navigation read (busy or mid-load); observe before acting".to_string()
            } else {
                "outcome: already here".to_string()
            };
            if std::env::var("NAV_TIMING").is_ok() {
                eprintln!("[nav-timing] navigate completed: {:?}", _rt.elapsed());
            }
            // Refs (budget 3000) + brief content preview (1500 chars).
            // The agent gets enough to act AND read — skipping a separate
            // see call for most tasks. For dense pages use see mode=model
            // (more refs) or mode=content (full text).
            if args.get("slim").and_then(Value::as_bool).unwrap_or(false) {
                return Ok(verdict);
            }
            let top = page.view(3000);
            if delta.navigated {
                let content = page.content(1500).await.unwrap_or_default();
                if !content.is_empty() {
                    return Ok(format!("{verdict}\n{top}\n--- content ---\n{content}"));
                }
            }
            return Ok(format!("{verdict}\n{top}"));
        }
        "state" | "open-tab" | "close-tab" | "switch-tab" | "save" | "load" | "cookies"
        | "set-cookie" => {
            // Allow state ops as action shortcuts in batch/run steps.
            let mut state_args = args.clone();
            if action_str != "state" {
                if let Some(obj) = state_args.as_object_mut() {
                    if !obj.contains_key("op") {
                        obj.insert(
                            "op".to_string(),
                            serde_json::Value::String(action_str.to_string()),
                        );
                    }
                }
            }
            return handle_state(&state_args, page).await;
        }
        _ => {
            return Err(crate::error::BladeError::Other(
                crate::action::unknown_action_message(action_str),
            ))
        }
    };

    // For scroll, the delta is useless (scrolling doesn't add/remove elements).
    // Return the full view so the agent sees what's on the page after scrolling.
    let is_scroll = matches!(action, Action::Scroll { .. } | Action::ScrollTarget { .. });

    let result = page.act(action).await;

    // If `type` had a `press` param (e.g. press="Enter"), fire the key
    // after the text is in the field. This is the most common agent
    // pattern: type a search query + Enter to submit.
    let result = if action_str == "type" && !press.is_empty() {
        match result {
            Ok((type_delta, type_verdict)) => {
                let press_result = page.act(Action::Press { key: press.into() }).await;
                match press_result {
                    Ok((press_delta, press_verdict)) => {
                        // Merge: the press result is what matters (it triggers
                        // navigation / form submit). Include the type verdict
                        // as context.
                        let merged_verdict = format!("{type_verdict} then {press_verdict}");
                        Ok((press_delta, merged_verdict))
                    }
                    Err(BladeError::Closed) => Err(BladeError::Closed),
                    Err(e) if super::is_dead_tab_error(&e) => Err(e),
                    // Press failed — return the type result with a note.
                    Err(e) => Ok((
                        type_delta,
                        format!("{type_verdict} (press {press} failed: {e})"),
                    )),
                }
            }
            other => other,
        }
    } else {
        result
    };

    match result {
        Ok((delta, verdict)) => {
            // Context pruning: increment act turn counter. Reset on navigation.
            if delta.navigated {
                page.reset_act_turn();
            } else {
                page.incr_act_turn();
            }
            // M14: Check expect param against observed outcome.
            let expect_note = if !expect.is_empty() && delta.unanswered && expect != "any" {
                // Nothing was observed: neither a match nor a "got none".
                format!(
                    "\n\u{26a0} expected {expect}: unverified (the page did not answer the read)"
                )
            } else if !expect.is_empty() {
                let observed = if delta.navigated {
                    "navigation"
                } else if !delta.is_empty() {
                    "dom-change"
                } else {
                    "none"
                };
                if expect != observed && expect != "any" {
                    format!("\n\u{26a0} expected {expect}, got {observed} \u{2014} may have hit wrong target")
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            // V13: slim mode — verdict only, no delta body. For
            // agents mid-`run` or confident in the outcome.
            let slim = args.get("slim").and_then(|s| s.as_bool()).unwrap_or(false);
            if slim {
                return Ok(format!("{verdict}{expect_note}"));
            }
            // Context pruning: progressively compress act responses.
            // Turn 0-2: full response (current behavior, budget 8000)
            // Turn 3-5: compressed (budget 3000, no content preview on nav)
            // Turn 6+: ultra-compact (verdict + one-line page state only)
            let turn = page.act_turn();
            let compress = page.compress_enabled();
            if is_scroll {
                if compress && turn >= 6 {
                    Ok(format!("{verdict}{expect_note}\n{}", page.view(500)))
                } else if compress && turn >= 3 {
                    Ok(format!("{verdict}{expect_note}\n{}", page.view(3000)))
                } else {
                    Ok(format!("{verdict}{expect_note}\n{}", page.view(8000)))
                }
            } else {
                if compress && turn >= 6 && !delta.navigated {
                    // Ultra-compact: verdict + minimal delta (changes only, tiny budget).
                    let mini = page.delta_view(&delta, 500);
                    Ok(format!("{verdict}{expect_note}\n{mini}"))
                } else if compress && turn >= 3 && !delta.navigated {
                    // Compressed: reduced delta budget, no content preview.
                    let view = page.delta_view(&delta, 3000);
                    Ok(format!("{verdict}{expect_note}\n{view}"))
                } else {
                    let view = page.delta_view(&delta, 8000);
                    if delta.navigated {
                        let content = page.content(1500).await.unwrap_or_default();
                        if !content.is_empty() {
                            Ok(format!(
                                "{verdict}{expect_note}\n{view}\n--- content ---\n{content}"
                            ))
                        } else {
                            Ok(format!("{verdict}{expect_note}\n{view}"))
                        }
                    } else {
                        Ok(format!("{verdict}{expect_note}\n{view}"))
                    }
                }
            }
        }
        // Error context: recapture and include available elements so the
        // agent doesn't need a separate `see` call to understand the failure.
        // CRITICAL: BladeError::Closed propagates UNWRAPPED — serve()
        // detects it and self-heals (relaunch + retry). Wrapping it in
        // Other would kill transparent crash recovery.
        Err(BladeError::Closed) => Err(BladeError::Closed),
        Err(e) if super::is_dead_tab_error(&e) => Err(e),
        Err(e) => {
            page.reset_act_turn();
            let _ = page.recapture().await;
            let view = page.view(3000);
            Err(crate::error::BladeError::Other(format!(
                "{e}\n\n--- current page state ---\n{view}"
            )))
        }
    }
}

/// Resolve ANY visible DOM element matching `selector` (light DOM + open shadow
/// roots + same-origin iframes), scroll it into view, and return its viewport
/// center `(cx, cy)`. Used by `act drag` so non-button elements (cards,
/// `draggable="true"` divs, dropzone containers) work seamlessly.
async fn resolve_any_selector_center(
    page: &Page,
    selector: &str,
    nth: Option<usize>,
) -> Result<((f64, f64), bool)> {
    let sel_js = serde_json::to_string(selector)?;
    let idx = nth.unwrap_or(1).saturating_sub(1);
    let expr = format!(
        r#"(()=>{{
            const sel={sel_js};
            try{{document.querySelector(sel);}}catch(e){{return {{err:'invalid CSS selector "'+sel+'": '+String(e&&e.message||e)}};}}
            const hits=[];
            function scan(root,iframes){{
                const ms=root.querySelectorAll(sel);
                for(let i=0;i<ms.length;i++){{
                    const el=ms[i];
                    const r=el.getBoundingClientRect();
                    if(r.width>0&&r.height>0)hits.push({{el,iframes}});
                }}
                const all=root.querySelectorAll('*');
                for(let i=0;i<all.length;i++){{
                    const e=all[i];
                    if(e.shadowRoot)scan(e.shadowRoot,iframes);
                    if(e.tagName==='IFRAME'){{try{{const fd=e.contentDocument;if(fd)scan(fd,iframes.concat([e]));}}catch(_e){{}}}}
                }}
            }}
            scan(document,[]);
            if(!hits.length)return {{err:'no visible element matches selector "'+sel+'"'}};
            if({idx}>=hits.length)return {{err:'nth={} out of range (only '+hits.length+' visible match(es) for "'+sel+'")'}};
            const pick=hits[{idx}];
            function frameOffset(iframes){{
                let ox=0,oy=0;
                for(let i=0;i<iframes.length;i++){{
                    const ir=iframes[i].getBoundingClientRect();
                    const cs=getComputedStyle(iframes[i]);
                    ox+=ir.left+(parseFloat(cs.borderLeftWidth)||0);
                    oy+=ir.top+(parseFloat(cs.borderTopWidth)||0);
                }}
                return [ox,oy];
            }}
            const r0=pick.el.getBoundingClientRect();
            const [ox0,oy0]=frameOffset(pick.iframes);
            const sx0=window.scrollX,sy0=window.scrollY;
            const inView=(r0.left+ox0)>=0&&(r0.right+ox0)<=window.innerWidth&&(r0.top+oy0)>=0&&(r0.bottom+oy0)<=window.innerHeight;
            if(!inView){{
                try{{pick.el.scrollIntoView({{block:'center',inline:'nearest',behavior:'instant'}});}}catch(_e){{try{{pick.el.scrollIntoView({{block:'center'}});}}catch(_e2){{}}}}
            }}
            const scrolled=window.scrollX!==sx0||window.scrollY!==sy0;
            const r=pick.el.getBoundingClientRect();
            const [ox,oy]=frameOffset(pick.iframes);
            return {{cx:r.x+ox+r.width/2,cy:r.y+oy+r.height/2,scrolled}};
        }})()"#,
        idx + 1
    );
    let res = page
        .cdp_ref()
        .eval_isolated_with_timeout(&expr, true, false, std::time::Duration::from_secs(5))
        .await?;
    let val = res
        .pointer("/result/value")
        .ok_or_else(|| BladeError::Other(format!("selector {selector:?} returned no value")))?;
    if let Some(err) = val.get("err").and_then(|v| v.as_str()) {
        return Err(BladeError::Other(err.to_string()));
    }
    let cx = val
        .get("cx")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| BladeError::Other(format!("selector {selector:?} has no bounding box")))?;
    let cy = val
        .get("cy")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| BladeError::Other(format!("selector {selector:?} has no bounding box")))?;
    let scrolled = val
        .get("scrolled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Ok(((cx, cy), scrolled))
}

#[cfg(test)]
mod fill_tests {
    use super::*;

    #[test]
    fn looks_like_css_selector_distinguishes_selectors_from_labels() {
        for sel in [
            "input[type=submit]",
            "button[type='submit']",
            "#submit-btn",
            ".btn-primary",
            "button.submit",
            "form > button",
            "button:nth-of-type(2)",
        ] {
            assert!(looks_like_css_selector(sel), "{sel} should be CSS");
        }
        for label in [
            "Submit",
            "Sign in",
            "Search",
            "v1.2",
            "Mr. Smith",
            "a@b.com",
        ] {
            assert!(!looks_like_css_selector(label), "{label} should be text");
        }
    }

    #[test]
    fn wrap_fill_partial_err_discloses_completed_fields_and_preserves_closed() {
        let filled = vec!["Search".to_string()];
        let err = wrap_fill_partial_err(BladeError::Other("no submit".into()), &filled, 1);
        let msg = err.to_string();
        assert!(
            msg.contains("1 of 1 field(s) were already filled (Search)")
                && msg.contains("no submit"),
            "{msg}"
        );
        // Zero filled fields leaves the error unwrapped.
        let untouched = wrap_fill_partial_err(BladeError::Other("boom".into()), &[], 2);
        assert_eq!(untouched.to_string(), "boom");
        // Closed must never be wrapped so crash recovery stays intact.
        assert!(matches!(
            wrap_fill_partial_err(BladeError::Closed, &filled, 2),
            BladeError::Closed
        ));
    }
}
