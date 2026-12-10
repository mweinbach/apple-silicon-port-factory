import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
import json

import compiler_build as check


class CompilerBuild(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.crate = Path(tmp.name).resolve()
        self.identity = "a" * 32
        self.exe = self.crate / "test"
        self.exe.write_bytes(b"prefix" + self.identity.encode() + b"suffix")
        self.log = self.crate / "cargo.jsonl"

        def artifact(name, kind, path):
            return dict(reason="compiler-artifact", package_id="id", fresh=True,
                        features=["foo", "bar"],
                        target=dict(name=name, kind=[kind], src_path=str(self.crate / path)))

        self.events = [
            artifact("build-script-build", "custom-build", "build.rs"),
            artifact("dxil_metal", "lib", "src/lib.rs"),
            dict(reason="build-script-executed", package_id="id",
                 env=[["PORT_SHADER_BUILD", self.identity]]),
            dict(reason="build-finished", success=True),
        ]

    def run_check(self, expected=None):
        self.log.write_text("".join(json.dumps(e) + "\n" for e in self.events))
        with patch.object(check, "rebuild", return_value=expected or self.identity) as build:
            result = check.verify(self.log, self.exe, self.crate)
            build.assert_called_once_with(self.crate, ["bar", "foo"])
            return result

    def test_each_translation_feature_changes_the_key(self):
        crate = Path(__file__).resolve().parents[2] / "crates/dxil-metal"
        packages = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--format-version=1", "--locked", "--offline", "--no-deps"],
            cwd=crate,
        ))["packages"]
        package, = [p for p in packages if p["name"] == "dxil-metal"]
        shared = {"default", "metal", "tools"}
        active = set(package["features"]) - shared
        self.assertIn("experimental-directory-owner", active)
        tool = self.crate / "identity"
        subprocess.run(["rustc", "--edition=2021", "-C", "opt-level=1", "build.rs", "-o", tool],
                       cwd=crate, check=True)

        def identity(names):
            return check.run_identity(tool, crate, names)

        with patch.dict(os.environ, CARGO_CFG_FEATURE="experimental-other-build"):
            base = identity([])
            self.assertEqual(identity(sorted(shared)), base)
            full = identity(sorted(active))
            self.assertEqual(identity(sorted(active | shared, reverse=True)), full)
            keys = {base, full}
            for name in sorted(active):
                with self.subTest(feature=name):
                    # Test one omission at a time even for a feature that
                    # normally enables other passes as dependencies.
                    key = identity(sorted(active - {name}))
                    self.assertNotIn(key, keys)
                    keys.add(key)

    def test_verified_reuse(self):
        result = self.run_check()
        self.assertTrue(result["reused_library"])
        self.assertEqual(result["compiler"], self.identity)
        self.assertEqual(len(result["executable_sha256"]), 64)

    def test_stale_even_when_cargo_and_binary_agree(self):
        with self.assertRaisesRegex(ValueError, "stale compiler"):
            self.run_check("b" * 32)

    def test_wrong_program(self):
        self.exe.write_bytes(b"another build")
        with self.assertRaisesRegex(ValueError, "absent"):
            self.run_check()

    def test_untrusted_or_incomplete_evidence(self):
        for mutate in [
            lambda e: e[0]["target"].update(src_path="other/build.rs"),
            lambda e: e[1]["features"].append("extra"),
            lambda e: e[1]["features"].append("bad=flag"),
            lambda e: e.insert(1, e[0]),
            lambda e: e[2]["env"].append(e[2]["env"][0]),
            lambda e: e[2].update(package_id="other"),
            lambda e: e[2]["env"][0].__setitem__(1, "short"),
            lambda e: e[1].update(fresh="false"),
            lambda e: e[3].update(success=False),
            lambda e: e[3].update(success=1),
            lambda e: e.insert(0, e[3]),
            lambda e: e.insert(0, []),
            lambda e: e.pop(),
        ]:
            events = json.loads(json.dumps(self.events))
            mutate(events)
            with self.subTest(events=events), patch.object(check, "rebuild") as build:
                self.log.write_text("".join(json.dumps(e) + "\n" for e in events))
                with self.assertRaises(ValueError):
                    check.verify(self.log, self.exe, self.crate)
                build.assert_not_called()


if __name__ == "__main__":
    unittest.main()
