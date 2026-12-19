# AGENTS.md

Canonical engineering guide for coding agents in this repository. Read [CONTRIBUTING.md](CONTRIBUTING.md) alongside this file; if they ever conflict, `CONTRIBUTING.md` wins.

Bladebro is a single Rust binary (`bladebro`) providing an MCP stdio server (`bladebro mcp`) and CLI (`bladebro nav`, `see`, `act`, …) that drive stock Chrome/Chromium over the Chrome DevTools Protocol (CDP). No Node.js runtime in the driver, no Playwright/Puppeteer, no internal LLM.

- **Perception as a side-effect of acting**: a persistent Live Page Model reads the live DOM (including open shadow roots and visible same-origin frames) and returns outcome verdicts + compact deltas instead of full-page snapshots.
- **Stable, self-healing refs (`e1`, `e2`, …)**: keyed by `framePath|role|name|rank` plus an FNV-1a structural fingerprint so refs survive React/Vue/Angular re-renders and retired refs heal through the ref graveyard.
- **Two lanes**: the default `agent` lane launches an owned Chromium + seasoned profile with full stealth; the real-browser lane (`bladebro rb on`) drives a user's installed Chromium-family browser (`auto`/`clone`/`profile`/`attach`) with page injection completely disabled.

## Edit loop

**Run `just` before the first check.** Follow the [development workflow](CONTRIBUTING.md#development-workflow). On a machine that requires a build server, keep edits, formatting, review and Git operations here. Send every build, lint, test, benchmark, browser run and issue reproduction to the server through the recipes below. Use `just on <command> [args...]` for any other check, including direct Cargo, Node, Python and CLI commands shown elsewhere.

If the expected runner is absent, changed or offline, stop and report the blocker. Never switch to a local build, change the runner settings, bypass the compiler guard or use a local target binary. Keep all code edits in the original checkout.

1. Run **`just dev <file-or-module>`** after the edit. Examples are `just dev src/ui.rs`, `just dev cli::args` and `just dev tests/page_unit.rs`. Prefer file paths for UI, framing, artifacts and platform edits to use the smaller test build. If tests live in the parent or caller, select that module. Skip preliminary builds.
2. Use **`just ready` once** before opening a PR. It checks formatting, workflow routing, Clippy and the full suite. Tests build the CLI too. Run `just bin` only when a probe needs a binary and the suite hasn't already built it.
3. Use [the matching live probe](#targeted-verification) when behavior needs a live check. Stop after verification unless asked to ship. Leave release builds to CI. For an authorized release, the maintainer uses `just ship X.Y.Z` once. `just runs` reports this commit's workflows without polling.

## Working an issue

Read the thread in order and identify the behavior the maintainer wants. Reproduce on the build host using the affected version and a disposable browser profile, then add the smallest regression case and check an unaffected case. Run the matching probe against the new binary and read its output. If the report depends on another OS or a user's browser, state what the Linux run leaves open. See [the development workflow](CONTRIBUTING.md#development-workflow).

## Hard Invariants

Violating any rule below is an automatic rejection:

1. **Five tools forever (`act`, `see`, `state`, `run`, `vision`).** New capabilities ship as parameters or behaviors on those five; MCP and CLI share one handler surface.
2. **Deterministic driver only.** Zero LLM/model calls inside Bladebro.
3. **No general CAPTCHA solver.** Detect walls, return an honest `blocked:` verdict, and run the remediation ladder. Sole exception: a site-gated adapter clicking a human-trivial single checkbox (e.g., Reddit's humanity check) via normal humanized input; image/grid challenges are never solved.
4. **Stock Chromium engine.** Never fork Chromium.
5. **Native-Proxy stealth (`agent` lane) and zero-patch `real` lane.** Every injected function/getter wraps the native original in a `Proxy` that delegates first (preserving WebIDL conversions, receiver errors, microtask rejection order, `{length, name}` own keys, and the cycle-exact `setPrototypeOf` shield guarded by `shell-torture` in `tests/vectors.html`). Never patch `Function.prototype.toString`. Install a mask only when the native value is an automation tell. Real-browser mode (`rb`) runs with page injection off.
6. **Zero automation flags on the default lane.** Default CDP transport is WebSocket (`navigator.webdriver == false` natively); never add `--enable-automation` or `--disable-blink-features=AutomationControlled`. `BLADE_TRANSPORT=pipe` (Unix zero-port pipe) stays opt-in and carries its own mask. Headless Linux runs headful on Xvfb + `xfwm4` with `--use-angle=gl-egl`; WebGL masking is for software-GL hosts only and caps limits at the real backend.
7. **Readback-verified verdicts & single-dispatch mutations.** Never report a write, clear, toggle, upload, or select as succeeded without live readback (or say `readback unverified`). Accepted clicks/submits dispatch once even if the DOM stays quiet; an unknown mutation outcome after disconnect requires destination inspection before retrying, while only safe reads retry. Action errors include current page state.
8. **Disclosed read bounds.** Every clipped, paginated, capped, or offloaded read states its exact bound; templates and adapters distinguish missing from empty and mark partial results (`complete: false`).
9. **Process & profile discipline.** Validate owned profile permissions/symlinks before launch; flush storage via `Browser::shutdown_gracefully()` on stop/EOF/signal/idle before process-group (or Windows job) cleanup; never close an externally attached browser. All tests and probes must isolate data in scratch `BLADE_HOME` directories — never touch a real user profile.
10. **Cross-platform parity.** Linux (`x64`, `arm64`), macOS (`x64`, `arm64`), and Windows (`x64`) are all required targets; isolate OS specifics in `src/platform.rs` / `src/platform/`.
11. **DonSeTch ecosystem contract (`dondai44423/donsetch`).** DonSeTch bundles Bladebro across all five release archives, npm, and Docker, and runs it directly as its Tier-2 stealth renderer and passive CDP state harvester (cookie/API learning). Preserve these downstream contracts unless coordinated with DonSeTch:
    - Release asset names (`bladebro-{linux-x64,linux-arm64,darwin-arm64,darwin-x64,windows-x64.exe}` + `.sha256`), `releases.atom` feed, and Linux glibc ≤ 2.35 baseline (currently 2.28).
    - Isolated lane env & files: `BLADE_HOME`, `BLADE_NO_UPDATE_CHECK=1`, `BLADE_PLAIN=1`, `BLADE_NO_ACTIVATE=1`, `cli.sock` liveness on Unix, `bladebro stop` / `--version`, and seedable profile/seasoning layout (`profile/`, `.warmed`, `.fingerprint.json`, `.template.guard`, `knowledge/`).
    - Stdin JSON plans (`bladebro run - --json` for `navigate`/`wait`/`see`/`eval`), `nav about:blank --json`, `state cookies <url>` / `state tabs`, `payload_path` artifact spills, `"page has no text content"`, and `⚠ blocked:` / `⚠ http:` verdicts.
    - Default WebSocket CDP transport (`BLADE_TRANSPORT=ws`) logging the active DevTools port/URL to `<BLADE_HOME>/logs/chrome-last-launch.log` so DonSeTch's passive harvester attaches with zero extra CLI round-trips.
12. **Zero doc sprawl or append-only history.** Never create new `.md` files, subfolder READMEs, plan/audit notes, or scratch dumps in the repo (all probes live in [tools/README.md](tools/README.md); scratch outputs go in `/tmp`). Do not read `CHANGELOG.md` for codebase context and do not edit it in PRs. Update existing docs by replacing stale lines in place — never append dated logs or "previously did X" stories.

## Source Map

Big modules follow **thin parent + focused children**: `src/foo.rs` holds the public surface, re-exports, and a `Module map:` header; implementation lives in `src/foo/`. Page-injected JS lives in `src/**/js/*.js` via `include_str!` (never inline JS payloads in Rust strings).

| Area | Path |
|---|---|
| MCP tool schemas, JSON-RPC loop, handlers | `src/mcp/tools.rs`, `src/mcp/server.rs`, `src/mcp/server/` |
| CLI arg parsers, daemon, `rb`, `hermes`, help | `src/cli.rs`, `src/cli/` (`args/`, `daemon.rs`, `rb.rs`, `hermes.rs`, `help.rs`) |
| Live Page Model, refs, perception, capture, logs | `src/page/` (`mod.rs`, `model.rs`, `refs.rs`, `perception.rs`, `perception/`, `js/`) |
| Actions, addressing, biometric input, verdicts | `src/action.rs`, `src/action/` (`perform.rs`, `find.rs`, `input.rs`, `edit.rs`, `upload.rs`, `verdict.rs`, `js/`) |
| Stealth injection, GPU profile, biometrics, hum | `src/stealth/` (`inject.rs`, `inject/gpu.rs`, `biometrics.rs`, `hum.rs`, `js/`) |
| Browser discovery, flags, Xvfb+WM, Flatpak, proxy | `src/browser.rs`, `src/browser/` |
| CDP WebSocket/pipe client, sessions, discovery | `src/cdp/` |
| Real-browser lane (`rb`: select, clone, attach) | `src/realbrowser.rs`, `src/realbrowser/` |
| Owned profiles, seasoning, orphan reaper | `src/session_profile.rs`, `src/session_profile/` |
| Cookies, web storage, tabs, named sessions | `src/state.rs`, `src/logins.rs`, `src/knowledge.rs`, `src/fingerprint.rs` |
| Site `extract=auto` adapter engine & adapters | `src/adapters.rs` + `src/adapters/js/`, `src/reddit.rs` + `src/reddit/`, `src/x.rs` + `src/x/` |
| Self-updater, rollback, `doctor`, audit runner | `src/updater/`, `src/audit.rs` |
| OS process/signal/job abstractions, artifacts, UI | `src/platform.rs` + `src/platform/`, `src/artifacts.rs`, `src/ui.rs`, `src/error.rs` |
| Integration tests & fixtures / live probes | `tests/`, `tools/` (see [tools/README.md](tools/README.md)) |

## Targeted verification

The [development workflow](CONTRIBUTING.md#development-workflow) owns the commands. The pinned Rust toolchain is 1.100.0 and the minimum supported version is 1.86.

Choose the single matching probe from the [probe guide](tools/README.md). Reproduce the issue before editing, then check live browser readback on the same host. Always run probes through `just on` in a server-backed checkout. The full matrix runs in [CI](.github/workflows/probes.yml).

| Touched area | Matching checks in the probe guide |
|---|---|
| Browser flags and injection | Audit and oracle checks in the contribution requirements |
| Click, type, fill, select, reads and shadow DOM | QoL probe |
| Addressing, waits, dialogs, PDFs and proxy redaction | Both gap44 phases |
| MCP schemas, preflight, run and control inspection | Agent contract and UX |
| Shutdown storage, downloads and launch | Persistence, download and lane matrix |
| Real-browser mode | Real-lane oracle and attach drift |

## Conventions & Sharp Edges

- **Token-lean outputs**: every tool schema word, verdict, and error string is paid per token by calling LLMs. Keep outputs compact, actionable, and delta-first.
- **`stdout` is a machine contract**: `--json` emits one JSON object; `bladebro mcp` emits pure JSON-RPC; logs go to `stderr`; ANSI styling in `src/ui.rs` stays TTY-gated.
- **Injected JS syntax**: assembled scripts are checked with `node --check` in tests because one JS syntax error silently disables all page patches. Inspect assembled output via `BLADE_DUMP_INJECT=/tmp/inj.js` + `node --check /tmp/inj.js`.
- **Raw strings in `src/cli/help.rs`**: help text uses `r#"…"#` — never put `"#` (e.g. `"#id"`) inside a help block.
- **No `unwrap`/`expect` in non-test code** unless locally invariant-guarded; propagate context via `anyhow`/`thiserror`.
- **Restart daemons after rebuilds**: a live daemon or `mcp` process holds the old binary inode — run `bladebro stop` before manual CLI testing.
- **Ask before**: adding Cargo dependencies (binary stays ~7–8 MB), changing MCP tool schemas or perception output formats, altering stealth injection architecture, or editing `npm/`.
- **PRs & maintainer-only boundaries**: use Conventional Commits (`feat:`, `fix:`, `stealth:`, `perf:`, `docs:`, `chore:`), keep PRs scoped to one concern, and fill out `.github/PULL_REQUEST_TEMPLATE.md` with verification commands and before/after numbers. Never bump versions, edit `CHANGELOG.md`, create tags, or touch `scripts/` release tooling — releases are maintainer-only.
