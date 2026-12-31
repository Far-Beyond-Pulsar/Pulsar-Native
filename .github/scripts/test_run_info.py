import json
import os
import tempfile
import unittest

import run_info


class RunInfo(unittest.TestCase):
    def test_names_revision_target_configuration_and_tools(self):
        with tempfile.TemporaryDirectory() as folder:
            path = os.path.join(folder, "run-info.json")
            run_info.main(["--out", path, "--", "scripts/run-tests.sh", "--all"])
            with open(path, encoding="utf-8") as file:
                info = json.load(file)
        self.assertEqual(len(info["revision"]), 40)
        self.assertEqual(info["configuration"]["command"], ["scripts/run-tests.sh", "--all"])
        for name in ("nextest", "cargo", "rustc"):
            self.assertIn(name, info["harness"])
        self.assertIn("target", info)

    def test_keeps_secrets_out(self):
        info = run_info.run_info([], {"PULSAR_REQUIRE_GPU": "1", "PULSAR_NET_PASSWORD": "x", "HOME": "/h"})
        self.assertEqual(info["configuration"]["environment"], {"PULSAR_REQUIRE_GPU": "1"})


if __name__ == "__main__":
    unittest.main()
