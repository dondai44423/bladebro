//! Stealth injection — the script that runs before every page load.
//!
//! Injected via `Page.addScriptToEvaluateOnNewDocument`. Runs at the
//! `document_start` phase, before any page JavaScript executes.
//!
//! 6-layer stealth architecture:
//! 1. Protocol: No Runtime.enable (defuses DataDome console trap) — in CdpSession.
//! 2. Launch: navigator.webdriver is false by Chrome's own default without
//!    --enable-automation; the old blink-flag workaround was removed in
//!    v3.9.12 (it triggered the unsupported-flag infobar — a visible tell).
//! 3. UA: Network.setUserAgentOverride with full Client Hints — in Page::attach.
//! 4. Injection (this file): native-lie toString masking (S9), cdc_ removal,
//!    outer dims, WebGL1+2, screen geometry, Web API polyfills
//!    (WebShare, ContentIndex, ContactsManager, downlinkMax),
//!    seeded canvas noise, seeded audio noise,
//!    window.chrome object, battery API, WebRTC IP leak prevention.
//!    The permissions rewrite + media-devices patch are conditional
//!    segments — only injected when the environment actually needs them.
//! 5. Biometrics: Bezier mouse paths, log-normal typing cadence — in action.rs.
//! 6. Xvfb: Headful mode on virtual display (eliminates headless signals at root).
//!
//! The JS payloads live in `js/` — one file per block, assembled here with
//! `include_str!`; the test suite `node --check`s the assembled script.
//!
//! Phase 3 changes (S9):
//! - Every override is registered in a "native lie" registry and one patched
//!   Function.prototype.toString serves "function name() { [native code] }"
//!   for all of them. Spoofed getters are masked too.
//! - Property locations match real Chrome: spoofs live on Screen.prototype /
//!   Navigator.prototype (not own properties on the instance) with WebIDL
//!   enumerability (true for attributes/methods, false for interface objects).
//! - Worker Proxy REMOVED: it hung blob:/data: workers (opaque-origin
//!   importScripts fails), which broke real sites' worker-based collectors
//!   and was itself a detection surface. On Xvfb worker WebGL fails anyway
//!   (no hasBadWebGL signal); on real displays the real GPU needs no spoof.
//! - hardwareConcurrency / deviceMemory spoofs REMOVED: real machine values
//!   are more coherent than normalized ones (D14 — coherence over noise).
//!
//! S10: no Function.prototype.toString patch anywhere. Every installed
//! function is a Proxy over a native target (the original accessor/method,
//! or a bound non-constructible placeholder for polyfills). V8 gives a Proxy
//! no [[SourceText]], so it stringifies as "function () { [native code] }" in
//! EVERY realm — including the phantom nested-iframe realm CreepJS-class lie
//! engines stringify from. The trap closure is unreachable from page code
//! (own keys stay {length,name}, no 'prototype', non-constructible), and
//! delegation to the captured native runs FIRST, so receiver/argument
//! semantics ('Illegal invocation', TypeError text, promise timing) stay
//! byte-native.
//!
//! Module map: this file is the injection core — script assembly (`apply`),
//! the full-script / worker registry, and the conditional segments with
//! their patches; the child `gpu` holds GPU detection and the page/worker
//! GL spoof builders.

use crate::cdp::CdpSession;
use crate::error::Result;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

mod gpu;

use self::gpu::{build_gl_spoof, build_worker_gl_spoof, get_gpu_profile};

/// Whether GL spoofing was applied to the main page. Set by `apply()`, read
/// by `worker_gl_spoof()` to decide if worker injection is needed.
static GL_SPOOFED: AtomicBool = AtomicBool::new(false);

/// The most recently assembled full stealth script (v3.9). The OOPIF
/// auto-attach handler injects it into out-of-process iframe sessions —
/// `Page.addScriptToEvaluateOnNewDocument` on the main session never
/// reaches those (separate targets, separate processes).
static FULL_SCRIPT: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

/// The assembled full stealth script, if one has been registered.
/// The last full stealth script registered by `apply()`, if any.
/// Never returned on the real-browser lane (guards against an agent→real
/// mid-session switch leaking agent OOPIF injections into the real browser).
pub fn full_script() -> Option<String> {
    if crate::realbrowser::real_lane() {
        return None;
    }
    let guard = FULL_SCRIPT.read().ok()?;
    if guard.is_empty() {
        None
    } else {
        Some(guard.clone())
    }
}

/// True once a full stealth script has been registered (drives whether the
/// auto-attach handler needs to run at all). Always false on the real lane.
pub fn has_full_script() -> bool {
    if crate::realbrowser::real_lane() {
        return false;
    }
    FULL_SCRIPT.read().map(|s| !s.is_empty()).unwrap_or(false)
}

/// Per-process secret receiver token for reading/clearing the closure-private
/// console ring buffer without placing any property or symbol on `window`.
pub fn console_secret() -> &'static str {
    static SECRET: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SECRET.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        let mut a = std::collections::hash_map::RandomState::new().build_hasher();
        a.write_u32(std::process::id());
        let mut b = std::collections::hash_map::RandomState::new().build_hasher();
        b.write_u64(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0),
        );
        format!("b{:016x}{:016x}", a.finish(), b.finish())
    })
}

/// The GL-spoof decision baked into the most recently registered injection.
/// Read by the mid-session GL reconciler (`Page::gl_health_refresh`): when a
/// transition flips the decision (a crashed hardware GPU coming back
/// software, or a GL-less launch that recovers), the injection must be
/// rebuilt so the mask matches the live backend - without a restart.
pub fn gl_spoofed() -> bool {
    GL_SPOOFED.load(Ordering::Relaxed)
}

pub type ScriptId = String;

/// Core block (always applied): seed, proxy-mask helpers (PROXY_HELPERS),
/// cdc_ removal, outer dims, screen geometry, polyfills. `__SEED__` is
/// replaced with a random u32 at injection time (stable per session).
/// Launch flags handle navigator.webdriver, window.chrome, and
/// navigator.plugins — this script never touches them.
///
/// Shared proxy-mask helper block. Used verbatim by the page core and by the
/// worker scripts (via `__PROXY_HELPERS__` / direct prefix) so the two realms
/// can never drift apart.
const PROXY_HELPERS: &str = include_str!("js/proxy_helpers.js");

/// Core block (always applied): seed, proxy-mask helpers, cdc_ removal, outer
/// dims, screen geometry, permissions, polyfills.
/// `__SEED__` is replaced with a random u32 at injection time (stable per
/// session). Launch flags handle navigator.webdriver, window.chrome, and
/// navigator.plugins — this script never touches them.
const STEALTH_CORE: &str = include_str!("js/stealth_core.js");

/// Tail: cdc_ watcher + IIFE close. GL_SPOOF / NOISE assemble between HEAD and TAIL.
const STEALTH_TAIL: &str = include_str!("js/stealth_tail.js");

/// Media devices patch — hides the one server tell: a machine with zero
/// audio/video devices. Installed when the attach-time count is zero or
/// unreadable (see `apply`); the page-side gate is the real one: real devices
/// pass through untouched, and only a page that itself sees none gets the
/// exact pre-permission shape (devices present, ids and labels empty).
const MEDIA_PATCH: &str = include_str!("js/media_patch.js");

/// Headless-only PermissionStatus.state mask for denied notifications on real
/// origins. query stays native: exact arguments, dictionary getters, promises
/// and validation timing pass through untouched. The native state getter runs
/// first to validate receivers; opaque origins and other permissions stay real.
const PERMISSIONS_PATCH: &str = include_str!("js/permissions_patch.js");

/// `--remote-debugging-pipe` is Chrome's automation transport, and Chrome
/// enables the blink AutomationControlled feature for it: `navigator.webdriver`
/// is `true` on that lane while the WS lane reports `false` (measured on
/// Chrome 151 against a stock control). The launch flag that clears it
/// natively (`--disable-blink-features=AutomationControlled`) also triggers
/// Chrome's "unsupported command-line flag" infobar — a visible 56px tell that
/// skews innerHeight (measured: 932 vs 988) — so the value is masked instead,
/// exactly like every other environment override: a proxy over the native
/// getter that delegates first (receiver validation stays byte-native) and
/// returns `false`. The getter runs through the shared mask helpers, so the
/// 4.6.0 cyclic-prototype shield covers it — the old residual (proxy shape
/// lie-engine-visible; measured on Chrome 151: CreepJS `webDriverIsOn: true`
/// → 33% headless) is superseded. `Emulation.setAutomationOverride{enabled:false}`
/// does NOT clear the flag (accepted, no effect — measured 2026-09-26, page-
/// and browser-level), and that is why the MCP still defaults to WS: this
/// patch serves only the explicit `BLADE_TRANSPORT=pipe` opt-in.
const WEBDRIVER_PATCH: &str = include_str!("js/webdriver_patch.js");

/// Locale override — navigator.language/languages must match BLADE_LOCALE.
/// Applied when BLADE_LOCALE is set (S6: geo-consistent identity).
const LOCALE_OVERRIDE: &str = include_str!("js/locale_override.js");

/// Seeded canvas+audio noise block — opt-in via BLADE_NOISE=1 (D14: noise
/// injection is ML-detectable as browser tampering on FingerprintJS-class
/// detectors; real hardware fingerprints are stable and coherent without it).
const NOISE: &str = include_str!("js/noise.js");

/// WebRTC ICE filtering — applied ONLY when BLADE_PROXY is set. Without a
/// proxy, stripping candidates breaks legit WebRTC for zero privacy gain
/// (the page learns the same IP from HTTP; host candidates are mDNS-
/// obfuscated by Chrome itself). With a proxy, three layers keep the real IP
/// out of page reach: the `--force-webrtc-ip-handling-policy` launch flag
/// (network), SDP filtering (what the remote peer sees), and LOCAL
/// candidate-event filtering — a page enumerating its OWN ICE candidates
/// reads srflx addresses directly, and that is the vector fingerprinting
/// scripts actually use. Verified live: flag + SDP filter together still let
/// `onicecandidate` expose the real egress IP; the event filter removes srflx
/// and raw-IP host candidates while keeping mDNS `.local` hosts, relay and
/// prflx (a coherent proxy-user ICE profile). Residual, documented: `getStats()`
/// local-candidate entries can still name addresses.
const RTC_PATCH: &str = include_str!("js/rtc_patch.js");

/// What the attach-time environment probe learned about the real machine.
struct EnvProbe {
    gl_renderer: Option<String>,
    media_devices: i64,
}

/// Probe the REAL environment of the current page before any spoofing is
/// registered: WebGL renderer (fallback for externally-attached browsers —
/// launched browsers use the launch healthcheck), media device count, and
/// the notifications permission state. One evaluate round-trip.
async fn probe_environment(cdp: &CdpSession) -> EnvProbe {
    let res = cdp
        .send(
            "Runtime.evaluate",
            Some(json!({
                "expression": "(async function(){var out={gl:null,media:-1};try{var c=document.createElement('canvas');var g=c.getContext('webgl');if(g){var e=g.getExtension('WEBGL_debug_renderer_info');out.gl=e?String(g.getParameter(e.UNMASKED_RENDERER_WEBGL)):null;}}catch(e){}try{var d=await navigator.mediaDevices.enumerateDevices();out.media=d.length;}catch(e){}return out;})()",
                "returnByValue": true,
                "awaitPromise": true,
            })),
        )
        .await;
    match res {
        Ok(v) => {
            let val = v
                .get("result")
                .and_then(|r| r.get("value"))
                .cloned()
                .unwrap_or(Value::Null);
            EnvProbe {
                gl_renderer: val
                    .get("gl")
                    .and_then(|g| g.as_str())
                    .map(|s| s.to_string()),
                media_devices: val.get("media").and_then(|m| m.as_i64()).unwrap_or(-1),
            }
        }
        Err(_) => EnvProbe {
            gl_renderer: None,
            media_devices: -1,
        },
    }
}

/// True when a GL renderer string is a headless/server artifact that must
/// be hidden. Delegates to the shared definition in `browser` so the
/// launch healthcheck and the spoof decision can never disagree.
fn is_software_gl(renderer: &str) -> bool {
    crate::browser::is_software_renderer(renderer)
}

/// Decide the WebGL spoof from the launch-time verdict reconciled with the
/// live page: live truth wins when it exists (spoof software renderers,
/// report hardware honestly). A *confirmed* absent context against a
/// GL-bearing verdict demotes the recorded state to `Missing` with a loud
/// warning and the mid-session-loss marker — pages are never served under a
/// silently stale GL verdict. Inconclusive probes keep the recorded state
/// (fail-safe spoof).
async fn adaptive_gl_spoof(env: &EnvProbe, cdp: &CdpSession) -> bool {
    use crate::browser::{
        gpu_state, mark_gl_mid_session_loss, probe_gl_live, reconcile_gl, set_gpu_state, GlLive,
        GlReconcile, GpuState,
    };
    let state = gpu_state();
    let live: Option<String>;
    if let Some(renderer) = env.gl_renderer.clone() {
        live = Some(renderer);
    } else if matches!(state, Some(GpuState::Missing)) {
        // Already known GL-less: nothing to confirm, nothing to change.
        live = None;
    } else {
        match probe_gl_live(cdp).await {
            GlLive::Live(renderer) => live = Some(renderer),
            GlLive::NoContext { .. } => live = None,
            GlLive::Unknown => {
                // Inconclusive (transport failure or a restricted origin):
                // keep the recorded verdict; fail-safe spoof.
                return !matches!(state, Some(GpuState::Hardware(_)));
            }
        }
    }
    match reconcile_gl(state.as_ref(), live.as_deref()) {
        GlReconcile::Live {
            spoof,
            state: st,
            changed,
        } => {
            if changed {
                let shown = match &st {
                    GpuState::Hardware(r) | GpuState::Software(r) => r.as_str(),
                    GpuState::Missing => "",
                };
                match &state {
                    Some(GpuState::Missing) => {
                        eprintln!("[stealth] GL recovered: {shown} — state updated");
                    }
                    Some(_) => {
                        eprintln!("[stealth] GL now reports {shown} — state updated");
                    }
                    None => {
                        if is_software_gl(shown) {
                            eprintln!(
                                "[stealth] real GL is software ({shown}) — registering WebGL spoof"
                            );
                        }
                    }
                }
                set_gpu_state(Some(st));
            } else {
                // Steady state — the same diagnostic lines as before.
                match &state {
                    Some(GpuState::Hardware(rec)) => {
                        eprintln!("[stealth] GL healthcheck says hardware ({rec}) — no WebGL spoof")
                    }
                    Some(GpuState::Software(rec)) => eprintln!(
                        "[stealth] GL healthcheck says software ({rec}) — registering WebGL spoof"
                    ),
                    _ => {}
                }
            }
            spoof
        }
        GlReconcile::Dead {
            spoof,
            state: st,
            changed,
        } => {
            if changed {
                if state.is_some() {
                    eprintln!(
                        "[stealth] WARNING: WebGL context creation now returns null on this \
                         browser — the GPU process degraded mid-session (Chrome restarts it \
                         with GL disabled after a GPU crash). Pages see no WebGL while it \
                         lasts; the driver keeps re-probing and re-arms the mask \
                         automatically if GL returns."
                    );
                    set_gpu_state(Some(st));
                    mark_gl_mid_session_loss();
                } else {
                    eprintln!(
                        "[stealth] WARNING: no WebGL context on this browser — pages will see \
                         getContext('webgl') === null; no GL mask applies."
                    );
                    set_gpu_state(Some(st));
                }
            }
            spoof
        }
    }
}

/// Legacy alias kept for external references (doc/examples).
pub const STEALTH_SCRIPT_TEMPLATE: &str = STEALTH_CORE;

/// Normalize a locale to a BCP-47 tag before it is applied anywhere
/// (injection, worker patches, CDP locale override, Accept-Language), or
/// `None` when it is unusable. `_` becomes `-`: POSIX-style `en_US` is the
/// common slip, and `navigator.language` must be BCP-47 — page code like
/// `new Intl.NumberFormat(navigator.language)` throws RangeError on `en_US`.
/// Shape: a 2–8 letter language subtag, then 1–8 alphanumeric subtags. The
/// value is also interpolated into JS string literals, so this is the gate
/// that keeps a quote or backslash from breaking out and silently killing
/// the whole stealth injection.
pub fn normalize_locale(raw: &str) -> Option<String> {
    let tag = raw.replace('_', "-");
    let mut subtags = tag.split('-');
    let lang = subtags.next()?;
    let lang_ok = (2..=8).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_alphabetic());
    let rest_ok =
        subtags.all(|s| (1..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric()));
    (lang_ok && rest_ok).then_some(tag)
}

/// Which conditional segments `apply` decided to install. Assembly is a pure
/// function of this plan, so the test suite builds and runs the exact page
/// script without a browser.
struct ScriptPlan<'a> {
    seed: u32,
    rtc: bool,
    gl: Option<&'a gpu::GpuProfile>,
    media: bool,
    perms: bool,
    webdriver: bool,
    locale: Option<&'a str>,
    noise: bool,
}

/// Assemble the page script: core, the conditional segments in their fixed
/// order, tail, then the placeholder substitutions.
fn assemble_page_script(plan: &ScriptPlan<'_>) -> String {
    let mut script = String::with_capacity(
        STEALTH_CORE.len()
            + 2048
            + MEDIA_PATCH.len()
            + PERMISSIONS_PATCH.len()
            + LOCALE_OVERRIDE.len()
            + NOISE.len()
            + RTC_PATCH.len()
            + STEALTH_TAIL.len(),
    );
    script.push_str(STEALTH_CORE);
    if plan.rtc {
        script.push_str(RTC_PATCH);
    }
    if let Some(profile) = plan.gl {
        script.push_str(&build_gl_spoof(profile));
        // No SharedWorker constructor wrapper. The old blob: wrapper
        // (<spoof> + locale patch + importScripts(url)) broke the worker
        // itself: module workers died (importScripts throws there), every
        // construction got its own instance (a SharedWorker is keyed by its
        // script URL, and a blob: URL is unique per document — so the
        // cross-tab/cross-frame hub a SharedWorker exists for never formed),
        // and relative importScripts/fetch inside it resolved against blob:.
        // Correctness wins: shared workers run native. Known mask gap: they
        // report the real GL renderer and, with BLADE_LOCALE, the real
        // WorkerNavigator.language(s), while the page and dedicated workers
        // report the spoofed values. Page-level auto-attach never reports
        // shared_worker targets (Chromium 156); browser-level
        // Target.setAutoAttach with waitForDebuggerOnStart does, early enough
        // to run worker_gl_spoof before the worker script, which would close
        // the gap without a wrapper — an injection-architecture change.
    }
    if plan.media {
        script.push_str(MEDIA_PATCH);
    }
    if plan.perms {
        script.push_str(PERMISSIONS_PATCH);
    }
    if plan.webdriver {
        script.push_str(WEBDRIVER_PATCH);
    }
    if plan.locale.is_some() {
        script.push_str(LOCALE_OVERRIDE);
    }
    if plan.noise {
        script.push_str(NOISE);
    }
    script.push_str(STEALTH_TAIL);
    let script = script
        .replace("__SEED__", &plan.seed.to_string())
        .replace("__CONSOLE_KEY__", console_secret());
    // Shared proxy-mask helpers (also used by the worker scripts).
    let script = script.replace("__PROXY_HELPERS__", PROXY_HELPERS);
    if let Some(l) = plan.locale {
        let base = l.split('-').next().unwrap_or(l);
        script
            .replace("__LOCALE__", l)
            .replace("__LOCALE_BASE__", base)
    } else {
        script
    }
}

/// Apply the stealth script to a CDP client via `Page.addScriptToEvaluateOnNewDocument`.
/// Adaptive: the launch healthcheck's GL verdict (browser.rs) drives the
/// WebGL spoof — a real GPU is reported honestly (no mask), software GL
/// gets the spoof (D14 — coherence over noise). Externally-attached
/// browsers fall back to a live probe here. Canvas/audio noise is opt-in
/// via BLADE_NOISE=1. BLADE_WEBGL=spoof|real forces the GL decision.
/// Returns the script identifier.
pub async fn apply(cdp: &CdpSession, locale_override: Option<&str>) -> Result<ScriptId> {
    // Real-browser lane: the injection layer is OFF by design. The user's
    // own browser on its real environment has no manufactured coherence to
    // maintain — truth has no tells to catch, and every proxy/getter this
    // module installs is a measurable risk. The lane's stealth is the real
    // environment plus the driver-side behavior layer; nothing page-visible.
    if crate::realbrowser::real_lane() {
        return Ok(String::new());
    }

    // Persistent seed: stable across sessions (canvas/audio fingerprint
    // consistency). Generated once, stored in ~/.blade/.fingerprint.json.
    let seed: u32 = crate::fingerprint::load_or_create_seed();

    // One environment probe drives every adaptive decision (S8/S15).
    let env = probe_environment(cdp).await;

    // Adaptive GL decision, reconciled against the live page on every
    // attach (see `adaptive_gl_spoof`). The launch healthcheck (browser.rs)
    // probes the real backend when Bladebro launches the browser itself, but
    // a GPU process can degrade mid-session (crash → Chrome restarts it with
    // GL disabled → every context is null). Trusting the launch verdict
    // alone served pages a null-GL browser with the spoof inert and no
    // warning; the live reconcile closes that.
    let gl_mode = std::env::var("BLADE_WEBGL").unwrap_or_else(|_| "auto".to_string());
    let spoof_gl = match gl_mode.as_str() {
        "spoof" => true,
        "real" => false,
        _ => adaptive_gl_spoof(&env, cdp).await,
    };
    // S15: mediaDevices patch — install when the attach-time count is zero OR
    // unreadable. The probe reads about:blank, a non-secure context where
    // `navigator.mediaDevices` is `undefined` on every machine, so `== 0`
    // made this gate dead code: device-less hosts (CI runners exposed it)
    // skipped the patch that exists precisely for them. The patch's own
    // page-side gate passes real devices through untouched, so installing it
    // when the count is unreadable is behavior-neutral on machines that have
    // devices.
    let patch_media = match std::env::var("BLADE_MEDIA").as_deref() {
        Ok("patch") => true,
        Ok("real") => false,
        _ => env.media_devices <= 0,
    };
    if patch_media {
        eprintln!("[stealth] registering mediaDevices patch");
    }
    let noise = std::env::var("BLADE_NOISE")
        .map(|v| v == "1")
        .unwrap_or(false);
    // Explicit override (per-domain profile, S11) beats the env var.
    let raw_locale = locale_override
        .map(String::from)
        .or_else(|| std::env::var("BLADE_LOCALE").ok())
        .filter(|s| !s.is_empty());
    let locale = raw_locale.as_deref().and_then(normalize_locale);
    if raw_locale.is_some() && locale.is_none() {
        eprintln!("[stealth] WARNING: locale rejected (BLADE_LOCALE / profiles.json value is not a BCP-47 tag like en-US) — locale override skipped");
    }
    if let Some(ref l) = locale {
        eprintln!("[stealth] registering locale override: {l}");
    }

    // WebRTC candidate filtering only under a proxy (see RTC_PATCH docs).
    let rtc = std::env::var("BLADE_PROXY")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    GL_SPOOFED.store(spoof_gl, Ordering::Relaxed);
    let gl_profile = spoof_gl.then(get_gpu_profile);
    if let Some(ref profile) = gl_profile {
        eprintln!(
            "[stealth] registering WebGL spoof: {} (page + worker)",
            profile.gl_renderer
        );
    }
    // Notifications relay: only the headless lane needs it. Headless-New
    // reports 'denied' for notifications on real origins — a server tell —
    // while a headful lane reports the honest state (verified against stock
    // on the same display: headful-on-Xvfb says 'prompt'). Installing it
    // otherwise is both a lie on honest desktops and a patched function a
    // lie engine can inspect. BLADE_PERMS=patch|real overrides.
    let patch_perms = match std::env::var("BLADE_PERMS").as_deref() {
        Ok("patch") => true,
        Ok("real") => false,
        _ => crate::browser::launched_headless(),
    };
    let script = assemble_page_script(&ScriptPlan {
        seed,
        rtc,
        gl: gl_profile.as_ref(),
        media: patch_media,
        perms: patch_perms,
        // Pipe transport: the automation flag makes navigator.webdriver true
        // (see WEBDRIVER_PATCH).
        webdriver: crate::browser::launched_pipe(),
        locale: locale.as_deref(),
        noise,
    });

    // Register for the OOPIF auto-attach handler (see FULL_SCRIPT).
    if let Ok(mut guard) = FULL_SCRIPT.write() {
        *guard = script.clone();
    }

    // BLADE_DUMP_INJECT=<path>: write the exact assembled script to a file.
    // Used by the release checklist / regression work to syntax-lint the
    // injection (`node --check`): a parse error silently disables EVERY patch
    // (the audit's vector score drops, but a lint catches it before it ships).
    if let Ok(path) = std::env::var("BLADE_DUMP_INJECT") {
        let _ = std::fs::write(&path, &script);
        if let Some(w) = worker_gl_spoof(locale.as_deref()) {
            let _ = std::fs::write(format!("{path}.worker.js"), w);
        }
    }

    let res = cdp
        .send(
            "Page.addScriptToEvaluateOnNewDocument",
            Some(json!({
                "source": script,
                // Also run in the CURRENT document. Without this, a
                // bladebro attaching to an already-loaded page (the
                // --port connect path, or a daemon attach mid-session)
                // drives an UNPATCHED document until the first navigation.
                "runImmediately": true,
            })),
        )
        .await?;

    let id = res
        .get("identifier")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();

    Ok(id)
}

/// Worker GL spoof script — the same proxy architecture as the page
/// (PROXY_HELPERS is the shared helper block, so the two realms cannot
/// drift). Returns None when neither the GL spoof is active nor a locale
/// override is set (M11: with BLADE_LOCALE, WorkerNavigator.language must
/// match the main frame or the mismatch is itself a fingerprint).
/// D22: injected via CDP Target.setAutoAttach into each worker target.
pub fn worker_gl_spoof(locale: Option<&str>) -> Option<String> {
    // Real-browser lane: no worker patches either (see `apply`).
    if crate::realbrowser::real_lane() {
        return None;
    }
    if !GL_SPOOFED.load(Ordering::Relaxed) {
        if locale.is_some() {
            let patch = worker_locale_patch(locale);
            return Some(format!("{}\ntry{{{patch}}}catch(e){{}}", PROXY_HELPERS));
        }
        return None;
    }
    let profile = get_gpu_profile();
    Some(build_worker_gl_spoof(&profile, locale))
}

/// The WorkerNavigator locale patch as a standalone JS statement list —
/// proxy getters over the native accessors (needs PROXY_HELPERS).
fn worker_locale_patch(locale: Option<&str>) -> String {
    if let Some(l) = locale {
        let base = l.split('-').next().unwrap_or(l);
        let langs = if base != l {
            format!("Object.freeze(['{l}','{base}'])")
        } else {
            format!("Object.freeze(['{l}'])")
        };
        format!(
            r#"if(typeof WorkerNavigator!=='undefined'){{
  var _wl='{l}';var _wls={langs};
  _defGet(WorkerNavigator.prototype,'language',_ogs(WorkerNavigator.prototype,'language'),function(th,a,og){{og.apply(th,a);return _wl;}});
  _defGet(WorkerNavigator.prototype,'languages',_ogs(WorkerNavigator.prototype,'languages'),function(th,a,og){{og.apply(th,a);return _wls;}});
}}"#,
            l = l,
            langs = langs
        )
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node_available() -> bool {
        std::process::Command::new("node")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// Run an assembled script through `tests/fixtures/stealth_behavior.cjs
    /// <scenario> <file>` (the harness gives it a mock window). Skips without
    /// node, like the other script checks in the lib tests.
    fn run_scenario(scenario: &str, script: &str) {
        if !node_available() {
            eprintln!("node not available — skipping the {scenario} script check");
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "bladebro-inject-{scenario}-{}.js",
            std::process::id()
        ));
        std::fs::write(&path, script).expect("write assembled script");
        let out = std::process::Command::new("node")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/stealth_behavior.cjs"
            ))
            .arg(scenario)
            .arg(&path)
            .output()
            .expect("run node");
        let _ = std::fs::remove_file(&path);
        assert!(
            out.status.success(),
            "{scenario} scenario failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn plan<'a>(gl: Option<&'a gpu::GpuProfile>, locale: Option<&'a str>) -> ScriptPlan<'a> {
        ScriptPlan {
            seed: 7,
            rtc: true,
            gl,
            media: true,
            perms: true,
            webdriver: true,
            locale,
            noise: true,
        }
    }

    // Every segment at once, GL spoof on (the software-GL / Xvfb default):
    // the script must run top to bottom and leave SharedWorker native — a
    // blob: wrapper broke module workers, cross-document sharing and
    // relative URLs inside the worker.
    #[test]
    fn assembled_page_script_runs_and_leaves_shared_worker_native() {
        // The production state when the plan carries a GL profile: `apply`
        // stores the decision before assembling, and the old wrapper was gated
        // on this flag — without it, re-adding that wrapper would pass here.
        // Nothing else in the lib tests reads it.
        GL_SPOOFED.store(true, Ordering::Relaxed);
        let profile = gpu::test_profile();
        let script = assemble_page_script(&plan(Some(&profile), Some("en-US")));
        run_scenario("page", &script);
    }

    #[test]
    fn gl_limits_never_exceed_the_backend() {
        // The audit's exact-value vectors only run on the captured i915
        // profile; everywhere else the mask reports `min(profile, backend)`
        // (#85 item 10, the glMaxTex DIVERGENT key).
        let profile = gpu::test_profile();
        let script = assemble_page_script(&plan(Some(&profile), None));
        run_scenario("gl-limits", &script);
    }

    #[test]
    fn locale_is_normalized_to_bcp47() {
        for (raw, want) in [
            ("en_US", "en-US"),
            ("pt_BR", "pt-BR"),
            ("en-US", "en-US"),
            ("de", "de"),
            ("zh-Hant-TW", "zh-Hant-TW"),
            ("es-419", "es-419"),
            ("zh_Hant_TW", "zh-Hant-TW"),
        ] {
            assert_eq!(normalize_locale(raw).as_deref(), Some(want), "{raw:?}");
        }
        for bad in [
            "",
            "en-US'",
            "en\\US",
            "en US",
            "en--US",
            "-en",
            "en-",
            "e",
            "123",
            "en-US.UTF-8",
            "en-toolongtag",
        ] {
            assert_eq!(normalize_locale(bad), None, "{bad:?} must be rejected");
        }
    }

    // `navigator.language` (page) and `WorkerNavigator.language` (workers)
    // must be BCP-47: page code like `new Intl.NumberFormat(navigator.language)`
    // throws RangeError on `en_US`.
    #[test]
    fn injected_locale_is_bcp47_in_page_and_worker_scripts() {
        let l = normalize_locale("en_US").expect("en_US is a usable locale");
        let page = assemble_page_script(&plan(None, Some(&l)));
        assert!(page.contains("var _lang='en-US'"), "page language");
        assert!(page.contains("['en-US','en']"), "page languages");
        let worker = build_worker_gl_spoof(&gpu::test_profile(), Some(&l));
        assert!(worker.contains("var _wl='en-US'"), "worker language");
        assert!(worker.contains("['en-US','en']"), "worker languages");
    }
}
