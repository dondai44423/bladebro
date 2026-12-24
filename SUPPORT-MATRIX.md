# Support Matrix

Verification coverage for Bladebro `4.11.0`. The browser checks below run on Linux x86_64. Native builds and unit tests on other platforms have separate coverage.

For development checks, use the [development workflow](CONTRIBUTING.md#development-workflow). Commands in the matrix describe CI coverage.

## Platforms

| Platform | Blocking CI (`ci.yml` / `gate.yml`) | Release & Runtime Coverage |
|---|---|---|
| Linux x86_64 | `fmt`, `clippy --profile gate --workspace --all-targets -- -D warnings`, full Rust suite, MSRV `1.86.0` check | glibc `2.28` `zigbuild` + ABI check + binary smoke in `release.yml`; parallel Chrome suite in `probes.yml`; Chrome approval and Flatpak startup on Ubuntu |
| Linux ARM64 | Cross `cargo check --all-targets` (`zig cc`) | glibc `2.28` `zigbuild` + ABI check in `release.yml`; physical ARM64/Raspberry Pi browser runtime not run |
| macOS Apple Silicon (`darwin-arm64`) | Linux cross-check on pushes and PRs | Linux links for macOS 11 and verifies the ARM64 signature. A separate `macos-26` job runs the packaged binary and native unit tests. |
| macOS Intel (`darwin-x64`) | Linux cross-check on pushes and PRs | Linux links for macOS 10.12. A separate `macos-26-intel` job runs the packaged binary and native unit tests. |
| Windows x86_64 | Cross `cargo check --all-targets` + native check, unit tests (`--lib`), and CLI link (`+crt-static` + PE `VERSIONINFO`) on `windows-latest` | Native `windows-latest` MSVC release binary (`+crt-static`, PE `VERSIONINFO` + `asInvoker` manifest) + binary smoke in `release.yml` |
| Android (`aarch64-linux-android`) | Source compile check (`ci.yml` NDK job) | Source-level `cfg` guard only; no binary published and no runtime claim |

## Browser Engines

| Engine | Verified scope |
|---|---|
| Chromium `159` (Arch Linux x86_64) | Previously verified on v4.9.2 (`audit`, `diff_oracle` agent + real lanes, `qol_probe`, `lane_matrix`, `gap44`, `reliability_probe`) |
| Google Chrome 159 (Ubuntu x86_64) | Input and control readback, tab recovery, shadow-hosted frames, Unicode paging, saved JSON lookups, delayed page content and downloads. Switching profiles after a tab closes leaves the attached browser open. |
| Google Chrome Stable (Ubuntu CI) | Parallel `probes.yml` browser jobs (`audit`, `oracle`, `qol`, `lanes`, `gap44`, `reliability`) |
| User Flatpak `org.chromium.Chromium` 159 (Ubuntu x86_64) | Real-browser clone launches and page readback with visibility on and off. Chrome used the launch retry with `--no-sandbox` inside Flatpak on this host. |
| Chromium forks (Brave, Helium, Arc, Edge, Vivaldi, Opera, Opera GX, Thorium, Ungoogled Chromium) | Discovery, wrapper/AppImage PID ownership, and clone unit/integration fixtures (`tools/rb_live/helium.py` available for manual Helium runs) |

## Feature-to-Instrument Map

See [tools/README.md](tools/README.md) for exact invocations and pass criteria.

| Area | Instrument |
|---|---|
| Tool schemas, preflight validation, `run` plans, JSON notices | `tools/reliability_probe/agent_contract.py` + `cargo test --profile gate` |
| Closed tabs, stale refs, password masking, Unicode labels and nested frame reads | `tools/reliability_probe/polish.py` |
| Control validation and focus, offscreen ranks, search limits, saved JSON paths and structured plans | `tools/reliability_probe/agent_ux.py` |
| Deferred scripts, fetches, navigation on click, network idle, graceful shutdown storage flush, EOF and forked-launcher teardown | `tools/reliability_probe/persistence.py` + `tools/reliability_probe/browser-setup.py` |
| Covered controls, modifiers, focus changes, DOM timeout recovery, live form readback, framework editors, shadow DOM, `rb pause` and scoped reads | `tools/qol_probe/run.py` |
| Addressing, readiness waits, dialogs, templates, PDFs, proxy redaction | `tools/gap44/probe.py` + `cargo test --profile gate` |
| Cross-origin and `body: true` downloads | `tools/reliability_probe/download.py` |
| Geometry coherence & fail-closed WebRTC under proxy | `tools/gap44/webrtc_proxy.py` |
| Stealth vectors & cross-restart stamp stability | `bladebro audit` |
| Stock-Chrome page parity (`agent` and `real` lanes) | `tools/diff_oracle/oracle.py` (`--lane real` for zero-mask parity) |
| Cold-start stability across all 5 lanes | `tools/lane_matrix.py all 5` |
| Real-browser attach → agent-lane switch | `tools/rb_live/attach_drift.py` |
| Linux glibc ≤ `2.28` symbol gate | `tools/reliability_probe/linux-abi.py` |
| npm / Cordis / Pi / Hermes host bridges | `tools/dsh_probe/`, `tools/reliability_probe/pi-stdio.mjs`, `tests/hermes_cli.rs`, `tools/hermes_probe/` |

## Unverified Gaps

- **macOS and Windows browser coverage** is limited to native tests and CLI checks. Live browser probes run on Linux. Native Mac results arrive after the release workflow finishes.
- **Physical ARM64 / Raspberry Pi & SteamOS/Silverblue hosts**: covered by cross-builds, ABI checks, host-selector unit tests, and x86_64 Flatpak runs, not physical device runs.
- **Commercial upstream proxies & non-stock fork GUIs**: proxy tests use local forward proxies; non-Chromium forks outside manual Helium runs are covered by discovery/ownership fixtures rather than full GUI suites.
- **`SharedWorker` stealth scope & scanned PDFs**: `SharedWorker` globals remain native by design to avoid breaking module/shared workers; scanned image PDFs have no in-driver OCR (`act download` hands raw bytes to the caller).
