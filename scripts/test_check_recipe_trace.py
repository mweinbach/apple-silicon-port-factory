"""Host controls for the per-process D3D12 recipe log checker."""

import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import check_recipe_trace as trace


KEY = "a" * 32
OTHER = "b" * 32
DEVICE = "c" * 32
VS = "1" * 32
PS = "2" * 32
LABEL = "[2026-01-02T03:04:05.000Z WARN  d3d] recipe trace "


def rows(key=KEY, ticket=1, stages=("vs", "ps"), kind="graphics", producer="native-dxil"):
    pipeline = f"recipe={key} device={DEVICE} pso={ticket} kind={kind} icb_variant=false"
    for i, stage in enumerate(stages):
        pipeline += f" {stage}={str(i+1) * 32} {stage}_producer={producer}"
    record = f"ticket={ticket} record_frame=8 {pipeline}"
    counts = "draws=0 dispatches=1" if kind == "compute" else "draws=1 dispatches=0"
    detail = (f"frame=8 recorded_tickets=[{ticket}] recent_recorded=[\"frame=1 list=0x1\"] "
              "current_depth_binding=None bound_dsv=None rtvs=[] pending_clears=[] "
              "discarded=false last_draw_pass=[none] pass_open=false")
    physical = f"{record} submit_frame=9 queue=0x5 queue_kind=Direct ordinal=0 cb=0xe {counts} icbs=0"
    return [LABEL + "event=" + body for body in (
        "ready frame=1 prewarm=true " + pipeline,
        "record " + record,
        f"attachments ticket={ticket} {detail}",
        f"final_bindings {record} final_close_dsv=None [{detail}]",
        "admitted feedback=true " + physical,
        "commit_attempt part=0 buffers=3 " + physical,
        "metal_complete success=true " + physical,
    )]


def binary(lines):
    return ("\n".join(lines) + "\n").encode()


def run(lines, keys=(KEY,), stage="ps", depth=False):
    return trace.audit(io.BytesIO(binary(lines)), keys, stage, depth)


class RecipeTrace(unittest.TestCase):
    def test_interleaved_tickets_and_split(self):
        first = rows()
        second = rows(OTHER, 2)
        first.insert(-1, first[-2].replace("part=0 buffers=3", "part=1 buffers=1"))
        lines = [LABEL + f"enabled keys={OTHER.upper()}, {KEY}", "unrelated event=ready"]
        for a, b in zip(first, second):
            lines.extend((a, b))
        lines.append(first[-1])
        report = run(lines, (KEY, OTHER), depth=True)
        self.assertTrue(report["passed"], report)
        self.assertEqual(report["log_sha256"], hashlib.sha256(binary(lines)).hexdigest())
        self.assertEqual(report["events"]["commit_attempt"], 3)
        self.assertEqual(report["filter_lines"], [1])
        a = report["recipes"][KEY]
        self.assertEqual(a["prewarm"], 1)
        self.assertEqual(a["native_by_device"], {DEVICE: 1})
        self.assertEqual(a["first_native"]["parts"], 2)
        self.assertEqual(a["first_native"]["buffers_across_parts"], 4)
        self.assertEqual(a["first_native"]["lines"]["metal_complete"], len(lines))
        self.assertNotIn("0xe", json.dumps(report))

    def test_stage_shapes_and_legacy_producers(self):
        for name, stages in [
            ("compute", ["cs"]), ("mesh", ["as", "ms", "ps"]), ("geometry", ["vs", "gs"]),
            ("tessellation", ["vs", "hs", "ds", "gs", "ps"]), ("graphics", ["vs"]),
        ]:
            with self.subTest(name=name):
                chain = rows(stages=stages, kind=name)
                self.assertTrue(run(chain, stage=stages[0])["passed"])
                self.assertFalse(run(chain, stage="cs" if name != "compute" else "ps")["passed"])
        for producer in ("native-dxbc", "native-sm1-3"):
            self.assertTrue(run(rows(producer=producer))["passed"])
        self.assertFalse(run(rows(kind="mesh"))["passed"])
        self.assertFalse(run(rows(stages=["vs", "ps", "cs"]))["passed"])

    def test_indirect_counts_and_per_device_totals(self):
        indirect = [line.replace("draws=1 dispatches=0 icbs=0", "draws=0 dispatches=0 icbs=1")
                    for line in rows()]
        variant = [line.replace(f"device={DEVICE}", f"device={OTHER}") for line in rows(ticket=2)]
        report = run(indirect + variant + rows(ticket=3))
        self.assertTrue(report["passed"])
        self.assertEqual(report["recipes"][KEY]["native_by_device"], {DEVICE: 2, OTHER: 1})
        wrong = [line.replace("dispatches=0", "dispatches=1") for line in rows()]
        self.assertFalse(run(wrong)["passed"])
        compute = rows(stages=["cs"], kind="compute")
        zero = [line.replace("dispatches=1 icbs=0", "dispatches=0 icbs=1") for line in compute]
        self.assertFalse(run(zero, stage="cs")["passed"])

    def test_no_preparation_or_dropped_recording_credit(self):
        chain = rows()
        for n in range(len(chain)):
            with self.subTest(n=n):
                report = run(chain[:n])
                self.assertFalse(report["passed"])
                self.assertEqual(report["missing"], [KEY])
                self.assertEqual(report["recipes"][KEY]["native_complete"], 0)
        report = run(rows() + rows(ticket=2)[:4])
        self.assertTrue(report["passed"])
        self.assertEqual(report["recipes"][KEY]["recorded_only"], 1)
        self.assertFalse(run(rows() + rows(ticket=2)[:5])["passed"])
        self.assertFalse(run(chain, (KEY, OTHER))["passed"])
        self.assertFalse(run(chain + ["invalid inactive depth/stencil view for native pipeline"])["passed"])

    def test_depth_history_is_separate(self):
        chain = rows()
        plain = chain[:2] + chain[4:]
        self.assertTrue(run(plain)["passed"])
        self.assertFalse(run(plain, depth=True)["passed"])
        self.assertFalse(run(chain[:3] + chain[4:])["passed"])
        self.assertFalse(run(chain[:2] + chain[3:])["passed"])
        no_history = [s.replace('recent_recorded=["frame=1 list=0x1"] ', '') for s in chain]
        self.assertTrue(run(no_history, depth=True)["passed"])
        for i in (2, 3):
            for before, after in [("tickets=[1]", "tickets=[11]"), ("pass_open=false", ""),
                                  ("list=0x1", "list=0x1 ticket=9")]:
                broken = chain.copy()
                broken[i] = broken[i].replace(before, after)
                self.assertFalse(run(broken)["passed"], (i, before))

    def test_partial_recording_cannot_receive_completion_credit(self):
        a, b = rows(ticket=1), rows(ticket=3)
        b[2] = b[2].replace("tickets=[3]", "tickets=[1, 3]")
        b[3] = b[3].replace("tickets=[3]", "tickets=[1, 3]")
        a[3] = a[3].replace("tickets=[1]", "tickets=[1, 3]")
        data = a[:3] + b[:3] + [a[3], b[3]] + a[4:]
        result = run(data, depth=True)
        self.assertEqual(result["recipes"][KEY]["native_complete"], 1)
        self.assertEqual(result["recipes"][KEY]["recorded_only"], 1)
        self.assertFalse(result["passed"])
        self.assertEqual(result["attachment_recordings"],
                         dict(identified=1, admitted=1, metal_complete=0, draws=0, dispatches=0, icbs=0))
        plain = run(a[:2] + a[4:])
        self.assertTrue(plain["passed"])
        self.assertFalse(any(plain["attachment_recordings"].values()))

    def test_close_uses_its_own_binding_and_preserves_the_last_pass(self):
        view = ("Some(TargetView { resource: 7654321, format: 260, mip: 0, plane: 0, "
                "first_slice: 0, slices: 1, ty: 2, flags: 256 })")
        dsv = f"bound_dsv={view}"
        action = "Clear/Store format=260 mip=0 slice=0 clear=0.5"
        color = "Clear/Store format=125 mip=0 slice=0 clear=[-0.0, 1e-8, inf, NaN] plane=0"
        last = (f"last_draw_pass=[source={view} transient=true layers=1 depth=[{action}] "
                f"stencil=[none] color1=[{color}]]")
        full = rows()
        # The current DSV can change between recording and Close. The last
        # encoder can also refer to the previous underlying attachment.
        full[2] = full[2].replace("bound_dsv=None", dsv)
        full[2] = full[2].replace("current_depth_binding=None",
                                  "current_depth_binding=Some((Writes { depth: true, stencil: false }, 20, 1))")
        full[3] = full[3].replace("last_draw_pass=[none]", last)
        report = run(full, depth=True)
        self.assertTrue(report["passed"], report)
        self.assertNotIn("7654321", json.dumps(report))
        same = full.copy()
        same[3] = same[3].replace("bound_dsv=None", dsv).replace("final_close_dsv=None", "final_close_dsv=" + view)
        self.assertTrue(run(same, depth=True)["passed"])
        for i, old, new in [
            (2, "current_depth_binding=", ""), (2, dsv, ""), (2, "rtvs=[]", ""),
            (2, "pending_clears=[]", ""), (2, "discarded=false", "discarded=0"),
            (2, "tickets=[1]", "tickets=[0, 1]"), (2, "tickets=[1]", "tickets=[01, 1]"),
            (2, "tickets=[1]", "tickets=[1, 18446744073709551616]"),
            (3, "final_close_dsv=None", "final_close_dsv=" + view), (3, "bound_dsv=None", dsv),
            (3, "bound_dsv=None", "bound_dsv=None bound_dsv=None"),
            (3, "stencil=[none]", ""), (3, " depth=[", " duplicate=["),
            (3, action, "Clear/Store format=260 mip=0 slice=0"), (3, "Clear/Store", "Load/Store"),
            (3, "Clear/Store", "Unknown/Store"), (3, "plane=0", ""),
            (3, "color1=", "color8="), (3, "color1=", f"color1=[{color}] color1="),
        ]:
            with self.subTest(index=i, field=old, replacement=new):
                broken = full.copy()
                self.assertIn(old, broken[i])
                broken[i] = broken[i].replace(old, new)
                self.assertFalse(run(broken, depth=True)["passed"])

    def test_recording_lineage_with_multiple_contributors(self):
        a = rows(ticket=1)
        separate = rows(ticket=2)
        b = rows(OTHER, 3)
        # Each initial diagnostic captures the ticket list so far. The
        # close snapshot is shared by the first and third tickets only.
        for seq, index, old in [(a, 3, "1"), (b, 2, "3"), (b, 3, "3")]:
            seq[index] = seq[index].replace(f"tickets=[{old}]", "tickets=[1, 3]")
        full = a[:3] + separate[:3] + b[:3] + [a[3], separate[3], b[3]]
        full += a[4:] + separate[4:] + b[4:]
        result = run(full, (KEY, OTHER), depth=True)
        self.assertTrue(result["passed"], result)
        self.assertEqual(result["recipes"][KEY]["native_complete"], 2)
        self.assertEqual(result["recipes"][OTHER]["native_complete"], 1)
        self.assertEqual(result["attachment_recordings"],
                         dict(identified=2, admitted=2, metal_complete=2, draws=3, dispatches=0, icbs=0))
        # Same submission fields in distinct lists must not cause a merge.
        # Contributors on one list can supply different work counts.
        varied = full[:-3] + [s.replace("draws=1", "draws=7") for s in full[-3:]]
        result = run(varied, (KEY, OTHER), depth=True)
        self.assertTrue(result["passed"])
        self.assertEqual(result["attachment_recordings"]["draws"], 9)
        for old, new in [("queue=0x5", "queue=0x9"), ("cb=0xe", "cb=0x1"),
                         ("submit_frame=9", "submit_frame=10"), ("ordinal=0", "ordinal=1"),
                         ("buffers=3", "buffers=4")]:
            broken = full[:-3] + [s.replace(old, new) for s in full[-3:]]
            self.assertFalse(run(broken, (KEY, OTHER), depth=True)["passed"], old)
        # Same number of parts and aggregate count, different split.
        split = full.copy()
        split.insert(-1, split[-2].replace("part=0 buffers=3", "part=1 buffers=2"))
        split.insert(14, split[13].replace("part=0 buffers=3", "part=1 buffers=2"))
        self.assertTrue(run(split, (KEY, OTHER), depth=True)["passed"])
        split[-3] = split[-3].replace("buffers=3", "buffers=2")
        split[-2] = split[-2].replace("buffers=2", "buffers=3")
        self.assertFalse(run(split, (KEY, OTHER), depth=True)["passed"])
        for i, old, new in [
            (2, "[1]", "[1, 99]"), (8, "[1, 3]", "[1, 2, 3]"), (8, "[1, 3]", "[3, 1]"),
            (8, "[1, 3]", "[3]"), (9, "[1, 3]", "[1]"), (11, "[1, 3]", "[2, 3]"),
            (11, "pass_open=false", "pass_open=true"), (11, "frame=8 recorded", "frame=9 recorded"),
            (11, "[1, 3]", "[1, 3, 99]"), (9, "[1, 3]", "[1, 1, 3]"),
        ]:
            with self.subTest(index=i, old=old, new=new):
                broken = full.copy()
                self.assertIn(old, broken[i])
                broken[i] = broken[i].replace(old, new)
                self.assertFalse(run(broken, (KEY, OTHER), depth=True)["passed"])
        # Each of these supplies individually consistent tickets, but
        # closes or admits the recording at an impossible time.
        late = full.copy()
        late.insert(6, late.pop(9).replace("tickets=[1, 3]", "tickets=[1]"))
        early = full.copy()
        early[11], early[12] = early[12], early[11]
        for broken in (late, early):
            self.assertFalse(run(broken, (KEY, OTHER), depth=True)["passed"])

    def test_negative_feedback_and_identity_changes(self):
        for index, before, after in [
            (0, "prewarm=true", "prewarm=1"), (1, "ticket=1", "ticket=0"),
            (1, "record_frame=8", "record_frame=0"), (2, "ticket=1 frame=8", "ticket=1"),
            (1, "pso=1", "pso=1 pso=2"), (1, f"vs={VS}", "vs=abc"),
            (3, f"ps={PS}", f"ps={VS}"), (4, "feedback=true", "feedback=false"),
            (4, "record_frame=8", "record_frame=9"), (4, f"device={DEVICE}", f"device={KEY}"),
            (4, "queue=0x5", "queue=0x0"), (4, "draws=1", "draws=0"),
            (4, "draws=1", "draws=-1"), (4, "draws=1", f"draws={1 << 64}"),
            (5, "part=0", "part=1"), (5, "buffers=3", "buffers=0"), (5, "cb=0xe", "cb=0xf"),
            (5, "kind=graphics", "kind=compute"), (5, "icb_variant=false", "icb_variant=true"),
            (6, "metal_complete", "done"), (6, "success=true", "success=false"),
            (6, "success=true", "success=true success=false"), (6, "submit_frame=9", "submit_frame=8"),
            (6, "ps_producer=native-dxil", "ps_producer=msc"), (6, "vs_producer=native-dxil", ""),
            (6, "ordinal=0", "ordinal=01"), (6, "queue_kind=Direct", "queue_kind=Compute"),
            (6, f"recipe={KEY}", f"recipe={OTHER}"), (6, "pso=1", "pso=2"),
        ]:
            with self.subTest(index=index, field=before):
                chain = rows()
                self.assertIn(before, chain[index])
                chain[index] = chain[index].replace(before, after)
                report = run(chain)
                self.assertFalse(report["passed"])
                self.assertGreater(report["error_count"], 0)

    def test_no_mixed_producer_credit(self):
        other = [s.replace("vs_producer=native-dxil", "vs_producer=msc") for s in rows(ticket=2)]
        report = run(other)
        self.assertEqual(report["recipes"][KEY]["metal_complete"], 1)
        self.assertEqual(report["recipes"][KEY]["native_complete"], 0)
        self.assertFalse(run(rows() + other)["passed"])
        self.assertFalse(run(rows(producer="-"))["passed"])

    def test_duplicates_truncation_and_scope(self):
        chain = rows()
        for i in range(1, len(chain)):
            self.assertFalse(run(chain[:i] + chain[i+1:], depth=True)["passed"], i)
            self.assertFalse(run(chain[:i] + [chain[i]] + chain[i:])["passed"], i)
        self.assertFalse(run(chain + chain)["passed"])
        self.assertFalse(run([LABEL + "enabled keys=" + OTHER] + chain)["passed"])
        self.assertFalse(run(chain + [LABEL + "enabled keys=" + KEY])["passed"])
        self.assertFalse(run(chain + ["irrelevant " + chain[0]])["passed"])
        self.assertFalse(run(chain + rows(OTHER, 2))["passed"])
        with self.assertRaises(ValueError):
            run(["x" * (trace.LIMIT + 1)])
        for text in ("", "a" * 31, KEY + ",", KEY + "," + KEY.upper(), "g" * 32):
            with self.assertRaises(ValueError):
                trace.selection(text)

    def test_only_the_selected_primary_matches(self):
        report = dict(schema_version=1, namespace="example", unique_recipes=1, manifest_records=2,
                      pipeline_requests=2, unique_pipelines=2,
                      recipes=[dict(recipe=KEY, kind="graphics",
                                    pipelines=[dict(kind="render", key=DEVICE), dict(kind="render", key=OTHER)])])
        data = binary(rows())
        for indexed in (False, True):
            if indexed:
                report["device_index"] = dict(missing_unique=0)
                for item in report["recipes"][0]["pipelines"]:
                    item["indexed"] = True
            raw = json.dumps(report).encode()
            plan = trace.plan_for(raw, [KEY])
            result = trace.audit(io.BytesIO(data), [KEY], plan=plan)
            self.assertTrue(result["passed"])
            self.assertEqual(result["plan"]["sha256"], hashlib.sha256(raw).hexdigest())
            mismatched = data.replace(DEVICE.encode(), OTHER.encode())
            result = trace.audit(io.BytesIO(mismatched), [KEY], plan=plan)
            self.assertFalse(result["passed"])
            self.assertEqual(result["recipes"][KEY]["different_primary"], 1)
            self.assertEqual(result["recipes"][KEY]["native_by_device"], {OTHER: 1})
            with self.assertRaises(ValueError):
                trace.plan_for(raw, [OTHER])
        for old, new in [
            ('"schema_version": 1', '"schema_version": true'),
            ('"unique_recipes": 1', '"unique_recipes": true'), ('"manifest_records": 2', '"manifest_records": 0'),
            ('"pipeline_requests": 2', '"pipeline_requests": 1'), ('"unique_pipelines": 2', '"unique_pipelines": 1'),
            ('"indexed": true', '"indexed": 1'), ('"indexed": true', '"indexed": false'),
            ('"missing_unique": 0', '"missing_unique": 1'), ('"namespace":', '"namespace": "old", "namespace":'),
            ('"kind": "render"', '"kind": "compute"'), (DEVICE, "short"),
        ]:
            with self.subTest(field=old), self.assertRaises(ValueError):
                trace.plan_for(raw.replace(old.encode(), new.encode()), [KEY])
        report["recipes"] *= 2
        report["unique_recipes"] = 2
        report["pipeline_requests"] = 4
        with self.assertRaises(ValueError):
            trace.plan_for(json.dumps(report).encode(), [KEY])

    def test_optimized_cli_preserves_exit_codes(self):
        with tempfile.TemporaryDirectory() as home:
            file = Path(home) / "trace.log"
            command = [sys.executable, "-B", "-O", trace.__file__, str(file), "--require-attachments"]
            for lines, keys, status in [(rows(), KEY, 0), (rows()[:1], KEY, 1), (rows(), "bad", 2)]:
                file.write_bytes(binary(lines))
                result = subprocess.run(command + ["--keys", keys], capture_output=True)
                self.assertEqual(result.returncode, status, result.stderr)
                if status != 2:
                    self.assertEqual(json.loads(result.stdout)["passed"], status == 0)


if __name__ == "__main__":
    unittest.main()
