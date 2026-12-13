"""Check the generated input layout and first-error reporting without compiling a guest."""

from pathlib import Path
import struct
import tempfile
import unittest

from register_loops import COUNTS, INPUT_SIZE, OUTPUT_SIZE, generate
from verify_register_loops import mismatch


class RegisterLoopTests(unittest.TestCase):
    def test_register_layout_modes_and_trip_counts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            trials = 32
            source, group, steps = generate(root, trials, 10937)
            data = (root / "inputs.dat").read_bytes()
            self.assertEqual((source, group, steps), generate(root, trials, 10937))
            self.assertEqual(data, (root / "inputs.dat").read_bytes())
            self.assertEqual(len(data), INPUT_SIZE * len(group) * trials)
            self.assertEqual(source.count("    jne loop"), len(group))
            self.assertEqual({c.precision for c in group}, {0, 32, 64})
            for i in range(len(group)):
                counts, modes = set(), set()
                for j in range(trials):
                    start = (i * trials + j) * INPUT_SIZE
                    counts.add(struct.unpack_from("<Q", data, start + 120)[0])
                    modes.add(struct.unpack_from("<I", data, start + 144)[0])
                self.assertEqual(counts, set(COUNTS))
                self.assertEqual(modes, {0x1f80 | rc << 13 | flush for rc in range(4)
                                         for flush in (0, 0x40, 0x8000, 0x8040)})
            generate(root, trials, 10938)
            self.assertNotEqual(data, (root / "inputs.dat").read_bytes())

    def test_packed_trials_capture_both_halves_of_both_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            source, group, _ = generate(Path(tmp), 2, 177)
        programs = {c.name: c for c in group}
        for suffix in ("ps", "pd"):
            for form in ("legacy", "xmm", "ymm"):
                for op in ("add", "sub", "mul", "div", "mixed"):
                    case = programs[f"{op}{suffix}-{form}"]
                    self.assertEqual(case.ymm, form == "ymm")
                    self.assertEqual(len(case.body), 4 if op in ("add", "mixed") else 1)
        for index, case in enumerate(group):
            if not case.ymm:
                continue
            trial = source.split(f"trial{index}:\n", 1)[1].split(f"    jne trial{index}\n", 1)[0]
            loads, stores = trial.split(f"loop{index}:\n")
            for reg in range(2):
                self.assertIn(f"vmovdqu ymm{reg},[r14+{32*reg}]", loads)
                self.assertIn(f"vmovdqu [r15+{32*reg}],ymm{reg}", stores)
            self.assertNotIn("movdqu xmm", trial)
            self.assertNotIn("],xmm", trial)
            self.assertIn("mov [r15+64],rax", stores)

    def test_closed_forms_keep_their_inputs_and_visible_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            trials = 64
            source, group, _ = generate(root, trials, 10937)
            data = (root / "inputs.dat").read_bytes()
        index = {c.name: i for i, c in enumerate(group)}
        for width in (32, 64):
            for key in ("affine", "parallel", "scaled", "reverse", "rotate", "shift", "xor",
                        "scan", "population", "carry", "set", "select"):
                self.assertIn(f"{key}-{width}", index)
        for key in ("crc-count", "sum-lfence", "sum-sfence", "sum-mfence", "dpps-series",
                    "haddps-series", "hsubps-series", "clamp", "swap-halves", "broadcast-half"):
            self.assertIn(key, index)
        for key in ("cvtps2dq-series", "cvttps2dq-series"):
            i = index[key]
            trial = source.split(f"trial{i}:\n", 1)[1].split(f"    jne trial{i}\n", 1)[0]
            for reg in range(4):
                self.assertIn(f"movdqu [r15+{16*reg}],xmm{reg}", trial)
            steps = set()
            for j in range(1, trials, 2):
                start = (i * trials + j) * INPUT_SIZE
                lhs, rhs = struct.unpack_from("<ii", data, start + 4)
                count, = struct.unpack_from("<Q", data, start + 120)
                self.assertEqual((lhs + count, rhs - count), (1 << 24, -(1 << 24)))
                steps.add(struct.unpack_from("<f", data, start + 28)[0])
            self.assertEqual(steps, {0.5, 1.0, 65535.0, 65536.0})

    def test_wide_progressions_exercise_an_overflowing_high_lane(self):
        trials = 128
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _, group, _ = generate(root, trials, 201)
            data = (root / "inputs.dat").read_bytes()
        index = next(i for i, case in enumerate(group) if case.name == "packed-add-wide-8")
        self.assertEqual(len(group[index].body), 8)
        self.assertTrue(group[index].ymm)
        probes = set()
        for trial in range(trials):
            start = (index * trials + trial) * INPUT_SIZE
            trips, = struct.unpack_from("<Q", data, start + 120)
            if trial % 3 and trips >= 257:
                x, = struct.unpack_from("<f", data, start + 28)
                y, = struct.unpack_from("<f", data, start + 60)
                self.assertEqual(x, -1.625)
                probes.add(y)
        self.assertEqual(probes, {2.0**-13, 2.0**-24, -0.25, 0.25})

    def test_divisor_ranges_cover_both_sides_without_quotient_overflow(self):
        trials = 28
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _, group, _ = generate(root, trials, 201)
            data = (root / "inputs.dat").read_bytes()
        for name in ("division-unsigned", "division-positive", "division-negative"):
            i = next(i for i, case in enumerate(group) if case.name == name)
            divisors = set()
            for j in range(trials):
                start = (i * trials + j) * INPUT_SIZE
                divisor, = struct.unpack_from("<q", data, start + 88)
                count, = struct.unpack_from("<Q", data, start + 120)
                self.assertGreater(abs(divisor), 2 * count + 2)
                divisors.add(divisor)
            self.assertTrue({(1 << 32) - 1, 1 << 32} <= divisors)
            self.assertEqual(min(divisors) < 0, name != "division-unsigned")

    def test_guest_exit_identifies_word_past_process_exit_width(self):
        words = OUTPUT_SIZE // 8
        report = dict(trials=16, programs=["first", "second"], words=32 * words)
        for code, expected in [(1, "first trial 0, output word 0"),
                               (256, "first trial 15, output word 15"),
                               (257, "second trial 0, output word 0"),
                               (512, "second trial 15, output word 15")]:
            with self.assertRaisesRegex(RuntimeError, expected):
                mismatch(f"entry point returned {code}", report)


if __name__ == "__main__":
    unittest.main()
