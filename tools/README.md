# Verification Probes (`tools/`)

Follow the [development workflow](../CONTRIBUTING.md#development-workflow) from the repository root. Use the CLI built by `just ready` or `just bin`. Select only the probe covering the change and verify its browser readback. CI runs the core set in parallel.

**The table lists commands for the build host.** In a server-backed checkout, send each command through `just on`. Use `just on sh -ec '…'` for a command containing shell variables, assignments or `&&` so every step runs there. The shared builder sets `BLADEBRO` and provides a disposable `BLADE_HOME`. Keep personal profiles out of probes.

```sh
just on python3 tools/reliability_probe/agent_contract.py
```

On an independent machine without a runner, set `BLADEBRO=$PWD/target/gate/bladebro` in the environment and use a scratch browser profile.

## Core CI Probes (`probes.yml`)

| Command | Contract verified | Pass bar |
|---|---|---|
| `BLADE_HOME=$(mktemp -d) $BLADEBRO audit` | Local stealth vector suite (`tests/vectors.html`) + cross-run stability stamps (also run with `BLADE_PERMS=patch BLADE_MEDIA=patch BLADE_INCOGNITO=1`) | Zero `FAIL` lines, stable stamps |
| `python3 tools/diff_oracle/oracle.py` | Side-by-side stock Chrome vs Bladebro (`battery.js`) under identical 1600×900 Xvfb geometry; parser unit test at `tools/diff_oracle/test_oracle.py`; CreepJS lie-engine port in `lieport.js` | `divergent: 0` (`--lane real`: `expected: 0, divergent: 0`) |
| `python3 tools/qol_probe/run.py` | Framework editors (facade mount, late draft hydration, dead `execCommand`, node remount, Unicode), redirected focus, post-submit navigation, disabled controls, covered targets, modifier sequences, DOM timeout recovery, `fill`/`extract` in `batch`/`run`, `rb pause`, open shadow DOM, scoped reads (`editor.html`, `shadow.html`, `extract.html`, `reads.html`, `universal.html`, `router.html`) | Exit 0 with every check passing |
| `python3 tools/lane_matrix.py all 5` | Cold-start reliability and owned-process hygiene across all 5 lanes (`daemon`, `oneshot`, `mcp`, `mcp-pipe`, `real`), 5 rounds each | 25 / 25 clean starts |
| `python3 tools/gap44/probe.py 1 && python3 tools/gap44/probe.py 2` | Option/label addressing, wait readiness, dialog expectations, JSON template extraction, text PDF reading, proxy credential redaction across two fresh MCP runs | All checks pass ×2 |
| `python3 tools/reliability_probe/agent_contract.py` | Preflight validation before browser launch/mutation, full static `run` validation, nested optional failures, batch halts, JSON dialog/popup notices, `--marks` DOM isolation, tool schema parity | Exit 0 |
| `python3 tools/reliability_probe/persistence.py` | Graceful shutdown storage flush (`localStorage` Unicode fidelity + process-tree cleanup) across one-shot CLI, WebSocket/pipe MCP EOF, and forked launchers | Exit 0 |
| `python3 tools/reliability_probe/download.py` | Authenticated cross-origin downloads over WebSocket and Unix pipe, attachment byte integrity, `body: true` single-request saves, aux-tab cleanup | Exit 0 |
| `python3 tools/reliability_probe/agent_ux.py` | Live `act read format=json` (textarea edits, `select`/disabled/optgroup choices, native + ARIA toggles), shadow/frame addressing, form errors, offscreen duplicate ranks, bounded searches and saved JSON lookups in `run` | Exit 0 |

## Targeted & Host-Integration Probes (Manual / Release)

| Command | Contract verified |
|---|---|
| `python3 tools/reliability_probe/release-preflight.py` | Disposable release fixture with fake Git. Checks refusal paths, synchronized versions and atomic push arguments. |
| `python3 tools/reliability_probe/macos-abi.py <arm64> <x64>` | Verify Mach-O architectures, macOS deployment targets, system libraries and embedded code signatures. |
| `python3 tools/reliability_probe/linux-abi.py <bins…>` | Release gate (`release.yml`): rejects Linux binaries requiring glibc symbols newer than `2.28` |
| `python3 tools/rb_live/attach_drift.py` | Switching from attach to agent mode with a live or externally closed tab preserves the original browser. Invalid calls cannot disclose the previous page after a switch. |
| `HELIUM_BINARY=/path/to/helium python3 tools/rb_live/helium.py` | End-to-end Helium discovery, clone immutability, profile/attach modes, and 5-tool dispatch |
| `python3 tools/gap44/webrtc_proxy.py` | Geometry coherence and fail-closed WebRTC behavior behind a forward proxy |
| `python3 tools/reliability_probe/browser-setup.py` | Normal/incognito profiles, flag merging, hash routes, delayed scripts and fetches, click navigation, network idle, cookie logout preservation, named sessions, Pi host detection |
| `python3 tools/reliability_probe/profile-permissions.py` | Fresh private profiles, refusal of symlinks and correction of loose permissions on owned directories |
| `python3 tools/reliability_probe/tiny_click.py` | Single-dispatch humanized clicks inside tiny/fractional-pixel hitboxes |
| `python3 tools/reliability_probe/run.py` / `polish.py` / `live464.py` / `qol465.py` | State fidelity, closed tabs, password masking, Unicode labels, nested frames, Markdown and log limits, waits and explicit toggle fills (`POLISH_OUT` saves JSON-RPC receipts) |
| `node tools/reliability_probe/pi-stdio.mjs` | Pi extension registration, 5-tool MCP handshake, and clean EOF teardown (Node ≥ 23) |
| `node tools/dsh_probe/package.mjs` / `run.mjs` / `profile.mjs` / `stock-browser.mjs` | DeepSeek Harness Cordis bundle resolver (`package.mjs`), live MCP bridge + attachment store (`DSH_RUNTIME=...`, Node ≥ 22.19), and full Web profile lifecycle (`DSH_HOME=...`) |
| `python3 tools/hermes_probe/run.py --hermes-root … --python … --output …` | Live `bladebro hermes on|off|status` against an installed Hermes CLI and dispatcher (`tests/hermes_cli.rs` covers the portable mock contract in `just test`) |
