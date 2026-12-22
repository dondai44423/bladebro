#!/usr/bin/env python3
"""Exercise the maintainer release script with a fake Git and disposable tree."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

repo = Path(__file__).resolve().parents[2]
with tempfile.TemporaryDirectory(prefix="blade-release-test-") as tmp:
    root = Path(tmp)
    commands = root / "bin"
    commands.mkdir()
    # No Git client, network tools, credentials, or actual release targets.
    for tool in ("dirname", "bash"):
        (commands / tool).symlink_to(shutil.which(tool))
    (commands / "python3").symlink_to(sys.executable)
    git = commands / "git"
    git.write_text("""#!/bin/bash
case "$1" in
    branch) echo main ;;
    status) if [[ "$MODE" == dirty ]]; then echo " M Cargo.lock"; fi ;;
    rev-parse) [[ "$MODE" == duplicate ]] ;;
    add|commit|tag|push) echo "$@" >> calls ;;
    *) exit 2 ;;
esac
""")
    git.chmod(0o755)
    for name in ("scripts/check-release-tree.py", "scripts/release-prep.sh", "Cargo.toml", "Cargo.lock"):
        (root / name).parent.mkdir(exist_ok=True)
        shutil.copyfile(repo / name, root / name)
    for path in (repo / "npm").glob("*/package.json"):
        directory = root / "npm" / path.parent.name
        directory.mkdir(parents=True)
        shutil.copyfile(path, directory / path.name)
        (directory / "LICENSE").touch()

    notes = root / "CHANGELOG.md"
    notes.write_text("## [Unreleased]\n\n- Test release\n\n[Unreleased]: https://example.org/compare/v1.0.0...HEAD\n")
    env = {"PATH": str(commands)}
    version = "99.8.7"

    def prepare(mode):
        return subprocess.run(
            ["bash", "scripts/release-prep.sh", version, "--push"], cwd=root,
            env=dict(env, MODE=mode), capture_output=True, text=True, timeout=10,
        )

    tracked = [root / "Cargo.toml", root / "Cargo.lock", notes, *root.glob("npm/*/package.json")]
    for mode in ("dirty", "duplicate", "no-notes"):
        if mode == "no-notes":
            original = notes.read_text()
            notes.write_text(original.replace("- Test release", ""))
        before = [p.read_bytes() for p in tracked]
        result = prepare(mode)
        assert result.returncode != 0 and not (root / "calls").exists(), mode
        assert [p.read_bytes() for p in tracked] == before, mode
        if mode == "no-notes":
            notes.write_text(original)
        print("PASS release refused before editing", mode)

    result = prepare("clean")
    assert result.returncode == 0, result.stderr
    calls = (root / "calls").read_text().splitlines()
    assert [s.split()[0] for s in calls] == ["add", "commit", "tag", "push"], calls
    assert calls[-1] == f"push --atomic origin main refs/tags/v{version}", calls
    print("PASS manifest promotion and atomic push")

    def rejects(path, changed, message):
        original = path.read_text()
        path.write_text(changed)
        result = subprocess.run(
            ["python3", "scripts/check-release-tree.py", version], cwd=root, env=env,
            capture_output=True, text=True, timeout=10,
        )
        assert result.returncode != 0 and message in result.stderr, result.stderr
        path.write_text(original)
        print("PASS inconsistent release refused", message)

    lock = root / "Cargo.lock"
    rejects(lock, lock.read_text().replace(version, "1.0.0"), "Cargo.lock")
    launcher = root / "npm/bladebro/package.json"
    meta = json.loads(launcher.read_text())
    meta["optionalDependencies"].pop("bladebro-darwin-x64")
    rejects(launcher, json.dumps(meta), "optionalDependencies")
