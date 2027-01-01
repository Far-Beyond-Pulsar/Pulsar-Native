"""What a failed job keeps: the scripts that gather it, run on stand-ins, and the workflows that upload it."""

import json
import os
import pathlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


@unittest.skipUnless(sys.platform == "linux", "the stand-ins are shell scripts")
class FailureArtifacts(unittest.TestCase):
    def test_results_render_differences_and_test_output_are_gathered(self):
        with tempfile.TemporaryDirectory() as folder:
            repo = pathlib.Path(folder)
            subprocess.run(["git", "init", "-q", str(repo)], check=True)
            write(repo / "target/nextest/ci/junit.xml", "<testsuites/>")
            write(repo / "crates/ui/a/target/layer-flicker/scroll/diff.png", "diff")
            write(repo / "target/tmp/run/frame.png", "frame")
            write(repo / "target/tmp/run/build.o", "object")
            environment = {key: value for key, value in os.environ.items() if key != "CARGO_TARGET_DIR"}
            subprocess.run(
                [str(ROOT / "scripts/collect-failure-artifacts.sh")], cwd=repo, env=environment, check=True
            )
            kept = repo / "target/failure-artifacts"
            files = sorted(str(p.relative_to(kept)) for p in kept.rglob("*") if p.is_file())
            self.assertEqual(
                files,
                [
                    "junit.xml",
                    "render-differences/crates_ui_a_target_layer-flicker/scroll/diff.png",
                    "tmp/run/frame.png",
                ],
            )

    def test_a_packaged_editor_that_fails_leaves_its_log_and_crash_reports(self):
        with tempfile.TemporaryDirectory() as folder:
            work = pathlib.Path(folder)
            package = work / "package"
            write(package / "manifest.json", json.dumps({"entry": "editor", "x": 0}, indent=1))
            write(package / "sdk/pulsar-sdk.json", '{\n  "dir": "one"\n}\n')
            write(package / "sdk/one/Cargo.toml", "")
            for sample in ("coin_run", "first_person", "platformer_2d"):
                write(package / "examples" / sample / "Pulsar.toml", "")
            write(package / "editor", "#!/bin/sh\necho \"thread 'main' panicked at editor.rs\"\nexec sleep 60\n")
            (package / "editor").chmod(0o755)
            archive = work / "editor.tar.gz"
            with tarfile.open(archive, "w:gz") as tar:
                for path in sorted(package.iterdir()):
                    tar.add(path, arcname=path.name)
            data = work / "data"
            write(data / "pulsar_engine/crash-reports/one/report.txt", "what happened")
            environment = dict(os.environ, XDG_DATA_HOME=str(data), DISPLAY=":0", PULSAR_FAILURE_DIR="kept")
            run = subprocess.run(
                [shutil.which("bash"), str(ROOT / "scripts/smoke-release.sh"), str(archive)],
                cwd=work,
                env=environment,
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertNotEqual(run.returncode, 0, run.stderr)
            self.assertIn("panicked at", (work / "kept/editor-run.log").read_text(), run.stderr)
            self.assertTrue((work / "kept/crash-reports/one/report.txt").is_file(), run.stderr)

    def test_every_job_that_runs_the_tests_uploads_what_a_failure_left(self):
        for workflow in ("ci.yml", "release.yml"):
            text = (ROOT / ".github/workflows" / workflow).read_text(encoding="utf-8")
            runs = text.count("run: scripts/run-tests.sh")
            self.assertEqual(text.count("run: scripts/collect-failure-artifacts.sh"), runs, workflow)
            self.assertEqual(text.count("path: target/failure-artifacts/"), runs, workflow)


if __name__ == "__main__":
    unittest.main()
