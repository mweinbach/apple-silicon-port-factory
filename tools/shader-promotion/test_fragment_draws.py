"""Regression tests for the draw verifier. These strings are parser inputs only."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import fragment_draws as draws


def loop_log():
    return "\n".join([
        "running 1 test",
        "test indexed_draw::prepared::physical_loops ... Metal API Validation Enabled",
        "Metal GPU Validation Enabled",
        *["loop preflight no live mips=0"] * 4,
        "loop preflight no live mips=1",
        *["loop preflight no live mips=0"] * 7,
        *["encoded/selected/ordinary=[0, 0, 0]"] * 4,
        "encoded/selected/ordinary=[1, 0, 1]",
        *["encoded/selected/ordinary=[1, 1, 0]"] * 3,
        "encoded/selected/ordinary=[1, 0, 1]",
        "encoded/selected/ordinary=[1, 1, 0]",
        "rejected indexed texture SRV t33 space 1, table slot 34: no tracked compatible write",
        "encoded/selected/ordinary=[1, 0, 0]",
        "encoded/selected/ordinary=[1, 1, 0]",
        "dyld has neither converter loaded",
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;",
    ])


class FragmentDraws(unittest.TestCase):
    def test_zero_trip_and_missing_report(self):
        text = loop_log()
        report = draws.check_log("loops", text, True)
        self.assertEqual(report["rejected"], 33)
        self.assertEqual(report["counters"][4], (1, 0, 1))
        self.assertEqual(report["counters"][10], (1, 0, 0))
        complete = text.replace("[1, 0, 0]", "[1, 0, 1]")
        draws.check_log("loops", complete, True)
        with self.assertRaises(ValueError):
            draws.check_log("loops", complete.replace("[1, 0, 1]", "[1, 0, 0]", 1), True)

    def test_missing_evidence_and_failed_validation(self):
        text = loop_log()
        for needle in ["API Validation", "GPU Validation", "dyld has neither",
                       "1 passed", "running 1 test", "physical_loops",
                       "no live mips=1", "SRV t33", "slot 34", "[0, 0, 0]"]:
            with self.subTest(needle=needle), self.assertRaises(ValueError):
                draws.check_log("loops", text.replace(needle, "", 1), True)
        for extra in ["validation error", "XPC_ERROR_CONNECTION_INTERRUPTED",
                      "encoded/selected/ordinary=[1, 1, 0]", "rejected indexed",
                      "invalid Metal usage", "test result: ok. 1 passed; 0 failed; 0 ignored;"]:
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                draws.check_log("loops", text + "\n" + extra, True)
        with self.assertRaises(ValueError):
            draws.check_log("loops", text, False)

    def test_exact_failure_position(self):
        text = loop_log()
        fault = next(line for line in text.splitlines() if "rejected indexed" in line)
        reordered = text.replace(fault, "").replace("dyld has", fault + "\ndyld has")
        with self.assertRaisesRegex(ValueError, "wrong draw"):
            draws.check_log("loops", reordered, True)

    def test_no_inherited_validation_or_fallback(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for validate in (False, True):
                with patch.dict("os.environ", {"MTL_SHADER_VALIDATION_ENABLE_PIPELINES": "skip",
                                               "PORT_SHADER_CACHE_FALLBACK": "1",
                                               "MTL_DEBUG_LAYER": "1"}), \
                     patch.object(draws.subprocess, "run", side_effect=OSError) as run:
                    with self.assertRaises(OSError):
                        draws.run_one(root / str(validate), root / "bindings", "loops",
                                      validate, "full")
                    env = run.call_args.kwargs["env"]
                    self.assertNotIn("MTL_SHADER_VALIDATION_ENABLE_PIPELINES", env)
                    self.assertEqual(env["PORT_SHADER_CACHE_FALLBACK"], "0")
                    self.assertEqual(env.get("MTL_DEBUG_LAYER"), "1" if validate else None)
                    self.assertEqual(env.get("MTL_SHADER_VALIDATION"), "1" if validate else None)
                    self.assertEqual(env.get("MTL_SHADER_VALIDATION_COMPILER_INLINING"),
                                     "full" if validate else None)

    def test_target_and_profile_identity(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            exe, cargo = root / "bindings", root / "events"
            source = root / "d3d12-metal/tests/gpu_native_bindings.rs"
            mesh = ["experimental-prepared-gradients"]
            event = dict(reason="compiler-artifact", executable=str(exe),
                         target=dict(name="gpu_native_bindings", kind=["test"], src_path=str(source)),
                         profile=dict(test=True), features=mesh)
            cargo.write_text(json.dumps(event))
            identity = dict(features=["experimental-prepared-loops"], mesh_features=mesh,
                            cargo_sha256=draws.file_hash(cargo))
            with patch.object(draws.fragment_profiles, "verify", return_value=identity):
                def check(case="loops", program=exe):
                    return draws.identify("checked-loops", case, root / "dxil-metal", cargo, program)

                self.assertEqual(check(), identity)
                with self.assertRaises(ValueError):
                    check(program=root / "other")
                for case in ("neighbors", "runs", "pair", "triple"):
                    with self.assertRaises(ValueError):
                        check(case)
                cargo.write_text(json.dumps(event) + "\n")
                with self.assertRaises(ValueError):
                    check()
                cargo.write_text(cargo.read_text() * 2)
                identity["cargo_sha256"] = draws.file_hash(cargo)
                with self.assertRaises(ValueError):
                    check()


if __name__ == "__main__":
    unittest.main()
