"""scripts/smoke-release.sh, on packages whose editor is a short shell script."""

import io
import os
import pathlib
import subprocess
import sys
import tarfile
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[2] / "scripts" / "smoke-release.sh"
OPENS = 'echo "Scene loaded from: level"\n'


@unittest.skipUnless(sys.platform.startswith("linux"), "needs Linux")
class SmokeRelease(unittest.TestCase):
    def smoke(self, editor):
        """Run the script on a whole package whose editor does `editor`."""
        files = {
            "manifest.json": '{\n  "entry": "pulsar_engine",\n}\n',
            "pulsar_engine": "#!/bin/sh\n" + editor,
            "sdk/pulsar-sdk.json": '{\n  "dir": "engine"\n}\n',
            "sdk/engine/Cargo.toml": "",
        }
        for sample in ("coin_run", "first_person", "platformer_2d"):
            files[f"examples/{sample}/Pulsar.toml"] = ""
        with tempfile.TemporaryDirectory() as folder:
            archive = pathlib.Path(folder) / "package.tar.gz"
            with tarfile.open(archive, "w:gz") as package:
                for name, text in files.items():
                    entry = tarfile.TarInfo(name)
                    entry.size = len(text.encode())
                    entry.mode = 0o755
                    package.addfile(entry, io.BytesIO(text.encode()))
            # A display is named so that the script does not look for xvfb-run.
            environment = dict(
                os.environ, DISPLAY=":0", PULSAR_SMOKE_LEVEL_WAIT="3", PULSAR_SMOKE_ALIVE_AFTER="2"
            )
            return subprocess.run(
                ["bash", str(SCRIPT), str(archive)],
                env=environment,
                capture_output=True,
                text=True,
                timeout=60,
            )

    def assert_fails(self, editor, message):
        run = self.smoke(editor)
        self.assertEqual(run.returncode, 1, run.stdout + run.stderr)
        self.assertIn(message, run.stderr)

    def test_an_editor_that_opens_the_project_and_keeps_running_passes(self):
        run = self.smoke(OPENS + "exec sleep 30\n")
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)

    def test_an_editor_that_ends_by_itself_fails_whatever_its_status(self):
        for status in (0, 1, 101, 134, 139):
            with self.subTest(status=status):
                self.assert_fails(f"exit {status}\n", f"exit status {status}")
                self.assert_fails(OPENS + f"sleep 1\nexit {status}\n", f"exit status {status}")

    def test_a_panic_fails_although_the_editor_keeps_running(self):
        self.assert_fails(OPENS + 'echo "thread panicked at x.rs"\nexec sleep 30\n', "panicked")

    def test_an_editor_that_never_opens_the_project_fails(self):
        self.assert_fails("exec sleep 30\n", "did not open the project")


if __name__ == "__main__":
    unittest.main()
