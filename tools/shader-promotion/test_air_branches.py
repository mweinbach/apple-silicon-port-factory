"""Check condition attribution against small hand-computed AIR control-flow graphs."""

import gzip
import hashlib
from contextlib import redirect_stdout
from importlib.util import find_spec
from io import StringIO
import json
from pathlib import Path
import random
import tempfile
import unittest
from unittest.mock import patch

import air_branches as air
import air_liveness as live

HEADER = """source_filename = "branches"
target datalayout = "e-p:64:64-i64:64-n8:16:32:64"
target triple = "air64_v29-apple-macosx27.0.0"
"""

PROGRAM = HEADER + """
declare i1 @texture_condition(i8 addrspace(1)*)
define i1 @probe(i8 addrspace(1)* %t) {
start:
  %missing = icmp eq i8 addrspace(1)* %t, null
  br i1 %missing, label %absent, label %test
absent:
  ret i1 false
test:
  %ok = call i1 @texture_condition(i8 addrspace(1)* %t)
  ret i1 %ok
}
define i32 @unused(i32 %n) {
start:
  %pos = icmp sgt i32 %n, 0
  br i1 %pos, label %exit, label %zero
zero:
  ret i32 0
exit:
  ret i32 %n
}
define i1 @entry(i8 addrspace(1)* %t, i1 %again, i32 %k) {
start:
  %first = call i1 @probe(i8 addrspace(1)* %t)
  br i1 %first, label %a, label %b
a:
  %second = call i1 @probe(i8 addrspace(1)* %t)
  br label %join
b:
  br label %join
join:
  %v = phi i1 [ %second, %a ], [ false, %b ]
  br i1 %first, label %loop, label %switch
loop:
  br i1 %again, label %loop, label %switch
switch:
  switch i32 %k, label %end [
    i32 1, label %end
    i32 2, label %stop
  ]
stop:
  br label %end
end:
  ret i1 %v
}
"""


def library():
    data = b"two.metallib:\nDisassembly of section MODULE_LIST:\n\n"
    for offset, name in [(128, "check"), (1024, "paint")]:
        data += f"0x{offset:014x} -- {name}:\n".encode()
        data += PROGRAM.replace('"branches"', f'"{name}"').replace("@entry(", f"@{name}(").encode()
    return data


@unittest.skipUnless(find_spec("llvmlite"), "optional LLVM bindings unavailable")
class ModuleList(unittest.TestCase):
    def test_reused_helper_symbols_and_separate_digests(self):
        data = library()
        output = air.inspect_library(data)
        self.assertEqual(output["text_sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual(set(output["modules"]), {"check", "paint"})
        first, last = data.index(b"0x"), data.rindex(b"0x")
        for name, part in [("check", data[first:last]), ("paint", data[last:])]:
            self.assertEqual(output["modules"][name], air.inspect(part, name))
            self.assertEqual(output["modules"][name]["reachable"]["br"], 7)
        calls = live.inspect_library(data, reachable=True)
        self.assertEqual(calls["text_sha256"], output["text_sha256"])
        for name, row in calls["modules"].items():
            self.assertEqual(row["text_sha256"], output["modules"][name]["text_sha256"])
            self.assertEqual(row["entry_name"], name)
            self.assertEqual(set(row["helpers"]), {"probe"})
            self.assertEqual(row["external_calls"], {"texture_condition": 1})
        with self.assertRaisesRegex(ValueError, "multiple"):
            air.inspect(data, "check")

    def test_malformed_or_incomplete_list_fails_as_a_unit(self):
        data = library()
        for i, bad in enumerate([
            data.split(b"\n", 1)[1],
            data.replace(b"paint", b"check"),
            data.replace(b"0400 --", b"0001 --"),
            data.replace(b" -- check:", b" -- other:"),
            data.replace(b"@paint(", b"@other("),
            data.replace(b"macosx27", b"macosx26", 1),
            data.replace(b"source_filename", b"; source_filename", 1),
            data + PROGRAM.encode(),
        ]):
            self.assertNotEqual(data, bad)
            with self.subTest(case=i), self.assertRaises((ValueError, RuntimeError)):
                air.inspect_library(bad)
            with self.subTest(live=i), self.assertRaises((ValueError, RuntimeError)):
                live.inspect_library(bad, reachable=True)

    def test_compressed_module_list_cli(self):
        with tempfile.TemporaryDirectory() as folder:
            listing = Path(folder) / "all.ll.gz"
            listing.write_bytes(gzip.compress(library(), mtime=0))
            out = StringIO()
            with redirect_stdout(out):
                air.main([str(listing), "--module-list"])
            self.assertEqual(json.loads(out.getvalue()), air.inspect_library(library()))
            out = StringIO()
            with redirect_stdout(out):
                live.main([str(listing), "--module-list", "--reachable", "--details"])
            self.assertEqual(json.loads(out.getvalue()), live.inspect_library(library(), True, reachable=True))


def cyclic(rows):
    pred = [set() for _ in rows]
    for k, edges in enumerate(rows):
        for dst in edges:
            pred[dst].add(k)
    return air.cyclic(rows, pred)


class Cycles(unittest.TestCase):
    def test_does_not_mark_tail_or_an_edge_between_cycles(self):
        self.assertEqual(cyclic([{1}, {1, 2}, {3}, {4}, {3, 5}, set()]), {1, 3, 4})
        self.assertEqual(cyclic([{1, 2}, {2}, {3}, {1}, {4}]), {1, 2, 3, 4})

    def test_against_boolean_transitive_closure(self):
        rng = random.Random(4178)
        for n in range(1, 13):
            for _ in range(12):
                edges = [{v for v in range(n) if rng.randrange(6) == 0} for _ in range(n)]
                paths = [set(row) for row in edges]
                for via in range(n):
                    for row in paths:
                        if via in row:
                            row.update(paths[via])
                self.assertEqual(cyclic(edges), {i for i, row in enumerate(paths) if i in row})

    def test_long_chain(self):
        self.assertFalse(cyclic([{i + 1} for i in range(8192)] + [set()]))


@unittest.skipUnless(find_spec("llvmlite"), "optional LLVM bindings unavailable")
class Branches(unittest.TestCase):
    def test_integer_operands_keep_width_vector_shape_and_conversion_endpoints(self):
        data = (HEADER + """
define i1 @fits(i64 %n, i8 addrspace(1)* %p) {
start:
  %missing = icmp eq i8 addrspace(1)* %p, null
  %small = icmp ult i64 %n, 4096
  %result = or i1 %missing, %small
  ret i1 %result
}
define i32 @other(i32 %n) {
start:
  %dup = add i32 %n, %n
  ret i32 %dup
}
define i1 @entry(i32 %idx, <2 x i16> %v, i8 addrspace(1)* %p) {
start:
  %wide = zext i32 %idx to i64
  %offset = shl nuw i64 %wide, 2
  %short = trunc i64 %offset to i32
  %a = call i1 @fits(i64 %wide, i8 addrspace(1)* %p)
  %b = call i1 @fits(i64 %offset, i8 addrspace(1)* %p)
  %signed = sext <2 x i16> %v to <2 x i32>
  %twice = add <2 x i32> %signed, %signed
  %lt = icmp slt <2 x i32> %twice, %signed
  %ok = icmp eq i32 %short, 1
  ret i1 %ok
}
""").encode()
        r = air.inspect(data, "entry")
        entry = {
            "zext.i32.i64": 1, "shl.i64": 1, "trunc.i64.i32": 1,
            "sext.v2i16.v2i32": 1, "add.v2i32": 1, "icmp.v2i32": 1, "icmp.i32": 1,
        }
        helper = {"icmp.ptr": 1, "icmp.i64": 1, "or.i1": 1}
        self.assertEqual(r["entry"]["integer_operations"], entry)
        self.assertEqual(r["functions"]["fits"]["integer_operations"], helper)
        self.assertEqual(r["reachable"]["integer_operations"], {**entry, **helper})
        self.assertEqual(r["module"]["integer_operations"], {**entry, **helper, "add.i32": 1})

    def test_repeated_calls_do_not_multiply_definitions(self):
        data = PROGRAM.encode()
        r = air.inspect(data, "entry")
        self.assertEqual(r["text_sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual(r["reachable_names"], ["entry", "probe"])
        self.assertEqual(r["entry"]["calls"], {"probe": 2})
        self.assertEqual(r["reachable"]["calls"], {"probe": 2, "texture_condition": 1})
        self.assertEqual(r["entry"]["conditions"], {"call.probe": 2, "argument": 1})
        self.assertEqual(r["entry"]["repeated_condition_sites"], 1)
        self.assertEqual(r["functions"]["probe"]["conditions"], {"icmp.pointer_null": 1})
        self.assertEqual(r["module"]["conditions"]["icmp"], 1)
        self.assertEqual(r["entry"]["br"], 6)
        self.assertEqual(r["reachable"]["br"], 7)
        self.assertEqual(r["module"]["br"], 8)
        self.assertEqual(r["entry"]["unconditional_br"], 3)
        self.assertEqual(r["entry"]["jumps_to_join"], 3)
        self.assertEqual(r["entry"]["jumps_to_phi_join"], 2)
        self.assertEqual(r["entry"]["br_on_cycle"], 1)
        self.assertEqual(r["entry"]["switch"], 1)
        self.assertEqual(r["entry"]["branch_successors"], 12)
        self.assertEqual(r["entry"]["operations"]["ret"], 1)

    def test_select_fanout_and_overlap_stay_local_to_each_function(self):
        source = HEADER + """
define i32 @choose(i1 %flag, i32 %x) {
start:
  %chosen = select i1 %flag, i32 %x, i32 0
  ret i32 %chosen
}
define i32 @entry(i1 %flag, i32 %x, i32* %ptr, <2 x i1> %mask) {
start:
  %p = icmp eq i32* %ptr, null
  %a = select i1 %p, i32 %x, i32 1
  %b = select i1 %p, i32 0, i32 %x
  %c = select i1 true, i32 %a, i32 %b
  %d = select i1 true, i32 %x, i32 %c
  %vec = select <2 x i1> %mask, <2 x i32> zeroinitializer, <2 x i32> undef
  br i1 %p, label %loop, label %exit
loop:
  %e = select i1 %flag, i32 %c, i32 %d
  br i1 %flag, label %loop, label %exit
exit:
  %v = call i32 @choose(i1 %flag, i32 %x)
  ret i32 %v
}
"""
        result = air.inspect(source.encode(), "entry")
        entry = result["entry"]
        self.assertEqual(entry["select_conditions"],
                         {"argument": 2, "constant": 2, "icmp.pointer_null": 2})
        self.assertEqual(entry["select_fanout"], {"1": 2, "2": 1})
        self.assertEqual(entry["select_with_branch_predicate"], 3)
        self.assertEqual(entry["select_on_cycle"], 1)
        self.assertEqual(entry["repeated_condition_sites"], 0)
        self.assertEqual(result["reachable"]["select_fanout"], {"1": 3, "2": 1})
        self.assertEqual(result["reachable"]["select_with_branch_predicate"], 3)
        self.assertEqual(result["functions"]["choose"]["select_with_branch_predicate"], 0)

    def test_independent_select_count_is_enforced(self):
        import branch_sites
        inspect = branch_sites.inspect

        def corrupt(*args):
            result = inspect(*args)
            result["entry"]["select"] += 1
            return result

        with patch.object(branch_sites, "inspect", corrupt):
            with self.assertRaisesRegex(ValueError, "independent entry select"):
                air.inspect(PROGRAM.encode(), "entry")

    def test_loop_switch_and_constant(self):
        source = HEADER + """
define void @entry(i32 %x) {
start:
  br i1 true, label %test, label %exit
test:
  switch i32 %x, label %exit [
    i32 0, label %start2
  ]
start2:
  br label %test
exit:
  ret void
}
"""
        entry = air.inspect(source.encode(), "entry")["entry"]
        self.assertEqual(entry["switch_on_cycle"], 1)
        self.assertEqual(entry["br_on_cycle"], 1)
        self.assertEqual(entry["conditions"], {"constant": 1})

    def test_indirect_calls_are_not_silently_treated_as_leaves(self):
        source = HEADER + """
define i32 @entry(i32 ()* %f) {
start:
  %v = call i32 %f()
  ret i32 %v
}
"""
        with self.assertRaisesRegex(ValueError, "indirect"):
            air.inspect(source.encode(), "entry")

    def test_block_reads_are_counted_in_reachable_bodies_once(self):
        source = HEADER + """
declare void @air.block_read_texture_cube.v4f32()
declare void @air.read_texture_cube.v4f32()
declare void @air.gather_texture_2d.v4f32()
define void @entry() {
  call void @pair()
  call void @pair()
  call void @air.read_texture_cube.v4f32()
  ret void
}
define void @pair() {
  call void @air.block_read_texture_cube.v4f32()
  call void @air.block_read_texture_cube.v4f32()
  ret void
}
define void @unused() {
  call void @air.block_read_texture_cube.v4f32()
  call void @air.gather_texture_2d.v4f32()
  ret void
}
"""
        result = air.inspect(source.encode(), "entry")
        for scope, pairs, gathers in (("entry", 0, 0), ("reachable", 2, 0), ("module", 3, 1)):
            row = result[scope]
            self.assertEqual(row["texture_reads"], 1)
            self.assertEqual(row["texture_block_reads"], pairs)
            self.assertEqual(row["texture_gathers"], gathers)
            self.assertEqual(row["texture_samples"], 0)

    def test_independent_counts_are_enforced(self):
        import branch_sites
        inspect = branch_sites.inspect

        def corrupt(*args):
            result = inspect(*args)
            result["module"]["conditional_br"] += 1
            return result

        with patch.object(branch_sites, "inspect", corrupt):
            with self.assertRaisesRegex(ValueError, "independent module"):
                air.inspect(PROGRAM.encode(), "entry")

    def test_compressed_cli(self):
        with tempfile.TemporaryDirectory() as folder:
            listing = Path(folder) / "sample.txt.gz"
            listing.write_bytes(gzip.compress(PROGRAM.encode(), mtime=0))
            out = StringIO()
            with redirect_stdout(out):
                air.main([str(listing), "--entry", "entry"])
            self.assertEqual(json.loads(out.getvalue()), air.inspect(PROGRAM.encode(), "entry"))
