//! CLI daemon: lifecycle (spawn/stop/pidfile) and the socket server loop.
//!
//! Same lifecycle guarantees as the MCP server: lazy launch, self-healing
//! mid-session (crash relaunch + lane/settings drift), idle timeout
//! (`BLADE_IDLE_TIMEOUT`, 0 disables), periodic login snapshot + knowledge
//! sync, and pidfile-ownership teardown so a ghost daemon can never unlink a
//! live daemon's socket.

use crate::error::{BladeError, Result};

#[cfg(unix)]
use super::{
    daemon_running, dispatch, ignore_sighup, peer_uid_matches_self, socket_dir_trusted,
    socket_path, warm_profile,
};
#[cfg(unix)]
use crate::page::Page;
#[cfg(unix)]
use serde_json::{json, Value};

/// Best-effort daemon restart so a lane switch takes effect immediately:
/// a running daemon holds the OLD lane's browser. Unix only (daemon mode is).
pub(super) async fn restart_daemon_for_lane() {
    #[cfg(unix)]
    {
        if daemon_running() {
            let _ = stop_daemon().await;
        }
    }
}

/// Stop the daemon before the clone template is replaced or wiped, and FAIL
/// when it does not stop. Unlike a lane switch (which running surfaces pick
/// up at their next action), a daemon left running here keeps its clone
/// session: on exit it copies the stale clone back over a refresh, or keeps
/// its browser running inside a wiped root. Unix only (daemon mode is).
pub(super) async fn stop_daemon_for_clone_change() -> Result<()> {
    #[cfg(unix)]
    {
        if daemon_running() {
            stop_daemon().await.map_err(|e| {
                BladeError::Other(format!(
                    "the daemon did not stop ({e}) — its clone session would outlive this \
                     change. Run `bladebro stop`, then retry."
                ))
            })?;
        }
    }
    Ok(())
}

/// The same lock guards binding and stale-file cleanup. A shutting down
/// daemon can already have dropped its listener while still saving state.
#[cfg(unix)]
fn try_daemon_lock(path: &std::path::Path) -> Result<Option<std::fs::File>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(path.with_extension("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        return Err(error.into());
    }
    Ok(Some(lock))
}

#[cfg(unix)]
fn remove_socket(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::FileTypeExt;
    match path.symlink_metadata() {
        Ok(m) if m.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => {
            return Err(BladeError::Other(format!(
                "refusing to remove {}: not a daemon socket",
                path.display()
            )))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// Start the CLI daemon: persistent Chrome + Unix socket server.
/// Same lifecycle as MCP (lazy launch, self-healing, idle timeout, reaper).
#[cfg(unix)]
pub async fn run_daemon() -> Result<()> {
    use tokio::io::{AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    // Ignore SIGHUP — the daemon must survive the parent CLI exiting.
    #[cfg(unix)]
    ignore_sighup();
    // SIGTERM/SIGINT listeners for the daemon's whole lifetime (not SIGHUP,
    // see above). Registered before anything can keep the daemon busy, so
    // a signal that lands mid-request or mid-launch is buffered, not lost.
    let mut signals = crate::platform::ShutdownSignals::new(false);

    let path = socket_path();
    // Hold an OS lock for the daemon lifetime. A connect/remove/bind sequence
    // alone races two cold starts and can unlink the winner's live socket.
    if let Some(parent) = path.parent() {
        crate::platform::secure_create_dir_all(parent)?;
    }
    // Trust boundary: never serve from a state dir that is not an
    // owner-only directory owned by this user — the connect-check alone
    // would bless any co-user listener planted through a loose tree as
    // "the daemon", capturing every request and authoring every response.
    if !socket_dir_trusted() {
        return Err(BladeError::Other(format!(
            "refusing to run the daemon: state dir {} is not an owner-only directory owned by the current user — check BLADE_HOME/XDG_STATE_HOME and its permissions",
            path.parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        )));
    }
    let Some(_lock) = try_daemon_lock(&path)? else {
        eprintln!(
            "[bladebro] daemon already running or starting on {}",
            path.display()
        );
        return Ok(());
    };
    // Never steal a LIVE daemon's socket: connect to check first. Without
    // this, a second `bladebro daemon` rebinds over the active one and
    // orphans it — a ghost that keeps its Chrome but that `stop` can no
    // longer reach (and whose death later unlinks the new daemon's socket).
    match std::os::unix::net::UnixStream::connect(&path) {
        Ok(_) => {
            eprintln!(
                "[bladebro] daemon already running on {} — exiting",
                path.display()
            );
            return Ok(());
        }
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => remove_socket(&path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }

    let listener = UnixListener::bind(&path)
        .map_err(|e| BladeError::Other(format!("failed to bind socket {}: {e}", path.display())))?;

    // SECURITY: Restrict socket to owner-only. Without this, the socket
    // inherits umask permissions (often 755), which on misconfigured systems
    // (umask 000) lets any local user connect and control the browser.
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .and_then(|_| {
            crate::platform::secure_write_file(
                &pid_path(),
                std::process::id().to_string().as_bytes(),
            )
        })
    {
        drop(listener);
        remove_socket(&path)?;
        return Err(BladeError::Other(format!(
            "cannot publish daemon state: {e}"
        )));
    }
    eprintln!("[bladebro] daemon listening on {}", path.display());

    let mut browser: Option<crate::browser::Browser> = None;
    let mut page: Option<Page> = None;
    // Launch-input fingerprint of the live browser + one-shot stale-binary
    // latch (see the per-command drift check below).
    let mut launched = 0u64;
    let mut stale_warned = false;
    // Track resource-blocking config so it survives idle shutdown/relaunch.
    let mut block_classes: Option<String> = None;
    let mut last_activity = std::time::Instant::now();
    let idle_secs: u64 = std::env::var("BLADE_IDLE_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    let mut idle_check = tokio::time::interval(std::time::Duration::from_secs(15));
    idle_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let knowledge = crate::knowledge::load_shared();
    // Periodic profile sync: every 60s while Chrome is alive,
    // sync the session profile to the template. SIGKILL resilience.
    let mut last_sync = std::time::Instant::now();
    let sync_interval = std::time::Duration::from_secs(60);

    loop {
        tokio::select! {
            // Graceful shutdown on SIGTERM/SIGINT — checked first, so a
            // signal buffered during the last request ends the loop before
            // another connection is served.
            biased;
            _ = signals.recv() => {
                eprintln!("[bladebro] termination signal \u{2014} shutting down Chrome gracefully");
                break;
            }
            // Accept new connections.
            accept = listener.accept() => {
                let (stream, _) = match accept {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("[bladebro] accept error: {e}");
                        continue;
                    }
                };
                // Only this user's processes may drive the daemon — the
                // 0600 socket already enforces it; this rejects a foreign
                // peer even if the mode was loosened underneath us.
                {
                    use std::os::fd::AsRawFd;
                    if !peer_uid_matches_self(stream.as_raw_fd()) {
                        continue;
                    }
                }

                let mut reader = BufReader::new(stream);
                let mut input = Vec::new();
                // Bounded read: a client that connects and never writes (or
                // dies mid-request) must not stall the whole daemon — accepts,
                // signals and the idle timer all sit behind this await.
                let read = tokio::select! {
                    biased;
                    _ = signals.recv() => break,
                    read = tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    crate::framing::read_until_limited(&mut reader, b'\n', &mut input, MAX_REQUEST_BYTES),
                )
                    => read,
                };
                match read {
                    Ok(Ok(_)) if input.ends_with(b"\n") => {}
                    _ => continue, // io error, or a silent client — drop it
                }
                let line = match std::str::from_utf8(&input) {
                    Ok(line) => line,
                    Err(_) => continue,
                };
                let line = line.trim();
                if line.is_empty() { continue; }

                let mut req: Value = match serde_json::from_str(line) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                let args = req.get_mut("args").map(Value::take).unwrap_or_else(|| json!({}));
                let tool = req.get("tool").and_then(|t| t.as_str()).unwrap_or("");
                let cwd = req.get("cwd").and_then(Value::as_str);

                // Stop command.
                if tool == "stop" {
                    // Flush the knowledge base BEFORE acknowledging: once
                    // `bladebro stop` returns, consent/visits/timing/block
                    // knowledge must already be durable on disk.
                    if let Ok(mut kb) = knowledge.lock() {
                        kb.prune();
                        kb.sync();
                    }
                    let resp = json!({ "ok": true, "text": "daemon stopped" });
                    let resp_str = serde_json::to_string(&resp).unwrap_or_default();
                    let _ = reader.get_mut().write_all(resp_str.as_bytes()).await;
                    let _ = reader.get_mut().write_all(b"\n").await;
                    eprintln!("[bladebro] daemon stopping (stop command)");
                    break;
                }

                // The command's own lane/settings vs this daemon's (see
                // `refusal`). Refused, not relaunched: the live browser may
                // hold another command stream's page state.
                if let Some(why) = refusal(&req) {
                    let resp = json!({ "ok": false, "error": why });
                    let resp_str = serde_json::to_string(&resp).unwrap_or_default();
                    let _ = reader.get_mut().write_all(resp_str.as_bytes()).await;
                    let _ = reader.get_mut().write_all(b"\n").await;
                    continue;
                }

                // Lazy launch + self-heal + lane/settings drift (same as the
                // MCP server): a running browser belongs to the lane it was
                // launched on, so `rb on|off` (or a hand-edited config) must
                // relaunch it — otherwise the switch is silently ignored.
                // An attach session retains the user's browser endpoint
                // even if its tab closed. Check drift before recovering it.
                let lane_switched = crate::realbrowser::refresh_lane();
                let drifted = crate::realbrowser::session_drifted(
                    browser.is_some() || page.is_some(),
                    lane_switched,
                    crate::realbrowser::launch_fingerprint(),
                    launched,
                );
                let mut replaced_tab = false;
                if !drifted {
                    if let Some(p) = page.as_mut() {
                        if p.is_closed() && p.browser_reachable().await {
                            if let Err(e) = p.replace_closed_tab().await {
                                let resp = json!({"ok":false,"error":format!("Tab recovery failed: {e}. Command not sent.")});
                                let _ = reader.get_mut().write_all(format!("{resp}\n").as_bytes()).await;
                                continue;
                            }
                            replaced_tab = true;
                        }
                    }
                }
                let need_launch = drifted
                    || page.is_none()
                    || page.as_ref().map(|p| p.is_closed()).unwrap_or(true);
                let mut detached_attach = false;
                if need_launch {
                    if browser.is_some() {
                        eprintln!(
                            "[bladebro] browser relaunch: {}",
                            if drifted { "lane/settings changed" } else { "connection lost" }
                        );
                        if let Some(b) = browser.take() {
                            b.shutdown_gracefully().await;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    } else if drifted {
                        // Attach session (never owned): detach — drop the
                        // attached page; the user's browser is not ours to
                        // close. The launch below opens the browser the
                        // current lane/settings call for.
                        eprintln!(
                            "[bladebro] lane/settings changed — detaching from the attached browser"
                        );
                        detached_attach = true;
                        page = None;
                    }
                    match launch_browser().await {
                        Ok((new_page, new_browser)) => {
                            browser = new_browser;
                            page = Some(new_page);
                            launched = crate::realbrowser::launch_fingerprint();
                            if let Some(ref mut p) = page {
                                p.set_knowledge(knowledge.clone());
                            }
                            if let Some(ref bc) = block_classes {
                                if let Some(ref mut p) = page {
                                    let _ = p.set_block_classes(bc).await;
                                }
                            }
                            // Never warm the real lane: it would navigate the
                            // user's own browser to seed sites.
                            if !crate::realbrowser::real_lane()
                                && crate::session_profile::SessionProfile::claim_warming()
                            {
                                if let Some(ref mut p) = page {
                                    warm_profile(p).await;
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("[bladebro] Chrome launch failed: {e}");
                            let resp = json!({ "ok": false, "error": format!("Chrome launch failed: {e}") });
                            let resp_str = serde_json::to_string(&resp).unwrap_or_default();
                            let _ = reader.get_mut().write_all(resp_str.as_bytes()).await;
                            let _ = reader.get_mut().write_all(b"\n").await;
                            continue;
                        }
                    }
                }

                // Dispatch.
                let result = {
                    let p = page.as_mut().unwrap();
                    dispatch_or_shutdown(&mut signals, tool, &args, cwd, p).await
                };
                let Some(result) = result else {
                    eprintln!("[bladebro] termination signal during a command \u{2014} cancelled it; shutting down Chrome gracefully");
                    let resp_str = serde_json::to_string(&cancelled_by_signal()).unwrap_or_default();
                    let _ = reader.get_mut().write_all(resp_str.as_bytes()).await;
                    let _ = reader.get_mut().write_all(b"\n").await;
                    break;
                };

                // GL cadence revalidation (see `Page::gl_health_refresh`):
                // demote a stale GL verdict before the advisories below so a
                // mid-session loss surfaces on this response instead of the
                // lane silently serving a broken GL profile.
                if let Some(p) = page.as_mut() {
                    p.gl_health_refresh().await;
                }

                // One-line advisories for the human: a mid-session lane switch
                // actually landed, or this daemon runs a binary that was
                // replaced on disk (a restart is one `bladebro stop` away).
                let mut advisories: Vec<String> = Vec::new();
                if drifted {
                    advisories.push(match (detached_attach, lane_switched, crate::realbrowser::real_lane()) {
                        (false, true, true) => "note: real-browser lane ON — relaunched as your own browser (page state reset)".into(),
                        (false, true, false) => "note: real-browser lane OFF — relaunched as the isolated agent browser (page state reset)".into(),
                        (false, false, true) => "note: real-browser settings or profile clone updated — relaunched browser (page state reset)".into(),
                        (false, false, false) => "note: browser settings changed (e.g. audio) — relaunched browser (page state reset)".into(),
                        (true, _, true) => "note: real-browser settings changed — detached from the attached browser and reopened per the current settings (page state reset)".into(),
                        (true, _, false) => "note: real-browser lane OFF — detached from the attached browser (left running, untouched) and relaunched as the isolated agent browser (page state reset)".into(),
                    });
                }
                if replaced_tab {
                    advisories.push("note: the controlled tab closed. Opened about:blank and kept other tabs open.".into());
                }
                if !stale_warned && crate::platform::stale_binary() {
                    stale_warned = true;
                    advisories.push(
                        "note: this daemon runs a binary that was replaced on disk — `bladebro stop` to pick up the new build".into(),
                    );
                }
                advisories.extend(crate::browser::pending_notes());
                let json_resp = crate::mcp::server::json_response(&args);
                let with_notes = |text: String| -> String {
                    if advisories.is_empty() {
                        text
                    } else {
                        crate::mcp::server::append_notices(text, &advisories.join("\n"), json_resp)
                    }
                };

                let mut cancelled = false;
                let resp = match result {
                    Ok(r) => json!({
                        "ok": true,
                        "text": with_notes(r.text),
                        "image": r.image,
                        "image_ext": r.image_ext,
                        "image_path": r.image_path,
                        "is_error": r.is_error,
                    }),
                    Err(BladeError::Closed) if !page.as_ref().unwrap().browser_reachable().await => {
                        // Self-heal: relaunch and retry.
                        eprintln!("[bladebro] browser closed during tool call, reconnecting...");
                        if let Some(b) = browser.take() {
                            b.shutdown_gracefully().await;
                        }
                        page = None;
                        match launch_browser().await {
                            Ok((new_page, new_browser)) => {
                                browser = new_browser;
                                page = Some(new_page);
                                launched = crate::realbrowser::launch_fingerprint();
                                if let Some(ref mut p) = page {
                                    p.set_knowledge(knowledge.clone());
                                }
                                if let Some(ref bc) = block_classes {
                                    if let Some(ref mut p) = page {
                                        let _ = p.set_block_classes(bc).await;
                                    }
                                }
                                let p = page.as_mut().unwrap();
                                if !crate::mcp::server::retry_safe(tool, &args) {
                                    json!({"ok":false,"error":"Browser connection lost mid-action; outcome UNKNOWN. Chrome restarted. Inspect the destination before repeating the action."})
                                } else { match dispatch_or_shutdown(&mut signals, tool, &args, cwd, p).await {
                                    Some(Ok(r)) => json!({
                                        "ok": true,
                                        "text": with_notes(r.text),
                                        "image": r.image,
                                        "image_ext": r.image_ext,
                                        "image_path": r.image_path,
                                        "is_error": r.is_error,
                                    }),
                                    Some(Err(e)) => json!({ "ok": false, "error": e.to_string() }),
                                    None => {
                                        cancelled = true;
                                        cancelled_by_signal()
                                    }
                                } }
                            }
                            Err(e) => json!({ "ok": false, "error": format!("reconnect failed: {e}") }),
                        }
                    }
                    Err(e) if matches!(e, BladeError::Closed) || crate::mcp::server::is_dead_tab_error(&e) => {
                        eprintln!("[bladebro] attached tab died, opening a fresh tab...");
                        let p = page.as_mut().unwrap();
                        match p.replace_closed_tab().await {
                            Ok(()) if crate::mcp::server::retry_safe(tool, &args) => {
                                advisories.push(
                                    "note: the attached tab closed externally; bladebro opened a fresh tab (about:blank) and retried."
                                        .into(),
                                );
                                match dispatch_or_shutdown(&mut signals, tool, &args, cwd, p).await {
                                    Some(Ok(r)) => json!({
                                        "ok": true,
                                        "text": crate::mcp::server::append_notices(
                                            r.text,
                                            &advisories.join("\n"),
                                            json_resp
                                        ),
                                        "image": r.image,
                                        "image_ext": r.image_ext,
                                        "image_path": r.image_path,
                                        "is_error": r.is_error,
                                    }),
                                    Some(Err(e2)) => json!({ "ok": false, "error": e2.to_string() }),
                                    None => {
                                        cancelled = true;
                                        cancelled_by_signal()
                                    }
                                }
                            }
                            Ok(()) => json!({
                                "ok": true,
                                "text": "Tab closed mid-action; outcome UNKNOWN. A fresh tab is ready. Inspect the destination before repeating the action.",
                                "is_error": true,
                            }),
                            Err(re) => json!({
                                "ok": false,
                                "error": format!("{e} (tab recovery failed: {re})")
                            }),
                        }
                    }
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                };

                // Track block config for restoration after relaunch.
                {
                    let rules = page.as_ref().map(|p| p.block_rules()).unwrap_or(0);
                    if rules != 0 {
                        block_classes =
                            Some(crate::page::intercept::InterceptState::describe(rules));
                    } else {
                        block_classes = None;
                    }
                }

                let resp_str = serde_json::to_string(&resp).unwrap_or_default();
                let _ = reader.get_mut().write_all(resp_str.as_bytes()).await;
                let _ = reader.get_mut().write_all(b"\n").await;
                if cancelled {
                    eprintln!("[bladebro] termination signal during a command \u{2014} cancelled it; shutting down Chrome gracefully");
                    break;
                }

                last_activity = std::time::Instant::now();
            }
            _ = idle_check.tick() => {
                // Reap an owned browser that already exited (e.g. user closed
                // a visible real-browser window manually) so it never sits as
                // a `<defunct>` zombie or holds a stale `sess-<pid>` dir.
                if browser.as_mut().is_some_and(|b| b.has_exited()) {
                    eprintln!("[bladebro] owned browser exited externally — cleaning up session");
                    if let Some(b) = browser.take() {
                        b.shutdown_gracefully().await;
                    }
                    page = None;
                }
                // Real lane: the browser is the user's — never yanked by the
                // idle timer unless `idle_shutdown` opts in.
                if idle_secs > 0
                    && browser.is_some()
                    && last_activity.elapsed().as_secs() > idle_secs
                    && crate::realbrowser::should_idle_shutdown()
                {
                    eprintln!("[bladebro] idle timeout ({idle_secs}s), shutting down Chrome");
                    if let Some(b) = browser.take() {
                        if let Some(ref p) = page {
                            if !crate::realbrowser::real_lane() {
                                if let Err(e) = crate::logins::snapshot(p.cdp_ref()).await { eprintln!("[bladebro] login snapshot failed: {e}"); }
                            }
                        }
                        b.shutdown_gracefully().await;
                    }
                    page = None;
                }
                // Periodic login snapshot (same as MCP server). Persist the
                // authoritative live cookie store, never a hot profile copy.
                if browser.is_some() && last_sync.elapsed() > sync_interval {
                    last_sync = std::time::Instant::now();
                    // Never snapshot on the real lane: the user's live cookie
                    // store is not ours to hoard into the data dir.
                    if !crate::realbrowser::real_lane() {
                        if let Some(ref p) = page {
                            if !p.cdp_ref().is_closed() {
                                if let Err(e) = crate::logins::snapshot(p.cdp_ref()).await { eprintln!("[bladebro] login snapshot failed: {e}"); }
                            }
                        }
                    }
                    // Sync the knowledge base to disk (prune + write) —
                    // consent/visits/timing/block-risk compound across sessions.
                    let kb = knowledge.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Ok(mut kb) = kb.lock() {
                            kb.prune();
                            kb.sync();
                        }
                    }).await;
                }
            }
        }
    }

    // Stop accepting new connections immediately before tearing down Chrome.
    drop(listener);

    // Cleanup: persist live logins, then kill Chrome gracefully.
    // (Never on the real lane — not our cookie store.)
    if let Some(ref p) = page {
        if !crate::realbrowser::real_lane() {
            if let Err(e) = crate::logins::snapshot(p.cdp_ref()).await {
                eprintln!("[bladebro] login snapshot failed: {e}");
            }
        }
    }
    if let Some(b) = browser {
        b.shutdown_gracefully().await;
    }
    // Flush the knowledge base before exit (consent, visits, timing, risk).
    if let Ok(mut kb) = knowledge.lock() {
        kb.prune();
        kb.sync();
    }
    // Clean up only while WE still own the socket + pidfile. If a newer
    // daemon has taken over (this one is a "ghost"), unlinking would
    // delete the LIVE daemon's files and orphan it in turn — the
    // self-perpetuating ghost cycle. Ownership test: the pidfile says us.
    if read_pid_file() == Some(std::process::id() as i32) {
        remove_socket(&path)?;
        std::fs::remove_file(pid_path())?;
    }
    eprintln!("[bladebro] daemon stopped");
    Ok(())
}

/// Run one command unless a termination signal arrives first (`None`).
/// Cancel rather than finish: `bladebro stop` on a busy daemon and a
/// service manager both escalate to SIGKILL after a short grace, and a long
/// command (a navigate to a slow server) would outlive it, forfeiting the
/// graceful Chrome flush the signal is meant to trigger.
#[cfg(unix)]
async fn dispatch_or_shutdown(
    signals: &mut crate::platform::ShutdownSignals,
    tool: &str,
    args: &Value,
    cwd: Option<&str>,
    page: &mut Page,
) -> Option<Result<super::ToolResult>> {
    use futures_util::FutureExt;
    let call = crate::platform::CLI_CWD.scope(cwd.map(Into::into), dispatch(tool, args, page));
    tokio::select! {
        biased;
        _ = signals.recv() => None,
        outcome = std::panic::AssertUnwindSafe(call).catch_unwind() => {
            Some(match outcome {
                Ok(res) => res,
                Err(panic_val) => {
                    let msg = panic_val
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| panic_val.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("unknown internal panic");
                    eprintln!("[bladebro] panic caught in daemon tool handler ({tool}): {msg}");
                    Err(BladeError::Other(format!(
                        "internal error in {tool} (panic caught; daemon stayed alive): {msg}"
                    )))
                }
            })
        }
    }
}

/// The reply to a command cut short by a termination signal. Its effect is
/// unknowable: a click/submit may already have landed.
#[cfg(unix)]
fn cancelled_by_signal() -> Value {
    json!({
        "ok": false,
        "error": "daemon shutting down (termination signal): the command was cancelled mid-flight and its outcome is UNKNOWN. Inspect the destination before repeating it (the next command starts a fresh daemon).",
    })
}

#[cfg(not(unix))]
pub async fn run_daemon() -> Result<()> {
    Err(BladeError::Other(
        "daemon mode is Unix-only (requires Unix sockets)".into(),
    ))
}

/// Launch the lane's browser and create a Page for the daemon.
/// Cleans up the browser if any step after launch fails.
#[cfg(unix)]
async fn launch_browser() -> Result<(Page, Option<crate::browser::Browser>)> {
    // Re-read the lane at every launch: `rb on|off` (or a hand-edited
    // config) takes effect on the next launch, even inside a long-lived
    // daemon or MCP process. The daemon/MCP loops additionally detect the
    // change mid-session and relaunch a live browser (see run_daemon).
    crate::realbrowser::init_lane();
    let (browser, base, ws_path) = crate::browser::launch_endpoint().await?;
    let result = async {
        let (session, browser_client) =
            crate::cdp::attach_session(&base, ws_path.as_deref()).await?;
        let page = Page::attach(session, &base, browser_client).await?;
        if browser.is_some() && !crate::realbrowser::real_lane() {
            crate::logins::restore(page.cdp_ref()).await?;
        }
        Ok(page)
    }
    .await;

    match result {
        Ok(page) => Ok((page, browser)),
        Err(e) => {
            // Clean up a browser we launched (attach lane: never ours).
            if let Some(b) = browser {
                b.shutdown_gracefully().await;
            }
            Err(e)
        }
    }
}

// ── Per-command settings ────────────────────────────────────────────────

/// Largest request line (newline included) the daemon reads; a longer one
/// is dropped mid-read. The CLI checks against the same number before
/// sending, so an oversized command fails with a reason instead.
#[cfg(unix)]
pub(super) const MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;

/// Settings a command sets through its environment that the DAEMON reads
/// from its own — inherited from whichever command auto-started it, or the
/// shell that ran `bladebro daemon`: the browser binary, network identity,
/// fingerprint, profile, and how results are shaped. A command that sets
/// one differently would otherwise run silently with the daemon's value.
/// Not listed: where the daemon lives (BLADE_HOME/XDG_*: another value is
/// another daemon), client-side knobs (BLADE_CMD_TIMEOUT, BLADE_PLAIN),
/// daemon lifecycle (BLADE_IDLE_TIMEOUT), MCP-only (BLADE_TRANSPORT) and
/// diagnostics. The lane (BLADE_LANE + `rb` config) travels separately as
/// the command's resolved lane.
#[cfg(unix)]
const DAEMON_SCOPED_ENV: &[&str] = &[
    "CHROME_PATH",
    "BLADE_CHROME_FLAGS",
    "BLADE_PROFILE_DIR",
    "BLADE_FRESH",
    "BLADE_INCOGNITO",
    "BLADE_NO_WARMING",
    "BLADE_PROXY",
    "BLADE_LOCALE",
    "BLADE_TZ",
    "BLADE_GPU",
    "BLADE_WEBGL",
    "BLADE_MEDIA",
    "BLADE_NOISE",
    "BLADE_PERMS",
    "BLADE_CONSENT",
    "BLADE_PACE",
    "BLADE_NO_COMPRESS",
    "BLADE_NO_ACTIVATE",
    "BLADE_AUDIO",
];

#[cfg(unix)]
fn lane_name(real: bool) -> &'static str {
    if real {
        "real"
    } else {
        "agent"
    }
}

/// The request for one tool call: this command's resolved lane and the
/// daemon-scoped settings it sets, so the daemon can refuse to serve it
/// with different ones ([`settings_mismatch`]).
#[cfg(unix)]
pub(super) fn daemon_request(tool: &str, args: &Value) -> Value {
    let env: serde_json::Map<String, Value> = DAEMON_SCOPED_ENV
        .iter()
        .filter_map(|&k| {
            let v = std::env::var(k).ok().filter(|v| !v.is_empty())?;
            Some((k.to_string(), Value::String(v)))
        })
        .collect();
    let mut req = json!({
        "tool": tool,
        "args": args,
        "lane": lane_name(crate::realbrowser::real_lane()),
        "env": env,
    });
    if tool == "run" || matches!(args["action"].as_str(), Some("pdf" | "batch")) {
        let cwd = std::env::current_dir().ok();
        req["cwd"] = json!(cwd.as_deref().and_then(std::path::Path::to_str));
    }
    req
}

/// Why this daemon must not serve `req` (`None` = serve it): the command
/// resolved another lane, or set a daemon-scoped variable to a value the
/// daemon does not run with. Without this the daemon ran every command in
/// ITS lane — `BLADE_LANE=agent bladebro nav bank.com` after `rb on` drove
/// the user's real browser. A setting the command does not set is the
/// daemon's (documented daemon-wide behavior); a request without the
/// fields (an older CLI) is served as before. Values are compared, never
/// echoed: BLADE_PROXY can carry credentials.
#[cfg(unix)]
fn settings_mismatch(
    req: &Value,
    daemon_real_lane: bool,
    daemon_env: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let mut differ: Vec<String> = Vec::new();
    if let Some(lane) = req.get("lane").and_then(Value::as_str) {
        let ours = lane_name(daemon_real_lane);
        if lane != ours {
            differ.push(format!("lane (this command: {lane}, daemon: {ours})"));
        }
    }
    if let Some(env) = req.get("env").and_then(Value::as_object) {
        // Only the listed names: a request cannot make the daemon compare
        // or name anything else from its environment.
        for &k in DAEMON_SCOPED_ENV {
            if let Some(v) = env.get(k).and_then(Value::as_str) {
                if daemon_env(k).as_deref() != Some(v) {
                    differ.push(k.to_string());
                }
            }
        }
    }
    if differ.is_empty() {
        return None;
    }
    Some(format!(
        "refused: this command's settings differ from the running daemon's — {}. Nothing was run. \
         The daemon keeps the settings it was started with: run 'bladebro stop' and retry to \
         restart it with this command's, or add --no-daemon to run just this command in its own \
         browser.",
        differ.join(", ")
    ))
}

/// Why this daemon must not serve `req` ([`settings_mismatch`]), judged
/// against the lane it would serve it in — `BLADE_LANE`, else the `rb`
/// config, so an `rb on|off` since the last command counts. That lane is
/// computed here, never switched: the lane flag describes the browser that
/// is RUNNING, and the login snapshots (periodic, idle, shutdown) and the
/// idle hum consult it until a served command relaunches. A refusal that
/// switched it relabelled a live real-lane session as agent, so the
/// `bladebro stop` the refusal recommends snapshotted the user's own
/// cookies into the agent's logins.json.
#[cfg(unix)]
fn refusal(req: &Value) -> Option<String> {
    let serving_lane = crate::realbrowser::lane_from(
        std::env::var("BLADE_LANE").ok().as_deref(),
        crate::realbrowser::config().enabled,
    );
    settings_mismatch(req, serving_lane, |k| std::env::var(k).ok())
}

// ── Daemon lifecycle helpers ───────────────────────────────────────────

/// Path of the daemon pid file. Stale files (SIGKILL) are detected by
/// checking whether the pid is alive, and only then killed.
#[cfg(unix)]
fn pid_path() -> std::path::PathBuf {
    crate::platform::blade_dir().join("cli.pid")
}

#[cfg(unix)]
fn read_pid_file() -> Option<i32> {
    std::fs::read_to_string(pid_path())
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[cfg(unix)]
fn process_alive(pid: i32) -> bool {
    pid > 1 && crate::platform::process_alive(pid as u32)
}

/// Verify the pid is actually a bladebro process before killing it — pids
/// get recycled and a blind kill could hit an innocent process. macOS uses
/// ps executable identity; an unreadable identity never authorizes a kill.
#[cfg(unix)]
fn looks_like_bladebro(pid: i32) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .is_ok_and(|comm| comm.trim() == "bladebro")
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .is_ok_and(|output| {
                std::path::Path::new(String::from_utf8_lossy(&output.stdout).trim())
                    .file_name()
                    .is_some_and(|name| name == "bladebro")
            })
    }
}

/// How long `stop` waits for the daemon to answer before terminating it.
/// The daemon serves one connection at a time, so the stop request queues
/// behind whatever it is running; this lets a short command finish first.
#[cfg(unix)]
const STOP_ANSWER_SECS: u64 = 10;

/// Stop the daemon: graceful over the socket; idempotent when nothing runs.
///
/// Reliability: if the socket is gone but the pid file says a daemon is
/// alive (wedged, or SIGKILLed mid-cleanup), terminate it — otherwise
/// `stop` would lie "not running" while an orphan Chrome kept running.
/// A daemon that is still bound but does not answer within
/// `STOP_ANSWER_SECS` (busy with a long command, or wedged) gets the same
/// SIGTERM: the daemon cancels the command in flight and still tears down
/// gracefully.
#[cfg(unix)]
pub async fn stop_daemon() -> Result<String> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let path = socket_path();
    if !path.try_exists()? && !pid_path().try_exists()? {
        return Ok("daemon not running".into());
    }
    if !socket_dir_trusted() {
        return Err(BladeError::Other(
            "refusing to stop a daemon in an untrusted directory — check BLADE_HOME ownership and permissions".into(),
        ));
    }
    let owner = read_pid_file();
    let mut unanswered = false;

    // Graceful path: a live daemon answers the stop command itself
    // (it flushes logins + knowledge before acknowledging).
    let connection = match UnixStream::connect(&path) {
        Ok(stream) => Some(stream),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            None
        }
        Err(e) => return Err(e.into()),
    };
    if let Some(mut stream) = connection {
        use std::os::fd::AsRawFd;
        if !peer_uid_matches_self(stream.as_raw_fd()) {
            return Err(BladeError::Other(
                "refusing to stop a daemon owned by another user".into(),
            ));
        }
        stream.set_read_timeout(Some(std::time::Duration::from_secs(STOP_ANSWER_SECS)))?;
        writeln!(stream, "{{\"tool\":\"stop\"}}")?;
        stream.flush()?;
        let mut resp = String::new();
        match stream.read_to_string(&mut resp) {
            Ok(_) => {
                let response: Value = serde_json::from_str(resp.trim())?;
                if response.get("ok").and_then(Value::as_bool) != Some(true) {
                    return Err(BladeError::Other(
                        "daemon did not acknowledge shutdown".into(),
                    ));
                }
                // Wait for the original daemon's teardown. A new daemon at
                // the same path has its own pidfile and should be left alone.
                // Browser close can use two 2s CDP deadlines, a 1s ownership check,
                // and a 3s process grace; allow time for the profile copy as well.
                let start = std::time::Instant::now();
                let mut delay = std::time::Duration::from_millis(2);
                while path.try_exists()? && (owner.is_none() || read_pid_file() == owner) {
                    if start.elapsed() >= std::time::Duration::from_secs(10) {
                        return Err(BladeError::Other("daemon acknowledged stop but cleanup is still running; check again before restarting".into()));
                    }
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(std::time::Duration::from_millis(100));
                }
                return Ok("daemon stopped".into());
            }
            // No answer in time: the request is still queued behind the
            // daemon's current one, or the daemon is wedged. Bubbling the
            // read timeout up failed `stop` with "Resource temporarily
            // unavailable" while the queued stop fired later anyway.
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                unanswered = true;
            }
            Err(e) => return Err(e.into()),
        }
    }

    // A stale pid can name another bladebro process (e.g. a live MCP
    // server). If the lock is free there is no daemon to signal. Remove
    // only stale files, under the lock that guards daemon startup.
    if let Some(_lock) = try_daemon_lock(&path)? {
        if unanswered {
            return Err(BladeError::Other(
                "daemon did not answer and no longer holds its lock — check before restarting"
                    .into(),
            ));
        }
        clear_stale_state(&path, owner)?;
        return Ok("daemon not running".into());
    }

    let Some(pid) = owner
        .filter(|&pid| read_pid_file() == owner && process_alive(pid) && looks_like_bladebro(pid))
    else {
        return Err(BladeError::Other(format!(
            "cannot verify the daemon holding {} — left running; try 'bladebro stop' again",
            path.display()
        )));
    };
    // A second stop can race the first one's teardown. Wait on the
    // lifetime lock, not only kill(pid, 0) which also reports zombies.
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        if read_pid_file() != owner || !process_alive(pid) || !looks_like_bladebro(pid) {
            break;
        }
        if unsafe { libc::kill(pid, signal) } != 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ESRCH) {
                return Err(e.into());
            }
        }
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if let Some(_lock) = try_daemon_lock(&path)? {
                clear_stale_state(&path, owner)?;
                if unanswered {
                    return Ok(format!("daemon (pid {pid}) did not answer within {STOP_ANSWER_SECS}s (busy or wedged) — terminated; any command it was running was cancelled, outcome unknown"));
                }
                return Ok(format!("daemon (pid {pid}) was unresponsive — terminated"));
            }
            if read_pid_file() != owner {
                return Ok(format!("daemon (pid {pid}) terminated"));
            }
        }
    }
    Err(BladeError::Other(format!(
        "could not confirm shutdown of daemon (pid {pid}) — check before restarting"
    )))
}

#[cfg(unix)]
fn clear_stale_state(path: &std::path::Path, owner: Option<i32>) -> Result<()> {
    if read_pid_file() == owner {
        remove_socket(path)?;
        if owner.is_some() {
            std::fs::remove_file(pid_path())?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub async fn stop_daemon() -> Result<String> {
    Ok("daemon mode is Unix-only — commands run one-shot on this platform".into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn settings_mismatch_refuses_another_lane_and_differing_explicit_settings() {
        let daemon_env = |k: &str| (k == "BLADE_PROXY").then(|| "http://127.0.0.1:9".to_string());
        let check = |req: Value, real: bool| settings_mismatch(&req, real, daemon_env);

        // Same lane, nothing set: served.
        assert_eq!(check(json!({"lane": "agent", "env": {}}), false), None);
        // BLADE_LANE=agent against a real-lane daemon (`rb on`), and back.
        let why = check(json!({"lane": "agent", "env": {}}), true).unwrap();
        assert!(
            why.contains("lane (this command: agent, daemon: real)"),
            "{why}"
        );
        assert!(
            why.contains("bladebro stop") && why.contains("--no-daemon"),
            "{why}"
        );
        assert!(check(json!({"lane": "real", "env": {}}), false).is_some());
        // Same value: served. Another value, or one the daemon lacks:
        // refused by name — the value itself is never echoed.
        assert_eq!(
            check(
                json!({"lane": "agent", "env": {"BLADE_PROXY": "http://127.0.0.1:9"}}),
                false
            ),
            None
        );
        let why = check(
            json!({"lane": "agent", "env": {"BLADE_PROXY": "http://u:SECRET@h:1"}}),
            false,
        )
        .unwrap();
        assert!(
            why.contains("BLADE_PROXY") && !why.contains("SECRET"),
            "{why}"
        );
        let why = check(
            json!({"lane": "agent", "env": {"CHROME_PATH": "/x"}}),
            false,
        )
        .unwrap();
        assert!(why.contains("CHROME_PATH"), "{why}");
        let why = check(
            json!({"lane": "agent", "env": {"BLADE_NO_ACTIVATE": "1"}}),
            false,
        )
        .unwrap();
        assert!(why.contains("BLADE_NO_ACTIVATE"), "{why}");
        // Unlisted names are not the daemon's business.
        assert_eq!(
            check(
                json!({"lane": "agent", "env": {"BLADE_HOME": "/x", "PATH": "/y"}}),
                false
            ),
            None
        );
        // An older CLI's request (no lane/env fields) is served as before.
        assert_eq!(check(json!({"tool": "see", "args": {}}), true), None);
    }

    #[test]
    fn a_refused_request_leaves_the_lane_flag_alone() {
        // The lane flag and BLADE_HOME are process-global (other tests read
        // the flag through `hum_enabled`), so the check runs in a child copy
        // of this test binary with its own scratch home.
        const CHILD: &str = "BLADE_DAEMON_REFUSAL_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            // A daemon whose browser was launched on the agent lane; the rb
            // config has since been switched on without a daemon restart (a
            // hand edit, a racing toggle). A command that resolved the agent
            // lane would now be served on the real one: refused.
            crate::realbrowser::set_real_lane(false);
            let why = refusal(&json!({"tool": "see", "lane": "agent", "env": {}}))
                .expect("a command from the other lane must be refused");
            assert!(why.contains("daemon: real"), "{why}");
            // The flag still describes the browser that is running — the
            // login snapshots and the idle hum consult it until the next
            // served command relaunches. A refusal that switched it let
            // `bladebro stop` snapshot a real-lane session's cookies into
            // the agent's logins.json (lane_from is symmetric; this is the
            // direction that never sets the real lane in a test).
            assert!(
                !crate::realbrowser::real_lane(),
                "a refused request switched the daemon's lane"
            );
            return;
        }
        let home = std::env::temp_dir().join(format!("blade-refusal-lane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("realbrowser.json"), br#"{"enabled":true}"#).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "cli::daemon::tests::a_refused_request_leaves_the_lane_flag_alone",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("BLADE_HOME", &home)
            .env_remove("BLADE_LANE")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let report = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "child check failed:\n{report}");
        // The child must have run the check, not filtered it away.
        assert!(report.contains("1 passed"), "child ran no test:\n{report}");
    }
}
