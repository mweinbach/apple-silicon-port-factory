"""Exercise the packaged shader report parser in isolation on macOS.

The documents here are unit inputs. No launcher, Metal device, shader
archive, or installation is involved. Run check_precompiled_app.sh on the
signed app separately to verify actual playback.
"""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


@unittest.skipUnless(sys.platform == "darwin", "uses the system plutil JSON reader")
class ReportChecks(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Keep the standalone kit script self-contained. Evaluate only its
        # report functions. Never execute an app path from a unit test.
        script = Path(__file__).with_name("check_precompiled_app.sh").read_text()
        start = script.index("require_field() {")
        stop = script.index("\nrun() {", start)
        cls.check = "\n".join([
            "set -eu",
            "tmp=$1; mode=$2; version=$3",
            "namespace=example; compiler=native; requests=7; recipes=4",
            script[start:stop],
            "check_report",
        ])

    def setUp(self):
        self.doc = {
            "schema_version": 1,
            "command": "port-runner",
            "ok": True,
            "exit_code": 0,
            "error": None,
        }
        self.data = self.doc["data"] = {
            "shader_namespace": "example",
            "shader_compiler": "native",
            "shader_backend": "cache-only",
            "tier1_total": 0, "tier1_compiled": 0, "tier1_failed": 0,
            "tier1_new_compiles": 0,
            "pso_total": 0, "pso_compiled": 0, "pso_failed": 0,
            "pso_new_compiles": 0, "archive_written": None,
        }
        self.verify = self.data["verify"] = {
            "passed": True, "compiles": 0, "tier1_compiles": 0,
            "pso_total": 4, "pso_hits": 4, "pso_misses": 0,
            "tier1_total": 7, "tier1_hits": 7, "tier1_misses": 0,
        }

    def read(self, *, ok=False, mode="--verify-pso-cache", version="v2"):
        with tempfile.TemporaryDirectory() as folder:
            (Path(folder) / "report.json").write_text(json.dumps(self.doc))
            result = subprocess.run(
                ["/bin/sh", "-c", self.check, "check", folder, mode, "port-precompiled-" + version],
                text=True, capture_output=True, timeout=10,
            )
        self.assertEqual(result.returncode, 0 if ok else 1, result.stderr)
        if not ok:
            self.assertIn("Expected", result.stderr)

    def test_separate_verify_is_empty_even_with_full_hits(self):
        self.read(ok=True)
        for name in ("tier1_total", "tier1_compiled", "tier1_new_compiles",
                     "tier1_failed", "pso_total", "pso_compiled",
                     "pso_new_compiles", "pso_failed", "archive_written"):
            baseline = self.data.pop(name)
            with self.subTest(field=name, missing=True):
                self.read()
            for value in (1, "0"):
                with self.subTest(field=name, value=value):
                    self.data[name] = value
                    self.read()
            self.data[name] = baseline
        self.data["msl_reuse"] = {"builds": 1}
        self.read()

    def test_typed_envelope_and_identity(self):
        for obj, name, value in [
            (self.doc, "command", "port-factory"),
            (self.doc, "schema_version", "1"),
            (self.doc, "ok", "true"),
            (self.doc, "error", {"message": "failed"}),
            (self.doc, "exit_code", 1),
            (self.data, "shader_namespace", "other"),
            (self.data, "shader_compiler", "other"),
            (self.data, "shader_backend", "automatic"),
        ]:
            with self.subTest(field=name):
                saved = obj[name]
                obj[name] = value
                self.read()
                obj[name] = saved

    def test_inventory_and_misses(self):
        for name, saved in self.verify.items():
            with self.subTest(field=name):
                self.verify[name] = "true" if name == "passed" else saved + 1
                self.read()
                self.verify[name] = saved

    def test_preparation_can_build_device_pipelines_only(self):
        del self.data["verify"]
        self.data.update(tier1_total=7, tier1_compiled=7, pso_total=4,
                         pso_compiled=4, pso_new_compiles=4, archive_written="archive")
        self.read(mode="--prewarm-shaders", ok=True)
        self.data["tier1_new_compiles"] = 1
        self.read(mode="--prewarm-shaders")

    def test_legacy_reports_lack_producer_and_request_counts(self):
        del self.data["shader_compiler"], self.verify["tier1_total"], self.verify["tier1_hits"]
        self.read(version="v1", ok=True)
        self.read()
        self.verify["compiles"] = 1
        self.read(version="v1")


if __name__ == "__main__":
    unittest.main()
