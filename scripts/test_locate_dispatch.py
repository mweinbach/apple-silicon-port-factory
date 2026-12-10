"""Byte-address controls for the dispatch inspection and replay join."""

import copy
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from locate_dispatch import (
    explain, locate, omitted_texture, plan_texture_recapture, references, repeated_locations,
)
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


def refusal():
    inventory, report = fixture()
    inventory["capture"].update(guarded_native_required=True, omitted_texture_slots=5)
    # A nonzero base in all three coordinate systems catches unit confusion.
    rows = [
        (10, dict(kind="omitted_textures", count=2)),
        (12, dict(kind="texture", resource=0)),
        (13, dict(kind="omitted_textures", count=3)),
        (16, dict(kind="unwritten_texture")),
    ]
    inventory["bindings"] = [
        dict(id=i, space=4, register=reg, first_register=10, count=7, psv_type=3, psv_kind=2,
             binding=binding, source=dict(kind="table", parameter=8, offset=reg - 7),
             heap_index=reg + 93, **{"class": "srv"})
        for i, (reg, binding) in enumerate(rows)
    ]
    key = "8" * 32
    report.update(status="error", recorded_skipped=True, recorded=None, candidate=None,
                  candidate_artifact=dict(producer="native-dxil", key=key),
                  error=f"native DXIL: native compute {key} rejected indexed texture SRV "
                        "t14 space 4, table slot 7: no tracked compatible write")
    return inventory, report


def repeated_fixture():
    inventory, report = fixture()
    item = dict(id=0, bytes=1, actual_hash="c"*32, mismatches_vs_capture=1,
                extent=dict(start=2, end=3, runs=1), first=dict(offset=2, initial=3, actual=5))
    first = dict(index=1, mismatches=0, matches_capture=True, drift_from_first=None)
    steady = dict(index=2, mismatches=0, matches_capture=True,
                  drift_from_first=dict(bytes=0, resources=0, omitted_details=0, details=[]))
    changed = dict(index=2, mismatches=1, matches_capture=False,
                   drift_from_first=dict(bytes=1, resources=1, omitted_details=0, details=[item]))
    report.update(schema="dispatch-repetitions.v1", status="mismatch", repetitions=dict(
        requested=2,
        recorded=dict(complete=True, stable=True, matches_capture=True, runs=[first, steady]),
        candidate=dict(complete=True, stable=False, matches_capture=False, runs=[first, changed]),
    ))
    return inventory, report


class RepetitionTests(unittest.TestCase):
    def test_later_difference_invalidates_an_initial_match(self):
        inventory, report = repeated_fixture()
        result = repeated_locations(inventory, report)
        self.assertEqual(result["comparison_status"], "mismatch")
        self.assertTrue(result["sides"]["recorded"]["stable"])
        candidate = result["sides"]["candidate"]
        self.assertTrue(candidate["first"]["matched"])
        self.assertFalse(candidate["matches_capture"] or candidate["stable"])
        detail = candidate["runs"][1]["drift_from_first"]["details"][0]
        self.assertEqual(detail["first_location"], dict(kind="buffer", byte=2))
        with self.assertRaises(ValueError):
            explain(inventory, report)
        with self.assertRaises(ValueError):
            repeated_locations(*fixture())

    def test_stable_mismatch_and_guarded_replay_are_distinct(self):
        inventory, report = repeated_fixture()
        report["capture"]["guarded_native_required"] = True
        report.update(recorded_skipped=True, recorded=None)
        report["repetitions"]["recorded"] = None
        result = repeated_locations(inventory, report)
        self.assertNotIn("recorded", result["sides"])
        c = report["candidate"]
        c.update(matched=False, total_mismatches=1)
        c["resources"][0].update(actual_hash="c"*32, mismatches=1,
                                 mismatch_extent=dict(start=2, end=3, runs=1),
                                 first=dict(offset=2, expected=3, actual=5))
        series = report["repetitions"]["candidate"]
        series["stable"] = True
        series["runs"][0].update(matches_capture=False, mismatches=1)
        series["runs"][1]["drift_from_first"].update(bytes=0, resources=0, details=[])
        side = repeated_locations(inventory, report)["sides"]["candidate"]
        self.assertTrue(side["stable"])
        self.assertFalse(side["matches_capture"])

    def test_corrupt_or_unfinished_series_are_not_evidence(self):
        inventory, report = repeated_fixture()
        group = report["repetitions"]["candidate"]
        run = group["runs"][1]
        drift = run["drift_from_first"]
        detail = drift["details"][0]
        for obj, key, wrong in [
            (report, "status", "match"), (report, "mode", "recorded"),
            (report, "snapshot_checksum", "f"*32), (report["repetitions"], "requested", True),
            (report["repetitions"], "requested", 33), (group, "complete", False),
            (group, "stable", True), (group, "matches_capture", True),
            (group, "runs", [run]), (run, "index", 1), (run, "mismatches", 3),
            (drift, "omitted_details", 1), (drift, "bytes", 0), (drift, "resources", 2),
            (detail, "id", 1), (detail, "bytes", 2), (detail, "actual_hash", "a"*32),
            (detail, "mismatches_vs_capture", 0), (detail["extent"], "runs", 2),
            (detail["extent"], "end", 5), (detail["first"], "offset", 3),
            (detail["first"], "initial", 5), (detail["first"], "actual", 256),
        ]:
            previous = obj[key]
            obj[key] = wrong
            with self.subTest(key=key, wrong=wrong):
                with self.assertRaises(ValueError):
                    repeated_locations(inventory, report)
            obj[key] = previous

    def test_cli_rejects_a_different_snapshot_and_keeps_mismatch_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            inv, replay = repeated_fixture()
            (root / "report").write_text(json.dumps(replay))
            cmd = [sys.executable, Path(__file__).with_name("locate_dispatch.py"),
                   "--repetitions", root / "inventory", root / "report"]
            for expected in [1, 2]:
                (root / "inventory").write_text(json.dumps(inv))
                result = subprocess.run(cmd, capture_output=True)
                self.assertEqual(result.returncode, expected, result.stderr)
                if expected == 1:
                    self.assertEqual(json.loads(result.stdout)["comparison_status"], "mismatch")
                else:
                    self.assertFalse(result.stdout)
                inv["snapshot_checksum"] = "e"*32


class GuardTests(unittest.TestCase):
    def test_distinct_shader_table_and_heap_origins(self):
        inventory, report = refusal()
        fault = omitted_texture(inventory, report)
        self.assertEqual(fault["comparison_status"], "error")
        self.assertEqual(fault["error"], report["error"])
        self.assertEqual(fault["omitted"], dict(
            space=4, register=14, first_register=10, count=7, parameter=8, table_slot=7,
            heap_index=107, binding=2, omitted_start=13, omitted_count=3,
        ))
        with self.assertRaises(ValueError):
            explain(inventory, report)

    def test_cli_preserves_refusal_status_and_requires_explicit_mode(self):
        inventory, report = refusal()
        with tempfile.TemporaryDirectory() as tmp:
            files = [Path(tmp) / name for name in ("inventory.json", "refusal.json")]
            for file, document in zip(files, (inventory, report)):
                file.write_text(json.dumps(document))
            command = [sys.executable, "-B", Path(__file__).with_name("locate_dispatch.py"), *files]
            ordinary = subprocess.run(command, capture_output=True)
            self.assertEqual((ordinary.returncode, ordinary.stdout), (2, b""))
            gap = subprocess.run([*command, "--omitted-texture"], capture_output=True)
            self.assertEqual(gap.returncode, 1, gap.stderr)
            self.assertEqual(json.loads(gap.stdout), omitted_texture(inventory, report))

    def test_hit_must_be_inside_an_omission(self):
        inventory, report = refusal()
        for number in range(9, 18):
            updated = report["error"].replace("t14 space", f"t{number} space")
            report_at = dict(report, error=updated.replace("slot 7:", f"slot {number - 7}:"))
            if number in (10, 11, 13, 14, 15):
                self.assertEqual(omitted_texture(inventory, report_at)["omitted"]["register"], number)
            else:
                with self.assertRaises(ValueError):
                    omitted_texture(inventory, report_at)

    def test_reject_other_errors_readbacks_and_wrong_files(self):
        inventory, report = refusal()
        for k, v in [
            ("error", report["error"].replace("slot 7", "slot 107")),
            ("error", report["error"].replace("space 4", "space 9")),
            ("error", report["error"].replace("8" * 32, "9" * 32)),
            ("error", report["error"] + " suffix"),
            ("error", "precompiled shader cache miss for key " + "8" * 32),
            ("candidate_artifact", dict(producer="native-dxbc", key="8" * 32)),
            ("snapshot_checksum", "0" * 32), ("capture", dict(report["capture"], index=2)),
            ("recorded_skipped", False), ("recorded", comparison()), ("candidate", comparison()),
            ("status", "match"), ("mode", "recorded"),
        ]:
            with self.subTest(change=k), self.assertRaises(ValueError):
                omitted_texture(inventory, dict(report, **{k: v}))

    def test_reject_duplicate_incomplete_and_rebased_ranges(self):
        inventory, report = refusal()
        for row, edit in [
            (0, dict(psv_kind=7)), (1, dict(heap_index=12)), (2, dict(space=1)),
            (1, dict(register=13)), (2, dict(source=dict(kind="table", parameter=4, offset=6))),
            (2, dict(binding=dict(kind="omitted_textures", count=0))),
            (2, dict(binding=dict(kind="omitted_textures", count=True))),
            (2, dict(binding=dict(kind="omitted_textures", count=3, resource=0))),
            (3, dict(heap_index=1 << 20)), (0, dict(count=3)),
        ]:
            bad = copy.deepcopy(inventory)
            bad["bindings"][row].update(edit)
            with self.subTest(edit=edit), self.assertRaises(ValueError):
                omitted_texture(bad, report)
        for rows in ([], inventory["bindings"][:-1], inventory["bindings"] * 2):
            with self.assertRaises(ValueError):
                omitted_texture(dict(inventory, bindings=rows), report)
        inventory["capture"]["omitted_texture_slots"] += 1
        with self.assertRaises(ValueError):
            omitted_texture(inventory, report)


class RecaptureTests(unittest.TestCase):
    def test_keep_concrete_null_and_unwritten_slots_and_add_only_the_fault(self):
        inventory, report = refusal()
        # Split the first gap to include an explicit null and preserve
        # the old concrete and unwritten entries at their absolute registers.
        rows = inventory["bindings"]
        rows[0]["binding"]["count"] = 1
        rows.insert(1, dict(rows[0], register=11, heap_index=104,
                            source=dict(kind="table", parameter=8, offset=4),
                            binding=dict(kind="null_texture_srv")))
        for i, row in enumerate(rows):
            row["id"] = i
        inventory["capture"]["omitted_texture_slots"] -= 1
        before = copy.deepcopy((inventory, report))
        result = plan_texture_recapture(inventory, report)
        self.assertEqual((inventory, report), before)
        self.assertEqual(result["recapture"], dict(
            texture_subset="4:10=11,12,14,16", added_register=14,
            previously_retained=3, projected_bindings=7,
        ))
        self.assertEqual(result["comparison_status"], "error")
        self.assertEqual(result["error"], report["error"])
        self.assertFalse(result["executed"])
        self.assertEqual(result["snapshot_checksum"], report["snapshot_checksum"])

    def test_gap_cost_and_both_independent_limits(self):
        inventory, report = refusal()
        for reg, projected in [(10, 5), (11, 5), (13, 5), (14, 6), (15, 5)]:
            error = report["error"].replace("t14 space", f"t{reg} space")
            fault = dict(report, error=error.replace("slot 7:", f"slot {reg - 7}:"))
            proposal = plan_texture_recapture(inventory, fault)["recapture"]
            self.assertEqual(proposal["projected_bindings"], projected)
        with patch("locate_dispatch.MAX_BINDINGS", 5):
            with self.assertRaisesRegex(ValueError, "binding limit"):
                plan_texture_recapture(inventory, report)
        with patch("locate_dispatch.MAX_SUBSET_REGISTERS", 2):
            with self.assertRaisesRegex(ValueError, "subset limit"):
                plan_texture_recapture(inventory, report)
        with patch.multiple("locate_dispatch", MAX_SUBSET_REGISTERS=3, MAX_BINDINGS=6):
            plan_texture_recapture(inventory, report)

    def test_empty_subset_single_gap_and_rejected_inputs(self):
        inventory, report = refusal()
        inventory["bindings"] = inventory["bindings"][:1]
        row = inventory["bindings"][0]
        for length, expected in [(7, 3), (5, 2)]:
            row["count"] = row["binding"]["count"] = length
            inventory["capture"]["omitted_texture_slots"] = length
            proposal = plan_texture_recapture(inventory, report)["recapture"]
            self.assertEqual(proposal["texture_subset"], "4:10=14")
            self.assertEqual(proposal["projected_bindings"], expected)
        with self.assertRaises(ValueError):
            plan_texture_recapture(inventory, dict(report, snapshot_checksum="0" * 32))
        inventory, report = refusal()
        inventory["bindings"][1]["binding"]["resource"] = 999
        with self.assertRaises(ValueError):
            plan_texture_recapture(inventory, report)

    def test_single_slot_gap_is_replaced_in_place(self):
        inventory, report = refusal()
        inventory["bindings"][2]["binding"]["count"] = 1
        inventory["bindings"].pop()
        for binding in inventory["bindings"]:
            binding["count"] = 4
        inventory["capture"]["omitted_texture_slots"] = 3
        error = report["error"].replace("t14 space", "t13 space")
        report["error"] = error.replace("slot 7:", "slot 6:")
        self.assertEqual(plan_texture_recapture(inventory, report)["recapture"], dict(
            texture_subset="4:10=12,13", added_register=13,
            previously_retained=1, projected_bindings=3,
        ))

    def test_strided_candidates_preserve_the_observed_fault_and_prior_selection(self):
        inventory, report = refusal()
        before = copy.deepcopy((inventory, report))
        result = plan_texture_recapture(inventory, report, (10, 4, 2))
        self.assertEqual((inventory, report), before)
        self.assertEqual(result["recapture"], dict(
            texture_subset="4:10=10,12,14,16", added_register=14,
            requested_range=dict(start=10, count=4, stride=2, additional_registers=1),
            previously_retained=2, projected_bindings=7,
        ))
        self.assertEqual(result["comparison_status"], "error")
        self.assertFalse(result["executed"])
        self.assertEqual(result["error"], report["error"])
        self.assertEqual(result["omitted"]["table_slot"], 7)
        self.assertEqual(result["omitted"]["heap_index"], 107)

    def test_projected_size_matches_a_v1_run_encoder_for_every_small_progression(self):
        inventory, report = refusal()
        # Include an ordinary binding beyond the array in the relocation count.
        inventory["bindings"].append(dict(
            id=4, space=2, register=12, first_register=12, count=1, binding=dict(kind="sampler"),
            **{"class": "sampler"}))
        for start in range(10, 17):
            for stride in range(1, 8):
                candidates = set()
                for last in range(start, 17, stride):
                    candidates.add(last)
                    keep = {12, 14, 16} | candidates
                    result = plan_texture_recapture(inventory, report, (start, len(candidates), stride))
                    plan = result["recapture"]
                    self.assertEqual(plan["requested_range"]["additional_registers"], len(keep) - 3)
                    self.assertEqual(plan["texture_subset"], "4:10=" + ",".join(map(str, sorted(keep))))
                    # Emit every retained register and the first of each contiguous omission.
                    slots = [i for i in range(10, 17) if i in keep or i == 10 or i - 1 in keep]
                    self.assertEqual(plan["projected_bindings"], len(slots) + 1)

    def test_invalid_or_oversized_candidate_ranges_never_become_a_partial_plan(self):
        inventory, report = refusal()
        for bad in ((9, 1, 1), (17, 1, 1), (10, 5, 2), (10, 0, 1), (10, 1, 0),
                    (10, -2, 1), (10, 1, 2**32), (10, 2**32 - 1, 2**32 - 1),
                    (10, True, 1), ("10", 1, 1), (10, 1.0, 1)):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                plan_texture_recapture(inventory, report, bad)
        with patch("locate_dispatch.MAX_SUBSET_REGISTERS", 4):
            plan_texture_recapture(inventory, report, (10, 4, 2))
            with self.assertRaisesRegex(ValueError, "subset limit"):
                plan_texture_recapture(inventory, report, (10, 2, 1))
        with patch("locate_dispatch.MAX_BINDINGS", 6):
            with self.assertRaisesRegex(ValueError, "binding limit"):
                plan_texture_recapture(inventory, report, (10, 4, 2))
        # A range does not confer authority when the original fault is unproven.
        with self.assertRaises(ValueError):
            plan_texture_recapture(inventory, dict(report, status="match"), (10, 7, 1))

    def test_cli_requires_a_proven_omission_and_unsigned_register_coordinates(self):
        inventory, report = refusal()
        with tempfile.TemporaryDirectory() as tmp:
            files = [Path(tmp) / name for name in ("inventory.json", "refusal.json")]
            for f, doc in zip(files, (inventory, report)):
                f.write_text(json.dumps(doc))
            base = [sys.executable, "-B", "-O", Path(__file__).with_name("locate_dispatch.py"), *files]
            mode = ["--plan-texture-recapture"]
            selection = ["--retain-texture-range", "11", "3", "2"]
            result = subprocess.run([*base, *mode, *selection], capture_output=True)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertEqual(json.loads(result.stdout)["recapture"]["texture_subset"], "4:10=11,12,13,14,15,16")
            for args in (selection, ["--omitted-texture", *selection], [*mode, *selection, *selection],
                         [*mode, *selection[:-1], "+1"], [*mode, *selection[:-1], "0"],
                         [*mode, *selection[:-1], "4294967295"], [*mode, *selection[:-1], "1_0"]):
                with self.subTest(args=args):
                    invalid = subprocess.run([*base, *args], capture_output=True)
                    self.assertEqual((invalid.returncode, invalid.stdout), (2, b""))

    def test_cli_never_returns_a_pass_for_a_plan(self):
        inventory, report = refusal()
        with tempfile.TemporaryDirectory() as tmp:
            files = [Path(tmp) / name for name in ("inventory.json", "refusal.json")]
            for file, document in zip(files, (inventory, report)):
                file.write_text(json.dumps(document))
            command = [sys.executable, "-B", Path(__file__).with_name("locate_dispatch.py"),
                       "--plan-texture-recapture", *files]
            result = subprocess.run(command, capture_output=True)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertEqual(json.loads(result.stdout), plan_texture_recapture(inventory, report))
            for flag in ("--repetitions", "--omitted-texture"):
                result = subprocess.run([*command, flag], capture_output=True)
                self.assertEqual((result.returncode, result.stdout), (2, b""))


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
