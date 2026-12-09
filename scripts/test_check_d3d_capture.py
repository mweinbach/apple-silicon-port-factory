"""Host-only regression tests for the Direct3D capture check."""
from argparse import Namespace
from copy import deepcopy
from pathlib import Path
import tempfile
import math
import unittest

import check_d3d_capture as checker


class StageIndex(unittest.TestCase):
    def setUp(self):
        contract = dict(stage="Compute", producer="native-dxil", metal_entry="main")
        self.row = dict(
            index=0, offset=1, framed_bytes=132, frame_hash="2" * 32, loss=None,
            request=dict(kind="Direct3D", input_sha256="1" * 64),
            translation=dict(contract, msl_sha256="2" * 64),
            artifact=dict(contract, key="a" * 32, aw2s_sha256="3" * 64, metallib_sha256="4" * 64),
        )
        self.build = dict(
            scope="standalone_stage", phase="metallib", schema=1,
            complete=True, errors=[], requests=[self.row],
        )

    def test_reopened_identity_excludes_only_the_build_specific_fields(self):
        reopened = deepcopy(self.row)
        reopened["translation"] = None
        before = checker.reopened_identity([self.row])
        self.assertEqual(before, checker.reopened_identity([reopened]))
        for key in ["request", "index", "artifact", "loss", "frame_hash", "framed_bytes", "offset"]:
            changed = dict(reopened, **{key: "bad"})
            self.assertNotEqual(before, checker.reopened_identity([changed]))

    def test_sorted_unique_library_index(self):
        other = deepcopy(self.row)
        other["index"] = 1
        other["artifact"]["key"] = "b" * 32
        self.build["requests"] = [other, self.row, deepcopy(self.row)]
        rows = checker.stage_rows(self.build)
        self.assertEqual(len(rows), 2)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            ns = "pf2-native-" + "f" * 32
            with self.assertRaises(ValueError):
                checker.stage_index(root, "../wrong", rows)
            path, pin = checker.stage_index(root, ns, rows)
            self.assertEqual(checker.sha(path), pin)
            lines = path.read_text().splitlines()
            self.assertEqual(lines[0], "PFSTAGE1\t" + ns)
            self.assertEqual(lines[1].split("\t"), ["a" * 32, *[str(i) * 64 for i in range(1, 5)]])
            self.assertTrue(lines[2].startswith("b" * 32 + "\t"))
            with self.assertRaises(FileExistsError):
                checker.stage_index(root, ns, rows)

    def test_refuse_conflicts_invalid_keys_and_unfinished_builds(self):
        for field, name, new in [
            ("translation", "msl_sha256", "a" * 64),
            ("request", "input_sha256", "b" * 64),
            ("artifact", "aw2s_sha256", "c" * 64),
            ("artifact", "metallib_sha256", "d" * 64),
            ("artifact", "key", "1" * 31),
            ("artifact", "stage", "Vertex"),
            ("translation", "producer", "reference"),
            ("translation", "metal_entry", "mismatch"),
        ]:
            other = deepcopy(self.row)
            other[field][name] = new
            with self.subTest(field=name), self.assertRaises(ValueError):
                checker.stage_rows(dict(self.build, requests=[self.row, other]))
        for change in [dict(requests=[]), dict(complete=False), dict(phase="cache_only"),
                       dict(schema=2), dict(errors=["failed"]), dict(scope="other")]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                checker.stage_rows(dict(self.build, **change))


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
