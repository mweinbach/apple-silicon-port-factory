"""Synthetic control-flow tests for branch_sites. No recorded game code."""

from contextlib import redirect_stderr, redirect_stdout
import gzip
import hashlib
from io import BytesIO, StringIO
import json
from pathlib import Path
import tempfile
import unittest

import branch_sites


HEADER = 'target triple = "air64_v29-apple-macosx27.0.0"\n'
BODY = """define void @main(i1 %c) {
  ; br i1 %c, label %a, label %b
  br i1 %c, label %a, label %b
a:
  %v = tail call i1 @air.quad_any(i1 %c)
  br label %b
b:
  %p = phi i1 [ false, %0 ], [ %v, %a ]
  %x = select i1 %p, i32 0, i32 1
  ret void
}
"""
HELPER = """define internal fastcc void @"helper.0"(i32 %x) {
  %t = tail call i32 @air.sample_texture_2d.i32(i32 %x)
  switch i32 %t, label %b [
    i32 0, label %a
  ]
a:
  br label %b
b:
  ret void
}
"""


def profile(body, header=HEADER):
    return branch_sites.inspect(BytesIO((header + body).encode()), "main")


class SiteTests(unittest.TestCase):
    def test_helpers_are_not_free(self):
        row = profile(BODY + HELPER)
        self.assertEqual(row["entry"]["br"], 2)
        self.assertEqual(row["entry"]["conditional_br"], 1)
        self.assertEqual(row["entry"]["unconditional_br"], 1)
        for op in ("phi", "select", "quad_any"):
            self.assertEqual(row["entry"][op], 1)
        self.assertEqual(row["entry"]["texture_samples"], 0)
        self.assertEqual(row["module"]["texture_samples"], 1)
        self.assertEqual(row["module"]["switch"], 1)
        self.assertEqual(row["module"]["br"], 3)
        self.assertEqual(row["helpers"]["helper.0"]["br"], 1)

    def test_conditional_and_multiway_successors(self):
        body = HELPER.replace(
            "i32 0, label %a",
            "i32 -2, label %a\n    i32 -1, label %a\n    i32 0, label %b",
        ).replace("  ]", "  ], !prof !2")
        row = profile(BODY + body)
        self.assertEqual(row["entry"]["branch_sites"], 2)
        self.assertEqual(row["entry"]["branch_successors"], 3)
        self.assertEqual(row["helpers"]["helper.0"]["switch_cases"], 3)
        self.assertEqual(row["helpers"]["helper.0"]["branch_successors"], 5)
        self.assertEqual(row["module"]["br"], 3)
        self.assertEqual(row["module"]["branch_sites"], 4)
        self.assertEqual(row["module"]["branch_successors"], 8)

    def test_inline_empty_cases_and_quad_minimum(self):
        code = """define void @main(i32 %x) {
          %y = call i32 @air.quad_min.u.i32(i32 %x)
          switch i32 %y, label %done [i32 1, label %"next" i32 -1, label %done]
        "next":
          switch i1 true, label %done [] ; no cases
        done:
          ret void
        }
        """
        row = profile(code)["entry"]
        self.assertEqual(row["quad_min"], 1)
        self.assertEqual(row["quad_any"], 0)
        self.assertEqual(row["switch_cases"], 2)
        self.assertEqual(row["branch_sites"], 2)
        self.assertEqual(row["branch_successors"], 4)

    def test_reject_malformed_switch_cases(self):
        for case in [
            "i32 0, label %a trailing data",
            "i32 0, label %a i32 0, label %b",
            "i32 -1, label %a i32 4294967295, label %b",
            "i32 4294967296, label %a",
            "i32 true, label %a",
            "i16 0, label %a",
            "i32 0, label %",
        ]:
            with self.subTest(case=case), self.assertRaises(ValueError):
                profile(BODY + HELPER.replace("i32 0, label %a", case))
        for text in [
            HELPER.replace("label %b [", "["),
            HELPER.replace("  ]", "  ] incomplete"),
            HELPER.replace("  ]", "  ; ]"),
        ]:
            with self.assertRaises(ValueError):
                profile(BODY + text)

    def test_block_reads_and_gathers_count_each_call_once(self):
        body = """define void @main() {
            call void @air.read_texture_cube.v4f32()
            call void @air.block_read_texture_cube.v4f32()
            call void @"air.block_read_texture_2d.v4f16"()
            call void @air.gather_texture_2d.v4f32()
            call void @air.gather_compare_cube.v4f32()
            call void @air.sample_texture_cube.v4f32()
            call void @air.get_read_sampler()
            call void @air.get_width_texture_cube()
            call void @block_read_texture_cube()
            ; call void @air.block_read_texture_cube.v4f32()
            ret void
        }
        """
        counts = profile(body)["entry"]
        self.assertEqual(counts["texture_reads"], 1)
        self.assertEqual(counts["texture_block_reads"], 2)
        self.assertEqual(counts["texture_gathers"], 2)
        self.assertEqual(counts["texture_samples"], 1)

    def test_dxil_sites_and_comments(self):
        body = """define void @main() {
            %r = call i32 @dx.op.textureLoad.i32(i32 66)
            %s = call float @dx.op.sampleGrad.f32(i32 63)
            %g = call i32 @dx.op.textureGather.f32(i32 73)
            %h = call i32 @dx.op.textureGatherCmp.f32(i32 74)
            %i = call i32 @dx.op.textureGatherRaw.i32(i32 223)
            %x = call i32 @dx.op.sampleIndex.i32(i32 90)
            call void @dx.op.textureGatherHelper.f32()
            ret void
        }
        ; define void @not_code() {
        """
        row = profile(body, 'target triple = "dxil-ms-dx"\n')
        self.assertEqual(row["module"]["texture_reads"], 1)
        self.assertEqual(row["module"]["texture_block_reads"], 0)
        self.assertEqual(row["module"]["texture_gathers"], 3)
        self.assertEqual(row["module"]["texture_samples"], 1)
        self.assertEqual(row["module"]["br"], 0)

    def test_reject_partial_or_ambiguous_input(self):
        for text in [
            BODY + BODY,
            HELPER,
            BODY + HEADER,
            BODY + HELPER[:-4],
            BODY.replace("ret void", ""),
            BODY.replace("br i1", "br i3"),
            BODY + HELPER.replace("  ]", ""),
            BODY.replace("define void @main", "declare void @main"),
        ]:
            with self.subTest(text=text), self.assertRaises(ValueError):
                profile(text)
        with self.assertRaises(ValueError):
            profile(BODY, "")

    def test_cli_hashes_the_uncompressed_text_and_rejects_duplicate_labels(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = (HEADER + BODY).encode()
            file = Path(tmp) / "stage.ll.gz"
            file.write_bytes(gzip.compress(data))
            args = ["--stage", "control", "main", str(file)]
            output = StringIO()
            with redirect_stdout(output):
                branch_sites.main(args)
            row = json.loads(output.getvalue())["stages"]["control"]
            self.assertEqual(row["text_sha256"], hashlib.sha256(data).hexdigest())
            with redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                branch_sites.main(args + args)


if __name__ == "__main__":
    unittest.main()
