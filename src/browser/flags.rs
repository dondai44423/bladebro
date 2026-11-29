//! Launch flags — the single source of truth for Chrome command lines on
//! both transports, plus the GL ladder/state the stealth layer reads.

use std::sync::atomic::{AtomicBool, Ordering};

/// Flags applied to every Chrome launch (both headless and headful).
/// SECURITY: the Chrome renderer sandbox stays ON. `--no-sandbox` used to
/// be unconditional — any renderer exploit on a hostile page escaped straight
/// into the user's account. The flag is now added only as an automatic
/// fallback when sandboxed startup fails (root, restrictive containers).
const STEALTH_FLAGS: &[&str] = &[
    "--disable-extensions",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-default-apps",
    "--disable-domain-reliability",
    "--disable-breakpad",
    "--disable-component-update",
    // (v3.9.12) --disable-blink-features=AutomationControlled REMOVED: on
    // Chrome 151 it is a no-op for navigator.webdriver unless the browser is
    // launched with --enable-automation (we never pass it) — verified
    // with/without in headful AND headless — and it triggers Chrome's
    // "unsupported command-line flag" infobar: a visible 56px in-window tell
    // that also skews innerHeight (caught by tools/diff_oracle).
    "--disable-dev-shm-usage",
    "--disable-background-networking",
    "--disable-sync",
    // Allow window.open popups (OAuth, payment flows). Without this,
    // Chrome blocks popups and the agent gets no feedback.
    "--disable-popup-blocking",
    // Download PDFs instead of opening in Chrome's viewer, and disable
    // non-web-visible background Chrome services (ML optimization hints,
    // Cast/DIAL, Translate UI, NTP feed) to cut idle RAM and disk churn.
    "--disable-features=PdfPlugin,OptimizationHints,OptimizationGuideModelDownloading,MediaRouter,DialMediaRouteProvider,Translate,InterestFeedContentSuggestions",
    // S17: force WebRTC to only use proxied UDP — prevents ICE candidate
    // leaks of the real IP when a proxy is active. No effect without proxy.
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    // (v4.6.1) --disable-remote-fonts REMOVED. Measured 2026-10-14 (stock
    // Chromium 154, local HTTP font): with the flag a page's @font-face fetch
    // never happens (0 requests, NetworkError, fallback text metrics);
    // without it the font loads everywhere. No real Chrome refuses webfonts —
    // that divergence is readable by any page that loads its own fonts, on
    // every platform. The macOS on-demand-font dialog (issue #9) is handled
    // by the CSS alias block in stealth_core.js (macOS-gated), not by
    // blocking the fetch layer.
];

/// Additional flags for headless mode only. No `--disable-gpu` (v4.6.1):
/// with it Chrome never brings up the real GPU in headless and every WebGL
/// context is software. Without it the ladder's ANGLE stages reach the real
/// device even headless — measured 2026-10-14: `--headless=new
/// --use-angle=gl-egl` (and `=gl`) report the machine's own GPU with no X
/// display at all — and GPU-less hosts still land on SwiftShader through
/// the ladder (or Chrome's own software fallback with
/// --enable-unsafe-swiftshader).
const HEADLESS_FLAGS: &[&str] = &["--headless=new"];

/// GL backend ladder stage. The launch healthcheck walks these in order and
/// keeps the first stage that yields a live WebGL context; a stage that comes
/// up without one is shut down and the next is tried (bounded).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GlStage {
    /// Native-GL ANGLE backend through EGL. The classic `gl` path under Xvfb
    /// lands on Mesa's llvmpipe (no DRI3 on Xvfb, so the GLX/EGL default is
    /// the software rasterizer); EGL reaches the real device directly —
    /// measured 2026-10-14, `--use-angle=gl-egl` under Xvfb reports
    /// `ANGLE (Intel, Mesa Intel(R) Graphics (ADL GT2), OpenGL ES 3.2)`,
    /// the exact string the machine's real session reports, so the GL mask
    /// never installs and the lane renders on hardware — headless included
    /// (no X display needed at all).
    NativeGlEgl,
    /// Platform fallback backend, explicit: Linux/Android classic native-GL
    /// ANGLE (`--use-angle=gl`; under Xvfb it can land on Mesa llvmpipe —
    /// software, but a live context the GL mask normalizes), macOS Metal,
    /// Windows D3D11. A genuinely different driver path from the silent
    /// default, tried only after the default stage failed.
    NativeGl,
    /// SwiftShader ANGLE backend — last resort for stacks where the
    /// native-GL backend cannot initialize (observed live: SwANGLE
    /// `eglInitialize` failing with a Vulkan init error is the *default*
    /// ANGLE choice on some Mesa builds).
    SwiftShader,
}

/// CDP transport — the ONLY difference a launcher is allowed to make
/// between the WS and pipe command lines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Transport {
    Ws,
    Pipe,
}

/// Launch-time GL healthcheck result. Consumed by `stealth::apply`: the
/// WebGL spoof registers only when the real backend is software (D14 —
/// coherence over noise; a real GPU is reported honestly, nothing to mask).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuState {
    Hardware(String),
    Software(String),
    /// No WebGL context after the whole ladder — inert spoof, loud warning.
    Missing,
}

/// Launch-time GL state, read by `stealth::apply` at attach time.
static GPU_STATE: std::sync::RwLock<Option<GpuState>> = std::sync::RwLock::new(None);

/// Mid-session loss marker: the recorded verdict claimed GL and a
/// confirmed-absent context demoted it. `set_gpu_state` clears it, so the
/// demotion order is always set-then-mark (see `stealth::inject` and
/// `Page::gl_health_refresh`).
static GL_MID_SESSION_LOSS: AtomicBool = AtomicBool::new(false);

/// Mark a confirmed mid-session GL loss (the one-shot advisory reads it).
pub fn mark_gl_mid_session_loss() {
    GL_MID_SESSION_LOSS.store(true, Ordering::Relaxed);
}

/// Was the last GL demotion a mid-session loss (vs a GL-less launch)?
pub fn gl_mid_session_loss() -> bool {
    GL_MID_SESSION_LOSS.load(Ordering::Relaxed)
}

/// Record the GL verdict (called by the launch paths and the attach-time
/// reconciler). A new verdict supersedes the old loss record; a healthy
/// verdict also re-arms the one-shot GL advisory — a fresh browser
/// generation gets a fresh advisement cycle.
pub fn set_gpu_state(state: Option<GpuState>) {
    let healthy = matches!(
        &state,
        Some(GpuState::Hardware(_)) | Some(GpuState::Software(_))
    );
    if let Ok(mut g) = GPU_STATE.write() {
        *g = state;
    }
    GL_MID_SESSION_LOSS.store(false, Ordering::Relaxed);
    if healthy {
        crate::browser::alerts::reset_gl_alert();
    }
}

/// The launch-time GL state, if a healthcheck ran in this process.
pub fn gpu_state() -> Option<GpuState> {
    match GPU_STATE.read() {
        Ok(g) => g.clone(),
        Err(_) => None,
    }
}

/// Launch-mode flag: true when this process launched the browser with
/// `--headless=new` (no virtual display available). The stealth layer uses it
/// to gate environment-specific masks that are only *needed* in headless
/// mode — e.g. the notifications permission relay (headless-New reports
/// 'denied' on real origins; a headful lane reports the honest 'prompt',
/// verified against stock on the same display). Unknown (external attach)
/// reads as false = honest: never lie to a browser we did not launch.
static LAUNCH_HEADLESS: AtomicBool = AtomicBool::new(false);

/// Record whether the launch fell back to `--headless=new`.
pub fn set_launched_headless(headless: bool) {
    LAUNCH_HEADLESS.store(headless, Ordering::Relaxed);
}

/// True when this process launched a headless (`--headless=new`) browser.
pub fn launched_headless() -> bool {
    LAUNCH_HEADLESS.load(Ordering::Relaxed)
}

/// Launch-transport flag: true when the browser was launched with
/// `--remote-debugging-pipe`. Chrome treats that transport as its automation
/// transport and enables the blink AutomationControlled feature, so
/// `navigator.webdriver` is `true` on this lane while the WS lane reports
/// `false` (measured on Chrome 151, both transports, stock control). The
/// stealth layer masks it there — see `WEBDRIVER_PATCH`.
static LAUNCH_PIPE: AtomicBool = AtomicBool::new(false);

/// Launch-mode flag: true when the browser needed `--no-sandbox` (the
/// sandboxed startup failed — root or restricted container).
static LAUNCHED_NO_SANDBOX: AtomicBool = AtomicBool::new(false);

/// Record whether the launch used the pipe transport.
pub fn set_launched_pipe(pipe: bool) {
    LAUNCH_PIPE.store(pipe, Ordering::Relaxed);
}

/// True when this process launched the browser over `--remote-debugging-pipe`.
pub fn launched_pipe() -> bool {
    LAUNCH_PIPE.load(Ordering::Relaxed)
}

/// Record whether the launch fell back to `--no-sandbox`.
pub fn set_launched_no_sandbox(no_sandbox: bool) {
    LAUNCHED_NO_SANDBOX.store(no_sandbox, Ordering::Relaxed);
}

/// True when the last launch needed `--no-sandbox` (sandboxed startup
/// failed: root or restricted container). The renderer sandbox being OFF is
/// a security posture the agent must learn once.
pub fn launched_no_sandbox() -> bool {
    LAUNCHED_NO_SANDBOX.load(Ordering::Relaxed)
}

/// True for software/headless renderer artifacts (llvmpipe, SwiftShader,
/// softpipe, D3D11 WARP / Microsoft Basic Render). Single definition shared
/// with `stealth::inject` so the launch healthcheck and the spoof decision
/// can never disagree.
pub fn is_software_renderer(renderer: &str) -> bool {
    let r = renderer.to_lowercase();
    r.contains("swiftshader")
        || r.contains("llvmpipe")
        || r.contains("softpipe")
        || r.contains("software")
        // Windows software paths: D3D11 WARP and the no-driver fallbacks.
        || r.contains("warp")
        || r.contains("basic render")
}

/// Classify a live renderer string into the launch-time [`GpuState`].
pub(super) fn classify_gl(renderer: &str) -> GpuState {
    if is_software_renderer(renderer) {
        GpuState::Software(renderer.to_string())
    } else {
        GpuState::Hardware(renderer.to_string())
    }
}

/// Outcome of reconciling the launch-time GL verdict with a live probe.
#[derive(Clone, Debug, PartialEq)]
pub enum GlReconcile {
    /// A live context exists: the spoof follows the renderer's class and the
    /// recorded state updates when it changed.
    Live {
        spoof: bool,
        state: GpuState,
        changed: bool,
    },
    /// A confirmed-absent context: the recorded state becomes `Missing`.
    Dead {
        spoof: bool,
        state: GpuState,
        changed: bool,
    },
}

/// Reconcile the launch-time verdict with the live page (D14 trust with a
/// live override): when a context exists, its renderer decides the spoof and
/// the recorded state; a confirmed-absent context against a GL-bearing
/// verdict demotes the state to `Missing` (`changed`) so the loss is loud,
/// never silent. `live = None` must only be passed for a *confirmed*
/// absence — an inconclusive probe keeps the recorded state untouched.
pub fn reconcile_gl(state: Option<&GpuState>, live: Option<&str>) -> GlReconcile {
    match live {
        Some(r) => {
            let st = classify_gl(r);
            let changed = state != Some(&st);
            GlReconcile::Live {
                spoof: matches!(st, GpuState::Software(_)),
                state: st,
                changed,
            }
        }
        None => GlReconcile::Dead {
            spoof: true,
            state: GpuState::Missing,
            changed: !matches!(state, Some(GpuState::Missing)),
        },
    }
}

/// Human label for a ladder stage (logs).
pub(super) fn stage_label(stage: GlStage) -> &'static str {
    match stage {
        GlStage::NativeGlEgl => "native-gl-egl",
        GlStage::NativeGl => "native-gl",
        GlStage::SwiftShader => "swiftshader",
    }
}

/// The GL ladder, in attempt order. Both transports walk the same list.
/// NativeGlEgl first (hardware through EGL — the mask never installs there)
/// and retried once: a first-launch GL miss is usually a transient init race
/// under load (observed live on the classic stage), and the retry keeps the
/// lane on hardware instead of silently dropping it to the software
/// fallback. Then NativeGl — the platform's explicit fallback backend
/// (Linux/Android classic GL, macOS Metal, Windows D3D11; a live software
/// context is mask-normalized). SwiftShader last (a dead end on boxes whose
/// Vulkan init is broken, so it stays the final option).
pub(super) fn gl_stages() -> &'static [GlStage] {
    &[
        GlStage::NativeGlEgl,
        GlStage::NativeGlEgl,
        GlStage::NativeGl,
        GlStage::SwiftShader,
    ]
}

/// Reorder [`gl_stages`] to try a host-learned working GL stage first while
/// keeping every remaining fallback stage behind it.
pub(super) fn ordered_gl_stages(preferred: Option<GlStage>) -> Vec<GlStage> {
    let base = gl_stages();
    let Some(pref) = preferred else {
        return base.to_vec();
    };
    if base.first() == Some(&pref) {
        return base.to_vec();
    }
    let mut out = Vec::with_capacity(base.len() + 1);
    out.push(pref);
    for &s in base {
        if s != pref {
            out.push(s);
        }
    }
    out
}

/// Audio output configuration (`<data-dir>/audio.json`).
///
/// Browser audio is MUTED by default (`--mute-audio`) on both the agent lane
/// and owned real-browser launches so background media/YouTube playback never
/// blasts unexpected sound with no pause button. Users opt in explicitly via
/// `bladebro audio on` (persisted) or `BLADE_AUDIO=1` (per-process override).
/// `--mute-audio` mutes at Chrome's OS audio sink without altering Blink/DOM
/// media properties or WebAudio fingerprinting.
pub fn audio_config_path() -> std::path::PathBuf {
    crate::platform::blade_dir().join("audio.json")
}

/// Read persisted audio preference from `path` (default `false` = muted).
pub fn audio_persisted_from(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("enabled").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/// Read persisted audio preference (mtime/size/path-cached).
pub fn audio_persisted() -> bool {
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};
    type Key = (PathBuf, Option<(std::time::SystemTime, u64)>);
    static CACHE: OnceLock<Mutex<Option<(Key, bool)>>> = OnceLock::new();
    let path = audio_config_path();
    let meta_key = std::fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok().map(|t| (t, m.len())));
    let key: Key = (path.clone(), meta_key);
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = match cache.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some((cached_key, val)) = guard.as_ref() {
        if *cached_key == key {
            return *val;
        }
    }
    let val = audio_persisted_from(&path);
    *guard = Some((key, val));
    val
}

/// Persist the opt-in audio preference (`0600`).
pub fn set_audio_enabled(enabled: bool) -> crate::error::Result<()> {
    let path = audio_config_path();
    if let Some(parent) = path.parent() {
        crate::platform::secure_create_dir_all(parent)
            .map_err(|e| crate::error::BladeError::Other(format!("cannot create data dir: {e}")))?;
    }
    let body = serde_json::json!({ "enabled": enabled }).to_string();
    crate::platform::secure_write_file(&path, body.as_bytes())
        .map_err(|e| crate::error::BladeError::Other(format!("cannot write audio.json: {e}")))?;
    Ok(())
}

/// Effective audio state: `BLADE_AUDIO` env override (`1|on|true|yes` vs
/// `0|off|false|no`) wins over the persisted preference; default is `false`
/// (muted). Pure — unit-testable.
pub fn audio_enabled_from(env_override: Option<&str>, persisted: bool) -> bool {
    match env_override
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("1" | "on" | "true" | "yes") => true,
        Some("0" | "off" | "false" | "no") => false,
        _ => persisted,
    }
}

/// True when the user explicitly opted in to audible browser audio output.
pub fn audio_enabled() -> bool {
    audio_enabled_from(
        std::env::var("BLADE_AUDIO").ok().as_deref(),
        audio_persisted(),
    )
}

/// Everything a Chrome command line depends on. Both transports build from
/// [`launch_args`] — the v3.9.11 pipe path silently missing
/// `--ignore-gpu-blocklist` is exactly the class of bug this prevents:
/// Chrome then answers "WebGL{1,2} blocklisted" and every context is null
/// (stealth was fine; the launch wasn't).
pub(super) struct LaunchCfg<'a> {
    pub(super) stage: GlStage,
    pub(super) headful: bool,
    pub(super) no_sandbox: bool,
    pub(super) mute_audio: bool,
    pub(super) transport: Transport,
    pub(super) port: u16,
    pub(super) user_data_dir: &'a std::path::Path,
    pub(super) disk_cache_dir: Option<&'a std::path::Path>,
    pub(super) proxy: Option<&'a str>,
    pub(super) extra: &'a [String],
}

/// The single source of truth for a Chrome command line. Pure — unit tests
/// lock the WS/pipe delta to exactly the transport flag.
pub(super) fn launch_args(cfg: &LaunchCfg<'_>) -> Vec<String> {
    let mut args: Vec<String> = STEALTH_FLAGS.iter().map(|s| s.to_string()).collect();
    if cfg.mute_audio {
        args.push("--mute-audio".into());
    }
    if cfg.no_sandbox {
        args.push("--no-sandbox".into());
    }
    if !cfg.headful {
        args.extend(HEADLESS_FLAGS.iter().map(|s| s.to_string()));
    }
    // Chrome 139+ only hands out software WebGL contexts when this is set
    // (hardware GL is unaffected). Without it, GPU-less environments get
    // `getContext('webgl') === null` — the loudest automation tell there is.
    args.push("--enable-unsafe-swiftshader".into());
    // Software/virtual renderers (llvmpipe, SwiftShader) sit on Chrome's GPU
    // blocklist; without the override Chrome reports "WebGL1/2 blocklisted"
    // and contexts are null. The override turns a dead GL stack into a
    // working, mask-normalized one. BOTH transports must carry it.
    args.push("--ignore-gpu-blocklist".into());
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if cfg.headful {
        // Pin the window to the Xvfb display (the caller strips Wayland env
        // first). Explicit so Chrome can never drift onto the user's real
        // session via platform auto-detection.
        args.push("--ozone-platform=x11".into());
    }
    match cfg.stage {
        GlStage::NativeGlEgl => {
            // Linux/Android: hardware through ANGLE's EGL backend — measured
            // to reach the real device headful AND headless (no X display).
            // macOS/Windows: no flag — the platform default already picks the
            // real GPU (Metal / D3D11).
            #[cfg(any(target_os = "linux", target_os = "android"))]
            args.push("--use-angle=gl-egl".into());
        }
        GlStage::NativeGl => {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            args.push("--use-angle=gl".into());
            #[cfg(target_os = "macos")]
            args.push("--use-angle=metal".into());
            #[cfg(target_os = "windows")]
            args.push("--use-angle=d3d11".into());
        }
        GlStage::SwiftShader => {
            args.push("--use-angle=swiftshader".into());
        }
    }
    match cfg.transport {
        Transport::Ws => args.push(format!("--remote-debugging-port={}", cfg.port)),
        Transport::Pipe => args.push("--remote-debugging-pipe".into()),
    }
    args.push(format!("--user-data-dir={}", cfg.user_data_dir.display()));
    if let Some(cache_dir) = cfg.disk_cache_dir {
        if !cfg.extra.iter().any(|f| f.starts_with("--disk-cache-dir")) {
            args.push(format!("--disk-cache-dir={}", cache_dir.display()));
            if !cfg.extra.iter().any(|f| f.starts_with("--disk-cache-size")) {
                // 100 MiB cap on the cross-session RFC-9111 HTTP cache.
                args.push("--disk-cache-size=104857600".into());
            }
        }
    }
    if let Some(proxy) = cfg.proxy {
        args.push(format!("--proxy-server={proxy}"));
    }
    // The virtual display is OURS (Xvfb 1920x1080): pin the window so the
    // geometry is deterministic. On macOS/Windows the window opens on the
    // user's real desktop — the forced 1920x1080 produced an inner size wider
    // than a 1024x768 CI screen (inner-within-screen FAIL, caught by the
    // Windows audit); the native default window is the honest one there.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if cfg.headful {
        args.push("--window-size=1920,1080".into());
    }
    args.extend(cfg.extra.iter().cloned());
    merge_feature_lists(args)
}

/// Everything the real-browser lane's command line depends on. Same
/// discipline as [`launch_args`]: one pure builder. The lane's contract is
/// the *absence* of the stealth layer — every flag here is functional
/// (reliable startup, OAuth popups, PDFs as downloads) or the debug
/// transport. Nothing manufactures fingerprint coherence: a real
/// environment needs none, and every mask is a measurable risk.
pub(super) struct RealLaunchCfg<'a> {
    pub(super) headless: bool,
    pub(super) no_sandbox: bool,
    pub(super) mute_audio: bool,
    pub(super) ozone_x11: bool,
    pub(super) port: u16,
    pub(super) user_data_dir: &'a std::path::Path,
    pub(super) profile_directory: Option<&'a str>,
    pub(super) proxy: Option<&'a str>,
    pub(super) extra: &'a [String],
}

pub(super) fn launch_args_real(cfg: &RealLaunchCfg<'_>) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // Functional renderer-crash guard in small-/dev/shm containers.
        // Changes nothing a page can observe.
        "--disable-dev-shm-usage".into(),
        // Driver functionality: allow window.open popups (OAuth, payment
        // flows) in agent tabs.
        "--disable-popup-blocking".into(),
        // Driver functionality: PDFs download instead of opening inline.
        "--disable-features=PdfPlugin".into(),
    ];
    if cfg.mute_audio {
        args.push("--mute-audio".into());
    }
    if cfg.no_sandbox {
        args.push("--no-sandbox".into());
    }
    if cfg.headless {
        args.extend(HEADLESS_FLAGS.iter().map(|s| s.to_string()));
        args.push("--window-size=1920,1080".into());
        // Functional GL enablers for GPU-less servers: without them Chrome
        // 139+ hands out null WebGL contexts even in software mode. This
        // enables a working stack — the lane never rewrites what the stack
        // then reports (no spoof, no mask).
        args.push("--enable-unsafe-swiftshader".into());
        args.push("--ignore-gpu-blocklist".into());
    }
    // NOTE: no `--disable-extensions` — the user's extensions are part of
    // the real fingerprint surface and stay.
    // Visible mode follows the ambient session: a real Wayland session is
    // used as Wayland (no pin). When only X11 is reachable the caller sets
    // `ozone_x11` and we pin it — auto-selection consults XDG_SESSION_TYPE,
    // and a stale "wayland" claim routes Chrome to Wayland, which EXITS on
    // connect failure instead of falling back (measured on Chrome 151).
    if cfg.ozone_x11 {
        args.push("--ozone-platform=x11".into());
    }
    args.push(format!("--remote-debugging-port={}", cfg.port));
    args.push(format!("--user-data-dir={}", cfg.user_data_dir.display()));
    if let Some(dir) = cfg.profile_directory {
        // Which profile inside the root (`Default`, `Profile 1`, ...) — the
        // root is what gets cloned/adopted, never a bare profile subdir.
        // Flat-root browsers (Opera / Opera GX) use sentinel `.` and store
        // Preferences/Cookies directly in `user_data_dir`: omit the flag so
        // they open their real root profile instead of creating a blank subdir.
        if !dir.is_empty() && dir != "." {
            args.push(format!("--profile-directory={dir}"));
        }
    }
    if let Some(proxy) = cfg.proxy {
        args.push(format!("--proxy-server={proxy}"));
        // Only meaningful with a proxy: keep WebRTC off the real IP.
        args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into());
    }
    args.extend(cfg.extra.iter().cloned());
    merge_feature_lists(args)
}

/// `BLADE_CHROME_FLAGS` as arguments (empty when unset). Both lanes read it
/// here so they split it identically.
pub(crate) fn env_chrome_flags() -> crate::error::Result<Vec<String>> {
    match std::env::var("BLADE_CHROME_FLAGS") {
        Ok(raw) => split_chrome_flags(&raw).map_err(crate::error::BladeError::Other),
        Err(_) => Ok(Vec::new()),
    }
}

/// Split BLADE_CHROME_FLAGS shell-style: whitespace separates arguments,
/// `'…'` and `"…"` group (quotes may start mid-word, as in
/// `--user-agent="… (X11; …)"`). A plain whitespace split turned such a value
/// into stray positional args that Chrome opened as URL tabs. Backslashes
/// are literal — Windows paths are common flag values. The reason for an
/// unterminated quote never echoes the value (it may carry a secret).
pub(super) fn split_chrome_flags(raw: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_arg = false;
    let mut quote: Option<char> = None;
    for c in raw.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                in_arg = true;
            }
            None if c.is_whitespace() => {
                if in_arg {
                    args.push(std::mem::take(&mut current));
                    in_arg = false;
                }
            }
            None => {
                current.push(c);
                in_arg = true;
            }
        }
    }
    if quote.is_some() {
        return Err(
            "BLADE_CHROME_FLAGS has an unterminated quote (value not shown) — close it, \
             e.g. --user-agent=\"Mozilla/5.0 (X11; Linux x86_64) ...\""
                .into(),
        );
    }
    if in_arg {
        args.push(current);
    }
    Ok(args)
}

/// Chrome keeps only the LAST `--enable-features=` / `--disable-features=`
/// on its command line, so a list appended from BLADE_CHROME_FLAGS silently
/// replaced the built-in `--disable-features=PdfPlugin` (PDFs opened inline
/// instead of downloading). Fold every occurrence into one comma list at
/// the first one's position, built-ins first, duplicates dropped.
fn merge_feature_lists(args: Vec<String>) -> Vec<String> {
    const LISTS: [&str; 2] = ["--enable-features=", "--disable-features="];
    let mut out: Vec<String> = Vec::with_capacity(args.len());
    for arg in args {
        let Some((key, list)) = LISTS
            .iter()
            .find_map(|k| arg.strip_prefix(k).map(|list| (*k, list)))
        else {
            out.push(arg);
            continue;
        };
        let Some(merged) = out.iter_mut().find(|a| a.starts_with(key)) else {
            out.push(arg);
            continue;
        };
        for feature in list.split(',').filter(|f| !f.is_empty()) {
            if !merged[key.len()..].split(',').any(|f| f == feature) {
                if merged.len() > key.len() {
                    merged.push(',');
                }
                merged.push_str(feature);
            }
        }
    }
    out
}

#[cfg(test)]
mod launch_flag_tests {
    use super::*;
    use std::path::Path;

    const EMPTY_EXTRA: &[String] = &[];

    fn cfg(stage: GlStage, headful: bool, transport: Transport) -> LaunchCfg<'static> {
        LaunchCfg {
            stage,
            headful,
            no_sandbox: false,
            mute_audio: true,
            transport,
            port: 9222,
            user_data_dir: Path::new("/tmp/bb-launch-args-test"),
            disk_cache_dir: None,
            proxy: None,
            extra: EMPTY_EXTRA,
        }
    }

    #[test]
    fn ordered_gl_stages_promotes_learned_stage_without_dropping_fallbacks() {
        assert_eq!(ordered_gl_stages(None), gl_stages());
        assert_eq!(ordered_gl_stages(Some(GlStage::NativeGlEgl)), gl_stages());
        assert_eq!(
            ordered_gl_stages(Some(GlStage::SwiftShader)),
            vec![
                GlStage::SwiftShader,
                GlStage::NativeGlEgl,
                GlStage::NativeGlEgl,
                GlStage::NativeGl,
            ]
        );
    }

    #[test]
    fn disk_cache_dir_sets_bounded_cache_unless_extra_overrides() {
        let with_cache = launch_args(&LaunchCfg {
            disk_cache_dir: Some(Path::new("/tmp/bb-cache-slot-0")),
            ..cfg(GlStage::NativeGlEgl, true, Transport::Ws)
        });
        assert!(with_cache.contains(&"--disk-cache-dir=/tmp/bb-cache-slot-0".to_string()));
        assert!(with_cache.contains(&"--disk-cache-size=104857600".to_string()));

        let custom = vec!["--disk-cache-dir=/custom/cache".to_string()];
        let overridden = launch_args(&LaunchCfg {
            disk_cache_dir: Some(Path::new("/tmp/bb-cache-slot-0")),
            extra: &custom,
            ..cfg(GlStage::NativeGlEgl, true, Transport::Ws)
        });
        assert!(overridden.contains(&"--disk-cache-dir=/custom/cache".to_string()));
        assert!(!overridden.contains(&"--disk-cache-dir=/tmp/bb-cache-slot-0".to_string()));
    }

    /// The v3.9.11 bug: the pipe path was missing `--ignore-gpu-blocklist` and
    /// Chrome answered "WebGL{1,2} blocklisted" with *null* contexts on every
    /// soft-GL display (stealth was fine; the launch wasn't). The stealth core
    /// must be identical across transports — always.
    #[test]
    fn both_transports_share_the_stealth_core() {
        let ws = launch_args(&cfg(GlStage::NativeGl, true, Transport::Ws));
        let pipe = launch_args(&cfg(GlStage::NativeGl, true, Transport::Pipe));
        let strip = |v: &[String]| -> Vec<String> {
            v.iter()
                .filter(|a| !a.starts_with("--remote-debugging"))
                .cloned()
                .collect()
        };
        assert_eq!(strip(&ws), strip(&pipe));
    }

    /// Both overrides are mandatory on every platform/stage/headful combo —
    /// without them GPU-less environments get null WebGL contexts.
    #[test]
    fn blocklist_and_swiftshader_overrides_are_always_present() {
        for stage in gl_stages() {
            for headful in [true, false] {
                for transport in [Transport::Ws, Transport::Pipe] {
                    let a = launch_args(&cfg(*stage, headful, transport));
                    assert!(
                        a.iter().any(|f| f == "--ignore-gpu-blocklist"),
                        "missing --ignore-gpu-blocklist for {stage:?} headful={headful}"
                    );
                    assert!(
                        a.iter().any(|f| f == "--enable-unsafe-swiftshader"),
                        "missing --enable-unsafe-swiftshader for {stage:?} headful={headful}"
                    );
                }
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn linux_headful_pins_x11_and_the_stage_backend() {
        let egl = launch_args(&cfg(GlStage::NativeGlEgl, true, Transport::Pipe));
        assert!(egl.iter().any(|f| f == "--ozone-platform=x11"));
        assert!(egl.iter().any(|f| f == "--use-angle=gl-egl"));
        assert!(!egl.iter().any(|f| f == "--use-angle=gl"));
        let native = launch_args(&cfg(GlStage::NativeGl, true, Transport::Pipe));
        assert!(native.iter().any(|f| f == "--ozone-platform=x11"));
        assert!(native.iter().any(|f| f == "--use-angle=gl"));
        let sw = launch_args(&cfg(GlStage::SwiftShader, true, Transport::Pipe));
        assert!(sw.iter().any(|f| f == "--ozone-platform=x11"));
        assert!(sw.iter().any(|f| f == "--use-angle=swiftshader"));
        assert!(!sw.iter().any(|f| f == "--use-angle=gl"));
    }

    /// The NativeGl stage must mean "the platform's explicit fallback
    /// backend": classic GL on Linux/Android, Metal on macOS, D3D11 on
    /// Windows. The EGL stage carries no flag off Linux/Android (the default
    /// backend is already the real GPU there). CI runs this on all three OSes.
    #[test]
    fn stage_backend_flags_are_platform_pinned() {
        let egl = launch_args(&cfg(GlStage::NativeGlEgl, true, Transport::Pipe));
        let native = launch_args(&cfg(GlStage::NativeGl, true, Transport::Pipe));
        if cfg!(any(target_os = "linux", target_os = "android")) {
            assert!(egl.iter().any(|f| f == "--use-angle=gl-egl"));
            assert!(native.iter().any(|f| f == "--use-angle=gl"));
        } else if cfg!(target_os = "macos") {
            assert!(!egl.iter().any(|f| f.starts_with("--use-angle")));
            assert!(native.iter().any(|f| f == "--use-angle=metal"));
        } else if cfg!(target_os = "windows") {
            assert!(!egl.iter().any(|f| f.starts_with("--use-angle")));
            assert!(native.iter().any(|f| f == "--use-angle=d3d11"));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn headless_pins_no_display_but_keeps_the_stage_backend() {
        // The ANGLE stage flag reaches the real GPU in headless too (measured
        // 2026-10-14) — it must be present with and without a display; the
        // display pin stays headful-only.
        for (stage, flag) in [
            (GlStage::NativeGlEgl, "--use-angle=gl-egl"),
            (GlStage::NativeGl, "--use-angle=gl"),
        ] {
            let a = launch_args(&cfg(stage, false, Transport::Ws));
            assert!(!a.iter().any(|f| f == "--ozone-platform=x11"));
            assert!(a.iter().any(|f| f == flag));
            assert!(a.iter().any(|f| f == "--headless=new"));
        }
    }

    #[test]
    fn ladder_order_is_native_first() {
        // Hardware-through-EGL first and retried once (transient init races),
        // classic GL as the fallback, SwiftShader last.
        assert_eq!(gl_stages()[0], GlStage::NativeGlEgl);
        assert_eq!(gl_stages()[1], GlStage::NativeGlEgl);
        assert_eq!(gl_stages()[2], GlStage::NativeGl);
        assert_eq!(*gl_stages().last().unwrap(), GlStage::SwiftShader);
        assert!(gl_stages().len() >= 4);
    }

    #[test]
    fn classifier_flags_software_renders() {
        assert!(is_software_renderer(
            "ANGLE (Mesa, llvmpipe (LLVM 21.1.7 256 bits), OpenGL 4.6)"
        ));
        assert!(is_software_renderer(
            "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)), SwiftShader driver)"
        ));
        assert!(is_software_renderer(
            "ANGLE (Microsoft, Microsoft Basic Render Driver Direct3D11 vs_5_0 ps_5_0, D3D11)"
        ));
        assert!(!is_software_renderer(
            "ANGLE (Intel, Mesa Intel(R) Graphics (ADL GT2), OpenGL ES 3.2)"
        ));
        assert!(matches!(
            classify_gl("ANGLE (Mesa, llvmpipe (LLVM 21.1.7 256 bits), OpenGL 4.6)"),
            GpuState::Software(_)
        ));
        assert!(matches!(
            classify_gl("ANGLE (Intel, Mesa Intel(R) Graphics (ADL GT2), OpenGL ES 3.2)"),
            GpuState::Hardware(_)
        ));
    }

    #[test]
    fn window_size_is_pinned_only_where_the_display_is_ours() {
        let a = launch_args(&cfg(GlStage::NativeGl, true, Transport::Ws));
        if cfg!(any(target_os = "linux", target_os = "android")) {
            assert!(a.iter().any(|f| f == "--window-size=1920,1080"));
        } else {
            // macOS/Windows: the native default window on the real desktop —
            // a forced size can exceed a small screen and read as incoherent.
            assert!(!a.iter().any(|f| f.starts_with("--window-size")));
        }
        assert!(a.iter().any(|f| f.starts_with("--user-data-dir=")));
        let h = launch_args(&cfg(GlStage::NativeGl, false, Transport::Ws));
        assert!(!h.iter().any(|f| f == "--window-size=1920,1080"));
    }

    /// A quoted value with spaces must stay ONE argument: whitespace
    /// splitting turned `--user-agent="… (X11; …)"` into stray positional
    /// args that Chrome opened as URL tabs.
    #[test]
    fn chrome_flags_split_like_a_shell() {
        let ua = r#"--user-agent="Mozilla/5.0 (X11; Linux x86_64)" --lang=de"#;
        assert_eq!(
            split_chrome_flags(ua).unwrap(),
            vec!["--user-agent=Mozilla/5.0 (X11; Linux x86_64)", "--lang=de"]
        );
        assert_eq!(
            split_chrome_flags("  '--a=b c'\t--d  ").unwrap(),
            vec!["--a=b c", "--d"]
        );
        assert_eq!(
            split_chrome_flags(r#"--say='it is "quoted"'"#).unwrap(),
            vec![r#"--say=it is "quoted""#]
        );
        // Backslashes stay literal: Windows paths are common values here.
        assert_eq!(
            split_chrome_flags(r"--disk-cache-dir=C:\Temp\cache").unwrap(),
            vec![r"--disk-cache-dir=C:\Temp\cache"]
        );
        assert_eq!(split_chrome_flags(r#"--x="""#).unwrap(), vec!["--x="]);
        assert!(split_chrome_flags(" \t ").unwrap().is_empty());
        let err = split_chrome_flags(r#"--proxy-server="http://u:SEKRIT@h"#).unwrap_err();
        assert!(err.contains("unterminated quote"), "{err}");
        assert!(!err.contains("SEKRIT"), "reason echoed the value: {err}");
    }

    /// Chrome keeps only the last `--disable-features=`, so a user list
    /// appended from BLADE_CHROME_FLAGS silently dropped the built-in
    /// PdfPlugin entry (PDFs opened inline instead of downloading). Both
    /// lanes must fold every list into one.
    #[test]
    fn user_feature_lists_merge_with_the_builtin_ones() {
        let extra: Vec<String> = vec![
            "--disable-features=Translate".into(),
            "--enable-features=Foo".into(),
            "--disable-features=Bar,PdfPlugin".into(),
        ];
        let agent = launch_args(&LaunchCfg {
            extra: &extra,
            ..cfg(GlStage::NativeGl, true, Transport::Ws)
        });
        let real = launch_args_real(&RealLaunchCfg {
            headless: true,
            no_sandbox: false,
            mute_audio: true,
            ozone_x11: false,
            port: 9222,
            user_data_dir: Path::new("/tmp/bb-launch-args-test"),
            profile_directory: None,
            proxy: None,
            extra: &extra,
        });
        let lists = |args: &[String], key: &str| -> Vec<String> {
            args.iter()
                .filter(|a| a.starts_with(key))
                .cloned()
                .collect()
        };
        let agent_disable = lists(&agent, "--disable-features");
        assert_eq!(agent_disable.len(), 1, "{agent:?}");
        assert!(agent_disable[0].starts_with("--disable-features=PdfPlugin,"));
        assert!(agent_disable[0].contains(",Translate,"));
        assert!(agent_disable[0].ends_with(",Bar"));
        // PdfPlugin was in both builtin and user list — must appear only once.
        assert_eq!(agent_disable[0].matches("PdfPlugin").count(), 1);
        assert_eq!(
            lists(&agent, "--enable-features"),
            vec!["--enable-features=Foo"]
        );

        assert_eq!(
            lists(&real, "--disable-features"),
            vec!["--disable-features=PdfPlugin,Translate,Bar"],
            "{real:?}"
        );
        assert_eq!(
            lists(&real, "--enable-features"),
            vec!["--enable-features=Foo"]
        );
    }

    #[test]
    fn mute_audio_flag_present_by_default_and_omitted_when_opted_in() {
        let muted_ws = launch_args(&cfg(GlStage::NativeGlEgl, true, Transport::Ws));
        let muted_pipe = launch_args(&cfg(GlStage::NativeGlEgl, true, Transport::Pipe));
        let audible = launch_args(&LaunchCfg {
            mute_audio: false,
            ..cfg(GlStage::NativeGlEgl, true, Transport::Ws)
        });
        assert!(muted_ws.iter().any(|f| f == "--mute-audio"));
        assert!(muted_pipe.iter().any(|f| f == "--mute-audio"));
        assert!(!audible.iter().any(|f| f == "--mute-audio"));

        let real_muted = launch_args_real(&RealLaunchCfg {
            headless: false,
            no_sandbox: false,
            mute_audio: true,
            ozone_x11: false,
            port: 9222,
            user_data_dir: Path::new("/tmp/bb-launch-args-test"),
            profile_directory: Some("Default"),
            proxy: None,
            extra: EMPTY_EXTRA,
        });
        let real_audible = launch_args_real(&RealLaunchCfg {
            headless: false,
            no_sandbox: false,
            mute_audio: false,
            ozone_x11: false,
            port: 9222,
            user_data_dir: Path::new("/tmp/bb-launch-args-test"),
            profile_directory: Some("."),
            proxy: None,
            extra: EMPTY_EXTRA,
        });
        assert!(real_muted.iter().any(|f| f == "--mute-audio"));
        assert!(real_muted
            .iter()
            .any(|f| f == "--profile-directory=Default"));
        assert!(!real_audible.iter().any(|f| f == "--mute-audio"));
        assert!(
            !real_audible
                .iter()
                .any(|f| f.starts_with("--profile-directory=")),
            "flat-root Opera profile sentinel `.` must omit --profile-directory"
        );
    }

    #[test]
    fn audio_enabled_from_respects_env_override_and_defaults_muted() {
        assert!(!audio_enabled_from(None, false));
        assert!(audio_enabled_from(None, true));
        assert!(audio_enabled_from(Some("1"), false));
        assert!(audio_enabled_from(Some("on"), false));
        assert!(!audio_enabled_from(Some("0"), true));
        assert!(!audio_enabled_from(Some("off"), true));
        assert!(!audio_enabled_from(Some("bogus"), false));
    }
}

#[cfg(test)]
mod gl_reconcile_tests {
    use super::*;

    const SW: &str = "ANGLE (Mesa, llvmpipe (LLVM 21.1.7 256 bits), OpenGL 4.6)";
    const HW: &str = "ANGLE (Intel, Mesa Intel(R) Graphics (ADL GT2), OpenGL ES 3.2)";

    fn sw() -> GpuState {
        GpuState::Software(SW.into())
    }
    fn hw() -> GpuState {
        GpuState::Hardware(HW.into())
    }

    #[test]
    fn live_truth_sets_spoof_and_state() {
        assert_eq!(
            reconcile_gl(None, Some(SW)),
            GlReconcile::Live {
                spoof: true,
                state: sw(),
                changed: true
            }
        );
        assert_eq!(
            reconcile_gl(None, Some(HW)),
            GlReconcile::Live {
                spoof: false,
                state: hw(),
                changed: true
            }
        );
    }

    #[test]
    fn steady_states_are_unchanged() {
        assert!(matches!(
            reconcile_gl(Some(&sw()), Some(SW)),
            GlReconcile::Live {
                spoof: true,
                changed: false,
                ..
            }
        ));
        assert!(matches!(
            reconcile_gl(Some(&hw()), Some(HW)),
            GlReconcile::Live {
                spoof: false,
                changed: false,
                ..
            }
        ));
    }

    #[test]
    fn confirmed_death_demotes_a_gl_bearing_state() {
        for prior in [sw(), hw()] {
            assert_eq!(
                reconcile_gl(Some(&prior), None),
                GlReconcile::Dead {
                    spoof: true,
                    state: GpuState::Missing,
                    changed: true
                }
            );
        }
        // Already known GL-less: no repeat change (no repeat warning).
        assert_eq!(
            reconcile_gl(Some(&GpuState::Missing), None),
            GlReconcile::Dead {
                spoof: true,
                state: GpuState::Missing,
                changed: false
            }
        );
        // External attach with no verdict at all: record the absence once.
        assert_eq!(
            reconcile_gl(None, None),
            GlReconcile::Dead {
                spoof: true,
                state: GpuState::Missing,
                changed: true
            }
        );
    }

    #[test]
    fn recovery_updates_the_state() {
        assert_eq!(
            reconcile_gl(Some(&GpuState::Missing), Some(SW)),
            GlReconcile::Live {
                spoof: true,
                state: sw(),
                changed: true
            }
        );
    }

    #[test]
    fn live_truth_overrides_a_stale_verdict() {
        // Launch said hardware, the live page now reports software: the live
        // truth wins — mask what pages actually see.
        assert_eq!(
            reconcile_gl(Some(&hw()), Some(SW)),
            GlReconcile::Live {
                spoof: true,
                state: sw(),
                changed: true
            }
        );
    }

    #[test]
    fn mid_session_marker_clears_on_new_verdicts() {
        mark_gl_mid_session_loss();
        assert!(gl_mid_session_loss());
        // A fresh verdict (any) supersedes the old loss record.
        set_gpu_state(Some(GpuState::Missing));
        assert!(!gl_mid_session_loss());
        // The demotion order used by the reconcilers: set, then mark.
        set_gpu_state(Some(GpuState::Missing));
        mark_gl_mid_session_loss();
        assert!(gl_mid_session_loss());
        set_gpu_state(Some(sw()));
        assert!(!gl_mid_session_loss());
        set_gpu_state(None);
        assert!(!gl_mid_session_loss());
    }
}
