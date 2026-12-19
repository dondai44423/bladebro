## Summary

<!-- One-sentence description of the change and how it was verified. -->

## Issue and verification

<!-- Link the issue and the comments that determined scope. Give the smallest reproduction, expected and observed behavior, command, and result before and after the fix. Name the OS and whether the check ran locally, on a build server or in CI. Keep private addresses and credentials out. -->

## Type

- [ ] `fix` · [ ] `feat` · [ ] `stealth` · [ ] `perf` · [ ] `docs` · [ ] `chore`

## Checklist

- [ ] Focused regression tests pass with `just dev <file-or-module>`
- [ ] `just ready` passes before opening the PR
- [ ] Surface stays at 5 tools (`act`, `see`, `state`, `run`, `vision`) with zero LLM calls in the driver
- [ ] Relevant live probe from `tools/README.md` ran clean against a scratch `BLADE_HOME`

## Stealth Changes (if applicable)

- [ ] `bladebro audit` reports zero `FAIL` lines with stable stamps
- [ ] `python3 tools/diff_oracle/oracle.py` reports `divergent: 0`
- [ ] Live checks pass (`bot.sannysoft.com`, `incolumitas.com`, `abrahamjuliot.github.io/creepjs` 0% headless / 0% stealth) — paste before/after summary below
