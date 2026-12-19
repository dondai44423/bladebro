# Print the edit loop without starting a build.
default:
    @echo {{quote(if executor == "" { "Builds run here." } else { "Builds and tests run through " + executor + ". Edit here. Use just on <command> for probes." })}}
    @echo 'just dev <module-or-file>    just ready before handoff    just --list'

# Resolve the runner once. A protected machine must never fall back to local builds.
executor := `python3 tools/build_runner.py`
worker := if executor == "" { "" } else { quote(executor) + " " }

# Run a probe or a one-off command beside the build artifacts.
[positional-arguments]
on +command:
    @{{worker}}"$@"

# Run one library module, binary or integration file. Zero matches fail.
dev scope:
    @{{worker}}python3 tools/workflow.py dev {{quote(scope)}}

# Format the editing checkout.
fmt:
    cargo fmt --all

# Compile without running tests.
check:
    @{{worker}}python3 tools/workflow.py check

# Build the CLI used by probes.
bin:
    @{{worker}}python3 tools/workflow.py bin

# Run all Rust tests including the Hermes subprocess contract and doctests.
test:
    @{{worker}}python3 tools/workflow.py test

# Show free disk, build artifacts and the compiler cache on the build host.
space:
    @{{worker}}sh -ec 'df -h .; for d in target "$SCCACHE_DIR"; do if [ -d "$d" ]; then du -shx "$d"; fi; done'

# Full PR checks in one build directory.
ready:
    @{{worker}}python3 tools/workflow.py ready

# Maintainer only. Prepare the release commit and push main and its tag together.
ship version:
    @bash scripts/release-prep.sh {{quote(version)}} --push

# Show CI and release runs for this commit without waiting.
runs:
    @gh run list --commit "$(git rev-parse HEAD)" --limit 10 --json workflowName,event,status,conclusion,url --jq '.[] | [.workflowName, .event, (if .conclusion == "" then .status else .conclusion end), .url] | @tsv'
