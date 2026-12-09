"""Host-only checks for dispatch qualification. Run with unittest discovery."""
import json
from pathlib import Path
import tempfile
import unittest

import check_dispatches as checker


MARKER = b"dispatch replay: verified Metal shader validation on compute pipeline\n"


def comparison():
    return {
        "resources": [{
            "id": 0, "actual_hash": "a" * 32, "bytes": 4, "changed_in_capture": 2, "mismatches": 0,
            "first": None, "mismatches_at_unchanged_bytes": 0,
            "capture_extent": {"start": 1, "end": 4, "runs": 2},
            "mismatch_extent": None,
        }],
        "matched": True, "total_mismatches": 0,
        "retained_bytes": 4, "changed_in_capture": 2,
    }


class DispatchReport(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.doc = {
            "schema": "dispatch-comparison.v1", "mode": "native",
            "status": "match", "error": None, "recorded_skipped": False,
            "capture": {"guarded_native_required": False},
            "candidate": comparison(), "recorded": comparison(),
        }

    def read(self, log, instrumented=True, rc=0):
        (self.directory / "report.json").write_text(json.dumps(self.doc))
        (self.directory / "stderr").write_bytes(log)
        return checker.read_comparison(self.directory, rc, instrumented)

    def test_checksum_uses_the_full_wire_word_and_rejects_invalid_reports(self):
        source = self.directory / "input"
        source.write_bytes(b"prefix" + bytes(range(16)))
        checksum = checker.snapshot_checksum(source)
        self.assertEqual(checksum, "0f0e0d0c0b0a09080706050403020100")
        self.doc["snapshot_checksum"] = checksum
        self.assertEqual(self.read(MARKER * 2)["snapshot_checksum"], checksum)
        for malformed in (None, True, 0, checksum.upper(), "0" * 31, "1" * 33):
            self.doc["snapshot_checksum"] = malformed
            with self.assertRaisesRegex(ValueError, "invalid snapshot checksum"):
                self.read(MARKER * 2)

    def test_effective_validation_is_per_pipeline(self):
        self.assertEqual(self.read(MARKER * 2)["verified_pipelines"], 2)
        self.assertEqual(self.read(b"", False)["verified_pipelines"], 0)
        for log in (b"Metal Shader Validation Enabled\n", MARKER, MARKER * 3,
                    MARKER * 2 + b"Invalid Metal usage: Null texture access\n"):
            with self.subTest(log=log), self.assertRaises(ValueError):
                self.read(log)
        with self.assertRaises(ValueError):
            self.read(MARKER * 2, False)

    def test_only_a_guarded_input_can_skip_the_recorded_pipeline(self):
        self.doc.update(recorded=None, recorded_skipped=True)
        with self.assertRaises(ValueError):
            self.read(MARKER)
        self.doc["capture"]["guarded_native_required"] = True
        self.assertEqual(self.read(MARKER)["verified_pipelines"], 1)
        with self.assertRaises(ValueError):
            self.read(MARKER * 2)
        self.doc["status"] = "error"
        self.doc["error"] = "after pipeline creation"
        self.doc["candidate"] = None
        self.assertEqual(self.read(MARKER, rc=1)["status"], "error")

    def test_bad_byte_accounting_cannot_qualify(self):
        for key, value in (
            ("id", False), ("actual_hash", "z" * 32), ("bytes", -1), ("changed_in_capture", 5),
            ("first", {"offset": 0, "expected": 0, "actual": 1}),
            ("capture_extent", {"start": 0, "end": 2, "runs": 2}),
            ("capture_extent", {"start": 0, "end": 4, "runs": 1}),
            ("mismatches_at_unchanged_bytes", 1),
        ):
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                self.doc["candidate"] = comparison()
                self.doc["candidate"]["resources"][0][key] = value
                self.read(MARKER * 2)

    def test_three_way_classification_is_an_exact_partition(self):
        result = comparison()
        resource = result["resources"][0]
        resource.update(
            mismatches=3, mismatches_at_unchanged_bytes=1,
            mismatch_extent={"start": 1, "end": 4, "runs": 1},
            first={"offset": 1, "expected": 7, "actual": 8},
        )
        result.update(matched=False, total_mismatches=3)
        counts = dict(all_equal=1, reproduced_change=0, changed_only_in_replay=1,
                      retained_input=1, all_distinct=1)
        resource["byte_outcomes"] = counts
        checker.validate_result(result)
        for invalid in (None, {}, dict(counts, all_equal=True),
                        dict(counts, all_distinct=-1, retained_input=3),
                        dict(counts, all_equal=2, changed_only_in_replay=0),
                        dict(counts, unknown=0), dict(counts, retained_input=2)):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                resource["byte_outcomes"] = invalid
                checker.validate_result(result)

    def test_contradictory_status_does_not_pass(self):
        with self.assertRaises(ValueError):
            self.read(MARKER * 2, rc=1)
        self.doc["status"] = "mismatch"
        with self.assertRaises(ValueError):
            self.read(MARKER * 2, rc=1)


if __name__ == "__main__":
    unittest.main()
