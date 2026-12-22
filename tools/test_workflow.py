"""Regression checks for target selection and package publication."""

from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from build_runner import build_runner

from workflow import select


class RunnerPolicy(unittest.TestCase):
    def test_lost_or_replaced_runner_cannot_enable_local_execution(self):
        with tempfile.TemporaryDirectory() as tmp, \
             mock.patch.object(Path, "home", return_value=Path(tmp)), \
             mock.patch.object(subprocess, "check_output", return_value="") as config:
            self.assertEqual(build_runner(), "")
            pin = Path(tmp) / ".config/build-runners/bladebro"
            pin.parent.mkdir(parents=True)
            pin.write_text("/missing/build-runner")
            for setting in ("", "/another/runner", "/missing/build-runner"):
                config.return_value = setting
                with self.subTest(setting=setting), self.assertRaisesRegex(SystemExit, "Remote build required"):
                    build_runner()


class Targets(unittest.TestCase):
    def test_file_and_module_filters(self):
        self.assertEqual(select("src/cli/args/run.rs"), (["--lib"], "cli::args::run::"))
        self.assertEqual(select("src/page/mod.rs"), (["--lib"], "page::"))
        self.assertEqual(select("ui::tests"), (["--lib"], "ui::tests"))
        self.assertEqual(select("src/lib.rs"), (["--lib"], ""))

    def test_independent_modules_keep_their_original_filters(self):
        target = ["-p", "bladebro-units", "--lib"]
        self.assertEqual(select("src/ui.rs"), (target, "ui::"))
        self.assertEqual(select("src/platform.rs"), (target, "platform::"))
        for scope in ("ui", "ui_other::tests", "cli::ui"):
            self.assertEqual(select(scope), (["--lib"], scope))

    def test_external_binaries(self):
        for name in ("hermes_cli", "page_unit"):
            self.assertEqual(select(f"tests/{name}.rs"), (["--test", name], ""))
        # main.rs contains no unit tests. The CLI suite drives the actual binary.
        self.assertEqual(select("src/main.rs"), (["--test", "cli_surface"], ""))

    def test_no_accidental_full_run(self):
        for bad in ("", "src/none.rs", "build.rs", "src/../src/lib.rs", "--help"):
            with self.assertRaises(ValueError):
                select(bad)


@unittest.skipUnless(sys.platform == "linux", "the registry job runs on Linux")
class Publication(unittest.TestCase):
    def test_partial_batch_withholds_launcher_and_resumes_without_duplicates(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("scripts", "dist", "registry", "bin"):
                (root / name).mkdir()
            # Only fixture commands exist on this PATH. No npm client or credentials.
            for tool in ("awk", "bash", "chmod", "cp", "dirname", "grep", "mktemp", "rm", "tee"):
                (root / "bin" / tool).symlink_to(shutil.which(tool))
            (root / "bin/python3").symlink_to(sys.executable)
            fake = root / "bin/npm"
            fake.write_text("""#!/bin/bash
case "$1" in
    view)
        if [[ -e "$REG/bladebro-darwin-x64" && "$2" == bladebro-darwin-x64@1.2.3 ]]; then
            echo E404
            exit 1
        fi
        if [[ -e "$REG/${2%@*}" ]]; then echo 1.2.3; else echo E404; exit 1; fi ;;
    publish)
        name=${PWD##*/}
        [[ "$name" != "$FAIL" && ! -e "$REG/$name" ]] || exit 1
        if [[ "$name" == bladebro ]]; then
            targets=("$REG"/bladebro-*)
            [[ ${#targets[@]} == 5 && -e "$REG/confirmed" ]] || exit 1
        fi
        echo "$name" >> "$REG/log"
        : > "$REG/$name" ;;
    *) exit 1 ;;
esac
""")
            fake.chmod(0o755)
            # The package index still says 404. Only matching version
            # metadata with a distribution may unblock the launcher.
            curl = root / "bin/curl"
            curl.write_text("""#!/bin/bash
[[ "${@: -1}" == https://registry.npmjs.org/bladebro-darwin-x64/1.2.3 ]] || exit 1
if [[ ! -e "$REG/stale" ]]; then
    : > "$REG/stale"
    echo '{"name":"bladebro-darwin-x64","version":"1.2.2","dist":{"integrity":"test","tarball":"test"}}'
else
    : > "$REG/confirmed"
    echo '{"name":"bladebro-darwin-x64","version":"1.2.3","dist":{"integrity":"test","tarball":"test"}}'
fi
""")
            curl.chmod(0o755)
            sleep = root / "bin/sleep"
            sleep.write_text("#!/bin/bash\nexit 0\n")
            sleep.chmod(0o755)
            script = root / "scripts/publish-npm-ci.sh"
            shutil.copyfile("scripts/publish-npm-ci.sh", script)
            (root / "Cargo.toml").write_text('version = "1.2.3"\n')
            for pkg in Path("npm").glob("*/package.json"):
                (root / pkg.parent).mkdir(parents=True)
                (root / pkg).write_text('{"version":"1.2.3"}')
                if pkg.parent.name != "bladebro":
                    suffix = ".exe" if "windows" in pkg.parent.name else ""
                    (root / "dist" / (pkg.parent.name + suffix)).touch()

            def publish(fail=""):
                return subprocess.run(
                    ["bash", str(script), "dist"], cwd=root, capture_output=True, timeout=10,
                    env={"PATH": str(root / "bin"), "REG": str(root / "registry"), "FAIL": fail},
                )

            self.assertNotEqual(publish("bladebro-darwin-x64").returncode, 0)
            self.assertFalse((root / "registry/bladebro").exists())
            result = publish()
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(b"waiting for npm: bladebro-darwin-x64", result.stdout)
            self.assertIn(b"all six packages live", result.stdout)
            self.assertTrue((root / "registry/confirmed").exists())
            self.assertNotEqual(publish().returncode, 0)
            names = (root / "registry/log").read_text().splitlines()
            self.assertEqual(len(names), 6)
            self.assertEqual(names[-1], "bladebro")


if __name__ == "__main__":
    unittest.main()
