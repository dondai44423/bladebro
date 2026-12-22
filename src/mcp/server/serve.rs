//! The stdio JSON-RPC 2.0 loop (`serve`): lazy launch on the first
//! `tools/call`, idle shutdown, self-healing relaunch on a dead Chrome, and
//! dead-tab recovery. Split from the `server` core.

use std::io::Write;

use tokio::io::BufReader;

use serde_json::{json, Value};

use crate::error::{BladeError, Result};
use crate::page::Page;
use crate::platform::ShutdownSignals;

use super::boot::{idle_timeout_secs, launch_browser, shutdown_browser, warm_profile};
use super::proto::{handle_discover, handle_initialize, handle_tools_call, handle_tools_list};
use super::{request_version, shape_result, SUPPORTED_VERSIONS};

/// The stdio JSON-RPC loop, shared by both transports.
///
/// Chrome is NOT launched at startup. The server starts with no browser
/// process, using minimal RAM. Chrome launches lazily on the first
/// browser-dependent `tools/call` and shuts down after `idle_timeout_secs()` of inactivity.
/// Only `tools/call` needs Chrome; `initialize`, `tools/list`, etc. are
/// static metadata and never trigger a launch.
///
/// Self-healing: if Chrome crashes mid-session, the next `tools/call`
/// detects the dead connection. Only safe observations may be replayed.
///
/// Lifecycle guarantees (the reliability contract):
/// - stdin EOF or a failed stdout write (client gone) → Chrome shut
///   down, profile synced, exit.
/// - SIGTERM/SIGINT/SIGHUP → same graceful teardown, at any moment: a
///   tool call in flight is cancelled (see `call_tool`); a launch finishes
///   first (cancelling it could orphan the half-started Chrome).
/// - SIGKILL/panic → the next launch's orphan reaper kills
///   the leaked Chrome/Xvfb and removes the session profile.
/// - A second bladebro NEVER touches this session's Chrome:
///   profiles are per-process (`~/.blade/profiles/sess-<pid>`).
pub(super) async fn serve(use_pipe: bool, host: &str, port: u16) -> Result<()> {
    // First, before anything can keep us busy: a signal that lands while
    // a request is being handled must be buffered for the loop below.
    let mut signals = ShutdownSignals::new(true);
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut input = Vec::new();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    let mut browser: Option<crate::browser::Browser> = None;
    let mut page: Option<Page> = None;
    let mut last_activity = std::time::Instant::now();
    let idle_secs = idle_timeout_secs();
    let mut idle_check = tokio::time::interval(std::time::Duration::from_secs(15));
    idle_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Periodic profile sync-back: every 60s while Chrome is alive,
    // sync the session profile to the template. SIGKILL resilience —
    // even a force-kill only loses up to 60s of state.
    let mut last_sync = std::time::Instant::now();
    let sync_interval = std::time::Duration::from_secs(60);
    // Set when Chrome is relaunched after a crash/idle — the
    // next response tells the agent its page state was reset.
    let mut relaunch_note: Option<String> = None;
    // Set only when the idle timer actually closed Chrome. Inferring it
    // from "no page + idle time elapsed" also matched a client whose first
    // call came after BLADE_IDLE_TIMEOUT, telling it Chrome "was restarted"
    // when it had never run.
    let mut idle_closed = false;
    // Fingerprint of the launch inputs the live browser started with; the
    // per-call drift check compares against it so `rb on|off` under a running
    // browser relaunches instead of being silently ignored.
    let mut launched = 0u64;
    // One-shot latch: has the stale-binary advisory been delivered?
    // (GL and other degradation advisories live in `browser::alerts` —
    // process-global one-shot latches shared with the daemon lane.)
    let mut stale_warned = false;
    // Track resource-blocking config so it survives idle shutdown/relaunch.
    let mut block_classes: Option<String> = None;
    // Domain knowledge base: consent selectors, visit tracking, stats.
    // Loaded once at startup, synced to disk periodically + on shutdown.
    let knowledge = crate::knowledge::load_shared();

    // No startup banner — keep stderr clean for MCP harnesses that
    // forward stderr to the agent TUI.
    // Chrome launches lazily on the first tool call.

    loop {
        tokio::select! {
            // Signal first: once the host asked us to exit, never start
            // another request (not even a launch). The rest keep their
            // order; a tick missed during a burst of pipelined requests
            // fires right after it (MissedTickBehavior::Delay).
            biased;
            _ = signals.recv() => {
                eprintln!("[bladebro] termination signal — shutting down Chrome gracefully");
                break;
            }
            line = crate::framing::read_until_limited(&mut reader, b'\n', &mut input, 8 * 1024 * 1024) => {
                let line = match line {
                    Ok(0) => break,
                    Ok(_) => match String::from_utf8(std::mem::take(&mut input)) {
                        Ok(line) => line,
                        Err(e) => {
                            let resp = json!({"jsonrpc":"2.0", "id":null, "error":{"code":-32700, "message":format!("Parse error: invalid UTF-8: {e}")}});
                            if !send(&mut out, &resp) { break; }
                            continue;
                        }
                    },
                    Err(e) => {
                        eprintln!("[bladebro] stdin read error: {e}");
                        break;
                    }
                };

                if line.trim().is_empty() { continue; }

                let msg: Value = match serde_json::from_str(&line) {
                    Ok(v) => v,
                    Err(e) => {
                        // JSON-RPC 2.0 §5.1: a parse error gets a -32700
                        // response with id null. The old silent-drop left a
                        // client whose request was truncated mid-write
                        // waiting for a response forever.
                        eprintln!("[bladebro] invalid JSON: {e}");
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": null,
                            "error": { "code": -32700, "message": format!("Parse error: {e}") }
                        });
                        if !send(&mut out, &resp) { break; }
                        continue;
                    }
                };

                // §5.1: non-object requests (arrays, strings, numbers) get
                // -32600 Invalid Request — not "method not found".
                if !msg.is_object() || !msg.get("method").map(|m| m.is_string()).unwrap_or(false) {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": if msg.is_object() { msg.get("id").cloned() } else { None },
                        "error": { "code": -32600, "message": "Invalid Request: expected an object with a string 'method'" }
                    });
                    if !send(&mut out, &resp) { break; }
                    continue;
                }

                let id = msg.get("id").cloned();
                // §4.4: notifications (no id) never get a response.
                // Captured before `id` is consumed by the handlers.
                let is_notification = id.is_none();
                let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
                let params = msg.get("params").cloned().unwrap_or(Value::Null);

                // Per-request version negotiation (SEP-2575).
                let version = match request_version(&params) {
                    Ok(v) => v,
                    Err(bad) => {
                        if !is_notification {
                            let resp = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32022,
                                    "message": format!("unsupported protocol version: {bad}"),
                                    "data": { "supportedVersions": SUPPORTED_VERSIONS },
                                }
                            });
                            if !send(&mut out, &resp) { break; }
                        }
                        continue;
                    }
                };

                // Reject invalid plans before launching Chrome or switching lanes.
                if method == "tools/call" {
                    if let Err(error) = super::validate::tool_call(&params) {
                        if !is_notification {
                            let mut text = format!("\u{2717} error: {error}");
                            // A typo must never reveal the previous profile.
                            // Read the config without consuming a lane switch.
                            if let Some(p) = page.as_ref().filter(|p| {
                                !p.is_closed() && crate::realbrowser::launch_fingerprint() == launched
                            }) {
                                text.push_str(&format!("\n--- current page state ---\n{}", p.view(1200)));
                            }
                            let mut result = json!({"content":[{"type":"text","text":text}],"isError":true});
                            shape_result(&mut result, version);
                            if !send(&mut out, &json!({"jsonrpc":"2.0","id":id,"result":result})) { break; }
                        }
                        continue;
                    }
                    // A saved result can outlive its browser. Do not launch,
                    // reconnect, drain notices or change lanes just to page it.
                    if params["name"] == "see" {
                        if let Some(read) = super::see_artifact(&params["arguments"]) {
                            if !is_notification {
                                let mut result = match read {
                                    Ok(text) => json!({"content":[{"type":"text","text":text}]}),
                                    Err(e) => json!({"content":[{"type":"text","text":format!("✗ error: {e}")}],"isError":true}),
                                };
                                shape_result(&mut result, version);
                                if !send(&mut out, &json!({"jsonrpc":"2.0","id":id,"result":result})) { break; }
                            }
                            continue;
                        }
                    }
                }

                let response = match method {
                    "initialize" => Some(handle_initialize(id, &params)),
                    "initialized" | "notifications/initialized" => None,
                    "server/discover" => Some(handle_discover(id, version)),
                    "tools/list" => Some(handle_tools_list(id, version)),
                    "tools/call" => {
                        // === LAZY LAUNCH + SELF-HEAL ===
                        // Ensure Chrome is running before any tool call.
                        // Cases: first call (page=None), idle shutdown
                        // (page=None), Chrome crashed (is_closed), or the
                        // lane/launch settings changed. An attached page
                        // retains the user's browser endpoint even after
                        // its tab closes. Check drift before recovering it.
                        //
                        // The drift check re-reads the lane + config every
                        // call: `rb on|off` (and `rb mode|use|profile|visible`)
                        // must take effect on a long-lived MCP session, whose
                        // browser would otherwise keep the old lane until it
                        // happens to die — the observed "rb on does nothing".
                        let lane_switched = crate::realbrowser::refresh_lane();
                        let drifted = crate::realbrowser::session_drifted(
                            browser.is_some() || page.is_some(),
                            lane_switched,
                            crate::realbrowser::launch_fingerprint(),
                            launched,
                        );
                        if !drifted {
                            if let Some(p) = page.as_mut() {
                                if p.is_closed() && p.browser_reachable().await {
                                    if let Err(e) = p.replace_closed_tab().await {
                                        if !is_notification {
                                            let mut result = json!({
                                                "content":[{"type":"text","text":format!("Tab recovery failed: {e}. Command not sent.")}],
                                                "isError":true
                                            });
                                            shape_result(&mut result, version);
                                            if !send(&mut out, &json!({"jsonrpc":"2.0","id":id,"result":result})) { break; }
                                        }
                                        continue;
                                    }
                                    relaunch_note = Some("note: the controlled tab closed. Opened about:blank and kept other tabs open.".into());
                                }
                            }
                        }
                        let need_launch = drifted
                            || page.is_none()
                            || page.as_ref().map(|p| p.is_closed()).unwrap_or(true);
                        if need_launch {
                            let mut append_real_context = false;
                            if browser.is_some() {
                                if drifted {
                                    eprintln!(
                                        "[bladebro] lane/settings changed — relaunching Chrome"
                                    );
                                    if let Some(b) = browser.take() {
                                        shutdown_browser(b).await;
                                    }
                                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                                    relaunch_note = Some(match (lane_switched, crate::realbrowser::real_lane()) {
                                        (true, true) => {
                                            append_real_context = true;
                                            "note: real-browser lane is now ON — Chrome was relaunched (page state reset to about:blank; navigate to continue).".into()
                                        }
                                        (true, false) => "note: the real-browser lane is now OFF — Chrome was relaunched as the isolated agent browser. Page state reset to about:blank; navigate to continue.".into(),
                                        (false, true) => {
                                            append_real_context = true;
                                            "note: real-browser settings or cloned profile updated — Chrome was relaunched with the updated profile/settings (page state reset to about:blank; navigate to continue).".into()
                                        }
                                        (false, false) => "note: browser settings changed (e.g. audio) — Chrome was relaunched with the updated settings. Page state reset to about:blank; navigate to continue.".into(),
                                    });
                                } else {
                                    // Chrome crashed or is dead, kill it first.
                                    eprintln!("[bladebro] browser connection lost, relaunching...");
                                    if let Some(b) = browser.take() {
                                        shutdown_browser(b).await;
                                    }
                                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                                    relaunch_note = Some(if call_navigates(&params) {
                                        "note: Chrome was restarted before this call (connection lost; prior tabs and refs cleared).".into()
                                    } else {
                                        "note: Chrome was restarted (connection lost) — page state reset to about:blank. Navigate to continue.".into()
                                    });
                                }
                            } else if drifted {
                                // Attach session (never owned): `rb off` /
                                // settings change must DETACH — drop the
                                // attached page; the user's browser is not
                                // ours to close. The launch below opens the
                                // browser the current lane/settings call for.
                                eprintln!(
                                    "[bladebro] lane/settings changed — detaching from the attached browser"
                                );
                                page = None;
                                relaunch_note = Some(if crate::realbrowser::real_lane() {
                                    append_real_context = true;
                                    "note: real-browser lane settings changed — bladebro detached from the attached browser (left running, untouched) and reopened per the current settings (page state reset to about:blank; navigate to continue).".into()
                                } else {
                                    "note: the real-browser lane is now OFF — bladebro detached from the attached browser (left running, untouched) and relaunched as the isolated agent browser. Page state reset to about:blank; navigate to continue.".into()
                                });
                            } else if idle_closed && relaunch_note.is_none() {
                                // Post-idle relaunch: the agent's refs
                                // are all gone. Say so explicitly.
                                idle_closed = false;
                                relaunch_note = Some(if call_navigates(&params) {
                                    "note: Chrome was restarted before this call after idle shutdown (prior tabs and refs cleared).".into()
                                } else {
                                    "note: Chrome was restarted after idle shutdown — page state reset to about:blank. Navigate to continue.".into()
                                });
                            } else {
                                eprintln!("[bladebro] launching Chrome (first tool call)...");
                            }
                            match launch_browser(use_pipe, host, port).await {
                                Ok((new_page, new_browser)) => {
                                    browser = new_browser;
                                    page = Some(new_page);
                                    launched = crate::realbrowser::launch_fingerprint();
                                    if crate::realbrowser::real_lane() {
                                        let ctx_note = crate::realbrowser::active_context_note();
                                        if append_real_context {
                                            relaunch_note = Some(match relaunch_note.take() {
                                                Some(prev) => format!("{prev}\n{ctx_note}"),
                                                None => ctx_note,
                                            });
                                        } else if relaunch_note.is_none() {
                                            relaunch_note = Some(ctx_note);
                                        }
                                    }
                                    // Set knowledge base on the new page.
                                    if let Some(ref mut p) = page {
                                        p.set_knowledge(knowledge.clone());
                                    }
                                    // Restore resource blocking after relaunch.
                                    if let Some(ref bc) = block_classes {
                                        if let Some(ref mut p) = page {
                                            let _ = p.set_block_classes(bc).await;
                                        }
                                    }
                                    // First-run warming: seed cache/cookies/HSTS
                                    // by visiting a few top sites. Only runs once.
                                    // The note explains WHY the first tool call
                                    // took ~10s before the agent's request ran.
                                    if !crate::realbrowser::real_lane()
                                        && crate::session_profile::SessionProfile::claim_warming()
                                    {
                                        if let Some(ref mut p) = page {
                                            warm_profile(p).await;
                                        }
                                        // Compose with any existing note (e.g. a
                                        // drift relaunch onto this lane) instead
                                        // of clobbering it — the agent must see
                                        // BOTH the lane switch and the warming.
                                        let warm = "note: first run — the profile was warmed (google.com, github.com, wikipedia.org visited to seed cookies/HSTS/history) before this call.";
                                        relaunch_note = Some(match relaunch_note.take() {
                                            Some(prev) => format!("{prev}\n{warm}"),
                                            None => warm.to_string(),
                                        });
                                    }
                                }
                                Err(e) => {
                                    eprintln!("[bladebro] Chrome launch failed: {e}");
                                    if !is_notification {
                                        let mut result = json!({
                                            "content": [{ "type": "text", "text":
                                                format!("\u{2717} Could not launch Chrome: {e}. Check browser/CHROME_PATH settings and startup diagnostics; the tool was not dispatched.") }],
                                            "isError": true,
                                        });
                                        // This early return bypasses the normal result shaping.
                                        shape_result(&mut result, version);
                                        if !send(&mut out, &json!({"jsonrpc":"2.0","id":id,"result":result})) { break; }
                                    }
                                    continue;
                                }
                            }
                        }

                        // === CALL THE TOOL ===
                        // Clone id for retry paths — handle_tools_call consumes it.
                        let id_retry = id.clone();
                        let _hc_t = std::time::Instant::now();
                        let res = {
                            let p = page.as_mut().unwrap();
                            call_tool(&mut signals, handle_tools_call(id, &params, p)).await
                        };
                        let Some(res) = res else {
                            cancelled_by_signal(&mut out, id_retry, is_notification, version);
                            break;
                        };
                        if std::env::var("NAV_TIMING").is_ok() {
                            eprintln!("[nav-timing] handle_tools_call total: {:?}", _hc_t.elapsed());
                        }

                        // handle_tools_call returns Result<Value, BladeError>:
                        // Ok(Value) = normal response. Err(Closed) = browser
                        // died during the call, need to relaunch + retry.
                        let resp = match res {
                            Ok(Ok(v)) => v,
                            Ok(Err(BladeError::Closed)) if !page.as_ref().unwrap().browser_reachable().await => {
                                // Self-heal: relaunch, then retry — but ONLY
                                // idempotent reads. Blindly re-running a
                                // click/type/submit after a crash can
                                // double-fire the action (double purchase,
                                // duplicate message): the first dispatch may
                                // have landed before the connection died.
                                let retry_safe = super::retry_safe(
                                    params.get("name").and_then(Value::as_str).unwrap_or(""),
                                    &params["arguments"],
                                );
                                eprintln!("[bladebro] browser closed during tool call, reconnecting...");
                                if let Some(b) = browser.take() {
                                    shutdown_browser(b).await;
                                }
                                page = None;
                                match launch_browser(use_pipe, host, port).await {
                                    Ok((new_page, new_browser)) => {
                                        browser = new_browser;
                                        page = Some(new_page);
                                        launched = crate::realbrowser::launch_fingerprint();
                                        // Set knowledge base on the new page.
                                        if let Some(ref mut p) = page {
                                            p.set_knowledge(knowledge.clone());
                                        }
                                        // Restore resource blocking after relaunch.
                                        if let Some(ref bc) = block_classes {
                                            if let Some(ref mut p) = page {
                                                let _ = p.set_block_classes(bc).await;
                                            }
                                        }
                                        if retry_safe {
                                            relaunch_note = Some(
                                                "note: Chrome crashed and was restarted — page state reset to about:blank. Navigate to continue.".into()
                                            );
                                            let id_retry2 = id_retry.clone();
                                            let p = page.as_mut().unwrap();
                                            // Same guard as the first attempt: a
                                            // panic here used to unwind out of
                                            // serve() and kill the whole session.
                                            match call_tool(&mut signals, handle_tools_call(id_retry2, &params, p)).await {
                                                None => {
                                                    cancelled_by_signal(&mut out, id_retry, is_notification, version);
                                                    break;
                                                }
                                                Some(Err(_)) => panicked(id_retry),
                                                Some(Ok(Ok(v))) => v,
                                                Some(Ok(Err(e))) => {
                                                    eprintln!("[bladebro] retry after reconnect failed: {e}");
                                                    json!({
                                                        "jsonrpc": "2.0",
                                                        "id": id_retry,
                                                        "result": {
                                                            "content": [{ "type": "text", "text":
                                                                format!("\u{2717} Browser connection lost. Bladebro reconnected but the retry failed: {e}. Try the tool call again.") }],
                                                            "isError": true,
                                                        }
                                                    })
                                                }
                                            }
                                        } else {
                                            json!({
                                                "jsonrpc": "2.0",
                                                "id": id_retry,
                                                "result": {
                                                    "content": [{ "type": "text", "text":
                                                        "\u{2717} Browser connection was lost mid-action. Chrome has been restarted (page reset to about:blank). The action's outcome is UNKNOWN — it may have taken effect before the crash. Inspect the result at the destination before deciding whether to repeat the action.".to_string() }],
                                                    "isError": true,
                                                }
                                            })
                                        }
                                    }
                                    Err(e) => {
                                        eprintln!("[bladebro] reconnect failed: {e}");
                                        json!({
                                            "jsonrpc": "2.0",
                                            "id": id_retry,
                                            "result": {
                                                "content": [{ "type": "text", "text":
                                                    format!("\u{2717} Browser connection lost. Bladebro tried to reconnect but failed: {e}. The server is still running, try again in a moment.") }],
                                                "isError": true,
                                            }
                                        })
                                    }
                                }
                            }
                            Ok(Err(e)) => {
                                // Dead-tab recovery: the attached tab was
                                // closed externally (window.close, site
                                // nav). CDP reports it as a plain error,
                                // not Closed — detect, open a fresh tab,
                                // switch, and retry ONCE.
                                let msg = e.to_string();
                                if matches!(e, BladeError::Closed) || super::is_dead_tab_error(&e) {
                                    eprintln!("[bladebro] attached tab died, opening a fresh tab...");
                                    let p = page.as_mut().unwrap();
                                    match p.replace_closed_tab().await {
                                        Ok(()) if super::retry_safe(
                                            params.get("name").and_then(Value::as_str).unwrap_or(""),
                                            &params["arguments"],
                                        ) => {
                                            relaunch_note = Some(
                                                "note: the attached tab closed externally; bladebro opened a fresh tab (about:blank) and retried.".into()
                                            );
                                            let p = page.as_mut().unwrap();
                                            match call_tool(&mut signals, handle_tools_call(id_retry.clone(), &params, p)).await {
                                                None => {
                                                    cancelled_by_signal(&mut out, id_retry, is_notification, version);
                                                    break;
                                                }
                                                Some(Err(_)) => panicked(id_retry),
                                                Some(Ok(Ok(v))) => v,
                                                Some(Ok(Err(e2))) => json!({
                                                    "jsonrpc": "2.0",
                                                    "id": id_retry,
                                                    "error": { "code": -32603, "message": e2.to_string() }
                                                }),
                                            }
                                        }
                                        Ok(()) => json!({
                                            "jsonrpc": "2.0", "id": id_retry,
                                            "result": {"content": [{"type":"text", "text":"Tab closed mid-action; outcome UNKNOWN. A fresh tab is ready. Inspect the destination before repeating the action."}], "isError":true}
                                        }),
                                        Err(re) => json!({
                                            "jsonrpc": "2.0",
                                            "id": id_retry,
                                            "error": { "code": -32603, "message": format!("{msg} (tab recovery failed: {re})") }
                                        }),
                                    }
                                } else {
                                    json!({
                                        "jsonrpc": "2.0",
                                        "id": id_retry,
                                        "error": {
                                            "code": -32603,
                                            "message": msg,
                                        }
                                    })
                                }
                            }
                            Err(_) => panicked(id_retry),
                        };
                        // Revalidate GL liveness on a bounded cadence: a
                        // mid-session GPU crash degrades the browser to null
                        // WebGL while the recorded verdict still claims GL.
                        // The refresh demotes the state so the advisory below
                        // fires on THIS result instead of the lane silently
                        // serving a broken GL profile.
                        if let Some(p) = page.as_mut() {
                            p.gl_health_refresh().await;
                        }
                        let mut resp = resp;
                        if let Some(result) = resp.get_mut("result") {
                            // Prepend advisory notes to the first text content
                            // block: a relaunch reset the page state, a
                            // degradation was detected (GL loss, headless or
                            // sandbox fallback, ...), and/or this process runs
                            // a replaced binary (the fix is in the file on
                            // disk, not in the running process). Every
                            // applicable one-shot note is appended — a taken
                            // slot must never drop another note.
                            let mut notes: Vec<String> = Vec::new();
                            if let Some(note) = relaunch_note.take() {
                                notes.push(note);
                            }
                            if !stale_warned && crate::platform::stale_binary() {
                                stale_warned = true;
                                notes.push(
                                    "note: this MCP process runs a binary that was replaced on disk — restart the app that spawned it (e.g. opencode) to pick up the new build; this session keeps working meanwhile.".into()
                                );
                            }
                            notes.extend(crate::browser::pending_notes());
                            if !notes.is_empty() {
                                if let Some(content) = result.get_mut("content").and_then(|c| c.as_array_mut()) {
                                    if let Some(text) = content.first_mut().and_then(|c| c.get_mut("text")) {
                                        if let Some(original) = text.as_str() {
                                            *text = Value::String(super::proto::append_notices(original.into(), &notes.join("\n"), super::proto::json_response(&params["arguments"])));
                                        }
                                    } else {
                                        content.insert(0, json!({ "type": "text", "text": notes.join("\n") }));
                                    }
                                }
                            }
                            shape_result(result, version);
                        }
                        last_activity = std::time::Instant::now();
                        // Track block config for restoration after relaunch.
                        // Always sync from current page state so changes are captured.
                        {
                            let rules = page.as_ref().map(|p| p.block_rules()).unwrap_or(0);
                            if rules != 0 {
                                let mut classes = Vec::new();
                                if rules & 1 != 0 { classes.push("images"); }
                                if rules & 2 != 0 { classes.push("fonts"); }
                                if rules & 4 != 0 { classes.push("media"); }
                                if rules & 8 != 0 { classes.push("trackers"); }
                                block_classes = Some(classes.join(","));
                            } else {
                                block_classes = None;
                            }
                        }
                        Some(resp)
                    }
                    // Removed in 2026-07-28; kept for legacy keepalive clients.
                    "ping" => {
                        let mut result = json!({});
                        shape_result(&mut result, version);
                        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                    }
                    _ => Some(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": -32601,
                            "message": format!("method not found: {method}"),
                        }
                    })),
                };

                if let Some(resp) = response {
                    // §4.4: notifications (no id) NEVER get a response —
                    // the old code replied with id:null, which strict
                    // clients treat as a broken peer.
                    if is_notification {
                        continue;
                    }
                    if !send(&mut out, &resp) { break; }
                }
            }
            _ = idle_check.tick() => {
                // Reap an owned browser that already exited (e.g. user closed
                // a visible real-browser window manually): frees the child
                // wait status immediately (no `<defunct>` zombie) and cleans
                // up `sess-<pid>` so `rb refresh` / `rb forget` work right away.
                if browser.as_mut().is_some_and(|b| b.has_exited()) {
                    eprintln!("[bladebro] owned browser exited externally — cleaning up session");
                    if let Some(b) = browser.take() {
                        shutdown_browser(b).await;
                    }
                    page = None;
                }
                // Periodic login snapshot for crash/power-loss resilience.
                // We persist the authoritative live cookie store (CDP), never
                // a hot copy of the on-disk profile: copying a live Chrome
                // profile tears its SQLite and you come back logged out.
                if browser.is_some() && last_sync.elapsed() >= sync_interval {
                    if let Some(ref p) = page {
                        if !p.cdp_ref().is_closed() && !crate::realbrowser::real_lane() {
                            if let Err(e) = crate::logins::snapshot(p.cdp_ref()).await { eprintln!("[bladebro] login snapshot failed: {e}"); }
                        }
                    }
                    // Sync knowledge base to disk (prune + write).
                    {
                        let kb = knowledge.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(mut kb) = kb.lock() {
                                kb.prune();
                                kb.sync();
                            }
                        }).await;
                    }
                    last_sync = std::time::Instant::now();
                }
                // Proactive GL re-probe between tool calls (S2): a degraded
                // GPU usually recovers on its own, and the refresh re-arms
                // the mask on a verdict transition before the agent's next
                // call. Internally rate-limited to once a minute; skips the
                // real lane.
                if browser.is_some() {
                    if let Some(p) = page.as_mut() {
                        if !p.cdp_ref().is_closed() {
                            p.gl_health_refresh().await;
                        }
                    }
                }
                if idle_secs > 0
                    && browser.is_some()
                    && last_activity.elapsed().as_secs() > idle_secs
                    && crate::realbrowser::should_idle_shutdown()
                {
                    eprintln!(
                        "[bladebro] idle timeout ({}s), shutting down Chrome to save memory",
                        idle_secs
                    );
                    if let Some(b) = browser.take() {
                        // Persist live logins before killing Chrome so nothing
                        // is lost between the last periodic snapshot and exit.
                        // (Never on the real lane — not our cookie store.)
                        if let Some(ref p) = page {
                            if !crate::realbrowser::real_lane() {
                                if let Err(e) = crate::logins::snapshot(p.cdp_ref()).await { eprintln!("[bladebro] login snapshot failed: {e}"); }
                            }
                        }
                        shutdown_browser(b).await;
                    }
                    page = None;
                    idle_closed = true;
                }
            }
        }
    }

    // Clean up on exit: persist live logins, then kill Chrome gracefully
    // (flushes the session profile back to the template), abort page tasks.
    if let Some(b) = browser.take() {
        // Persist live logins before killing Chrome.
        // (Never on the real lane — not our cookie store.)
        if let Some(ref p) = page {
            if !crate::realbrowser::real_lane() {
                if let Err(e) = crate::logins::snapshot(p.cdp_ref()).await {
                    eprintln!("[bladebro] login snapshot failed: {e}");
                }
            }
        }
        shutdown_browser(b).await;
    }
    drop(page);
    // Sync knowledge base to disk on shutdown.
    if let Ok(mut kb) = knowledge.lock() {
        kb.prune();
        kb.sync();
    }
    Ok(())
}

/// Write one JSON-RPC message line. `false` means the client is gone
/// (EPIPE, closed pipe): the caller breaks to the graceful teardown, exactly
/// like stdin EOF. Returning the error with `?` used to skip that teardown —
/// owned Chrome dropped without its Browser.close flush, no login snapshot,
/// no knowledge sync — whenever a client died before its response was due.
fn send(out: &mut impl Write, msg: &Value) -> bool {
    match writeln!(out, "{msg}").and_then(|_| out.flush()) {
        Ok(()) => true,
        Err(e) => {
            // Not eprintln!: the dead client may have taken stderr with it,
            // and a panic here would skip the teardown all the same.
            let _ = writeln!(
                std::io::stderr(),
                "[bladebro] stdout write failed ({e}) — client gone, shutting down Chrome gracefully"
            );
            false
        }
    }
}

/// Answer a call cut short by a termination signal (the caller then breaks
/// to the teardown). Its effect is unknowable: a click/submit may already
/// have landed.
fn cancelled_by_signal(
    out: &mut impl Write,
    id: Option<Value>,
    is_notification: bool,
    version: Option<&str>,
) {
    // Not eprintln!: a SIGHUP can mean the host (and its stderr) is gone.
    let _ = writeln!(
        std::io::stderr(),
        "[bladebro] termination signal during a tool call — cancelled it; shutting down Chrome gracefully"
    );
    if is_notification {
        return;
    }
    let mut result = json!({
        "content": [{ "type": "text", "text": "\u{2717} bladebro is shutting down (termination signal): this call was cancelled mid-flight and its outcome is UNKNOWN. After the restart, inspect the destination before repeating it." }],
        "isError": true,
    });
    shape_result(&mut result, version);
    send(out, &json!({"jsonrpc":"2.0","id":id,"result":result}));
}

/// True when the incoming MCP `tools/call` already navigates to a URL on its
/// own (`act navigate`, `act` with `url=`, or `see` with `url=`). Used to keep
/// pre-call restart notices truthful: claiming "page state reset to
/// about:blank. Navigate to continue." on a call that JUST navigated misleads
/// the agent.
fn call_navigates(params: &Value) -> bool {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = &params["arguments"];
    let has_url = args
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|u| !u.trim().is_empty());
    match name {
        "see" => has_url,
        "act" => {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("");
            action == "navigate"
                || (has_url
                    && !matches!(
                        action,
                        "download"
                            | "collect"
                            | "state"
                            | "set-cookie"
                            | "cookies"
                            | "del-cookie"
                            | "open-tab"
                            | "close-tab"
                            | "switch-tab"
                            | "save"
                            | "load"
                    ))
        }
        _ => false,
    }
}

/// The answer to a tool handler that panicked (caught by `call_tool`).
fn panicked(id: Option<Value>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32603,
            "message": "internal panic in tool handler (see stderr) — session survived, retry or re-see",
        }
    })
}

/// Run one tool call unless a termination signal arrives first (`None`).
///
/// Cancel rather than finish: a host sends SIGTERM once it has decided to
/// end the session (MCP stdio shutdown: close stdin, wait, SIGTERM, then
/// SIGKILL after a short grace), and stdin EOF is only noticed between
/// calls. A long call (a navigate to a slow server, a `run` with waits)
/// outlives that grace, so finishing it first forfeits the graceful Chrome
/// flush the signal is meant to trigger. A panic is caught (`Some(Err)`)
/// so one bad call never takes the whole session down.
async fn call_tool<F>(
    signals: &mut ShutdownSignals,
    call: F,
) -> Option<std::thread::Result<Result<Value>>>
where
    F: std::future::Future<Output = Result<Value>>,
{
    tokio::select! {
        biased;
        _ = signals.recv() => None,
        res = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(call)) => Some(res),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every dispatch site (first attempt, crash retry, dead-tab retry) runs
    // its handler through `call_tool`; this pins the guard they rely on.
    #[tokio::test]
    async fn call_tool_contains_a_panicking_handler() {
        let mut signals = ShutdownSignals::new(false);
        let handler = async {
            if std::hint::black_box(true) {
                panic!("tool handler bug");
            }
            Ok(Value::Null)
        };
        let res = call_tool(&mut signals, handler).await;
        assert!(
            matches!(res, Some(Err(_))),
            "a handler panic must be caught, not unwind out of serve()"
        );
    }

    #[test]
    fn call_navigates_distinguishes_navigating_from_in_page_calls() {
        assert!(call_navigates(&json!({
            "name": "act",
            "arguments": {"action": "navigate", "url": "https://example.com"}
        })));
        assert!(call_navigates(&json!({
            "name": "act",
            "arguments": {"action": "click", "text": "Go", "url": "https://example.com"}
        })));
        assert!(call_navigates(&json!({
            "name": "see",
            "arguments": {"mode": "content", "url": "https://example.com"}
        })));
        assert!(!call_navigates(&json!({
            "name": "act",
            "arguments": {"action": "click", "ref": "e5"}
        })));
        assert!(!call_navigates(&json!({
            "name": "act",
            "arguments": {"action": "download", "url": "https://example.com/a.pdf"}
        })));
        assert!(!call_navigates(&json!({
            "name": "see",
            "arguments": {"mode": "model"}
        })));
    }
}
