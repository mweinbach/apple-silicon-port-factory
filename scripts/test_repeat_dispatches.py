"""Offline fixtures for batch identities, replay drift and process evidence."""

from copy import deepcopy
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import check_dispatches as check
import repeat_dispatches as repeat
from test_locate_dispatch import repeated_fixture


class Series(unittest.TestCase):
    def setUp(self):
        self.inventory, self.doc = repeated_fixture()
        self.doc.update(replay_device="test", candidate_artifact=dict(key="2" * 32))
        self.original = deepcopy(self.doc)

    def test_drift_is_separate_from_the_original_first_run(self):
        row = repeat.series(self.inventory, self.original, self.doc, 1, 4, 2, True)
        self.assertEqual(row["status"], "mismatch")
        self.assertTrue(row["sides"]["recorded"]["stable"])
        candidate = row["sides"]["candidate"]
        self.assertFalse(candidate["stable"])
        self.assertEqual(candidate["first_changed_resources_vs_batch"], [])
        self.assertEqual(candidate["drift_bytes"], [1])
        self.assertEqual(candidate["mismatches"], [0, 1])
        self.original["candidate"]["resources"][0]["actual_hash"] = "d" * 32
        row = repeat.series(self.inventory, self.original, self.doc, 1, 0, 2, False)
        self.assertEqual(row["sides"]["candidate"]["first_changed_resources_vs_batch"], [0])

    def test_all_executions_require_the_expected_validation_mode(self):
        for rc, count, n, debug in ((0, 4, 2, True), (1, 3, 2, True), (1, 5, 2, True),
                                     (1, 1, 2, False), (1, 0, 3, False)):
            with self.subTest(args=(rc, count, n, debug)), self.assertRaises(ValueError):
                repeat.series(self.inventory, self.original, self.doc, rc, count, n, debug)

    def test_reference_selection_and_artifact_must_be_pinned(self):
        for key, value in (("candidate_artifact", None), ("replay_device", "other"),
                           ("recorded_skipped", True), ("mode", "native-unoptimized"),
                           ("snapshot_checksum", "0" * 32)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                repeat.series(self.inventory, self.original, dict(self.doc, **{key: value}),
                              1, 0, 2, False)

    def test_a_refusal_has_no_stability_verdict(self):
        self.doc.update(status="error", error="dispatch failed", candidate=None)
        self.doc["repetitions"]["candidate"].update(
            runs=[], complete=False, stable=None, matches_capture=None)
        row = repeat.series(self.inventory, self.original, self.doc, 1, 3, 2, True)
        self.assertEqual(row["error"], "dispatch failed")
        self.assertNotIn("sides", row)
        with self.assertRaises(ValueError):
            repeat.series(self.inventory, self.original, self.doc, 1, 3, 2, False)


class Inputs(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.first, self.second = self.root / "a", self.root / "b"
        self.first.write_bytes(b"1")
        self.second.write_bytes(b"2")
        self.rows = {check.digest(f): {} for f in (self.first, self.second)}

    def test_capture_set_is_exact_independent_of_aliases_and_order(self):
        ordered = repeat.sources([self.second, self.first, self.second], self.rows)
        self.assertEqual(set(ordered.values()), {self.first, self.second})
        with self.assertRaisesRegex(ValueError, "exact"):
            repeat.sources([self.first], self.rows)
        self.second.write_bytes(b"3")
        with self.assertRaisesRegex(ValueError, "exact"):
            repeat.sources([self.first, self.second], self.rows)

    def test_cache_key_and_namespace_cannot_escape(self):
        namespace = "pf2-native-" + "1" * 32
        key = "2" * 32
        row = dict(sha256=check.digest(self.first), artifact=dict(key=key), namespace=namespace)
        bare = self.root / row["sha256"] / "libraries" / namespace / key[:2]
        bare.mkdir(parents=True)
        entry = bare / (key + ".aw2s")
        entry.write_bytes(b"entry")
        self.assertEqual(repeat.library(self.root, row)[1], entry)
        for change in (dict(namespace="../"), dict(artifact=dict(key="../"))):
            with self.assertRaisesRegex(ValueError, "identity"):
                repeat.library(self.root, dict(row, **change))
        entry.unlink()
        entry.symlink_to(self.second)
        with self.assertRaisesRegex(ValueError, "regular"):
            repeat.library(self.root, row)

    def test_wrong_executable_fails_before_output(self):
        out = self.root / "out"
        with patch.object(repeat.compare, "index", return_value=(
                dict(replay_sha256="0" * 64), self.rows)), self.assertRaisesRegex(ValueError, "executable"):
            repeat.run(self.first, self.root, out, [], {})
        self.assertFalse(out.exists())

    def test_command_preserves_bad_results_even_next_to_a_match(self):
        for count in (0, 1, 2):
            result = dict(productive_matches=count, distinct=2)
            with patch.object(repeat, "run", return_value=result), \
                    patch.object(repeat.sys, "argv", ["repeat", "bin", "batch", "out", "input"]), \
                    patch("sys.stdout"):
                self.assertEqual(repeat.main(), int(count != 2))


if __name__ == "__main__":
    unittest.main()
