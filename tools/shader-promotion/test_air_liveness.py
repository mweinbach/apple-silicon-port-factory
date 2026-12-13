"""Hand-computed live sets, malformed inputs and a small verified AIR module."""
from contextlib import redirect_stderr, redirect_stdout
import gzip
import hashlib
from importlib.util import find_spec
from io import StringIO
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import air_liveness as live


def step(n, dest, *uses):
    return live.Step(n, dest, frozenset(uses), "add" if dest else "ret")


class Transfers(unittest.TestCase):
    def test_iterative_call_path_and_tie_breaks(self):
        def body(peak, *children):
            calls = [{"callee": name, "across_words": width, "instruction": i}
                     for i, (name, width) in enumerate(children, 1)]
            return {"peak_words": peak, "calls": calls}

        graph = {"a": body(6, ("b", 3), ("c", 0)), "b": body(3), "c": body(6)}
        self.assertEqual(live.call_path(graph, "a")["calls"], [])
        graph["a"]["peak_words"] = 4
        self.assertEqual(live.call_path(graph, "a")["peak_function"], "b")
        # Several callers can reach the same helper. Do not add the peak of
        # one callee to unrelated values carried across a different call.
        graph["c"] = body(7, ("b", 0))
        self.assertEqual(live.call_path(graph, "a")["words"], 7)
        chain = {str(i): body(1, (str(i + 1), 1)) for i in range(1500)}
        chain["1500"] = body(1)
        self.assertEqual(live.call_path(chain, "0")["words"], 1501)

    def test_diamond_inputs_live_on_their_own_edges(self):
        # Each predecessor defines its own candidate for phi 5.
        blocks = [
            live.Block(set(), [step(1, 0, 1)], {1, 2}),
            live.Block(set(), [step(2, 3, 2)], {3}),
            live.Block(set(), [step(3, 4, 2)], {3}),
            live.Block({5}, [step(4, 0, 5)], set()),
        ]
        before, after = live.solve(blocks, {(1, 3): {3}, (2, 3): {4}})
        self.assertEqual(before, [{1, 2}, {2}, {2}, set()])
        self.assertEqual(after, [{2}, {3}, {4}, set()])

    def test_loop_requires_successor_revisit(self):
        # The invariant 2 stays live through the latch even though neither
        # the latch nor the exit consumes it.
        blocks = [
            live.Block(set(), [], {1}),
            live.Block({3}, [step(1, 4, 2, 3)], {2, 3}),
            live.Block(set(), [step(2, 5, 4)], {1}),
            live.Block(set(), [step(3, 0, 4)], set()),
        ]
        before, after = live.solve(blocks, {(0, 1): {1}, (2, 1): {5}})
        self.assertEqual(before, [{1, 2}, {2}, {2, 4}, {4}])
        self.assertEqual(after, [{1, 2}, {2, 4}, {2, 5}, set()])

    def test_parallel_loop_phis(self):
        blocks = [
            live.Block(set(), [], {1}),
            live.Block({3, 4}, [step(1, 5, 3)], {1, 2}),
            live.Block(set(), [step(2, 0, 5)], set()),
        ]
        before, after = live.solve(blocks, {(0, 1): {1, 2}, (1, 1): {4, 3}})
        self.assertEqual(before, [{1, 2}, set(), {5}])
        self.assertEqual(after, [{1, 2}, {3, 4, 5}, set()])

    def test_impossible_edge(self):
        with self.assertRaisesRegex(ValueError, "nonexistent edge"):
            live.solve([live.Block(set(), [], set())], {(0, 0): {1}})

    def test_optional_binding(self):
        with patch.dict("sys.modules", {"llvmlite": None, "llvmlite.binding": None}):
            with self.assertRaisesRegex(ValueError, "requires llvmlite"):
                live.inspect(b"", "entry")


HEADER = """local.metallib:
Disassembly of section MODULE_LIST:

0x000000000000f3 -- entry:
source_filename = "entry"
target datalayout = "e-p:64:64:64-p1:64:64:64-i64:64-n8:16:32"
target triple = "air64_v29-apple-macosx27.0.0"
"""
MODULE = HEADER + """declare <4 x float> @fetch(i8 addrspace(1)*)
define float @entry(i8 addrspace(1)* %texture, i1 %go, float %x) {
start:
  br i1 %go, label %a, label %b
a:
  %value = call <4 x float> @fetch(i8 addrspace(1)* %texture)
  %red = extractelement <4 x float> %value, i32 0
  br label %end
b:
  %add = fadd float %x, 1.0
  br label %end
end:
  %channel = phi float [ %red, %a ], [ %add, %b ]
  %y = fadd float %x, %channel
  ret float %y
}
"""


@unittest.skipUnless(find_spec("llvmlite"), "optional AIR analysis requires llvmlite")
class VerifiedAir(unittest.TestCase):
    def test_live_across_call_excludes_dead_argument_and_new_result(self):
        info = live.inspect(MODULE.encode(), "entry", True)
        self.assertEqual(info["text_sha256"], hashlib.sha256(MODULE.encode()).hexdigest())
        e = info["entry"]
        self.assertEqual((e["blocks"], e["peak_words"], e["peak_values"]), (4, 5, 3))
        self.assertEqual(e["peak_site"]["instruction"], 3)
        self.assertEqual(e["peak_site"]["live_ids"], [3, 4])
        self.assertEqual([row["words"] for row in e["values"]], [2, 1, 1, 4, 1, 1, 1, 1])
        self.assertEqual(e["max_across_helper_words"], 1)
        self.assertEqual(e["calls"], [{
            "block": 1, "instruction": 2, "callee": "fetch",
            "across_words": 1, "across_values": 1, "across_ids": [3],
        }])
        self.assertNotIn("values", live.inspect(MODULE.encode(), "entry")["entry"])

    def test_nested_calls_use_the_matching_caller_site(self):
        # Entry keeps a double across the first call but just one i32
        # across the second. The middle function carries its input.
        # The leaf has an eight-word intermediate. Unused bodies cannot
        # affect the answer, even if they contain a recursive call.
        body = """declare <8 x i32> @external(i32)
define i32 @leaf(i32 %v) {
  %vec = call <8 x i32> @external(i32 %v)
  %sum = extractelement <8 x i32> %vec, i32 2
  ret i32 %sum
}
define i32 @middle(i32 %v) {
  %r = call i32 @leaf(i32 %v)
  %sum = add i32 %r, %v
  ret i32 %sum
}
define i32 @entry(i32 %v, double %d) {
  %a = call i32 @middle(i32 %v)
  %n = fptosi double %d to i32
  %b = call i32 @middle(i32 %n)
  %sum = add i32 %a, %b
  ret i32 %sum
}
define i32 @unused(i32 %x) {
  %r = call i32 @unused(i32 %x)
  ret i32 %r
}
"""
        data = (HEADER + body).encode()
        plain = live.inspect(data, "entry", True)
        self.assertNotIn("helpers", plain)
        result = live.inspect(data, "entry", True, reachable=True)
        self.assertEqual(result["entry"], plain["entry"])
        self.assertEqual(set(result["helpers"]), {"middle", "leaf"})
        self.assertEqual(result["external_calls"], {"external": 1})
        self.assertEqual(result["helpers"]["leaf"]["peak_words"], 8)
        self.assertEqual(result["helpers"]["middle"]["calls"][0]["across_ids"], [1])
        self.assertEqual(result["call_path"], {
            "words": 11, "peak_function": "leaf", "local_peak_words": 8,
            "calls": [
                {"caller": "entry", "callee": "middle", "instruction": 1, "across_words": 2},
                {"caller": "middle", "callee": "leaf", "instruction": 1, "across_words": 1},
            ],
        })
        with self.assertRaisesRegex(ValueError, "recursive"):
            live.inspect(data, "unused", reachable=True)
        # The loop is now mutual and reachable from the original entry.
        recursive = data.replace(b"call i32 @leaf(", b"call i32 @entry(").replace(
            b"@entry(i32 %v)\n", b"@entry(i32 %v, double 0.0)\n")
        with self.assertRaisesRegex(ValueError, "recursive"):
            live.inspect(recursive, "entry", reachable=True)

    def test_declarations_are_not_helpers(self):
        report = live.inspect(MODULE.encode(), "entry", reachable=True)
        self.assertEqual(report["external_calls"], {"fetch": 1})
        self.assertEqual(report["helpers"], {})
        self.assertEqual(report["call_path"], {
            "words": 5, "peak_function": "entry", "local_peak_words": 5, "calls": [],
        })

    def test_repeated_switch_destination_and_struct_width(self):
        # Two edges to block b count separately in a switch. They transport
        # the same one live value, with no padding between the fields.
        body = """define float @entry(i32 %v, { <3 x float>, i8, i64 } %p) {
a:
  switch i32 %v, label %b [
    i32 1, label %b
  ]
b:
  %f = extractvalue { <3 x float>, i8, i64 } %p, 0
  %g = extractelement <3 x float> %f, i32 1
  ret float %g
}
"""
        e = live.inspect((HEADER + body).encode(), "entry")["entry"]
        self.assertEqual((e["blocks"], e["peak_words"], e["max_across_call_words"]), (2, 7, 0))

    def test_reject_non_air_ambiguous_or_invalid_module(self):
        for text in (
            MODULE.replace("air64_v29", "dxil"),
            MODULE.replace("air64_v29", "air32_v29"),
            MODULE + MODULE,
            MODULE.replace("source_filename", "other_name"),
            MODULE.replace("[ %add, %b ]", "[ %add, %a ]"),
            MODULE.replace("%texture)", "%unknown)"),
            "define void @before() {\n ret void\n}\n" + MODULE,
            MODULE.replace("target datalayout", "; target datalayout"),
        ):
            with self.subTest(text=text[:80]), self.assertRaises((ValueError, RuntimeError)):
                live.inspect(text.encode(), "entry")
        with self.assertRaises(ValueError):
            live.inspect(MODULE.encode(), "other")

    def test_filename_and_compressed_input(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "stage.bin"
            out = StringIO()
            file.write_bytes(gzip.compress(MODULE.encode()))
            with redirect_stdout(out):
                live.main([str(file), "--entry", "entry", "--details"])
            self.assertEqual(json.loads(out.getvalue()), live.inspect(MODULE.encode(), "entry", True))
            out = StringIO()
            with redirect_stdout(out):
                live.main([str(file), "--entry", "entry", "--reachable"])
            self.assertEqual(json.loads(out.getvalue()), live.inspect(MODULE.encode(), "entry", reachable=True))
            file.write_bytes(file.read_bytes()[:-3])
            with redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                live.main([str(file), "--entry", "entry"])


if __name__ == "__main__":
    unittest.main()
