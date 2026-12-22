//! File-producing handlers: `pdf` + `download` (with the #22 correlation).
//!
//! Downloads are correlated by a guid snapshot taken BEFORE the trigger, so
//! a completed earlier transfer can never be reported for a later request —
//! the `download_correlation_tests` at the bottom pin that contract.

use serde_json::{json, Value};

use crate::error::{BladeError, Result};
use crate::page::{DownloadInfo, Page};

/// V20: export the current page as a PDF. Page.printToPDF → base64 → decode
/// → artifact file. Optional `path` writes to an explicit location instead.
/// Options: landscape (default false), printBackground (default true),
/// scale (default 1.0, clamped 0.1-2.0).
pub async fn handle_pdf(page: &mut Page, args: &Value) -> Result<String> {
    let landscape = args
        .get("landscape")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let print_bg = args
        .get("printBackground")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let scale = args
        .get("scale")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0)
        .clamp(0.1, 2.0);

    // SECURITY: validate an explicit target BEFORE rendering, and refuse
    // to replace anything that already exists. A PDF export has no business
    // destroying what lives at `path` — a prompt-injected page steering the
    // agent at an existing file (saved sessions, project source, .git
    // objects, keychain files) would otherwise replace it with PDF bytes,
    // irreversibly, and still get a clean "pdf saved" success.
    let explicit = args
        .get("path")
        .and_then(|p| p.as_str())
        .filter(|p| !p.is_empty())
        .map(crate::platform::output_path)
        .transpose()?;
    if let Some(pb) = &explicit {
        if let Err(e) = crate::platform::validate_write_path(pb) {
            return Err(BladeError::Other(e));
        }
        ensure_new_output(pb).map_err(BladeError::Other)?;
        if let Some(parent) = pb.parent() {
            crate::platform::secure_create_dir_all(parent)
                .map_err(|e| BladeError::Other(format!("pdf dir: {e}")))?;
        }
    }

    let res = page
        .cdp_ref()
        .send(
            "Page.printToPDF",
            Some(json!({
                "landscape": landscape,
                "printBackground": print_bg,
                "scale": scale,
            })),
        )
        .await?;

    if let Some(exc) = res.get("exceptionDetails") {
        let msg = exc
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(|d| d.as_str())
            .unwrap_or("printToPDF failed");
        return Err(BladeError::Other(format!("pdf failed: {msg}")));
    }
    let data = res.get("data").and_then(|d| d.as_str()).unwrap_or("");
    if data.is_empty() {
        return Err(BladeError::Other("printToPDF returned no data".into()));
    }
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| BladeError::Other(format!("pdf base64 decode: {e}")))?;

    let path = match explicit {
        Some(pb) => {
            // Reserve the name atomically. Another export can finish between
            // the preflight check and Chrome returning the bytes.
            crate::platform::secure_create_file(&pb, &bytes)
                .map_err(|e| BladeError::Other(format!("pdf write {}: {e}", pb.display())))?;
            pb.display().to_string()
        }
        None => crate::artifacts::write_artifact_bytes(&bytes, "pdf")?,
    };
    Ok(format!("pdf saved: {} ({} bytes)", path, bytes.len()))
}

/// Refuse a PDF export that would replace an existing file/dir/symlink.
/// A symlink is refused on the entry itself (never write through it), and
/// a dangling link must not be silently replaced either — an export target
/// the operator did not create is not ours to overwrite.
fn ensure_new_output(pb: &std::path::Path) -> std::result::Result<(), String> {
    match pb.symlink_metadata() {
        Ok(_) => Err(format!(
            "refusing to overwrite existing path: {} — save to a new path instead",
            pb.display()
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot check PDF path {}: {e}", pb.display())),
    }
}

#[cfg(test)]
mod pdf_output_tests {
    use super::*;

    #[test]
    fn ensure_new_output_refuses_existing_files_dirs_and_symlinks() {
        let dir = std::env::temp_dir().join(format!("blade-pdf-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fresh = dir.join("fresh.pdf");
        assert!(ensure_new_output(&fresh).is_ok());
        let existing = dir.join("existing.pdf");
        std::fs::write(&existing, b"%PDF-old").unwrap();
        assert!(ensure_new_output(&existing).is_err());
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(ensure_new_output(&sub).is_err());
        #[cfg(unix)]
        {
            let victim = dir.join("victim.txt");
            std::fs::write(&victim, b"keep").unwrap();
            let link = dir.join("link.pdf");
            std::os::unix::fs::symlink(&victim, &link).unwrap();
            assert!(ensure_new_output(&link).is_err());
            assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// How long a completed pre-existing entry is held back (no-url flow) so a
/// download whose CDP event trails the triggering click can still win (#22).
const DOWNLOAD_REUSE_GRACE: std::time::Duration = std::time::Duration::from_millis(900);

/// Basename of a download URL (query/fragment stripped). Used to prefer the
/// right entry when several downloads appear at once.
fn expected_filename(url: &str) -> Option<String> {
    if url.is_empty() {
        return None;
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or("");
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Does `filename` name the file `expected` asked for? Handles Chrome's
/// de-duplication suffix ("report.pdf" arriving as "report (1).pdf").
fn download_name_matches(filename: &str, expected: &str) -> bool {
    if filename == expected {
        return true;
    }
    let split_ext = |s: &str| -> (String, String) {
        match s.rfind('.') {
            Some(i) if i > 0 => (s[..i].to_string(), s[i..].to_string()),
            _ => (s.to_string(), String::new()),
        }
    };
    let (f_stem, f_ext) = split_ext(filename);
    let (e_stem, e_ext) = split_ext(expected);
    if e_stem.is_empty() || !f_ext.eq_ignore_ascii_case(&e_ext) {
        return false;
    }
    let f_stem = if f_stem.ends_with(')') {
        match f_stem.rfind(" (") {
            Some(i)
                if i + 2 < f_stem.len() - 1
                    && f_stem[i + 2..f_stem.len() - 1]
                        .chars()
                        .all(|c| c.is_ascii_digit()) =>
            {
                f_stem[..i].to_string()
            }
            _ => f_stem,
        }
    } else {
        f_stem
    };
    f_stem == e_stem
}

/// Pick the entry to wait on: among candidates (tracker entries outside the
/// caller's guid baseline), a name match against the requested URL wins;
/// otherwise the newest one.
fn pick_candidate<'a>(
    cands: &[&'a DownloadInfo],
    expected: Option<&str>,
) -> Option<&'a DownloadInfo> {
    if cands.is_empty() {
        return None;
    }
    if let Some(exp) = expected {
        if let Some(m) = cands
            .iter()
            .rev()
            .copied()
            .find(|d| download_name_matches(&d.filename, exp))
        {
            return Some(m);
        }
    }
    cands.last().copied()
}

/// Format a completed download from the file itself: real on-disk size +
/// final path + source URL. Chrome's "completed" event only says the browser
/// finished writing somewhere — a sandboxed browser that cannot reach the
/// downloads dir (Flatpak) completes into a private tree the host never
/// sees — so a missing file is an error, never a completion.
fn describe_download(d: &DownloadInfo) -> std::result::Result<String, String> {
    let mut actual_path = std::path::PathBuf::from(&d.path);
    if !std::fs::metadata(&actual_path).is_ok_and(|m| m.is_file()) {
        // Chrome deduplicates conflicting filenames ("report (1).pdf") on disk;
        // if filePath wasn't present in downloadProgress, locate the matching
        // newest file in the same downloads directory.
        if let Some(dir) = actual_path.parent() {
            if let Ok(rd) = std::fs::read_dir(dir) {
                let mut best: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
                for entry in rd.flatten() {
                    let fname = entry.file_name().to_string_lossy().to_string();
                    if download_name_matches(&fname, &d.filename) {
                        if let Ok(meta) = entry.metadata() {
                            if meta.is_file() {
                                if let Ok(mt) = meta.modified() {
                                    if best.as_ref().is_none_or(|(b, _)| mt > *b) {
                                        best = Some((mt, entry.path()));
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some((_, p)) = best {
                    actual_path = p;
                }
            }
        }
    }
    match std::fs::metadata(&actual_path) {
        Ok(m) if m.is_file() => {
            if let Some(dir) = actual_path.parent() {
                if dir == crate::platform::blade_dir().join("downloads") {
                    crate::artifacts::rotate_downloads_except(dir, &actual_path);
                }
            }
            Ok(format!(
                "download complete: {} ({} bytes)\nfrom: {}",
                actual_path.display(),
                m.len(),
                d.url
            ))
        }
        _ => Err(format!(
            "download not on disk: the browser reported {} complete ({} bytes), but {} does not exist — \
             the browser saved it where bladebro cannot read it (a sandboxed browser without access \
             to the downloads dir). For a URL that needs no login, retry with body=true.\nfrom: {}",
            d.filename, d.received_bytes, d.path, d.url
        )),
    }
}

/// Wait for the correlated download to reach a terminal state (#22).
///
/// Candidates are tracker entries not present in `seen` (the caller's guid
/// baseline, taken before the trigger). `reuse_guid` (no-url flow:
/// click-then-`act download`) additionally admits the newest pre-existing
/// entry — but a completed one is only returned after
/// [`DOWNLOAD_REUSE_GRACE`], so a fresh download registering right after the
/// call still wins over a stale entry.
async fn wait_for_download(
    downloads: &std::sync::Arc<std::sync::Mutex<Vec<DownloadInfo>>>,
    seen: &[String],
    expected: Option<&str>,
    deadline: std::time::Instant,
    reuse_guid: Option<&str>,
    timeout_secs: u64,
) -> std::result::Result<DownloadInfo, String> {
    let mut reuse_deadline: Option<std::time::Instant> = None;
    loop {
        let candidate: Option<DownloadInfo> = {
            let q = downloads.lock().unwrap_or_else(|e| e.into_inner());
            let cands: Vec<&DownloadInfo> = q.iter().filter(|d| !seen.contains(&d.guid)).collect();
            pick_candidate(&cands, expected).cloned()
        };
        match candidate {
            Some(d) if d.state == "completed" => {
                if Some(d.guid.as_str()) == reuse_guid {
                    match reuse_deadline {
                        None => {
                            reuse_deadline = Some(std::time::Instant::now() + DOWNLOAD_REUSE_GRACE);
                        }
                        Some(g) if std::time::Instant::now() >= g => return Ok(d),
                        Some(_) => {}
                    }
                } else {
                    return Ok(d);
                }
            }
            Some(d) if d.state == "canceled" => {
                return Err(format!("download canceled: {} ({})", d.filename, d.url));
            }
            Some(_) => {} // in progress — keep waiting
            None => {}    // nothing started yet — keep waiting
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "no completed download within {timeout_secs}s. If a download is in progress, retry with a longer timeout."
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
}

/// V19: wait for the download triggered by this call and return its
/// path+size. Downloads are routed to a dedicated dir (M17) and tracked by
/// the download-watch task. `act action=download` after a click that
/// triggers a download blocks until it completes (or `timeout` secs,
/// default 30).
///
/// Correlation (#22): the wait is keyed off a guid snapshot taken BEFORE the
/// trigger, so a download that completed earlier in the session can never be
/// reported for a later request. (The old code took the newest tracker entry
/// and, while a new transfer was still starting, returned the previous
/// file's completion metadata.)
pub async fn handle_download(page: &mut Page, args: &Value) -> Result<String> {
    // Manual-control pause: a download is triggered by clicking a synthetic
    // anchor (and may open a viewer tab on the CORS fallback) — it must not
    // fire while the person is using the browser.
    if crate::realbrowser::input_paused() {
        return Err(crate::realbrowser::paused_error());
    }
    let timeout_secs = args.get("timeout").and_then(|t| t.as_u64()).unwrap_or(30);
    let url = args.get("url").and_then(|u| u.as_str()).unwrap_or("");
    let downloads = page.downloads();

    // Baseline: every download known before this request starts. Those
    // entries belong to earlier calls and are never candidates.
    let mut seen: Vec<String> = {
        let q = downloads.lock().unwrap_or_else(|e| e.into_inner());
        q.iter().map(|d| d.guid.clone()).collect()
    };
    // No-url flow: wait on the download the preceding action started
    // (click → `act download`). That entry already exists, so keep the
    // newest pre-existing one as a candidate — with a grace window (see
    // wait_for_download) in case its CDP event is still trailing the click.
    let mut reuse_guid: Option<String> = None;
    if url.is_empty() {
        let q = downloads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = q.last() {
            reuse_guid = Some(d.guid.clone());
            seen.retain(|g| g != &d.guid);
        }
    }
    let resolved = if !url.is_empty() {
        Some(normalize_download_url(url, Some(page.model().url()))?)
    } else {
        None
    };
    let expected = expected_filename(
        resolved
            .as_ref()
            .map(|(fetch_u, _)| fetch_u.as_str())
            .unwrap_or(url),
    );

    if let Some((ref fetch_url, ref fallback_url)) = resolved {
        // Use fetch + Blob + <a download> to trigger a download without
        // navigating away from the current page. Direct navigation loads
        // PDFs in Chrome's viewer instead of downloading them.
        let js_url = serde_json::to_string(fetch_url)
            .map_err(|_| crate::error::BladeError::Other("invalid URL for download".into()))?;
        let fetch_timeout_ms = timeout_secs.max(1).saturating_mul(1000);
        let js_expr = format!(
            r#"(async function() {{
                try {{
                    const opts = typeof AbortSignal !== 'undefined' && AbortSignal.timeout
                        ? {{ signal: AbortSignal.timeout({fetch_timeout_ms}) }}
                        : {{}};
                    const resp = await fetch({js_url}, opts);
                    if (!resp.ok) throw new Error('HTTP ' + resp.status);
                    const blob = await resp.blob();
                    const a = document.createElement('a');
                    const objUrl = URL.createObjectURL(blob);
                    a.href = objUrl;
                    const fname = ({js_url}).split('/').pop().split('?')[0].split('#')[0] || 'download';
                    a.download = fname;
                    a.style.display = 'none';
                    document.body.appendChild(a);
                    a.click();
                    setTimeout(() => {{ URL.revokeObjectURL(objUrl); document.body.removeChild(a); }}, 10000);
                    return 'fetch-ok';
                }} catch(e) {{
                    return 'fetch-failed:' + (e && e.message ? e.message : String(e));
                }}
            }})()"#,
        );
        let res = page
            .cdp_ref()
            .send_with_timeout(
                "Runtime.evaluate",
                Some(serde_json::json!({
                    "expression": js_expr,
                    "awaitPromise": true,
                    "returnByValue": true,
                })),
                std::time::Duration::from_secs(timeout_secs.max(5) + 5),
            )
            .await?;
        let outcome = res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if let Some(err) = outcome.strip_prefix("fetch-failed:") {
            if err.contains("CORS")
                || err.contains("Failed to fetch")
                || err.contains("NetworkError")
            {
                // CORS-protected URL. Fall back to opening a new tab —
                // Chrome may still download it if the server returns
                // Content-Disposition: attachment. The correlated wait
                // tells a real download from a viewer tab.
                // Attach before navigating: download events belong to the
                // initiating page, not the caller's original page. A blank
                // target also keeps the request in the caller's cookie context.
                let new_id = page.open_tab_target("about:blank").await?;
                let waited = async {
                    let download_page = page.attach_tab_target(&new_id).await?;
                    let downloads = download_page.downloads();
                    download_page
                        .cdp_ref()
                        .send("Page.navigate", Some(json!({"url": fallback_url})))
                        .await?;
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
                    wait_for_download(
                        &downloads,
                        &[],
                        expected.as_deref(),
                        deadline,
                        None,
                        timeout_secs,
                    )
                    .await
                    .map_err(|error| {
                        if error.starts_with("no completed download") {
                            BladeError::Other(format!(
                                "{error} The cross-origin fallback did not produce a completed attachment. \
                                 The server may serve content inline or require a different login. \
                                 Navigate to the page linking to the file and click its download link."
                            ))
                        } else {
                            BladeError::Other(error)
                        }
                    })
                }
                .await;
                // Close the download tab regardless of outcome.
                let _ = page
                    .cdp_ref()
                    .send(
                        "Target.closeTarget",
                        Some(serde_json::json!({
                            "targetId": new_id,
                        })),
                    )
                    .await;
                return waited
                    .and_then(|download| describe_download(&download).map_err(BladeError::Other));
            }
            return Err(crate::error::BladeError::Other(format!(
                "download failed: {err}"
            )));
        }
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    match wait_for_download(
        &downloads,
        &seen,
        expected.as_deref(),
        deadline,
        reuse_guid.as_deref(),
        timeout_secs,
    )
    .await
    {
        Ok(d) => describe_download(&d).map_err(crate::error::BladeError::Other),
        Err(e) => Err(crate::error::BladeError::Other(e)),
    }
}
#[cfg(test)]
mod download_correlation_tests {
    use super::*;

    fn dl(guid: &str, name: &str, state: &str) -> DownloadInfo {
        DownloadInfo {
            guid: guid.into(),
            url: format!("https://x.test/{name}"),
            filename: name.into(),
            state: state.into(),
            received_bytes: 10,
            total_bytes: 10,
            path: format!("/tmp/bladebro-test/{name}"),
        }
    }

    #[test]
    fn expected_filename_strips_query_and_fragment() {
        assert_eq!(
            expected_filename("https://x.test/a/report.pdf?token=1#p2").as_deref(),
            Some("report.pdf")
        );
        assert_eq!(expected_filename("https://x.test/"), None);
        assert_eq!(expected_filename(""), None);
    }

    #[test]
    fn download_name_matches_exact_dedup_and_misses() {
        assert!(download_name_matches("report.pdf", "report.pdf"));
        // Chrome de-dup suffix: "report (1).pdf" still names the request.
        assert!(download_name_matches("report (1).pdf", "report.pdf"));
        assert!(download_name_matches("report (12).pdf", "report.pdf"));
        // A non-numeric parenthetical is not a de-dup marker.
        assert!(!download_name_matches("report (x).pdf", "report.pdf"));
        assert!(!download_name_matches("other.pdf", "report.pdf"));
        assert!(!download_name_matches("REPORT.PDF", "report.pdf"));
        assert!(!download_name_matches("report", "report.pdf"));
        assert!(!download_name_matches("report.pdf.bak", "report.pdf"));
    }

    #[test]
    fn pick_candidate_prefers_name_match_then_newest() {
        let one = dl("g1", "one.pdf", "completed");
        let two = dl("g2", "two.pdf", "inProgress");
        let all = vec![&one, &two];
        // Requested name wins even when an unrelated newer download exists.
        assert_eq!(pick_candidate(&all, Some("one.pdf")).unwrap().guid, "g1");
        // No expected name: newest candidate.
        assert_eq!(pick_candidate(&all, None).unwrap().guid, "g2");
        // No match at all: falls back to the newest.
        assert_eq!(pick_candidate(&all, Some("three.pdf")).unwrap().guid, "g2");
        assert!(pick_candidate(&[], Some("x")).is_none());
    }

    /// #22 regression: the exact reported sequence. Request A completed
    /// earlier in the session; request B is just starting. The wait must
    /// return B, never A's completion metadata.
    #[tokio::test]
    async fn wait_ignores_previous_completed_entry() {
        let q = std::sync::Arc::new(std::sync::Mutex::new(vec![dl(
            "g1",
            "one.pdf",
            "completed",
        )]));
        let q2 = q.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            q2.lock().unwrap().push(dl("g2", "two.pdf", "inProgress"));
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            q2.lock().unwrap().last_mut().unwrap().state = "completed".into();
        });
        // Baseline taken before the trigger includes the old entry.
        let seen = vec!["g1".to_string()];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let got = wait_for_download(&q, &seen, Some("two.pdf"), deadline, None, 5)
            .await
            .expect("wait should return the new download");
        assert_eq!(got.guid, "g2");
        assert_eq!(got.filename, "two.pdf");
    }

    /// No-url flow: a straggler download whose CDP event trails the click
    /// must win over the stale completed entry, inside the grace window.
    #[tokio::test]
    async fn no_url_reuse_waits_grace_for_straggler() {
        let q = std::sync::Arc::new(std::sync::Mutex::new(vec![dl(
            "g1",
            "one.pdf",
            "completed",
        )]));
        let q2 = q.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            q2.lock().unwrap().push(dl("g2", "two.pdf", "inProgress"));
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            q2.lock().unwrap().last_mut().unwrap().state = "completed".into();
        });
        // No-url caller kept the newest pre-existing entry (g1) as candidate.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let got = wait_for_download(&q, &[], None, deadline, Some("g1"), 5)
            .await
            .expect("wait should return the straggler");
        assert_eq!(got.guid, "g2", "a fresh download must beat the stale one");
    }

    /// No-url flow with no straggler: the pre-existing completed entry is
    /// returned, but only after the grace window held it back.
    #[tokio::test]
    async fn no_url_reuse_returns_stale_after_grace() {
        let q = std::sync::Arc::new(std::sync::Mutex::new(vec![dl(
            "g1",
            "one.pdf",
            "completed",
        )]));
        let t0 = std::time::Instant::now();
        let deadline = t0 + std::time::Duration::from_secs(5);
        let got = wait_for_download(&q, &[], None, deadline, Some("g1"), 5)
            .await
            .expect("stale entry should be returned after the grace window");
        assert_eq!(got.guid, "g1");
        assert!(
            t0.elapsed() >= DOWNLOAD_REUSE_GRACE,
            "completed pre-existing entry must be held back by the grace window"
        );
    }

    /// A canceled new download surfaces as an error, not as a wait timeout.
    #[tokio::test]
    async fn canceled_candidate_errors() {
        let q = std::sync::Arc::new(std::sync::Mutex::new(vec![dl(
            "g1",
            "one.pdf",
            "completed",
        )]));
        q.lock().unwrap().push(dl("g2", "two.pdf", "canceled"));
        let seen = vec!["g1".to_string()];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let err = wait_for_download(&q, &seen, Some("two.pdf"), deadline, None, 5)
            .await
            .expect_err("canceled download must error");
        assert!(err.contains("canceled"), "{err}");
        assert!(err.contains("two.pdf"), "{err}");
    }

    /// A "completed" event is the browser's word, not a file: a Flatpak
    /// browser without access to the downloads dir completes into a
    /// sandbox-private tree the host never sees. The verdict must come from
    /// the file on disk, and a missing file must never read as complete.
    #[test]
    fn completed_download_missing_on_disk_is_not_reported_complete() {
        let dir = std::env::temp_dir().join(format!("blade-dl-verdict-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut present = dl("g1", "here.txt", "completed");
        present.path = dir.join("here.txt").display().to_string();
        std::fs::write(&present.path, b"12345").unwrap();
        let mut missing = dl("g2", "gone.txt", "completed");
        missing.path = dir.join("gone.txt").display().to_string();

        let found = describe_download(&present);
        let lost = describe_download(&missing);
        std::fs::remove_dir_all(&dir).unwrap();

        let found = found.expect("a file on disk is a completed download");
        assert!(
            found.starts_with("download complete: ") && found.contains("(5 bytes)"),
            "size comes from the file, not the event counter: {found}"
        );
        let lost = lost.expect_err("a file missing on the host must not be reported complete");
        assert!(
            lost.starts_with("download not on disk") && lost.contains(&missing.path),
            "{lost}"
        );
    }
}

pub(super) fn body_download_url(url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url).map_err(|_| {
        BladeError::Usage("download body=true requires an absolute http(s) url".into())
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(BladeError::Usage(
            "body download supports http(s) only".into(),
        ));
    }
    Ok(parsed)
}

/// Explicit curl-like body fetch. Browser cookies/JS are intentionally absent;
/// callers needing authenticated browser downloads keep the ordinary path.
pub(super) async fn handle_body_download(args: &Value) -> Result<String> {
    let parsed = body_download_url(args.get("url").and_then(Value::as_str).unwrap_or(""))?;
    let timeout_secs = args.get("timeout").and_then(|t| t.as_u64()).unwrap_or(30);
    let proxy = crate::browser::proxy::env_blade_proxy()
        .map_err(|e| BladeError::Usage(format!("body download proxy: {e}")))?;
    let client = body_client(proxy, timeout_secs)?;
    let mut response = client
        .get(parsed)
        .send()
        .await
        .map_err(|e| BladeError::Other(format!("body download: {e}")))?;
    let status = response.status().as_u16();
    let final_url = response.url().to_string();
    let kind = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| BladeError::Other(format!("body download: {e}")))?
    {
        if bytes.len() + chunk.len() > 32 * 1024 * 1024 {
            return Err(BladeError::Other(
                "body download exceeds 32 MiB; no artifact written".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let ext = if kind.contains("json") {
        "json"
    } else if kind.contains("html") {
        "html"
    } else if kind.starts_with("text/") {
        "txt"
    } else {
        "bin"
    };
    let path = crate::artifacts::write_artifact_bytes(&bytes, ext)?;
    let mut payload = json!({
        "path": path,
        "bytes": bytes.len(),
        "status": status,
        "url": final_url,
        "content_type": kind,
        "note": "HTTP body; browser cookies/session not used; status is the server response"
    });
    if let Some(body) = inline_body_text(&bytes, &kind) {
        payload["body"] = json!(body);
    }
    Ok(payload.to_string())
}

/// Inline small UTF-8 text/JSON/XML bodies (<= 8 KiB) directly alongside the
/// artifact path so callers do not pay a second `see(artifact=...)` round trip.
const INLINE_BODY_MAX: usize = 8192;

fn inline_body_text<'a>(bytes: &'a [u8], content_type: &str) -> Option<&'a str> {
    if bytes.len() > INLINE_BODY_MAX || bytes.contains(&0) {
        return None;
    }
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let text_like = ct.is_empty()
        || ct.starts_with("text/")
        || ct.contains("json")
        || ct.contains("xml")
        || ct.contains("javascript")
        || ct.contains("ecmascript")
        || ct.contains("yaml")
        || ct.contains("csv")
        || ct == "application/x-www-form-urlencoded";
    if !text_like {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}

fn normalize_download_url(raw: &str, base_url: Option<&str>) -> Result<(String, String)> {
    let trimmed = raw.trim();
    crate::page::validate_nav_url(trimmed)?;
    if trimmed
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("about:"))
    {
        return Err(BladeError::Usage(
            "download URL cannot use about: scheme".into(),
        ));
    }
    let is_relative = trimmed.starts_with('/')
        || trimmed.starts_with('.')
        || trimmed.starts_with('?')
        || trimmed.starts_with('#');
    if is_relative {
        let fallback = base_url
            .and_then(|base| url::Url::parse(base).ok())
            .and_then(|base| base.join(trimmed).ok())
            .map(|u| u.to_string())
            .unwrap_or_else(|| trimmed.to_string());
        Ok((trimmed.to_string(), fallback))
    } else {
        let schemed = crate::page::with_scheme(trimmed);
        Ok((schemed.clone(), schemed))
    }
}

fn body_client(
    proxy: Option<crate::browser::proxy::ProxySpec>,
    timeout_secs: u64,
) -> Result<reqwest::Client> {
    let mut builder =
        reqwest::Client::builder().timeout(std::time::Duration::from_secs(timeout_secs.max(1)));
    if let Some(proxy) = proxy {
        let lower = proxy.server.to_ascii_lowercase();
        if lower.starts_with("socks") || lower.starts_with("quic:") {
            return Err(BladeError::Usage("body download supports HTTP(S) BLADE_PROXY only; use browser downloads for this proxy type".into()));
        }
        let server = if proxy.server.contains("://") {
            proxy.server
        } else {
            format!("http://{}", proxy.server)
        };
        let configured = reqwest::Proxy::all(server).map_err(|_| {
            BladeError::Usage(
                "body download could not configure BLADE_PROXY; no request sent".into(),
            )
        })?;
        builder = builder.proxy(configured);
    } else {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|_| BladeError::Other("body download HTTP client setup failed".into()))
}

#[cfg(test)]
mod body_proxy_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[tokio::test]
    async fn body_fetch_reaches_configured_proxy_without_destination_dns() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut data = vec![0; 4096];
            let count = stream.read(&mut data).await.unwrap();
            let request = String::from_utf8_lossy(&data[..count]).to_string();
            assert!(
                request.starts_with("GET http://body-download.invalid/fixture HTTP/1.1"),
                "{request}"
            );
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nPROXIED",
                )
                .await
                .unwrap();
        });
        let proxy = crate::browser::proxy::parse_blade_proxy(&format!("http://{address}")).unwrap();
        let response = body_client(Some(proxy), 30)
            .unwrap()
            .get("http://body-download.invalid/fixture")
            .send()
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "PROXIED");
        server.await.unwrap();
        for raw_proxy in [
            "socks5://user:secret@127.0.0.1:9",
            "SOCKS5://user:secret@127.0.0.1:9",
            "QUIC://127.0.0.1:9",
        ] {
            let proxy = crate::browser::proxy::parse_blade_proxy(raw_proxy).unwrap();
            let error = body_client(Some(proxy), 30).unwrap_err().to_string();
            assert!(!error.contains("secret"));
            assert!(error.contains("HTTP(S)"), "rejected {raw_proxy}: {error}");
        }
    }

    #[tokio::test]
    async fn body_client_without_blade_proxy_ignores_ambient_http_proxy_env() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let hit = Arc::new(AtomicBool::new(false));
        let hit_srv = hit.clone();
        let _server = tokio::spawn(async move {
            if listener.accept().await.is_ok() {
                hit_srv.store(true, Ordering::SeqCst);
            }
        });

        let prev = std::env::var_os("HTTP_PROXY");
        // SAFETY: scoped to this unit test checking reqwest builder .no_proxy().
        unsafe {
            std::env::set_var("HTTP_PROXY", format!("http://{address}"));
        }
        let client = body_client(None, 30);
        match prev {
            Some(v) => unsafe { std::env::set_var("HTTP_PROXY", v) },
            None => unsafe { std::env::remove_var("HTTP_PROXY") },
        }
        let client = client.unwrap();
        let res = client
            .get("http://ambient-proxy-isolation.invalid/fixture")
            .send()
            .await;
        assert!(
            res.is_err(),
            "unproxied request to .invalid must fail DNS, not hit HTTP_PROXY"
        );
        assert!(
            !hit.load(Ordering::SeqCst),
            "ambient HTTP_PROXY must never receive unconfigured body=true traffic"
        );
    }

    #[test]
    fn normalize_download_url_guards_schemes_and_preserves_relative_paths() {
        for bad in [
            "javascript:alert(1)",
            "chrome://settings",
            "devtools://devtools/bundled/inspector.html",
            "about:blank",
        ] {
            assert!(
                normalize_download_url(bad, Some("https://example.com/app")).is_err(),
                "{bad} must be rejected before any browser or tab fallback work"
            );
        }
        assert_eq!(
            normalize_download_url("example.com/report.pdf", None).unwrap(),
            (
                "https://example.com/report.pdf".into(),
                "https://example.com/report.pdf".into()
            )
        );
        assert_eq!(
            normalize_download_url("localhost:8080/report.pdf", None).unwrap(),
            (
                "http://localhost:8080/report.pdf".into(),
                "http://localhost:8080/report.pdf".into()
            )
        );
        assert_eq!(
            normalize_download_url("/files/report.pdf", Some("https://example.com/dir/page"))
                .unwrap(),
            (
                "/files/report.pdf".into(),
                "https://example.com/files/report.pdf".into()
            )
        );
    }

    #[test]
    fn inline_body_text_returns_small_text_and_skips_large_or_binary() {
        let json_bytes = br#"{"ok":true,"count":3}"#;
        assert_eq!(
            inline_body_text(json_bytes, "application/json; charset=utf-8"),
            Some(r#"{"ok":true,"count":3}"#)
        );
        assert_eq!(inline_body_text(b"hello", "text/plain"), Some("hello"));
        assert_eq!(inline_body_text(b"plain", ""), Some("plain"));
        assert_eq!(
            inline_body_text(json_bytes, "application/octet-stream"),
            None
        );
        assert_eq!(inline_body_text(b"%PDF-1.7", "application/pdf"), None);
        assert_eq!(inline_body_text(b"a\0b", "text/plain"), None);
        let big = vec![b'x'; INLINE_BODY_MAX + 1];
        assert_eq!(inline_body_text(&big, "text/plain"), None);
        let exact = vec![b'x'; INLINE_BODY_MAX];
        assert!(inline_body_text(&exact, "text/plain").is_some());
    }
}
