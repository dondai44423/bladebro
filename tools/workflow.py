"""One Cargo profile for the edit loop and the pre-PR gate."""

from concurrent.futures import ThreadPoolExecutor
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

from build_runner import build_runner

PROFILE = ["--locked", "--profile", "gate"]


# These modules use the original implementations and tests in src/units.rs.
# A bare filter can also match a test elsewhere, so leave it on the product.
UNITS = {"artifacts", "framing", "platform", "ui"}


def select(scope):
    target = ["--lib"]
    if scope.endswith(".rs"):
        path = Path(scope)
        if not path.is_file():
            raise ValueError(f"no Rust file {scope}")
        parts = list(path.with_suffix("").parts)
        if not all(p.isidentifier() for p in parts):
            raise ValueError("use repository-relative paths")
        if len(parts) == 2 and parts[0] == "tests":
            return ["--test", parts[1]], ""
        if parts == ["src", "main"]:
            return ["--test", "cli_surface"], ""
        if parts[0] != "src" or len(parts) < 2:
            raise ValueError("expected src/ or a top-level tests/*.rs file")
        parts.pop(0)
        if parts == ["lib"] or parts[-1] == "mod":
            parts.pop()
        if parts == ["units"]:
            return ["-p", "bladebro-units", "--lib"], ""
        if parts and parts[0] in UNITS:
            target = ["-p", "bladebro-units", "--lib"]
        scope = "::".join(parts) + "::" if parts else ""
    elif not re.fullmatch(r"\w+(?:::\w+)*", scope):
        raise ValueError("use a test name, module such as cli::args or relative Rust file")
    return target, scope


def run(*args, focused=False):
    print("+", " ".join(args), flush=True)
    if not focused:
        subprocess.run(args, check=True)
        return
    # Cargo's test filter normally exits successfully even for a typo.
    result = subprocess.run(args, stdout=subprocess.PIPE)
    sys.stdout.buffer.write(result.stdout)
    result.check_returncode()
    if b"running 0 tests" in result.stdout.splitlines():
        sys.exit("No tests matched. Use the caller's module or integration file.")


def run_binary(item):
    name, binary = item
    start = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="bb-") as home:
        result = subprocess.run([binary], env=dict(os.environ, BLADE_HOME=home),
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if result.returncode:
        sys.stderr.buffer.write(result.stdout)
    summary = next((line for line in result.stdout.splitlines()
                    if line.startswith((b"test result:", b"PASS Hermes native"))), b"")
    print(f"{name}  {time.monotonic() - start:.2f}s  {summary.decode()}", flush=True)
    return result.returncode


def suite():
    # Cargo owns discovery and compilation. Linux can overlap independent
    # binaries without splitting Rust's test harness or the custom Hermes main.
    if sys.platform != "linux" or os.getenv("CARGO_BUILD_TARGET"):
        run("cargo", "test", *PROFILE)
        return
    build = subprocess.run(["cargo", "test", *PROFILE, "--no-run",
                            "--message-format=json-render-diagnostics"],
                           stdout=subprocess.PIPE, check=True)
    tests = {}
    for line in build.stdout.splitlines():
        item = json.loads(line)
        if item["reason"] == "compiler-artifact" and item["profile"]["test"] and item["executable"]:
            target = item["target"]
            name = target["name"] if target["kind"] == ["test"] else target["kind"][0]
            if name in tests:
                sys.exit(f"Duplicate test target: {name}")
            tests[name] = item["executable"]
    expected = {"lib", "bin", *(p.stem for p in Path("tests").glob("*.rs"))}
    missing = expected - tests.keys()
    if missing:
        sys.exit(f"Missing Cargo test binaries: {sorted(missing)}")
    # A second browser launch could reap the exact orphan these tests try
    # to detect. Keep the entire cleanup binary exclusive.
    isolated = tests.pop("launch_failure_cleanup")
    first = ("daemon_lifecycle", "lib", "mcp_lifecycle")
    order = sorted(tests.items(), key=lambda pair: pair[0] not in first)
    with ThreadPoolExecutor(max_workers=4) as pool:
        failures = list(pool.map(run_binary, order))
    if any(failures) or run_binary(("launch_failure_cleanup", isolated)):
        sys.exit(1)
    run("cargo", "test", *PROFILE, "--doc")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("task", choices=["check", "bin", "test", "dev", "ready"])
    parser.add_argument("scope", nargs="?")
    args = parser.parse_args()
    if (args.task == "dev") != bool(args.scope):
        parser.error("dev requires one test scope")
    if args.task == "dev":
        try:
            target, name = select(args.scope)
        except ValueError as e:
            parser.error(str(e))
        run("cargo", "test", *PROFILE, *target, *([name] if name else []), focused=True)
        return
    if args.task == "ready":
        run("cargo", "fmt", "--all", "--check")
        run(sys.executable, "tools/test_workflow.py")
        run("cargo", "clippy", *PROFILE, "--workspace", "--all-targets", "--", "-D", "warnings")
    if args.task in ("ready", "test"):
        suite()
    elif args.task == "bin":
        run("cargo", "build", *PROFILE, "--bin", "bladebro")
    else:
        run("cargo", "check", *PROFILE)


if __name__ == "__main__":
    # Direct Python invocations follow the same checkout setting as just.
    runner = build_runner()
    if runner:
        os.execvp(runner, [runner, "python3", "tools/workflow.py", *sys.argv[1:]])
    # Same desktop budget as capped. Scope creation and a nonzero test exit
    # must be distinct: a failing command should never run twice.
    if sys.platform == "linux" and not os.getenv("CAPPED_ACTIVE") and not os.getenv("GITHUB_ACTIONS"):
        os.environ["CAPPED_ACTIVE"] = "1"
        quota = os.environ.get("CAPPED_QUOTA", str(len(os.sched_getaffinity(0)) * 70))
        prefix = []
        if shutil.which("systemd-run") and Path(os.getenv("XDG_RUNTIME_DIR", "/nonexistent"), "systemd/private").exists():
            prefix = ["systemd-run", "--user", "--scope", "--quiet", "-p", f"CPUQuota={quota}%", "--"]
        prefix += ["nice", "-n", "10"]
        if shutil.which("ionice"):
            prefix += ["ionice", "-c2", "-n7"]
        os.execvp(prefix[0], [*prefix, sys.executable, *sys.argv])
    with tempfile.TemporaryDirectory(prefix="bladebro-test-") as home:
        os.environ.update(BLADE_HOME=home, BLADE_NO_UPDATE_CHECK="1")
        try:
            main()
        except subprocess.CalledProcessError as error:
            sys.exit(error.returncode)
