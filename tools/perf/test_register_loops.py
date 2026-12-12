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
