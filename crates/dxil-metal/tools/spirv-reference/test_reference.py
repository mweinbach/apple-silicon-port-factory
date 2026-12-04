"""Run after build.py. Set DXC to include the SM 6.6 compiler regressions. No GPU required."""

import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import build
import compare
import probe
import roots
from bindings import UNBOUNDED, check_psv, compute_issues, plan, reflection_issues, varying_issues, vertex_attributes
from build import HERE, OUT, rustc
from verify import function, load

FIXTURES = HERE.parents[1] / "tests/fixtures"
SAMPLERS = FIXTURES / "static_samplers.cs.dxil"
DXC = shutil.which(os.environ.get("DXC", "dxc"))


def binding(**kw):
    return {"class": "t", "space": 1, "register": 5, "count": 1, "kind": 2, "heap": False, "counter": False, **kw}


def root(*entries, flags=0):
    default = {
        "kind": "table",
        "class": "t",
        "visibility": 0,
        "space": 1,
        "register": 4,
        "count": 8,
        "parameter": 2,
        "offset": 16,
        "first": 3,
        "bytes": 8,
        "flags": 0,
    }
    return {"flags": flags, "entries": [default | e for e in entries]}


class BuildTests(unittest.TestCase):
    def test_offline_requires_the_pinned_archive_before_extraction(self):
        _, commit, _, _ = json.loads(build.PINS.read_text())[0]
        with tempfile.TemporaryDirectory(dir=OUT) as tmp, patch.object(build, "OUT", Path(tmp)):
            with self.assertRaisesRegex(SystemExit, "Missing pinned source"):
                build.sources(offline=True)
            (Path(tmp) / "archives" / (commit + ".tgz")).write_bytes(b"wrong archive")
            with self.assertRaisesRegex(SystemExit, "SHA-256 mismatch"):
                build.sources(offline=True)


class LayoutTests(unittest.TestCase):
    def test_range_visibility_and_absolute_heap(self):
        t = root({"visibility": 5})
        b = binding(count=UNBOUNDED)
        row = roots.locate(t, "ps", b)
        self.assertEqual((row["first"], row["available"]), (4, 7))
        with self.assertRaisesRegex(ValueError, "0 visible"):
            roots.locate(t, "vs", b)
        with self.assertRaisesRegex(ValueError, "denies"):
            roots.locate(root({}, flags=0x20), "ps", b)
        with self.assertRaisesRegex(ValueError, "2 visible"):
            roots.locate(root({}, {}), "ps", b)
        with self.assertRaisesRegex(ValueError, "spans"):
            roots.locate(t, "ps", binding(count=8))
        heap = binding(heap=True, count=UNBOUNDED, space=UNBOUNDED, register=UNBOUNDED)
        with self.assertRaisesRegex(ValueError, "flag missing"):
            roots.locate(root(flags=0x800), "cs", heap)
        self.assertEqual(roots.locate(root(flags=0x400), "cs", heap)["first"], 0)

    def test_counter_and_register_space(self):
        u = binding(**{"class": "u", "kind": 12})
        counter = dict(u, counter=True)
        want = [dict(type=9, space=1, first=5, last=5, kind=12)]
        self.assertFalse(check_psv(want, [u, counter]))
        for missing in ([u], [counter], [dict(u, space=2), counter], [u, counter, counter]):
            self.assertTrue(check_psv(want, missing))
        self.assertTrue(check_psv(None, []))

    def test_namespaces_aliases_and_side_table(self):
        src = dict(profile="cs_6_6", entry="cs", ranges=[dict(type=5, space=1, first=5, last=5, kind=12)])
        lower = dict(entry="cs", bindings=[binding(kind=12)])
        view = dict(id=2, set=0, binding=0, slot=0, type="buffer", active=True, count=1, size_lookup=True)
        cross = dict(
            entry="main0",
            model="GLCompute",
            capabilities=[],
            specializations=0,
            sizes_buffer=25,
            slots=[view, dict(view, id=3, slot=UNBOUNDED)],
        )
        good = plan(src, lower, cross)
        self.assertEqual(good["issues"], [])
        self.assertFalse(good["runtime_approved"])
        self.assertEqual(good["resources"][0]["ids"], [2, 3])
        self.assertTrue(reflection_issues(good, [dict(namespace="texture", slot=0, count=1)]))
        for change in [
            dict(sizes_buffer=0),
            dict(model="Fragment"),
            dict(specializations=1),
            dict(slots=[dict(view, type="texture")]),
            dict(slots=[dict(view, binding=9)]),
            dict(slots=[dict(view, count=3)]),
            dict(slots=[view, dict(view, id=3, slot=1)]),
        ]:
            self.assertTrue(plan(src, lower, cross | change)["issues"], change)

    def test_wave_and_link_checks(self):
        r = dict(source=dict(wave=[32, 32]), lower=dict(threads=[32, 1, 1], wave_range=[32, 0, 0]))
        self.assertFalse(compute_issues(r, dict(width=32, max_threads=32)))
        self.assertTrue(compute_issues(r, dict(width=64, max_threads=16)))
        v = dict(semantic="Color", index=2, location=1, component=0, direction="out")
        vs = dict(lower=dict(io=[v]))
        ps = dict(lower=dict(io=[dict(v, semantic="COLOR", direction="in")]))
        self.assertFalse(varying_issues(vs, ps))
        v["component"] = 2
        self.assertTrue(varying_issues(vs, ps))

    def test_vertex_streams_reserve_free_slots_and_decline_missing_or_packed_inputs(self):
        p = dict(sizes_buffer=30, resources=[dict(namespace="buffer", slot=28, slots=2)])
        v = dict(semantic="Position", index=1, location=2, component=0, direction="in")
        vertex = dict(lower=dict(io=[v]), plan=p)
        a = dict(semantic="POSITION", index=1, slot=5, kind=0, step=0, offset=12, format=6)
        self.assertEqual(vertex_attributes(vertex, [a]), [dict(a, location=2, buffer=27)])
        with self.assertRaisesRegex(ValueError, "unmatched"):
            vertex_attributes(vertex, [])
        v["component"] = 1
        with self.assertRaisesRegex(ValueError, "packed"):
            vertex_attributes(vertex, [a])


class ProbeTests(unittest.TestCase):
    def test_shared_pipeline_still_checks_each_root_and_reflected_slot(self):
        # Two synthetic recipes share the same shader, but only one root can supply its buffer.
        stage = dict(
            source={},
            lower=dict(threads=[32, 1, 1], wave_range=[32, 0, 0]),
            cross=dict(model="GLCompute"),
            plan=dict(
                issues=[],
                resources=[dict(namespace="buffer", slot=4, slots=1, argument_array=False)],
                sizes_buffer=None,
            ),
            routes={"a": dict(issues=[]), "b": dict(issues=["root denies stage access"])},
        )
        rows = {"cs": stage}
        recipes = {k: dict(kind="compute", shaders=["cs"], root=k) for k in stage["routes"]}
        funcs = {("cross", "cs"): {}}
        self.assertEqual(probe.select(recipes["a"], rows, {}), "no_named_library")
        key = probe.select(recipes["a"], rows, funcs)
        self.assertEqual(key, probe.select(recipes["b"], rows, funcs))
        reflected = [dict(namespace="buffer", slot=4, count=1)]

        def device(job, label):
            return dict(width=32, max_threads=1024, bindings=reflected)

        result = probe.probe(key, recipes, rows, funcs, device, "shared")
        self.assertEqual(result["matching_recipes"], ["a"])
        reflected.clear()
        result = probe.probe(key, recipes, rows, funcs, device, "missing")
        self.assertTrue(result["created"])
        self.assertTrue(result["issues"])
        self.assertFalse(result["matching_recipes"])

    def test_graphics_groups_preserve_targets_and_decline_unpaired_stages(self):
        vs = dict(cross=dict(model="Vertex"), lower=dict(io=[]), plan=dict(resources=[], sizes_buffer=None))
        ps = dict(cross=dict(model="Fragment"), lower=dict(io=[]))
        rows = dict(v=vs, p=ps)
        funcs = {("cross", k): {} for k in rows}
        targets = dict(samples=1, topology=3, inputs=[], colors=[42])
        recipe = dict(kind="graphics", shaders=["v", "p"], targets=targets)
        key = probe.select(recipe, rows, funcs)
        self.assertEqual(key[0], "cross_graphics")
        targets["colors"] = [10]
        self.assertNotEqual(key, probe.select(recipe, rows, funcs))
        targets["samples"] = 4
        self.assertEqual(probe.select(recipe, rows, funcs), "multisample")
        recipe["shaders"] = ["v"]
        self.assertEqual(probe.select(recipe, rows, funcs), "no_pair")


class AdapterTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=OUT)
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)

    def cli(self, name, *args, ok=True):
        directory = self.tmp / name
        p = subprocess.run(
            [sys.executable, HERE / "compare.py", "--out", directory, *args], capture_output=True, text=True
        )
        self.assertEqual(p.returncode == 0, ok, p.stderr + p.stdout)
        return directory

    def shader(self, name, file, *args, ok=True):
        return load(self.cli(name, "--shader", file, *args, ok=ok) / "shader")

    def dxc(self, source, entry, stage="cs"):
        dst = self.tmp / (entry + ".dxil")
        subprocess.run([DXC, "-T", stage + "_6_6", "-E", entry, HERE / "fixtures" / source, "-Fo", dst], check=True)
        return dst

    def test_real_output_entry_and_digest(self):
        file = FIXTURES / "entry_v2.vs.dxil"
        a = self.shader("a", file, "--metal", "--simplify")
        b = self.shader("b", file, "--simplify")
        self.assertEqual((a["source"]["entry"], a["lower"]["entry"]), ("mainVS", "mainVS"))
        self.assertEqual(a["cross"]["model"], "Vertex")
        for artifact in ("shader.spv", "original.spv", "cross.metal"):
            self.assertEqual(a["artifacts"][artifact], b["artifacts"][artifact])
        directory = self.tmp / "a/shader"
        lib = function(directory)
        self.assertEqual(lib["entry"], a["cross"]["entry"])
        Path(lib["file"]).write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "changed"):
            function(directory)
        self.cli("a", "--shader", file, ok=False)
        self.assertEqual(Path(lib["file"]).read_bytes(), b"changed")

    def test_invalid_and_legacy_do_not_lower(self):
        file = self.tmp / "bad"
        file.write_bytes(b"DXBC")
        self.assertIn("inspect", self.shader("bad-run", file, ok=False)["errors"])
        # Minimal token header for classification only.
        file.write_bytes(b"DXBC" + bytes(16) + struct.pack("<4I4s3I", 1, 52, 1, 36, b"SHEX", 8, 0x50050, 2))
        r = self.shader("legacy", file, ok=False)
        self.assertIn("legacy", r["errors"])
        self.assertEqual(r["artifacts"], {})

    def test_validator_gates_both_backends_before_and_after_optimization(self):
        invoke = compare.invoke
        for damage, failure in (("dxil", "validation"), ("simplify", "revalidation")):

            def corrupt(work, report, phase, cmd, data=None):
                result = invoke(work, report, phase, cmd, data)
                if phase == damage:
                    (work / "shader.spv").write_bytes(bytes(20))
                return result

            opts = SimpleNamespace(root=None, msc=False, dxc=None, simplify=True, naga=True, metal=False)
            with patch.object(compare, "invoke", corrupt):
                r = compare.convert(opts, self.tmp / damage, SAMPLERS)
            self.assertIn(failure, r["errors"])
            self.assertNotIn("naga", r)
            self.assertNotIn("cross", r)

    def test_naga_rejection_retains_cross_and_float64_stays_explicit(self):
        r = self.shader("compare", SAMPLERS, "--metal", "--naga", ok=False)
        self.assertIn("naga", r["errors"])
        self.assertIn("cross.metallib", r["artifacts"])
        r = self.shader("double", FIXTURES / "fp64_in_register.cs.dxil", "--simplify", ok=False)
        self.assertIn("Float64", r["cross"]["capabilities"])
        self.assertIn("Metal has no native Float64", r["plan"]["issues"])

    def test_manifest_hashes_deduplication_static_order_and_torn_tail(self):
        folder = self.tmp / "manifest"
        folder.mkdir()
        exe = self.tmp / "generate"
        subprocess.run(rustc(HERE / "test_manifest.rs", exe), check=True)
        subprocess.run([exe, SAMPLERS], cwd=folder, check=True)
        out = self.cli("survey", "--manifest", folder)
        inv = json.loads((out / "recipes.json").read_text())
        self.assertEqual((len(inv["recipes"]), inv["verified_blobs"]), (2, 3))
        (shader,) = {e["shaders"][0] for e in inv["recipes"].values()}
        r = load(out / shader)
        self.assertEqual(len(r["routes"]), 2)
        self.assertTrue(all(not x["issues"] for x in r["routes"].values()))
        (routes,) = [x["routes"] for x in r["routes"].values() if any(y["kind"] == "static" for y in x["routes"])]
        by_binding = {b["binding"]: b for b in r["plan"]["resources"]}
        self.assertEqual(
            {by_binding[y["binding"]]["register"]: y["first"] for y in routes if y["kind"] == "static"}, {0: 1, 1: 0}
        )
        records = folder / "records.p2m"
        original = records.read_bytes()
        records.write_bytes(original[:-2])
        self.cli("torn", "--manifest", folder, ok=False)
        records.write_bytes(original)
        compare.blob(folder, shader).write_bytes(b"corrupt")
        self.cli("corrupt", "--manifest", folder, ok=False)

    @unittest.skipUnless(DXC, "set DXC for SM 6.6 regressions")
    def test_fixed_and_runtime_arrays_need_distinct_projections(self):
        heap = self.dxc("heap.hlsl", "gather")
        r = self.shader("heap", heap, "--metal")
        arrays = [b for b in r["plan"]["resources"] if b["argument_array"]]
        self.assertEqual(len(arrays), 3)
        self.assertEqual(sum(b["heap"] for b in arrays), 2)
        self.assertTrue(all(b["runtime_array"] and b["slots"] == 1 for b in arrays))
        self.assertIn("cross", self.shader("tier1", heap, "--tier1", ok=False)["errors"])
        wide = self.dxc("wide.hlsl", "updateImages")
        r = self.shader("wide", wide, "--metal")
        (b,) = [b for b in r["plan"]["resources"] if b["argument_array"]]
        self.assertEqual((b["count"], b["slots"], b["runtime_array"]), (12, 1, False))
        r = self.shader("direct", wide, "--tier1", "--metal", ok=False)
        self.assertIn("read_write", r["errors"]["cross_metal"]["message"])

    @unittest.skipUnless(DXC, "set DXC for SM 6.6 regressions")
    def test_pointer_copy_failure_and_validated_simplification(self):
        file = self.dxc("exchange.hlsl", "exchange")
        raw = self.shader("raw", file, "--metal", ok=False)
        self.assertIn("indirection", raw["errors"]["cross_metal"]["message"])
        opt = self.shader("opt", file, "--simplify", "--metal")
        self.assertEqual(raw["artifacts"]["shader.spv"], opt["artifacts"]["original.spv"])
        self.assertNotEqual(opt["artifacts"]["original.spv"], opt["artifacts"]["shader.spv"])
        self.assertTrue(opt["validated"])

    @unittest.skipUnless(DXC, "set DXC for SM 6.6 regressions")
    def test_masked_rgb_requires_exact_state_and_scalar_output(self):
        state = compare.MASKED_RGB
        original = self.cli("scalar", "--shader", self.dxc("graphics.hlsl", "mark", "ps")) / "shader"
        for field in state:
            with self.assertRaisesRegex(ValueError, "observable"):
                compare.masked_variant(original, self.tmp / "invalid", state | {field: state[field] + 1})
        directory = self.tmp / "widened"
        variant = compare.masked_variant(original, directory, state)
        self.assertFalse(variant["errors"])
        self.assertFalse(variant["plan"]["runtime_approved"])
        self.assertEqual(variant["cross"], load(original)["cross"])
        self.assertEqual(variant["artifacts"]["shader.spv"], load(original)["artifacts"]["shader.spv"])
        msl = (directory / "cross.metal").read_text()
        self.assertRegex(msl, r"float3 \w+ \[\[color\(0\)\]\]")
        self.assertRegex(msl, r"float4 \w+ \[\[color\(1\)\]\]")
        self.assertTrue(function(directory, masked_state=state))
        with self.assertRaisesRegex(ValueError, "recorded color state"):
            function(directory)
        vector = self.cli("vector", "--shader", self.dxc("graphics.hlsl", "shade", "ps")) / "shader"
        rejected = compare.masked_variant(vector, self.tmp / "rejected", state)
        self.assertIn("expected float at color 0", rejected["errors"]["cross"]["message"])
        (original / "shader.spv").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "changed fragment"):
            compare.masked_variant(original, self.tmp / "changed", state)


if __name__ == "__main__":
    unittest.main()
