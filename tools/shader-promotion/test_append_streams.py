import contextlib
import hashlib
import io
import itertools
import json
from pathlib import Path
import struct
import tempfile
import unittest

from append_streams import Layout, Stream, compare, main


def words(*values):
    return struct.pack(f"<{len(values)}I", *values)


def stream(*records, capacity=8):
    return Stream(words(len(records)), words(*records, *([0xDDBBCCAA] * (capacity - len(records)))))


# Two by two tiles, with a logical right edge inside the second tile.
LAYOUT = Layout((4, 2), (3, 2), (2, 2), (3, 2))
EMPTY = stream()
TILES = ((0, 1, 8, 9), (2, 3, 10, 11))


class AppendTests(unittest.TestCase):
    def test_all_occupancies_and_interval_orders(self):
        for mask in range(256):
            a, b = ([v for i, v in enumerate(tile) if mask & (1 << (4 * t + i))]
                    for t, tile in enumerate(TILES))
            original = stream(*a, *b)
            for first, second in itertools.permutations((a, b)):
                candidate = stream(*first, *second)
                r = compare(LAYOUT, EMPTY, original, candidate)
                self.assertEqual(r["strict_match"], candidate == original)
                self.assertEqual(r["interval_permutation_only"], candidate != original)
                self.assertEqual(r["identical_words"], len(a) + len(b))
                self.assertEqual(r["candidate"]["waves"], int(bool(a)) + int(bool(b)))
                self.assertEqual(r["candidate"]["encoded_zero"], len(a) + len(b))
                self.assertEqual(r["candidate"]["first_wave"],
                                 None if not mask else int((first or second) is b))
                self.assertEqual(r["differing_bytes"]["records"],
                                 sum(x != y for x, y in zip(original.records, candidate.records)))

    def test_equal_counts_can_hide_changed_membership_and_values(self):
        a = stream(0, 1, 8, 3, 10)
        b = stream(2, 3 + (1 << 31), 10, 11, 8)
        r = compare(LAYOUT, EMPTY, a, b)
        self.assertFalse(r["strict_match"])
        self.assertFalse(r["interval_permutation_only"])
        self.assertEqual(r["identical_words"], 2)
        self.assertEqual(r["differences"], {
            "reference_only": dict(count=2, padded=0, first=[0, 0], reference_zero=2, candidate_zero=0),
            "candidate_only": dict(count=2, padded=1, first=[2, 0], reference_zero=0, candidate_zero=2),
            "changed_payload": dict(count=1, padded=1, first=[3, 0], reference_zero=1, candidate_zero=0),
        })
        self.assertEqual(r["reference"]["padded"], 1)
        self.assertEqual(r["candidate"]["padded"], 2)
        self.assertEqual(r["candidate"]["encoded_zero"], 4)

    def test_counter_is_observable_even_for_zero_word(self):
        before = Stream(words(0), words(0))
        after = Stream(words(1), words(0))
        r = compare(LAYOUT, before, before, after)
        self.assertFalse(r["strict_match"])
        self.assertFalse(r["interval_permutation_only"])
        self.assertEqual(r["differing_bytes"], dict(counter=1, records=0))
        self.assertEqual(r["differences"]["candidate_only"]["count"], 1)
        self.assertEqual(r["candidate"]["untouched_words"], 0)

    def test_seeded_prefix_is_opaque_and_excluded(self):
        before = stream(0xFFFFFFFF, 8)
        r = compare(LAYOUT, before, stream(0xFFFFFFFF, 8, 8), stream(0xFFFFFFFF, 8, 8))
        self.assertTrue(r["strict_match"])
        self.assertEqual(r["identical_words"], 1)
        self.assertEqual(r["candidate"]["count"], 3)
        self.assertEqual(r["reference"]["appended"], 1)
        self.assertEqual(r["before"]["records_sha256"], hashlib.sha256(before.records).hexdigest())

    def test_bad_inputs_fail_even_if_both_outputs_match(self):
        for seed, bad, reason in (
                (EMPTY, stream(1, 1), "duplicate"),
                (EMPTY, stream(9, 8), "reversed"),
                (EMPTY, stream(0, 8, 2, 9), "split"),
                (EMPTY, stream(1, 2, 1), "split"),
                (EMPTY, stream(4), "outside"),
                (EMPTY, stream(16), "outside"),
                (stream(0, 2), stream(0), "backwards"),
                (stream(2), stream(3, 9), "prefix"),
                (EMPTY, Stream(words(1), stream(0, 2).records), "tail"),
                (EMPTY, stream(0, capacity=2), "capacity"),
                (EMPTY, Stream(words(9), EMPTY.records), "exceeds"),
                (EMPTY, Stream(words(1, 0), EMPTY.records), "counter"),
                (EMPTY, Stream(words(1), b"123"), "partial"),
                (Stream(words(9), EMPTY.records), EMPTY, "exceeds")):
            with self.subTest(reason=reason):
                for a, b in ((bad, bad), (seed, bad), (bad, seed)):
                    with self.assertRaisesRegex(ValueError, reason):
                        compare(LAYOUT, seed, a, b)

    def test_layout_limits(self):
        for values in (dict(grid=(0, 2)), dict(bits=(2, 31)), dict(wave=(3, 2)),
                       dict(bits=(1, 2)), dict(extent=(4, 3)), dict(extent=(1,)),
                       dict(wave=(True, 1)), dict(grid=(-4, 4))):
            with self.subTest(values=values), self.assertRaises(ValueError):
                Layout(**{**vars(LAYOUT), **values})
        # High Y bits belong to the coordinate when no payload bits are left.
        layout = Layout((65536, 65536), (1, 1), (8, 4), (16, 16))
        r = compare(layout, EMPTY, stream(0xFFFFFFFF), stream(0xFFFFFFFF))
        self.assertTrue(r["strict_match"])
        self.assertEqual(r["candidate"]["padded"], 1)

    def test_cli_rejects_a_permutation_and_a_malformed_stream(self):
        with tempfile.TemporaryDirectory() as d:
            argv = "--grid 4 2 --extent 3 2 --wave 2 2 --bits 3 2".split()
            for name in ("before", "reference", "candidate"):
                argv.extend(["--" + name, str(Path(d, name + ".count")), str(Path(d, name))])

            def check(candidate, status):
                for name, s in (("before", EMPTY), ("reference", stream(0, 2)),
                                ("candidate", candidate)):
                    Path(d, name + ".count").write_bytes(s.counter)
                    Path(d, name).write_bytes(s.records)
                out, err = io.StringIO(), io.StringIO()
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                    self.assertEqual(main(argv), status)
                if status == 2:
                    self.assertEqual(out.getvalue(), "")
                    self.assertIn("duplicate", err.getvalue())
                else:
                    self.assertEqual(err.getvalue(), "")
                    r = json.loads(out.getvalue())
                    self.assertEqual(r["strict_match"], status == 0)
                    self.assertEqual(r["interval_permutation_only"], status == 1)

            check(stream(0, 2), 0)
            check(stream(2, 0), 1)
            check(stream(2, 2), 2)


if __name__ == "__main__":
    unittest.main()
