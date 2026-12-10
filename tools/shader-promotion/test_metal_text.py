"""Synthetic tool reports only. A device archive is never a test input in Git."""
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
import unittest
from unittest.mock import patch

import metal_text


BLOB = bytes(range(128))
CPU = ("123", "456")
REPORT = """Mach header
      magic cputype cpusubtype caps filetype ncmds sizeofcmds flags
MH_MAGIC_64 123 456 0x00 OBJECT 3 32 0x00000000
Section
  sectname __text
   segname __TEXT
      addr 0x1000
      size 0x20
    offset 64
Section
  sectname __fragment
   segname __GPU_METADATA
      addr 0x1020
      size 0x10
    offset 96
SYMBOL TABLE:
0000000000001008 g     F __TEXT,__text _agc.main
0000000000001000 g     F __TEXT,__text _agc.main.constant_program
0000000000001018 l     F __TEXT,__text a_helper
"""


class MetalTextTests(unittest.TestCase):
    def test_measures_functions_by_address_not_listing_order(self):
        data = metal_text.measure_object(BLOB, REPORT, CPU)
        self.assertEqual(data["entry_span"], 16)
        self.assertEqual(data["text_bytes"], 32)
        self.assertEqual(data["text_sha256"], metal_text.digest(BLOB[64:96]))
        self.assertEqual(data["spans"][1]["sha256"], metal_text.digest(BLOB[72:88]))
        self.assertEqual([n["span"] for n in data["spans"]], [8, 16, 8])

    def test_reject_ambiguous_truncated_or_mixed_objects(self):
        for old, new in [
            ("OBJECT", "GPU_EXECUTE"), ("123 456", "123 457"),
            ("sectname __text", "sectname __code"), ("offset 64", "offset 63"),
            ("offset 64", "offset 112"), ("offset 96", "offset 95"),
            ("sectname __fragment", "unknown"), ("0x20\n", "0x0\n"),
            ("1008 g", "1018 g"), ("1008 g", "0fff g"), ("1008 g", "1020 g"),
            ("1000 g", "1001 g"), ("1018 l", "1018 x"),
            ("_agc.main\n", "_agc.other\n"), ("a_helper", "_agc.main"),
        ]:
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                metal_text.measure_object(BLOB, REPORT.replace(old, new), CPU)
        duplicate = REPORT + REPORT[REPORT.index("Section\n"):REPORT.index("SYMBOL")]
        with self.assertRaises(ValueError):
            metal_text.measure_object(BLOB, duplicate, CPU)

    def test_only_one_gpu_slice(self):
        self.assertEqual(metal_text.architecture("air64_v29 applegpu_x\n"), "applegpu_x")
        for listing in ["", "air64_v29", "applegpu_x applegpu_y", "applegpu_x/"]:
            with self.subTest(listing=listing), self.assertRaises(ValueError):
                metal_text.architecture(listing)

    def test_cli_preserves_both_archives_or_emits_no_result(self):
        args = ["--stage", "mesh", "--archive", "one", "a", "--archive", "two", "b"]
        row = {"arch": "applegpu_x"}
        output = StringIO()
        with patch.object(metal_text, "inspect_archive", return_value=row), redirect_stdout(output):
            metal_text.main(args)
        self.assertEqual(json.loads(output.getvalue())["archives"], {"one": row, "two": row})
        for options in [args, args + ["--stage", "mesh"], args[:-2] + ["one", "b"]]:
            output = StringIO()
            with patch.object(metal_text, "inspect_archive", side_effect=[row, {"arch": "applegpu_y"}]):
                with redirect_stdout(output), redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                    metal_text.main(options)
            self.assertEqual(output.getvalue(), "")


if __name__ == "__main__":
    unittest.main()
