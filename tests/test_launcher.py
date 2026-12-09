import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from app_launcher import LaunchError, RewriteLaunch, locate_rewrite


SOURCE = Path(__file__).resolve().parents[1]
IS_WINDOWS = os.name == "nt"
CONSOLE = "simplerpa_console.exe" if IS_WINDOWS else "simplerpa_console"
ENGINE = "simplerpa.exe" if IS_WINDOWS else "simplerpa"


class LauncherTests(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.source = Path(self.tmp.name) / "旧版 与 新版"
        self.source.mkdir()
        self.env = {
            name: value
            for name, value in os.environ.items()
            if name not in {"SIMPLERPA_CONSOLE", "SIMPLERPA_ENGINE", "SIMPLERPA_CONFIG"}
        }
        self.env.update(PYTHONUTF8="1", PYTHONDONTWRITEBYTECODE="1")
        for name in ("main.py", "app_launcher.py"):
            shutil.copyfile(SOURCE / name, self.source / name)

    def _place(self, suffix, data=b"placeholder"):
        dest = self.source / suffix
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)
        return dest

    def _bundle(self, folder):
        return RewriteLaunch(
            self._place(folder / CONSOLE),
            self._place(folder / ENGINE),
            self._place(folder / "config" / "local.json"),
        )

    def _python(self, *args):
        return subprocess.run(
            [sys.executable, "-B", str(self.source / "main.py"), *args],
            cwd=self.source.parent,
            env=self.env,
            text=True,
            encoding="utf-8",
            capture_output=True,
            check=False,
        )

    def test_packaged_native_preferred_without_qt_or_jobs(self):
        plan = self._bundle(Path("."))
        self.assertEqual(locate_rewrite(self.source, {}), plan)
        result = self._python("--check-launch")
        self.assertEqual(result.returncode, 0, result.stderr)
        details = json.loads(result.stdout)
        self.assertEqual(details.keys(), plan.details().keys())
        self.assertEqual(details["mode"], "rewrite")
        self.assertIs(details["started"], False)
        # The Windows runner's temporary path may contain an NTFS 8.3 alias.
        # Compare file identity, not spelling, while still checking all three paths.
        for field in ("console", "engine", "config"):
            reported = Path(details[field]).resolve(strict=True)
            expected = getattr(plan, field).resolve(strict=True)
            self.assertTrue(reported.samefile(expected), f"{field}: {reported} != {expected}")
        self.assertFalse((self.source / "crash.log").exists())
        result = self._python("--legacy", "--check-launch")
        self.assertEqual(result.returncode, 1)
        self.assertIn("旧版编辑器", result.stderr)

    def test_old_source_mode_remains_available_and_preserves_qt_arguments(self):
        self._place(
            "gui/app.py",
            b"import json,sys\ndef run_app(): print(json.dumps(sys.argv[1:]))\n",
        )
        result = self._python("--check-launch")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), {"mode": "legacy", "started": False})
        self._bundle(Path("rewrite/portable"))
        result = self._python("--legacy", "-platform", "offscreen")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), ["-platform", "offscreen"])
        self.assertTrue((self.source / "crash.log").is_file())

    def test_partial_install_fails_instead_of_silently_opening_old_editor(self):
        self._place("gui/app.py")
        self._place(Path("rewrite/portable") / CONSOLE)
        self._place(Path("rewrite/engine/target/release") / ENGINE)
        self._place("rewrite/config/local.json", b"{}")
        result = self._python("--check-launch")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Rust", result.stderr)
        self.assertFalse((self.source / "crash.log").exists())

    def test_rewrite_only_and_invalid_override_report_failure(self):
        self._place("gui/app.py")
        self.assertEqual(self._python("--rewrite").returncode, 1)
        self._bundle(Path("rewrite/portable"))
        self.env["SIMPLERPA_CONSOLE"] = str(self.source / "missing")
        self.assertEqual(self._python("--check-launch").returncode, 1)

    def test_child_gets_exact_paths_and_no_shell(self):
        plan = self._bundle(Path("rewrite/portable"))
        with patch("app_launcher.subprocess.run") as call:
            call.return_value.returncode = 7
            self.assertEqual(plan.start({"PATH": "user space"}), 7)
        call.assert_called_once_with(
            [str(plan.console)],
            cwd=plan.console.parent,
            env={"PATH": "user space", "SIMPLERPA_ENGINE": str(plan.engine), "SIMPLERPA_CONFIG": str(plan.config)},
            shell=False,
        )

    @unittest.skipIf(IS_WINDOWS, "POSIX fake application uses a script shebang")
    def test_legacy_python_entry_really_starts_a_local_native_candidate(self):
        plan = self._bundle(Path("rewrite/portable"))
        plan.console.write_text(
            "#!/bin/sh\nprintf '%s\\n%s\\n' \"$SIMPLERPA_ENGINE\" \"$SIMPLERPA_CONFIG\"\nexit 7\n",
            encoding="ascii",
        )
        plan.console.chmod(0o700)
        result = self._python()
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [str(plan.engine), str(plan.config)])

    @unittest.skipUnless(IS_WINDOWS, "Windows native compatibility aliases")
    def test_windows_portable_aliases_check_package_without_launching(self):
        plan = self._bundle(Path("."))
        self._place("flutter_windows.dll")
        self._place("data/app.so")
        for name in ("Start-simpleRPA.cmd", "run.bat"):
            shutil.copyfile(SOURCE / "rewrite/packaging/Start-simpleRPA.cmd", self.source / name)
            result = subprocess.run(
                ["cmd.exe", "/d", "/c", name, "--check-launch"],
                cwd=self.source,
                env=self.env,
                capture_output=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(b"not started", result.stdout)
        plan.engine.unlink()
        result = subprocess.run(
            ["cmd.exe", "/d", "/c", "run.bat", "--check-launch"],
            cwd=self.source,
            env=self.env,
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn(b"Extract the entire ZIP", result.stderr)

    @unittest.skipUnless(IS_WINDOWS, "Windows child must be an .exe")
    def test_cmd_file_cannot_be_passed_as_native_console(self):
        cmd = self._place("really-a-shell-file.cmd")
        with self.assertRaises(LaunchError):
            locate_rewrite(self.source, {"SIMPLERPA_CONSOLE": str(cmd)})


if __name__ == "__main__":
    unittest.main()
