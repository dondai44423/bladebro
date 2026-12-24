//! The act dispatch engine: resolve the ref, dispatch via CDP, wait for
//! settle, recapture and return the delta + verdict — `perform` /
//! `perform_with_network`, plus the dispatch-time watchers (`MUT_WATCH`,
//! `sub_fires`). Split from the `action` core.

use crate::page::NetworkActivity;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::cdp::CdpSession;
use crate::error::{BladeError, Result};
use crate::page::perception::JS_PREAMBLE;
use crate::page::{capture, wait_for_settle_with_network, LivePageModel, PageDelta, RouteSettle};

use super::edit::*;
use super::find::*;
use super::input::*;
use super::verdict::*;

use super::{Action, KeyTarget};

/// Perform an action against the page, then recapture and return the delta.
///
/// This is the core of the `act` tool. It:
/// 1. Resolves the ref → signature from the LPM (if the action targets a ref).
/// 2. Starts a `Page.frameNavigated` listener (in case the action navigates).
/// 3. Dispatches the action via CDP.
/// 4. Waits for settle.
/// 5. Recaptures and returns the delta.
pub async fn perform(
    cdp: &CdpSession,
    lpm: &mut LivePageModel,
    action: &Action,
    last_mouse: &Arc<std::sync::Mutex<Option<(f64, f64)>>>,
) -> Result<(PageDelta, String)> {
    perform_with_network(cdp, lpm, action, None, None, last_mouse).await
}

/// Mutation watcher: installed before an action dispatch so the next
/// capture can report whether the DOM actually changed — including changes
/// to non-actionable content (text swaps, counters, live regions) that the
/// actionable-element delta cannot see. Reset happens inside the capture
/// script after it reads the count. No attributes: class/animation churn
/// would flood the counter on animated pages.
///
/// 2026-10-07: a MutationObserver watching only the document cannot see
/// inside a shadow root or a same-origin iframe (platform limitation), so
/// a shadow button that swapped its own text read as `no-effect` while the
/// very same response's capture showed the new name. The watcher now
/// attaches the same observer to every open shadow root and same-origin
/// iframe document (a bounded walk finds them, and childList records keep
/// new subtrees in step), so the mutation count covers exactly the tree
/// the capture can read — light DOM, shadows, and iframes.
///
/// v3.9: state lives under Symbol-keyed window slots (invisible to
/// Object.keys / for-in / `'name' in window` probes). The old
/// `window.__blade_muts` / `__blade_mo` string properties named the tool
/// outright on every page after the first action — a one-line detection.
pub const MUT_WATCH: &str = "(function(){var K=Symbol.for('m'),O=Symbol.for('n');var c=window[K];if(!c){c={n:0};try{window[K]=c;}catch(e){return;}if(!window[O]){try{var left=2000;var seen=new WeakSet();var mo=null;var obs=function(r){try{if(!r||seen.has(r)||left<=0)return;seen.add(r);mo.observe(r,{childList:true,subtree:true,characterData:true});left--;}catch(e){}};var scan=function(node){try{if(!node)return;if(node.shadowRoot)obs(node.shadowRoot);if(node.tagName==='IFRAME'){var fd0=null;try{fd0=node.contentDocument;}catch(e){}if(fd0&&fd0.documentElement)scanDoc(fd0);}var all=null;try{all=node.querySelectorAll('*');}catch(e){return;}for(var i=0;i<all.length;i++){if(left<=0)return;var el=all[i];var sr=el.shadowRoot;if(sr&&!seen.has(sr)){obs(sr);scan(sr);}if(el.tagName==='IFRAME'){var fd=null;try{fd=el.contentDocument;}catch(e){}if(fd&&fd.documentElement)scanDoc(fd);}}}catch(e){}};var scanDoc=function(doc){try{if(!doc)return;var dr=doc.documentElement||doc;obs(dr);scan(dr);}catch(e){}};mo=new MutationObserver(function(l){c.n+=l.length;if(left<=0)return;for(var i=0;i<l.length;i++){var r=l[i];if(r.type==='childList'&&r.addedNodes){for(var j=0;j<r.addedNodes.length;j++){var nd=r.addedNodes[j];if(nd&&nd.nodeType===1){scan(nd);}}}}});window[O]=mo;scanDoc(document);}catch(e){}}}c.n=0;})();";

/// Eagerly-subscribed event waiter. `cdp.wait_for` subscribes LAZILY
/// on first poll — events fired between creation and poll (a
/// synchronous alert() during a click dispatch) are silently missed.
/// Create the subscription with `cdp.subscribe()` BEFORE dispatching,
/// then poll it with this.
async fn sub_fires(
    sub: &mut crate::cdp::SessionSubscription,
    method: &str,
) -> Arc<serde_json::Value> {
    loop {
        match sub.recv().await {
            Ok(ev)
                if ev.method == method
                    && (method != "Page.frameNavigated"
                        || (ev.params.get("frame").is_some()
                            && ev.params.pointer("/frame/parentId").is_none())) =>
            {
                return ev.params
            }
            Ok(_) => continue,
            // A closed bus (browser gone) never fires. Park instead of
            // returning, so a select over two subscriptions can't read the
            // closure as one of its events; callers bound this wait with a
            // timeout and their next command reports the closed transport.
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                std::future::pending::<()>().await
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
        }
    }
}
#[derive(Default)]
struct Observation {
    document_changed: bool,
    dialog: bool,
    settled: bool,
}

/// Watch for commits and dialogs while measuring quiet. A commit discards
/// the previous document's measurement, even if both events are queued.
async fn observe_action(
    cdp: &CdpSession,
    in_flight: Option<&NetworkActivity>,
    route: Option<&crate::page::RouteEpoch>,
    nav: &mut crate::cdp::SessionSubscription,
    dialog: Option<&mut crate::cdp::SessionSubscription>,
    watch_ms: u64,
    settle_ms: u64,
) -> Result<Observation> {
    let mut result = Observation::default();
    let quiet = if watch_ms > 0 {
        let wait_dialog = async {
            match dialog {
                Some(rx) => sub_fires(rx, "Page.javascriptDialogOpening").await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = wait_dialog => {
                result.dialog = true;
                None
            },
            _ = sub_fires(nav, "Page.frameNavigated") => {
                result.document_changed = true;
                cdp.reset_isolated();
                crate::page::wait_for_load(cdp, Duration::from_secs(10)).await?;
                None
            },
            report = crate::page::perception::wait_for_settle_adaptive(
                cdp, Duration::from_millis(watch_ms + settle_ms), in_flight, false, watch_ms
            ) => Some(report?.settled),
        }
    } else {
        None
    };
    // A pushState can leave a quiet, old document behind. Only the route
    // guard can confirm the replacement content in that case.
    let route_state = match route {
        Some(r) => r.settle(cdp, in_flight, crate::page::ROUTE_BUDGET).await,
        None => RouteSettle::Unchanged,
    };
    result.settled = match (route_state, quiet) {
        (RouteSettle::Settled, _) => true,
        (RouteSettle::Unsettled, _) => false,
        (_, Some(confirmed)) => confirmed,
        (_, None) if settle_ms == 0 => true,
        (_, None) => {
            wait_for_settle_with_network(cdp, Duration::from_millis(settle_ms), in_flight).await?
        }
    };
    Ok(result)
}

async fn observe_delta(
    cdp: &CdpSession,
    lpm: &mut LivePageModel,
    in_flight: Option<&NetworkActivity>,
    settled: bool,
) -> Result<PageDelta> {
    let mut delta = lpm.ingest(capture(cdp).await?);
    if !settled
        || in_flight.is_some_and(|n| {
            let state = n.snapshot();
            state.uncertain || state.critical != 0
        })
    {
        lpm.mark_settling(&mut delta);
    }
    Ok(delta)
}

/// Perform an action with optional network-aware settle.
pub async fn perform_with_network(
    cdp: &CdpSession,
    lpm: &mut LivePageModel,
    action: &Action,
    in_flight: Option<&NetworkActivity>,
    route: Option<&crate::page::RouteEpoch>,
    last_mouse: &Arc<std::sync::Mutex<Option<(f64, f64)>>>,
) -> Result<(PageDelta, String)> {
    perform_targeted(cdp, lpm, action, in_flight, route, last_mouse, None).await
}

pub(crate) async fn perform_targeted(
    cdp: &CdpSession,
    lpm: &mut LivePageModel,
    action: &Action,
    in_flight: Option<&NetworkActivity>,
    route: Option<&crate::page::RouteEpoch>,
    last_mouse: &Arc<std::sync::Mutex<Option<(f64, f64)>>>,
    key_target: Option<KeyTarget<'_>>,
) -> Result<(PageDelta, String)> {
    // L6: a text-input combobox (an autocomplete <input role=combobox>) has
    // no options to pick. `select`/`fill` on it type the text through the
    // trusted, read-back typing path instead of assigning an untrusted
    // .value no user could produce (the verdict then says "typed").
    let routed;
    let action = match action {
        Action::Select { ref_id, option }
            if lpm.element(ref_id).is_some_and(|e| {
                e.raw.role == "combobox" && matches!(e.raw.tag.as_str(), "input" | "textarea")
            }) =>
        {
            routed = Action::Type {
                ref_id: ref_id.clone(),
                text: option.clone(),
            };
            &routed
        }
        _ => action,
    };

    // Resolve ref → (sig, frame) for ref-targeted actions.
    let mut sig_frame = match action.ref_id() {
        Some(ref_id) => Some(resolve_ref(lpm, ref_id)?),
        None => None,
    };

    // Edit report (Type/Clear): what actually happened to the field. Filled
    // by the arms; finalized after settle by `finalize_edit`; consumed by
    // `compute_verdict` - the verdict never outclaims the readback.
    let mut edit_report: Option<EditReport> = None;

    // Measured scroll movement (Scroll actions): sampled around the wheel
    // burst so the verdict can report what actually moved.
    let mut scroll_report: Option<ScrollReport> = None;

    // G09: observable toggle state around a coordinate click (see ClickCoord).
    let mut coord_toggle: Option<ToggleProbe> = None;

    // Upload: why the readback could not prove the page holds the file.
    let mut upload_unverified: Option<String> = None;
    let mut upload_cleanup_error = None;

    // Start listening for navigation before dispatching. Eager
    // subscribe — a lazy wait_for would miss events fired synchronously
    // during dispatch (see sub_fires).
    let mut nav_sub = cdp.subscribe();

    match action {
        Action::ClickCoord { x, y } | Action::ClickCoordEx { x, y, .. } => {
            let opts = match action {
                Action::ClickCoordEx {
                    button,
                    click_count,
                    modifiers,
                    ..
                } => MouseClickOpts {
                    button,
                    click_count: *click_count,
                    modifiers: *modifiers,
                },
                _ => MouseClickOpts::default(),
            };
            // S10: coordinate-based click — works on cross-origin iframes,
            // canvas, shadow DOM (anything Input-domain can reach).
            let _ = cdp
                .eval_isolated_strict(MUT_WATCH, Duration::from_secs(3))
                .await;
            coord_toggle = Some(ToggleProbe {
                before: coord_toggle_probe(cdp, *x, *y).await,
                after: None,
            });
            dispatch_mouse_click_opts(cdp, *x, *y, last_mouse, opts).await?;
        }
        Action::Click { ref_id } | Action::ClickEx { ref_id, .. } => {
            let click_opts = match action {
                Action::ClickEx {
                    button,
                    click_count,
                    modifiers,
                    ..
                } => MouseClickOpts {
                    button,
                    click_count: *click_count,
                    modifiers: *modifiers,
                },
                _ => MouseClickOpts::default(),
            };
            let is_plain_click = click_opts == MouseClickOpts::default();
            let (sig, frame) = sig_frame.as_ref().unwrap();
            let found = find_by_sig(cdp, sig, frame, "box", None).await?;
            if !found.ok {
                return Err(BladeError::ElementNotFound(format!("{ref_id} ({sig})")));
            }
            if found.disabled == Some(true) {
                return Err(BladeError::NotInteractable(format!("{ref_id} is disabled")));
            }
            if !is_plain_click && found.is_topmost == Some(false) {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} has no exposed click point ({}). Move the obstruction before retrying",
                    found.top_desc.as_deref().unwrap_or("covered")
                )));
            }

            let _ = cdp
                .eval_isolated_strict(MUT_WATCH, Duration::from_secs(3))
                .await;
            let role = sig.split('|').nth(1).unwrap_or("");
            let stateful = matches!(role, "checkbox" | "radio" | "switch" | "option");
            let state_before = if stateful {
                find_by_sig(cdp, sig, frame, "state", None)
                    .await
                    .ok()
                    .and_then(|f| f.state)
            } else {
                None
            };
            // Only use space-first for non-<a> ARIA menuitems (e.g. Reddit
            // rpl-dropdown); standard `<a role="menuitem" href>` links must
            // stay mouse-first so Space doesn't just scroll the page.
            let strategies: &[&str] = if !is_plain_click {
                &["mouse"]
            } else if role == "menuitem" && found.tag.as_deref() != Some("a") {
                &["space", "js", "mouse", "enter"]
            } else if found.is_topmost == Some(true) {
                &["mouse", "js", "enter", "space"]
            } else {
                &["js", "mouse", "enter", "space"]
            };
            let mut tried: Vec<&str> = Vec::new();
            let mut via = "";
            let mut dispatched = false;
            let mut delta = PageDelta::default();
            let mut dialog_fired = false;
            for &strategy in strategies {
                tried.push(strategy);
                via = strategy;
                let mut nav_sub = cdp.subscribe();
                let mut dlg_sub = cdp.subscribe();

                match strategy {
                    "mouse" => {
                        if let Some(box_) = found.box_ {
                            if box_.iter().all(|v| v.is_finite()) && box_[2] > 0.0 && box_[3] > 0.0
                            {
                                dispatch_mouse_click_in_box_opts(cdp, box_, last_mouse, click_opts)
                                    .await?;
                                dispatched = true;
                            } else {
                                continue;
                            }
                        } else {
                            continue;
                        }
                    }
                    "js" => match find_by_sig(cdp, sig, frame, "click", None).await {
                        Ok(f) if f.ok => dispatched = true,
                        Ok(_) => continue,
                        Err(e) => return Err(e),
                    },
                    "enter" => {
                        let focused = find_by_sig(cdp, sig, frame, "focus", None)
                            .await?
                            .focused
                            .unwrap_or(false);
                        if !focused {
                            continue;
                        }
                        dispatch_key(cdp, "Enter").await?;
                        dispatched = true;
                    }
                    "space" => {
                        // Space over the focused element - the activation key
                        // for menu items and buttons alike. Focus resolves
                        // through the item to its focusable inner element
                        // (see the 'focus' mode) and is VERIFIED: a failed
                        // focus must not press Space - the key would scroll
                        // the page (observed live) and read as an effect.
                        let focused = find_by_sig(cdp, sig, frame, "focus", None)
                            .await?
                            .focused
                            .unwrap_or(false);
                        if !focused {
                            continue;
                        }
                        dispatch_key(cdp, "Space").await?;
                        dispatched = true;
                    }
                    _ => {}
                }

                let observed = observe_action(
                    cdp,
                    in_flight,
                    route,
                    &mut nav_sub,
                    Some(&mut dlg_sub),
                    150,
                    1500,
                )
                .await?;
                dialog_fired = observed.dialog;
                delta = observe_delta(cdp, lpm, in_flight, observed.settled).await?;

                // Accepted dispatch is never replayed, including a quiet
                // (clicked, no observable change) verdict.
                break;
            }
            // G01/G09: state readback AFTER the dispatch for the toggle-like
            // roles probed above; the verdict reports it as the effect (state
            // changed) or as honest evidence of no change.
            let toggle = if stateful {
                let after = find_by_sig(cdp, sig, frame, "state", None)
                    .await
                    .ok()
                    .and_then(|f| f.state);
                Some(ToggleProbe {
                    before: state_before,
                    after,
                })
            } else {
                None
            };
            // Expose the resolved click target so quiet-click and no-
            // dispatch verdicts can distinguish a bad selector from a page
            // that rejected a well-aimed click (issue #15). When the target
            // is NOT topmost, name what actually receives the click there
            // (occlusion diagnostic).
            // L3: a leaf-forwarded click names the inner control it hit.
            let leaf = found
                .hit_tgt
                .as_deref()
                .filter(|_| found.leaf == Some(true));
            let mut tgt_meta = found.hit_tgt.as_deref().unwrap_or("").to_string();
            if leaf.is_some() {
                tgt_meta.insert_str(0, "inner ");
            }
            if !tgt_meta.is_empty() {
                if found.is_topmost == Some(false) {
                    match found.top_desc.as_deref() {
                        Some(top) => {
                            tgt_meta.push_str(&format!(" (topmost=false - clicks land on {top})"))
                        }
                        None => tgt_meta.push_str(" (topmost=false)"),
                    }
                } else {
                    tgt_meta.push_str(&format!(
                        " (topmost={},disabled={})",
                        found.is_topmost.unwrap_or(false),
                        found.disabled.unwrap_or(false)
                    ));
                }
            }
            let mut verdict = compute_verdict(
                action,
                &delta,
                lpm,
                ClickEvidence {
                    via: Some((via, &tried, &tgt_meta)),
                    leaf,
                    coord_hit: None,
                    toggle: toggle.as_ref(),
                    dispatched,
                },
                None,
                None,
            );
            if dialog_fired && !delta.navigated && delta.is_empty() && !delta.content_changed {
                verdict = dialog_verdict(via, leaf);
            }
            return Ok((delta, verdict));
        }
        Action::Drag {
            from_ref,
            to_ref,
            from_xy,
            to_xy,
        } => {
            let _ = cdp
                .eval_isolated_strict(MUT_WATCH, Duration::from_secs(3))
                .await;
            let (from_pt, from_bounds) = if let Some(r) = from_ref {
                let (sig, frame) = resolve_ref(lpm, r)?;
                let f = find_by_sig(cdp, &sig, &frame, "box", None).await?;
                if !f.ok {
                    return Err(BladeError::ElementNotFound(format!("{r} ({sig})")));
                }
                let b = f.box_.ok_or_else(|| {
                    BladeError::NotInteractable(format!("drag source {r} has no bounding box"))
                })?;
                ((b[0] + b[2] / 2.0, b[1] + b[3] / 2.0), Some(b))
            } else if let Some(xy) = from_xy {
                (*xy, None)
            } else {
                return Err(BladeError::Usage(
                    "drag requires a source target (ref/selector/text or x,y)".into(),
                ));
            };
            let (to_pt, to_bounds) = if let Some(r) = to_ref {
                let (sig, frame) = resolve_ref(lpm, r)?;
                let f = find_by_sig(cdp, &sig, &frame, "box", None).await?;
                if !f.ok {
                    return Err(BladeError::ElementNotFound(format!("{r} ({sig})")));
                }
                let b = f.box_.ok_or_else(|| {
                    BladeError::NotInteractable(format!("drag target {r} has no bounding box"))
                })?;
                ((b[0] + b[2] / 2.0, b[1] + b[3] / 2.0), Some(b))
            } else if let Some(xy) = to_xy {
                (*xy, None)
            } else {
                return Err(BladeError::Usage(
                    "drag requires a destination (to_ref/to_selector/to_text or to_x,to_y)".into(),
                ));
            };
            dispatch_mouse_drag(cdp, from_pt, to_pt, from_bounds, to_bounds, last_mouse).await?;
        }
        Action::Check { ref_id, checked } => {
            let el = lpm
                .element(ref_id)
                .ok_or_else(|| BladeError::StaleRef(ref_id.clone()))?;
            if !matches!(el.raw.role.as_str(), "checkbox" | "radio" | "switch") {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} is a {}, not a checkable control (checkbox/radio/switch)",
                    el.raw.role
                )));
            }
            let current = read_checked(cdp, lpm, ref_id).await?;
            if el.raw.role == "radio" && current && !*checked {
                return Err(BladeError::Usage(format!(
                    "{ref_id}: a checked radio cannot be unchecked by clicking it; select another option in its group"
                )));
            }
            if current == *checked {
                let settled = lpm.phase() != "settling";
                let delta = observe_delta(cdp, lpm, in_flight, settled).await?;
                let label = if *checked { "checked" } else { "unchecked" };
                return Ok((delta, format!("outcome: {ref_id} already {label}")));
            }
            let click_act = Action::Click {
                ref_id: ref_id.clone(),
            };
            let (delta, _click_verdict) = Box::pin(perform_with_network(
                cdp, lpm, &click_act, in_flight, route, last_mouse,
            ))
            .await?;
            // The click already happened. A removed or replaced toggle
            // cannot be safely healed and clicked a second time.
            let after = read_checked(cdp, lpm, ref_id).await.map_err(|err| match err {
                BladeError::StaleRef(_) | BladeError::ElementNotFound(_) => BladeError::Other(format!(
                    "{ref_id}: click dispatched, checked state unverified because the control disappeared; inspect before retrying"
                )),
                other => other,
            })?;
            let label = if *checked { "checked" } else { "unchecked" };
            let verdict = if after == *checked {
                format!("outcome: {label} {ref_id}")
            } else {
                return Err(BladeError::Other(format!(
                    "{ref_id} did not become {label} after click (live state: {after})"
                )));
            };
            return Ok((delta, verdict));
        }
        Action::Type { ref_id, text } | Action::TypeAppend { ref_id, text } => {
            let append = matches!(action, Action::TypeAppend { .. });
            let (sig, frame) = sig_frame.as_ref().unwrap();
            let _ = cdp
                .eval_isolated_strict(MUT_WATCH, Duration::from_secs(3))
                .await;
            let el = lpm
                .element(ref_id)
                .ok_or_else(|| BladeError::StaleRef(ref_id.clone()))?;
            if !matches!(
                el.raw.role.as_str(),
                "textbox"
                    | "combobox"
                    | "searchbox"
                    | "spinbutton"
                    | "slider"
                    | "color"
                    | "date"
                    | "time"
            ) {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} is a {}, not a typeable input",
                    el.raw.role
                )));
            }
            // Hard cap: a multi-MB text into the per-char path would hang
            // the daemon for hours; even insertText serializes MBs of JSON
            // through CDP for no agent benefit.
            const MAX_TYPE_CHARS: usize = 100_000;
            if text.chars().count() > MAX_TYPE_CHARS {
                return Err(BladeError::Other(format!(
                    "text too long ({} chars, max {MAX_TYPE_CHARS}) — split the input or use a file upload",
                    text.chars().count()
                )));
            }
            // Reddit collapsed-composer expansion (adapter-gated, best-effort,
            // W5): reddit's comment box starts as a naive strip (a shadow
            // textarea) that only exists to be CLICKED - the click expands the
            // real editor and moves focus into it. The strip then UNMOUNTS, so
            // the captured sig is dead; the hook re-derives the LIVE editor's
            // sig from the focused element (same algorithm the model uses)
            // and the flow below resolves against THAT. Any non-match is a
            // no-op and the original sig stands.
            let mut hook_sig: Option<String> = None;
            if lpm.url().contains("reddit.") {
                let is_strip = lpm
                    .element(ref_id)
                    .map(|e| e.raw.tag == "textarea" && e.raw.shadow && e.raw.role == "textbox")
                    .unwrap_or(false);
                if is_strip {
                    if let Ok(f) = find_by_sig(cdp, sig, frame, "box", None).await {
                        if let Some(bx) = f.box_ {
                            let _ = dispatch_mouse_click(
                                cdp,
                                bx[0] + bx[2] / 2.0,
                                bx[1] + bx[3] / 2.0,
                                last_mouse,
                            )
                            .await;
                            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                            if let Ok(v) = cdp
                                .send(
                                    "Runtime.evaluate",
                                    Some(json!({"expression": editor_sig_expr(), "returnByValue": true})),
                                )
                                .await
                            {
                                if let Some(s2) = v
                                    .get("result")
                                    .and_then(|r| r.get("value"))
                                    .and_then(|s| s.as_str())
                                {
                                    if !s2.is_empty() {
                                        hook_sig = Some(s2.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Resolve the rest of the flow (including post-settle finalize_edit)
            // against the hook's live-editor sig when the expansion ran;
            // otherwise the captured sig stands.
            if let Some(s) = hook_sig {
                sig_frame = Some((s, Vec::new()));
            }
            let (sig, frame): (&str, &[usize]) = {
                let (a, b) = sig_frame.as_ref().unwrap();
                (a.as_str(), b.as_slice())
            };
            // Focus the target. Framework composers (facade textarea + a
            // late-mounted contenteditable) mount their real editor here and
            // may move focus into it - typing then lands where a human's
            // would, and every readback below resolves the effective host.
            let focus = find_by_sig(cdp, sig, frame, "prepare", None).await?;
            if !focus.ok {
                // The addressed element is gone (or hidden with no editor of
                // its own). Never fall back to whatever holds focus - that
                // typed a password into the focused email field (L2). Heal
                // re-resolves the ref.
                return Err(BladeError::ElementNotFound(format!("{ref_id} ({sig})")));
            }
            // Keys go wherever focus is. A target that could not take it
            // (disabled, inert, covered) leaves focus on another field, and
            // typing would fill THAT field - refuse before any key.
            if focus.disabled == Some(true) {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} is disabled; no keys typed"
                )));
            }
            if focus.readonly == Some(true) {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} is readonly; no keys typed"
                )));
            }
            if let Some(other) = focus.away.as_deref() {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} did not take focus ({other} holds it); no keys typed - the field may be inert or covered"
                )));
            }
            if focus.focused != Some(true) {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} did not take focus; no keys typed"
                )));
            }
            // Native value-only inputs (range slider, color picker, date/time)
            // reject per-char keyboard typing or use locale-dependent masks;
            // set via native value setter + input/change events + readback.
            let is_direct_value_input =
                matches!(el.raw.role.as_str(), "slider" | "color" | "date" | "time")
                    || matches!(
                        focus.input_type.as_deref(),
                        Some(
                            "range"
                                | "color"
                                | "date"
                                | "time"
                                | "datetime-local"
                                | "month"
                                | "week"
                        )
                    );
            if is_direct_value_input {
                if append {
                    return Err(BladeError::Usage(format!(
                        "{ref_id} requires a complete value; omit append"
                    )));
                }
                let set = find_by_sig(cdp, sig, frame, "type", Some(text)).await?;
                if !set.ok {
                    return Err(BladeError::Other(format!(
                        "could not set value on {ref_id}: {}",
                        set.reason.unwrap_or_else(|| "rejected".into())
                    )));
                }
                let settled =
                    wait_for_settle_with_network(cdp, Duration::from_millis(800), in_flight)
                        .await?;
                let got = check_editor(cdp, sig, frame)
                    .await?
                    .text
                    .unwrap_or_default();
                if set.text.as_deref() != Some(got.as_str()) {
                    return Err(BladeError::Other(format!(
                        "{ref_id} value changed after input; inspect before retrying"
                    )));
                }
                let delta = observe_delta(cdp, lpm, in_flight, settled).await?;
                let verdict = if got == *text {
                    format!(
                        "outcome: set {ref_id} \u{2192} value=\"{}\"",
                        clip(&got, 40)
                    )
                } else {
                    format!(
                        "outcome: set {ref_id} \"{}\" \u{2192} value=\"{}\"",
                        clip(text, 40),
                        clip(&got, 40)
                    )
                };
                return Ok((delta, verdict));
            }
            let pre_read = focus.text.unwrap_or_default();
            let sensitive = focus.input_type.as_deref() == Some("password")
                || el.raw.element_type.as_deref() == Some("password");
            let expected_text = if append {
                format!("{pre_read}{text}")
            } else {
                text.clone()
            };
            if let Some(limit) = focus.max_length.filter(|&n| n >= 0) {
                if expected_text.encode_utf16().count() > limit as usize {
                    return Err(BladeError::NotInteractable(format!(
                        "{ref_id} exceeds maxlength={limit} UTF-16 units; field unchanged"
                    )));
                }
            }
            let mode = if append {
                TypeMode::Append
            } else if pre_read.is_empty() {
                TypeMode::Fresh
            } else {
                TypeMode::Replace
            };
            type_text(cdp, sig, frame, text, mode).await?;
            let mut host = check_editor(cdp, sig, frame).await?;
            let settled = |c: &FoundElement| {
                let kind = c.host_kind.as_deref().unwrap_or_default();
                let got = c.text.as_deref().unwrap_or_default();
                readback_matches(kind, got, &expected_text)
                    || page_reformatted(kind, got, &expected_text)
            };
            for _ in 0..6 {
                if settled(&host) || host.focused == Some(false) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
                host = check_editor(cdp, sig, frame).await?;
            }
            let mut set_via_js = false;
            if !append
                && !sensitive
                && !settled(&host)
                && matches!(host.host_kind.as_deref(), Some("input" | "textarea"))
                && host.text.as_deref() == Some(&pre_read)
                && host.focused == Some(true)
            {
                let js = find_by_sig(cdp, sig, frame, "type", Some(&expected_text)).await?;
                if js.ok {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    host = check_editor(cdp, sig, frame).await?;
                    set_via_js = true;
                }
            }
            let branch_text = host.text.unwrap_or_default();
            let host_kind = host.host_kind.unwrap_or_default();
            edit_report = Some(EditReport {
                kind: if append {
                    EditKind::Append
                } else {
                    EditKind::Type
                },
                sensitive: sensitive || host.input_type.as_deref() == Some("password"),
                verified: readback_matches(&host_kind, &branch_text, &expected_text),
                text: expected_text,
                final_text: branch_text.clone(),
                branch_text,
                host_kind,
                host_is_tgt: host.host_is_tgt.unwrap_or(false),
                tgt_missing: host.tgt_missing.unwrap_or(false),
                pre_text_len: pre_read.chars().count(),
                pre_cleared: true,
                set_via_js,
                corrected: false,
            });
        }
        Action::Clear { ref_id } => {
            let (sig, frame) = sig_frame.as_ref().unwrap();
            let _ = cdp
                .eval_isolated_strict(MUT_WATCH, Duration::from_secs(3))
                .await;
            // The addressed element must still exist: the readback's drift
            // fallback (an unlabelled editor renamed by our own edit) must
            // never let a clear empty some other field that holds focus.
            if !find_by_sig(cdp, sig, frame, "state", None).await?.ok {
                return Err(BladeError::ElementNotFound(format!("{ref_id} ({sig})")));
            }
            // Verified clear: the ladder (setter -> trusted keys -> JS path)
            // reads back at every rung; the report carries the truth into
            // the verdict - a clear that did not empty the field never
            // reads "cleared".
            let cl = clear_editable(cdp, sig, frame).await?;
            // Same rule as type: the ladder's keys go wherever focus is, so
            // a target that cannot take it is refused before any write.
            if let Some(why) = cl.blocked {
                let hint = if why.starts_with("did not take focus") {
                    " - the field may be inert or covered"
                } else {
                    ""
                };
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} {why}; nothing cleared{hint}"
                )));
            }
            let host = check_editor(cdp, sig, frame).await?;
            edit_report = Some(EditReport {
                kind: EditKind::Clear,
                sensitive: host.input_type.as_deref() == Some("password")
                    || lpm
                        .element(ref_id)
                        .and_then(|e| e.raw.element_type.as_deref())
                        == Some("password"),
                text: String::new(),
                final_text: cl.text.clone(),
                branch_text: cl.text,
                host_kind: host.host_kind.unwrap_or_default(),
                host_is_tgt: host.host_is_tgt.unwrap_or(false),
                tgt_missing: host.tgt_missing.unwrap_or(false),
                pre_text_len: 0,
                pre_cleared: cl.was_empty,
                verified: cl.ok,
                set_via_js: false,
                corrected: false,
            });
        }
        Action::Select { ref_id, option } => {
            let (sig, frame) = sig_frame.as_ref().unwrap();
            // Validate the element is a combobox — prevent silently setting
            // value on non-select elements (textareas, inputs).
            let el = lpm
                .element(ref_id)
                .ok_or_else(|| BladeError::StaleRef(ref_id.clone()))?;
            if el.raw.role != "combobox" {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} is a {}, not a dropdown (expected combobox)",
                    el.raw.role
                )));
            }
            let found = find_by_sig(cdp, sig, frame, "select", Some(option)).await?;
            if !found.ok {
                let reason = found.reason.as_deref().unwrap_or("not found");
                // L6: refusals the page made plain - nothing was changed, and
                // a heal would only repeat them.
                match reason {
                    "select disabled" => {
                        return Err(BladeError::NotInteractable(format!(
                            "{ref_id} is disabled; selection unchanged"
                        )))
                    }
                    "selection rejected" => {
                        return Err(BladeError::Other(format!(
                            "{ref_id}: the page rejected \"{option}\" - the select still shows \"{}\"",
                            clip(found.text.as_deref().unwrap_or(""), 40)
                        )))
                    }
                    "text combobox" => {
                        return Err(BladeError::NotInteractable(format!(
                            "{ref_id} is a text combobox, not a <select>: type the text (act type {ref_id} \"{option}\"), then click the matching suggestion"
                        )))
                    }
                    "not a native select" => {
                        return Err(BladeError::NotInteractable(format!(
                            "{ref_id} is a custom combobox, not a <select>; nothing was selected - click it to open the list, then click the option \"{option}\""
                        )))
                    }
                    _ => {}
                }
                if reason == "option not found in select" || reason == "option disabled" {
                    // #21: the PICK failed, not the element. List the real
                    // live options so one retry succeeds, and don't raise
                    // ElementNotFound — the DOM-drift heal would retry the
                    // same losing pick and drop this list on the way. A
                    // disabled option lists the enabled ones.
                    let what = if reason == "option disabled" {
                        "is disabled"
                    } else {
                        "not found"
                    };
                    let mut msg = format!("{ref_id} ({sig}) — option \"{option}\" {what}");
                    let live = found.options.clone().unwrap_or_default();
                    if !live.is_empty() {
                        let hidden = found
                            .options_total
                            .unwrap_or(live.len())
                            .saturating_sub(live.len());
                        msg.push_str(&format!(". available: {}", live.join(" | ")));
                        if hidden > 0 {
                            msg.push_str(&format!(" (+{hidden} more)"));
                        }
                    } else if let (Some(opts), "not found") = (&el.raw.options, what) {
                        // Fallback: the captured copy (covers frames the
                        // live read couldn't reach).
                        let (tokens, hidden) = opts.tokens(80);
                        if !tokens.is_empty() {
                            msg.push_str(&format!(". available: {}", tokens.join(" | ")));
                            if hidden > 0 {
                                msg.push_str(&format!(" (+{hidden} more)"));
                            }
                        }
                    }
                    return Err(BladeError::Other(msg));
                }
                // Element hidden / frame gone / not found — healing may
                // legitimately help; keep ElementNotFound.
                return Err(BladeError::ElementNotFound(format!(
                    "{ref_id} ({sig}) — select failed: {reason}"
                )));
            }
        }
        Action::Press { key } => {
            let _ = cdp
                .eval_isolated_strict(MUT_WATCH, Duration::from_secs(3))
                .await;
            match key_target {
                None => {}
                Some(KeyTarget::Focus(ref_id)) => focus(cdp, lpm, ref_id).await?,
                Some(KeyTarget::RequireFocused(ref_id)) => {
                    let (sig, frame) = resolve_ref(lpm, ref_id)?;
                    let target = find_by_sig(cdp, &sig, &frame, "check", None).await?;
                    // An unnamed editor's content may change its own name.
                    // A readback can report that drift, but must not authorize
                    // a follow-up key to the newly focused element.
                    if !target.ok
                        || target.focused != Some(true)
                        || target.tgt_missing != Some(false)
                        || target.disabled == Some(true)
                        || target.readonly == Some(true)
                    {
                        return Err(BladeError::NotInteractable(format!(
                            "{ref_id}: the editor disappeared, lost focus or became locked; no follow-up key dispatched"
                        )));
                    }
                }
            }
            dispatch_key(cdp, key).await?;
        }
        Action::ScrollTarget { ref_id, dx, dy } => {
            let (sig, frame) = sig_frame.as_ref().unwrap();
            let found = find_by_sig(cdp, sig, frame, "scroll_into_view", None).await?;
            if !found.ok {
                return Err(BladeError::ElementNotFound(format!("{ref_id} ({sig})")));
            }
            if *dx == 0 && *dy == 0 {
                let settled = lpm.phase() != "settling";
                let delta = observe_delta(cdp, lpm, in_flight, settled).await?;
                return Ok((delta, format!("outcome: scrolled {ref_id} into view")));
            }
            let box_ = found.box_.ok_or_else(|| {
                BladeError::NotInteractable(format!("scroll target {ref_id} has no bounding box"))
            })?;
            let cx = box_[0] + box_[2] / 2.0;
            let cy = box_[1] + box_[3] / 2.0;
            let total_x = *dx as f64;
            let total_y = *dy as f64;
            let steps = (((total_x.abs() + total_y.abs()) / 150.0).round() as usize).clamp(4, 12);
            let probe = scroll_probe_expr(cx, cy);
            let before_v = cdp
                .eval_isolated_with_timeout(&probe, true, false, Duration::from_secs(3))
                .await
                .ok()
                .and_then(|r| r.get("result").and_then(|x| x.get("value")).cloned());
            let mut rng = crate::stealth::biometrics::Rng::new();
            for i in 0..steps {
                let t0 = i as f64 / steps as f64;
                let t1 = (i + 1) as f64 / steps as f64;
                let e = |t: f64| 3.0 * t * t - 2.0 * t * t * t;
                cdp.send_with_timeout(
                    "Input.dispatchMouseEvent",
                    Some(json!({
                        "type": "mouseWheel",
                        "x": cx, "y": cy,
                        "deltaX": total_x * (e(t1) - e(t0)),
                        "deltaY": total_y * (e(t1) - e(t0)),
                    })),
                    Duration::from_secs(5),
                )
                .await?;
                let jitter = 8 + rng.range(0, 10) as u64;
                tokio::time::sleep(Duration::from_millis(jitter)).await;
            }
            *last_mouse.lock().unwrap_or_else(|e| e.into_inner()) = Some((cx, cy));
            tokio::time::sleep(Duration::from_millis(30)).await;
            let after_v = cdp
                .eval_isolated_with_timeout(&probe, true, false, Duration::from_secs(3))
                .await
                .ok()
                .and_then(|r| r.get("result").and_then(|x| x.get("value")).cloned());
            let jnum = |v: &Option<serde_json::Value>, k: &str| {
                v.as_ref().and_then(|o| o.get(k)).and_then(|n| n.as_f64())
            };
            if let (Some(before_y), Some(after_y)) = (jnum(&before_v, "y"), jnum(&after_v, "y")) {
                scroll_report = Some(ScrollReport {
                    before_y,
                    after_y,
                    max_y: jnum(&after_v, "max").unwrap_or(0.0),
                    scroller: after_v
                        .as_ref()
                        .and_then(|o| o.get("el"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string(),
                    scroller_before: jnum(&before_v, "el_y"),
                    scroller_after: jnum(&after_v, "el_y"),
                    before_x: jnum(&before_v, "x").unwrap_or(0.0),
                    after_x: jnum(&after_v, "x").unwrap_or(0.0),
                    max_x: jnum(&after_v, "max_x").unwrap_or(0.0),
                    scroller_x: after_v
                        .as_ref()
                        .and_then(|o| o.get("el_x_name"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string(),
                    scroller_x_before: jnum(&before_v, "el_x"),
                    scroller_x_after: jnum(&after_v, "el_x"),
                });
            }
        }
        Action::Scroll { dx, dy } => {
            // S16: eased multi-step scroll via Input.dispatchMouseEvent.
            // Produces trusted wheel events (window.scrollBy is untrusted).
            let total_x = *dx as f64;
            let total_y = *dy as f64;
            let steps = (((total_x.abs() + total_y.abs()) / 150.0).round() as usize).clamp(4, 12);

            // Viewport center for the wheel event position (bounds-safe, isolated world).
            let (cx, cy) = cdp
                .eval_isolated_with_timeout(
                    "[window.innerWidth/2, window.innerHeight/2]",
                    true,
                    false,
                    Duration::from_secs(3),
                )
                .await
                .ok()
                .and_then(|r| {
                    let arr = r.get("result")?.get("value")?.as_array()?;
                    Some((arr.first()?.as_f64()?, arr.get(1)?.as_f64()?))
                })
                .unwrap_or((480.0, 270.0));

            let probe = scroll_probe_expr(cx, cy);
            let before_v = cdp
                .eval_isolated_with_timeout(&probe, true, false, Duration::from_secs(3))
                .await
                .ok()
                .and_then(|r| r.get("result").and_then(|x| x.get("value")).cloned());

            let mut rng = crate::stealth::biometrics::Rng::new();
            for i in 0..steps {
                let t0 = i as f64 / steps as f64;
                let t1 = (i + 1) as f64 / steps as f64;
                let e = |t: f64| 3.0 * t * t - 2.0 * t * t * t;
                let step_dx = total_x * (e(t1) - e(t0));
                let step_dy = total_y * (e(t1) - e(t0));

                cdp.send_with_timeout(
                    "Input.dispatchMouseEvent",
                    Some(json!({
                        "type": "mouseWheel",
                        "x": cx,
                        "y": cy,
                        "deltaX": step_dx,
                        "deltaY": step_dy,
                    })),
                    Duration::from_secs(5),
                )
                .await?;

                let jitter = 8 + rng.range(0, 10) as u64;
                tokio::time::sleep(std::time::Duration::from_millis(jitter)).await;
            }
            *last_mouse.lock().unwrap_or_else(|e| e.into_inner()) = Some((cx, cy));
            // Brief compositor settle so scrollTop/scrollY reflect the final wheel frame.
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;

            let after_v = cdp
                .eval_isolated_with_timeout(&probe, true, false, Duration::from_secs(3))
                .await
                .ok()
                .and_then(|r| r.get("result").and_then(|x| x.get("value")).cloned());
            let jnum = |v: &Option<serde_json::Value>, k: &str| {
                v.as_ref().and_then(|o| o.get(k)).and_then(|n| n.as_f64())
            };
            // Both samples must be real measurements: a failed probe must not
            // degrade into zeroes, or the verdict would say "already at the
            // top" with no measurement behind it - exactly the class this
            // report exists to kill. Unmeasured stays unmeasured (None arm).
            if let (Some(before_y), Some(after_y)) = (jnum(&before_v, "y"), jnum(&after_v, "y")) {
                scroll_report = Some(ScrollReport {
                    before_y,
                    after_y,
                    max_y: jnum(&after_v, "max").unwrap_or(0.0),
                    scroller: after_v
                        .as_ref()
                        .and_then(|o| o.get("el"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string(),
                    scroller_before: jnum(&before_v, "elTop"),
                    scroller_after: jnum(&after_v, "elTop"),
                    // A-hscroll: the horizontal axis, measured the same way
                    // (absent from a probe means unmeasured, never moved).
                    before_x: jnum(&before_v, "x").unwrap_or(0.0),
                    after_x: jnum(&after_v, "x").unwrap_or(0.0),
                    max_x: jnum(&after_v, "maxX").unwrap_or(0.0),
                    scroller_x: after_v
                        .as_ref()
                        .and_then(|o| o.get("elx"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string(),
                    scroller_x_before: jnum(&before_v, "elLeft"),
                    scroller_x_after: jnum(&after_v, "elLeft"),
                });
            }
        }
        Action::Read { .. } => {
            // Read is handled by handle_act directly (returns text, not delta).
            // This arm exists for exhaustiveness.
        }
        Action::Wait {
            condition,
            text,
            timeout,
        } => {
            // eval_condition polls until the condition is met or timeout.
            // On timeout, error so the agent gets the current page state to
            // recover (a silent "waited" would be a lie — the condition failed).
            // A deterministic evaluation failure (js syntax error / repeated
            // throw) carries its reason instead of masquerading as a timeout.
            match eval_condition(
                cdp,
                condition,
                text,
                *timeout,
                if matches!(condition.as_str(), "network" | "network-idle") {
                    in_flight
                } else {
                    None
                },
            )
            .await?
            {
                CondOutcome::Met => {}
                CondOutcome::Timeout => {
                    if condition == "settle" {
                        lpm.note_busy();
                    }
                    return Err(BladeError::Other(format!(
                        "wait timeout: condition '{condition}' not met within {}s",
                        timeout.as_secs()
                    )));
                }
                CondOutcome::Error(e) => {
                    return Err(BladeError::Other(format!(
                        "wait condition '{condition}' failed: {e}"
                    )));
                }
            }
        }
        Action::Back => {
            cdp.send(
                "Runtime.evaluate",
                Some(json!({
                    "expression": "window.history.back()",
                    "returnByValue": true,
                })),
            )
            .await?;
        }
        Action::Forward => {
            cdp.send(
                "Runtime.evaluate",
                Some(json!({
                    "expression": "window.history.forward()",
                    "returnByValue": true,
                })),
            )
            .await?;
        }
        Action::Reload => {
            // Page.reload (CDP) is a real reload: bypasses bfcache,
            // re-fetches resources. ignoreCache=false keeps it a
            // normal F5, not a hard reload.
            cdp.send(
                "Page.reload",
                Some(json!({
                    "ignoreCache": false,
                })),
            )
            .await?;
        }
        Action::Hover { ref_id } => {
            let (sig, frame) = sig_frame.as_ref().unwrap();
            // Install the mutation watcher FIRST — hover menus
            // and tooltips mutate the DOM, and we want the delta
            // to reflect what the hover actually revealed.
            let _ = cdp
                .eval_isolated_strict(MUT_WATCH, Duration::from_secs(3))
                .await;
            // "hover" mode scrolls the element into view
            // (block:center) and returns its post-scroll box.
            let found = find_by_sig(cdp, sig, frame, "hover", None).await?;
            if !found.ok {
                return Err(BladeError::ElementNotFound(format!("{ref_id} ({sig})")));
            }
            let box_ = found.box_.ok_or_else(|| {
                BladeError::Other(format!("element {ref_id} has no bounding box"))
            })?;
            let cx = box_[0] + box_[2] / 2.0;
            let cy = box_[1] + box_[3] / 2.0;
            // Bounded Bezier mouse move to element center — lands strictly inside
            // small hover triggers too.
            if let Err(first) =
                dispatch_mouse_move_bounded(cdp, (cx, cy), last_mouse, Some(box_)).await
            {
                let retry = find_by_sig(cdp, sig, frame, "hover", None).await?;
                let b2 = match (retry.ok, retry.box_) {
                    (true, Some(b2)) => b2,
                    _ => {
                        return Err(BladeError::ElementNotFound(format!(
                            "{ref_id} ({sig}) — hover failed: the mouse move did not dispatch ({first}) and the element could not be re-located"
                        )))
                    }
                };
                dispatch_mouse_move_bounded(
                    cdp,
                    (b2[0] + b2[2] / 2.0, b2[1] + b2[3] / 2.0),
                    last_mouse,
                    Some(b2),
                )
                .await?;
            }
        }
        Action::Upload { ref_id, .. } | Action::UploadMany { ref_id, .. } => {
            let paths: Vec<String> = match action {
                Action::Upload { path, .. } => vec![path.clone()],
                Action::UploadMany { paths, .. } => paths.clone(),
                _ => unreachable!(),
            };
            if paths.is_empty() {
                return Err(BladeError::Usage(
                    "upload requires at least one file path".into(),
                ));
            }
            for p in &paths {
                crate::platform::validate_upload_path(std::path::Path::new(p.as_str()))
                    .map_err(BladeError::Other)?;
            }
            let _ = cdp
                .eval_isolated_strict(MUT_WATCH, Duration::from_secs(3))
                .await;
            let (sig, frame) = sig_frame.as_ref().unwrap();
            let el = lpm
                .element(ref_id)
                .ok_or_else(|| BladeError::StaleRef(ref_id.clone()))?;
            if el.raw.role != "file" {
                return Err(BladeError::NotInteractable(format!(
                    "{ref_id} is a {}, not a file input (expected role 'file')",
                    el.raw.role
                )));
            }
            // Enable DOM domain lazily only when an upload actually runs
            // (Page::attach no longer enables DOM eagerly on every tab).
            cdp.enable("DOM").await?;
            // Locate the <input type="file"> directly (allowing hidden file
            // inputs, which 80%+ of modern upload UIs hide behind styled labels)
            // and reject disabled inputs.
            let sig_js = serde_json::to_string(sig)?;
            let frame_js = serde_json::to_string(frame)?;
            let expr = "((sig,frame,count)=>{".to_string()
                + "const d=document;if(!d||!d.body)return null;"
                + &JS_PREAMBLE
                + "let doc=d;for(let i=0;i<frame.length;i++){const ifs=deepAll(doc,'iframe');const f=ifs[frame[i]];if(!f)return null;try{if(!vis(f))return null;doc=f.contentDocument;if(!doc)return null;}catch(e){return null;}}"
                + "const all=deepAll(doc,sel);const fps=frame.join(',');const counts={};"
                + "for(let i=0;i<all.length;i++){const n=all[i];const r=role(n);if(r==='hidden')continue;const nm=name(n,false);const key=r+'\\u0000'+nm;counts[key]=(counts[key]||0)+1;const s=fps+'|'+r+'|'+nm+'|'+counts[key];if(s===sig){if(n.matches(':disabled')||n.getAttribute('aria-disabled')==='true')return 'DISABLED';if(!n.multiple&&count>1)return 'SINGLE';return n;}}return null;})("
                + &sig_js
                + ","
                + &frame_js
                + ","
                + &paths.len().to_string()
                + ")";
            let res = cdp
                .send(
                    "Runtime.evaluate",
                    Some(serde_json::json!({
                        "expression": expr,
                        "returnByValue": false,
                    })),
                )
                .await?;
            if res
                .pointer("/result/value")
                .and_then(serde_json::Value::as_str)
                == Some("DISABLED")
            {
                return Err(BladeError::NotInteractable(format!(
                    "file input {ref_id} is disabled"
                )));
            }
            if res
                .pointer("/result/value")
                .and_then(serde_json::Value::as_str)
                == Some("SINGLE")
            {
                return Err(BladeError::NotInteractable(format!(
                    "file input {ref_id} accepts only one file"
                )));
            }
            let object_id = match res
                .get("result")
                .and_then(|r| r.get("objectId"))
                .and_then(|o| o.as_str())
            {
                Some(id) => id.to_string(),
                None => {
                    return Err(BladeError::ElementNotFound(format!("{ref_id} ({sig})")));
                }
            };
            let result = super::upload::deliver(cdp, &object_id, &paths).await;
            let released = cdp
                .send(
                    "Runtime.releaseObject",
                    Some(json!({ "objectId": object_id })),
                )
                .await;
            // Navigation can dispose of the handle after a successful
            // dispatch. Never turn cleanup into a reason to resend a file.
            upload_cleanup_error = released.err();
            match result? {
                super::upload::UploadCheck::Delivered => {}
                super::upload::UploadCheck::Unverified(why) => upload_unverified = Some(why),
                super::upload::UploadCheck::Undelivered(what) => {
                    return Err(BladeError::Other(format!(
                        "upload of {} not delivered: {what}. A sandboxed browser (Flatpak, Snap) reads only files it was given access to.",
                        paths.join(", ")
                    )))
                }
            }
        }
    }

    // Minimum navigation watch and maximum settle budget. When a wait
    // already measured quiet, capture its result without a second wait.
    let (nav_check_ms, settle_ms) = match action {
        Action::Clear { .. } | Action::Scroll { .. } | Action::ScrollTarget { .. } => (0, 600),
        Action::Type { .. } | Action::TypeAppend { .. } => (40, 800),
        Action::Drag { .. } => (0, 800),
        Action::Press { .. } | Action::Select { .. } | Action::Hover { .. } => (120, 850),
        Action::Wait { condition, .. }
            if matches!(condition.as_str(), "settle" | "network" | "network-idle") =>
        {
            (0, 0)
        }
        Action::Wait { .. } => (0, 400),
        _ => (120, 1800),
    };

    let observed = observe_action(
        cdp,
        in_flight,
        route,
        &mut nav_sub,
        None,
        nav_check_ms,
        settle_ms,
    )
    .await?;
    let document_changed = observed.document_changed;

    if let (Action::Select { ref_id, option }, Some((sig, frame)), false) =
        (action, sig_frame.as_ref(), document_changed)
    {
        let selected = find_by_sig(cdp, sig, frame, "selected", Some(option)).await.map_err(|e| {
            BladeError::Other(format!("{ref_id}: selection dispatched, readback unverified ({e}); inspect before retrying"))
        })?;
        if !selected.ok {
            return Err(BladeError::Other(match selected.text {
                Some(shown) => format!(
                    "{ref_id}: selection reverted; the select shows \"{}\"",
                    clip(&shown, 40)
                ),
                None => format!("{ref_id}: selection readback unverified; inspect before retrying"),
            }));
        }
    }

    // Final readback for editor actions (+ at most one bounded corrective
    // pass) before the verdict: catches late draft hydration and clears
    // whose content was restored after the action returned.
    if let (Some(mut rep), Some((sig, frame))) = (edit_report.take(), sig_frame.as_ref()) {
        finalize_edit(&mut rep, cdp, sig, frame).await?;
        if rep.set_via_js {
            return Err(BladeError::Other(format!(
                "typed via JS setter on {}: key events did not register (trusted:false, degraded:true). Inspect the value before retrying.",
                action.ref_id().unwrap_or("")
            )));
        }
        let reformatted = !rep.sensitive
            && rep.kind != EditKind::Clear
            && page_reformatted(&rep.host_kind, &rep.final_text, &rep.text);
        if !rep.verified && !reformatted {
            let target = action.ref_id().unwrap_or("");
            return Err(BladeError::Other(format!(
                "{target} readback mismatch after {}; inspect before retrying",
                if rep.kind == EditKind::Clear {
                    "clear"
                } else {
                    "typing"
                }
            )));
        }
        edit_report = Some(rep);
    }

    // Recapture → delta.
    let delta = observe_delta(cdp, lpm, in_flight, observed.settled).await?;
    // Coordinate click with no observable effect: ask the page WHAT is
    // actually at (x,y), so the verdict carries the reason (occluded point,
    // element elsewhere, outside the viewport) instead of a bare fact.
    let mut coord_hit: Option<String> = None;
    if let Action::ClickCoord { x, y } | Action::ClickCoordEx { x, y, .. } = action {
        if let Some(t) = coord_toggle.as_mut() {
            t.after = coord_toggle_probe(cdp, *x, *y).await;
        }
        // An unanswered read means the page is busy: the probe would wait
        // out its own timeout, and the unverified verdict does not use it.
        if !delta.navigated && delta.is_empty() && !delta.content_changed && !delta.unanswered {
            coord_hit = hit_probe(cdp, *x, *y).await.unwrap_or(None);
        }
    }
    let verdict = compute_verdict(
        action,
        &delta,
        lpm,
        ClickEvidence {
            via: None,
            leaf: None,
            coord_hit: coord_hit.as_deref(),
            toggle: coord_toggle.as_ref(),
            // A coord click always dispatches (the click above is
            // unconditional); only ref clicks can end without a dispatch.
            dispatched: true,
        },
        edit_report.as_ref(),
        scroll_report.as_ref(),
    );
    // An unanswered capture keeps the previous URL in the model.
    let destination = || {
        if delta.unanswered {
            "(destination unverified)".to_owned()
        } else {
            shorten_url(&delta.url)
        }
    };
    let verdict = match action {
        Action::Select { .. } if document_changed => {
            format!(
                "outcome: selection dispatched → navigated → {} (selection readback unverified)",
                destination()
            )
        }
        Action::Upload { .. } | Action::UploadMany { .. } => {
            let mut receipt = match upload_unverified {
                Some(_) if document_changed => {
                    "outcome: upload dispatched - readback unverified".to_owned()
                }
                Some(why) => format!("outcome: upload dispatched - readback unverified: {why}"),
                None => verdict,
            };
            if document_changed {
                receipt.push_str(&format!(" → navigated → {}", destination()));
            } else if let Some(error) = upload_cleanup_error {
                receipt.push_str(&format!(" (browser handle cleanup failed: {error})"));
            }
            receipt
        }
        _ => verdict,
    };
    Ok((delta, verdict))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::Role;
    use tokio_tungstenite::WebSocketStream;

    #[tokio::test]
    async fn a_closed_event_bus_never_reads_as_a_fired_event() {
        // The click path selects nav vs dialog subscriptions: if a closed
        // bus resolved `sub_fires`, a dead browser would pick an arm at
        // random (e.g. "dialog opened"). It must park until the timeout.
        let (near, far) = tokio::io::duplex(1024);
        let ws = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
        drop(far);
        let client = crate::cdp::CdpClient::from_socket(ws).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !client.is_closed() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("reader must notice the dead socket");
        let mut sub = CdpSession::root(client).subscribe();
        let fired = tokio::time::timeout(
            Duration::from_millis(100),
            sub_fires(&mut sub, "Page.javascriptDialogOpening"),
        )
        .await;
        assert!(fired.is_err(), "closed bus resolved sub_fires: {fired:?}");
    }
}
