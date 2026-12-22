#!/usr/bin/env bash
# ── publish-npm-ci.sh: publish the six packages from CI artifacts ──────
# Usage: scripts/publish-npm-ci.sh <dist-dir>
# <dist-dir> holds the release binaries named exactly as the GitHub assets:
#   bladebro-linux-x64, bladebro-linux-arm64, bladebro-windows-x64.exe,
#   bladebro-darwin-x64, bladebro-darwin-arm64
# Order is fixed: platform packages first, the launcher last. If the launcher
# is already published at this version, fail closed. If an earlier run failed
# partway through (e.g. a transient Sigstore Rekor 409 during provenance),
# already-published platform packages are skipped while unpublished ones and
# the launcher complete.
set -euo pipefail

cd "$(dirname "$0")/.."
DIST="${1:-}"
[[ -d "$DIST" ]] || { echo "usage: scripts/publish-npm-ci.sh <dist-dir>" >&2; exit 1; }

VERSION=$(awk -F'"' '/^version = /{print $2; exit}' Cargo.toml)
[[ -n "$VERSION" ]] || { echo "ERROR: no version in Cargo.toml" >&2; exit 1; }
echo "publishing bladebro v$VERSION from $DIST"

platforms=(bladebro-linux-x64 bladebro-linux-arm64 bladebro-windows-x64 bladebro-darwin-x64 bladebro-darwin-arm64)
for pkg in bladebro "${platforms[@]}"; do
    want=$(python3 -c "import json;print(json.load(open('npm/$pkg/package.json'))['version'])")
    [[ "$want" == "$VERSION" ]] || { echo "ERROR: npm/$pkg is $want, Cargo.toml is $VERSION" >&2; exit 1; }
done

is_published() {
    local reply
    if reply=$(npm view "$1@$VERSION" version --prefer-online --fetch-retries=1 --fetch-timeout=8000 --fetch-retry-mintimeout=1000 2>&1); then
        if grep -Fxq "$VERSION" <<< "$reply"; then return 0; fi
    elif grep -q 'E404' <<< "$reply"; then
        return 1
    fi
    echo "ERROR: cannot verify $1@$VERSION with npm" >&2
    return 2
}

# Fail closed if the public launcher itself is already live at this version.
if is_published "bladebro"; then
    echo "ERROR: bladebro@$VERSION is already published — never republish a release" >&2
    exit 1
elif [[ $? != 1 ]]; then
    exit 1
fi

copy() {
    [[ -f "$1" ]] || { echo "ERROR: missing $1" >&2; exit 1; }
    cp "$1" "$2"
    chmod +x "$2"
}
copy "$DIST/bladebro-linux-x64"   npm/bladebro-linux-x64/bladebro
copy "$DIST/bladebro-linux-arm64" npm/bladebro-linux-arm64/bladebro
copy "$DIST/bladebro-windows-x64.exe" npm/bladebro-windows-x64/bladebro.exe
copy "$DIST/bladebro-darwin-x64"  npm/bladebro-darwin-x64/bladebro
copy "$DIST/bladebro-darwin-arm64" npm/bladebro-darwin-arm64/bladebro

publish_pkg() {
    local pkg="$1"
    local allow_skip="${2:-0}"

    if is_published "$pkg"; then
        if [[ "$allow_skip" == "1" ]]; then
            echo "  $pkg@$VERSION (already published — skipping)"
            return 0
        fi
        echo "ERROR: $pkg@$VERSION is already published — never republish a version" >&2
        exit 1
    elif [[ $? != 1 ]]; then
        exit 1
    fi

    local attempt log
    for attempt in 1 2 3; do
        echo "  $pkg@$VERSION (attempt $attempt/3)"
        log=$(mktemp)
        if ( cd "npm/$pkg" && npm publish --access public --provenance --no-audit --no-fund ) 2>&1 | tee "$log"; then
            rm -f "$log"
            return 0
        fi
        # Re-check registry first in case npm accepted the publish before a
        # transient response/tlog error surfaced.
        sleep 5
        if is_published "$pkg"; then
            echo "  $pkg@$VERSION confirmed live on registry after transient error"
            rm -f "$log"
            return 0
        elif [[ $? != 1 ]]; then
            rm -f "$log"
            exit 1
        fi
        if grep -qE 'TLOG_CREATE_ENTRY_ERROR|E5[0-9]{2}|E429|ETIMEDOUT|ECONNRESET|EAI_AGAIN' "$log"; then
            rm -f "$log"
            if [[ "$attempt" -lt 3 ]]; then
                local wait_s=$((attempt * 10))
                echo "  transient publish/provenance error for $pkg@$VERSION — retrying in ${wait_s}s..." >&2
                sleep "$wait_s"
                continue
            fi
        else
            rm -f "$log"
            exit 1
        fi
    done

    echo "ERROR: failed to publish $pkg@$VERSION after 3 attempts" >&2
    exit 1
}

# The platform packages are independent. Wait for every publisher even if
# one fails, and never start the launcher after a partial batch.
pids=()
for pkg in "${platforms[@]}"; do
    publish_pkg "$pkg" 1 &
    pids+=("$!")
done
failed=0
for pid in "${pids[@]}"; do
    if ! wait "$pid"; then failed=1; fi
done
if (( failed )); then
    echo "ERROR: a platform failed, launcher withheld" >&2
    exit 1
fi

# npm view can still see a cached package index after a successful publish.
# Check the exact public version on a miss. This is confirmation only, never
# permission to retry a publish or skip the duplicate checks above.
confirm_published() {
    local metadata
    if is_published "$1"; then
        return 0
    elif [[ $? != 1 ]]; then
        return 2
    fi
    metadata=$(curl -fsS --max-time 10 "https://registry.npmjs.org/$1/$VERSION") || return 1
    python3 -c '
import json, sys
data = json.load(sys.stdin)
dist = data.get("dist") or {}
ok = (data.get("name") == sys.argv[1] and data.get("version") == sys.argv[2]
      and dist.get("integrity") and dist.get("tarball"))
sys.exit(0 if ok else 1)
' "$1" "$VERSION" <<< "$metadata"
}

# npm can accept a tarball minutes before it serves that version. A
# launcher installed in that interval can silently miss its native package.
# Share one deadline across both stages and only retry visibility checks.
wait_for_registry() {
    local -a pending=("$@") missing pids
    local pkg i
    while (( SECONDS < deadline )); do
        pids=()
        for pkg in "${pending[@]}"; do
            confirm_published "$pkg" &
            pids+=("$!")
        done
        missing=()
        for i in "${!pids[@]}"; do
            if ! wait "${pids[i]}"; then missing+=("${pending[i]}"); fi
        done
        if (( ${#missing[@]} == 0 )); then return 0; fi
        pending=("${missing[@]}")
        echo "waiting for npm: ${pending[*]}"
        sleep 5
    done
    echo "ERROR: registry visibility not confirmed for ${pending[*]} — check before exposing Latest" >&2
    return 1
}

deadline=$((SECONDS + 900))
wait_for_registry "${platforms[@]}"
publish_pkg bladebro 0
wait_for_registry bladebro
echo "all six packages live at v$VERSION"
