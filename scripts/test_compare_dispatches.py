"""Replay review uses the same accounting for old and newly pinned batches."""

import json
from pathlib import Path
import tempfile
import unittest

import check_dispatches as check
import compare_dispatches as review
from test_check_dispatches import comparison, MARKER


SHA = "1" * 64
KEY = "2" * 32


def batch(root, *, changed=2, mismatch=None, pinned=True, checksums=None):
    """Write an isolated synthetic reader fixture. No jobs are dispatched."""
    artifact = dict(key=KEY, producer="native-dxil", entry="test", metallib="3" * 32)
    row = dict(sha256=SHA, files=["unavailable.pfd"], artifact=artifact, namespace="test",
               status="mismatch" if mismatch else "match", miss_verified=True)
    for phase in check.PHASES:
        directory = root / SHA / phase
        directory.mkdir(parents=True)
        doc = dict(schema="dispatch-comparison.v1", mode="native", recorded_skipped=False,
                   capture=dict(guarded_native_required=False), replay_device="test",
                   status=row["status"], error=None, candidate_artifact=artifact,
                   candidate=comparison(), recorded=comparison())
        if checksums is not None and phase in checksums:
            doc["snapshot_checksum"] = checksums[phase]
            if phase == "build":
                row["snapshot_checksum"] = checksums[phase]
        if changed == 0:
            for name in ("recorded", "candidate"):
                result = doc[name]
                result["changed_in_capture"] = 0
                result["resources"][0].update(changed_in_capture=0, capture_extent=None)
        if mismatch:
            doc["candidate"].update(matched=False, total_mismatches=1)
            doc["candidate"]["resources"][0].update(
                mismatches=1, first=dict(offset=1, expected=7, actual=9),
                mismatch_extent=dict(start=1, end=2, runs=1), actual_hash=mismatch,
            )
        if phase == "missing":
            doc.update(candidate=None, candidate_artifact=None, status="error",
                       error=f"precompiled shader cache miss for key {KEY} (test)")
        (directory / "report.json").write_text(json.dumps(doc))
        (directory / "exit").write_text("0" if doc["status"] == "match" else "1")
        (directory / "stderr").write_bytes(MARKER * 2 if phase == "validated" else b"")
        doc["verified_pipelines"] = 2 if phase == "validated" else 0
        row[phase] = check.outcome(doc)
        if not pinned:
            row[phase].pop("verified_pipelines")
    report = dict(schema="dispatch-checks.v1", files=1, distinct=1, replay_sha256="b" * 64,
                  counts={row["status"]: 1}, captures=[row],
                  matches_with_changed_bytes=int(not mismatch and changed > 0),
                  matches_without_changed_bytes=int(not mismatch and changed == 0))
    if pinned:
        row["evidence_sha256"] = check.evidence_hashes(root / SHA)
        report["evidence"] = "dispatch-evidence.v1"
    (root / "summary.json").write_text(json.dumps(report))


class Review(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.a, self.b = Path(temp.name) / "a", Path(temp.name) / "b"

    def test_payload_identity_survives_relocation_and_must_agree(self):
        first = {phase: "b" * 32 for phase in check.PHASES}
        batch(self.a, checksums=first)
        batch(self.b)
        compared = review.review(self.a, self.b, require_pins=True)
        row = compared["captures"][0]
        self.assertEqual(row["before"]["snapshot_checksum"], "b" * 32)
        self.assertIsNone(row["after"]["snapshot_checksum"])
        for i, changes in enumerate([
            dict(first, validated="1" * 32),
            {key: value for key, value in first.items() if key != "missing"},
            {phase: "2" * 32 for phase in first},
        ]):
            other = self.a.parent / f"altered-{i}"
            batch(other, checksums=changes)
            with self.assertRaisesRegex(ValueError, "different snapshot payloads"):
                review.review(self.a, other, require_pins=True)

    def test_pinned_batch_can_move_without_its_original_capture(self):
        batch(self.a)
        batch(self.b)
        result = review.review(self.a, self.b, require_pins=True)
        self.assertTrue(result["both_strict"])
        self.assertEqual(result["captures_with_readback_changes"], 0)
        (self.b / SHA / "build/stderr").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "changed evidence"):
            review.review(self.a, self.b)

    def test_equal_mismatch_counts_can_hide_different_outputs(self):
        batch(self.a, mismatch="a" * 32)
        batch(self.b, mismatch="b" * 32)
        result = review.review(self.a, self.b)
        self.assertFalse(result["both_strict"])
        self.assertEqual(result["captures_with_readback_changes"], 1)
        delta = result["captures"][0]["readback_changes"]
        self.assertEqual(set(delta), {"build/candidate", "replay/candidate", "validated/candidate"})
        self.assertEqual(delta["replay/candidate"][0]["id"], 0)

    def test_historical_logs_are_still_checked_and_no_ops_never_pass(self):
        batch(self.a, changed=0, pinned=False)
        batch(self.b, changed=0)
        result = review.review(self.a, self.b)
        self.assertFalse(result["before"]["pinned"])
        self.assertFalse(result["both_strict"])
        with self.assertRaisesRegex(ValueError, "historical"):
            review.review(self.a, self.b, require_pins=True)
        (self.a / SHA / "validated/stderr").write_bytes(MARKER)
        with self.assertRaisesRegex(ValueError, "validation evidence"):
            review.review(self.a, self.b)

    def test_repeat_drift_is_visible_even_in_a_self_comparison(self):
        batch(self.a, mismatch="a" * 32, pinned=False)
        report = self.a / SHA / "validated/report.json"
        doc = json.loads(report.read_bytes())
        doc["candidate"]["resources"][0]["actual_hash"] = "f" * 32
        report.write_text(json.dumps(doc))
        result = review.review(self.a, self.a)
        self.assertEqual(result["captures_with_readback_changes"], 0)
        self.assertEqual(result["captures"][0]["after"]["changes_from_build"],
                         {"validated/candidate": {"resources": [0]}})

    def test_matching_reports_cannot_disagree_on_a_resource_hash(self):
        batch(self.a, pinned=False)
        report = self.a / SHA / "replay/report.json"
        doc = json.loads(report.read_bytes())
        doc["candidate"]["resources"][0]["actual_hash"] = "b" * 32
        report.write_text(json.dumps(doc))
        with self.assertRaisesRegex(ValueError, "contradictory hashes"):
            review.review(self.a, self.a)

    def test_new_diagnostics_do_not_mask_or_invent_readback_drift(self):
        batch(self.a, pinned=False, mismatch="b" * 32)
        batch(self.b, pinned=False, mismatch="b" * 32)
        for phase in check.PHASES:
            report = self.b / SHA / phase / "report.json"
            doc = json.loads(report.read_bytes())
            for key in ("candidate", "recorded"):
                if doc[key] is None:
                    continue
                r = doc[key]["resources"][0]
                r["byte_outcomes"] = dict(
                    all_equal=2, reproduced_change=2 - r["mismatches"],
                    changed_only_in_replay=0, retained_input=r["mismatches"], all_distinct=0,
                )
            report.write_text(json.dumps(doc))
        result = review.review(self.a, self.b)
        self.assertEqual(result["captures_with_readback_changes"], 0)
        row = result["captures"][0]
        self.assertFalse(row["before"]["byte_outcomes_available"])
        self.assertTrue(row["after"]["byte_outcomes_available"])
        report = self.b / SHA / "replay" / "report.json"
        doc = json.loads(report.read_bytes())
        resource = doc["candidate"]["resources"][0]
        resource["byte_outcomes"].update(retained_input=0, all_distinct=1)
        report.write_text(json.dumps(doc))
        with self.assertRaisesRegex(ValueError, "different three-way counts"):
            review.review(self.a, self.b)
        resource["actual_hash"] = "c" * 32
        report.write_text(json.dumps(doc))
        self.assertEqual(review.review(self.a, self.b)["captures_with_readback_changes"], 1)
        del resource["byte_outcomes"]
        report.write_text(json.dumps(doc))
        with self.assertRaisesRegex(ValueError, "inconsistent three-way reporting"):
            review.review(self.a, self.b)

    def test_identity_and_miss_must_be_exact(self):
        batch(self.a)
        file = self.a / "summary.json"
        info = json.loads(file.read_bytes())
        info["captures"].append(info["captures"][0])
        file.write_text(json.dumps(info))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            review.review(self.a, self.a)
        missing = dict(candidate_artifact=None, candidate=None, status="error",
                       error=f"precompiled shader cache miss for key {KEY}0")
        self.assertFalse(check.verified_miss(missing, KEY))


if __name__ == "__main__":
    unittest.main()
