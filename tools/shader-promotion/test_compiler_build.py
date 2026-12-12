import hashlib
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

    def test_identity_across_chunk_boundaries_hashes_every_byte(self):
        identity = "0123456789abcdef" * 2
        for chunk in (7, 32, 67):
            with patch.object(check, "PROGRAM_CHUNK_SIZE", chunk):
                for position in range(chunk + 1):
                    data = b"\x01" * position + identity.encode() + bytes(range(256))
                    self.exe.write_bytes(data)
                    with self.subTest(chunk=chunk, position=position):
                        self.assertEqual(check.program_hash(self.exe, identity),
                                         hashlib.sha256(data).hexdigest())

    def test_partial_identity_and_empty_fixture_are_rejected(self):
        identity = self.identity.encode()
        with patch.object(check, "PROGRAM_CHUNK_SIZE", 11):
            for data in (identity[:-1], identity[:16] + b"\0" + identity[16:],
                         identity[:15] + b"!" + identity[16:]):
                self.exe.write_bytes(data)
                with self.assertRaisesRegex(ValueError, "identity absent"):
                    check.program_hash(self.exe, self.identity)
                self.assertEqual(check.program_hash(self.exe, None), hashlib.sha256(data).hexdigest())
        self.exe.write_bytes(b"")
        with self.assertRaisesRegex(ValueError, "empty"):
            check.program_hash(self.exe, None)

    def test_verified_reuse(self):
        result = self.run_check()
        self.assertTrue(result["reused_library"])
        self.assertEqual(result["compiler"], self.identity)
        self.assertEqual(len(result["executable_sha256"]), 64)

    def test_stale_even_when_cargo_and_binary_agree(self):
        with self.assertRaisesRegex(ValueError, "stale compiler"):
            self.run_check("b" * 32)

    def kit(self):
        release = self.crate / "release"
        (release / "examples").mkdir(parents=True)
        for kind, name in [("bin", "dxil-metald"), ("example", "native-coverage"),
                           ("example", "shader_inputs")]:
            tool = (release if kind == "bin" else release / "examples") / name
            tool.write_bytes(b"fixture only" if name == "shader_inputs" else self.exe.read_bytes())
            tool.chmod(0o755)
            self.events.insert(-1, dict(reason="compiler-artifact", package_id="kit",
                                        target=dict(name=name, kind=[kind]),
                                        executable=str(tool)))
        return release

    def verify_kit(self, release, programs=("dxil-metald",), examples=("native-coverage", "shader_inputs")):
        self.log.write_text("".join(json.dumps(e) + "\n" for e in self.events))
        with patch.object(check, "rebuild", return_value=self.identity) as build:
            hashes = check.kit_hashes(self.log, release, self.crate, programs, examples)
            build.assert_called_once()
            return hashes

    def test_full_kit_checks_the_host_archive_from_the_runner_build(self):
        release = self.kit()
        runner = release / "port-runner"
        runner.write_bytes(self.exe.read_bytes())
        runner.chmod(0o755)
        host = release / "libport_loader.a"
        host.write_bytes(b"archive" + self.exe.read_bytes())
        src = self.crate.parent / "port-loader" / "src"
        binary = dict(reason="compiler-artifact", package_id="loader", features=["cli", "default"],
                      target=dict(name="port-runner", kind=["bin"], src_path=str(src / "bin/port-runner.rs")),
                      executable=str(runner))
        self.events.insert(-1, binary)
        archive = dict(reason="compiler-artifact", package_id="loader", features=["default", "cli"],
                       target=dict(name="port_loader", kind=["rlib", "staticlib"], src_path=str(src / "lib.rs")),
                       filenames=[str(host)])
        self.events.insert(-1, archive)
        hashes = self.verify_kit(release, programs=("port-runner",))
        self.assertEqual(hashes[host.name], hashlib.sha256(host.read_bytes()).hexdigest())
        for row in (binary, archive):
            with self.subTest(target=row["target"]["name"]):
                with patch.dict(row["target"], src_path=str(self.crate / "src/lib.rs")), \
                        self.assertRaisesRegex(ValueError, "port-loader and the intended checkout"):
                    self.verify_kit(release, programs=("port-runner",))
                for invalid in ([], "cli", ["cli", "cli"], ["cli", "extra"], ["cli"], ["default"]):
                    with self.subTest(features=invalid), patch.dict(row, features=invalid), \
                            self.assertRaisesRegex(ValueError, "port-loader"):
                        self.verify_kit(release, programs=("port-runner",))
        with patch.dict(binary, features=["cli"]), patch.dict(archive, features=["cli"]):
            self.assertEqual(self.verify_kit(release, programs=("port-runner",)), hashes)
        with patch.dict(archive["target"], kind="staticlib"), \
                self.assertRaisesRegex(ValueError, "static port-loader host"):
            self.verify_kit(release, programs=("port-runner",))
        archive["filenames"] = [str(runner)]
        with self.assertRaisesRegex(ValueError, "unexpected Cargo output"):
            self.verify_kit(release, programs=("port-runner",))
        archive["package_id"] = "other"
        with self.assertRaisesRegex(ValueError, "static port-loader host"):
            self.verify_kit(release, programs=("port-runner",))

    def test_kit_binds_executable_paths_and_hashes_fixture_writer(self):
        release = self.kit()
        regular = hashlib.sha256(self.exe.read_bytes()).hexdigest()
        self.assertEqual(self.verify_kit(release), {
            "dxil-metald": regular, "native-coverage": regular,
            "shader_inputs": hashlib.sha256(b"fixture only").hexdigest(),
        })
        (release / "examples/native-coverage").write_bytes(b"old compiler")
        with self.assertRaisesRegex(ValueError, "absent.*native-coverage"):
            self.verify_kit(release)

    def test_kit_refuses_stale_unrelated_or_duplicate_events(self):
        release = self.kit()
        for names in [(), ("dxil-metald", "dxil-metald"), ("../test",), ("shader_inputs",)]:
            with self.subTest(names=names), self.assertRaises(ValueError):
                self.verify_kit(release, names)
        self.events.insert(-1, self.events[-2])
        with self.assertRaisesRegex(ValueError, "found 2"):
            self.verify_kit(release)
        self.events.pop(-2)
        self.events[-2]["executable"] = str(self.exe)
        with self.assertRaisesRegex(ValueError, "unexpected Cargo output"):
            self.verify_kit(release)
        self.events[2]["env"][0][1] = "b" * 32
        with self.assertRaisesRegex(ValueError, "stale compiler"):
            self.verify_kit(release)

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
