# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).


## [Unreleased]

## [4.11.0] - 2026-12-24

### Added
- Filter the page model by `:invalid`, `:required`, `:focused`, `:checked` or `:disabled`. Inspect failed constraints and field requirements without triggering validation events.
- Reuse one value from a saved JSON result in a plan, such as `{{fields#/matches/0/ref}}`. A missing or non-scalar value stops the step before it acts.

### Changed
- Read dense pages faster by skipping name lookups in offscreen tails, decoding captures directly and reusing the live capture within a combined open and read.
- Observe navigation and DOM changes together after input. Wake on request completion and page mutations while keeping the quiet checks.
- `see find` reports the total when more than 30 controls match. Disappearance checks report incomplete scans.

### Fixed
- Wait for deferred scripts and late data before reporting a page ready. Unfinished pages stay marked as settling. DOM and network waits can time out and take a recovery branch.
- Target exposed portions of partially covered controls with native mouse input. Hold Shift across consecutive shifted characters, type `Plus` correctly and reject invalid shortcuts before editing.
- Keep emoji intact at field preview boundaries and preserve refs when a fixed control follows offscreen duplicates.

## [4.10.1] - 2026-12-22

### Fixed

- Large Unicode file reads validate and count characters in parallel without splitting a character across pages. ASCII paging skips the extra scan, and invalid UTF-8 reports its byte offset.
- The Linux build cache no longer marks official binaries as modified. The npm guide explains when CLI commands share tabs on each platform.

## [4.10.0] - 2026-12-22

### Added

- Read saved results from the CLI or MCP without launching Chrome. Character paging counts Unicode characters. JSON paging keeps large numeric IDs intact.
- Use `save_as` to reuse a tab ID from `open-tab` or `switch-tab`. A loop picks up updated values on every iteration, and `eval` saves the full result even when the reply points to a file.
- Extract template rows from same-origin frames inside open shadow roots. Results flag incomplete scans and distinguish rendered text from explicit `raw` reads.

### Changed

- Large pages need fewer DOM scans to address controls, label fields and read long lists. Paging large JSON files keeps only the requested rows in memory.
- Unix CLI commands reuse the first daemon connection. A failed connection reports the error instead of silently launching a separate browser.
- Plans reject invalid nested steps before the first action. Saved values are limited to 8 MiB per plan and inserted values to 8 MiB per step.

### Fixed

- Typing, clearing and follow-up keys stop when focus moves to an unrelated editor. Selects, uploads and toggles report when navigation or removal prevents verification.
- Automatic receipts, nearby-control suggestions and page changes hide passwords. Explicit control reads still return live values.
- A closed tab can recover without closing the other tabs. Switching profiles takes priority, and stale refs cannot silently point at a control in a different tab.
- JavaScript that throws a syntax error after changing the page runs once. Conflicting reads fail before navigation or log clearing.
- Relative PDF paths follow the calling directory through the Unix daemon. File rotation preserves the current result and unfinished downloads.
- Browser attachment handles IPv6 loopback and stale port files. CLI help describes Windows session lifetime and image formats.

## [4.9.3] - 2026-12-19

### Fixed
- Chrome’s remote debugging switch now works with `rb mode attach` and `auto` when Chrome returns HTTP 404 for tab discovery. Click **Allow** in Chrome within 60 seconds. The CLI and MCP reuse that connection for tab operations and leave Chrome open on detach (#109, #111).
- `rb status` and `rb on` show the display setting and warn when `visible off` launches headless Chrome. Attach leaves the existing window alone. `help act` explains the difference between pointer input and a synthetic DOM click (#108).
- Flatpak Chromium can find its desktop file again. Bladebro keeps the sandbox’s search path while isolating desktop writes from temporary browser profiles (#107, #108).

## [4.9.2] - 2026-12-17

### Fixed
- **Consistent `state cookies` domain vs. URL filtering across CLI and MCP (#107)**:
  - Bare domains passed to `bladebro state cookies example.edu` (or MCP `state(op="cookies", url="example.edu")` / `domain="example.edu"`) now read the browser-wide cookie store and match the domain, its subdomains, and RFC 6265 wildcard parent cookies (`.example.edu` applies to `portal.example.edu`, while host-only `example.edu` does not).
  - Full URLs (`https://portal.example.edu/app`, `host/path`, `localhost:8080`) continue to query cookies sent to that exact URL.
- **Unambiguous browser context identity & live MCP clone refresh (#107)**:
  - MCP launch and drift-relaunch notes now report the exact resolved real-browser mode (`attach`, `profile`, or `clone` with short generation tag) instead of telling agents a disk clone is "the user's own browser", and explicitly state that disk-flushed logins carry over while memory-only session/SSO cookies from a running browser stay in RAM.
  - `bladebro rb refresh` now works cleanly while a live MCP session is open: it stops the CLI daemon, atomically replaces the clone template under the template lock with a new `.blade-import` generation, reports `generation` and `live_sessions_will_relaunch` (so running MCP sessions automatically relaunch onto the fresh clone on their next tool call while discarding stale sync-back), and keeps `rb forget` refusing while any clone session is live.
  - `bladebro rb status --json` now exposes `context` (`isolated_agent` | `existing_browser` | `separate_clone`), `clone_generation`, `clone_imported_at`, `live_clone_sessions`, and `daemon_running`.
- **SQLite WAL/SHM profile-copy safety & template locking (#107)**:
  - Profile cloning now skips volatile SQLite `-shm` shared-memory index files, copies main database files before `-wal`/`-journal` sidecars, includes `Cookies-wal` bytes in clone staleness detection, and serializes `SessionProfile::create_real()` against concurrent template imports under `.template.guard`.
- **Documentation & help clarity for `BLADE_IDLE_TIMEOUT` vs. MCP stdio lifetime (#103)**:
  - Clarified in `docs/configuration.md` and `bladebro help` that `BLADE_IDLE_TIMEOUT` shuts down only an eligible owned Chrome instance (relaunched on the next browser tool call), whereas the `bladebro mcp` stdio server remains alive until its client closes stdin (EOF).

### Dependencies
- Bumped `tokio` (`1.54.1` → `1.54.2`, #104), `serde` (`1.0.229` → `1.0.230`, #105), and `serde_json` (`1.0.154` → `1.0.157`, #106).

## [4.9.1] - 2026-12-03

### Fixed
- **Real-browser `clone` mode no longer overwrites installed web-app (PWA) launchers (#102)**:
  - Excluded Chromium's PWA registries and OS-integration state (`Web Applications`, `WebApps`, `PreferredApps`, alongside `Sync Data`) from profile cloning and session copies across Linux, macOS, and Windows — automatically sanitizing both fresh imports and pre-existing templates on the next session start.
  - Isolated `XDG_DATA_HOME` into a per-session `0700` `<user_data_dir>/.blade-xdg-data` directory on Linux for all non-user-root launches (`rb clone` and the agent lane, including Flatpak via `--env=XDG_DATA_HOME=...`), while preserving read access to user fonts (`fonts` symlink for fontconfig) and themes/icons (`XDG_DATA_DIRS`), and leaving `rb mode profile` untouched.
- **`act eval` explicit `return` statements**: scripts such as `return document.title` or `const x = 2; return x * 3;` now execute cleanly via a function-body fallback when `eval()` rejects top-level `return` at compile time (`Illegal return statement`) or when page CSP blocks `unsafe-eval`, with zero double execution on runtime errors.
- **`vision` element cropping**: fixed same-origin iframe coordinate offsets for `ref` crops, extended `selector` crops to traverse open shadow roots and same-origin iframes, surfaced invalid CSS selector syntax errors directly instead of reporting "not found", fixed negative-origin clip width/height clamping, and skipped unnecessary scroll jitter when the target is already in view.
- **`run` single-pass `{{var}}` interpolation**: replaced order-dependent multi-pass replacement with a single-pass scanner so a saved value containing `{{other}}` can never trigger second-order variable expansion.
- **`act uncheck` on checked radio buttons**: now refuses with a clear usage error before dispatching a wasted click (matching `act fill`).
- **`act drag` selector coordinates**: recomputes enclosing iframe offsets after scrolling, avoids scrolling already-visible targets, and refreshes `selector` source coordinates if scrolling `to_selector` moved the viewport.
- **Validation error wording**: removed duplicate `"integer"` wording in `click_count` and `quality` range error messages.

## [4.9.0] - 2026-11-29

### Added
- **Expanded `act` interaction surface (still 5 tools, within the schema token budget)**:
  - **Mouse modifiers, right/middle click, and double/triple click**: `act click` now supports `button` (`left`/`right`/`middle`), `double: true` / `click_count` (1–3), and `modifiers` (`Shift`/`Control`/`Alt`/`Meta`) on both ref/selector and coordinate clicks.
  - **Biometric drag-and-drop (`act drag`)**: drags from `ref`/`selector`/`label`/`text`/`x+y` to `to_ref`/`to_selector`/`to_label`/`to_text`/`to_x+to_y` using minimum-jerk pointer trajectories, resolving any visible DOM element (cards, `draggable` divs, dropzones, shadow roots, and same-origin iframes).
  - **Idempotent `act check` / `act uncheck`**: verifies live checkbox/radio/switch/label-proxy state and toggles only when needed (no accidental double-toggle).
  - **Append typing, special inputs, and full keyboard coverage**: `act type` adds `append: true`, fails fast on `readonly` controls, and drives `<input type="range|color|date|time|datetime-local|month|week">` directly; `act press` adds `F1`–`F12` and native macOS editing chords (`Meta+c`/`v`/`x`/`z`/`Shift+z`).
  - **Targeted & directional scrolling (`act scroll`)**: supports `direction` (`up`/`down`/`left`/`right`/`top`/`bottom`/`into-view`) and element targets (`ref`/`selector`/`label`/`text`).
  - **Multi-file & hidden-dropzone `act upload`**: supports `paths` arrays, `label` addressing, and hidden `<input type="file">` controls behind custom dropzones.
  - **Negative & transition wait conditions**: `act wait` / `run` add `text-gone`, `selector-gone`, `element-gone`, and `url-change`, plus a 1.5 s plateau fallback for `network-idle` on persistent WS/SSE pages.
  - **Top-level `await` in `act eval`**: async snippets (`const r = await fetch(...); return r.status;`) work directly with zero overhead on synchronous expressions and zero double-execution on runtime errors.
- **Cross-step `save_as` & `{{var}}` interpolation in `run`**: any `run` step can bind its output via `save_as` and interpolate `{{var}}` into later steps and branch actions, collapsing multi-turn fetch→act chains into one call.
- **Upgraded `vision` screenshots**: added `format` (`png`/`jpeg`/`webp`), `quality` (1–100), `full_page: true`, and single-element cropping (`ref`/`selector`), plus fresh ref recapture before painting `--marks` badges.
- **5 new stealth audit vectors (`108/108`)**: verifies polyfill function `.name` isolation, WebGL WebIDL string enum coercion, frozen `navigator.languages`, zero `HeadlessChrome` brands in `navigator.userAgentData`, and `MediaDeviceInfo` prototype integrity.

### Performance
- **Faster browser launch, navigation, settle, and interception**:
  - Overlapped `SessionProfile::create()` and `VirtualDisplay::start()` concurrently during launch, cached `find_chrome()` lookup results, and fixed `probe_gl_live` / `warm_gl_context` to exit immediately on clean empty GL returns instead of wasting up to 27 s per stage.
  - Added stealth-safe Chromium RAM/disk hygiene flags (`--no-default-browser-check`, `--disable-default-apps`, `--disable-domain-reliability`, `--disable-breakpad`, `--disable-component-update`) and disabled non-web-visible background subsystems (`OptimizationHints`, `OptimizationGuideModelDownloading`, `MediaRouter`, `DialMediaRouteProvider`, `InterestFeedContentSuggestions`) — verified `divergent: 0` on both `agent` and `real` differential oracle lanes.
  - Configured `Network.enable` with zero CDP body buffer caps (stopping multi-hundred-MB Chromium renderer RAM accumulation over long sessions), switched `CdpClient` event fan-out to `Arc<Value>` with zero-receiver short-circuit and pipe buffer shrinking, and deferred `DOM.enable` lazily until `upload` needs it.
  - Parallelized `Fetch.requestPaused` interception via `tokio::spawn` and filtered `Fetch.enable` patterns by `resourceType` when tracker blocking is off (zero CDP interception hops on scripts/XHR/HTML when blocking only images/fonts/media).
  - Replaced 25 ms settle polling with an event-driven debounced `MutationObserver` (light DOM + open shadow roots) and short-circuited `route.rs` once client-side content actually swaps while preserving 1050 ms unswapped patience for slow SPAs.
  - Accelerated `act batch` (`slim: true` skips redundant final recapture), `act collect` (adaptive settle instead of blind 1500 ms sleep), `find_by_text` / `find_by_selector` (iframe-piercing + visible-first fast path), `markdown.js` (zero-reflow `textContent` sizing + SVG skip), and real-browser profile copying (skipped 10 additional Chrome telemetry/ML/snapshot caches).

### Stealth
- **Deeper native parity & zero-leak hardening**:
  - Isolated every `_mkN` polyfill on a fresh native bound target (preventing `.name`/`.length` cross-mutation across polyfills), restricted `outerWidth` wrapping to `window === window.top`, froze `chrome.csi`/`loadTimes` `_t0` timestamps, guarded `Notification.permission` on opaque origins, added receiver brand checks, and froze + deduplicated `navigator.languages`.
  - Upgraded `userAgentData` brand masking to strip `HeadlessChrome` while preserving Chromium's GREASE brand order, and propagated live `AutoAttachConfig` updates (locale/timezone/UA) to auto-attached Workers and OOPIFs.
  - Hardened WebRTC (`rtc_patch.js`) to preserve `.local` mDNS candidates consistently in both events and SDP, filter `localDescription`/`currentLocalDescription`/`pendingLocalDescription` getters, sanitize `raddr`/`c=IN IP4` IPs, and delegate `onicecandidate` to native first; gave `MediaDeviceInfo` fakes real prototype chains; and hardened WebGL masks with `serde_json` string escaping, WebIDL single-coercion, and case-insensitive extension matching.
  - Upgraded biometrics to SplitMix64 PRNG, clamped log-normal keystroke delays, and minimum-jerk mouse curves; synced idle `hum.rs` cursor positions with real clicks/drags, stopped humming after 90 s idle, and moved the hum probe into an isolated world.

### Fixed
- **Dead-tab & protocol reliability**: unified `is_dead_tab_error()` recovery across MCP `serve`/`act`/`run`/`vision` and CLI daemon (setting restart notes and never replying to JSON-RPC notifications); added detached session tracking in `CdpClient` and root `(None, None)` WS event isolation; checked `Target.closeTarget` `success`; preserved knowledge/compress/downloads/block rules across `switch_tab`; fixed `wait + else` passing `in_flight` as an absence probe; fixed `eval` with `ref` bypassing popup detection; fixed `batch` `explicit_read` for `paginate`/`collect`/`download(body=true)`; and fixed CLI pre-validation before daemon/Chrome spawn, `state set-ls --key`, and dead-tab daemon recovery.
- **Strict input validation, extraction & artifact hygiene**: `state block` and `block=` now reject misspelled classes loudly (and accept `"all"`), exempt `/cdn-cgi/` challenge paths, and parse `?`/`#`/`user@`/IPv6 hosts accurately; `see scope=eN` self-heals retired refs; `see logs=network` offloads >30 entries; `read_artifact_items` supports `/data/items`, `/data/pages`, and single-array template objects; artifacts and downloads enforce total byte caps (256 MiB / 512 MiB) and 64 MiB chunk read ceilings; `act download` honors `timeout` on both fetch and `body: true` modes and deduplicates filenames; `act collect` honors `block`, `format="json"`, and nested scrollable containers; `act click` recovers from fixed/sticky navbars and shadow-pierces hit tests; and `JS_SELECTOR` / `format_element` surface current control values (masking passwords) and avoid duplicate `title:` delta lines.
- **Site adapters & parsers**: fixed stale SPA `<meta>` on YouTube watch pages, `decodeURIComponent` safety and `complete` off-by-one on GitHub, false `partial` on HN/Stack Exchange, scoped Reddit sort dropdown queries, `sponsored` counts on Google/DDG, timer leaks in Reddit/X fetch helpers, HTTP 429/403 propagation in Reddit search, non-ASCII date slicing and `#fragment` focal IDs on X, and promoted-tweet filtering in `dom_collect.js`.
- **Profiles, real-browser, security & updater**: quarantined corrupt `logins.json` and filtered expired cookies; prevented flat-root `rb profile <abs>` from walking up into `~/.config`; fell back to live owner `--remote-debugging-port` when `DevToolsActivePort` is stale; made `dir_stats` and `doctor` recursive directory sizing symlink-safe; wrote `.blade-owner` before profile copy, added bounded lock retry + leak-free cleanup in `sync_back_impl`, and unlinked stale X11 Unix sockets on teardown/reap; fixed segment-boundary `/etc` upload path guards (`/etcetera` allowed); prevented failed `audit` runs from overwriting `audit-stamp.json`; eliminated rollback TOCTOU and full-binary RAM reads via single-fd `O_NOFOLLOW` + `fstat` verification and atomic backup staging; added 5xx/429 retries on `.sha256` fetches; and implemented SemVer pre-release ordering (`4.9.0-rc.2 > 4.9.0-rc.1`).

## [4.8.4] - 2026-11-24

### Fixed
- **Windows antivirus false-positive mitigation (#99)**: switched the published `windows-x64` release artifact in `.github/workflows/release.yml` from Linux MinGW/Zig cross-compilation (`x86_64-pc-windows-gnu`) to a native `windows-latest` MSVC build (`x86_64-pc-windows-msvc` with static CRT), embedded standard Win32 PE `VS_VERSION_INFO` metadata and an `asInvoker` application manifest via `build.rs` (verified in `gate.yml` and `release.yml`), and removed unnecessary `Login Data` / `Login Data For Account` / `Secure Preferences` password-vault references from real-browser clone freshness checks and copy diagnostics.
- **`BLADE_NO_ACTIVATE=1` and macOS tab-path window raising (#100)**: routed `switch_tab` (`state switch-tab`, `state open-tab`, `state close-tab` auto-switch) and popup-click opener re-activation through `activate_if_needed()` instead of unconditional `Page.bringToFront`; passed `background: true` to `Target.createTarget` when `BLADE_NO_ACTIVATE=1` and disclosed suppressed focus in tab verdicts; added `BLADE_NO_ACTIVATE` to `DAEMON_SCOPED_ENV` so CLI daemons refuse silent setting drift; documented behavior in `docs/configuration.md` and `bladebro help`; and added mock-CDP regression tests.
- **Launch, action, cookie, and CLI daemon reliability**: `LaunchGuard::drop` now calls `discard_unstarted()` instead of syncing a crashed/failed startup over the seasoned template; `sub_fires` recovers from `RecvError::Lagged` instead of triggering false dialog or navigation waits on `act click`; `Action::Click` and `handle_template_extract` now run the SPA `route.settle` guard before capturing; Reddit collapsed-composer `act type` updates `sig_frame` before post-settle `finalize_edit`; `Page::attach` fetches `Page.getFrameTree` before spawning background tasks and eliminates unchecked `Instant::now() - Duration` panics (also fixed in `ui/anim.rs`) while pruning stale `pending` network entries; `trusted_select_all` sends `Meta+A` + `selectAll` on macOS; `SetCookie` and `DeleteCookies` readback compare cookie domains case-insensitively; and CLI daemon dispatch wraps tool calls in `catch_unwind` so a handler panic never skips Chrome shutdown or login snapshots.

### Performance
- **Faster cold start, CDP I/O, perception, and session restore**: cached a shared `reqwest::Client` in `cdp::discovery` instead of rebuilding a rustls/Hyper client on every 50 ms launch poll and click; eliminated full-frame `String` copies in WebSocket and pipe CDP readers (with `Acquire`/`Release` closure ordering inside the pending lock); pipelined `Page`/`Network`/`DOM` domain enables concurrently in `Page::attach`; moved Linux `font_audit` (`fc-list`) off the synchronous launch path; fixed `spawn_session_chrome` to stop polling `set_work_area` after WM readiness instead of spinning up to 3 s; stamped launch-time GL checks to skip a redundant first-call WebGL re-probe and break immediately on closed transports; skipped spurious `wait_for_settle` round-trips when `Action::Wait` sets `settle_ms == 0` (including `network-idle`); removed full DOM `Value` cloning in `perception::capture` and O(n²) landmark scans in `LivePageModel`; and batched `localStorage` writes with O(N) cookie readback indexing in `restore_session`.

### Changed
- Updated `url` (`2.5.8` → `2.5.9`, #98) and `form_urlencoded` (`1.2.2` → `1.2.3`), and removed the unused `anyhow` dependency from `Cargo.toml`.

## [4.8.3] - 2026-11-21

### Changed
- **Zero-`.json` Reddit adapter for threads and search**: completely removed Reddit `.json` API endpoints (`/comments/...json`, `/api/info.json`, `/search.json`) and the `loid` reload loop that triggered HTTP 403 network-security walls and `CDP error (-32000) Inspected target navigated or closed`. Post and comment extraction now reads `<shreddit-post>`, `<shreddit-comment>`, and `old.reddit.com` trees directly from the live DOM, then sequentially expands `<faceplate-partial src="/svc/shreddit/more-comments/...">` ("View more comments" / "N more replies") and deep `div.fold-more` (`?force-legacy-sct=1`) / `.deepthread` continuation links one request at a time with polite jitter and in-browser `DOMParser` parsing — never firing parallel bursts, never navigating the tab away, and preserving full DFS depth, `op`, and detached single-comment permalink roots. Search pages extract Shreddit SDUI (`search-post-unit`) and `old.reddit.com` results directly from the DOM and follow `/svc/shreddit/search` HTML partials sequentially.

### Fixed
- **Mid-redirect `CDP error (-32000) Inspected target navigated or closed` recovery**: `CdpSession::eval_isolated_with_timeout` now backs off briefly across up to 3 stale-context retries, and `run_auto_extract` waits for load/route settle and retries once when a short-URL redirect (such as `/r/<sub>/comments/<id>/` → canonical slug) lands mid-evaluation.
- **HTTP 429 (`Retry-After`) propagation across Reddit expansion, same-URL redirects, and reloads**: Reddit HTML partial sweeps stop immediately on HTTP 429 or security walls without hammering, preserve all collected comments, and report exact `HTTP 429` + `Retry-After` headers and remaining unexpanded reply counts; `navigate` and `act reload` now also surface `http:` 4xx/5xx notices even when the final URL matches the previous page (`delta.navigated == false`).
- **Reddit DOM & Markdown extraction bugs**: scoped `[slot="comment"]`, `faceplate-timeago`, and `time` lookups to each owning `<shreddit-comment>` so deleted parents never steal child comment text; fixed `u/[deleted]` double-prefixing, `null !== ''` `NaN` score/depth coercion, and promoted-post filtering in `reddit.js`/`auto_extract.js`; and fixed `markdown.js` to match `reddit.com` hostnames strictly, read post author from `shreddit-post` instead of the navbar user link, and skip `shreddit-ad-post` / `shreddit-comments-page-ad` blocks.

## [4.8.2] - 2026-11-20

### Added
- **Muted-by-default browser audio with opt-in `bladebro audio [on|off|status]`**: both the isolated agent browser and owned real-browser launches now pass `--mute-audio` by default so background YouTube/video/media playback never plays unexpected sound without a pause button (zero Blink/WebAudio fingerprint impact, verified `103/103` audit and `0 divergent` on both oracle lanes). Users opt in via `bladebro audio on` (persisted in `audio.json`), `bladebro rb audio on|off`, or `BLADE_AUDIO=1|0`; toggling restarts the CLI daemon and drifts long-lived MCP sessions cleanly without touching externally attached browsers.
- **Expanded Chromium-family discovery for the real-browser lane**: added first-class support for Google Chrome Beta/Canary, Ungoogled Chromium, Arc, Thorium, and Opera GX alongside Chromium, Chrome, Brave, Helium, Edge, Vivaldi, and Opera; added Linux `PATH` search for all browsers, Linux Flatpak export discovery and sandboxed `flatpak run` launches on the real lane, flat-root profile handling for Opera/Opera GX, portable/AppImage `--binary`-only resolution when no system browser is installed, and automatic fixed-port `--remote-debugging-port=<N>` attach discovery on Linux.

### Fixed
- **Automatic real-browser clone freshness synchronization**: `rb on` and real-lane clone launches now compare nanosecond mtime and cookie DB size stamps across `Local State`, `Cookies`/`Network/Cookies`, `Preferences`, `Login Data`, and `Local/Session Storage` against `profile-source.json`, automatically refreshing stale clones whenever you log into a site in your real browser instead of launching a logged-out copy. Running MCP and daemon sessions now hash the clone `.blade-import` generation in `launch_fingerprint()` so refreshed clones trigger an automatic relaunch on the next tool call.
- **Locked-cookie diagnostics & crash-bubble prevention**: clone imports now detect and warn loudly (in CLI output and one-shot MCP advisories) if a running browser locks critical auth files (`Cookies`, `Local State`, `Preferences`), skip modern Chromium `Sessions`/`Sessions_Encrypted` tab-restore directories, and sanitize cloned `Preferences` (`exit_type: "Normal"`, `exited_cleanly: true`) so importing an open browser never triggers the "Restore pages?" crash bubble.
- **Real-lane reliability, zero-patch isolation, and lifecycle fixes**: guarded `stealth::full_script()` / `has_full_script()` so an agent→real mid-session switch never leaks agent OOPIF stealth scripts into the real browser; added periodic exited-browser reaping in MCP and CLI daemon loops (eliminating `<defunct>` Chromium zombies and stuck `sess-<pid>` locks after closing a visible RB window); added `ProfileDropGuard` + bounded startup stderr capture + Flatpak helper cleanup to `Browser::launch_real`; added loopback reachability checks (`devtools_port_live`) and IPv6 `/proc/net/tcp6` ownership checks; prioritized real web tabs over `devtools://` and `chrome-extension://` targets in `first_page_target`; included the config path in `realbrowser::config()`'s cache key; updated `launched` fingerprints after `BladeError::Closed` reconnects; and included `Cookies`/`History` recency + `Local State` active profile hints in profile selection.

### Performance
- **~5–10× faster real-browser clone imports, launches, and sync-backs**: excluded large, auto-regenerated Chromium component/ML/telemetry caches (`component_crx_cache`, `WasmTtsEngine`, `Safe Browsing`, `BrowserMetrics`, `OnDeviceHeadSuggestModel`, `CertificateRevocation`, `GPUPersistentCache`, `Media Cache`, `CacheStorage`, `ScriptCache`, etc.) from profile copies while keeping all user cookies, storage, history, logins, extensions, and `WidevineCdm` intact.

## [4.8.1] - 2026-11-20

### Added
- **Noir Syndicate ("Mafia Don") CLI visual overhaul**: modularized terminal UI (`src/ui/{palette,anim,render}.rs`) with TrueColor → 256-color → 16-color → plain auto-negotiation, responsive box-framed mastheads with gold-shimmer reveal, animated diamond spinners with RAII cursor restoration, 8× sub-block gold-to-crimson gradient download progress bars with smoothed throughput and ETA, grouped dossier layouts, word-wrapped cards, and Windows `ENABLE_VIRTUAL_TERMINAL_PROCESSING` support across `-u`/`update`, `--rollback`, `doctor`, `-v`/`--version`, `audit`, `rb`, `hermes`, and `help` while keeping pipes, `--json`, `NO_COLOR`, and `BLADE_PLAIN=1` byte-clean.

### Fixed
- **Updater & rollback reliability across Linux, macOS, and Windows**: pre-flight install-directory writability check now fails immediately before downloading; live disk-space verification runs from response `Content-Length` headers via native OS APIs (`statvfs` on Unix, `GetDiskFreeSpaceExW` on Windows, eliminating permanent Windows `doctor` warnings); HTTP `416 Range Not Satisfiable` truncates stale partials and recovers cleanly; permanent 4xx errors fail fast with automatic fallback to legacy asset names on 404; Windows self-updates save the backup before moving the running executable, use retry-guarded atomic rename for AV scanners, and sweep leftover `*.exe.old` files; Unix rollbacks stage and smoke-test (`--version`) into a unique temp file before an atomic `rename` (eliminating the missing-binary window and `ETXTBSY`); both self-update and rollback gracefully stop any stale running CLI daemon.
- **Cross-platform install-channel detection & npm launcher resilience**: normalized Windows backslashes and detected `npm`, `pnpm`, `bun`, `yarn`, `Homebrew`, `Cargo`, `source`, and standalone installs accurately so `-v`, `doctor`, and `-u` print the exact upgrade command; `npm/bladebro/binary.cjs` auto-repairs stripped Unix `+x` bits on optional-dependency binaries; `npm/bladebro/bin.js` adds actionable `ENOEXEC`/`EACCES` diagnostics and TTY-gated error formatting on `stderr`.
- **Pi extension (`pi-extension.ts`) & Hermes CLI (`bladebro hermes`) fixes**: replaced bare global `require` in `pi-extension.ts` with a `createRequire(import.meta.url)` fallback so the extension loads cleanly under both jiti CJS and native Node/Bun ESM, verified executable files and Windows `.exe` fallback, added `/mcp` server description, updated `docs/setup.md` tool names (`mcp__bladebro__*`), and hardened `bladebro hermes` with Windows `.cmd` fallback and fresh-config `agent` defaults.

### Performance
- **Faster `bladebro doctor`, `-v`, and `-u`**: shared pooled HTTP clients (`tcp_nodelay`, 45s idle read timeout, `HEAD` release-tag probes); `bladebro doctor` runs Chrome `--version` and one shared release check in parallel with zero-subprocess Xvfb and disk-space lookups (~2× faster); `bladebro -u` fetches the `.sha256` sidecar concurrently with the binary download and computes SHA-256 in a single streaming pass on clean HTTP 200 transfers.

## [4.8.0] - 2026-11-20

### Added
- **Compounding site-chrome folding (zero-staleness)**: links repeating identically across 2+ distinct paths on a domain are learned in the knowledge base and auto-folded into one compact line (`site-chrome ▸ N repeated site links folded`) on default views, reclaiming token budget for page-specific controls without hiding anything from `filter=`, `find=`, or live refs. Any link whose text or destination changes unfolds immediately, and vanished chrome entries evict automatically.
- **Cross-session persistent HTTP disk-cache slots**: owned seasoned agent-lane sessions acquire an exclusive OS-locked RFC-9111 HTTP cache slot (`--disk-cache-dir`, 100 MiB cap, up to 4 concurrent slots), reusing immutable JS/CSS/font bundles across restarts while dynamic HTML/API documents still honor `Cache-Control`/`ETag` with zero staleness.
- **Self-learning host GL stage, chirpy-network settle, and bidirectional bot-risk pacing**: remembers the working WebGL stage per Chrome binary and display mode (re-probing on binary upgrade or 7-day software TTL), learns persistent-connection domains to tighten idle network-drain grace without cutting short active fetches, scales pacing patience on high-risk anti-bot domains while gradually recovering after sustained clean visits, and surfaces knowledge + cache health in `bladebro doctor`.
- **Overhauled `extract=auto` adapter engine & 10 new top site adapters**: modularized per-site JS adapters (`src/adapters/js/`), added adapters for Stack Exchange, Wikipedia, Amazon (search + product), arXiv, PyPI, npm, crates.io, Google/DuckDuckGo/Bing search, and JSON-LD structured-data fallback, and hardened existing Reddit, X, GitHub, HN, and YouTube adapters.
- **Inline small `act download body:true` payloads**: UTF-8 text/JSON/XML/CSV/YAML downloads ≤ 8 KiB now include `body` inline alongside `path`, removing an extra `see artifact=` round-trip.

### Fixed
- **Stale refs never silently rebind across navigation**: monotonic session refs are retired on real page navigations (path/query/hash-route) and error loudly with `StaleRef` naming the old element and URLs instead of acting on a different item; pure in-page `#anchor` jumps keep live refs intact.
- **`see mode=content` on `<article>`-based grids**: catalog/product grids using multiple `<article>` cards (e.g. e-commerce listings) now render all cards instead of collapsing to the first `<article>`.
- **Truthful `act paginate` and `act collect` terminal states**: `paginate` only sets `complete: true` when pagination advanced past page 1 and the next control disappeared/disabled (a broken page-1 selector returns `complete: false`), and `collect` detects live pagination controls instead of falsely reporting `"feed exhausted"`.
- **Per-domain `block_config` scoping and fused single-round-trip consent**: auto-applied domain block rules revert cleanly to `none` when leaving for a domain without one (stopping cross-domain leakage), cleared configs store `None` for proper pruning, consent fast-path + fallback fuse into one CDP evaluate with working confidence downgrade on stale selectors, and 8 additional major CMPs are supported.
- **Card control context, `act` validation, and `act fill` clarity**: repeated card controls inside un-IDed `<article>`/`<li>`/`<tr>` cards include their heading title in `ctx`, `act` rejects ignored `filter`/`scope` args loudly, `fill` accepts bare CSS selectors in `submit` without requiring `selector=`, and partial `fill` failures disclose which fields were already written.

### Performance
- **Faster attach, settle, and domain profile lookup**: skipped redundant consent/block probes on `about:blank` attaches, eliminated false post-drain `re_settle` round-trips when zero requests completed during idle persistent connections, tightened settle observer polling to 25 ms, and mtime-cached `profiles.json`.

## [4.7.0] - 2026-11-20

### Added
- **Exact HTTP status codes on navigation errors and 4xx/5xx pages** (#97): empty-body HTTP failures (`net::ERR_HTTP_RESPONSE_CODE_FAILURE`) now report the exact status code, reason phrase (including HTTP/2+3 fallback when `statusText` is empty), `Retry-After` header when present, and actionable guidance (e.g. `HTTP 429 Too Many Requests (retry-after: 45s) — rate limited; wait/back off before retrying`). Landed 4xx/5xx pages with a body surface an `http:` notice automatically.
- **One-call open + read/extract in MCP `see`**: `see` now exposes `url` and `block` in its MCP schema (and `--block` on CLI `see`), cutting read-only navigate-and-read workflows from two tool calls to one.
- **Structured JSON output for `see logs=network`, `see logs=console`, and `see find`**: `format="json"` now returns parseable JSON (offloaded past 12 KB) for all three log kinds and element search, alongside `extract`, `artifact`, and `changes`.
- **Upgraded `act fill` addressing**: per-field `nth` and `role` disambiguate repeated form labels without dropping out of `fill`, and `submit` accepts `selector=`/`ref=`/`text=`/`label=` prefixes.
- **Overhauled MCP tool definitions, server instructions, and CLI help**: reorganized all five tool descriptions, server `INSTRUCTIONS`, and `help --json` within the existing context-token budget so agents master round-trip collapsing, addressing, and error contracts on turn one.

### Fixed
- **Live-DOM ambiguity recovery**: Phase 3 live-DOM ties in text/label addressing now return the full list of adopted candidate refs (`ref role "name" [ctx]`), eliminating the extra `see` call previously forced after dynamic renders.
- **Truthful restart notes on navigating calls**: when Chrome reconnects before a call that itself navigates (`act navigate`, `act` with `url=`, `see` with `url=`), the note no longer falsely claims the page is reset to `about:blank`.
- **CLI `--format json` and error parity**: CLI notices (dialogs, consent, `http:` status) now wrap JSON outputs as `{data,note}` instead of appending raw text, and CLI errors attach `--- current page state ---` and drain ambient notices like MCP.
- **`act press` window focus**: targeted `press` now uses `activate_if_needed()` so `BLADE_NO_ACTIVATE=1` and no-window-raise behavior hold consistently.
- **CLI parser & help parity**: added `--slim` to CLI `state` tab ops, `--block` to CLI `see`, `xhr` to `help see --json`, `selector`/`network` to `act wait` usage hints, and explicit target rejection for non-ref `act upload` positionals.

### Stealth
- **Isolated-world perception and mutation watcher**: DOM capture, load/settle waits, block detection, and the post-action mutation watcher now run in a cached CDP isolated world, eliminating `window[Symbol.for('m')]`/`window[Symbol.for('n')]` and `MutationObserver` leaks from main-world `window` on both the agent and real-browser lanes.

### Performance
- **Faster quiet navigations and `url=` batch/run read steps**: skipped the redundant post-drain `re_settle` when no network requests were in flight during settle (~120–160 ms saved per quiet navigation) and removed the duplicate 1.2 s settle wait after `page.navigate` in `act batch` and `run` `see`/`extract` steps.

## [4.6.10] - 2026-11-19

### Added
- `see logs=xhr` reports the deduplicated XHR/fetch API ring: method, status (or `PENDING`/the error), the full URL with its query and GraphQL variables intact, and the request's header *names* only — failures first, `format=json` for rows, `clear=true` to reset, and an artifact offload past 30 endpoints. Header values (`Authorization`, CSRF tokens) never leave the page.

### Fixed
- Body downloads (`body: true`) go direct when `BLADE_PROXY` is unset: an ambient `HTTP_PROXY`/`ALL_PROXY` no longer carries the request, and proxy scheme detection is case-insensitive (`SOCKS5:`, `QUIC:` are refused with the credential redacted).
- `act download` validates the URL before any work: `javascript:`, `chrome:`, `devtools:`, `about:` and other unfetchable schemes are refused up front, a bare host gets its scheme, and a relative path resolves against the current page for the tab fallback while the in-page fetch keeps the page's own spelling.
- A real-browser profile lock held by a sandbox pid (Flatpak's `steamdeck-2` colliding with host `[kthreadd]`, pid 1, a recycled pid) no longer reports the profile as in use: the lock must name a live Chromium process, a live host browser holding files inside the profile root, or a live `SingletonSocket`.
- A CDP child session ends when Chrome detaches its target: `wait_for` returns `Closed` immediately instead of waiting out its deadline, so a closed tab or worker cannot stall the pipe lane.

### Stealth
- The console ring buffer lives only inside the injection closure — no window property, no window symbol (`Object.getOwnPropertySymbols(window)` is empty and `Symbol.for('q')` is gone) — read and cleared through a per-process secret `console.debug` receiver token; an ordinary `console.debug` call, foreign receiver included, logs normally and never returns it.
- WebGL `getParameter` passes a native `null` straight through, so a lost context and extension-gated enums (`MAX_SAMPLES` on WebGL1, `UNMASKED_VENDOR_WEBGL`/`UNMASKED_RENDERER_WEBGL` before `WEBGL_debug_renderer_info`) answer exactly as stock instead of a fabricated cap; the differential oracle keys `winSyms`, `gl1UnenabledRenderer` and `gl1MaxSamples` to hold that line.
- Xvfb runs at 96 DPI so Chromium derives `devicePixelRatio` 1 and a CSS screen that matches display pixels, instead of the 67/64 ratio its 100 DPI default produced (`innerWidth` above `screen.width`, `outerWidth` off by 25 px).

### Build
- The differential oracle resolves the stock baseline to a real browser binary and falls back candidate by candidate, so a distro's `/usr/bin/chromium` snap stub can no longer fail the nightly probe before Chrome starts; a launch failure quotes Chrome's own stderr instead of only "did not come up".
- `actions/download-artifact` v7 → v8.

## [4.6.9] - 2026-11-13

### Added
- `act upload` verifies delivery in the page — file count, name, size and the first byte — instead of trusting `DOM.setFileInputFiles`, and reports `not delivered: …` when the page cannot use the file. Under a Flatpak browser the file is copied into a per-process staging directory shared with the sandbox; native browsers still get the original path.
- `BLADE_NO_ACTIVATE=1` never calls `Page.bringToFront`: clicks, navigation and vision act on the page without raising the browser window.

### Fixed
- macOS (and every OS): a click or navigation raised the browser window above whatever the person was working in. `Page.bringToFront` now runs only when the target is not already its window's active tab — a background tab still gets activated, so input after a foreground popup keeps landing (#89).
- Stealth-injection page breakage: shared workers stay native (module workers, cross-tab sharing and relative `importScripts` work again; the mask does not reach SharedWorker globals, a documented gap), the RTC listener wrapper dedupes and removes like native, the SDP filter drops whole candidate lines, `addIceCandidate` stays native, `BLADE_LOCALE=en_US` is normalized to `en-US` in the page, workers, CDP override and per-domain profiles, `BLADE_NOISE` no longer locks a canvas to 2D or drifts audio samples, and the console capture no longer runs page getters or `toJSON` and is bounded.
- The WebGL mask never reports a limit above what the backend can serve: MAX_TEXTURE_SIZE, renderbuffer/cube size, combined texture units, MAX_SAMPLES, viewport dims and the point/line ranges are capped at the native answer, so a page sizing a buffer from the mask gets no GL error and the differential oracle's `glMaxTex` key matches stock on software hosts.
- Xvfb and its window manager run in their own process group with a parent-death signal: Ctrl-C to a one-shot run no longer takes the display away while Chrome is closing (the graceful close that flushes storage now happens), and a SIGKILL to bladebro alone takes the display and the browser down instead of orphaning them.
- Linux discovery prefers a native Chrome/Chromium over a snap-confined one, which cannot read the hidden data root.
- Amazon's consent banner: `#sp-cc-rejectall-link` is on the reject ladder, so the pre-seeded selector is actually replayed (and the cold ladder can reject it too).
- An upload source is refused when its spelling names a system directory even if it resolves outside (NixOS `/etc` symlinks into `/nix/store`).
- `bladebro doctor` checks the window manager the virtual display needs: Xvfb without `xfwm4` runs headful with no decorations (`outerWidth == innerWidth`, `availHeight == height`) and is now reported with the install hint, instead of only the audit catching it.

### Changed
- `bladebro audit` documentation and gates treat the suite's own, host-dependent total as the bar instead of a fixed 111.

### Build
- The release pipeline is tag-driven and runs in CI: `scripts/release-prep.sh X.Y.Z --push` writes versions, promotes this file and tags in under a second, then `release.yml` runs the gate and builds all five artifacts on native runners in parallel, publishes the 20 assets, the six npm packages (platforms before the launcher) and Latest last. `release.sh` is gone, the toolchain is pinned by `rust-toolchain.toml` so local and CI lint with the same compiler, and the browser instruments run in `probes.yml` (nightly, tag, manual) instead of inside every build.
- `scripts/publish-npm.sh` failure messages print `npm view` instead of running it.
- CI installs Chrome through a `signed-by` keyring: `apt-key` is gone on Ubuntu 25.04+ runners.
- The display-readiness test's fake X server is a `sh` script (no python3 start latency).

## [4.6.8] - 2026-11-06

### Added
- Flatpak Chromium-family browsers are discovered on Linux when no native install exists (SteamOS, Bazzite, Silverblue): six known app ids, the user installation before the system one, and a not-found error plus `doctor` hint naming `flatpak install flathub org.chromium.Chromium`. The agent lane launches the export through `flatpak run` with the session profile and the downloads dir shared into the sandbox, owns the browser across the sandbox pid, and stops leftover profile processes on teardown.

### Fixed
- Refs follow a re-render only onto the same element: the fingerprint rebind requires a unique fingerprint on both sides and the same role and name, and a healed ref never leaves two live refs on one element.
- Session save and load count and skip expired and partitioned (CHIPS) cookies instead of failing; one saved login cookie Chrome rejects no longer blocks every later launch; `del-cookie` reads the store back, `state cookies --domain` applies its filter, and the login snapshot keeps real sites whose host starts with `chrome`.
- The knowledge store deletes evicted domains and rewrites only changed ones; artifact names are claimed with `create_new`, so a reused pid never overwrites an earlier session's file.
- The CDP transport keeps identity fields when it shrinks oversized events, accepts 64 MiB WebSocket messages, closes the event bus when the browser dies, and subscribes auto-attach before enabling it, so an auto-attached worker keeps the page's locale.
- X and Reddit `extract=auto` report what they cut: a cap, a collapsed or hidden section, an unsignalled end or a failed later page produce `complete:false` with a note. X follows replaced and item-wrapped cursors, keeps the pinned post and whole retweet text; Reddit resolves stubs inside recovered subtrees and matches a rate limit by status, not by path text.
- Pages with an SVG link capture again; inline SVG style and title text stay out of reads; a capture the page never answered reads as unverified instead of a navigation to a blank page; a `/p/` URL needs a cart signal to read as a product; `…(N more)` counts elements, not output lines.
- The CLI never declares a live daemon dead from its reply text, never re-runs a command the daemon already received, refuses a command whose lane or browser settings differ from the running daemon's, and rejects a request over 8 MiB with a reason before sending it.
- `act dialog` parses instead of panicking; `act paginate` accepts `--extract` and `--limit`; `<cmd> --help` shows that command's help; errors before dispatch keep the single-object `--json` contract; an oversized `vision` capture reports its `image_path`; terminal styling is decided by each stream's own TTY.
- The orphan reaper recognizes Chromium's argv (NUL-separated or rewritten to spaces), finds an orphan through its exact `--user-data-dir`, and never syncs or deletes a profile a process still holds; a marker naming a reused pid no longer wedges the template lock; a crashed session wearing this process's pid is rescued rather than overwritten; `doctor` reports exactly what the reaper does.
- A navigation that lands on Chrome's own error page is an error, not `navigated → chrome-error://chromewebdata/`; a bare host whose query carries a URL gets its scheme; query values are compared decoded; an iframe's `pushState` no longer arms the route guard; per-domain timezone and locale revert on domains that do not set them; a failed action clears the busy flag so the idle hum resumes.
- Tracker blocking never fails the page's own top-level navigation; block state reports what interception is really doing after a failed toggle; host-level entries such as `ads.twitter.com` match; a bare Cloudflare Turnstile widget is detected as a wall.
- Input and click actions land on the addressed element or refuse: type and clear adopt only the target's own editor and refuse a disabled or unfocused target, clicks reach the control itself instead of a nested one, offscreen targets scroll into view and click as trusted input, `select` refuses a disabled control and reads the choice back, hover reports a miss instead of a success, scroll reports both axes, Shift chords send the shifted glyph, and value readback compares whitespace exactly.
- `bladebro mcp` and the daemon never lose a termination signal while busy: the in-flight call is cancelled with an explicit unknown outcome, a gone client tears down instead of erroring out, the post-crash and dead-tab retries contain a panic, and the idle-restart note appears only when the idle timer closed Chrome. `bladebro stop` stops a busy daemon.
- MCP parameters are honoured or rejected before any effect: a `while` without an exit test, `upload label=`, `see extract=` combined with a read that drops it, and `act collect max` now match their documentation; ref eval survives `{candidate}` inside a page name and awaits a returned Promise; auto-extract counters describe the returned items; `see url=` navigates before reading; vision runtime errors return a tool error with page state.
- `bladebro audit` fails closed when the vector suite never reports a score, and runs from npm and release installs from a built-in copy of the suite; the updater accepts only real `/releases/tag/<version>` redirects and removes its temp files on every exit path.
- Real-browser clones track the selected profile: a profile selected in another user-data root is re-imported, an older session never overwrites a refreshed clone, deep profile trees copy past six levels with the cut reported, and a symlinked browser binary keeps the name it was found by.
- Discovery reaches the DevTools endpoint directly instead of through `HTTP_PROXY`/`ALL_PROXY`; a `BLADE_PROXY` carrying embedded credentials is refused with the value redacted instead of reaching Chrome's argv; every failed launch attempt stops its process tree and profile; `BLADE_CHROME_FLAGS` splits shell-style and merges its feature lists with the built-ins; an in-process command closes the owned browser on Ctrl-C or SIGTERM and then dies of the signal.
- The learned consent-selector fast path is valid JavaScript again and replays only under the policy that learned it, so an Accept selector can never be clicked under the default reject policy.
- The npm launcher reports a binary's signal death as `128+N` instead of exit 0, and forwards SIGTERM/SIGINT/SIGHUP to the binary and waits for its shutdown.

## [4.6.7] - 2026-11-05

### Added
- Agent control inspection: `act read format=json` returns live field values, checked/indeterminate and ARIA state, and select choices with selection/disabled state. Text reads use current textarea values. Large reads offload complete JSON; option lists disclose their 80-choice bound.
- Native selects accept their displayed option labels even when those labels differ from inner text. Inspection reports disabled state inherited from a fieldset.
- Optional `run format=json` reports completion, stopped step, per-step status and retained observations with recovery context. Nested observations remain text; individual read formats are explicit. Invalid formats fail before any effect.

### Fixed
- Browser startup errors retain the negotiated MCP result dialect and stay silent for notifications. New-protocol clients receive the actual startup failure instead of a missing-`resultType` protocol error; guidance confirms the tool was not dispatched.
- Keep humanized pointer endpoints and tremors inside addressed controls, retaining fractional hitboxes. Unbounded click offsets could miss small checkboxes; input is still dispatched once without replay.
- Run the native macOS CI job on the arm64 `macos-26` pool, and partition compiled build caches by CPU architecture. On the `macos-26-intel` image headful Chrome's main thread wedges in a synchronous IconServices XPC call, timing out `Input.*` for minutes, while the identical suite passes on arm64. darwin-x64 stays cross-built and architecture-checked, and both Mac distribution targets remain required.
- Owned Chrome shutdown requests a confirmed-owned browser's graceful close before bounded process-tree cleanup, preserving localStorage across stop/MCP EOF while retaining forked-launcher cleanup.
- Validate malformed calls and complete static plans before Chrome launch, navigation or input. Required fields, types, chords, waits, timeouts and plan bounds fail with actionable guidance.
- Preserve run/batch reads, cookie/storage values and valid JSON when notices occur; honor nested optional failures and conditional navigation, and stop enclosing runs after failed batches.
- Screenshot marks cannot remove page-owned elements. Log read-and-clear calls are never automatically replayed after disconnect.
- Tool definitions expose supported inputs and current recovery contracts; npm Linux loader failures explain glibc requirements and source-build recovery.

## [4.6.6] - 2026-10-28

### Fixed
- Owned browser launches accept a debug endpoint held by a forked child of the spawned launcher (Helium AppImage/AppRun, shell wrappers), while listeners from other process trees are still refused. Shutdown and launch-failure cleanup signal the browser's process group, so `stop` reaps the forked browser instead of leaving it running.

### Changed
- Update rustls-webpki to 0.103.16 and webpki-roots to 1.0.11 for RUSTSEC-2026-0381/0382; no advisory exceptions added.

## [4.6.5] - 2026-10-19

### Fixed
- Optional notification permission masking keeps `permissions.query` native: descriptor getters run once, native promises/errors retain their timing, and existing `PermissionStatus` objects track real permission changes without stale own properties. Invalid media-device receivers retain the native rejected promise and microtask order.
- Visible selector waits include the document root, including same-origin frame roots, so readiness classes/attributes on `<html>` can satisfy waits while hidden frames still cannot.
- Form fill rejects text/option values on checkboxes, radios and switches instead of silently ignoring the value and toggling. Use `check:true/false` for explicit state, or omit values to toggle. Batch/run share the same refusal and readback behavior.

### Verification
- Native API behavior has 48 shared assertions covering errors, descriptor side effects, promise scheduling, receiver validation and own properties; audit now checks 111 vectors and the stock-browser oracle compares 99 observations.
- Native desktop CI exercises root waits and toggle fill in normal/incognito modes. Compact five-tool guidance documents the explicit toggle values without adding parameters.

## [4.6.4] - 2026-10-18

### Fixed
- Popup links restore the opener's activation before further input, report the new tab ID once, and finish action bookkeeping. Explicit tab switches activate their target. Scroll refuses the first failed dispatch instead of continuing timed-out wheel events.
- Targeted key presses focus and verify the addressed control before dispatch; macOS Meta+A carries the native select-all editing command; equally ranked text/label matches refuse with candidate refs and context. Error recovery includes one page-state section, and timeout guidance preserves unknown outcomes without prescribing blind retries.
- Markdown preserves whitespace around inline links/emphasis. Auto-extraction reads descriptions from the live rendered tree, keeps heading titles separate from breadcrumbs, decodes supported redirects and flags opaque destinations. Template fields accept the container's own `@attribute` and invalid CSS reports a concise error.
- Navigation/fill and inherited run/batch slim output keep verdicts and explicit reads without repeating models. Network logs reset at top-frame navigation; selected console/network logs support read-and-clear. Branch messages distinguish a false condition from the configured wait budget.
- Reddit API denial returns explicit partial/incomplete DOM fallback metadata without promising a retry will work. Safe transient GET failures retry twice with bounded backoff; policy denials/rate limits stop, and comment sort can be specified.

### Added
- Bounded pagination through ordinary extraction/click dispatch, with page retention, cycle/cap detection and honest completion metadata.
- Visible CSS waits across open shadow roots/same-origin frames and a measured 300ms tracked-network idle condition.
- Artifact item paging with independently usable JSON rows alongside compatible character chunks; sampled auto-extraction schema previews; structured model changes since the last capture.
- Explicit HTTP body downloads with response status/final URL and bounded size/deadline, separate from browser-session attachments. Resource blocking reports measured refused-request counts without inventing byte/time savings.
- Compact five-tool definitions and CLI help describe the new contracts; owned-browser report regressions run natively on Linux, macOS and Windows in normal/incognito modes.

## [4.6.3] - 2026-10-16

### Fixed
- Eval distinguishes expression parse failures from runtime `SyntaxError`s before trying the statement fallback. Code that changed the page and then threw, including `JSON.parse` failures with no stack, executes once.
- `run` shares ordinary action dispatch with `act`: coordinate clicks, type plus Enter, dialog expectations, scoped reads, validation and recovery hints behave consistently. Element reads retain their text instead of silently cutting it at 200 characters.
- Form fill reads checkbox/radio/switch state live and verifies the requested state after one click. Impossible radio unchecks, missing field values and malformed arguments fail clearly; malformed text cannot silently clear a field or execute JavaScript.
- Basic link/form extraction crosses open shadow roots and same-origin frames, handles quoted control IDs and multi-part labels, honors item limits with an explicit omission note, and reports script failures instead of returning a false empty success. Large scans disclose their bounds.

### Performance
- Composed navigation reuses the shared load/settle/capture path, removing a redundant quiet wait in `run` and explicit batch navigation while retaining late-fetch mount checks.

### Verification
- New owned-browser MCP regressions run on native Linux, macOS and Windows in normal and incognito modes, covering mutation counts, input readback, action parity, extraction and navigation timing.

## [4.6.2] - 2026-10-15

### Fixed
- Authenticated cross-origin downloads keep the active browser context and subscribe to the temporary download tab before navigating. Completed attachments no longer report a false failure; rejected/inline responses fail honestly and close the auxiliary tab while preserving the original page.
- Raspberry Pi OS trixie arm64 agent sessions automatically use a scoped incognito compatibility path for the Chromium network-service hang reported in #45. Other hosts retain persistent profiles; explicit profile overrides and real/external browsers retain their mode. `BLADE_INCOGNITO=auto|0|1` provides an override, with the storage tradeoff disclosed at launch and in `doctor`.
- Incognito tabs stay in one managed browser context. Browser-wide cookie snapshots and readback use that same context, preserving login restart, explicit logout and named-session restoration instead of silently reading the regular profile's cookie jar.
- CDP event waits subscribe before the triggering command, so an event arriving before its response cannot disappear. Navigation preserves scheme, fragment and significant trailing paths; hash-router transitions execute instead of reporting false "already here", and do not wait for a full-document event.
- Browser discovery rejects directories, non-executable files and invalid explicit `CHROME_PATH` overrides. Doctor shares the launcher's discovery, bounds the version probe, returns nonzero on failed checks and reports unmeasured disk space honestly.
- Updater checksum responses are bounded during reads, including responses without Content-Length. Binary validation verifies the actual file size and reads only its header; SHA256 hashing streams the file instead of allocating a second complete binary.
- Downloaded-binary startup verification has a five-second deadline, bounds stdout/stderr, reaps failed probes and disables network update checks in the verification child. A wedged candidate fails before installation.
- Chrome startup logging refuses symlink/FIFO sinks before truncating and reads only the last 4 KiB on failure. A planted log symlink can no longer erase an unrelated file, and large logs do not require an unbounded read.

### Changed
- Update rustls to 0.23.46 for RUSTSEC-2026-0346–0349; no advisory exceptions added.
- Update Tokio to 1.53.2, serde_json to 1.0.152 and CI's setup-node action to v7 (Dependabot #42–#44).

### Added
- Native Linux/macOS/Windows CI verifies authenticated cross-origin downloads twice, including incognito cookies, exact bytes, denied/inline responses, original-page continuity and tab cleanup.
- Owned-browser regression coverage for setup errors, navigation identity, both incognito entry points, tab/storage continuity, login restart/logout, and WebSocket/pipe MCP sessions.
- Release candidates can run an additional verification hook before any tag/package is public. Failure, source changes or replaced platform artifacts abort publication; advisory checks refresh afterward. Six new refusal controls verify this gate without publishing anything.

## [4.6.1] - 2026-10-14

### Changed
- **Cross-platform stealth parity: one ladder, per-platform backends, no foreign strings.** The GL ladder is now explicit per OS — Linux/Android keep `--use-angle=gl-egl` as stage 1 (retried), and it reaches hardware *headless* too (measured: no X display needed — the machine's own GPU is reported, so the mask never installs and headless rendering is hardware-fast); macOS and Windows get an explicit fallback backend behind the platform default (`--use-angle=metal` / `--use-angle=d3d11`); `--disable-gpu` is gone from headless launches. Previously, a software-GL host on Mac or Windows had its mask replay a *Linux Mesa* string (Windows x86) or a *phone GPU* (Apple Silicon) — the identity mismatch this release removes.
- **WebGL masking detects the machine's GPU on every OS.** `lspci` (Linux/Android, output byte-identical to 4.6.0), `Win32_VideoController` via PowerShell CIM with a `wmic` fallback (Windows), `system_profiler` (macOS) — and the renderer string is built in the detected OS's own ANGLE shape: Direct3D-11 strings on Windows (`ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)`), Metal strings on macOS (`ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)`), Mesa strings on Linux. D3D11 WARP counts as software (the mask engages instead of reporting WARP); Microsoft's no-driver adapters (Basic Display/Render, Remote Display, Hyper-V) are never claimed. `BLADE_GPU` overrides remain (`intel|amd|nvidia|apple|mali|adreno`).
- **`--disable-remote-fonts` removed.** Measured on stock Chromium 154: with the flag a page's own `@font-face` fetch never happens (0 requests, `NetworkError`, fallback text metrics) — no real Chrome refuses webfonts, and any page loading its own fonts can read the difference, on every platform. The macOS on-demand-font dialog that motivated it (issue #9) is handled by the CSS alias block, now macOS-gated (elsewhere it was a page-visible extra stylesheet no stock browser has).
- **The cyclic-prototype shield covers function-typed prototypes.** `Object.setPrototypeOf(maskedFn, someFn)` whose chain runs back through the mask is the same creepjs torture with a function as the new proto; an object-only guard let it through to the old `RangeError` recursion (measured in `work/stealth461`). The shared `_cyc` walk — page masks and the SharedWorker wrapper — now walks functions too: native `TypeError: Cyclic __proto__ value` in both shapes.
- **`bladebro audit` is a gate, not a printout.** Any vector FAIL (parsed from the SCORE footer), failed self-check, or consistency-stamp drift exits non-zero; the report read was also too tight (2000 chars truncated the suite's flattened output — the full report is read now).
- **CI drives the real audit on every OS.** The built binary runs its own vector suite through a browser on ubuntu, macOS and Windows on each release push and the exit code gates — the "green CI, broken lane on macOS/Windows" class is structurally dead.

### Added
- `worker-gl-renderer-match`: the worker realm's WebGL renderer must equal the page realm's — the mask's two realms can never drift.
- `shell-torture` now runs both torture shapes per target (object-proto and function-proto): ten masked-or-native API functions must answer each with the engine's own `TypeError: Cyclic __proto__ value`.
- `uad-platform` is OS-coherent (it previously hard-required `Linux` — the audit *failed on macOS/Windows* for a perfectly coherent browser).
- Per-OS UA-override fallback strings (the rare no-UA case used to inject a Linux UA on any OS).

### Fixed
- Masked functions answer the function-proto cyclic torture with the engine's own `TypeError` (was `RangeError`; residual: the `Reflect`-return channel, advanced-branch only).
- Windows/macOS fallback profiles can no longer name a different OS's GPU class (the Linux-Mesa-on-Windows / Mali-on-Apple-Silicon mismatch).
- The battery-API shim (installs only where the engine lacks `getBattery`) returns an EventTarget with the BatteryManager property shape instead of a plain object.
- Windows CI caught `bladebro audit` building `file://D:\...` from `path.display()` — not a valid URL, and Chrome refuses it (`Cannot navigate to invalid URL`). File URLs are platform-correct now (`file:///D:/...`; the `\\?\` canonicalize prefix is stripped) with unit tests.
- The zero-device `mediaDevices` gate never fired: the attach-time probe reads `navigator.mediaDevices` on about:blank — a non-secure context where Chrome exposes nothing on any machine — so device-less hosts (the CI runners; invisible on dev machines, which have devices) skipped the patch that exists precisely for them. The patch now installs when the count is zero **or unreadable**; its page-side gate keeps passing real devices through untouched.
- **`--window-size=1920,1080` is pinned only on Linux/Android**, where the virtual display is ours; on macOS/Windows the agent window opens at the native default on the real desktop. The forced size produced `innerWidth 1028 > screen.width 1024` on a 1024×768 Windows CI desktop — a page-visible incoherence the Windows audit caught on its first full run.
- **The suite's machine-size checks demand sanity, not desktops**: `hardwareConcurrency >= 4` flagged a 3-vCPU macOS CI runner (VM-sliced core counts are legitimate) and `deviceMemory >= 4` was the same class — both now require presence and a positive value.

## [4.6.0] - 2026-10-14

### Changed
- **The agent lane renders WebGL on the real GPU under Xvfb.** The GL ladder's first stage is now `--use-angle=gl-egl`: on this machine it reports `ANGLE (Intel, Mesa Intel(R) Graphics (ADL GT2), OpenGL ES 3.2)` — the exact string the machine's own session reports — so the adaptive WebGL mask never installs on hardware hosts (zero GL wrappers, no worker spoof script). 600 fill frames at 1600×1200: 130 ms on the lane vs 122 ms stock gl-egl vs 2904 ms on the old llvmpipe path; creepjs's main page went 1538 → 698 ms and its font battery 17.1 → 6.7 s. The classic `gl` stage stays as the EGL-less fallback (live software context, mask normalizes), SwiftShader last.
- **Every mask shell now reproduces the native cyclic-prototype refusal.** A callable Proxy could not: V8's cycle check on `Object.setPrototypeOf(fn, Object.create(fn))` compares against the proxy's target, so the assignment succeeded and the follow-up coercion recursed (`RangeError`) where a native function throws `TypeError: Cyclic __proto__ value` — precisely the tell creepjs's prototype lie engine reads (`failed at too much recursion error`). The shared mask helpers now install a `setPrototypeOf` trap that throws the engine's own cycle TypeError when the requested chain runs back through the proxy, and forwards every other assignment untouched. The trap fires only on explicit `setPrototypeOf` calls — never on the call path — so masked calls keep native speed. The SharedWorker constructor wrapper carries the same shield.
- **The Linux API fabrications are gone** — `navigator.share`, `navigator.canShare`, `window.ContentIndex`, `window.ContactsManager`, `connection.downlinkMax`. Stock headful Chromium 154 on this platform (Xvfb and the real session alike, and the rb-on real lane) exposes none of them, so fabricating their presence was a divergence a differential detector — or a dump like BrowserScan's own Navigator table — can read. Pages now see the platform's real surface.
- **`screen.availHeight` is native again.** The old shell installed at injection time and manufactured `height - 40`; the display's real work area is what it is (xfwm4 re-publishes the full-screen area after any external set, so a panel-less desktop reads `availHeight == height` — the same value stock Chromium and the real lane report on this machine). No geometry getter is patched.

### Added
- `shell-torture` in the stealth vector suite: ten masked-or-native API functions (navigator, WebGL1/2, canvas, console, Element) must each answer the cyclic-prototype torture with `TypeError:Cyclic __proto__ value`. A future mask that skips the shared helpers fails the audit. The suite's Linux-polyfill checks became platform-truth checks (`webshare-absent`, `contentindex-absent`, `contactsmanager-absent`). Bar: 62/62.

### Fixed
- creepjs `tests/prototype.html`: 11 lies / 2369 properties → **0 lies / 2367** (3/3 runs, identical hash), and 0 lies with the GL mask forced on (`BLADE_WEBGL=spoof`) as well. The independent detectability census over 18 interfaces (`work/stealth452/probe_census.py`): 12 → 0. The agent lane's creepjs identity now converges on the rb-on real lane (`extension: unknown`; same `0% headless` / `0% stealth` lines; `38% like-headless` — the value the machine's own browser reads; the old 6% was measured with the mask active).

## [4.5.2] - 2026-10-13

### Changed
- The pi extension is now one call: it resolves the bladebro binary and registers it with `pi.registerMcpServer()` — pi's own MCP client runs the protocol. The hand-rolled client (spawn, framing, handshake, tool-call proxy, restart logic, TUI formatters) is gone: the file goes from 521 lines to 63, and the five tools, their schemas and the `initialize` instructions all come from the binary, so there is nothing left to drift. Exposure is `direct` (tools declared to the model; the first prompt waits for the connection) and the request timeout is 180s to cover `run`/`batch`/`collect`. A missing binary registers nothing and says exactly why at session start.
- The bundled pi skill is now the empty, user-editable template its name implies: bladebro needs no skill — guidance rides the MCP handshake — so `skills/bladebro/SKILL.md` exists only for a user who wants their own house rules for the agent.

### Added
- Source-level Android support: the Linux gates this driver leans on (Xvfb display, `/proc` reads, `SO_PEERCRED` peer checks, ancestor validation, updater magic bytes) now compile for `target_os = "android"`, and a CI job checks `aarch64-linux-android` on every push so the port cannot rot. No Android artifact is published — see the updater note below.

### Fixed
- `bladebro -u` on Android refuses before downloading and names the real update path, instead of fetching a glibc-linked Linux binary that can never run on bionic and then failing the run check with a message that blamed corruption or the wrong architecture. `bladebro -v` says the same instead of suggesting `-u` where it cannot work.
- The Android ancestor-validation relaxation is pinned to the system identity (uid 1000 **and** gid 1000): group-write is forgiven only for that group, never for a group ordinary app uids belong to.

## [4.5.1] - 2026-10-13

### Added
- `act eval` has a stated result contract. Text mode answers ONE line, `result: <compact JSON of the returned value>` — parse that line and you have the value; a returned string that itself contains JSON is called out in a note (parse it once more, do not throw it away), a DOM node/Window says what to return instead, and `undefined` is stated in words. `format:"json"` returns the bare value, `{data,note}` when a note rides along, or an `{artifact,bytes,next_offset}` envelope when oversized.
- `extract auto` states what the DOM actually holds: `page_total` with `partial`/`paged` when the page claims more results than are loaded (lazy load or pagination), `sponsored` counts for paid placements (still flagged per item, still in page order), `duplicates_removed`, and `redirects_unwrapped` — redirect/tracking wrappers (Amazon `/sspa/click`, Google `/url?q=`, ad `/aclk`, …) resolve to their canonical destination instead of an interstitial.
- An unknown `act` action answers with the full vocabulary, the correct step when the word is really a step field (`{"action":"url"}` gets the navigate step verbatim), and a `did you mean` for typos. The vocabulary now lives next to the `Action` enum, so the schema, the CLI parser and the error cannot drift apart again.
- The MCP `initialize` instructions carry the working loop, not just the tool names (extract-first on list pages, page-scoped refs, observations after every action, what each honesty signal means) — every client gets it at connect. The npm package ships the same guidance as a bundled pi skill (`pi.skills` → `skills/bladebro/SKILL.md`).

### Fixed
- A range filter the site ignores is now visible: when a URL carries a `min-max` filter and every readable item price falls outside it, `extract auto` states both numbers, so unfiltered results cannot be mistaken for filtered ones.
- Navigation reports requested query parameters that the final URL dropped or rewrote — a filter is never silently assumed applied.
- Oversized `extract auto` payloads trim optional fields (description → image_alt → image) and keep the full untruncated payload in an artifact file, instead of dumping everything inline or cutting it without a signal.
- `run`-step eval output is capped with an explicit `… (+N chars truncated)` marker; it used to cut JSON mid-value with no signal, which reads as a complete value.
- The Xvfb reaper recognizes orphans on systemd hosts, where an adopted process's parent is `systemd --user` rather than PID 1. Previously the `ppid == 1` test never matched there, so abandoned virtual displays were never reaped; the dead-claim plus exact-cmdline ownership contract is unchanged.

## [4.5.0] - 2026-10-10

### Added
- `extract` works anywhere an act action does: top-level, in `batch`/`run` steps, and as a CLI command — aliasing `see extract=auto|links|forms|json` (a `url=` on the step navigates first). Composed sequences read structured data in the same call.
- `see format=json` returns pure parseable JSON for `extract=` and `artifact=` reads — a bare payload, `{data,note}` when a caveat applies, or an `{artifact,bytes,next_offset}` envelope when oversized. Artifact paging under `format=json` returns always-valid `{path,offset,next_offset,total_chars,data}` pages, so every page parses.
- `clear` and `read` accept label addressing like click/type/fill.

### Fixed
- Non-page URL schemes (`ftp:`, `javascript:`, …) are rejected immediately with a clear error instead of hanging for ~10 seconds and then reporting a false "already here". Navigation attempts that Chrome fails to load now return the load error (with a download hint for aborted file downloads) instead of a false verdict.
- A dispatched click whose DOM stays quiet now reads `outcome: clicked (no observable DOM change)` — the dispatch happened once, and the verdict says so instead of reading like a failure; `no-effect` is reserved for clicks where no activation lane dispatched at all. Coordinate clicks name the element that actually receives the click.
- `type` falling back to a JavaScript value setter (key events did not register) is now a loud error tagged `trusted:false` — never a normal-looking verdict — with retry/restart guidance.
- CDP timeouts and transport failures are tagged `degraded:true` (client-side), so they cannot be mistaken for page-side outcomes.
- Mid-session WebGL loss is a transient advisory: the driver keeps re-probing the GPU and restores the GL mask automatically when the backend reports software again (no client restart; an existing mask is never removed automatically).
- A selector miss with zero raw matches now reports `0 raw matches, 0 actionable` with a spelling hint; a label miss on a localized page names the page's language.
- `run` step failures return as a structured result — `run stopped at step N of M (K ok)` plus the failure and every prior step observation — instead of an error that discards the collected context. `see`/`extract` steps honor `url=` and `optional:true` like every other step.

## [4.4.0] - 2026-10-10

### Added
- Dialog expectations: arm a one-use `act dialog` (type, optional message match, prompt answer, expiry) before the action that triggers a confirm or prompt. Mismatches keep the safe default cancel, unused expectations are reported, and stacked dialogs stay predictable.
- PDF pages read as an explicit explanation with the supported paths: `act download` hands over the real bytes for your own reader, or vision for the viewer, instead of a silent empty read.
- Support matrix (`SUPPORT-MATRIX.md`): verified platforms, engines and instruments, with explicit not-verified gaps.

### Fixed
- Options (`role=option`) and hidden checkboxes/radios reachable through their visible labels are captured, addressable by selector and text, routed to the visible label for trusted clicks, and report `checked`/`aria-selected` state readbacks; ambiguous labels refuse clearly. Selecting never submits a form.
- `act wait condition=js` takes the expression from `js=` (the `text=` field stays as the documented alias), rejects missing or conflicting expressions, returns JavaScript syntax errors immediately and surfaces runtime exceptions at the deadline; timeouts are integers 0 to 3600 seconds. Same contract across act, batch, run and the CLI.
- Act responses keep their context-pruning tier across `see` reads, so act/see loops stop re-sending full-budget page state; content reads state their truncation explicitly (`truncated: N chars total, showed M`).
- Template extraction: rendered text is the default with `raw=true` opt-in, `_omitted` accounts for fields skipped by policy, missing is distinguishable from empty, shadow roots and same-origin iframe rows are included, and `__blade_meta` carries provenance.
- Product extraction binds price, seller, availability and specs to the same selected offer/variant, and reports uncertainty instead of guessing when an offer cannot be bound.
- GL health reports main-thread and worker evidence separately, detects loss and recovery, and never claims a cause it did not verify.
- Proxy values are validated before launch and credentials are redacted from every log path; malformed values fail with a safe message that never echoes the input.
- Update checksum fetches retry transient transport failures with clearer diagnostics, and browser startup captures a bounded stderr tail so launch failures identify the actual cause before any fallback.
- No-effect verdicts include measured control state (targeted state unchanged, or the state transition), with the absence of navigation and DOM change phrased honestly.

## [4.3.0] - 2026-10-09

### Added
- Native DeepSeek Harness plugin in the existing `bladebro` npm package. Install through Web or Desktop Plugins, or `dsh plugin --profile web add bladebro`; the host manages the shared five-tool MCP connection, permissions, cancellation and reconnects.

### Fixed
- Update downloads stream to disk, retain interrupted progress and validate resumed byte ranges and size limits before checksum verification.
- Windows-owned browser processes are cleaned up when their driver is forcibly terminated, allowing MCP clients to reconnect without abandoned Chrome processes locking profiles.

## [4.2.4] - 2026-10-08

### Added
- Reversible Hermes Agent setup: `bladebro hermes on|off|status` connects the standard five-tool MCP server, disables only native browser tools, and restores prior settings. Supports profiles, private recovery, configuration readback, and existing server environment settings.

### Fixed
- Short Unicode input now uses native IME commits, preserving non-Latin text, combining marks and emoji in form fields and editors.
- Chromium launches tolerate long Unix temporary paths supplied by agent harnesses, avoiding fatal singleton socket path errors across WebSocket, pipe and real-browser launches.

## [4.2.3] - 2026-10-08

### Added
- Helium in `rb use` on Linux, macOS and Windows, with its native profile roots, Linux PATH wrappers and `HELIUM_CONFIG_HOME`. Clone, profile and attach use the existing real-browser lane; portable/AppImage installs use `rb use --binary` (#31).

### Fixed
- `rb forget` rejects malformed browser IDs before deletion, preventing saved-config paths from escaping the clone namespace.
- `rb use --json` and `rb profile --json` return one structured JSON object. Discovery skips non-executable candidates and ignores relative/empty Linux config homes; deleted, symlinked and path-traversing profile metadata cannot win selection, and a removed saved profile no longer prevents selecting its replacement.
- Scoped product reads obey the requested subtree; markdown excludes stylesheet-hidden content. Outlines and element conditions include visible same-origin iframe content; text conditions exclude hidden and script text in shadow roots.

## [4.2.2] - 2026-10-07

### Fixed

- **Shadow-DOM and same-origin-iframe mutations are counted by action verdicts.** A `MutationObserver` on the document cannot see inside a shadow root or an iframe (a platform limitation), so a shadow button that swapped its own text read `outcome: no-effect` while the very same response's model showed the new name — the perception layer pierces shadow roots, the verdict classifier did not. The dispatch-time watcher now attaches to every open shadow root and same-origin iframe document (bounded discovery walk; childList records keep added subtrees in step), so verdicts and content-change detection cover exactly the tree the capture reads. Nested shadow roots included; a click inside a same-origin iframe that mutates its own document no longer reads as a no-op.
- **`about:blank` keeps its elements through same-document navigation.** A `pushState` fragment on `about:blank` (`about:blank#route`) made the URL look like browser chrome, and the capture wiped every element — "0 actionable" against a live DOM with buttons in it. `about:blank` in all its fragment/query shapes is now treated as an ordinary empty page (agents inject their own DOM into it constantly); `chrome://`, `chrome-extension://`, `devtools://`, `edge://` and non-blank `about:` pages stay uncapturable.
- **Condition checks (`wait` / `if` / `while`) and `see` reads pierce shadow roots.** `if element="…"` skipped against a shadow-DOM element the very same model displayed; `if text="…"` read light-DOM `innerText` only. Element conditions now use the same shadow-piercing walk as the capture; text conditions add a bounded deep sweep over open shadow roots and same-origin iframes on top of the visible-text fast path.
- **`see mode=content`, auto-content and the heading outline read shadow and iframe text.** The markdown walk only recursed `childNodes`, and the plain-text probe cloned the body — `cloneNode` does not clone shadow trees, so every shadow and iframe text was lost on component-library pages (LWC, Shoelace, …) whose text lives in shadow roots. Both readers now descend open shadow roots and same-origin iframes, and the outline finds headings inside open shadow roots.
- **The plain-text read no longer leaks hidden text.** `innerText` on the detached clone degraded to `textContent` (including `display:none` content) against the documented visible-text contract. The probe is now a bounded live-tree walk with computed-style visibility that still strips ads and renders `select` options.
- The SPA route guard's content signature samples shadow-root text too, so a route render that happens only inside shadow components can no longer read as "stable" before it painted; the scroll-movement probe and the container leaf-target search hop shadow boundaries as well.

## [4.2.1] - 2026-10-07

### Fixed

- **A mid-session WebGL loss is detected instead of silently served.** A GPU-process crash makes Chrome restart the GPU with GL disabled (`--use-gl=disabled`) — every `getContext('webgl')` then returns null, the recorded GL verdict still said "software", the WebGL mask had nothing to mask, and nothing anywhere said so (field report: a long MCP session ran with a dead GL profile while `bladebro audit` — which launches its own browser — stayed at 61/61). The GL verdict is now reconciled against the live page on every tab attach and re-checked on a bounded 60-second cadence from tool calls; a confirmed loss demotes the recorded state, prints a loud warning, and delivers a one-shot note to the agent on the very result that detected it ("this browser LOST WebGL mid-session … restart the client for a fresh browser"). Inconclusive probes (transport failures, restricted `chrome://` origins) never demote — only answered-without-a-context replies do — and a fresh healthy verdict re-arms the advisory for the next browser generation.
- **All applicable one-shot advisories now reach the agent.** The single note slot could silently drop a second applicable note in the same response (e.g. a relaunch note plus a GL-loss note); the lanes batch every note.
- **New one-shot advisories for previously stderr-only degradations:** headless fallback (no Xvfb display), `--no-sandbox` fallback (sandboxed startup failed — root or restricted container), `BLADE_PROXY` set without `BLADE_TZ` (timezone/IP mismatch that detection will catch), a failed stealth injection, and a failed headless UA override.
- Release publishing waits up to five minutes for npm registry propagation before failing closed; the previous two-minute window could expire while npm was still processing a platform package (the 4.2.0 Windows package needed ~3 minutes).

## [4.2.0] - 2026-10-07

### Security

- **Prompt-injection file-read surface closed for `act upload`.** A hostile page could steer the agent into attaching credential files (`~/.ssh/id_rsa`, `~/.aws/credentials`) or bladebro's own cookie/session sidecars to a page's file input and exfiltrate their bytes. Uploads now require an absolute path to an existing regular file, refuse system directories and credential/config locations anywhere in the path, and refuse everything under the data dir except the artifacts exchange zone. The check runs at the single dispatch point — `act`, `run`/`batch` steps and the CLI all pass through it. Relative and `~` spellings (which crashed the browser process) now fail as a clean error.
- **`act pdf path=` no longer silently destroys existing files.** A steered export onto an existing path (saved sessions, project source, `.git` objects, keychain files) replaced it with PDF bytes irreversibly. Existing targets — file, directory or symlink — are now refused before rendering; the write-path blocklist also gained the developer-toolchain config sinks it was missing (`.npmrc`/`npmrc`, `.git`, `.cargo`, `.m2`, `.vscode`, `.atom`, `.env`/`.env.*`, `.condarc`, `.yarnrc`, `.pypirc`), closing the one-call npm-registry / `.env.local` poisoning lane.
- **The stealth display is cookie-authorized and ownership-verified.** Xvfb runs with a per-session `-auth` MIT-MAGIC-COOKIE-1 (0600, O_EXCL, unpredictable name; `XAUTHORITY` handed to Chrome, the window manager and the geometry probes) instead of `-ac`, so a local co-user can no longer attach to the live browser's display for screen capture or XTEST input. Readiness now requires both the pathname and abstract X sockets to be served by the Xvfb bladebro spawned (SO_PEERCRED) — not any listener in the world-writable `/tmp/.X11-unix` — and deadline expiry is a failure. Xauthority files are cleaned on drop and by the orphan reaper.
- **The CLI daemon channel is authenticated by the state directory and the peer's uid.** A co-user with write access to a loose state dir could bind `cli.sock`, lock the genuine daemon out ("already running"), capture every `{"tool","args"}` request and author every response the CLI prints. The daemon now refuses to run — and clients refuse to trust — a socket whose parent dir is not an owner-only directory owned by this user, and both sides verify the connected peer runs as this user (SO_PEERCRED / getpeereid).
- **Real-browser-lane debug endpoint: closed by default where no human is watching, verified everywhere.** Headless rb sessions now idle-close like the agent lane (a visible session keeps the user's-browser contract), and `rb on` warns that browser control is served on a loopback endpoint any local user can reach. Owned launches on both lanes verify the endpoint is served by the browser process bladebro spawned before trusting a `200 /json/version`, the fixed-port `9222` fallback is gone, and attach/auto-attach require a live browser of this user to actually hold the port — a stale `DevToolsActivePort` file or a squatter is refused instead of driven.
- **CDP event bus byte-bounded; worker auto-attach no longer parks.** Page-authored bulk payloads (WebSocket frames, SSE data, oversized URLs) were retained up to 16384 × per-event bytes (≈16 GiB at 1 MB events) while any subscriber lagged. Oversized events now keep only their small identity fields (request id, type, status, dialog kind), capping worst-case retention at capacity × 16 KiB, and the worker/GL handler runs each attach in its own task so a busy-looping service worker can no longer freeze the subscriber loop, pin the ring, and drop attach/dialog events.
- **Sidecars, state tree, profiles and rollback hardened against local co-users.** `logins.json` / session reads refuse symlinked files (O_NOFOLLOW); `state save` is disabled on the real-browser lane (it would persist the user's real cookie jar under the data dir); legacy or mode-stripped state trees are re-tightened on every launch (owned components only, exec bits preserved); `BLADE_FRESH` ephemeral profiles use an unpredictable name with exclusive `mkdir`; `BLADE_PROFILE_DIR` overrides validate ownership, symlinks and ancestors before use; and `bladebro --rollback` refuses symlinked or foreign-owned backups — backups are also written with O_EXCL semantics.
- **Stored consent selectors are re-validated before clicking.** A poisoned knowledge-store entry could auto-click an arbitrary element on every navigation under a domain. Stored selectors must now match a visible element inside a consent-looking container with consent vocabulary before firing; everything else falls through to full detection.

### Fixed

- `bladebro doctor`'s profile write-probe uses an unpredictable name with O_EXCL (a fixed name could be turned into a symlink write), and its stale-lock hint now points at a directory only the user can write.
- README documents the `BLADE_PROFILE_DIR` ownership requirement.

## [4.1.1] - 2026-10-06

### Security

- Update Rustls to 0.23.45 and rustls-webpki to 0.103.15 for GHSA-2mjx-qc3c-rqvc; replace the yanked ChaCha20 dependency with a supported version.
- Gate releases on open GitHub security alerts and a fresh locked dependency advisory check, before version changes and again after native CI.

## [4.1.0] - 2026-10-06

### Maintenance

- Update libc to 0.2.190 and thiserror to 2.0.21; keep the CI minimum Rust version pinned independently of toolchain action updates.

- Pin both Linux release binaries to glibc 2.28 rather than the build host's 2.39, with an ABI gate before publication.

### Fixed
- Xvfb orphan cleanup requires a dead Bladebro claim and exact server/display identity; system-managed displays are preserved (#24).
- Clicks and form submits dispatch once. DOM silence and ambiguous transport failures no longer replay side effects; daemon and MCP recovery retry only observational calls.
- Storage writes verify page readback and surface security exceptions. Named sessions refuse a different origin before changing browser state, preserve full values and empty keys, restore session cookies correctly, and reject nonportable filenames.
- Login snapshots cover the whole cookie store, retain other sites, and honor logout. Cookie restoration preserves host/domain scope and IPv6 URLs; failed restoration preserves the sidecar. External MCP attach never injects saved logins.
- Concurrent profile cleanup/import/sync share an OS lock; startup preserves active staging, recovers the actual interrupted sync backup, and discards incomplete imports. Borrowed browser profiles survive shutdown. CDP handshake and queue admission have deadlines; MCP, daemon and pipe framing have bounded, cancellation-safe reads.
- Simultaneous daemon starts have one socket owner. Partial requests cannot block termination, and stop reports unacknowledged shutdown honestly. JSON stop and lane switches emit one machine-readable object.
- Xvfb startup requires a working display socket, kills timed-out children, and releases its claims. SPA route guards enforce their time budget and cannot treat failed probes as stable content.
- Pi integration preserves UTF-8 split across subprocess chunks, cleans failed handshakes, fails promptly after process exit, and stops the captured child safely.
- Owned profile directories reject symlinks, foreign ownership and public write access; reused safe directories become private before copying or launching Chrome.
- Session/login writes are atomic and private from creation; invalid process IDs cannot address process groups.

### Changed
- Release publishing requires all cross-build tools and platforms, stages GitHub assets before public visibility, and verifies exact npm versions before completing.
- Added live reliability probes for side effects, storage, cookies, attach isolation, and pi subprocess behavior.

## [4.0.3] - 2026-10-02

### Added
- **Reddit search pages have a dedicated `extract auto` path
  (`container:"reddit-search"`).** Search results are client-rendered SDUI
  components — `shreddit-post` never appears on a search page — so the feed
  fast path never fired and the structural fallback returned items under a
  generic `container:"div"`: one of reddit's most common task types running
  on a heuristic, with output indistinguishable from the confident path. The
  search sweep reads reddit's own listing JSON from page context (the same
  loid-gated session the comment sweep uses): exact scores (not reddit's
  fuzzed display values), author/date/url/subreddit, a self-post excerpt, the
  query it actually answered echoed back (`query`, plus `sort`/`t` when set —
  something the rendered DOM cannot prove), a paging note when more results
  exist, and promoted posts skipped with a disclosed count. Covers `/search/`
  and `/r/<sub>/search/` for the All/Posts/Links tabs; community/user
  searches keep the DOM path.

### Fixed
- **Reads no longer answer with the previous route's content after a
  client-side navigation.** An SPA router moves the URL before the new route
  renders — the old route's DOM stays mounted and a DOM-quiet settle reads
  "settled" the whole window — so `extract auto` could return the previous
  query's results with `phase: ready`, real scores, and no signal at all
  (reproduced live on reddit search; a deterministic fixture now pins it in
  the QoL probe). The driver turns CDP's `Page.navigatedWithinDocument` into a
  route epoch; before any read (`extract`, `collect`, `see`, and the capture
  after every `act`) it waits for the transition to actually render —
  DOM-quiet plus the in-flight drain, a minimum patience measured from the
  navigation event, and a content signature that must hold still — and when it
  cannot confirm stability inside the budget it says so
  (`note: the page was still rendering a client-side navigation when this was
  read`) instead of pretending. Reddit search additionally sidesteps the DOM
  race by fetching by URL. Idle pages pay one atomic load.

### Changed
- **Internal refactor — no behavior change.** The largest sources were split
  into thin cores plus focused submodules (`cli/`, `cli/args/`, `mcp/server/`
  with boot/serve/proto, `action/` (+ `action/perform`), `page/`,
  `page/perception/`, `session_profile/`, `stealth/inject/`, `browser/`,
  `realbrowser/`, `reddit/`, `x/`); embedded stealth/page JS payloads moved
  to `src/**/js/*.js` assembled with `include_str!`; dead legacy CLI code and
  never-read payload fields removed. The tree is now `cargo fmt`-clean (CI
  checks formatting).

## [4.0.2] - 2026-09-29

### Fixed
- **macOS self-update and rollback were broken on every darwin build —
  root-caused and fixed.** The downloaded-binary magic check compared a
  big-endian `u32` against only the big-endian Mach-O spellings, so the
  little-endian 64-bit bytes every real darwin asset starts with
  (`cf fa ed fe`, MH_CIGAM_64 — verified against the shipped v4.0.1 assets)
  were rejected as "not a valid binary for this platform": `bladebro -u`
  aborted after the download and `--rollback` refused every valid backup.
  The check now accepts both byte orders of the 32/64-bit and fat-archive
  magics, lives in one place (`download::binary_magic_ok`) shared with
  `verify_backup` (the two copies carried the same bug), and is pinned by
  tests against the real artifact bytes.
- **A failed copy during swap/rollback no longer leaves the install empty.**
  If installing the downloaded binary (Windows) or restoring a backup (both
  platforms) failed after the current binary had been renamed aside, the old
  binary is now renamed back before the error is reported.
- **Self-update resume actually resumes.** The retry loop deleted the partial
  download on every failure — the advertised Range-resume support was dead
  code; retries were full re-downloads. The partial file is kept now (SHA256
  verification still gates whatever a resumed download produces).
- **`release.sh` refuses to publish a partial release.** The five platform
  binaries are gated before anything is committed, tagged or published (the
  old warn-and-skip left a GitHub release missing a platform and failed
  inside npm publish after the tag already existed). The push no longer
  embeds the gh token into `origin`'s URL — a one-shot authenticated push
  URL is used, so a hard-killed script can never leave the token in
  `.git/config`.
- **The npm shim fails loudly.** `bin.js` exited 0 when the platform binary
  could not be spawned (missing exec bit, wrong arch, deleted file) — a
  silent no-op scripts read as success; it now prints the launch error and
  exits 1. The `bladebro-linux-arm64` package also ships its LICENSE like
  the other five (tarball parity).
- **CLI `--host`/`--port` errors are loud.** A missing or non-numeric value
  used to be silently dropped and re-injected as `--port 0`; both the global
  parser and the CLI endpoint extraction now answer `usage:` + exit 2
  (missing values, bad numbers, port 0 on a connect-only endpoint).
- **The CLI daemon can no longer be stalled by a silent client.** The
  request read is bounded (30s): a local client that connects and never
  writes used to wedge the whole daemon (no accepts, deferred signals, idle
  timer halted) until SIGKILL.
- **Data-dir fallback.** With `HOME` unset or empty, the data dir resolves
  via the password database (`getpwuid_r`) instead of falling through to a
  shared `/tmp` location; an empty `HOME` can no longer produce a relative
  path.
- **`validate_write_path` resolves symlinked ancestors** — a path spelled
  through `~/drop → /etc` is blocked like `/etc` itself — and blocks
  `/var/spool`. A blocked directory matches under every spelling: what the
  caller wrote, what the path resolves to, and the platform's own real
  spelling of the directory (macOS `/etc` → `/private/etc`; Windows
  `canonicalize` verbatim paths `\\?\C:\…` are normalized before
  comparison — the first CI run after this audit caught the macOS hole,
  and the Windows arm carried the same class). The rc-file gate matches
  both spellings as well, so a symlinked home root cannot unlock
  `~/.bashrc` and friends.
- **The orphan reaper resolves its data root once.** `reap_orphans` called
  `blade_dir()` again inside its sync-back path; with the process env
  changing mid-reap (the parallel test suite flips `BLADE_HOME`), one reap
  could read session dirs from one root and write the sync-back into
  another — the macOS CI red on the audit commits was a test reading the
  real template after exactly this split. The root is now resolved once and
  threaded through (`reap_orphans_at` / `sync_back_only_at`), and the
  reaper/lock tests are hermetic: temp roots, never a real `~/.blade`.

## [4.0.1] - 2026-09-27

### Fixed
- **The nine-finding reddit-friction fix — universal, not site-specific.**
  Every item was reproduced live first (opencode-agent report: posting and
  deleting a comment on r/SillyTavernAI) and re-verified live after the fix:
  - **Pending-mount capture.** A connected editable control that is not
    rendered yet (reddit's composer during hydration: a light child not
    assigned to any shadow slot — empty computed styles, 0×0 rect) is now
    surfaced with an honest `(not rendered yet - site component still
    mounting)` note, its box anchored to the nearest rendered ancestor; the
    same ref survives the mount and drops the note. `aria-placeholder` joins
    the accessible-name fallback chain.
  - **Scroll verdicts are measured.** The wheel arm samples the window
    scroller and the scrollable under the pointer before/after each burst:
    `scrolled page delta+4700 (y 0 -> 4700)` / `no movement - page already
    at the bottom (y 4746 of 4746)` / `scrolled <scroller> delta+N (page
    unchanged)`. The old unconditional `scrolled (dx, dy)` printed success
    even when nothing moved.
  - **Click dispatch honesty.** `is_topmost` now walks the composed tree (a
    retargeted shadow host no longer reads as an occluder and no longer
    forces the js-only path — reddit's dropdown menus open via mouse now);
    the js fallback dispatches a full composed pointer sequence
    (pointerdown/mousedown/pointerup/mouseup/click) instead of a bare
    `.click()`.
  - **Selector misses explain themselves; multi-matches must be chosen.**
    A zero-match selector reports the closest live matches for its loosest
    matching suffix, with container context; multiple VISIBLE matches now
    error with a numbered, context-tagged list (`a.yes` under
    `form.toggle.sendreplies-button` vs `form.toggle.del-button`) instead of
    silently clicking the first — nth picks deliberately.
  - **find names locations.** Actionable matches carry container context
    (`(in span.user < div#header-bottom-right)`); text-present misses name
    the deepest containing element and the actionables inside it
    (`text found in span.option.error (in form.toggle.del-button <
    ul.flat-list.buttons) (nearby actionables: a "yes", a "no")`).
  - **`href="#"` renders as `#`** (it used to resolve to the page URL and
    read as a navigation link); `see --filter` output carries container
    context; the `form.id` named-access wart (forms expose a child input
    named "id") no longer corrupts element descriptors.
- **Post-review hardening of the same unit.** A scroll burst whose
  before/after measurement probe fails no longer degrades into zeroes (it
  could print `no movement - page already at the top` with no measurement
  behind it — the class this unit exists to kill); the unmeasured case now
  reports `scroll dispatched (dx, dy) - movement not measured`. The
  composer-hook sig derivation descends `shadowRoot.activeElement` chains,
  so a shadow-internal focus resolves to the real editor, not its host.

### Added
- **Composed-scope selector addressing.** `outer-scope inner-control`
  matches when the scope matches ANY composed ancestor of the target —
  selectors cross shadow hosts (`shreddit-comment[thingid=…]
  button[aria-label="Open user actions"]` resolves that comment's own menu).
- **qol_probe 61 → 76 checks** (S16 + `universal.html` + a reddit-shaped
  keyboard-only menu item in shadow.html): pending note + mount transition
  + end-to-end typing, selector near-miss, multi-match + nth, find
  container/nearby wording, '#' href, measured scroll (bottom boundary +
  nested scroller), shadow-crossing scoped selector, and the keyboard
  activation lane (role=menuitem activates on Space over its focusable
  inner element).
- **Keyboard activation lane for menu items (`role=menuitem`).** Synthetic
  clicks against reddit's rpl-dropdown items only close the menu; Space
  over the item's own focusable element activates it (verified live: the
  delete dialog opened). menuitem ref-clicks now try `space` first (then
  js/mouse/enter); the focus step descends to the item's focusable
  descendant and VERIFIES focus before pressing; Space joins every other
  element's fallback chain as the last rung.
- **Collapsed-composer expansion.** `act type` on reddit's folded comment
  strip (a shadow textarea) now clicks it (expanding the real editor),
  re-derives the live editor's sig from the focused element, and types
  into the editor in ONE call. Verified live end to end.

## [4.0.0] - 2026-09-27

### Added
- **Agent-report unit — input parity, paged artifact read-back, ICE filtering,
  honest stop reasons.** Every item below came from a live report by an agent
  that drove the MCP lane through ~70 calls across three sessions; each one
  was reproduced, fixed and re-verified live on this machine.
- **`fill` works as a batch step and as a run step.** The act schema, the
  batch-step schema and the run runtime each carried their own action list —
  and they had drifted: `fill` was schema-rejected inside `act batch` and
  "unknown action: fill" inside `run` (as were eval/pdf/download/collect/
  save/load in batch). The step enum is now DERIVED from one `ACT_ACTIONS`
  list (a unit test locks the derivation), `handle_fill`/`handle_pdf` are
  shared by all three surfaces, and the descriptions say what actually
  works. Verified live: batch fill and run fill against the input fixture.
- **`see artifact="<path>"` — paged read-back of offloaded payloads.** Big
  results go to `artifacts/`; a pure-MCP client with no filesystem access can
  now read the full payload back in char pages (`offset`/`limit`, defaults
  0/20000). Restricted to the artifacts directory (binary artifacts refused
  with a pointer). Every offload message now names the read-back form.
- **Hacker News extraction with the fields that matter:** `extract=auto` on
  news.ycombinator.com returns items with `points`, `author`, `age` and
  `comments` — previously title+url only. Verified live: 30 front-page items.
- **`run`/`batch` steps: `optional: true`** — a step whose failure should not
  halt the sequence (the click that already achieved the goal) reports
  `failed (optional)` and the run continues.
- **`wait` gains a fallback branch and honest condition reporting.** A bare
  `wait text:"X"` now means "wait for this text" (it used to silently fall
  back to a settle wait that always "succeeded"); `else:[...]` runs when the
  condition times out, and the outcome says `→ matched` or `→ timeout Ns →
  else` (`else` on a settle condition errors by name).
- **`collect` names why it stopped:** `feed exhausted (no new items after 2
  scrolls)` / `max=N reached` / `timeout Ns` — the agent can tell whether a
  re-run can get more. Keyless items dedupe by content now instead of being
  re-pushed every scroll.
- **Key chords in `press` — `Control+a`, `Meta+Enter`, `Shift+Tab`.** Full
  modifier sequences: modifier keydowns carry a running bitmask, releases run
  in reverse; shortcut chords carry no text, `Shift+a` types the shifted
  glyph. Lowercase aliases work too (`enter`, `esc`, `space`). This is the
  manual select-all + delete recipe the old build made impossible.
- **`tools/qol_probe/` — the editor-input contract, locked.** A fixture that
  models façade composers (a wrapper textarea + an editor that mounts on
  focus and hides the wrapper), a localStorage draft hydrating 600ms AFTER
  the mount, dead `execCommand` (Lexical-class editors ignore programmatic
  edits), and node churn — plus a runner (26 assertions: the editor contract,
  batch/run fill parity, wait semantics, extract quality) that drives the
  real CLI end to end. Wired into the gate battery.
- **Real-browser lane — `bladebro rb on|off`.** The agent can now drive *your*
  own Chromium-family browser (Chrome, Chromium, Brave, Edge, Vivaldi, Opera)
  with your real profile data on your real display — and with the page-injection
  layer switched **off entirely**. A real environment has no manufactured
  coherence to maintain, and every mask the stealth layer installs is a
  measurable risk: on this lane the correct amount of page patching is zero.
  Everything driver-side still runs — perception, Live Page Model, refs,
  adapters, token efficiency, resource blocking — plus the behavioral layer
  (mouse arcs, typing cadence, pacing, idle hum).
  - **Three mechanisms** (`auto` picks per environment): **clone** (default) —
    imports your profile once into a blade-owned copy (per-process sessions,
    sole-survivor sync-back so the clone ages), runs your real binary on it;
    your browser may stay open and the source profile is never written to.
    **profile** — launches on your live profile (close the browser first;
    branded Google Chrome 136+ refuses CDP on the default user-data dir, so
    use clone/attach there). **attach** — drives a browser that already
    exposes a debug endpoint (`--remote-debugging-port=0`, or Chrome 144+'s
    `chrome://inspect#remote-debugging` approval flow); never owned, never
    shut down.
  - **Commands:** `rb on|off|status|mode <m>|use [browser|--binary <path|auto>]|`
    `profile [key|auto]|visible on|off|idle-hum on|off|idle-shutdown on|off|`
    `refresh|forget|pause|resume` (+ `--json`, `help rb`). Switching restarts
    the daemon; a running MCP/daemon browser is detected as stale at its next
    use and relaunched automatically — no host restart anywhere.
  - **Manual control is first-class:** `rb pause` refuses input dispatch
    (click, type, fill, select, press, scroll, hover, upload), navigation,
    history (back/forward/reload) and downloads, and silences the idle hum;
    reads, waits and eval keep working; `rb resume` hands the wheel back.
  - **Cross-platform discovery** (Linux incl. flatpak/snap profile roots,
    macOS app bundles, Windows per-user installs), profile names from
    `Local State`, and guards for browsers with a profile but no binary.
  - **Verification:** on Linux/Chromium the lane is proven **page-visibly
    identical to stock Chrome** — `oracle.py --lane real` disables the
    EXPECTED table entirely and reports `67 keys: 67 ok, 0 expected,
    0 divergent`; real-lane cold starts (`lane_matrix.py real 5`) assert
    `webdriver=false` and no GL mask; the agent lane is unchanged (audit
    61/61, oracle 0 divergent, three lanes 5/5). Windows/macOS are
    compile-verified (zigbuild ×4) — live checklist pending hardware.
  - **Safety:** `rb on` prints exactly what it uses and how to revert ("the
    agent browses as *you*"; `rb forget` wipes the imported copy);
    `BLADE_RB_DEBUG=1` surfaces the browser's own stderr when a visible launch
    fails. New env: `BLADE_LANE=real|agent` (per-process lane override).
  - **Hardening pass:** a running browser is detected from the right path
    (POSIX `SingletonLock` pid; Windows Chromium's `lockfile` handle — there
    is no `SingletonLock` file on Windows, verified against Chromium source),
    so `profile` mode fails with a named reason instead of a silent singleton
    hand-off; a hand-off that still slips through is reported as such (quick
    exit-0 detection); flatpak is no longer a bogus binary candidate (a
    `/usr/bin/flatpak` entry cannot take Chrome flags — `rb use --binary
    <wrapper>` covers flatpak/nix installs); Opera's Windows profile dir uses
    Roaming (`%APPDATA%`) as Chromium does; absent Windows env vars can no
    longer produce relative candidates; `rb profile <key>` validates against
    the browser's profile list (absolute paths accepted); `rb forget` stops
    the daemon first and still works after the browser was uninstalled.
  - **Attach caveat (measured, Chrome 151):** a browser armed with an
    ephemeral `--remote-debugging-port=0` — and Chrome's
    `chrome://inspect#remote-debugging` approval flow — reports
    `navigator.webdriver=true` itself; a FIXED debug port reports `false`.
    The lane never masks Chrome's own value: it prints the note at attach
    time and the help documents the fixed-port arm as the stealthier one.
  - **Harness guards (`tools/`):** the oracle and the lane matrix now prefer
    the repo build (`target/release/bladebro`) over whatever `bladebro` PATH
    resolves to, print the binary under test, and **refuse `--lane real`**
    when the resolved binary predates the lane (`rb` missing). A stale
    installed binary silently ignored `BLADE_LANE=real` — the run measured
    the agent lane and produced a bogus 15-key "regression" that was caught
    here and traced to exactly that. The agent lanes additionally pin
    `BLADE_LANE=agent` — a live `rb on` config can no longer silently
    redirect them to the user's own browser — and a `mcp-pipe` lane keeps the
    zero-port transport covered.
- **`tools/qol_probe/` now locks the pause contract (S13).** `rb pause` is
  verified end to end: every disruptive path refuses (`act ... url=`
  pre-navs, `see <url>`, `open-tab`/`switch-tab`/`close-tab`, `collect`), the
  page never moves, reads (`see`, `eval`) stay available, and `rb resume`
  restores navigation. Wired into the gate battery.
- **`tools/rb_live/attach_drift.py` — the attach-drift live check.** A scripted
  MCP session against a scratch headless Chromium: attach → `rb off` → the
  session must detach and relaunch on the current lane, the attached browser
  left running and untouched (the live counterpart of the hunt's HIGH fix;
  before it the session kept steering the user's browser). Isolated,
  self-cleaning, exit 0 = the contract holds.
- **Selector addressing — `selector=` reaches controls the ref model cannot
  name, open shadow roots included.** `act click/hover/type/select/clear/
  read/upload/eval` accept CSS (MCP `selector:` + `nth=`, CLI `--selector`,
  and inside `fill` fields / `batch` / `run` steps). The selector searches
  the light DOM **and open shadow roots**; the match is adopted into the
  model by signature, so the action behaves exactly like a ref-addressed
  one — real mouse input, healing, delta + verdict. A hidden-only match
  refuses with the reason and the escape hatch (`act eval (el.click())` for
  controls a site wires in JS) — the reported flow had no option but raw
  synthetic `.click()`. Verified live on reddit: opening a post's overflow
  menu (`dom-changed (+2 −0)`) and reading its items back.
- **Transient menus are a one-call problem now.** `selector=` +
  `batch`/`run` compose: open a dropdown and act on its items in ONE call
  (`[{click, selector}, {see, find}]`), so a page re-render between calls
  cannot eat open UI state (the reported racy open→inspect→act flow).
  Live-verified: open + read the menu in one call.
- **`see find` misses explain themselves.** A miss reports how many matches
  exist but were not addressable, each with the reason (`display:none
  (ancestor li)`, `visibility:hidden`, `zero-size`), how many live in open
  shadow roots, and the programmatic-click hint — the reported case read as
  a flat "not found" while the control provably existed. Text-addressing
  misses carry the same note.
- **Occlusion and no-op diagnostics in verdicts.** A ref click that cannot
  land names what receives it (`(topmost=false - clicks land on
  div#overlay-cover)`); a coordinate click that does nothing reports the
  topmost element at that point (`topmost there: div#overlay-cover`) —
  coordinate clicks used to fail in complete silence.
- **Scoped content reads — `see mode=content scope=eN`.** Exactly one
  element's subtree as markdown, budget honored, control roots included;
  unknown scopes error loudly instead of being silently ignored (the
  reported `scope:"main"` call read the whole page). The reddit comment-area
  truncation marker now points at the cheap check (`find="<text>"`) for
  one-text existence questions.
- **Shadow-DOM editor support end to end.** Effective-editing-host
  resolution descends `shadowRoot.activeElement` chains, so type/clear on a
  shadow-DOM composer reads back the live editor; unverified readbacks name
  the addressed element and point at `act read`.
- **Reddit scores are labeled as what they are.** DOM-sourced feed/comment
  scores emit as `fuzzed_score` with a container note (Reddit's displayed,
  fuzzed values); content-mode points are labeled too — ranking posts on
  silently-fuzzed numbers was the report's data-quality complaint.
- **Instruments.** `tools/qol_probe/` gains S14 + a `shadow.html` fixture
  (selector clicks two shadow roots deep, hidden-only refusal, state-only
  verdict, occlusion naming, one-call batch, scoped reads, budget); the
  three new injected scripts (selector matcher, miss diagnostic, hit probe)
  are `node --check`-guarded like the capture script.

### Fixed
- **Reddit comment trees no longer lose collapsed regions silently.** Empty
  `more` stubs (count 0, no ids — reddit's collapsed-subtree marker) were
  skipped by the recovery pass, yet their parent's own permalink listing
  still serves the whole subtree. Verified live on a thread that returned
  60/81: now 69/81 (the remaining 12 are comments reddit counts but does not
  serve — confirmed across all 7 sorts). The shortfall note now says exactly
  that instead of the ambiguous "(some are deleted or restricted)".
- **`extract=auto` on non-enumerated layouts no longer returns garbage.**
  The structural fallback picked unit-count fragments ("2 units") as item
  titles on listing sites. Item selection now has a substance floor
  (speaking-length text, link, image or price), a card that IS its own
  anchor contributes its href, a price glued into the card text becomes a
  structured `price` field, and a `confidence: "low"` flag + note marks
  fragment-shaped results instead of presenting them as data. Verified on a
  Zillow-shaped fixture (clean titles/urls/prices; the "2 units" group
  loses).
- **The run-abort error now names a mid-run navigation.** A step failing
  after the page navigated (an auto-applying filter click that consumed the
  next step's target) reports the navigation in the error and points at
  `optional: true` — no more bare "step N failed" when the goal was met.
- **`BLADE_PROXY` no longer leaks the real IP through WebRTC.** The launch
  flag and the SDP filter were in place, but a page enumerating its own ICE
  candidates still read the srflx address (verified live: real IP in
  `onicecandidate` with the proxy set). The injection now filters local
  candidate events too — proxy lanes see only mDNS `.local` hosts / relay /
  prflx; without a proxy nothing changes (stock-equivalent, re-verified).
  Residual documented: `getStats()` local-candidate entries.
- **A GL-less host is announced, not silent.** With no WebGL context after
  the ladder, the MCP lane and the daemon prepend a one-time advisory ("no
  WebGL — stock-equivalent on this host; no GL mask is applied"), the launch
  warning says the same, and the ladder retries the native-GL stage once
  before escalating to SwiftShader (broken on boxes whose Vulkan init
  fails) — the one-off `GL-BAD(NULL)` cold start had no retry before.
  Verified live with `--disable-webgl` forcing the full ladder.
- **The composer cascade is gone — type/clear on framework editors are
  verified, honest, and land in the right node.** From a live report on
  Reddit's Lexical composer: `type` "succeeded" while the text piled up in a
  wrapper, `clear` claimed success without emptying anything, and a draft
  hydrating after the mount scrambled the field. Root causes: the old
  `prepare` cleared via `execCommand` (a no-op on framework editors), the
  readback read the ADDRESSED wrapper (the façade) instead of the live
  editor, the "rescue" path wrote the wrapper behind the framework's back,
  and the verdict read stale capture data — three lies compounding into
  duplicate typing. Now:
  - the input path resolves the EFFECTIVE editing host: the focused editor
    wins, and a hidden wrapper adopts its near live editor (check/prepare/
    focus modes);
  - replace semantics run through a VERIFIED clear ladder: JS setter (value
    fields) -> trusted Ctrl+A + Backspace -> the same with the `selectAll`
    editing command -> JS range-select + Backspace -> execCommand;
  - the readback is taken from the live host with a bounded poll, and ONE
    bounded corrective pass fixes a scrambled field (verified clear + one
    retype);
  - the verdict is built from the readback, never from wishful thinking:
    `value="…"` only when actually read, plus `(replaced N chars)`,
    `(landed in eN: the live editor)`, `(after a retry)`, `(settled late)`,
    or an explicit `readback unverified`;
  - `clear` is verified at every rung and never claims what it did not
    prove; a draft that re-hydrates after a verified clear gets one bounded
    re-clear;
  - the JS DOM-overwrite fallback is gone for contenteditables (value fields
    keep a setter rescue only when key events did not register at all);
  - stale wrapper refs heal to hidden text fields (`find_by_text` gained a
    scoped `include_hidden`, used by the ref heal only), so the next action
    still lands in the live editor.
  Live-validated on the Lexical playground (reddit's engine): an 877-char
  welcome text replaced by a verified type, readback exact; clear verified
  empty; and when a content-named editor remounts, the verdict names the
  successor ref so the next call recovers in one step.
- **The worker pipeline no longer freezes: `Runtime.evaluate` against a paused
  service worker deadlocked and stalled every attached worker.** Found from a
  live report — CreepJS's worker card read `lang/timezone/gpu/userAgent/
  device/userAgentData: blocked` and `navigator.serviceWorker.register()
  never settled`. Root cause, measured with an instrumented attach handler
  (`BLADE_DBG_WORKERS=1`): the auto-attach pipeline evaluates the worker patch
  BEFORE resuming a `waitForDebuggerOnStart` target — fine for dedicated
  workers (8/8 attaches eval'd `ok`), but a PAUSED service worker has no
  execution context yet, so the evaluate hangs until the 30s command
  timeout, and during that window every newly attached worker stayed paused
  forever (CreepJS's own probe workers among them — the exact mechanism
  behind the blocked card). Fix: service workers are RESUMED FIRST and
  patched best-effort afterwards; every per-target evaluate is bounded
  (3–5s) so a pathological target can never stall the pipeline; the event
  bus capacity went 4096 → 16384, because a dropped
  `Target.attachedToTarget` leaves its target paused with nothing to
  recover it. Live after the fix: `register()` 112ms, SW `active:true`, all
  five worker-card fields populated — with the coherent Intel GL mask
  inside the worker — `LAGGED 0`, blob workers instant through the whole
  page load (before: multi-second stalls), CreepJS fingerprint complete in
  722ms (was 10s), `✔ service worker passed`.
- **The SharedWorker GL wrapper resolved relative script URLs inside a
  blob: worker, where they cannot resolve** (`importScripts('./creep.js')`
  throws; the worker dies with `onerror` — CreepJS's shared-worker tier was
  dead because of it). The URL is now resolved against the document
  (`new URL(url, document.baseURI)`) before being embedded. Residual,
  software-GL lanes only: the wrapper is a Proxy, so
  `SharedWorker.toString()` loses the name (`function () { [native code] }`
  vs stock's `function SharedWorker() { [native code] }`) — the same
  unavoidable class as the two WebGL `getParameter` lie entries, kept
  because the wrapper is what keeps worker GL coherent with the page mask.
- **Lane switches now take effect on live surfaces — `rb on|off` under a
  running browser actually switches it.** A long-lived MCP or daemon session
  holds its browser, and that browser belongs to the lane it was launched on:
  the old code only re-read the lane at the *next launch*, so `rb on` with a
  live browser did nothing until the browser happened to die (the reported
  "rb on is not working"). Both surfaces now re-check the lane and the launch
  settings (`mode|use|profile|visible` too) on every call: a mismatch shuts
  the old browser down and relaunches on the current lane, and the response
  says so — the MCP prepends a one-line note the agent relays, the daemon
  prefixes the command output. Agent-lane sessions never relaunch for
  real-browser settings that cannot affect them. Live-verified end to end:
  agent→real→agent under a scripted MCP session and under the CLI daemon
  (browser cmdlines switch `/profiles/sess-N` ⇄
  `/realbrowser/<id>/profiles/sess-N --profile-directory=<key>`).
- **Stale-binary advisory.** A process whose binary was replaced on disk
  (self-update, or the rename-swap done while a live process holds the file)
  keeps serving old code, which made two rounds of live-test fixes look like
  they "didn't work" (the process was never running the fixed build). The MCP
  now detects it (Linux: `/proc/self/exe` unlinked, or no longer resolving to
  the invoked `argv[0]`) and prepends a one-time note telling the host to
  restart; the daemon warns once in its responses (`bladebro stop` picks the
  new build up). No false positives — the check stays silent unless the file
  actually moved.
- **MCP now drives Chrome over WebSocket by default — `navigator.webdriver`
  is `false` natively.** The pipe transport (the previous default) makes
  Chrome enable its automation flag, so `navigator.webdriver` reads `true`
  there; the only way to hide it was a JS mask, and lie-engine-style
detectors flag exactly that (measured live: CreepJS `webDriverIsOn: true` →
  33% headless on the MCP lane). WebSocket keeps the native `false` with zero
  patches — the same lane the CLI daemon uses (CreepJS 0%/0%). The native
  route was probed first: `Emulation.setAutomationOverride{enabled:false}`
  is accepted but has no effect on the flag (page- and browser-level), and
  the launch-flag route re-triggers the 56px unsupported-flag infobar, so the
  transport default is the honest fix. `BLADE_TRANSPORT=pipe` opts back into
  the zero-port transport (the mask remains there, and remains lie-visible).
- **WebGL is no longer dead on the MCP/pipe lane.** The pipe transport built its
  Chrome command line without `--ignore-gpu-blocklist`, so on a software-GL
  display Chrome reported "WebGL1/2 blocklisted" and `getContext('webgl')`
  returned null — the reported "no WebGL" anomaly. Both transports now build
  their flags from one pure builder (`launch_args`), so they cannot drift, and
  the launch healthcheck runs the GL ladder (native-GL → SwiftShader) on both,
  warning loudly when even the last stage has no context.
- **`navigator.permissions.query` is byte-native again at every boundary.**
  Zero-arg calls return Chrome's own `TypeError: 1 argument required, but only
  0 present.`, non-object descriptors return `parameter 1 is not of type
  'object'.`, and a wrong receiver is rejected with `Illegal invocation` — the
  relay delegates to the native method first and only rewrites the headless
  `denied` notifications result on real origins.
- **CreepJS: 33% headless / 20% stealth → 0% headless / 0% stealth.** The
  injection used to replace `Function.prototype.toString` with a mask backed by
  a per-realm registry. CreepJS stringifies functions from a *nested-iframe
  realm*, where that registry cannot recognise anything: the real source of
  every patched function leaked, the lie engine flagged all of them, and the
  escalation (`detectProxies`) poisoned unrelated APIs — `hasToStringProxy` and
  `webDriverIsOn` were both consequences, not causes. The mask is gone: see
  "proxy masks" under Changed. Headless-relevant properties now measure clean
  on a 189-property port of CreepJS's own lie engine (2 remaining entries, both
  the WebGL `getParameter` mask on a software-GL lane, documented below).
- **`navigator.webdriver` is `false` on the MCP lane again.** Chrome treats
  `--remote-debugging-pipe` as its automation transport and enables the blink
  AutomationControlled feature for it, so the pipe lane reported
  `navigator.webdriver === true` while the WS lanes reported `false` (measured
  on Chrome 151 against a stock control). The flag that clears it natively
  (`--disable-blink-features=AutomationControlled`) re-triggers Chrome's
  "unsupported command-line flag" infobar — a visible 56px tell that skews
  `innerHeight` (932 vs 988) — so the value is masked on that lane only: a
  proxy over the native getter that delegates first. The WS lanes stay
  native-`false`.
- **Removed `--disable-blink-features=AutomationControlled`.** On Chrome 151 it
  is a no-op for `navigator.webdriver` unless the browser is launched with
  `--enable-automation` (never the case here), and it triggers Chrome's
  "unsupported command-line flag" infobar — a visible 56px in-window tell that
  also skews `innerHeight`. Caught by `tools/diff_oracle` (936 vs 992).
- **Console capture works on Chrome 151.** `console.log` and friends are own
  properties of the console instance there; the hook patched
  `Console.prototype`, so it was shadowed and did nothing (and added a
  prototype property stock Chrome does not have). It now installs where the
  method actually lives.
- **Screen geometry is honest by default.** The virtual display now runs a
  window manager (xfwm4 when installed) and declares a work area
  (`_NET_WORKAREA`: a 40px bottom taskbar), so `outerWidth > innerWidth` and
  `availHeight < height` come from the environment instead of a patched
  `Screen.prototype` getter. The JS mask survives only for WM-less lanes, where
  it self-corrects once the real work area appears.
- **WebGL values stay coherent with the machine.** When the launch healthcheck
  finds a software backend, the mask replays the machine's *real* GPU profile —
  vendor/renderer strings, pinned limits (`MAX_COMBINED_TEXTURE_IMAGE_UNITS` 64,
  `MAX_SAMPLES` 16), HIGH-class precision remap and the hardware extension list
  — so `getParameter`, `getSupportedExtensions` and `getShaderPrecisionFormat`
  agree with each other and with the worker context.
- **Lane switches now take effect on ATTACH sessions too — `rb off` / `rb mode`
  under an attached browser detaches and relaunches.** The drift check only
  considered owned browsers, so a lane switch under an attach session flipped
  the process's lane flag and kept steering the user's browser (a tab opened
  after the flip would even be treated as the agent lane). Now the session
  detaches — the attached browser is never closed, it stays running, untouched
  — and relaunches on the current lane; the response says what happened.
  Verified live on both surfaces (MCP `rb off`, CLI daemon `rb mode clone`,
  attached browser untouched in both). A `rb visible` toggle under attach
  deliberately does not detach: it cannot affect a browser we never launch.
- **`rb pause` now refuses every remaining navigation path.** url=
  pre-navigation (`act ... url=`, run/batch fill/pdf/default steps),
  `see <url>`, tab operations (`open-tab`/`switch-tab`/`close-tab`) and
  `collect` (navigates + auto-scrolls) all bypassed the pause — each is gated
  now, and the pause text lists the full contract. Verified live: five
  bypasses reproduced pre-fix, all five refused post-fix, page untouched,
  reads intact.
- **A drift relaunch note can no longer be swallowed by first-run warming.**
  The warming note overwrote any existing relaunch note, so a lane switch
  onto a fresh home showed only "profile warmed" — the agent never learned
  the lane changed. The notes compose now.
- **Real-lane launches only retry genuine startup deaths.** An endpoint
  timeout (browser running, not answering) was retried once with
  `--no-sandbox` — 20 wasted seconds and a "died at startup" mislabel. The
  retry is gated on a real startup exit now.
- **`rb use --binary <relative path>` is stored absolute.** A later
  daemon/MCP process runs with a different cwd and the relative path silently
  broke there.
- **`rb` browser auto-pick: equal profile recency keeps table order**
  (chromium first) — `max_by_key` returned the last maximum, so a fresh
  machine picked the last table browser; Chrome's internal "System
  Profile"/"Guest Profile" are no longer listed as user profiles (the default
  pick could import an empty, login-less profile).
- **`rb pause` silences the idle hum on the agent lane too** (the pause check
  now runs before the lane branch).
- **The gate harness runs hermetically now.** `tools/diff_oracle/oracle.py` and
  `tools/lane_matrix.py` pinned `BLADE_LANE=agent` but not `BLADE_HOME` — so
  every agent-lane run drove its CLI daemon on the user's **real data dir**
  (`~/.blade`): test session profiles appeared under `profiles/`, knowledge
  stats were written, and the last run left its daemon alive (found as a live
  leak during the review's final sweep; residue quarantined). Both tools now
  use a scratch `BLADE_HOME` (+ `BLADE_NO_WARMING=1` for deterministic
  timings), stop the daemon in a `finally`, and sweep any MCP-killed browser
  children — a gate run can no longer touch the user's data dir.
- **The `dom-changed (+0 −0)` phantom is gone.** A click whose only
  observable effect is attribute-level state reads `dom-changed (state-only:
  N refs (...); no nodes added/removed)`; content-only effects say so; a
  click with no effect at all states the dispatch happened and what was
  tried (`click dispatched via mouse, js, enter ... - no navigation, no observable DOM
  or state change`). Press/hover/coordinate verdicts share the same
  classification. (The report burned two attempts on a plausible-looking
  success string.)
- **Addressing honesty — invalid selectors and out-of-range `nth`.** An
  invalid CSS selector now errors as `invalid selector "…": …` (it used to
  read as a plain "no actionable element matches" because the per-element
  `matches()` try/catch swallowed the parser's SyntaxError); an out-of-range
  `nth` errors with the real count on BOTH the selector and text paths
  (`nth=7 requested but … has only 1 visible match(es) …`) — it used to
  silently fall back to the FIRST match and click that (verified live: both
  paths clicked the wrong element pre-fix, both refuse with the count
  post-fix; `nth` also now gates the form-positional fill fallback).
  Selectors Chrome's parser auto-repairs (`[unclosed`) keep their true
  no-match report.
- **`run` steps honor `selector=` on `read` / `js` / `eval`.** The act
  counterparts resolved selectors; the run runtime's own arms ignored it (a
  missed read died on `stale ref: `, a missed eval on `el is not defined`).
  Both arms now resolve `selector=` (+ `nth=`) first and run against the
  matched element — same handler, same semantics as `act read` / `act eval`
  — with a loud `read step requires 'ref' or 'selector'` when neither is
  given.
- **Scoped reads of `nav` / `aside` / `header` / `footer` roots render
  instead of misfiring.** `see mode=content scope=<ref>` on one of those
  elements skipped its whole subtree (the chrome-tag noise rule applied at
  the root) and misreported "element found but has no readable text" while
  the element visibly had text. The root is now exempt, like the existing
  root exemptions.

### Changed
- **Batch/run step vocabulary is derived, not hand-maintained** (`ACT_ACTIONS`
  in the tool defs; `handle_fill`/`handle_pdf` shared) — the enum drift that
  made `fill` a confusing validation error cannot come back. Tool
  descriptions updated for wait conditions, `optional`, and artifact paging;
  `run` steps navigate with the settle-based wait (same as the batch loop)
  instead of the old blind 500 ms.
- **Tool defs and help teach chords and editor semantics.** The `key` param
  documents chords (`Control+a`, `Meta+Enter`, `Shift+Tab`); the `act`
  description gained an EDITORS line (verified replace, landing notes,
  late-draft catches); `state` storage lists `rm-ls`/`rm-ss`; `help act`
  says `press <key|chord>` and shows the chord example.
- **Launch is back to pre-stealth-v2 speed — with the GL truth check kept.**
  The cold browser-up went 2.35–2.62s (before stealth v2) → 3.01–3.23s, a
  regression Dondai felt as “a bit slower”. The safe half of that is now
  recovered, measured old-vs-new interleaved: Xvfb readiness is event-driven
  (X-socket connect + 25ms survival poll instead of a flat 300ms sleep), the
  window-manager/work-area wait observes `_NET_SUPPORTING_WM_CHECK` + the
  read-back (50ms poll) instead of a blind 400ms + 200ms loop, Chrome’s ready
  poll is 50ms early / 300ms late instead of a flat 300ms, the GL probe polls
  *in-page* (40ms) instead of host-side 200ms sleeps, and it skips a
  redundant `about:blank` navigate when the startup tab is already blank.
  **Cold browser-up: 2.36–2.68s — old-build parity.** The remaining ~1.0–1.2s
  is the GPU stack’s own init (measured: first WebGL context ~1.1s from
  Chrome spawn under this flag set; ~350–400ms in-page even warm) — a
  cross-launch verdict cache was considered and rejected: a stale verdict
  could silently un-mask a software renderer, which is the exact detection
  class this project refuses. `NAV_TIMING=1` now also prints
  `[launch-timing]` phases (profile/display/chrome-spawn/chrome-ready/
  healthcheck).
- **Per-call overhead trimmed and the speed picture re-measured honestly.**
  `realbrowser::config()` caches by (mtime, size) — the `rb` drift check used
  to read + parse `realbrowser.json` twice on every tool call. The frozen
  bench suite (`speed/bench.py`), run old-vs-new interleaved on the same
  minute: navigation/scroll/settle at parity (nav_index 286.5 vs 286.7ms,
  nav_example 296.4 vs 304.5ms — an earlier “nav_example 188→1498ms” read
  was the network: curl TTFB to example.com was 1.2s that hour), click_toggle
  −48ms, flow_pages_run −128ms, real-time ops +1–3ms (the lane-drift checks).
  Artifacts: `speed/results/{old-final,new-final,baseline-b34e0ca}.json`.
- **CLI presentation pass — structure, color, and a hard switch.** All human
  output now flows through one gated style layer (`src/ui`): aligned
  label/value blocks for `rb` (`status`/`on`/`off`/`use`/`profile`), red error
  lines, dim dividers and hints, bold-cyan `help` headers, aligned
  browser/profile tables, and typo suggestions (`bladebro browser use` →
  “did you mean `rb use`?”). Color is ON only when it cannot corrupt a machine
  consumer: stdout is a terminal and `NO_COLOR`/`TERM=dumb` are absent;
  `BLADE_PLAIN=1` is the hard switch, `CLICOLOR_FORCE=1` forces color for
  demos. Piped output (scripts, files, MCP) stays byte-identical plain — the
  same code path, verified at 0 escape bytes off-TTY. `doctor`/`update`/
  `rollback` inherit the same gating (they used to emit ANSI unconditionally).
- **Stealth masks are proxies now (no `toString` patch anywhere).** Every
  installed function or getter is a `Proxy` over the native original with an
  `apply` trap that delegates first — native receiver/argument validation
  (`Illegal invocation`, TypeError text, promise timing) is preserved by
  construction, the trap closure is unreachable from page code, and V8 gives a
  proxy no source text, so it stringifies as `function () { [native code] }`
  in every realm. Own keys stay `{length,name}`, there is no `prototype`, and
  `new` throws — including in the phantom nested-iframe realm CreepJS-class
  lie engines stringify from.
- The notifications relay, the mediaDevices patch and the locale override are
  now installed only when the environment needs them (`BLADE_PERMS=patch|real`
  forces the permissions decision); a headful lane keeps the honest state.
- `bladebro audit`: 36 → 61 vectors — GL-null assertion, permissions parity
  battery, mask-gated GL coherence, worker/iframe propagation, descriptor
  shapes, geometry, UA-CH — plus a cross-restart consistency stamp
  (`~/.blade/audit-stamp.json`) that flags drift in canvas/audio/screen/UA/GL.

### Added
- **`tools/diff_oracle/`** — a differential oracle: the same probe battery runs
  against stock Chrome and Bladebro on the same virtual display, every diff is
  classified as EXPECTED (with a reason) or DIVERGENT, and any divergence
  exits non-zero. This is what caught the removed-flag infobar, the dead
  pipe-lane GL stack and the window-geometry drift; run it before any release.
- `BLADE_DUMP_INJECT=<path>` writes the exact assembled injection (plus
  `<path>.worker.js`) so it can be syntax-linted (`node --check`): a parse
  error silently disables every patch, and the audit's vector score is the only
  other thing that would notice.

## [3.9.11] - 2026-09-25

### Fixed
- **Reddit: the network-security block and the page-load JS challenge are now
  handled end to end — `extract auto` and navigations stop tripping them.**
  Reddit gates its JSON paths (`.json`, `/api/info`, comment listings) on the
  `loid` client token: without it, API requests get the "You've been blocked
  by network security" wall (HTTP 403) instead of JSON, while HTML
  navigations get a hidden auto-submitting JS challenge that sets `loid`.
  The comment sweep now refuses to fire API requests without `loid` (waits
  for the challenge to resolve, and re-serves the page once on a cold
  profile — the challenge auto-solves in ~1s), classifies wall/challenge
  bodies served to API paths as stop-signals (honest partial results + note
  instead of hammering), and adds a human-ish gap between multi-wave sweeps.
  Navigation recognizes both pages: the challenge is waited out (no
  interaction needed — a real browser solves it itself), and the wall gets a
  bounded jittered-reload ladder (its 403 carries `retry-after: 0`; a reload
  clears it in most cases) before any `blocked:` verdict. Detectors are
  regression-tested against fixtures taken from the live pages.
- **Reddit's one-time "Prove your humanity" check is passed automatically.**
  Sessions without the `loid` token get a reCAPTCHA v2 checkbox ("Prove your
  humanity"); bladebro now clicks it once with the normal humanized click
  machinery, waits bounded for the solve (grids bail out — they are not
  solvable in-house and are reported honestly), and the grant is stored in
  the profile, after which the wall does not return. Verified live on a
  fresh profile: first nav → wall → auto-solved → full content with `loid`.

## [3.9.10] - 2026-09-25

### Fixed
- **`npm install -g bladebro` no longer drags the pi agent's whole dependency
  tree.** The pi-extension `peerDependencies` were auto-installed by npm 7+:
  every npm install pulled ~175 extra packages (~437 MB) with install-script
  warnings. Both peers are now `optional` — plain npm installs get exactly
  what they need (~7 MB); `pi install npm:bladebro` is unchanged (pi satisfies
  the peers from its own tree).
- **Daemon lifecycle: no more ghost-daemon multiplication.** `bladebro daemon`
  now checks the socket first and refuses to steal it from a live daemon, and
  a daemon's shutdown removes the socket + pidfile only while it still owns
  them. Before: a stale ("ghost") daemon dying unlinked the *active* daemon's
  socket — the next command spawned yet another daemon and orphaned the
  previous one, self-perpetuating and invisible to `stop`.
- `bladebro … | head` no longer panics ("failed printing to stdout: Broken
  pipe") — CLI-output commands restore the default SIGPIPE; `daemon`/`mcp`
  keep EPIPE as a handled error.
- `bladebro help mcp` works (also `audit`, `update`/`-u`, `doctor`/`-doc`,
  `rollback`/`--rollback`, `-v`/`--version`); the manual and `help --json`
  now list every command. Before: only the 9 CLI commands were covered.
- `doctor`'s Xvfb install hint (said "brew install chromium (Nix)").

## [3.9.9] - 2026-09-25

### Added
- **X.com (Twitter) adapter: `see extract=auto` returns complete threads and
  timelines in ONE call.** Status pages come back as the full conversation — the
  focal post plus every reply and nested reply the ranking returns,
  cursor-paginated while the timeline is not exhausted, thread-ordered with
  depth, author, name, date, full text (note-tweets included), reply/repost/
  like/view counts, media, an `op` flag on the author's own thread, and honest
  `count`/`total`/`complete` fields. Profile, search and home pages return
  their timeline the same way. The adapter reads the page's OWN API traffic
  (the graphql calls the app already makes carry the query id, feature flags
  and auth headers) and replays them from page context — query ids are
  captured from live traffic, never hard-coded, so it self-heals across app
  deploys. When a replay is rejected (X gates some ops behind single-use
  `x-client-transaction-id` headers — search), the adapter falls back to a
  bounded in-page scroll-collect of the rendered timeline: slower, still one
  call, honest note. Promoted tweets are filtered; reply trees include nested
  replies with computed depth. Pure optimization: zero new tools, zero new
  params — `extract=auto` only.
- Page-network introspection: an XHR/fetch ring (last 128 distinct endpoints,
  full URLs, captured auth headers) backs the adapters; media-pipeline segments
  (MSE blobs, HLS/DASH chunks, `blob:`/`data:` URLs) are filtered so playback
  churn can never evict API traffic.
- X.com transient render failures ("Something went wrong. Try reloading.")
  get one bounded reload before extraction.
- Bounded post-navigation re-quiet: SPAs that mount content after network
  quiet no longer return empty shells; the re-check resolves in ~110ms on
  pages with content and is nav-only (interactions stay snappy).

### Changed
- Navigation settle: the network drain is a short confirmation window
  (bounded 800ms) instead of a second full settle cap; chirpy sites (x.com
  keeps ~14 requests in flight) no longer burn multi-second waits — measured
  x.com navs 5.8–7.1s → 2.4–3.6s, profile −60%, quiet pages unchanged
  (example.com 0.6s, reddit/github in the same band).
- Block detection reads a bounded text sample on huge DOMs (was a full-body
  `innerText` read — ~1.4s on heavy SPAs).
- CLI vs MCP parity verified by measurement — same ops, same handlers, same
  latency (nav 0.63s both, `see` 5–7ms both; payload delta is the JSON
  envelope). `help --json` is generated from the same tool definitions the
  MCP server serves (single source, cannot drift).

### Fixed
- **Typing into contenteditable rich editors (x.com composer, Lexical-based
  editors) no longer fails with `Illegal invocation`** — the JS fallback
  applies the native value-setter only to real inputs; contenteditables use
  selection + `execCommand('insertText')` with an InputEvent fallback.
- `act clear` on contenteditable elements now actually clears (was a silent
  no-op); the focus-clear (`prepare`) path does too.
- Page capture records contenteditable text, so `act type` reports the value
  read-back (`outcome: typed → value="…"`) instead of "value empty".

## [3.9.8] - 2026-09-24

### Added
- **Reddit post pages: `see extract=auto` returns the complete comment tree in ONE call.**
  Every comment — collapsed replies included (“1 more reply” / “load more
  comments” are no longer a dead end) — comes back thread-ordered with depth,
  author, score, date, full text, an `op` flag on the submitter’s comments,
  and honest `count`/`total`/`complete` fields. The sweep reads reddit’s own
  JSON endpoints from inside the page (same-origin, same cookies — the
  traffic the web app itself makes), then resolves every “more” region through
  one batched, deduplicated id sweep via concurrent `/api/info` waves, plus
  parent-subtree recovery for regions whose id lists are partial. Rate-limit
  aware (an HTTP 429 stops the sweep instead of hammering, and says so),
  bounded by a request/time budget, and it reports exactly what it got — on a
  5.4k-comment thread: `capped: 1000 of 5450 comments shown (raise limit to
  fetch more)` in 6 requests (~5s). Default returns the whole discussion (all,
  up to 1000; `limit` caps it). Verified live: 27/27 complete on a small
  thread; 217/218 on a 218-comment thread (the one missing is reddit’s own
  deleted-comment accounting — the note says so); depth-7 nesting intact.

### Fixed
- **Element names no longer swallow inline script text.** Reddit comment
  summaries carry an inline `SML.load([...])` script; the name fallback read
  raw `textContent`, so 24 elements were named with script source
  (`button "XtremeGoose • 2d ago SML.load(["28YPyQW8vz",…`). Names now walk
  text nodes with SCRIPT/STYLE/NOSCRIPT/TEMPLATE subtrees skipped — the same
  elements read `button "XtremeGoose • 2d ago"`.
- **`see mode=content` marks its Reddit comment-area truncation** instead of
  silently cutting mid-sentence: `[comment area truncated — extract auto
  returns the full comment tree]`.
- **`extract=auto` reads that land mid-hydration retry when the list is tiny
  (<8 items) and requests are still in flight** — a feed read right after
  navigate returned 3 of ~27 posts; it now settles, re-reads (bounded, 2
  retries), and quiet pages pay zero extra latency.
- **Logs go to stderr.** tracing output (RUST_LOG) wrote to stdout, so a
  `--json` run with RUST_LOG set emitted log lines around the JSON object and
  `bladebro mcp` risked corrupting its JSON-RPC stream. stdout is now a pure
  machine contract.

## [3.9.7] - 2026-09-23

### Fixed
- **Sequential downloads no longer report the previous file (issue #22).**
  `act download url=...` keyed its wait off the newest tracker entry, so while
  a new transfer was still starting it returned the previous download's
  completion metadata (filename + size) — an automated workflow could bind the
  wrong document to the requested URL. The wait is now keyed off a guid
  snapshot taken before the trigger; when several downloads appear, a name
  match against the requested URL wins (Chrome's `name (1).pdf` de-dup suffix
  included). The click-then-`act download` flow keeps the newest pre-existing
  entry as candidate but holds a completed one back for a short grace window,
  so a download whose CDP event trails the click still wins. Verified live:
  sequential downloads each return their own path+size (the 3.9.6 binary
  reproduces the old lag).
- **`see` no longer glues a select's options into its name (issue #21).**
  A `<select>` with no label was named by its whole `textContent` — every
  option concatenated (`"Please select an option Option 1 Option 2"`). The
  name fallback now uses the first option's label (stable across
  interactions, unlike the selected one), and the element line surfaces the
  real choices: `e77 combobox "Field to search" [20 options: »all | astro-ph |
  … | +8 more]` — submitted values shown when they differ from the visible
  text (`Option 1=1`, `France=FR`), the selected option marked `»`, first 12
  inline. The content preview renders selects delimited instead of the old
  unsegmentable blob.
- **`act select` failures list the available options.** The error now carries
  the live option list (`option "nlinnucl-ex" not found. available: all |
  astro-ph | … | nlin | …`), so one retry succeeds without re-dumping the
  page. A failed pick is also no longer misclassified as a missing element —
  that triggered a pointless DOM-drift heal-retry which dropped the list and
  churned the ref.
- **`bladebro audit`'s worker check no longer false-FAILs on a busy machine.**
  The vector suite allowed a blob worker 4s to reply; under cold-start load a
  worker could starve past that and report a spurious
  `FAIL worker-ua: timeout` (35/36 instead of the real 36/36). The window is
  now 10s — a genuinely blocked worker still fails, just with an honest
  window.
- **`extract=auto` list detection could crown a script bundle as "the list".**
  On a hydrating Reddit feed an invisible container won with raw JS source
  (`SML.load([...])`) as the item title. Quality gates now require list items
  to be visible (rendered text, a link, or an image), scoring uses visible
  text only, and ad-post wrappers are skipped — when nothing qualifies the
  result is an honest empty list instead of garbage. A bounded settle+retry
  absorbs hydration races (only while the page is still loading; quiet pages
  pay nothing).
- **GitHub selectors refreshed for the current UI.** Stars/forks now come
  from the counter elements (`#repo-stars-counter-star`,
  `#repo-network-counter`) — the old `a[href$="/stargazers"]` link no longer
  exists; topics read `a[href^="/topics/"]`; issue rows read
  `a[data-testid="issue-pr-title-link"]`, label links and octicon state;
  repo descriptions fall back to `og:description` (repo-slug suffix
  stripped).
- **CLI: every silent failure made loud, every exit code meaningful.** Tool
  errors exit 1 (the old CLI exited 0 on a failed click); usage errors exit 2
  with actionable messages; unknown flags and missing values are hard errors
  instead of being silently dropped (`see --budjet 5` used to read the current
  page and "work"); `help`/`-h` now print to stdout (agents capturing stdout
  got an empty read). `see example.com` treats a bare host as a URL, not a
  mode. `stop` is idempotent (exit 0, waits for teardown, falls back to the
  pid file and terminates a wedged daemon instead of orphaning it); a hung
  daemon call times out with guidance (`BLADE_CMD_TIMEOUT`, default 300s)
  instead of hanging forever; a stale socket is detected and the daemon
  restarted.
- **`act select` honors label addressing** (fixes MCP + CLI): `select "Pet"
  cat` resolved to an EMPTY ref and failed with "stale ref:" — the handler
  now resolves label/role/nth like click/type, and the same fix covers
  batch/run steps.
- **`state set-ls`/`set-ss`/`rm-ls`/`rm-ss` actually store something.** The
  CLI sent the storage key in `key` while the handler reads `name` — every
  write stored an EMPTY key (live `state ls` showed `=dark`).
- **`act upload` sends the file path in `text`** — the field the handler
  reads. The old CLI put it in `path`, so every CLI upload arrived empty
  (caught by the live suite on a real file input).
- **`act fill` accepts a single field spec** (`{"label":"Email","text":"x"}`)
  instead of misreading it as a ref-map entry named "label" ("stale ref:
  label"); the flat ref-map form (`{"e3":"John"}`) still works.
- **`act open-tab`/`state open-tab` normalize bare hosts** like `nav` does —
  a scheme-less URL ("localhost:3000/x") left a stuck about:blank tab — and
  `vision` activates its target before capture, so screenshotting after tab
  churn no longer burns the full CDP timeout. Both reproduced and re-verified
  live.

### Added
- **JS syntax guard for the injected capture script.** A `node --check` test
  (skipped when node is absent — the driver itself never needs it) fails at
  test time on a syntax error in the assembled page script, instead of
  disabling every page operation at runtime.
- **Inline `see` steps in `act batch` and `run`.** A step of `{"action":"see", ...}`
  (mode=content|model|outline, extract, find, budget) reads the page *within*
  the sequence: batch collects outputs under a `read (N):` section, `run` prints
  them inline. One call now navigates, interacts, and extracts — a `while` loop
  with a `see` body reads multiple pages in a single tool call. Budget defaults
  to 3000 chars for step reads. Live-verified: 4-step form flow (navigate →
  type → click → read) and a 3-iteration pagination loop, each in ONE call.
- **Site adapters: purpose-built fast paths for feed/list pages.** `extract=auto`
  now reads known structures directly instead of structural guessing: Reddit
  feeds (title, score, comments, author, subreddit, date, domain, post type,
  submitted URL), Reddit post pages (the comment tree: author, score, depth,
  text), GitHub issue/PR lists (title, number, status, labels, author),
  GitHub repo pages (description, stars, forks, topics), and product detail
  pages (price, original price, rating, reviews, availability, features).
  `see mode=content` gains matching upgrades: repo pages read the live
  stars/forks counters, real topics links and `og:description`; Reddit post
  pages include score/comments in the meta line. Adapters are runtime
  heuristics — zero tool-definition cost; extra fields appear only on pages
  that have them. README has a "Site adapters" section.
- **Domain knowledge fully wired.** Per-domain nav settle timing is sampled
  (EWMA) and gives slow domains settle headroom (cap 2.5–6s); observed
  block pages raise a per-domain bot-risk level, and heavy vendors get a
  longer JS-challenge self-solve window; the agent's resource-block choice
  is remembered per domain and auto-applied on later visits (`state block
  clear` erases it); block detections count in global stats. CLI gains
  `state block [classes|clear]`, and the daemon now persists the knowledge
  base (periodic + on shutdown; `bladebro stop` flushes before it
  acknowledges).
- **CLI: first-class agent surface.** `bladebro help --json` is the single
  self-teaching manual: the same tool schemas as MCP `tools/list` plus
  per-command usage, universal flags, payload conventions, exit codes and
  examples — ONE call teaches the whole CLI (`help <cmd> --json` per
  command). Every `act` action accepts the MCP field names as flags (`--ref
  --label --text --role --nth --key --url --option --condition --timeout
  --submit --block …`), positionals got forgiving (unquoted multi-word values
  join: `act click Sign in` works), big JSON payloads come from `@file` or
  stdin (`-`), and `act batch` / `read` / `open-tab` / `switch-tab` /
  `close-tab` / `state rm-ss` close the remaining action-parity gaps with the
  MCP surface. Vision reports `image_path` in --json (screenshot saved to a
  file, never inline base64).

### Changed
- **Sonic-speed pass — every interactive path ~2–3× faster, stealth intact.**
  Frozen before/after suite (median of 5, same machine, fresh profiles):
  wait-for-settle 580→130ms, click 1381→791ms, click-through-nav 1548→666ms,
  scroll 888→438ms, press 806→468ms, form flow (5 calls) 3396→1739ms, tab
  open 372→107ms, tab switch 77→33ms, real-site nav 1403→197ms; typing
  4596→3057ms for 33 chars (per-keystroke event dispatch is the floor).
  - Human-but-fast timing band: pacing medians ~3× faster (click 500→170,
    type 350→130, hover 400→150ms…) with a 3×-median tail cap so a rare
    log-normal draw can't stall an agent flow; mouse flicks ≤360ms with the
    bezier/overshoot/tremor structure untouched; typing cadence 42–58ms/char.
    Existing installs rescale their `behavior.json` once (versioned
    migration) so old profiles move to the faster band too.
  - Content-aware settle: DOM-quiet window 150→110ms, network-drain grace
    600→280ms; a wait no longer pays a redundant second settle + navigation
    check after its condition already settled (that was ~300ms per wait);
    batch/run navigation waits are settle-based instead of blind 200/500ms
    sleeps.
  - Network tracker hygiene: WebSocket/EventSource connections (which never
    fire a completion) are no longer counted as in-flight, and the stale
    sweep runs on a 1s timer with an 8s horizon — a stuck request can no
    longer pin the counter and tax every settle with its drain plateau.
    (Live-verified with a real open EventSource and a real WebSocket.)
  - `if`/`while` checks confirm absence instead of waiting it out: a false
    condition on a quiet page (no requests in flight) exits in ~0.8s rather
    than burning the full timeout — a false `if` guard drops 5.0s → 0.8s,
    and a finished `while` pagination exits fast (the whole 3-page crawl —
    nav, 3× click+read, exit — is ~3.2s in ONE call). The `wait` action
    keeps full time-based semantics (verified: an unreachable condition
    still consumes its whole budget).
- **CLI `--json` contract is uniform:** one JSON object on stdout for EVERY
  command including failures — `{"ok","is_error","text"}` (+ `"image_path"`
  for vision) — with documented exit codes (`0` ok, `1` command failed, `2`
  usage error). A failed command never yields an empty stdout read.

## [3.9.6] - 2026-09-02

### Fixed
- **`act eval` got console-grade semantics.** IIFEs like `(function(){return 42})()`
  returned `undefined` (a `contains("return")` heuristic silently discarded the
  result) and multi-statement scripts were SyntaxErrors. Now: expression
  wrapper first (CSP-safe, no eval), direct-eval wrapper on parse-time
  SyntaxError — `var x=5; x+7` returns 12, const/arrow/throw all work, and
  side-effectful code never double-runs. window.open returns no longer blow
  up returnByValue; the new popup tab is reported. CLI: `act eval <js> --ref eN`
  now works (the ref was glued into the JS before).
- **Bare URLs navigate everywhere.** `nav example.com`, `act navigate
  localhost:3000`, `see content wikipedia.org` used to fail with "Cannot
  navigate to invalid URL" (CLI silently dropped non-http tokens, CDP needs
  absolute URLs). The shared navigate now adds the scheme: localhost/
  loopback/private IPs and explicit ports default to http://, public hosts to
  https://, existing schemes untouched.
- **Pre-nav heuristic no longer hijacks text args.** The URL positional
  fallthrough misread `act eval el.href` as a navigation to https://el.href.
  Textual actions (type/fill/click/eval/wait/...) are excluded from URL
  pre-navigation, and `see extract auto` no longer navigates to "auto".
- **Sessions guarded on missing origin.** `state save` on an error page
  captured origin null and stored nothing; it now refuses with an actionable
  hint. Session round-trip (cookie + localStorage) verified live.
- **Run/batch step errors name the step.** `step 3 failed: ...` (1-based)
  followed by the current page state, instead of a bare error.

### Added
- **XDG + BLADE_HOME data root (issue #20).** The data directory resolves
  BLADE_HOME → $XDG_STATE_HOME/blade → $HOME/.local/state/blade →
  $HOME/.blade. Migration-safe: an existing ~/.blade install keeps using it;
  state is never split across two dirs. Windows keeps %USERPROFILE%\.blade.
- **Doctor: 13 checks.** New: data-directory resolution (with the reason),
  login-persistence sidecar health (cookie count + file permissions),
  profile hygiene (orphaned session dirs + size, auto-reaped). The profile
  checks now honor BLADE_PROFILE_DIR.

## [3.9.5] - 2026-08-27

### Fixed (proactive hardening — bugs that would surface later)

- **A SIGKILL mid sync-swap no longer wipes the whole template.** The swap
  moves `profile` aside to `.profile.old` before renaming the new copy in; if
  killed between those renames, `.profile.old` is the ONLY surviving copy.
  The reaper used to delete it first thing — annihilating all seasoning
  (history/settings) on exactly the power-loss path persistence protects.
  It now resurrects `.profile.old` when `profile` is missing, and only drops
  it when the template is safe.
- **`__Host-`/`__Secure-` prefix cookies now restore.** Chrome rejects a
  prefixed cookie that carries a `domain` attribute; Bladebro was sending
  one, so logins on security-hardened sites (banks, GitHub's hardened
  sessions) silently never came back. They are now reconstructed from `url`.
- **`--no-daemon` one-shot runs persist logins on exit.** The login snapshot
  at shutdown was daemon/MCP-only, so `state set-cookie` or a scripted login
  in `--no-daemon` mode never survived into the next run. The one-shot owned
  path now snapshots before teardown (never for an external browser).
- **Session cookies (expires = -1) survive a restore.** Sending the literal
  `-1` made Chrome create an already-expired cookie that was dropped on the
  spot; the `expires` field is now omitted for session cookies, so a session
  login actually comes back.
- **A read-only session no longer erases saved logins.** A fresh session
  that ends before navigating captures an empty `getCookies` (injected logins
  only appear once their origin loads); the end-of-session snapshot used to
  overwrite the good sidecar with `[]`, erasing next-run logins. An empty
  snapshot now keeps the last good one.
- **Restore failures are visible.** `Network.setCookies` per-cookie
  rejections are counted and warned on, instead of a silent partial login
  loss.

### Changed
- Login snapshot guard factored out and unit-tested; reaper swap-restore
  logic made hermetic and tested against a temp dir (the old test raced with
  the parallel reaper test on the shared `~/.blade`).

## [3.9.4] - 2026-08-27

### Fixed

- **`--host`/`--port` now work for every CLI tool command** (#16). `state`,
  `see`, `act`, `run`, `nav`, and `vision` connect to an already-running
  Chrome at the requested endpoint instead of silently ignoring the port and
  talking to the daemon / a freshly launched instance. The flags are parsed
  globally by `main.rs` and forwarded into the CLI module, which extracts them
  position-independently. Driving an external browser never starts or owns a
  Chrome (no daemon, no launch, no shutdown), and skips login injection and
  profile warming so a personal browser is never disturbed.

### Added
- `--host <h>` / `--port <p>` documented on the CLI help and `--json` help.
- Regression tests: 4 unit tests for `--host`/`--port` parsing, plus one
  integration test that spins up two distinct mock CDP endpoints and proves
  discovery targets the exact requested port.

## [3.9.3] - 2026-08-26

### Fixed

- **Logins now actually persist across sessions and reboots.** Cookies are
  the thing that keeps you logged in (GitHub, Facebook, etc.), and Chrome
  only flushes them to `Default/Cookies` on its own schedule — a copy of the
  on-disk profile taken while Chrome runs catches a torn, half-committed
  SQLite, so you came back logged out (empty cookie DB, or cookies with
  empty values). Bladebro now snapshots the live, authoritative cookie store
  via CDP (`Network.getCookies`) into `~/.blade/logins.json` on a schedule
  and at shutdown, and re-injects it (`Network.setCookies`) at launch. This
  survives clean shutdowns, SIGKILL, and power loss on every platform, and
  works even when the whole profile is gone.
- **Removed the corrupting hot profile copy.** The 60s periodic sync copied
  the entire live profile every minute (hundreds of MB of disk churn per
  session) while Chrome held un-flushed DBs open — the exact source of the
  torn cookie stores. It is replaced by the small, atomic login snapshot; the
  full profile copy now only runs at clean shutdown, after Chrome has fully
  exited, and is atomic (old template moved aside before the new one is
  renamed in, restored on failure).
- **Stale sync-back lock no longer wedges persistence.** A `.template.lock`
  left by a crashed process used to block every future copy (silent data
  loss). The lock now records its owner pid + timestamp and is broken when
  the owner is dead or stale. Half-finished `.profile.sync` / `.profile.old`
  temp copies are reaped at launch.
- **Login restore handles IP / localhost origins.** CDP `setCookies` silently
  drops cookies targeted by bare-IP `domain`; those are now sent as a `url`
  so localhost and IP-based flows persist too.
- **Windows login loss on exit fixed.** Windows `shutdown_child` uses
  TerminateProcess (no graceful Chrome flush), so logins were always lost on
  exit. Persisting via the CDP snapshot *before* the kill closes that gap.

### Added
- `~/.blade/logins.json` (0600, atomic write): the cross-platform login
  sidecar that survives everything.

## [3.9.2] - 2026-08-25

### Fixed

- **Clicks on container-targeted controls now leaf-forward to a real control.**
  When a click is resolved to an element whose geometric center is empty (a
  nav row, a `role="button"` wrapper, a disclosure trigger), the cursor no
  longer falls on dead space and returns `no-effect`. The click path now
  hit-tests the center and, if it does not land on a native control, finds the
  nearest exposed native control inside the matched element (button, link,
  input, select, textarea) and clicks there instead. Fixes the YouTube
  account-menu button that could silently miss (#15).
- **No-effect click diagnostics now name the resolved target.** The verdict
  reads `no-effect (tried: mouse, js, enter on button [Account menu] ...)`, so
  a wrong-target or avenue problem is distinguishable from a page that
  rejected a well-aimed click. The auto-escalation strategy list (mouse, js,
  enter) is surfaced in the same message.

## [3.9.1] - 2026-08-24

### Stealth
- **WebGL/WebGL2 no longer null on GPU-less (Xvfb) sessions.** Chrome 129+ refuses software WebGL unless both `--enable-unsafe-swiftshader` AND `--ignore-gpu-blocklist` are set (the GPU blocklist alone was holding `getContext` back). Both are now added in headful Linux mode. The GL spoof then masks the real software renderer (llvmpipe) to the machine's actual GPU string. Verified live: `webgl` and `webgl2` now report `ANGLE (Intel, Mesa Intel(R) Graphics (ADL-P GT2), OpenGL ES 3.2)` with `hasExt=true`, in both the main frame and workers.
- **outerWidth diff is non-zero again.** Chrome 129+ exposes `outerWidth`/`innerWidth` as OWN configurable accessors on the window instance, so a `Window.prototype` override was shadowed and never read — `outerWidth` collapsed to `innerWidth` (0 diff, a bot tell). The own accessor is now redefined instead (only when the diff is ≤ 0, so real-desktop values stay native — coherence over noise).
- **Getter `toString` format fixed.** Real V8 accessors stringify as `function get name() { [native code] }` (with `get `). The native-lie mask emitted `function name()` (without it) — a toString-format comparison against any native accessor flagged the tamper. `_defGet`-created accessors are now masked with `function get …`.
- Worker WebGL spoof re-verified: worker `OffscreenCanvas.getContext('webgl')` reports the spoofed Intel renderer, not llvmpipe (CreepJS `hasBadWebGL` surface).

### Added
- `BLADE_CHROME_FLAGS` env var appends raw Chromium flags to the launch (power-user escape hatch for GL/WebGL backend diagnosis).

### Fixed
- `see model` truncation summary is deterministic again. The `…(N more: X link, Y button)` line iterated a HashMap (randomized per process), so it changed between calls. Roles are now sorted by count (desc) then alphabetically. Documented the grammar in the `see` tool description and README.

## [3.9.0] - 2026-08-16

Major reliability upgrade. 26 files changed, 1037 insertions, 397 deletions.

### Added
- `BLADE_NO_WARMING=1` env var to disable first-run profile warming.
- `release.sh` generates `.sha256` checksums for every release binary.

### Stealth
- Console capture marker and mutation counter switched to Symbol-keyed properties (invisible to page scripts).
- Getter naming fixed: `get ` prefix removed from `Function.prototype.toString` output.
- `outerWidth`/`outerHeight` moved to `Window.prototype` (own property was a descriptor-shape tell).
- `visibilityState`/`hidden` moved to `Document.prototype`.
- `permissions.query` delegates to real query, only rewrites the `denied` tell to `prompt`.
- `speechSynthesis.getVoices` patched on prototype, returns fresh arrays per call.
- WebRTC IP handling moved to proxy-only (was breaking legit WebRTC when no proxy is set).
- Error stack normalization removed (was breaking `class X extends Error` subclasses).
- `performance.timing` polyfill removed (fabricated timeline was internally incoherent).
- `cdc_` MutationObserver throttled (was calling `getOwnPropertyNames` on every mutation).
- Workers get pristine `Function.prototype.toString` for the GL spoof patch.
- `WorkerNavigator.language` patched in worker contexts when `BLADE_LOCALE` is set.
- OOPIF auto-attach now resumes ALL targets and injects full stealth into child sessions.
- Mouse path realism: 40-step cap, 650ms time cap, log-normal delays.
- Per-character typing with proper Shift handling, key press duration, and keyChar.

### Reliability
- Dead tab recovery uses browser-level `Target.createTarget` (was sending through dead page session).
- Self-heal after crash only retries idempotent reads. Non-idempotent actions return "outcome UNKNOWN".
- `check_condition` bails fast on browser death (was spinning at 10Hz for full timeout).
- Stale Xvfb display claims from SIGKILLed processes are now reaped.
- `bladebro version` and unknown CLI commands no longer launch Chrome.
- Refs assigned in document order (was hash-map order).
- `switch_tab` retry loop for WS mode.
- All `Mutex::lock().unwrap()` calls changed to poison-recovery pattern.
- Accept-Language header kept in sync when locale changes.
- Page struct constructed before last fallible capture step. Drop aborts background tasks on error.
- UA metadata no longer hand-built with hardcoded GREASE brand.
- Debug commands shut down Chrome+Xvfb after completion.

### False-positive reduction
- Consent banner detection requires visibility check + cookie/consent/gdpr text, skips mega-containers.
- Block detection uses body-length gates. Only JS-challenge types get the 5s self-solve wait.

### Token efficiency
- Vision screenshots >900KB offloaded to artifact files.

### Protocol
- JSON-RPC parse errors return -32700. Non-object requests get -32600. Unknown methods get -32601.

### Security
- Self-updater fail-closed SHA256 verification for releases >= 3.3.0.
- Updater temp file uses unpredictable name with O_EXCL creation.
- Chrome launches with renderer sandbox ON, `--no-sandbox` is fallback only.
- String truncation uses char-boundary-safe `truncate_utf8`.
- `validate_write_path` blocks credential/persistence sinks on all platforms.
- Downloads moved to `~/.blade/downloads` (0700). Screenshots moved to secure artifacts dir.
- Daemon auto-start no longer uses `sh -c`.
- Cookie JS fallback uses `serde_json::to_string`. Cookie values percent-encoded.

### Fixed
- macOS: Navigation no longer blocked by font download dialog (`--disable-remote-fonts` + CSS `@font-face` override). Fixes #9.
- Zero fingerprint seed no longer degenerates the xorshift32 noise PRNG.
- CLI: `see https://example.com content` parses URL first, then mode.
- CLI: `act wait text="Dashboard"` accepts bare positional as condition text.
- CLI: `eval` joins remaining args so unquoted multi-word expressions work.


## [3.3.0] - 2026-08-16

### Added
- `BLADE_NO_WARMING=1` env var to disable first-run profile warming (visits to google.com, github.com, wikipedia.org). Default behavior unchanged.
- `release.sh` now generates and uploads `.sha256` checksum files for every release binary. Self-updater (v3.3.0+) fail-closes when a release ships no checksum.

### Fixed
- Security: Self-updater integrity verification is now fail-closed. For releases >= 3.3.0, a missing or malformed checksum file aborts the update instead of silently skipping verification. Previously, the updater executed downloaded binaries with zero integrity verification in every real deployment.
- Security: Updater temp file now uses an unpredictable name with O_EXCL creation, preventing symlink-based arbitrary file overwrite. The old fixed name (`.bladebro-update-tmp`) was vulnerable to pre-placed symlinks.
- Security: Chrome now launches with the renderer sandbox ON. `--no-sandbox` was previously unconditional, exposing the user's session to any renderer exploit on hostile pages. Falls back to `--no-sandbox` automatically when sandboxed startup fails (root, restricted containers).
- Security: String truncation in URL/error/popup handling now uses char-boundary-safe `truncate_utf8` instead of byte slicing. Malicious pages with multi-byte UTF-8 at the right offset could crash the daemon (remote DoS).
- Security: `validate_write_path` now blocks credential and persistence sinks (`.ssh`, `.gnupg`, `.aws`, `.bashrc`, `.zshrc`, shell startup files, systemd user units, Windows Startup folder) on all platforms, not just Unix system directories.
- Security: Downloads moved from shared `/tmp/bladebro-downloads` (0755) to `~/.blade/downloads` (0700). Screenshots moved from predictable `/tmp/bladebro-screenshot-*` to the secure artifacts directory. Chrome profile directories now have all components chmodded to 0700.
- Security: Daemon auto-start no longer spawns through `sh -c`, eliminating shell injection from install paths containing single quotes.
- Security: Cookie JS fallback now uses `serde_json::to_string` instead of Rust `{:?}` debug formatting, which is not valid JS string escaping.
- macOS: Navigation no longer blocked by "Chrome Helper needs to download the font" system dialog. Chrome now launches with `--disable-remote-fonts` to prevent requesting on-demand CJK fonts (Osaka, STHeiti) from macOS. A CSS `@font-face` override maps these fonts to always-available alternatives (Helvetica/Arial) as a second layer of defense. Fixes #9.

## [3.2.0] - 2026-08-12

### Added
- Context pruning: `act` responses progressively compress after turn 3 on the same page (full → 3K → 500 chars). 54% token reduction over a browsing session with zero capability loss. Counter resets on navigation, `see` calls, and errors. Toggle via `state compress on/off/status` or `BLADE_NO_COMPRESS=1` env var. On by default.

### Fixed
- Security: Unix daemon socket now explicitly set to 0600 permissions (was inheriting umask, which on misconfigured systems let any local user connect and control the browser).
- Security: Session files, fingerprint, knowledge base, and backup directories now created with 0600/0700 permissions (were world-readable, exposing auth cookies and localStorage).
- Security: PDF export path validation blocks writes to system directories (`/etc`, `/usr`, `/bin`, `/sbin`, `/boot`, `/dev`, `/proc`, `/sys`, `/root`, etc.) to prevent path traversal via prompt injection.
- Security: Binary updater now verifies SHA256 hash when a checksum file is available alongside the release asset. Aborts on mismatch.
- Stealth: SharedWorker contexts now receive the WebGL GL spoof via a constructor wrapper on the main page. CDP does not emit `Target.attachedToTarget` for `shared_worker` targets, so the GL spoof is injected by intercepting the `SharedWorker` constructor and creating a blob URL containing the spoof code plus `importScripts(originalUrl)`. Fixes CreepJS `hasSwiftShader` and `hasBadWebGL` detection. Worker contexts also now patch `navigator.language` for locale consistency.

## [3.1.4] - 2026-08-10

### Fixed
- `state set-cookie` no longer fails with "Sanitizing cookie failed". Defaulted `sameSite` to `Lax` (some Chrome versions fail when omitted). Added `document.cookie` JS fallback when CDP `Network.setCookie` fails. All cookie attributes (`domain`, `path`, `secure`, `httpOnly`, `sameSite`) now passed through from MCP and CLI.
- Click-that-navigates no longer times out on non-HTML response pages (e.g. form POST to JSON endpoint). `capture()` now uses a 10s timeout instead of 30s and returns a "loading" capture on timeout instead of erroring. Added 100ms delay after `Page.frameNavigated` to let the new execution context be created before sending `Runtime.evaluate` commands.
- CLI `act fill` now accepts flat JSON object format (`{"e1":"John","e2":"Doe"}`) in addition to the array format (`[{"ref":"e1","text":"John"}]`). The flat object is automatically converted to the array format expected by the handler.

### Changed
- CLI help system rewritten with per-subcommand help: `bladebro help act`, `help see`, `help state`, `help run`, `help vision`, `help daemon`, `help stop`, `help nav`. Each shows detailed args, options, and examples.
- `act type` vs `act fill` distinction clearly documented: `type` = type text into ONE element, `fill` = fill MULTIPLE form fields in ONE call.
- `state set-cookie` CLI now supports `--path`, `--secure`, `--http-only`, `--same-site` flags.

## [3.1.3] - 2026-08-09

### Changed
- CLI auto-daemon: the first CLI command now automatically starts a persistent daemon in the background. Subsequent commands connect to the same daemon, keeping one Chrome instance alive across all commands. No need to manually run `bladebro daemon` first. The agent just runs commands and they work efficiently. Use `--no-daemon` to force one-shot mode.

## [3.1.2] - 2026-08-09

### Fixed
- CLI one-shot mode: Chrome + Xvfb now always cleaned up on error paths. Previously, if any step between Browser::launch and browser.shutdown failed, the ? operator would early-return and Chrome would be orphaned.
- CLI daemon: signal handling added (SIGTERM/SIGINT/SIGHUP). Previously, kill or Ctrl+C would kill the daemon but leave Chrome + Xvfb running.
- CLI daemon: launch_browser now cleans up Chrome on partial failure.
- CLI daemon: send_to_daemon error now falls back to one-shot mode.
- CLI daemon: periodic profile sync (every 60s) added, matching the MCP server.
- CLI vision: screenshot path uses timestamp instead of PID, preventing overwrites in daemon mode.
- MCP server: launch_browser now cleans up Chrome on partial failure for both WS and pipe transports.

## [3.1.1] - 2026-08-09

### Added
- `bladebro help --json` returns structured tool definitions, CLI command mapping, and flags as JSON. This is the CLI equivalent of MCP `tools/list`. An AI agent calls it once to discover the full interface, then uses `--json` on every command for structured output.

## [3.1.0] - 2026-08-09

### Added
- First-class CLI with the same power as the MCP server. All 5 tools (act, see, state, run, vision) available from the command line.
- Daemon mode: `bladebro daemon` starts a persistent Chrome session via Unix socket. Subsequent commands connect to the daemon, keeping Chrome alive across commands. Same lifecycle as MCP (lazy launch, self-healing, idle timeout, reaper).
- One-shot mode: if no daemon is running, each command launches Chrome, runs, and exits. `--no-daemon` flag forces one-shot.
- `--json` flag for structured output optimized for AI agents. Human-readable by default.
- Shared dispatch: CLI calls the exact same handler functions as the MCP server. Any feature update auto-propagates to both surfaces. Zero maintenance overhead.
- Auto-detect: CLI auto-detects if a daemon is running and connects to it. Falls back to one-shot if not.
- Self-healing: if Chrome crashes mid-session, the daemon relaunches it automatically. The CLI never sees "browser connection closed".

## [3.0.28] - 2026-08-09

### Added
- Linux ARM64 (aarch64) support. New `bladebro-linux-arm64` npm package, cross-compiled via cargo-zigbuild. Published to npm and GitHub releases with both new (`bladebro-linux-arm64`) and legacy (`bladebro-linux-aarch64`) naming.
- Mali and Adreno GPU profiles for ARM systems. `BLADE_GPU=mali` and `BLADE_GPU=adreno` env var overrides.
- Architecture-aware GPU fallback: on aarch64, defaults to Mali-G78 instead of Intel UHD 630 (which would be a fingerprint inconsistency on ARM).
- Architecture-aware UA fallback: on aarch64, the fallback User-Agent string correctly reports `Linux aarch64` instead of `Linux x86_64`.

### Changed
- `BLADE_GPU` env var now accepts `mali` and `adreno` in addition to `intel`, `amd`, `nvidia`.
- Platform table in README now includes a status column. Linux ARM64 is marked "not live-verified" — cross-compiled but needs community testing on real ARM hardware.

## [3.0.27] - 2026-08-08

### Fixed
- JS challenge pages (Reddit, Cloudflare) no longer trigger false block reports. The browser solves these challenges automatically, but the challenge page would settle and be captured before the JS finished computing. Now waits up to 5s for either a URL redirect or the block to disappear before reporting a block.
- `detect_block` no longer false-positives on pages that include reCAPTCHA for login/signup but are not actually blocked (e.g. Reddit's normal pages).

## [3.0.26] - 2026-08-08

### Changed
- Republished as a version bump of v3.0.25 (no functional changes).

## [3.0.25] - 2026-08-08

### Fixed
- Session profile state (cookies, localStorage) is now synced back to the persistent template when the reaper cleans up dead sessions. Previously, sessions that were killed without graceful shutdown (SIGKILL, crash, or Windows process termination) lost all their state because the reaper deleted the session directory without merging its contents back to the template.


## [3.0.24] - 2026-08-08

### Changed

- **License switched from AGPL-3.0 to Apache-2.0**: Unlocks enterprise adoption (Google, Apple, and most Fortune 500 companies ban AGPL in their codebases). Apache-2.0 is the industry standard for infrastructure tools (Kubernetes, Playwright, TensorFlow) and includes a patent grant that protects contributors and users. The SaaS exploitation scenario AGPL protected against is not applicable to a local browser driver tool.

## [3.0.23] - 2026-08-07

### Changed

- **Dynamic GPU detection for WebGL spoof**: Instead of hardcoding Intel UHD 630 for every GPU-less environment, Bladebro now detects the real GPU via `lspci` on Linux and generates a matching WebGL profile with the correct ANGLE renderer string and GL capability limits. Supports Intel (UHD 630, Iris Xe, Alder Lake, Tiger Lake, Skylake, Haswell), AMD (Radeon), and NVIDIA (GeForce). Falls back to Intel UHD 630 when `lspci` is unavailable (Docker without pciutils). Override with `BLADE_GPU=intel|amd|nvidia`.

### Fixed

- **WebGL renderer string no longer hardcoded**: Previously every headless/Xvfb instance claimed "Intel UHD 630 (CFL GT2)" regardless of the host's actual GPU. Now a machine with Alder Lake-P reports "Mesa Intel(R) Graphics (ADL-P GT2)" — matching the real hardware.
## [3.0.22] - 2026-08-07

### Stealth hardening

- **Worker GL spoof**: WebGL parameters in Worker/ServiceWorker contexts
  now match the main page (was leaking real SwiftShader renderer — a major
  detection vector for CreepJS `hasBadWebGL` and Pixelscan)
- **GL capability limits**: MAX_TEXTURE_SIZE, MAX_VIEWPORT_DIMS,
  MAX_RENDERBUFFER_SIZE, MAX_CUBE_MAP_TEXTURE_SIZE spoofed to 16384
  (SwiftShader reported 8192 — an immediate inconsistency flag)
- **ALIASED_POINT_SIZE_RANGE**: spoofed to [1,255] (SwiftShader reported
  [1,1] — a dead giveaway)
- **ALIASED_LINE_WIDTH_RANGE**: spoofed to [1,1024] (SwiftShader: [1,1023])
- **MAX_VERTEX_TEXTURE_IMAGE_UNITS**: spoofed to 16 (SwiftShader: 64)
- **Renderer string**: Linux/Mesa format `OpenGL ES 3.2` (was macOS
  `OpenGL 4.1` — platform mismatch on Linux)
- **Worker GL injection**: via CDP `Target.setAutoAttach` (invisible to
  page JS — no Worker constructor patching that broke sites)
- **Scheduling API**: fixed data descriptor to accessor property (was
  detectable via `Object.getOwnPropertyDescriptor`)
- **Scheduling API**: inner functions now registered with native-lie
  toString masking
- **WebRTC**: `addIceCandidate` now filters host candidates (was only
  filtering `createOffer`/`createAnswer` — trickle ICE still leaked)
- **Error constructor**: `stackTraceLimit` and `length` now preserved
  (were missing — detectable via static property check)
- Removed dead iframe stealth code (no-op `_origAttachShadow` assignment)
## [3.0.21] - 2026-08-07

### Added

- **Custom TUI rendering for pi agent**: Tool calls and results now render with custom formatting in the pi TUI. `renderCall` shows clean, minimal display (e.g. `act navigate → url`, `see model`, `state cookies`) with themed colors. `renderResult` shows output with outcome lines in accent color, warnings in warning color, truncated with expand hint.

## [3.0.20] - 2026-08-07

### Changed

- **Speed optimization across all tools**: Reduced per-action latency by tightening wait/settle/sleep timings without sacrificing stealth or quality. DOM settle poll interval 150ms→60ms, quiet threshold 300ms→150ms. Network drain GRACE 1200ms→600ms, poll 80ms→50ms. Click nav timeout 500ms→200ms, click settle 3s→2s. Post-action settle timeouts: Press/Select/Scroll/Hover 2-3s→1s, default 5s→3s. Removed redundant 300ms hover pre-sleep (settle handles it). Fill submit sleep 300ms→100ms. JS click fallback sleep 500ms→200ms. Batch auto-settle 500ms→200ms. Wait condition poll 300ms→100ms. Pacing medians reduced (click 800→500ms, type 500→350ms, scroll 400→250ms, back 1500→800ms, hover 600→400ms). Measured improvements: back 6x, scroll 4.6x, click 2x, hover 2.5x, see model 5-10x.
- **Faster typing via Input.insertText**: Bulk text entry using Chrome's IME input path (one CDP call for the entire string) instead of per-character keyDown/keyUp (2 CDP calls per char). Falls back to per-character key events if insertText fails. Typing cadence median 90ms→55ms. Measured: typing 5.09s→1.09s (4.7x faster).

### Fixed

- **Suppress MCP startup noise**: Removed startup banner `eprintln!` from the binary. Default to `warn` log level (not `bladebro=info`) in MCP mode so tracing info logs don't leak to the agent TUI. Extension stderr filter now only forwards errors/warnings, not info lines.

## [3.0.19] - 2026-08-07

### Fixed

- **Ad content filtering in content extraction**: `capture_content` (navigate content preview) and `capture_markdown` (`see mode=content`) now strip ad elements before extracting text. Ad containers, ad labels, ad feedback UI, sponsored content, and DFP/AdSense elements are removed via CSS selectors (`[class*='dfp']`, `[class*='advert']`, `[class*='sponsored']`, `[data-ad]`, `[class*='ad-feedback']`, `[class*='ads-label']`, `[class*='mol-ads']`, `ins.adsbygoogle`, etc.) in `capture_content`, and via an `isAd()` check in the `toMd` walk in `capture_markdown`. Refs and delta are unaffected — only the content text is cleaned. Previously, ad-heavy pages (CNN, Daily Mail, Newsweek) leaked ad feedback text and ad labels into the content preview and markdown extraction.

## [3.0.17] - 2026-08-06

### Fixed

- **Eval variable leakage**: `act eval` now always wraps JS in an IIFE, preventing `const`/`let` declarations from leaking to global scope. Previously, running `const posts = [...]` in one eval call caused `Identifier 'posts' has already been declared` in the next. Expressions without `return` are auto-wrapped with `return(...)`.
- **Fill submit button reliability**: `act fill` now waits 300ms after filling fields before clicking submit (lets field validation settle). If the mouse click on the submit button has no effect, it automatically falls back to `el.click()` via JS. Previously, submit buttons that don't respond to CDP mouse events required a manual `eval` workaround.
- **Batch auto-settle**: `act batch` now detects when a step causes navigation and automatically waits 500ms + recaptures the model before the next step. This prevents the next step from acting on a half-rendered SPA page. `run` (execute_step) gets the same treatment for navigate and regular action steps.

### Changed

- **Tool definitions clarified**: `fill` description now explicitly states it REQUIRES a `fields` array (not `ref`+`text` at top level). `batch` description advises using `text`/`label` addressing in steps instead of `ref` (refs go stale after navigation). `see` description adds eval guidance (variables are auto-scoped). `submit` schema notes JS click fallback.

## [3.0.16] - 2026-08-06

### Changed

- **Navigate returns content preview**: `act navigate` now returns a 1500-char content snapshot alongside the element refs, eliminating the `navigate → see` two-call pattern for most tasks. The agent gets enough to act AND read in one response.
- **Click navigation returns content preview**: When a click triggers a page navigation, the response now includes a content preview of the new page, eliminating the `click → see` pattern.
- **Extract inline threshold raised**: `see extract=auto` now returns results inline up to 12KB (was 6KB), and `act collect` returns inline up to 12KB. Eliminates the `extract → read file` pattern for most real-world extractions. Preview length increased from 600 to 1000 chars.
- **Eval inline cap raised**: `act eval` results now return inline up to 8KB (was 4KB), reducing file-offload for common eval use cases.
- **Navigate element budget increased**: 2000 → 3000 chars, showing more actionable elements on dense pages without a separate `see` call.
- **Tool definitions rewritten for efficiency**: `act` description now notes navigate returns content preview (skip `see`). `see` description now strongly recommends `extract=auto` for structured list data before clicking into items, and guides toward `scope` and `budget` for focused reading. `state` description notes `open-tab` returns the tab ID.

## [3.0.15] - 2026-08-06

### Added

- **Shopping-aware auto-extract**: `see extract=auto` now extracts product-specific fields from e-commerce listing pages: rating, review count, availability, original (strikethrough) price, and sponsored/ad flag. Works universally across all shopping sites. Existing fields (title, url, image, price, date, description) are unchanged.
- **Single-product fallback in auto-extract**: When `extract=auto` is called on a product detail page (no repeated list structure), the driver now detects the product page and extracts structured product data (title, price, original price, rating, reviews, availability, features, image) as a single-item result. Previously returned "no repeated list found" on product pages.
- **Product page content extraction**: `see mode=content` on product detail pages now returns a focused product summary (title, price, rating, availability, key features, image) instead of the full page text. Saves 80-90% tokens on large e-commerce product pages. Falls back to existing content extraction for non-product pages.
- **Pre-seeded consent knowledge for major e-commerce sites**: Known consent dialog selectors for major shopping domains are pre-seeded at trust threshold on first load, so consent banners are auto-dismissed on the first visit without learning. Never overwrites user-learned data.
- **Reddit-aware auto-extract**: `see extract=auto` on Reddit now extracts platform-specific fields: score (upvotes), comment count, author (u/username), and subreddit (r/subreddit). Reads `shreddit-post` element attributes directly for accurate data extraction through shadow DOM. Post titles and URLs are correctly identified as post titles and Reddit comment links, not external link URLs. Previously, Reddit posts had shopping fields (rating, reviews) that were false positives.
- **Reddit post detail content extraction**: `see mode=content` on Reddit post pages (URLs containing `/comments/`) now returns a focused summary with post title, subreddit and author metadata, and the post body plus top comments. Ads and promoted content are filtered out.
- **GitHub-aware auto-extract**: `see extract=auto` on GitHub now extracts platform-specific fields: star count, fork count, stars-today (trending), issue/PR number, labels, and status (open/closed). Previously, GitHub items had shopping fields (rating) that were false positives from star-count elements.
- **GitHub repo page content extraction**: `see mode=content` on GitHub repository pages now returns a focused summary with repo name, description, star and fork counts, topics, and README preview instead of the full page dump (file listing, sponsor info, etc.).
- **Site-conditional field extraction**: Auto-extract now detects the site (Reddit, GitHub, or shopping) and applies only the relevant field extractors. Shopping fields (rating, reviews, availability) no longer fire on Reddit or GitHub, eliminating false-positive fields from star buttons, vote counts, and timestamp elements.
- **Isolated world for DOM operations**: DOM queries can now run in an isolated execution world (`Page.createIsolatedWorld`) that is invisible to main-world anti-bot scripts. Patched DOM methods and `Error.stack` traps in the page's JavaScript cannot observe Bladebro's operations. The context is lazily created and reset on navigation.

### Changed

- **Mouse events now include movementX/movementY deltas**: All `Input.dispatchMouseEvent` calls (clicks, moves, idle hum) now calculate and include `movementX`/`movementY` coordinate deltas. Behavioral biometric systems (PerimeterX/HUMAN, DataDome, Kasada) track these deltas; missing or always-zero values were an instant bot flag. A shared last-mouse-position tracker on the Page struct maintains continuity between action dispatch and idle hum.
- **Mouse micro-tremors before clicks**: 2-4 tiny jitter points (1-3px gaussian displacement) are now dispatched before each click, simulating involuntary hand tremors. A perfectly stationary cursor before a click is a bot signal.
- **Key press duration is now non-zero**: 40-110ms delay between `keyDown` and `keyUp` events, matching real human key hold times. Previously keyDown and keyUp were dispatched with zero delay.
- **Error constructor masked by native-lie registry**: The patched `Error` constructor is now registered in the lie registry so `Error.toString()` returns `[native code]`. Previously the constructor itself was a detection vector.
- **Console hooks moved to Console.prototype**: Console method hooks (log, info, warn, error, debug) are now installed on `Console.prototype` instead of the `console` instance. `Object.getOwnPropertyDescriptor(console, 'log')` now returns `undefined`, matching real Chrome. Own properties on the console instance were a detection signal.
- **Removed navigator.presentation fake**: The fake `navigator.presentation` object (a plain `{}` set via `defineProperty`) created a detectable data descriptor. Real Chrome only exposes this on HTTPS origins; missing it is normal and less suspicious than a wrong-shaped object.
- **Price regex now supports decimal commas**: European price formats are now matched in auto-extract. Previously only decimal points were matched.

## [3.0.14] - 2026-08-06

### Added

- **Self-improving domain knowledge base**: Bladebro now learns from every session and compounds with use. Per-domain consent dialog selectors are learned from successful dismissals and auto-applied on subsequent visits (confidence-scored, learn-only-from-success). Visit tracking and global stats persist across restarts. Stored in `~/.blade/knowledge/domains/`.
- **Behavioral fingerprint persistence**: Biometric parameters (click precision, mouse curvature, typing speed, inter-action gaps, idle hum interval) are generated once per installation and reused forever. The browser now maintains a consistent behavioral identity across sessions. Stored in `~/.blade/knowledge/behavior.json`.

### Changed

- **Biometrics now use persistent profile**: All hardcoded behavioral parameters in `biometrics.rs` and `hum.rs` now read from the `BehavioralProfile` static, loaded once via `LazyLock`. Same installation, same personality, every session.


## [3.0.13] - 2026-08-05

### Added

- **Native pi agent support**: `pi install npm:bladebro` registers all 5 tools natively in the pi coding agent. A TypeScript extension spawns the binary as a stdio MCP subprocess, discovers tools via `tools/list`, and registers them via `pi.registerTool()`. No MCP adapter, no config files, no proxy tool. Tool definitions come from the binary at startup — auto-adapts to any tool def changes with zero extension maintenance. Auto-updates via `pi update --extensions`.
- **Label addressing for click and hover**: `act click label="Submit"` and `act hover label="Menu"` now work, same as `type` and `fill`. Previously only `text` was supported for click/hover targeting.

### Fixed

- **User-Agent hardcoded to Linux x86_64 + stale Chrome version**: On macOS/Windows the UA reported Linux, a fingerprint mismatch. Now reads the real UA from the browser at attach time, only overrides when headless ("HeadlessChrome" detected), preserving the real Chrome version and OS platform.
- **Windows Chrome discovery missing per-user install path**: Chrome installed without admin rights goes to `%LOCALAPPDATA%\Google\Chrome\Application\chrome.exe`, which was not checked. Added.
- **Unknown wait condition silently returned true**: A typo in `condition` fell through to the settle path and returned true, giving a false positive. Unknown conditions now return false.
- **Update check fails when GitHub API rate-limited**: Version checks and updates now use non-rate-limited sources (github.com releases redirect + npm registry) instead of the GitHub API (60 req/hr unauthenticated). No API key needed.
- **npm optionalDependencies version mismatch**: Platform packages were pinned to 3.0.5 in the meta package. Now synced to the current version.

### Changed

- **License switched from MIT to AGPL-3.0**: Protects against SaaS exploitation while remaining fully open source. Internal use is unrestricted. Network-facing service deployments must share modified source.


## [3.0.12] - 2026-08-04

### Security

- **JS injection fix in condition evaluation**: The `wait condition=element` path used manual quote escaping that missed backslash escaping, allowing a crafted query to break out of the JS string literal. Replaced with `serde_json::to_string` for proper escaping of all special characters.

### Fixed

- **Debug print removed from ref stabilizer**: A `DEBUG stabilize` `eprintln!` was dumping internal fingerprint data to stderr on every page capture. Removed — it was a data leak and a performance bottleneck on capture-heavy pages.
- **Profile cache dir typo**: `DawnGraphiteCache` had a leading space in the skip list (`" DawnGraphiteCache"`), meaning it was never skipped during profile copy. This bloated the seasoned profile with GPU shader cache data. Fixed.
- **Action state not reset on error**: `is_busy` was set to `true` before action dispatch but never reset to `false` on error paths (stale ref, element not found, CDP failure). This permanently disabled the idle-hum background task after any action error, degrading stealth for the rest of the session. Now resets on all error paths.
- **Block config tracking**: Resource blocking configuration was only tracked once (when `block_classes.is_none()`), so changes after the first detection weren't preserved across Chrome relaunches. Now syncs from the current page state on every tool call.
- **Filtered view count**: The "more matching" count in `see filter=...` used `out.lines().count()` (all output lines including header) instead of counting only printed element lines. Fixed with an explicit counter.
- **Dead code in collect dedup**: The `collect` loop referenced the `text` field for deduplication, which was removed in v3.0.11. Cleaned up.
- **Empty query validation**: `find_by_text` with an empty or whitespace-only query previously matched every element on the page. Now returns a clear error.
- **Async JS conditions not awaited**: `wait condition=js` was missing `awaitPromise: true` in the `Runtime.evaluate` call, so async JS expressions (returning a Promise) would resolve to a Promise object instead of the awaited value. Fixed.
- **URL normalization for idempotent navigate**: `normalize_url` did not strip default ports (`:443` for HTTPS, `:80` for HTTP), so navigating to `https://example.com:443` when already on `https://example.com` triggered an unnecessary reload. Fixed.

## [3.0.11] - 2026-08-04

### Fixed

- **Label matching for unnamed inputs**: The `name()` function now checks HTML `autocomplete` attribute (W3C standard), HTML `name` attribute (humanized), and input `type` (password/email/search/tel/url). Forms that previously showed `(unnamed)` now show their HTML name or type. HN login: `e2 textbox "acct"` and `e6 textbox "password"` instead of `(unnamed)`.
- **Alias-based label addressing**: `resolve_text_target` now maps common field synonyms: username\u2194acct/user/login/uid, password\u2192pw/passwd/pwd, email\u2192mail, search\u2192query, phone\u2192tel. `label="username"` resolves to `name="acct"` via alias matching. Also matches by HTML input type (query "password" matches `type="password"`).
- **Positional fallback for forms**: When no match is found by name, alias, or type, the resolver picks the first non-password textbox for username-like queries and the password-typed input for password queries.
- **Auto-extract noise removed**: Removed the noisy `text` field that duplicated title content. Price regex now requires a currency symbol (no more false positives from bare decimal numbers). Date extraction only searches non-title text. Added a `description` field that extracts non-link, non-heading text only when substantially different from the title.

### Changed

- **Auto-extract field order**: title (heading \u2192 longest link \u2192 first sentence) \u2192 url \u2192 image \u2192 price \u2192 date \u2192 description. Clean, typed, deduplicated.

## [3.0.10] - 2026-08-04

### Fixed

- **navigate response balanced**: Now returns top interactive elements (budget 2000 chars) instead of either the full ~9KB ref tree or a bare one-liner. Agent gets enough refs to act on common pages (login forms, search bars, main links) without a separate `see` call, while still being 4.7x smaller than before. Landmarks (nav/footer) are folded to one-liners.

## [3.0.9] - 2026-08-04

### Added

- **`see mode=content`**: Semantic content extraction. Finds the main content area (semantic HTML5, text density analysis) and converts it to clean, token-efficient markdown. Headings, links, lists, code blocks, tables, blockquotes, and images are preserved. Navigation, footers, sidebars, and ads are stripped. For reading pages, not acting on them.
- **`see mode=outline`**: Ultra-minimal page structure. Returns just the page title and heading hierarchy. ~50-200 bytes typically. For "what is on this page" without reading everything.

### Changed

- **`act navigate` response slimmed**: Navigate now returns a one-line summary (URL, title, actionable element count) instead of the full ref tree (~9KB). 78x reduction. The agent calls `see mode=model` for interactive elements, `see mode=content` to read, or `see mode=outline` for headings.
- **`see` tool description**: Now documents three read modes (content, outline, model) with clear guidance on when to use each.
- **`act` tool description**: Updated to note that navigate returns a slim summary.

### Token Efficiency

- Reading a page: navigate (200 chars) + see mode=content (2000 chars) = 2200 chars total. Previously: navigate alone was ~9000 chars.
- "What's on this page": navigate (200 chars) + see mode=outline (360 chars) = 560 chars. Previously: ~9000 chars. 16x reduction.
- Interactive elements: see mode=model (1000 chars) — same as before, for when the agent needs to click/type.

## [3.0.8] - 2026-08-04

### Added

- **Fingerprint seed persistence**: The stealth seed (drives canvas/audio noise, fingerprint-derived values) is now generated once and stored in `~/.blade/.fingerprint.json`. Subsequent sessions reuse the same seed, so canvas/audio fingerprints stay stable across visits. Sites tracking fingerprint consistency see the same device, not a new one each launch.
- **Profile warming**: On first run only, Bladebro auto-visits 3 top sites (Google, GitHub, Wikipedia) to seed HTTP cache, HSTS, cookies, and browsing history. The profile starts looking like a real used browser instead of a blank slate. Runs once, takes ~4-6 seconds, never repeats (unless the profile is deleted).
- **Periodic profile sync-back**: Every 60 seconds while Chrome is alive, the session profile is synced to the template. SIGKILL or crash only loses up to 60 seconds of state instead of everything since the last graceful shutdown.
- **Proxy/timezone/locale consistency warnings**: If `BLADE_PROXY`, `BLADE_TZ`, or `BLADE_LOCALE` changes between sessions, a warning is printed. A browser that switches IP or timezone between visits is a strong bot signal.

### Changed

- **Profile copy cache pruning**: `Cache`, `Code Cache`, `GPUCache`, `blob_storage`, and shader cache directories are now skipped during profile copy. Profile size dropped from ~850 MB to ~3 MB, making Chrome launch significantly faster.
- **Profile copy depth limit**: Increased from 4 to 6 levels to capture deeply nested seasoning-relevant data (IndexedDB, WebStorage).
- **Fingerprint seed entropy**: Seeds are now generated from `/dev/urandom` on Unix (was time-based), providing better entropy.

### Fixed

- **Corrupted fingerprint recovery**: If `~/.blade/.fingerprint.json` is corrupted or unreadable, a new seed is generated automatically instead of crashing.
- **Re-warming on profile deletion**: If the template profile is manually deleted, the warming marker is reset and warming runs again on next launch.

## [3.0.7] - 2026-08-04

### Fixed

- **del-cookie now works**: CDP `Network.deleteCookies` requires `url` or `domain`; both are now passed (from args or current page URL). Added `domain` param to the state schema.
- **Label-based addressing works for iframe content**: `resolve_text_target` now searches the Live Page Model first (all elements from all frames) before falling back to live DOM search. Fixes the delta-shows-label-but-addressing-fails class of bugs.
- **window.open popups no longer swallowed**: Added `--disable-popup-blocking` launch flag. After eval, new page targets are detected and reported to the agent.
- **Idle shutdown no longer nukes state**: Timeout increased from 5 to 10 minutes. Resource-blocking config is now tracked and automatically restored after a relaunch.
- **find returns up to 30 matches** (was capped at 5, causing agents to draw wrong conclusions about page contents).
- **extract=forms searches iframes**: Forms inside iframes (e.g. W3Schools TryIt) are now extracted. Label detection improved: checks `<label for>`, `aria-label`, `aria-labelledby`, `placeholder`, and wrapping `<label>`.
- **Auto-extract no longer grabs CSS on SPAs**: Added SKIP_TAGS filter that excludes `<style>`, `<script>`, `<head>`, `<noscript>`, `<svg>`, `<template>` from the container search.
- **PDFs download instead of opening in viewer**: Added `--disable-features=PdfPlugin` launch flag. `navigator.pdfViewerEnabled` is patched to `true` to maintain fingerprint consistency.
- **eval handles top-level `return`**: Bare `return` statements are auto-wrapped in an IIFE. No more `SyntaxError: Illegal return statement`.
- **batch continues through navigation**: Steps that trigger navigation no longer halt the batch. Subsequent steps act on the new page with fresh refs. Batch only stops on actual errors.
- **cookies filtered by domain**: The `cookies` state op now uses the current page URL to filter results, preventing 100+ line dumps. Added `url` param for explicit domain filtering.
- **Request telemetry no longer inflated**: Network tracker uses timestamped entries with a 30-second sweep, cleaning up stale requests from data URLs, long-polling, and server-sent events.

### Added

- **6 new stealth layers**: `navigator.pdfViewerEnabled`, `navigator.presentation`, `navigator.scheduling`, `navigator.connection` (effectiveType, rtt, downlink, saveData), `navigator.cookieEnabled`, screen `colorDepth`/`pixelDepth`.
- **`domain` param** for `del-cookie` state op.

### Changed

- **Idle timeout**: Default 5 min → 10 min (agents need more thinking time between calls).
- **batch tool description**: Updated to reflect that navigation no longer halts execution.

## [3.0.6] - 2026-08-04

### Fixed

- **collect ignores url param**: `collect url=...` now navigates to the URL first before extracting items. Previously the url param was silently ignored, causing extraction from the wrong page.
- **download navigates instead of downloading**: `download url=...` now uses `fetch()` + Blob + `<a download>` to trigger the download without navigating away from the current page. Falls back to opening a new tab for CORS-protected URLs. Previously navigated the current page to the URL, loading PDFs in Chrome's viewer instead of downloading them.
- **set-cookie broken**: `set-cookie` now passes the `url` param to CDP `Network.setCookie`. Falls back to the current page URL when no url is given. Previously CDP rejected the call with "url or domain must be specified".
- **fill/act with url param doesn't navigate**: `act type url=...`, `act click url=...`, `act fill url=...` etc. now navigate to the URL first, then perform the action. Previously the url param was silently ignored for non-navigate actions, causing the action to run on the wrong page.
- **Auto-extract picks wrong hrefs**: auto-extract now uses a smart link selection algorithm that filters out action links (vote, comment, share, etc.), prefers links whose text matches the item title, and falls back to the link with the most text. Previously picked the first link or any external link, which on sites like Hacker News selected vote links instead of story links.
- **fill submit false positive**: `fill submit="Edit"` no longer treats "Edit" as a ref (refs are `e` + digits only). Previously any text starting with `e` was treated as a ref.
- **run steps with url param**: `run` steps now navigate first when a `url` param is given for non-navigate actions. Previously the url param was ignored in `run` steps.
- **download/collect double navigation**: `act download url=...` and `act collect url=...` no longer trigger the navigate-first logic (these actions handle their own URL logic). Previously navigated twice.
- **state ops double navigation**: `act set-cookie url=...`, `act open-tab url=...`, etc. no longer trigger the navigate-first logic (state ops use url for their own purposes). Previously navigated the current page AND performed the state op.
- **run sequences support download/collect**: `run` steps now support `download` and `collect` actions. Previously these actions were only available via `act`.

### Added

- **Stealth: window.chrome object**: ensures `window.chrome.app`, `chrome.runtime`, `chrome.csi()`, `chrome.loadTimes()` exist with realistic values. Headless Chrome may be missing these.
- **Stealth: speech synthesis voices**: adds synthetic voice entries when `speechSynthesis.getVoices()` returns empty (a headless tell).
- **Stealth: battery API**: adds `navigator.getBattery()` when missing (headless Chrome lacks battery info).
- **Stealth: WebRTC IP leak prevention**: patches `RTCPeerConnection.createOffer/createAnswer` to filter host ICE candidates from SDP, preventing real IP leaks even with proxy.
- **Stealth: error stack normalization**: removes `chrome://`, `devtools://`, `chrome-extension://` frames from error stack traces.
- **Stealth: document.visibilityState**: ensures `visibilityState` is `"visible"` and `hidden` is `false` in headful mode.
- **Stealth: performance timing**: adds realistic navigation timing entries when `performance.timing` is missing.
- **Stealth: notification permission**: ensures `Notification.permission` is `"default"` (not `"denied"`, which is a headless tell).

### Changed

- **Tool defs**: `url` field description now documents all action-specific behaviors (navigate, download, collect, set-cookie, pre-navigation). ACTIONS line updated for download/collect.

## [3.0.5] - 2026-08-03

### Fixed

- **Combobox typing**: `find_by_sig` now drills to inner `<textarea>`/`<input>` when the target element has `role="combobox"`. Previously, key events were dispatched to the container `<div>`, leaving the input value empty. This was the root cause of typing failures on Google Search and other combobox-based inputs.
- **Label addressing for type**: `act type label=...` no longer filters to `role=textbox` only. Combobox elements (Google Search, React-based inputs) are now found via label addressing. Previously, the textbox-only filter caused "no element matching" errors on any combobox input.
- **Smart disambiguation**: `resolve_text_target` now auto-picks the top-scored match instead of erroring on ambiguity. When scores differ, the exact match wins over substring matches. When scores are tied, the first match is picked. All matches are adopted into the page model so refs are available for recovery. Eliminates wasted round trips on pages with duplicate button text.
- **Step indexing in `run`**: `handle_run` now uses 1-based step numbering, matching `act batch`. Previously, run used 0-based indexing, causing confusing error messages like "step 2 failed" when the agent expected step 3.
- **Settle speed**: DOM-quiet threshold reduced from 600ms to 300ms. Action-dependent settle timeouts: type/clear 1s, press/select 2s, scroll/hover/click 3s, navigate 5s (was 5s for all). Navigation check timeout reduced from 500ms to 150ms for type/clear/scroll. Reduces per-action latency by ~50% for type-heavy workflows.
- **CI fix**: Fixed Windows unused variable warning in `doctor.rs` `check_disk_space`.

## [3.0.4] - 2026-08-03

### Fixed

- **Typing reliability**: per-character key-event typing now verifies the value was actually set. If the input remains empty (framework-controlled inputs, certain focus states), falls back to JS value setting with full event dispatch (`input`, `change`, `keydown`, `keyup`). Eliminates "value empty" failures on forms that reject CDP key injection.
- **Download with URL**: `act download url=...` now navigates to the URL first, then waits for the download to complete. Previously required a separate navigate call.
- **Batch state ops**: `act batch` and `run` now accept `open-tab`, `close-tab`, `switch-tab`, `save`, and `load` as step actions. Previously required calling `state` separately.
- **Update Hub asset naming**: npm-consistent platform naming (`bladebro-{os}-{arch}`) with legacy name fallback and fuzzy keyword matching. Ensures `bladebro -u` finds the correct binary on any release.
- **Download resume**: proper HTTP 206 (Partial Content) detection for resumable downloads. Correctly distinguishes 206 (append) from 200 (truncate and restart).

### Added

- **`--check` dry run**: `bladebro -u --check` checks for updates without downloading.
- **Binary execution verification**: downloaded binary is executed with `--version` to confirm it starts and identifies as bladebro before swapping.
- **Disk space pre-flight**: checks available disk space before downloading.
- **Install method detection**: `bladebro -v` and `bladebro -doc` show install method (npm, source, binary).
- **Writable check**: verifies binary location is writable before swap, with clear error messages for each failure mode.
- **Backup pruning**: keeps last 5 backups, prunes older ones.
- **Backup verification on rollback**: verifies backup integrity before restoring, falls back to next backup if corrupted.
- **Doctor disk space check**: new diagnostic showing available disk space.

### Changed

- **Release pipeline**: `release.sh` builds all 4 platforms and uploads all binaries to GitHub release. `publish-npm.sh` uses cargo-zigbuild for all cross-platform builds.
- **Tool definitions rewritten**: all 5 tool descriptions rewritten with mechanics-focused guidance (addressing hierarchy, return value semantics, when to use fill/batch/run, error recovery). Schema descriptions trimmed to one-liners. ~1,900 tokens total.
- **Timeout defaults reduced**: download 60s→30s, collect 60s→30s, navigate frameNavigated 15s→10s.

## [3.0.3] - 2026-08-03

### Changed
- All 5 platform binaries rebuilt and republished in sync (npm + GitHub releases match everywhere).

## [3.0.2] - 2026-08-03

### Added
- npm packages for every platform: Linux x64/arm64, Windows x64, macOS x64/arm64, resolved via os/cpu-gated `optionalDependencies`. `npm install -g bladebro` works on all of them.

## [3.0.1] - 2026-08-03

### Added

- **npm distribution**: `npm install -g bladebro` ships a prebuilt binary. No Rust, no compilation. Per-platform packages via `optionalDependencies` with `os`/`cpu` fields (npm handles resolution natively). `scripts/publish-npm.sh` automates the full publish pipeline (version sync, build, publish, propagation wait).
- **Re-render immunity (D48)**: structural fingerprint identity for every captured element. FNV-1a hash over ancestor chain + tag + children + identity attributes. When React/Vue/Angular re-renders (DOM nodes replaced, text changes), refs survive via fingerprint match instead of being invalidated. The agent sees `↺ e2 (re-render survived)` in the delta. No other agent browser does this.
- **Batch actions (D49)**: `act batch steps=[...]` runs multi-step workflows in ONE MCP call. Each step dispatches through the same handler, recapturing internally (no stale refs). Safety halt on page navigation or first failure with step-level context. 5-step form fill+submit in one call instead of 11.
- **Auto-extract (`see extract=auto`)**: template-free list extraction via structural detection and content-value scoring (count × text × external links × headings × images). Verified on HN (30 articles), Lobste.rs (25 stories), Wikipedia (50 references), DuckDuckGo, StackOverflow, Reddit, GitHub, MDN.
- **Collect (`act collect`)**: native scroll+dedupe loop for infinite feeds. Auto-extract, dedupe by URL/title/text, scroll, repeat until max or no new items. ONE call, ONE artifact. Verified: 80 items from infinite-scroll page, 0 duplicates.
- **Downloads**: `act download timeout=N` waits for triggered downloads, returns path + byte size + source URL. Auto-notes "download started" in click delta.
- **PDF export**: `act pdf` exports page as PDF artifact via Page.printToPDF.
- **Shadow DOM piercing**: `deepAll` shadow-piercing collector in capture. Open shadow roots (YouTube, Salesforce, Web Components) are visible.
- **Wait intelligence**: 6 conditions (element, title, settle, url, text, js). Timeout errors with page state for agent recovery.
- **Resource blocking**: fetch interception with block classes (images, fonts, css, js, media, trackers). NEVER_BLOCK bot-detection domains. 3-4x faster page loads.
- **Human input physics**: Bezier mouse trajectories with overshoot+correction, log-normal per-key typing cadence, eased multi-step scroll.

### Performance

- Viewport-scoped capture: 19ms recapture (was 5.6s, 295x improvement). Only captures in-viewport elements; off-screen elements still counted for stable rank sigs.
- Warm Wikipedia navigate: 1.4s (was 9.5s).
- Settle wait: ~1.3s (was 5s).

### Stealth

- incolumitas.com: 8/8 automated detection tests ALL PASS (webdriver=false, no HeadlessChrome UA leak, platform=Linux x86_64, plugins=5, no override/overflow/worker leaks).
- bot.sannysoft.com: 0 fails.
- Core indicators clean: UA has no "HeadlessChrome", webdriver=false, screen=1920x1080x24, hardwareConcurrency=16, deviceMemory=8.

### Fixed

- `handle_eval` ref-targeting matched tagName against semantic role (broken for links/inputs). Rewrote to canonical sig matching.
- Wait action discarded `check_condition` result (always returned "waited" even on timeout). Now errors with page state.
- Removed unsafe fuzzy role+name rebind (couldn't distinguish re-render from scroll-swap under viewport culling).

### Tests

- 41 unit tests (including 3 re-render immunity tests). 26/26 real-site battery. 0 clippy warnings.

- **Self-heal broken for act/run**: `handle_act` and `execute_step` wrapped `BladeError::Closed` into a generic error, so the transparent relaunch+retry never fired on mid-action crashes. Fixed: `Closed` propagates unwrapped.
- **Panic response used `id: null`**: broke JSON-RPC correlation; the client's request hung until timeout. Fixed to use the request id.
- **Idle-relaunch state loss invisible**: after idle shutdown, the agent's refs failed with "never seen" and no hint. Fixed: the first post-relaunch response prepends a note explaining the browser restarted.
- **Dead-tab recovery**: closing the attached tab externally bricked the session ("Target closed" forever). Fixed: auto-opens a fresh tab and retries.
- **switch_tab detach-before-attach**: if the attach failed after detaching, the session was detached from everything. Fixed: attach new first, then detach old.
- **free_port TOCTOU**: port picked, listener dropped, Chrome binds later — another process could steal it. Fixed: retry with a fresh port on startup-exit failure.
- **Artifact filename collisions**: per-process counter started at 1 in every process, so session B overwrote session A's `blade-0001.json`. Fixed: pid-namespaced filenames + rotation (newest 300).
- **read without ref**: cryptic heal error. Fixed: clear "read requires 'ref'" message.
- **Browser drop blocked the async loop**: `shutdown_child` slept synchronously inside Drop on the executor thread (up to 3s). Fixed: offloaded to `spawn_blocking`.

### Added

- **Session-scoped Chrome profiles** (`src/session_profile.rs`): per-process profile dirs with template copy-on-launch (preserves returning-visitor seasoning) and copy-back-on-exit (sole survivor syncs). Orphan reaper cleans dead sessions + Xvfb on every launch.
- **Signal handlers** (SIGTERM/SIGINT/SIGHUP on Unix, Ctrl+C on Windows): graceful Chrome shutdown + profile sync + cleanup before exit.
- **Display-claim files** (`/tmp/.blade-x<n>-claim`): race-free Xvfb display selection via atomic O_EXCL creation.
- **`build.rs`**: embeds git SHA + dirty flag into the binary; `bladebro -v` shows it.
- **`release.sh`**: one-command release script — bump, changelog, build/test/clippy, tag, push, GitHub release with binary. Version skew becomes structurally impossible.

### Fixed
- **Updater download reliability**: downloads now retry up to 3 times with resume (`Range` header). Slow/flaky connections no longer kill updates mid-download.

## [2.1.0] - 2026-07-30

### Fixed — Reliability overhaul (14 bugs)

- **Cross-session Chrome murder**: every bladebro shared one Chrome profile. A second session's launch SIGKILLed the first session's live Chrome; if both were alive, they murdered each other's browsers in a loop. Fixed with session-scoped profiles (`~/.blade/profiles/sess-<pid>`) — two sessions never touch the same Chrome.
- **Orphaned Chrome + Xvfb on kill**: no signal handlers. SIGTERM/SIGKILL from the harness orphaned Chrome + Xvfb forever (11 leaked Xvfb processes observed on one machine after a day). Fixed with SIGTERM/SIGINT/SIGHUP handlers that gracefully shut down Chrome, sync the profile back to the template, and clean up.
- **Xvfb display leak**: orphaned Xvfb held `/tmp/.X<n>-lock`; each launch picked a higher number. Fixed with an orphan reaper that kills parentless Xvfb processes and removes stale locks + display-claim files on every launch.
- **Xvfb launch race**: two bladebros launching simultaneously both claimed the same display. One Xvfb died, but its Chrome rendered on the survivor's Xvfb — when the survivor exited, the other's Chrome lost its display and crashed. Fixed with atomic O_EXCL display-claim files.
- **SIGTERM hang**: `tokio::io::stdin()` reads on a blocking-pool thread. After signal-driven shutdown, the parked read blocked `Runtime::drop` forever — the process stayed alive with Chrome long dead. Fixed with explicit `process::exit` before the runtime drops.
- **Self-heal broken for act/run**: `handle_act` and `execute_step` wrapped `BladeError::Closed` into a generic error, so the transparent relaunch+retry never fired on mid-action crashes. Fixed: `Closed` propagates unwrapped.
- **Panic response used `id: null`**: broke JSON-RPC correlation; the client's request hung until timeout. Fixed to use the request id.
- **Idle-relaunch state loss invisible**: after idle shutdown, the agent's refs failed with "never seen" and no hint. Fixed: the first post-relaunch response prepends a note explaining the browser restarted.
- **Dead-tab recovery**: closing the attached tab externally bricked the session ("Target closed" forever). Fixed: auto-opens a fresh tab and retries.
- **switch_tab detach-before-attach**: if the attach failed after detaching, the session was detached from everything. Fixed: attach new first, then detach old.
- **free_port TOCTOU**: port picked, listener dropped, Chrome binds later — another process could steal it. Fixed: retry with a fresh port on startup-exit failure.
- **Artifact filename collisions**: per-process counter started at 1 in every process, so session B overwrote session A's `blade-0001.json`. Fixed: pid-namespaced filenames + rotation (newest 300).
- **read without ref**: cryptic heal error. Fixed: clear "read requires 'ref'" message.
- **Browser drop blocked the async loop**: `shutdown_child` slept synchronously inside Drop on the executor thread (up to 3s). Fixed: offloaded to `spawn_blocking`.

### Added

- **Session-scoped Chrome profiles** (`src/session_profile.rs`): per-process profile dirs with template copy-on-launch (preserves returning-visitor seasoning) and copy-back-on-exit (sole survivor syncs). Orphan reaper cleans dead sessions + Xvfb on every launch.
- **Signal handlers** (SIGTERM/SIGINT/SIGHUP on Unix, Ctrl+C on Windows): graceful Chrome shutdown + profile sync + cleanup before exit.
- **Display-claim files** (`/tmp/.blade-x<n>-claim`): race-free Xvfb display selection via atomic O_EXCL creation.
- **`build.rs`**: embeds git SHA + dirty flag into the binary; `bladebro -v` shows it.
- **`release.sh`**: one-command release script — bump, changelog, build/test/clippy, tag, push, GitHub release with binary. Version skew becomes structurally impossible.

## [2.0.1] - 2026-07-29

### Fixed
- **Updater download reliability**: downloads retry up to 3 times with resume (Range header). Slow/flaky connections no longer kill updates mid-download.

## [2.0.0] - 2026-07-29

### Added
- **Self-healing refs**: stale refs re-resolve automatically. If `e5` was "Sign in" and the page navigated, `act click e5` finds the new "Sign in" and clicks it, noting `[ref e5 healed]` in the verdict. Dead refs that can't be re-resolved return the identity + candidates with usable refs.
- **Ambiguity contracts**: ambiguous text clicks now list matches WITH refs + `nth` values (e.g. `e5 link "newest" (nth=1)`). New `nth` param picks from the list. One retry call, zero `see` calls.
- **`nth` param** on `act` (1-based match index for text/label resolution).
- **`reload` and `forward` actions** in act + run steps.
- **Tab switching**: `state op=switch-tab target_id=...` switches the session to a tab. `open-tab` auto-focuses the new tab. `close-tab` auto-switches to a remaining tab if you close the current one. `tabs` list marks the current tab with `*`.
- **JS eval** (`act action=eval js="..."`): evaluate JS in the page. `ref=e5` exposes the element as `el`. Big results (>4KB) go to an artifact file. Also available as `js` steps in `run`.
- **Console + network introspection** (`see logs=console|network`): console entries (errors/warnings first) and network requests (failures first) with status codes. Console capture uses a `_lie`-masked injection hook, zero `Runtime.enable` cost.
- **Template extraction** (`see extract=json template={...}`): declarative structured extraction in ONE call. `{"stories": {"container": "tr.story", "fields": {"title": ".title a", "link": ".title a@href"}}}` → array of objects. Multiple lists in one call. Attribute sugar `@href|@src|@value`. Artifact-offloaded when large.
- **Artifact offloading**: eval results, extracts, and logs over ~6KB are written to `~/.blade/artifacts/` and the response gives a file path + preview. Context stays clean.
- **Semantic folding**: nav/banner/footer/aside landmarks fold to one-liners on pages with a main landmark (e.g. `nav ▸ 24 items folded (filter=nav to expand)`). Filter expands them. Pages without landmarks render flat.
- **`slim` mode** (`act slim=true`): verdict only, no delta. For agents mid-run that don't need the page state.
- **Vision marks** (`vision marks=true`): Set-of-Marks overlay. Numbered ref badges painted on visible elements. Refs match the structural model exactly, so a vision-capable agent can say "click e5" and it works.
- **Dialog auto-handling**: alert/confirm/prompt/beforeunload dialogs are auto-dismissed (alert=accept, confirm/prompt=cancel, beforeunload=accept) and surfaced to the agent. No more deadlocks on dialog-heavy pages.
- **Lazy Chrome launch + idle shutdown**: Chrome launches on the first `tools/call` and shuts down after 5 minutes of inactivity (`BLADE_IDLE_TIMEOUT` env var, seconds, 0 disables). `initialize`, `tools/list`, and other metadata calls never trigger a launch.
- **Self-healing browser connection**: when Chrome crashes, the MCP server detects it and relaunches Chrome automatically. Tool calls are retried transparently.

### Fixed
- **Wayland display leak**: Chrome no longer opens on the user's real screen on Wayland sessions. Forced X11 ozone platform + stripped `WAYLAND_DISPLAY` when running under Xvfb.
- **Hover flakiness**: hover now installs the mutation watcher first (dropdowns/menus appear in the delta), retries on dispatch failure, and waits 300ms for hover-driven reveals.
- **Hover text resolution**: hover now accepts `text=` like click, not just `ref=`.
- **Monotonic refs**: ref counter no longer resets on navigation. A stale `e5` from page A can no longer silently resolve to a different element on page B.
- **`run` step text-addressing**: `click`/`type` steps in `run` now support text/label resolution with `nth`, same as `act`.
- **`[search]` duplicate marker** on search-landmark textboxes.
- **CI**: bumped min Rust to 1.86 (ICU crates need edition2024, stabilized in 1.85+). CI matrix now uses `stable` only.
- **Windows compilation**: gated `run_pipe` re-export and `Duration` import behind `#[cfg(unix)]`. Added Windows stub for `cmd_mcp_pipe`.
- **tokio-tungstenite**: bumped from 0.26.2 to 0.30.0.

## [1.0.0] - 2026-07-29

First stable release. The agentic browser driver is production-ready.

### Added
- **Update hub**: `bladebro -u` (self-update), `bladebro -doc` (9-point diagnostic), `bladebro --rollback`, `bladebro -v`. Atomic binary swap, magic-byte verification, backup + rollback. `GITHUB_TOKEN` for higher API limits. `BLADE_NO_UPDATE_CHECK=1` to skip checks
- **MCP 2026-07-28 support**: dual-dialect protocol. Speaks 2024-11-05 through 2026-07-28, negotiated per request
- **`server/discover`**: capability advertisement for stateless clients (SEP-2575, required by the new spec)
- **Per-request version negotiation**: `_meta["io.modelcontextprotocol/protocolVersion"]` honored on every request; unknown versions fail closed with `UnsupportedProtocolVersionError` (-32022)
- **New-dialect result shaping**: `resultType`, server identity in `_meta`, `ttlMs`/`cacheScope` on `tools/list` and `server/discover`
- **Legacy handshake negotiation**: `initialize` echoes the client's version when supported, falls back to 2025-06-18 otherwise
- **Cross-platform native support**: macOS and Windows are first-class citizens, not afterthoughts
- **`src/platform.rs`**: all OS-specific operations abstracted (process kill, PID check, home dir, Chrome detection)
- **Process management**: SIGTERM/SIGKILL on Unix, `taskkill` on Windows
- **PID checks**: `/proc` on Linux, `ps` on macOS, `tasklist` on Windows
- **Headful mode**: Xvfb on Linux, native window server on macOS/Windows
- **Home directory**: `HOME` on Unix, `USERPROFILE` on Windows
- **CI matrix**: Ubuntu + macOS + Windows, Rust stable

### Changed
- **Pipe transport**: Unix-only (Windows uses WebSocket transport; pipe fds 3/4 don't exist on Windows)
- **Font audit**: Linux-only (macOS/Windows have system fonts by default)

## [0.9.0] - 2026-07-28

Pre-release. Hardening pass complete, CLI update pending.

### Added
- **5 MCP tools**: `act`, `see`, `state`, `run`, `vision`. Full browser control from 5 tools
- **12 actions**: click, type, clear, select, press, scroll, navigate, read, wait, back, hover, upload
- **Live Page Model**: persistent, ref-stable, diff-first page model across tool calls
- **Click escalation**: mouse → JS → Enter key, breaks on DOM mutation (MutationObserver)
- **Text addressing**: `click text="Sign in"`. No ref needed
- **Fill action**: auto-detects element type (textbox→type, combobox→select, checkbox→click)
- **Conditional branching**: `run` with `if`/`then`/`else` steps
- **Session persistence**: save/load localStorage + cookies with full fidelity
- **Network-aware settle**: stable-count drain (handles long-poll/SSE), redirect dedup
- **6-layer stealth system**:
  - Protocol: no `Runtime.enable`, CDP over pipe (zero listening ports)
  - Environment: UA override, WebGL, screen geometry, hardwareConcurrency, mediaDevices
  - Behavior: bezier mouse paths, log-normal typing, idle hum, smooth scroll
  - Coherence: per-domain stealth memory, geo-identity, WebRTC fail-closed
  - Residue: cdc_ removal, native toString, MutationObserver
  - Seasoning: persistent profile, storage quota, font audit
- **18 stealth mechanisms** (S1-S18): pipe transport, idle hum, pacing governor, geo-identity, WebRTC fail-closed, per-domain memory, smooth scroll, adaptive GL, mediaDevices patch, coordinate click, remediation ladder, audit subcommand
- **Auto-launch**: 5-tier Chrome path detection, Xvfb headful mode, lifecycle management
- **Audit subcommand**: `bladebro audit` prints stealth vectors + self-check scorecard
- **Panic isolation**: handler panics become JSON-RPC errors, server survives
- **Chrome death fast-fail**: `Arc<AtomicBool>` on CdpClient, race-free closed detection
- **Dialog handling**: auto-dismiss alert/confirm/prompt/beforeunload
- **Profile lock recovery**: SIGTERM dying Chrome, clear recycled-PID locks

### Fixed
- Panic on every ref/text click (Action::Click grouped with ClickCoord in ref_id)
- Click escalation double-fire (MutationObserver + content_changed flag)
- `see find` couldn't find plain text (body.innerText fallback)
- Redirect drift (HashSet<String> of requestIds instead of raw counter)
- Long-poll/SSE settle block (stable-count settle at 500ms)
- beforeunload auto-cancel (accept alert + beforeunload)
- Session save data corruption (direct Runtime.evaluate instead of display text)
- Session name path traversal (validate name)
- Hum metronome evaluate tell (cache viewport, refresh every 12 cycles)
- Hum clamp panic on tiny viewports
- BLADE_LOCALE JS injection escape (BCP-47 validation)
- S11 locale incoherence (apply_domain_profile swaps injection registration)
- Stealth script stacking (register once at attach, swap only on locale change)
- Chrome death hangs agent (closed: Arc<AtomicBool>)
- Dialog double-fire (eager subscribe before dispatch + dialog_fired flag)
- Profile lock contention (SIGTERM dying Chrome, clear recycled-PID locks)
- `press` parameter on `type` silently ignored (fire Press after Type)
- Select action param mismatch (accept both `option` and `text`)
- Select JS matched by value only (match by visible text AND value)
- Fill only handled text fields (auto-detect type)
- Multi-tab hang (5s timeout on Input events, 3s on Target.getTargets)

[Unreleased]: https://github.com/dondai44423/bladebro/compare/v4.11.0...HEAD
[4.11.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.11.0
[4.10.1]: https://github.com/dondai44423/bladebro/releases/tag/v4.10.1
[4.10.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.10.0
[4.9.3]: https://github.com/dondai44423/bladebro/releases/tag/v4.9.3
[4.9.2]: https://github.com/dondai44423/bladebro/releases/tag/v4.9.2
[4.9.1]: https://github.com/dondai44423/bladebro/releases/tag/v4.9.1
[4.9.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.9.0
[4.8.4]: https://github.com/dondai44423/bladebro/releases/tag/v4.8.4
[4.8.3]: https://github.com/dondai44423/bladebro/releases/tag/v4.8.3
[4.8.2]: https://github.com/dondai44423/bladebro/releases/tag/v4.8.2
[4.8.1]: https://github.com/dondai44423/bladebro/releases/tag/v4.8.1
[4.8.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.8.0
[4.7.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.7.0
[4.6.10]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.10
[4.6.9]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.9
[4.6.8]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.8
[4.6.7]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.7
[4.6.6]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.6
[4.6.5]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.5
[4.6.4]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.4
[4.6.3]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.3
[4.6.2]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.2
[4.6.1]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.1
[4.6.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.6.0
[4.5.2]: https://github.com/dondai44423/bladebro/releases/tag/v4.5.2
[4.5.1]: https://github.com/dondai44423/bladebro/releases/tag/v4.5.1
[4.5.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.5.0
[4.4.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.4.0
[4.3.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.3.0
[4.2.4]: https://github.com/dondai44423/bladebro/releases/tag/v4.2.4
[4.2.3]: https://github.com/dondai44423/bladebro/releases/tag/v4.2.3
[4.2.2]: https://github.com/dondai44423/bladebro/releases/tag/v4.2.2
[4.2.1]: https://github.com/dondai44423/bladebro/releases/tag/v4.2.1
[4.2.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.2.0
[4.1.1]: https://github.com/dondai44423/bladebro/releases/tag/v4.1.1
[4.1.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.1.0
[4.0.3]: https://github.com/dondai44423/bladebro/releases/tag/v4.0.3
[4.0.2]: https://github.com/dondai44423/bladebro/releases/tag/v4.0.2
[4.0.1]: https://github.com/dondai44423/bladebro/releases/tag/v4.0.1
[4.0.0]: https://github.com/dondai44423/bladebro/releases/tag/v4.0.0
[1.0.0]: https://github.com/dondai44423/bladebro/releases/tag/v1.0.0
[0.9.0]: https://github.com/dondai44423/bladebro/releases/tag/v0.9.0
