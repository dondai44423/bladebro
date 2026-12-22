# Contributing to Bladebro

Keep pull requests small and single-purpose. Coding agents should also read [AGENTS.md](AGENTS.md) and [tools/README.md](tools/README.md).

## Development workflow

**Run `just` first, from the repository root.** It prints the selected runner. In a checkout configured for remote work, the following split applies to people and agents, including when reproducing an issue.

| Where | Work |
|---|---|
| Editing machine | Read and edit files, use `just fmt` to format, review diffs and handle Git and GitHub. |
| Build server | Compile, lint, test, build packages, run binaries, reproduce issues, benchmark and run browser probes. |

Use the recipes below from the editing machine. For any other check use `just on <command> [args...]`. For example, run `just bin` and then `just on target/gate/bladebro --version`. To run a pipeline or expand variables on the server, quote the whole script as one argument to `just on sh -ec '…'`.

The runner copies current sources, including uncommitted edits, when a queued job starts. The server copy is disposable. Keep code changes in the editing checkout. Inspect build outputs with `just on` and disk use with `just space`. Keep credentials, browser profiles and private captures out of test inputs. Record which machine ran each reproduction.

**If the runner is missing, unexpected or unreachable, stop and report the failure.** Never bypass the runner, retry locally or use an old laptop binary. `git config --local --get build.runner` shows the selected executable. A machine can require its absolute path in `~/.config/build-runners/bladebro`. The workflow checks this file even in a new clone. Independent contributors and CI without either setting run on their own machine.

The build host needs the pinned Rust toolchain, Python 3, Node.js for JavaScript fixtures and `just`. Build and test recipes share Cargo’s locked `gate` profile.

| When | Command |
| --- | --- |
| Editing Rust | `just dev src/ui.rs` or `just dev cli::args` |
| Checking the CLI entry point | `just dev src/main.rs` runs the CLI surface tests |
| Integration or Hermes contract | `just dev tests/page_unit.rs` or `just dev tests/hermes_cli.rs` |
| Type checking only | `just check` |
| Building a probe binary | `just bin` builds `target/gate/bladebro` |
| Storage on the build host | `just space` |
| Full Rust suite | `just test` |
| Required once before a PR | `just ready` runs formatting, workflow tests, all-target Clippy with warnings denied and the full suite |

A source file selects its module by test name. For UI, framing, artifacts and platform edits, pass the file path to compile just the independent modules. Use `just dev src/units.rs` to check them together. A name filter searches the product library. The full suite always tests the modules with their real callers.

Choose the parent or caller when tests live elsewhere. A missing match fails. The recipes isolate `BLADE_HOME`. On Linux the suite overlaps independent test binaries, runs browser cleanup alone and includes doctests. The release profile retains thin LTO and full optimization.

Pushes and PRs target five minutes. Linux checks both Mac architectures in parallel with the rest of CI. Windows runs native tests and checks the CLI. For a native Mac check before shipping, run `gh workflow run gate.yml --ref <branch>`. Add `-f intel_mac=true` for Intel.

**Maintainers** can rehearse a release with `gh workflow run release.yml --ref main`. This builds and verifies all five binaries without publishing. The separate **Mac verification** workflow runs the packaged binaries and unit tests on both Mac architectures after a successful rehearsal or release.

Use `just ship X.Y.Z` with committed release notes on clean `main`. The tag builds all five binaries in parallel on Linux and Windows. Publication waits for the tests, both Mac format checks, ABI checks and checksums. The branch still checks Android and the minimum Rust version. Check `just runs` for this commit.

GitHub stages the assets first. The launcher waits until npm serves all five native versions. GitHub Latest waits for the launcher. For a runner failure before publication, retry failed jobs with `gh run rerun <run-id> --failed`. To publish an existing unpublished tag manually, use `gh workflow run release.yml --ref main -f tag=vX.Y.Z -f publish=true`. Never republish a live launcher.

Every bug fix requires a regression test in `src/` (`#[cfg(test)]`) or `tests/` (or the matching live probe in `tools/`). Use a disposable `BLADE_HOME` when running manual checks — never point development runs at a personal browser profile.

## Scope Rules

**Accepted:**
- Bug fixes with regression coverage and readback-verified verdicts.
- Stealth fixes proven with `bladebro audit` (zero `FAIL`), `python3 tools/diff_oracle/oracle.py` (`divergent: 0`), and before/after results on `bot.sannysoft.com`, `incolumitas.com`, and `abrahamjuliot.github.io/creepjs`.
- Composable improvements to the existing 5 tools (`act`, `see`, `state`, `run`, `vision`), token-lean `extract=auto` site adapters (zero new tools or parameters, live-tested), performance wins with benchmarks, and Linux/macOS/Windows portability fixes.

**Rejected:**
- A 6th MCP tool (without an extraordinary, non-marginal capability).
- Any LLM/model call inside the driver.
- General CAPTCHA solving (detect and return `blocked:` with the remediation ladder; only site-gated, human-trivial single-checkbox adapters such as Reddit's humanity check are allowed).
- Chromium forks, `Function.prototype.toString` patches, or Chrome automation launch flags (`--enable-automation`, `--disable-blink-features=AutomationControlled`, …).
- Manual version bumps, `CHANGELOG.md` release tags, or local release artifacts (handled by the maintainer tag pipeline).

## Commits & License

Use [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `stealth:`, `perf:`, `docs:`, `chore:`). Contributions are licensed under [Apache-2.0](LICENSE).
