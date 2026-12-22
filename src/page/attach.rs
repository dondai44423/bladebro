//! Page construction: attach to a CDP target and wire the background tasks.
//!
//! `Page::attach` sets up the session, the dialog / network / download / XHR
//! interceptors, stealth apply, the idle hum and the worker patch path —
//! everything a live Page owns for its lifetime.

use super::logs::{is_media_url, xhr_key};
use super::*;

/// Live config read by the per-page worker/OOPIF auto-attach handler so
/// per-domain locale/tz swaps and mid-session GL re-arms reach every newly
/// spawned Worker and OOPIF without restarting the handler.
#[derive(Clone, Default)]
pub(crate) struct AutoAttachConfig {
    pub(crate) worker_script: Option<String>,
    pub(crate) full_script: Option<String>,
    pub(crate) tz: Option<String>,
    pub(crate) locale: Option<String>,
}

const MAX_DIALOGS_TRACKED: usize = 64;
const MAX_AMBIENT_TRACKED: usize = 128;

pub(crate) fn push_ambient_capped(ambient: &Arc<Mutex<Vec<String>>>, msg: String) {
    if let Ok(mut a) = ambient.lock() {
        a.push(msg);
        if a.len() > MAX_AMBIENT_TRACKED {
            let excess = a.len() - MAX_AMBIENT_TRACKED;
            a.drain(0..excess);
        }
    }
}

pub(crate) fn accept_language_header(locale: &str) -> String {
    let base = locale.split('-').next().unwrap_or(locale);
    if base.eq_ignore_ascii_case(locale) {
        locale.to_string()
    } else {
        format!("{locale},{base};q=0.9")
    }
}

impl Page {
    /// Attach to an existing page target over `cdp`, enable the core domains,
    /// and run an initial capture to seed the model.
    /// Pipe and Chrome's inspect mode reuse the browser connection for
    /// tab operations because neither offers HTTP discovery.
    pub async fn attach(
        cdp: CdpSession,
        base: &str,
        browser_client: Option<CdpClient>,
    ) -> Result<Self> {
        Self::attach_with_model(cdp, base, browser_client, LivePageModel::new()).await
    }

    pub(super) async fn attach_with_model(
        mut cdp: CdpSession,
        base: &str,
        browser_client: Option<CdpClient>,
        lpm: LivePageModel,
    ) -> Result<Self> {
        if crate::browser::launched_incognito() && !crate::realbrowser::real_lane() {
            let info = cdp.send("Target.getTargetInfo", None).await?;
            let context = info["targetInfo"]["browserContextId"]
                .as_str()
                .ok_or_else(|| {
                    BladeError::Other(
                        "incognito compatibility: target has no browser context".into(),
                    )
                })?
                .to_string();
            let browser = match &browser_client {
                Some(client) => client.clone(),
                None => {
                    let version = crate::cdp::version(base).await?;
                    let ws = version.web_socket_debugger_url.ok_or_else(|| {
                        BladeError::Other("Chrome returned no browser WebSocket URL".into())
                    })?;
                    CdpClient::connect(&ws).await?
                }
            };
            cdp.set_cookie_context(browser, context);
        }
        #[allow(unused_assignments)]
        let mut worker_task: Option<tokio::task::JoinHandle<()>> = None;
        // Pipeline the core domain enables concurrently (saves round-trips on
        // every attach and tab switch). `enable_network()` sets Blink's
        // InspectorNetworkAgent response-body/post-data RAM buffers to 0
        // (saving 50–150+ MiB/tab with zero page visibility). `DOM` is NOT
        // enabled eagerly — it is only enabled lazily before `DOM.setFileInputFiles`.
        // DO NOT enable Runtime — DataDome's detection leverages the fact that
        // `Runtime.enable` changes console buffering behavior, making
        // `console.log(new Error())` trigger serialization (and thus getter
        // calls on Error.stack) only when CDP is connected.
        tokio::try_join!(cdp.enable("Page"), cdp.enable_network())?;
        // Resolve the main frame id up front so isolated-world helpers
        // (`wait_for_load`, etc.) run in the isolated world from the very start
        // instead of falling back to main-world `Runtime.evaluate`.
        let main_frame = cdp
            .send("Page.getFrameTree", None)
            .await?
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        cdp.set_main_frame(main_frame.clone());
        let intercept_main_frame = main_frame.clone();
        // UA override: only needed in headless mode where the UA contains
        // "HeadlessChrome". In headful mode (Xvfb or native), the real UA
        // is already correct. Read the real UA + platform (+ high-entropy
        // userAgentData when headless), and replace just "HeadlessChrome"
        // while preserving Chrome's own GREASE brand and versions verbatim.
        let ua_info = cdp.eval_isolated_with_timeout(
            "(async()=>{let md=null;try{if(navigator.userAgent.includes('HeadlessChrome')&&navigator.userAgentData&&navigator.userAgentData.getHighEntropyValues){const h=await navigator.userAgentData.getHighEntropyValues(['architecture','bitness','fullVersionList','model','platform','platformVersion','wow64']);md={brands:navigator.userAgentData.brands,fullVersionList:h.fullVersionList,platform:h.platform,platformVersion:h.platformVersion,architecture:h.architecture,model:h.model,mobile:navigator.userAgentData.mobile,bitness:h.bitness,wow64:h.wow64};}}catch(e){}return JSON.stringify({ua:navigator.userAgent,plt:navigator.platform,wd:navigator.webdriver,href:location.href,md});})()",
            true,
            true,
            Duration::from_secs(5),
        ).await.ok()
            .and_then(|r| r.get("result").and_then(|r| r.get("value")).and_then(|v| v.as_str()).map(String::from))
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        let initial_href = ua_info
            .as_ref()
            .and_then(|v| v.get("href").and_then(|h| h.as_str()))
            .unwrap_or("");

        // Real-browser lane honesty probe (measured, Chrome 151.0.7922.108):
        // a browser armed with an EPHEMERAL `--remote-debugging-port=0` (or
        // via Chrome's chrome://inspect approval flow) reports
        // `navigator.webdriver === true` natively — Chromium's own behavior,
        // not a bladebro patch (fixed-port arms report false). The lane's
        // contract forbids masking it, so surface it once instead of letting
        // the agent discover it from a page.
        if crate::realbrowser::real_lane()
            && ua_info
                .as_ref()
                .and_then(|v| v.get("wd").and_then(|w| w.as_bool()))
                == Some(true)
        {
            eprintln!(
                "{} note: this browser reports navigator.webdriver=true — Chrome does \
                 that itself for an ephemeral debug port (`--remote-debugging-port=0`) or the \
                 chrome://inspect approval flow; the lane never masks it. For stealth-critical \
                 work, arm with a FIXED --remote-debugging-port, or use clone/profile mode.",
                crate::ui::err::dim("[realbrowser]")
            );
        }

        let need_override = ua_info
            .as_ref()
            .and_then(|v| v.get("ua").and_then(|u| u.as_str()))
            .map(|ua| ua.contains("HeadlessChrome"))
            .unwrap_or(true);

        // Real-browser lane: no UA rewriting — if the lane runs headless it
        // honestly reports HeadlessChrome. Masks are exactly what this lane
        // deletes.
        if need_override && !crate::realbrowser::real_lane() {
            let real_ua = ua_info
                .as_ref()
                .and_then(|v| v.get("ua").and_then(|u| u.as_str()))
                .unwrap_or(fallback_ua());
            let fixed_ua = real_ua.replace("HeadlessChrome", "Chrome");
            let real_platform = ua_info
                .as_ref()
                .and_then(|v| v.get("plt").and_then(|p| p.as_str()))
                .unwrap_or(fallback_platform());

            // Build userAgentMetadata from Chrome's OWN real userAgentData
            // (preserving its exact GREASE brand and versions), replacing only
            // "HeadlessChrome" → "Google Chrome" so Sec-CH-UA / brands never
            // contradict the fixed UA string.
            let mut ua_params = serde_json::json!({
                "userAgent": fixed_ua,
                "platform": real_platform,
            });
            if let Some(md) = ua_info
                .as_ref()
                .and_then(|v| v.get("md"))
                .filter(|m| m.is_object())
            {
                let mut fixed_md = md.clone();
                for key in ["brands", "fullVersionList"] {
                    if let Some(arr) = fixed_md.get_mut(key).and_then(Value::as_array_mut) {
                        for entry in arr.iter_mut() {
                            if entry.get("brand").and_then(Value::as_str) == Some("HeadlessChrome")
                            {
                                entry["brand"] = serde_json::json!("Google Chrome");
                            }
                        }
                    }
                }
                ua_params["userAgentMetadata"] = fixed_md;
            }
            if let Err(e) = cdp
                .send("Network.setUserAgentOverride", Some(ua_params))
                .await
            {
                crate::browser::set_ua_override_failed();
                eprintln!("[bladebro] WARNING: UA override failed: {e}");
            }
        }
        // S6: geo-consistent identity — timezone and locale must match the
        // proxy's geographic location. Without a proxy, the system timezone
        // is already correct. BLADE_TZ and BLADE_LOCALE override explicitly.
        // Real-browser lane: skipped — both are page-visible masks, and this
        // lane's contract is that nothing page-visible is manufactured.
        if !crate::realbrowser::real_lane() {
            if let Ok(tz) = std::env::var("BLADE_TZ") {
                if !tz.is_empty() {
                    if let Err(e) = cdp
                        .send(
                            "Emulation.setTimezoneOverride",
                            Some(serde_json::json!({ "timezoneId": tz })),
                        )
                        .await
                    {
                        eprintln!("[bladebro] WARNING: timezone override failed: {e}");
                    } else {
                        eprintln!("[bladebro] timezone override: {tz}");
                    }
                }
            } else if std::env::var("BLADE_PROXY").is_ok() {
                eprintln!("[bladebro] WARNING: BLADE_PROXY set but BLADE_TZ not set — timezone/IP mismatch will be detected");
            }
            // The same BCP-47 normalization as the injection (`en_US` →
            // `en-US`): Intl, navigator.language and Accept-Language must
            // name one tag. An unusable value is reported by the injection.
            if let Some(locale) = std::env::var("BLADE_LOCALE")
                .ok()
                .and_then(|l| crate::stealth::normalize_locale(&l))
            {
                let accept_lang = accept_language_header(&locale);
                let _ = cdp
                    .send(
                        "Emulation.setLocaleOverride",
                        Some(serde_json::json!({ "locale": locale })),
                    )
                    .await;
                let _ = cdp
                    .send(
                        "Network.setExtraHTTPHeaders",
                        Some(serde_json::json!({
                            "headers": { "Accept-Language": accept_lang }
                        })),
                    )
                    .await;
                eprintln!("[bladebro] locale override: {locale}");
            }
        }
        // Inject the stealth script before any page loads. This runs at
        // document_start on every new document, removing CDP artifacts.
        let stealth_script_id = match crate::stealth::apply_stealth(&cdp, None).await {
            Ok(id) => Some(id),
            Err(e) => {
                crate::browser::set_stealth_inject_failed();
                eprintln!("[bladebro] WARNING: stealth injection failed: {e}");
                None
            }
        };
        // Normalized like the page injection: this value is baked into the
        // worker scripts' WorkerNavigator.language.
        let active_locale = std::env::var("BLADE_LOCALE")
            .ok()
            .and_then(|l| crate::stealth::normalize_locale(&l));
        // What the S6 block above put on this target (none on the real lane).
        let emulation = if crate::realbrowser::real_lane() {
            super::navigate::Emulation::default()
        } else {
            super::navigate::Emulation::session()
        };
        wait_for_load(&cdp, Duration::from_secs(10)).await?;

        // D22: Worker GL spoof + OOPIF full stealth — shared live config so
        // domain-profile locale/tz swaps and mid-session GL re-arms reach
        // every new Worker and OOPIF automatically.
        let worker_gl = crate::stealth::worker_gl_spoof(active_locale.as_deref());
        let auto_attach_cfg = Arc::new(std::sync::RwLock::new(AutoAttachConfig {
            worker_script: worker_gl.clone(),
            full_script: crate::stealth::full_script(),
            tz: emulation.tz.clone(),
            locale: emulation.locale.clone(),
        }));
        if worker_gl.is_some() || crate::stealth::has_full_script() {
            worker_task = Some(
                start_auto_attach(
                    &cdp,
                    auto_attach_cfg.clone(),
                    std::env::var("BLADE_DBG_WORKERS").is_ok(),
                )
                .await,
            );
        }

        // M17: Set download behavior so downloads don't hang the browser.
        // SECURITY: ~/.blade/downloads (0700) instead of a shared predictable
        // /tmp dir — downloads can contain private documents, and a shared
        // /tmp/bladebro-downloads leaked them across local users (and was a
        // symlink pre-placement target). The absolute path is returned to
        // the agent in the download result, so nothing depends on /tmp.
        let download_dir = crate::platform::downloads_dir();
        let _ = crate::platform::secure_create_dir_all(&download_dir);
        let _ = cdp
            .send(
                "Page.setDownloadBehavior",
                Some(serde_json::json!({
                    "behavior": "allow",
                    "downloadPath": download_dir.display().to_string(),
                })),
            )
            .await;

        // Spawn the dialog-handler background task. It subscribes to
        // `Page.javascriptDialogOpening` events and auto-dismisses them so
        // the page never deadlocks on alert()/confirm()/prompt(). Dismissed
        // dialog info is queued for the MCP server to surface to the agent.
        //
        // Auto-dismiss strategy: alert=accept (only option),
        // confirm/prompt/beforeunload=cancel (safer — don't accidentally
        // confirm destructive actions).
        let dialogs: Arc<Mutex<Vec<DialogInfo>>> = Arc::new(Mutex::new(Vec::new()));
        // G03: one-use dialog expectation, armed via `act dialog` and shared
        // with the dialog task below.
        let dialog_expect: Arc<Mutex<Option<DialogExpect>>> = Arc::new(Mutex::new(None));
        let cdp_for_dialogs = cdp.clone();
        let dq = dialogs.clone();
        let dex = dialog_expect.clone();
        let initial_dialog_url = if initial_href.is_empty() {
            None
        } else {
            Some(initial_href.to_string())
        };
        let dialog_task = tokio::spawn(async move {
            let mut rx = cdp_for_dialogs.subscribe();
            // G03: track the main frame's last-known URL so an armed
            // expectation can refuse dialogs on a different origin (including
            // on the initial page before any navigation).
            let mut last_main_url: Option<String> = initial_dialog_url;
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.method == "Page.frameNavigated" => {
                        if ev
                            .params
                            .get("frame")
                            .and_then(|f| f.get("parentId"))
                            .is_none()
                        {
                            if let Some(url) = ev
                                .params
                                .get("frame")
                                .and_then(|f| f.get("url"))
                                .and_then(|u| u.as_str())
                            {
                                last_main_url = Some(url.to_string());
                            }
                        }
                        continue;
                    }
                    Ok(ev) if ev.method == "Page.javascriptDialogOpening" => {
                        let kind = ev
                            .params
                            .get("type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("alert")
                            .to_string();
                        let message = ev
                            .params
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let default_prompt = ev
                            .params
                            .get("defaultPrompt")
                            .and_then(|v| v.as_str())
                            .map(String::from);
                        // alert=accept; confirm/prompt=cancel (safe default).
                        // beforeunload=accept: the agent ISSUED the navigation —
                        // cancelling it would silently block every nav away
                        // from a dirty form.
                        let mut accepted = kind == "alert" || kind == "beforeunload";
                        let mut prompt_to_send: Option<String> = None;
                        let mut via = "default".to_string();
                        let mut note: Option<String> = None;
                        // G03: consult the armed one-use expectation. It is
                        // consumed ONLY on a real match; a mismatch keeps it
                        // armed (the right dialog may still come) and the
                        // safe default applies to this one.
                        if let Ok(mut slot) = dex.lock() {
                            if let Some(exp) = slot.as_mut() {
                                if std::time::Instant::now() >= exp.deadline {
                                    note = Some(format!(
                                        "armed '{}' expectation had expired; default handling applied",
                                        exp.kind
                                    ));
                                    *slot = None;
                                } else {
                                    match super::match_dialog_expect(
                                        exp,
                                        &kind,
                                        &message,
                                        last_main_url.as_deref(),
                                    ) {
                                        Ok((acc, pt)) => {
                                            accepted = acc;
                                            prompt_to_send = pt;
                                            via = "expectation".to_string();
                                            note = Some(format!(
                                                "answered via the armed '{}' expectation (one use consumed)",
                                                exp.kind
                                            ));
                                            *slot = None;
                                        }
                                        Err(reason) => {
                                            note = Some(format!(
                                                "armed '{}' expectation did not match ({reason}); default handling applied",
                                                exp.kind
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        let mut params = serde_json::json!({ "accept": accepted });
                        if let Some(pt) = &prompt_to_send {
                            params["promptText"] = serde_json::json!(pt);
                        }
                        // Dispatch off the recv loop so a stalled/dead CDP
                        // call never blocks rx.recv() and lags the event bus.
                        let cdp_reply = cdp_for_dialogs.clone();
                        tokio::spawn(async move {
                            let _ = cdp_reply
                                .send_with_timeout(
                                    "Page.handleJavaScriptDialog",
                                    Some(params),
                                    Duration::from_secs(5),
                                )
                                .await;
                        });
                        if let Ok(mut q) = dq.lock() {
                            q.push(DialogInfo {
                                kind,
                                message,
                                default_prompt,
                                accepted,
                                via,
                                note,
                            });
                            if q.len() > MAX_DIALOGS_TRACKED {
                                let excess = q.len() - MAX_DIALOGS_TRACKED;
                                q.drain(0..excess);
                            }
                        }
                    }
                    Ok(_) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        // Spawn the network-tracker task: counts in-flight requests so settle
        // can wait for data to arrive, not just DOM stability.
        let ambient: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        // V19: download-watch task. Page.setDownloadBehavior (M17, above) already
        // routes downloads to download_dir and enables Page.downloadWillBegin /
        // Page.downloadProgress events. Track each download's state and surface
        // a `download started` ambient note so a click that triggers a download
        // is never silent.
        let downloads: Arc<Mutex<Vec<DownloadInfo>>> = Arc::new(Mutex::new(Vec::new()));
        let cdp_for_dl = cdp.clone();
        let dlq = downloads.clone();
        let dl_ambient = ambient.clone();
        let dl_dir = download_dir.clone();
        let download_task = tokio::spawn(async move {
            let mut rx = cdp_for_dl.subscribe();
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.method == "Page.downloadWillBegin" => {
                        let guid = ev
                            .params
                            .get("guid")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let url = ev
                            .params
                            .get("url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let filename = ev
                            .params
                            .get("suggestedFilename")
                            .and_then(|v| v.as_str())
                            .unwrap_or("download")
                            .to_string();
                        let path = dl_dir.join(&filename).display().to_string();
                        if let Ok(mut q) = dlq.lock() {
                            q.push(DownloadInfo {
                                guid,
                                url,
                                filename: filename.clone(),
                                state: "inProgress".into(),
                                received_bytes: 0,
                                total_bytes: 0,
                                path,
                            });
                            if q.len() > 50 {
                                let n = q.len() - 50;
                                q.drain(0..n);
                            }
                        }
                        push_ambient_capped(&dl_ambient, format!("download started: {filename}"));
                    }
                    Ok(ev)
                        if ev.method == "Page.downloadProgress"
                            || ev.method == "Browser.downloadProgress" =>
                    {
                        let guid = ev
                            .params
                            .get("guid")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let state = ev
                            .params
                            .get("state")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let received = ev
                            .params
                            .get("receivedBytes")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let total = ev
                            .params
                            .get("totalBytes")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let file_path = ev
                            .params
                            .get("filePath")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                        if let Ok(mut q) = dlq.lock() {
                            if let Some(d) = q.iter_mut().find(|d| d.guid == guid) {
                                d.state = state;
                                d.received_bytes = received;
                                d.total_bytes = total;
                                if let Some(fp) = file_path {
                                    d.path = fp;
                                }
                            }
                        }
                    }
                    Ok(_) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let in_flight: Arc<AtomicUsize> = Arc::new(AtomicUsize::new(0));
        // Client-side route-transition epoch: `Page.navigatedWithinDocument`
        // events bump it (a router moved the url before the content painted).
        let route = Arc::new(RouteEpoch::new());
        let net_log: Arc<Mutex<std::collections::VecDeque<NetEntry>>> =
            Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let doc_response: Arc<Mutex<Option<DocResponse>>> = Arc::new(Mutex::new(None));
        let xhr_log: Arc<Mutex<std::collections::VecDeque<XhrEntry>>> =
            Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let cdp_for_net = cdp.clone();
        let net_counter = in_flight.clone();
        let net_log_t = net_log.clone();
        let doc_response_t = doc_response.clone();
        let xhr_log_t = xhr_log.clone();
        let route_t = route.clone();
        let network_task = tokio::spawn(async move {
            use std::collections::HashMap;
            let mut rx = cdp_for_net.subscribe();
            // Track request IDs with timestamps: requestWillBeSent fires
            // once per REDIRECT HOP for the same requestId while
            // loadingFinished fires once — a counter drifts +1 per hop and
            // eventually every settle waits the full timeout.
            // Timestamps let us sweep stale entries (data URLs, long-poll,
            // server-sent events that never fire loadingFinished).
            let mut open: std::collections::HashMap<String, std::time::Instant> =
                std::collections::HashMap::new();
            // Pending request metadata for the V8 net log.
            let mut pending: HashMap<String, (String, String, i64)> = HashMap::new();
            // Active main-frame Document requestId for HTTP status/Retry-After tracking.
            let mut doc_req_id: Option<String> = None;
            let mut last_sweep = std::time::Instant::now();
            let mut sweep_tick = tokio::time::interval(std::time::Duration::from_secs(1));
            loop {
                // Sweep on a timer too: a stuck request must expire even when
                // no further network events arrive to wake the loop (a pinned
                // counter made every settle pay its drain plateau).
                let msg = tokio::select! {
                    m = rx.recv() => Some(m),
                    _ = sweep_tick.tick() => None,
                };
                match msg {
                    Some(Ok(ev)) if ev.method == "Network.requestWillBeSent" => {
                        // WebSocket/EventSource "requests" never fire
                        // loadingFinished — counting them pinned the in-flight
                        // counter indefinitely on any page holding a socket.
                        let ty = ev.params.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        let id = ev
                            .params
                            .get("requestId")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let req_url = ev
                            .params
                            .pointer("/request/url")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if ty == "Document"
                            && ev.params.get("frameId").and_then(Value::as_str)
                                == Some(main_frame.as_str())
                            && !req_url.starts_with("chrome-error://")
                        {
                            if let Ok(mut log) = net_log_t.lock() {
                                log.clear();
                            }
                            if let Ok(mut log) = xhr_log_t.lock() {
                                log.clear();
                            }
                            if !id.is_empty() && doc_req_id.as_deref() != Some(id) {
                                doc_req_id = Some(id.to_string());
                                if let Ok(mut doc) = doc_response_t.lock() {
                                    *doc = None;
                                }
                            }
                            pending.clear();
                            open.clear();
                        }
                        if !id.is_empty() && ty != "WebSocket" && ty != "EventSource" {
                            open.insert(id.to_string(), std::time::Instant::now());
                            let req = ev.params.get("request");
                            let method = req
                                .and_then(|r| r.get("method"))
                                .and_then(|m| m.as_str())
                                .unwrap_or("GET")
                                .to_string();
                            let url = req
                                .and_then(|r| r.get("url"))
                                .and_then(|u| u.as_str())
                                .unwrap_or("")
                                .to_string();
                            if (ty == "XHR" || ty == "Fetch")
                                && !url.is_empty()
                                && !is_media_url(&url)
                            {
                                if url.contains("/i/api/graphql/") {
                                    tracing::debug!("xhr gql: {} {}", method, url);
                                }
                                let mut hdrs: Vec<(String, String)> = Vec::new();
                                if let Some(h) = req
                                    .and_then(|r| r.get("headers"))
                                    .and_then(|h| h.as_object())
                                {
                                    for (k, v) in h {
                                        let kl = k.to_ascii_lowercase();
                                        // Keep every header except transport noise the
                                        // browser regenerates itself (cookie, UA,
                                        // encodings, sizes, sec-*). X validates per-request
                                        // client headers on some ops (search) but not
                                        // others — a partial copy silently 404s replays.
                                        if kl != "cookie"
                                            && kl != "host"
                                            && kl != "content-length"
                                            && kl != "accept-encoding"
                                            && kl != "connection"
                                            && kl != "user-agent"
                                            && !kl.starts_with("sec-")
                                        {
                                            if let Some(s) = v.as_str() {
                                                hdrs.push((k.clone(), s.to_string()));
                                            }
                                        }
                                    }
                                }
                                if let Ok(mut log) = xhr_log_t.lock() {
                                    let key = xhr_key(&url);
                                    if let Some(pos) =
                                        log.iter().position(|e| xhr_key(&e.url) == key)
                                    {
                                        log.remove(pos);
                                    }
                                    log.push_back(XhrEntry {
                                        id: id.to_string(),
                                        method: method.clone(),
                                        url: url.clone(),
                                        status: 0,
                                        done: false,
                                        error: None,
                                        headers: hdrs,
                                    });
                                    if log.len() > 128 {
                                        log.pop_front();
                                    }
                                }
                            }
                            pending.insert(id.to_string(), (method, url, 0));
                        }
                    }
                    Some(Ok(ev)) if ev.method == "Network.responseReceivedExtraInfo" => {
                        let id = ev
                            .params
                            .get("requestId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !id.is_empty() && doc_req_id.as_deref() == Some(id) {
                            let status = ev
                                .params
                                .get("statusCode")
                                .and_then(Value::as_i64)
                                .unwrap_or(0);
                            if status > 0 {
                                let retry_after =
                                    super::logs::extract_retry_after(ev.params.get("headers"));
                                if let Ok(mut doc) = doc_response_t.lock() {
                                    match doc.as_mut() {
                                        Some(existing)
                                            if existing.request_id == id
                                                && existing.status == status =>
                                        {
                                            if existing.retry_after.is_none() {
                                                existing.retry_after = retry_after;
                                            }
                                        }
                                        _ => {
                                            *doc = Some(DocResponse {
                                                request_id: id.to_string(),
                                                url: String::new(),
                                                status,
                                                status_text: String::new(),
                                                retry_after,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Some(Ok(ev)) if ev.method == "Network.responseReceived" => {
                        let id = ev
                            .params
                            .get("requestId")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let ty = ev.params.get("type").and_then(Value::as_str).unwrap_or("");
                        let frame_id = ev
                            .params
                            .get("frameId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let resp = ev.params.get("response");
                        let status = resp
                            .and_then(|r| r.get("status"))
                            .and_then(|s| s.as_i64())
                            .unwrap_or(0);
                        if let Some(entry) = pending.get_mut(id) {
                            entry.2 = status;
                        }
                        if status > 0 {
                            let resp_url = resp
                                .and_then(|r| r.get("url"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let is_main_doc = (ty == "Document" && frame_id == main_frame.as_str())
                                || (!id.is_empty() && doc_req_id.as_deref() == Some(id));
                            if is_main_doc && !resp_url.starts_with("chrome-error://") {
                                let status_text = resp
                                    .and_then(|r| r.get("statusText"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let retry_after = super::logs::extract_retry_after(
                                    resp.and_then(|r| r.get("headers")),
                                );
                                if let Ok(mut doc) = doc_response_t.lock() {
                                    let prev_ra = doc
                                        .as_ref()
                                        .filter(|d| d.request_id == id && d.status == status)
                                        .and_then(|d| d.retry_after.clone());
                                    *doc = Some(DocResponse {
                                        request_id: id.to_string(),
                                        url: resp_url.to_string(),
                                        status,
                                        status_text,
                                        retry_after: retry_after.or(prev_ra),
                                    });
                                }
                            }
                            if let Ok(mut log) = xhr_log_t.lock() {
                                if let Some(e) = log.iter_mut().rev().find(|e| e.id == id) {
                                    e.status = status;
                                }
                            }
                        }
                    }
                    Some(Ok(ev))
                        if ev.method == "Network.loadingFinished"
                            || ev.method == "Network.loadingFailed" =>
                    {
                        let id = ev
                            .params
                            .get("requestId")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if !id.is_empty() {
                            open.remove(id);
                            if let Ok(mut log) = xhr_log_t.lock() {
                                if let Some(e) = log.iter_mut().rev().find(|e| e.id == id) {
                                    e.done = true;
                                    if ev.method == "Network.loadingFailed" {
                                        e.error = Some(
                                            ev.params
                                                .get("errorText")
                                                .and_then(|x| x.as_str())
                                                .unwrap_or("failed")
                                                .to_string(),
                                        );
                                    }
                                    if e.url.contains("/i/api/graphql/") {
                                        let st =
                                            e.error.clone().unwrap_or_else(|| e.status.to_string());
                                        tracing::debug!(
                                            "xhr gql done: {} {} -> {}",
                                            e.method,
                                            e.url
                                                .split('?')
                                                .next()
                                                .unwrap_or("")
                                                .replace("https://x.com", ""),
                                            st
                                        );
                                    }
                                }
                            }
                            if let Some((method, url, status)) = pending.remove(id) {
                                let error = if ev.method == "Network.loadingFailed" {
                                    Some(
                                        ev.params
                                            .get("errorText")
                                            .and_then(|e| e.as_str())
                                            .unwrap_or("failed")
                                            .to_string(),
                                    )
                                } else {
                                    None
                                };
                                if let Ok(mut log) = net_log_t.lock() {
                                    log.push_back(NetEntry {
                                        method,
                                        url,
                                        status,
                                        error,
                                    });
                                    if log.len() > 50 {
                                        log.pop_front();
                                    }
                                }
                            }
                        }
                    }
                    // Main-frame navigation destroys the cached isolated world
                    // immediately: invalidate it here so click/back/reload
                    // navigations never hit "Cannot find context" on the next
                    // isolated eval.
                    Some(Ok(ev)) if ev.method == "Page.frameNavigated" => {
                        if ev
                            .params
                            .get("frame")
                            .and_then(|f| f.get("parentId"))
                            .is_none()
                        {
                            cdp_for_net.reset_isolated();
                        }
                    }
                    // A main-frame client-side route change: the url has moved
                    // but the previous route's DOM is still mounted. Arm the
                    // guard so the next read waits for the swap instead of
                    // answering with the old route's content (iframes' own
                    // same-document moves are ignored there).
                    Some(Ok(ev)) if ev.method == "Page.navigatedWithinDocument" => {
                        if route_t.on_navigated_within_document(&ev.params, &main_frame) {
                            if let Ok(mut log) = net_log_t.lock() {
                                log.clear();
                            }
                            pending.clear();
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        // Events were dropped — the set may now hold stale IDs.
                        // Clear rather than risk a permanently blocked settle.
                        open.clear();
                        pending.clear();
                    }
                    Some(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                    None => {}
                }
                // Periodic sweep: remove entries older than 8 seconds.
                // Data URLs, long-poll connections, and server-sent events
                // may never fire loadingFinished. 8s is the in-flight horizon:
                // a legit resource still loading after that is a download, not
                // a page-load blocker.
                if last_sweep.elapsed().as_secs() >= 1 {
                    open.retain(|_, ts| ts.elapsed() < std::time::Duration::from_secs(8));
                    pending.retain(|id, _| open.contains_key(id));
                    last_sweep = std::time::Instant::now();
                }
                net_counter.store(open.len(), std::sync::atomic::Ordering::Relaxed);
            }
        });

        // M4+M6: Check for consent banners and block pages after initial load,
        // skipping blank/internal targets (`about:blank`, `chrome://`) where no
        // consent wall or bot challenge can exist (saves 2 CDP round-trips +
        // isolated-world creation on every fresh launch / new tab).
        let is_web_page =
            initial_href.starts_with("http://") || initial_href.starts_with("https://");
        let (consent, blocked) = if is_web_page {
            (
                dismiss_consent(&cdp).await.unwrap_or(None),
                detect_block(&cdp).await.unwrap_or(None),
            )
        } else {
            (None, None)
        };
        if let Some(ref fw) = consent {
            if let Ok(mut a) = ambient.lock() {
                a.push(format!(
                    "consent: {} ({})",
                    if std::env::var("BLADE_CONSENT").unwrap_or_else(|_| "reject".into())
                        != "accept"
                    {
                        "rejected"
                    } else {
                        "accepted"
                    },
                    fw
                ));
            }
        }
        if let Some(ref bt) = blocked {
            if let Ok(mut a) = ambient.lock() {
                a.push(format!("blocked: {}", bt));
                for step in crate::page::perception::remediation_ladder(bt) {
                    a.push(format!("  remediation: {}", step));
                }
            }
        }

        // S4+S5: shared action state for pacing + idle hum.
        let last_action_epoch = Arc::new(AtomicU64::new(0));
        let is_busy = Arc::new(AtomicBool::new(false));
        let last_mouse = Arc::new(std::sync::Mutex::new(None));
        let hum_task = crate::stealth::spawn_hum(
            cdp.clone(),
            last_action_epoch.clone(),
            is_busy.clone(),
            last_mouse.clone(),
        );

        // Request-interception task: answers Fetch.requestPaused events
        // with block/continue verdicts. Only receives events while
        // Fetch is enabled (blocking active); idle otherwise.
        let intercept = intercept::InterceptState::default();
        let intercept_task = tokio::spawn(intercept::run_interception(
            cdp.clone(),
            intercept.clone(),
            cdp.subscribe(),
            intercept_main_frame,
        ));

        // Construct the Page BEFORE the last fallible step (capture):
        // on error the returned Err drops `page`, whose Drop aborts all
        // background tasks. The old `capture(...)?` leaked all five
        // spawned tasks on failure.
        let mut page = Self {
            cdp,
            browser_client,
            lpm,
            dialogs,
            dialog_expect,
            dialog_task: Some(dialog_task),
            in_flight,
            route,
            net_log,
            doc_response,
            xhr_log,
            network_task: Some(network_task),
            ambient,
            base: base.to_string(),
            last_action_epoch,
            is_busy,
            hum_task: Some(hum_task),
            worker_task,
            auto_attach_cfg,
            stealth_script_id,
            active_locale,
            emulation,
            intercept,
            intercept_task: Some(intercept_task),
            block_from_knowledge: false,
            current_domain_risk: crate::knowledge::BotRiskLevel::Unknown,
            downloads,
            download_task: Some(download_task),
            knowledge: None,
            last_mouse,
            act_count: std::sync::atomic::AtomicU32::new(0),
            compress_enabled: std::sync::atomic::AtomicBool::new(
                std::env::var("BLADE_NO_COMPRESS").as_deref() != Ok("1"),
            ),
        };

        let cap = capture(&page.cdp).await?;
        page.lpm.ingest(cap);
        Ok(page)
    }
}

/// Turn on flat auto-attach (`waitForDebuggerOnStart`) for `cdp`'s target and
/// spawn the handler that patches and resumes every target Chrome attaches
/// (see the D22 / v3.9 notes in `Page::attach`). The handle is stored on the
/// Page and aborted on Drop.
async fn start_auto_attach(
    cdp: &CdpSession,
    cfg: Arc<std::sync::RwLock<AutoAttachConfig>>,
    dbg: bool,
) -> tokio::task::JoinHandle<()> {
    // Subscribe BEFORE turning auto-attach on: Chrome attaches the targets
    // that already exist (and any created meanwhile) before it replies, so a
    // subscription taken after the reply missed them - running workers went
    // unpatched (live: page de-DE, worker en-US after open-tab) and one
    // created paused in that window stayed paused forever.
    let mut rx = cdp.subscribe();
    let _ = cdp
        .send(
            "Target.setAutoAttach",
            Some(serde_json::json!({
                "autoAttach": true,
                "flatten": true,
                "waitForDebuggerOnStart": true
            })),
        )
        .await;
    let client = cdp.client().clone();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(event) if event.method == "Target.attachedToTarget" => {
                    let target_info = event.params.get("targetInfo");
                    let target_type = target_info
                        .and_then(|t| t.get("type"))
                        .and_then(|t| t.as_str())
                        .unwrap_or("")
                        .to_string();
                    let session_id = event
                        .params
                        .get("sessionId")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string();
                    if session_id.is_empty() {
                        continue;
                    }
                    if dbg {
                        eprintln!("[workers] attach type={target_type} sid={session_id}");
                    }
                    let client = client.clone();
                    let snap = cfg.read().map(|g| g.clone()).unwrap_or_default();
                    let sid_for_detach = session_id.clone();
                    tokio::spawn(async move {
                        let worker_session = CdpSession::child(client.clone(), session_id);
                        let is_sw = target_type == "service_worker";
                        if is_sw {
                            let res = worker_session
                                .send_with_timeout(
                                    "Runtime.runIfWaitingForDebugger",
                                    None,
                                    std::time::Duration::from_secs(5),
                                )
                                .await;
                            if dbg {
                                eprintln!(
                                    "[workers] resume(sw-first) {target_type}: {}",
                                    if res.is_ok() {
                                        "ok".to_string()
                                    } else {
                                        format!("ERR {:?}", res.err())
                                    }
                                );
                            }
                        }
                        // Propagate active timezone/locale emulation to child
                        // Workers and OOPIFs so cross-realm Intl checks agree
                        // with the main frame.
                        if matches!(
                            target_type.as_str(),
                            "worker" | "shared_worker" | "service_worker" | "iframe" | "oopif"
                        ) {
                            if let Some(ref tz) = snap.tz {
                                let _ = worker_session
                                    .send_with_timeout(
                                        "Emulation.setTimezoneOverride",
                                        Some(serde_json::json!({ "timezoneId": tz })),
                                        std::time::Duration::from_secs(3),
                                    )
                                    .await;
                            }
                            if let Some(ref loc) = snap.locale {
                                let _ = worker_session
                                    .send_with_timeout(
                                        "Emulation.setLocaleOverride",
                                        Some(serde_json::json!({ "locale": loc })),
                                        std::time::Duration::from_secs(3),
                                    )
                                    .await;
                            }
                        }
                        match target_type.as_str() {
                            "worker" | "shared_worker" => {
                                if let Some(ref script) = snap.worker_script {
                                    let res = worker_session
                                        .send_with_timeout(
                                            "Runtime.evaluate",
                                            Some(serde_json::json!({
                                                "expression": script,
                                                "returnByValue": true,
                                            })),
                                            std::time::Duration::from_secs(5),
                                        )
                                        .await;
                                    if dbg {
                                        eprintln!(
                                            "[workers] eval {target_type}: {}",
                                            if res.is_ok() {
                                                "ok".to_string()
                                            } else {
                                                format!("ERR {:?}", res.err())
                                            }
                                        );
                                    }
                                }
                            }
                            "service_worker" => {
                                if let Some(ref script) = snap.worker_script {
                                    let res = worker_session
                                        .send_with_timeout(
                                            "Runtime.evaluate",
                                            Some(serde_json::json!({
                                                "expression": script,
                                                "returnByValue": true,
                                            })),
                                            std::time::Duration::from_secs(3),
                                        )
                                        .await;
                                    if dbg {
                                        eprintln!(
                                            "[workers] eval {target_type}: {}",
                                            if res.is_ok() {
                                                "ok".to_string()
                                            } else {
                                                format!("ERR {:?}", res.err())
                                            }
                                        );
                                    }
                                }
                            }
                            "iframe" | "oopif" => {
                                // Register on new documents too so subsequent
                                // navigations/redirects inside cross-origin
                                // challenge iframes stay patched.
                                if let Some(ref script) = snap.full_script {
                                    let _ = worker_session
                                        .send_with_timeout(
                                            "Page.addScriptToEvaluateOnNewDocument",
                                            Some(serde_json::json!({
                                                "source": script,
                                                "runImmediately": true,
                                            })),
                                            std::time::Duration::from_secs(5),
                                        )
                                        .await;
                                    let _ = worker_session
                                        .send_with_timeout(
                                            "Runtime.evaluate",
                                            Some(serde_json::json!({
                                                "expression": script,
                                                "returnByValue": true,
                                            })),
                                            std::time::Duration::from_secs(5),
                                        )
                                        .await;
                                }
                            }
                            _ => {}
                        }
                        // ALWAYS resume — an unresumed target stays frozen.
                        if !is_sw {
                            let res = worker_session
                                .send_with_timeout(
                                    "Runtime.runIfWaitingForDebugger",
                                    None,
                                    std::time::Duration::from_secs(5),
                                )
                                .await;
                            if dbg {
                                eprintln!(
                                    "[workers] resume {target_type}: {}",
                                    if res.is_ok() {
                                        "ok".to_string()
                                    } else {
                                        format!("ERR {:?}", res.err())
                                    }
                                );
                            }
                        }
                        // Detach patched worker sessions once resumed so Chrome
                        // does not keep a DevTools inspector agent allocated in
                        // every background worker process (the JS realm patch
                        // persists for the worker's lifetime).
                        if matches!(target_type.as_str(), "worker" | "service_worker") {
                            let _ = client
                                .send_with_timeout(
                                    "Target.detachFromTarget",
                                    Some(serde_json::json!({ "sessionId": sid_for_detach })),
                                    std::time::Duration::from_secs(3),
                                )
                                .await;
                        }
                    });
                }
                Ok(_) => {}
                // Lagged: we skipped events but the connection is
                // alive. Continue — never leave future targets paused.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    if dbg {
                        eprintln!("[workers] LAGGED {n} events dropped");
                    }
                    continue;
                }
                Err(_) => break,
            }
        }
    })
}

/// Per-OS fallback UA for the rare case the version endpoint carried none.
/// Must name the platform the browser actually runs on — a Linux UA string
/// injected on macOS/Windows is a first-order tell. (Apple Silicon Macs
/// report the Intel token in Chrome's UA, exactly like Intel Macs.)
fn fallback_ua() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36"
    }
    #[cfg(target_os = "windows")]
    {
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        #[cfg(target_arch = "aarch64")]
        {
            "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36"
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36"
        }
    }
}

/// Per-OS `navigator.platform` fallback (must match the UA above — Chrome on
/// macOS reports `MacIntel` on Intel and Apple Silicon alike).
fn fallback_platform() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "MacIntel"
    }
    #[cfg(target_os = "windows")]
    {
        "Win32"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        #[cfg(target_arch = "aarch64")]
        {
            "Linux aarch64"
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            "Linux x86_64"
        }
    }
}

#[cfg(test)]
mod auto_attach_tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::{protocol::Role, Message};
    use tokio_tungstenite::WebSocketStream;

    type Seen = mpsc::UnboundedReceiver<(String, String)>;

    /// A scripted browser on the far end of an in-memory WebSocket. Every
    /// command is answered with `{}` and reported as (sessionId, method).
    /// `Target.setAutoAttach` is answered only after `on_auto_attach` is
    /// emitted: Chrome attaches already-related targets (and any created
    /// meanwhile) before it replies. `inject` pushes further events.
    async fn fake_browser(
        on_auto_attach: Vec<Value>,
    ) -> (CdpClient, Seen, mpsc::UnboundedSender<Value>) {
        let (near, far) = tokio::io::duplex(1 << 20);
        let client_ws = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
        let mut browser = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
        let client = CdpClient::from_socket(client_ws).unwrap();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let (inject, mut injected) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    frame = browser.next() => {
                        let Some(Ok(Message::Text(text))) = frame else { return };
                        let req: Value = serde_json::from_str(text.as_str()).unwrap();
                        let sid = req["sessionId"].as_str().unwrap_or("").to_string();
                        let method = req["method"].as_str().unwrap_or("").to_string();
                        if method == "Target.setAutoAttach" {
                            for ev in &on_auto_attach {
                                browser.send(Message::Text(ev.to_string().into())).await.unwrap();
                            }
                        }
                        let reply = json!({"id": req["id"], "sessionId": sid, "result": {}});
                        browser.send(Message::Text(reply.to_string().into())).await.unwrap();
                        let _ = seen_tx.send((sid, method));
                    }
                    Some(ev) = injected.recv() => {
                        browser.send(Message::Text(ev.to_string().into())).await.unwrap();
                    }
                }
            }
        });
        (client, seen, inject)
    }

    fn attached(parent: &str, child: &str) -> Value {
        json!({
            "method": "Target.attachedToTarget",
            "sessionId": parent,
            "params": {
                "sessionId": child,
                "targetInfo": {"targetId": child, "type": "worker", "url": "https://a.test/w.js"},
                "waitingForDebugger": true
            }
        })
    }

    /// Wait for `method` on session `sid`; every command seen on the way is
    /// appended to `log`.
    async fn saw(
        seen: &mut Seen,
        log: &mut Vec<(String, String)>,
        sid: &str,
        method: &str,
    ) -> bool {
        let found = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(cmd) = seen.recv().await {
                let hit = cmd.0 == sid && cmd.1 == method;
                log.push(cmd);
                if hit {
                    return true;
                }
            }
            false
        })
        .await;
        found.unwrap_or(false)
    }

    #[tokio::test]
    async fn a_target_attached_before_the_set_auto_attach_reply_is_resumed() {
        // Regression: the handler subscribed inside its task, after the
        // setAutoAttach reply. A target Chrome attached before that reply
        // (already running, or created in the window) was never patched,
        // and one created paused stayed paused forever.
        let (client, mut seen, _inject) = fake_browser(vec![attached("PAGE-A", "W1")]).await;
        let page = CdpSession::child(client, "PAGE-A");
        let cfg = Arc::new(std::sync::RwLock::new(AutoAttachConfig {
            worker_script: Some("1".into()),
            ..Default::default()
        }));
        let task = start_auto_attach(&page, cfg, false).await;
        let mut log = Vec::new();
        let resumed = saw(&mut seen, &mut log, "W1", "Runtime.runIfWaitingForDebugger").await;
        task.abort();
        assert!(resumed, "W1 was never resumed; commands seen: {log:?}");
    }

    #[tokio::test]
    async fn only_this_pages_auto_attached_targets_are_handled() {
        // Regression: the handler listened client-wide. In pipe mode two
        // live Pages share one connection (switch_tab, the download
        // fallback), so each patched and resumed the other's targets too.
        let (client, mut seen, inject) = fake_browser(Vec::new()).await;
        let page = CdpSession::child(client, "PAGE-A");
        let cfg = Arc::new(std::sync::RwLock::new(AutoAttachConfig {
            worker_script: Some("1".into()),
            ..Default::default()
        }));
        let task = start_auto_attach(&page, cfg, false).await;
        let mut log = Vec::new();
        assert!(saw(&mut seen, &mut log, "PAGE-A", "Target.setAutoAttach").await);
        inject.send(attached("PAGE-B", "W-OTHER")).unwrap();
        inject.send(attached("PAGE-A", "W-MINE")).unwrap();
        assert!(
            saw(
                &mut seen,
                &mut log,
                "W-MINE",
                "Runtime.runIfWaitingForDebugger"
            )
            .await,
            "this page's target was not resumed: {log:?}"
        );
        // Give a stray handler for the other page's target time to show.
        while let Ok(Some(cmd)) =
            tokio::time::timeout(Duration::from_millis(300), seen.recv()).await
        {
            log.push(cmd);
        }
        task.abort();
        assert!(
            !log.iter().any(|(sid, _)| sid == "W-OTHER"),
            "another page's target was handled by this page: {log:?}"
        );
    }
}
