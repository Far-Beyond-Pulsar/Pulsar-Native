"""What the workflows must keep true and no run of theirs would notice."""

import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
GITHUB = ROOT / ".github"


def read(path):
    return path.read_text(encoding="utf-8")


class CiSetup(unittest.TestCase):
    def test_the_build_cache_is_keyed_by_toolchain_lockfile_and_target(self):
        action = read(GITHUB / "actions" / "setup-rust" / "action.yml")
        cache = action[action.index("Swatinem/rust-cache"):]
        self.assertIn("key: ${{ inputs.target }}", cache)
        # rust-cache hashes these itself when they are at the workspace's root.
        for name in ("rust-toolchain.toml", "Cargo.lock"):
            self.assertTrue((ROOT / name).is_file(), name)

    def test_no_job_rewrites_the_reference_data_tests_compare_with(self):
        switches = r"\b(UPDATE_INSTALLED_PLUGINS|PULSAR_SCHEMA_WRITE|PULSAR_UPDATE_SNAPSHOT|UPDATE_GOLDEN)\b"
        for path in [*GITHUB.rglob("*.yml"), *(ROOT / "scripts").glob("*.sh")]:
            self.assertIsNone(re.search(switches, read(path)), path)

    def test_a_test_run_that_changes_committed_files_fails(self):
        ci = read(GITHUB / "workflows" / "ci.yml")
        self.assertIn("git status --porcelain --untracked-files=no", ci)

    def test_nothing_is_released_before_a_packaged_editor_opened_a_project(self):
        package = read(GITHUB / "workflows" / "package-engine.yml")
        # A package is uploaded only after the smoke test, which no condition of its own skips on failure.
        smoke = package.index("scripts/smoke-release.sh")
        self.assertLess(smoke, package.index("name: release-engine-${{ matrix.platform }}"))
        release = read(GITHUB / "workflows" / "release.yml")
        self.assertIn("test -f all-artifacts/pulsar_engine-windows-x86_64.zip", release)
        self.assertIn("needs: [check-version, upload-release]\n", release)
        self.assertIn("needs: [check-version, upload-release, docker-release]\n", release)


if __name__ == "__main__":
    unittest.main()
