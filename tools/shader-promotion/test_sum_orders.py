"""Bitwise checks of the restricted sum-of-products diagnostic."""
import json
import math
import random
import struct
import unittest

import sum_orders as so


ONE = "3f800000"
NEG = "bf800000"
PAIR = [ONE, ONE]


class Orders(unittest.TestCase):
    def test_single_contraction(self):
        # (1+2^-23)(1-2^-23) - 1 is exactly -2^-46.
        report = so.analyze({"pairs": [["3f800001", "3f7ffffe"], [NEG, ONE]],
                             "tree": [0, 1], "observed": "a8800000"})
        self.assertEqual(report["split"]["closest_word"], "00000000")
        self.assertEqual(report["split"]["closest_abs_error"], str(1 << 252))
        self.assertEqual(report["rounded_once"], "a8800000")
        self.assertEqual(report["observed_abs_error"], "0")
        self.assertEqual(report["contractions"]["observed_count"], 1)
        self.assertEqual(report["contractions"]["observed_witness"], "*01")
        self.assertEqual(report["reassociations"], report["contractions"])

    def test_normalized_affine_contractions(self):
        # The source rounds each scale to binary32 before the multiply.
        # Products here need at most 36 bits. Including the subtraction,
        # all intermediate values are exactly representable in binary64.
        def word(x):
            return struct.pack(">f", x).hex()

        def single(x):
            return struct.unpack(">f", struct.pack(">f", x))[0]

        for maximum, expected in [(2047, 1147), (4095, 2558)]:
            scale = single(2 / maximum)
            changed = 0
            for code in range(maximum + 1):
                product = code * scale
                separate = word(single(product) - 1)
                fused = word(product - 1)
                report = so.analyze({"pairs": [[word(code), word(scale)], [NEG, ONE]],
                                     "tree": [0, 1], "observed": fused})
                self.assertEqual(report["split"]["closest_word"], separate)
                self.assertEqual(report["rounded_once"], fused)
                if separate != fused:
                    changed += 1
                    self.assertEqual(report["contractions"]["observed_count"], 1)
                    self.assertEqual(report["contractions"]["observed_witness"], "*01")
                    self.assertEqual(report["split"]["observed_count"], 0)
            self.assertEqual(changed, expected)

    def test_requires_reordering(self):
        report = so.analyze({"pairs": [PAIR, ["33800000", ONE], [NEG, ONE]],
                             "tree": [[0, 1], 2], "observed": "33800000"})
        self.assertEqual(report["split"]["closest_word"], "00000000")
        self.assertEqual(report["contractions"]["observed_count"], 0)
        self.assertIsNone(report["contractions"]["observed_witness"])
        self.assertEqual(report["reassociations"]["observed_count"], 12)
        self.assertEqual(report["reassociations"]["distinct_words"], 2)
        self.assertEqual(report["reassociations"]["closest_word"], "33800000")

    def test_reachable_can_be_less_accurate(self):
        report = so.analyze({"pairs": [PAIR, [NEG, ONE], ["33800000", ONE]],
                             "tree": [[0, 1], 2], "observed": "00000000"})
        self.assertEqual(report["split"]["closest_abs_error"], "0")
        self.assertEqual(report["observed_abs_error"], str(1 << 274))
        self.assertGreater(report["reassociations"]["observed_count"], 0)

    def test_counts_with_coincident_values(self):
        tree = 0
        for n, total in enumerate((3, 18, 171, 2250, 37935), 2):
            tree = [tree, n - 1]
            report = so.analyze({"pairs": [PAIR] * n, "tree": tree, "observed": ONE})
            self.assertEqual(report["split"]["schedules"], 1)
            self.assertEqual(report["contractions"]["schedules"], 3 << (n - 2))
            self.assertEqual(report["reassociations"]["schedules"], total)
            self.assertEqual(report["reassociations"]["distinct_words"], 1)

    def test_zero_sign_and_cancellation(self):
        neg_zero = ["80000000", ONE]
        data = {"pairs": [neg_zero, ["00000000", NEG]],
                "tree": [0, 1], "observed": "80000000"}
        self.assertEqual(so.analyze(data)["reassociations"]["observed_count"], 3)
        data["pairs"] = [neg_zero, ["00000000", ONE]]
        self.assertEqual(so.analyze(data)["reassociations"]["observed_count"], 0)
        data["pairs"] = [PAIR, [NEG, ONE]]
        self.assertEqual(so.analyze(data)["rounded_once"], "00000000")

    def test_subnormal_rounding_and_carry(self):
        self.assertEqual(so.rounded(-(1 << 148)), so.SIGN)
        self.assertEqual(so.rounded((1 << 148) + 1), 1)
        self.assertEqual(so.rounded(3 << 148), 2)
        self.assertEqual(so.rounded(5 << 148), 2)
        self.assertEqual(so.rounded(((1 << 24) - 1) << 148), 0x00800000)
        self.assertEqual(so.rounded((1 << 298) - (1 << 273)), 0x3F800000)

    def test_roundtrip_and_independent_products(self):
        rng = random.Random(43)
        for _ in range(2000):
            word = rng.getrandbits(32)
            if (word & ~so.SIGN) < so.INFINITY:
                self.assertEqual(so.rounded(so.decode(word) << 149, word & so.SIGN), word)
            # binary64 can represent every exact product in this exponent range.
            factors = [(rng.getrandbits(1) << 31) | (rng.randrange(35, 182) << 23)
                       | rng.getrandbits(23) for _ in range(2)]
            exact = math.prod(struct.unpack(">f", x.to_bytes(4, "big"))[0] for x in factors)
            self.assertEqual(so.rounded(math.prod(map(so.decode, factors))),
                             int.from_bytes(struct.pack(">f", exact), "big"))

    def test_reject_invalid(self):
        valid = {"pairs": [PAIR, PAIR], "tree": [0, 1], "observed": ONE}
        for changes in ({"tree": t} for t in ([0, 0], [0, 2], [-1, 1], [True, 0],
                                              0, [0, 1, 0], 1.0, None)):
            with self.assertRaises(ValueError):
                so.analyze({**valid, **changes})
        for changes in ({"extra": True}, {"observed": 1}, {"observed": "fF800000"},
                        {"observed": "0x3f800000"}, {"pairs": [PAIR] * 7},
                        {"pairs": [PAIR]}, {"pairs": [PAIR, [ONE]]},
                        {"pairs": [PAIR, [ONE, "7fc00001"]]}):
            with self.assertRaises(ValueError):
                so.analyze({**valid, **changes})
        with self.assertRaises(ValueError):
            json.loads('{"pairs":[],"pairs":[]}', object_pairs_hook=so.unique_object)

    def test_possible_overflow_fails_closed(self):
        # A different parenthesization overflows even though this one cancels.
        data = {"pairs": [["7f7fffff", ONE], ["7f7fffff", NEG], ["7f7fffff", ONE]],
                "tree": [[0, 1], 2], "observed": "7f7fffff"}
        with self.assertRaisesRegex(ValueError, "overflow"):
            so.analyze(data)


if __name__ == "__main__":
    unittest.main()
