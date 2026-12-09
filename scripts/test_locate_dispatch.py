"""Byte-address controls for the dispatch inspection and replay join."""

import copy
import unittest

from locate_dispatch import explain, locate, references
from test_check_dispatches import comparison


def mip(offset, rows, width, block, depth=1, fmt=39):
    return dict(offset=offset, rows=rows, row_bytes=width * block,
                block_bytes=block, depth=depth, format=fmt)


def fixture():
    capture = dict(guarded_native_required=False, shader="b" * 32)
    doc = dict(schema="dispatch-inspection.v1", status="inspected", executed=False,
               snapshot_checksum="1" * 32, capture=capture, bindings=[], resources=[
                   dict(id=0, bytes=4, changed_in_capture=2, desc=dict(dimension=1, width=4),
                        before_hash="4" * 32, after_hash="a" * 32, packed_layout=dict(kind="buffer"))
               ])
    replay = dict(schema="dispatch-comparison.v1", mode="native", status="match", error=None,
                  snapshot_checksum=doc["snapshot_checksum"], capture=capture, recorded_skipped=False,
                  recorded=comparison(), candidate=comparison())
    return doc, replay


class PositionTests(unittest.TestCase):
    def test_depth_then_stencil_across_every_slice_and_mip(self):
        planes = [
            dict(offset=0, slice_bytes=164, mips=[mip(0, 5, 7, 4), mip(140, 2, 3, 4)]),
            dict(offset=328, slice_bytes=41, mips=[mip(0, 5, 7, 1, fmt=60), mip(35, 2, 3, 1, fmt=60)]),
        ]
        image = dict(bytes=410, desc=dict(dimension=3, width=7, height=5, depth_or_array_size=2, mip_levels=2),
                     packed_layout=dict(kind="texture", array_size=2, block_width=1, block_height=1, planes=planes))
        offset = 0
        for plane, size in enumerate((4, 1)):
            for layer in range(2):
                for level, (w, h) in enumerate(((7, 5), (3, 2))):
                    for y in range(h):
                        for x in range(w):
                            for b in range(size):
                                p = locate(image, offset)
                                self.assertEqual((plane, layer, level, x, y, b),
                                                 (p["plane"], p["array_slice"], p["mip"], p["x"],
                                                  p["y"], p["byte_in_block"]))
                                offset += 1
        self.assertEqual(offset, image["bytes"])
        for invalid in (-1, True, offset):
            with self.assertRaises(ValueError):
                locate(image, invalid)
        planes[1]["mips"][1]["offset"] = 36
        with self.assertRaises(ValueError):
            locate(image, 0)

    def test_volume_edge_blocks_respect_logical_extent_and_z_stride(self):
        levels = [mip(0, 2, 2, 16, depth=3, fmt=95), mip(192, 1, 1, 16, fmt=95)]
        image = dict(bytes=208, desc=dict(dimension=4, width=7, height=5, depth_or_array_size=3, mip_levels=2),
                     packed_layout=dict(kind="texture", array_size=1, block_width=4, block_height=4,
                                        planes=[dict(offset=0, slice_bytes=208, mips=levels)]))
        offset = 0
        for level, (w, h, depth) in enumerate(((7, 5, 3), (3, 2, 1))):
            for z in range(depth):
                for y in range(0, h, 4):
                    for x in range(0, w, 4):
                        for b in range(16):
                            p = locate(image, offset)
                            self.assertEqual((level, z, y, x, min(4, h-y), min(4, w-x), b),
                                             (p["mip"], p["z"], p["y"], p["x"], p["block_height"],
                                              p["block_width"], p["byte_in_block"]))
                            offset += 1
        self.assertEqual(offset, image["bytes"])
        for field in ("row_bytes", "rows", "block_bytes", "depth"):
            saved = levels[0][field]
            for wrong in (0, True, saved + 1):
                levels[0][field] = wrong
                with self.assertRaises(ValueError):
                    locate(image, 180)
            levels[0][field] = saved

    def test_buffer_texture_can_have_a_separate_counter(self):
        rows = [
            {"id": 0, "space": 0, "class": "uav", "register": 2, "psv_kind": 10,
             "binding": dict(kind="buffer", resource=1, texture=dict(resource=0))},
            {"id": 1, "space": 2, "class": "srv", "register": 7, "psv_kind": 10,
             "binding": dict(kind="root", resource=1)},
            {"id": 2, "binding": dict(kind="unwritten_raw")},
        ]
        refs = references(rows, 2)
        self.assertEqual([entry["role"] for entry in refs[0]], ["buffer_texture"])
        self.assertEqual([entry["role"] for entry in refs[1]], ["buffer", "root"])
        rows[0]["binding"]["resource"] = 2
        with self.assertRaises(ValueError):
            references(rows, 2)

    def test_keep_both_verdicts_and_first_unequal_byte(self):
        inventory, report = fixture()
        self.assertEqual(explain(inventory, report)["comparison_status"], "match")
        report["status"] = "mismatch"
        result = report["candidate"]
        result.update(matched=False, total_mismatches=1)
        result["resources"][0].update(actual_hash="f" * 32, mismatches=1,
                                      mismatch_extent=dict(start=1, end=2, runs=1),
                                      first=dict(offset=1, actual=7, expected=8))
        summary = explain(inventory, report)
        self.assertEqual(summary["comparison_status"], "mismatch")
        self.assertTrue(summary["sides"]["recorded"]["matched"])
        r = summary["sides"]["candidate"]["differing_resources"][0]
        self.assertEqual(r["first_location"], {"kind": "buffer", "byte": 1})
        self.assertEqual(r["first"]["expected"], 8)

    def test_reject_unrelated_or_incomplete_material(self):
        inventory, report = fixture()
        for k, wrong in (("snapshot_checksum", "0"*32), ("capture", {}), ("executed", True),
                         ("status", "match"), ("schema", "dispatch-comparison.v1")):
            with self.assertRaises(ValueError):
                explain(dict(inventory, **{k: wrong}), report)
        for k, wrong in (("before_hash", "a"*32), ("after_hash", "0"*32),
                         ("id", False), ("bytes", 8), ("changed_in_capture", 4)):
            altered = copy.deepcopy(inventory)
            altered["resources"][0][k] = wrong
            with self.assertRaises(ValueError):
                explain(altered, report)
        for k, wrong in (("candidate", None), ("recorded", None), ("status", "error"),
                         ("status", "mismatch"), ("recorded_skipped", True)):
            with self.assertRaises(ValueError):
                explain(inventory, dict(report, **{k: wrong}))


if __name__ == "__main__":
    unittest.main()
