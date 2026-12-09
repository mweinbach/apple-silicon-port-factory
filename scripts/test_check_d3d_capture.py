"""Host-only regression tests for the Direct3D capture check."""
from argparse import Namespace
from copy import deepcopy
from pathlib import Path
import tempfile
import math
import unittest

import check_d3d_capture as checker


class ExactReports(unittest.TestCase):
    def test_digest_is_ordered_and_includes_all_fields(self):
        digest = checker.rows_sha256
        rows = [{"index": 0, "notes": ["a", "b"]}, {"index": 1, "stage": "cs"}]
        self.assertEqual(digest(rows), digest([dict(reversed(list(r.items()))) for r in rows]))
        self.assertNotEqual(digest(rows), digest(reversed(rows)))
        self.assertNotEqual(digest(rows), digest(rows[:1]))
        self.assertNotEqual(digest(rows), digest(rows + rows[:1]))
        changed = deepcopy(rows)
        changed[0]["notes"].reverse()
        self.assertNotEqual(digest(rows), digest(changed))
        with self.assertRaises(ValueError):
            digest([{"time": math.nan}])

    def test_summary_requires_each_phase_and_identity(self):
        phases = ("build", "replay", "missing", "pipelines")
        result = {
            "requests_sha256": "r", "recipes_sha256": "p",
            "target": "macos-27.0", "native_compiler": "native",
            "device": None, "libraries_only": True,
            "rows_sha256": {
                p: checker.rows_sha256([{"phase": p}]) for p in phases
            },
        }
        checker.compare_outputs(dict(result, pipeline_msl_reuse={"reuses": 2}), result)
        for key in result:
            ref = deepcopy(result)
            del ref[key]
            with self.subTest(missing=key), self.assertRaises(ValueError):
                checker.compare_outputs(ref, result)
            with self.subTest(different=key), self.assertRaises(ValueError):
                checker.compare_outputs(dict(result, **{key: "other"}), result)
        for phase in phases:
            ref = deepcopy(result)
            del ref["rows_sha256"][phase]
            with self.subTest(missing=phase), self.assertRaisesRegex(ValueError, phase):
                checker.compare_outputs(ref, result)
            ref["rows_sha256"][phase] = checker.rows_sha256([])
            with self.subTest(different=phase), self.assertRaisesRegex(ValueError, phase):
                checker.compare_outputs(ref, result)

    def test_mismatched_inputs_stop_before_creating_output_or_starting_tools(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            for f in ("records.aw2m", "records.p2m"):
                (root / f).write_bytes(b"only checking input identity")
            args = Namespace(
                kit=root / "absent", requests=root, recipes=root, out=root / "out",
                target="macos-27.0", libraries_only=False,
                requests_sha256=None, recipes_sha256=None,
            )
            with self.assertRaisesRegex(ValueError, "same requests_sha256"):
                checker.check(args, {"requests_sha256": "stale"})
            self.assertFalse(args.out.exists())


if __name__ == "__main__":
    unittest.main()
