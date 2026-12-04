"""Artificial unit vectors only. No hardware observations or usable approvals.

The CLI tests replace the Rust bridge and intercept publication. Temporary
files exercise parsing and hash checks. Never use this harness to collect data.
"""

from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import decision
import frames
import promote
import proof

CS, GFX, ICB = "b" * 32, "a" * 32, "c" * 32
RAY = "d" * 31 + "1"
COMPILER = "pf2-mixed-" + "1" * 32
CANDIDATE = "pf2-mixed-" + "2" * 32
REFERENCE = "ir-test-only"
MANIFEST = "3" * 32
TRIAL = (f"port-shader-selection-v1\ncompiler {COMPILER}\nnative {GFX}\nnative {CS}\n").encode()
STAGES = {
    "A": {"cs": "4" * 32, "vs": "5" * 32, "ps": "6" * 32},
    "B": {"cs": "7" * 32, "vs": "8" * 32, "ps": "9" * 32},
}
DEVICE = {"A": {CS: "d" * 32, GFX: "e" * 32}, "B": {CS: "f" * 32, GFX: "0" * 32}}


def encoded(value):
    return json.dumps(value, separators=(",", ":")).encode()


def contributor(arm, key):
    compute = key == CS
    stages = ("cs",) if compute else ("vs", "ps")
    variant = dict(
        sched_salt="0" * 32,
        threadgroup=[1, 1, 1] if compute else [0, 0, 0],
        icb_enabled=False,
        lazy_icb=not compute,
        tbuf_spec_gen=0,
        tbuf_has_read=False,
        tbuf_has_write=False,
        tbuf_read_volatile=False,
        tbuf_write_volatile=False,
        tbuf_read_mask="0x0",
        tbuf_write_mask="0x0",
        pin_tg=False,
        immut_opt=True,
        pso_opt_v2=False,
        null_ps_elided=False,
    )
    k = dict(
        portable_recipe_key=CS if compute else ICB,
        device_key=DEVICE[arm][key],
        pso_kind="compute" if compute else "graphics",
        variant=variant,
        stages={stage: STAGES[arm][stage] for stage in stages},
        stage_producers={stage: "msc" if arm == "A" else "native-dxil" for stage in stages},
    )
    work = {
        f"{s}_{op}_per_frame": n
        for s in ("exclusive", "total")
        for op, n in (("draws", int(not compute)), ("dispatches", int(compute)), ("icb", 0))
    }
    return dict(
        contrib_id=1 if compute else 2,
        key=k,
        exclusive_dur_ms=1.5 if arm == "A" else 1.1,
        exclusive_excl_ms=1 if arm == "A" else 0.8,
        mixed_encoder_dur_ms=10,
        **work,
    )


def breakdown(index, arm):
    start = (index + 1) * 2_000_000_000
    step = 16_000_000
    metrics = dict(gpu_busy_ms=10 if arm == "A" else 9.6, dt_ms=16, cs_encode_ms=3)
    samples = [
        dict(
            frame=i + 2,
            sync=0,
            captured=False,
            elapsed_ms=(i + 1) * step / 1e6,
            host_start_ts_ns=start + i * step,
            host_end_ts_ns=start + (i + 1) * step,
            **metrics,
        )
        for i in range(100)
    ]
    dist = {k: dict.fromkeys(("min", "max", *frames.STATS), v) for k, v in metrics.items()}
    return dict(
        schema_version=1,
        clock_domain="mach_absolute_time_ns",
        clock_origin_ns=start,
        target=dict(exe="unit-test-only", game_dir="", manifest=""),
        window=dict(
            first_frame=2,
            last_frame=101,
            frame_count=100,
            requested_start=2,
            requested_end_exclusive=102,
            wall_ms_total=1600,
            fps=62.5,
        ),
        limiter=dict(primary="unit-test-only"),
        present_pacing=dict(captured_frames=0, **dist),
        frames=samples,
        cpu_profile=None,
        pipeline_lifecycle=None,
        correlated_frames=[],
        gpu_passes=dict(
            frames=100,
            timing_resolution="encoder_boundary",
            bad=0,
            overflow=0,
            no_slice=0,
            busy_ms=10,
            mixed_encoder_dur_ms=10,
            by_contributor=[contributor(arm, key) for key in (CS, GFX)],
        ),
    )


def envelope(doc):
    return dict(schema_version=1, command="frame-report", ok=True, exit_code=0, error=None, data=doc)


class StudyTests(unittest.TestCase):
    def save(self, filename, data):
        file = self.root / filename
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(data)
        return {"path": filename, "sha256": proof.sha(data)}

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.save("trial", TRIAL)
        target = dict.fromkeys(
            "engine exe gpu gpu_family os_build boot toolchain presentation_cap power thermal".split(),
            "unit-test-only",
        )
        target.update(
            api="d3d12",
            resolution=[1, 1],
            sync=0,
            game_sha256="1" * 64,
            runner_sha256="2" * 64,
            settings_sha256="3" * 64,
        )
        build = dict(
            deployment="macos-27.0",
            compiler=COMPILER,
            reference=REFERENCE,
            candidate=CANDIDATE,
            selection_sha256=proof.sha(TRIAL),
        )
        self.plan = dict(
            schema="port-shader-study-v1",
            target=target,
            build=build,
            manifest=MANIFEST,
            recipes=[CS, GFX],
            scenes={},
        )
        review = dict(
            by="unit-test-only",
            notes=self.save("notes", b"artificial test"),
            held_out_untouched=True,
            only_group_changed=True,
            complete_readbacks=True,
            direct_queue_and_encode_cover_work=True,
            all_runs_reported=True,
        )
        # Exercise the hardware-only branch under mocks. No selection can escape.
        self.evidence = dict(
            schema="port-shader-evidence-v1",
            source="hardware",
            review=review,
            preparation={},
            entries={},
            scenes={},
        )
        index = 0
        common = {}
        self.producers = {}
        for arm in ("A", "B"):
            ns = REFERENCE if arm == "A" else CANDIDATE
            common[arm] = dict(
                target=target,
                namespace=ns,
                log=self.save("log", b"artificial test"),
                selection_sha256=None if arm == "A" else proof.sha(TRIAL),
            )
            self.evidence["preparation"][arm] = dict(
                **common[arm], package_bytes=1, cold_ms=1, first_use_stall_ms=0
            )
            for stage, key in STAGES[arm].items():
                self.producers[key] = (
                    stage,
                    "msc" if arm == "A" else "native-dxil",
                    "1,1,1" if stage == "cs" else "-",
                )
                ref = self.save(f"{arm}/{ns}/{key[:2]}/{key}.aw2s", b"mock bridge input " + key.encode())
                self.evidence["entries"][key] = ref["sha256"]
        for scene in ("target", "held_out"):
            route = self.save(scene + "/route", scene.encode())
            spec = dict(role=scene, route=route, first=2, frames=100, aa_pairs=10, ab_pairs=10, cases={})
            records = dict(pairs=[], replays={})
            self.plan["scenes"][scene] = spec
            self.evidence["scenes"][scene] = records
            run = {
                arm: dict(
                    **common[arm], route_sha256=route["sha256"], validation_errors=0, skipped=0, fallbacks=0
                )
                for arm in common
            }
            for key in (CS, GFX):
                given = self.save(scene + "/" + key, (scene + key).encode())
                answers = {"result": b"answer", "guard": b"sentinel"}
                spec["cases"][key] = dict(
                    recipe=key,
                    input=given,
                    outputs={k: dict(bytes=len(v), sha256=proof.sha(v)) for k, v in answers.items()},
                )
                records["replays"][key] = {}
                for arm in common:
                    outputs = {k: self.save(f"{scene}/{key}-{arm}-{k}", v) for k, v in answers.items()}
                    records["replays"][key][arm] = dict(
                        **run[arm],
                        validation=True,
                        device_key=DEVICE[arm][key],
                        input_sha256=given["sha256"],
                        outputs=outputs,
                    )
            for order in ["AA"] * 10 + ["AB", "BA"] * 5:
                pair = []
                for arm in order:
                    doc = breakdown(index, arm)
                    report = self.save(f"report{index}", encoded(envelope(doc) if index % 2 else doc))
                    pair.append(
                        dict(
                            **run[arm],
                            validation=False,
                            prewarmed=True,
                            verbose=False,
                            shader_compiles=0,
                            peak_bytes=1,
                            report=report,
                        )
                    )
                    index += 1
                records["pairs"].append(pair)
        self.pairs = self.evidence["scenes"]["target"]["pairs"]
        self.replays = self.evidence["scenes"]["target"]["replays"]
        self.selected = CANDIDATE

    def mock_bridge(self, command, *args, trial=None, stdin=""):
        if command == "compiler":
            return [f"macos-27.0 {self.selected if trial else COMPILER} {REFERENCE}"]
        if command == "inventory":
            return [
                f"manifest {MANIFEST} 3 4",
                f"recipe {CS} {CS} compute {CS} cs={CS}",
                f"excluded {RAY} raytracing",
                f"recipe {ICB} {GFX} graphics {GFX} vs={CS} ps={GFX}",
            ]
        self.assertEqual(command, "entries")
        return [f"{key} " + " ".join(self.producers[key]) for key in stdin.splitlines()]

    def check(self, refusal=None, *, write=True, pin=True, plan_hash=None):
        expected = self.save("plan", encoded(self.plan))["sha256"]
        self.evidence["plan_sha256"] = expected
        self.save("evidence", encoded(self.evidence))
        args = [
            "evaluate",
            self.root / "plan",
            self.root / "evidence",
            "--pso-manifest",
            self.root,
            "--trial",
            self.root / "trial",
            "--cache-a",
            self.root / "A",
            "--cache-b",
            self.root / "B",
        ]
        out = self.root / "approved"
        if write:
            args += ["--selection", out]
        if pin:
            args += ["--expect-plan-sha256", plan_hash or expected]
        log = io.StringIO()
        with patch.object(proof, "bridge", self.mock_bridge), patch.object(promote, "publish") as publish:
            with redirect_stdout(log), redirect_stderr(log):
                status = promote.main(list(map(str, args)))
            text = log.getvalue()
            if refusal:
                self.assertEqual(status, 1, text)
                self.assertIn(refusal, text)
                publish.assert_not_called()
            else:
                self.assertEqual(status, 0, text)
                self.assertIn("PASS for the entire group", text)
                self.assertIn("held_out", text)
                if write:
                    publish.assert_called_once_with(out, TRIAL)
                else:
                    publish.assert_not_called()
        return text

    def edit(self, run, update):
        file = run["report"]["path"]
        doc = json.loads((self.root / file).read_bytes())
        update(doc.get("data", doc))
        run["report"] = self.save(file, encoded(doc))

    def test_group_round_trip_normalizes_icb_sorts_and_keeps_both(self):
        self.assertIn('Outside selection scope {"raytracing":1}', self.check())
        self.check(write=False, pin=False)

    def test_ray_state_is_accounted_for_but_never_selected(self):
        with patch.object(proof, "bridge", self.mock_bridge):
            manifest = proof.inventory(self.root)
        self.assertEqual(manifest["excluded"], {RAY: "raytracing"})
        self.assertNotIn(RAY, manifest["aliases"])
        self.plan["recipes"].append(RAY)
        self.save("trial", proof.selection(COMPILER, self.plan["recipes"]))
        self.check(f"raytracing recipe {RAY} is outside measured selection")

    def test_inspect_distinguishes_excluded_state_from_unmatched_work(self):
        doc = breakdown(0, "A")
        rows = doc["gpu_passes"]["by_contributor"]
        rows[1]["exclusive_excl_ms"] = 0
        rows.extend({"key": {"portable_recipe_key": key}} for key in (RAY, None))
        self.save("mixed", encoded(doc))
        log = io.StringIO()
        args = ["inspect", str(self.root / "mixed"), "--pso-manifest", str(self.root)]
        with patch.object(proof, "bridge", self.mock_bridge), redirect_stdout(log):
            self.assertEqual(promote.main(args), 0)
        rows = json.loads(log.getvalue())["contributors"]
        self.assertEqual(
            [(r["policy_key"], r["excluded_kind"]) for r in rows],
            [(CS, None), (GFX, None), (None, "raytracing"), (None, None)],
        )
        self.assertIsNone(rows[0]["attribution_error"])
        self.assertIn("non-overlap", rows[1]["attribution_error"])
        self.assertEqual(rows[2]["attribution_error"], "excluded raytracing")
        self.assertEqual(rows[3]["attribution_error"], "no matching recipe")

    def test_reject_incomplete_inventory_and_excluded_key_collisions(self):
        rows = self.mock_bridge("inventory")
        with patch.object(proof, "bridge", return_value=rows[:-1]):
            with self.assertRaisesRegex(proof.Refusal, "incomplete recipe inventory"):
                proof.inventory(self.root)
        rows[2] = f"excluded {GFX} raytracing"
        with patch.object(proof, "bridge", return_value=rows):
            with self.assertRaisesRegex(proof.Refusal, "excluded recipe aliases"):
                proof.inventory(self.root)

    def test_preflight_pins_plan_without_reading_results_or_publishing(self):
        pin = self.save("plan", encoded(self.plan))["sha256"]
        args = ["check-plan", self.root / "plan", "--pso-manifest", self.root, "--trial", self.root / "trial"]
        log = io.StringIO()
        with patch.object(proof, "bridge", self.mock_bridge), patch.object(promote, "publish") as publish:
            with redirect_stdout(log), redirect_stderr(log):
                self.assertEqual(promote.main(list(map(str, args))), 0)
                (self.root / "held_out/route").write_bytes(b"changed route")
                self.assertEqual(promote.main(list(map(str, args))), 1)
            publish.assert_not_called()
        self.assertIn(pin, log.getvalue())
        self.assertIn("No measurements reviewed", log.getvalue())
        self.assertIn("SHA-256 mismatch", log.getvalue())

    def test_explicit_pinned_target_and_hardware_review(self):
        self.check("requires --expect", pin=False)
        self.check("wrong expected plan", plan_hash="e" * 64)
        self.evidence["source"] = "fixture"
        self.check("only real hardware")
        self.evidence["source"] = "hardware"
        self.evidence["review"]["only_group_changed"] = False
        self.check("only_group_changed")

    def test_no_partial_union_or_unfiltered_promotion(self):
        self.selected = COMPILER
        self.check("selection did not change")
        self.selected = CANDIDATE
        self.plan["recipes"].remove(GFX)
        self.check("exact canonical selection")
        self.plan["recipes"] = [CS, CS]
        self.check("duplicate policy key")

    def test_reject_unknown_policy_key_and_stale_identity(self):
        self.plan["manifest"] = "0" * 32
        self.check("manifest digest mismatch")
        self.plan["manifest"] = MANIFEST
        self.plan["build"]["candidate"] = COMPILER
        self.check("namespace mismatch")
        self.plan["build"]["candidate"] = CANDIDATE
        self.plan["recipes"] = [CS, ICB]
        self.save("trial", proof.selection(COMPILER, [CS, ICB]))
        self.plan["build"]["selection_sha256"] = proof.digest(self.root / "trial")
        self.check("non-normalized")

    def test_missing_holdout_or_reused_route(self):
        spec = self.plan["scenes"]["held_out"]
        spec["role"] = "guard"
        self.check("held-out route")
        spec["role"] = "held_out"
        spec["route"] = self.plan["scenes"]["target"]["route"]
        self.check("duplicate input route")
        del self.evidence["scenes"]["held_out"]
        del self.plan["scenes"]["held_out"]
        self.check("held-out route")

    def test_inadequate_pairs_or_skipped_control(self):
        spec = self.plan["scenes"]["target"]
        for key in ("aa_pairs", "ab_pairs"):
            spec[key] = 9
            self.check(f"{key} must be an integer >= 10")
            spec[key] = 10
        self.pairs.pop()
        self.check("pair count differs")

    def test_unchanged_first_and_alternation_from_actual_runs(self):
        self.pairs[0][1] = self.pairs[10][1]
        self.check("A/A must come first")

    def test_alternation_and_clock_order(self):
        self.pairs[11].reverse()
        self.check("out-of-order")
        self.pairs[11] = self.pairs[12]
        self.check("alternating AB")

    def test_duplicate_wrapped_capture_cannot_count_twice(self):
        raw = (self.root / "report0").read_bytes()
        self.pairs[0][1]["report"] = self.save("other", encoded(envelope(json.loads(raw))))
        self.check("reused")

    def test_overlapping_warmup_and_false_clock_origin(self):
        run = self.pairs[0][1]
        self.edit(run, lambda d: d.update(clock_origin_ns=3_500_000_000))
        self.check("elapsed_ms disagrees")

        def extend_warmup(doc):
            for sample in doc["frames"]:
                sample["elapsed_ms"] += 500

        self.edit(run, extend_warmup)
        self.check("overlapping")

    def test_target_scene_and_policy_must_match_every_run(self):
        run = self.pairs[0][0]
        for key, value, reason in [
            ("target", dict(run["target"], os_build="different"), "planned target"),
            ("route_sha256", "1" * 64, "scene input route"),
            ("selection_sha256", proof.sha(TRIAL), "wrong tested selection"),
            ("namespace", COMPILER, "unexpected compiler namespace"),
            ("shader_compiles", 1, "shader_compiles"),
            ("prewarmed", False, "prewarming"),
            ("validation", True, "validation mode"),
            ("verbose", True, "quiet"),
        ]:
            with self.subTest(key):
                self.pairs[0][0] = dict(run, **{key: value})
                self.check(reason)

    def test_missing_changed_or_reused_outputs(self):
        a, b = (self.replays[CS][arm]["outputs"] for arm in ("A", "B"))
        del b["guard"]
        self.check("missing ['guard']")
        b["guard"] = a["guard"]
        self.check("readback file reused")
        b["guard"] = self.save("changed", b"mismatch")
        self.check("readback differs")
        b["guard"] = self.save("changed", b"sentinel")
        (self.root / "changed").unlink()
        self.check("missing regular file")

    def test_empty_or_incomplete_expected_coverage(self):
        self.plan["scenes"]["target"]["cases"][CS]["outputs"] = {}
        self.check("empty expected output")
        del self.plan["scenes"]["target"]["cases"][CS]
        self.check("planned replay coverage")

    def test_replay_requires_matching_validated_execution(self):
        original = self.replays[CS]["B"]
        for key, value, reason in [
            ("input_sha256", "0" * 64, "wrong restored input"),
            ("device_key", DEVICE["A"][CS], "wrong replay device"),
            ("validation", False, "validation mode"),
            ("validation_errors", 1, "validation_errors"),
            ("skipped", 1, "skipped"),
            ("fallbacks", 1, "fallbacks"),
        ]:
            with self.subTest(key):
                self.replays[CS]["B"] = dict(original, **{key: value})
                self.check(reason)

    def test_unproven_producer_and_unequal_artifact(self):
        key = STAGES["B"]["ps"]
        self.producers[key] = ("ps", "msc", "-")
        self.check("has producer msc")
        self.producers[key] = ("vs", "native-dxil", "-")
        self.check("incorrect stage")
        self.evidence["entries"][key] = "1" * 64
        self.check("saved shader changed")

    def test_historical_profiles_still_use_the_decoded_library(self):
        def omit(doc):
            for row in doc["gpu_passes"]["by_contributor"]:
                row["key"].pop("stage_producers", None)

        for scene in self.evidence["scenes"].values():
            for pair in scene["pairs"]:
                for run in pair:
                    self.edit(run, omit)
        self.check()
        self.producers[STAGES["B"]["ps"]] = ("ps", "msc", "-")
        self.check("has producer msc")

    def test_reported_producer_must_match_the_decoded_library(self):
        # Both native producers qualify in principle. The artifact still has to agree.
        self.producers[STAGES["B"]["cs"]] = ("cs", "native-dxbc", "1,1,1")
        self.check("frame producer disagrees")

    def test_compute_receipt_requires_matching_reflection(self):
        self.producers[STAGES["A"]["cs"]] = ("cs", "msc", "2,1,1")
        self.check("reflected threadgroup differs")

    def test_changed_work_and_device_variant(self):
        run = self.pairs[0][1]

        def change(doc):
            doc["gpu_passes"]["by_contributor"][0]["total_dispatches_per_frame"] = 2

        self.edit(run, change)
        self.check("counts changed")
        self.edit(run, lambda d: d["gpu_passes"]["by_contributor"][0]["key"]["variant"].update(lazy_icb=True))
        self.check("device variant changed")
        self.edit(run, lambda d: d["gpu_passes"]["by_contributor"][0]["key"].update(device_key=GFX))
        self.check("device or linked stage")

    def test_missing_held_out_records_and_cross_scene_clock_reuse(self):
        held = self.evidence["scenes"].pop("held_out")
        self.check("missing ['held_out']")
        self.evidence["scenes"]["held_out"] = held
        held["pairs"][0][0]["report"] = self.pairs[0][0]["report"]
        self.check("reused report clocks across scenes")

    def test_contradictory_sampled_work_or_queue(self):
        run = self.pairs[0][0]
        sample = {"contrib_id": 1, "key": contributor("A", CS)["key"]}
        submit = {"queue": 1, "encoders": [{"contributors": [sample]}]}

        def include(doc):
            doc["correlated_frames"] = [{"gpu_submits": [submit]}]

        self.edit(run, include)
        self.check("outside the metered Direct queue")
        submit["queue"] = 0
        # A second creation can share the device key but fall outside the
        # ranked rollup. Its missing time makes the group incomplete.
        sample["contrib_id"] = 3
        self.edit(run, include)
        self.check("additional contributor")
        sample["contrib_id"] = 1
        sample["key"]["device_key"] = GFX
        self.edit(run, include)
        self.check("inconsistent variant")

    def test_local_id_cannot_hide_another_recipe_or_conflicting_build(self):
        run = self.pairs[0][0]

        def change(doc):
            k = deepcopy(doc["gpu_passes"]["by_contributor"][0]["key"])
            k["portable_recipe_key"] = RAY
            doc["correlated_frames"] = [
                dict(gpu_submits=[], pipeline_events=[dict(contrib_id=1, contributor=k)])
            ]

        self.edit(run, change)
        self.check("inconsistent variant")
        self.edit(run, lambda d: d.update(correlated_frames=[]))
        self.edit(run, lambda d: d["gpu_passes"]["by_contributor"][0].update(contrib_id=2))
        self.check("share a contributor ID")

    def test_factory_join_cannot_override_scene_manifest_stages_or_window(self):
        run = self.pairs[0][0]

        def include(doc):
            rows = []
            for rollup in doc["gpu_passes"]["by_contributor"]:
                k = rollup["key"]
                compute = k["pso_kind"] == "compute"
                original = dict(
                    kind="compute" if compute else "graphics_icb",
                    root_signature_hash=CS if compute else GFX,
                    stage_hashes={"cs": CS} if compute else {"vs": CS, "ps": GFX},
                )
                rows.append(
                    dict(
                        rollup,
                        **k,
                        original=original,
                        scene="target",
                        frame=None,
                        match_status="matched",
                        device_key_known=True,
                        timing_source="by_contributor",
                        rollup_problem=None,
                        compiled_stages=k["stages"],
                        contributor_ids=[rollup["contrib_id"]],
                        rollup_contributor_ids=[rollup["contrib_id"]],
                        dispatches_per_frame=rollup["total_dispatches_per_frame"],
                        conflicting_keys=[],
                    )
                )
            doc["pso_join"] = dict(
                schema_version=1,
                scene="target",
                scope="window",
                frame=None,
                target=doc["target"],
                window=doc["window"],
                limiter=doc["limiter"],
                timing_resolution="encoder_boundary",
                manifest=dict(content_digest=MANIFEST, unique_recipes=3, verified_blobs=4, ambiguous_keys=[]),
                rows=rows,
            )

        self.edit(run, include)
        self.check(write=False)
        for change, reason in [
            (lambda j: j.update(scene="held_out"), "joined scene differs"),
            (lambda j: j["manifest"].update(content_digest="0" * 32), "joined manifest differs"),
            (lambda j: j["manifest"].update(verified_blobs=0), "joined manifest counts"),
            (lambda j: j["window"].update(frame_count=1), "joined window disagrees"),
            (lambda j: j["rows"][0]["compiled_stages"].update(cs=GFX), "joined identity disagrees"),
            (lambda j: j["rows"][0].update(stage_producers={"cs": "unknown"}), "joined identity disagrees"),
            (lambda j: j["rows"][0]["original"].update(root_signature_hash=GFX), "joined identity disagrees"),
            (lambda j: j["rows"][0]["original"].update(kind="raytracing"), "joined identity disagrees"),
            (lambda j: j["rows"][0].update(rollup_contributor_ids=[5]), "joined identity disagrees"),
            (lambda j: j["rows"][0].update(dispatches_per_frame=9), "disagrees with rollup"),
            (lambda j: j["rows"][0].update(exclusive_excl_ms=0), "disagrees with rollup"),
            (lambda j: j["rows"][0].update(timing_source="partial_window"), "full-window contributor"),
            (
                lambda j: j["rows"][0].update(conflicting_keys=[dict(portable_recipe_key=CS.upper())]),
                "conflicting contributor",
            ),
            (
                lambda j: j["rows"][0].update(conflicting_keys=[dict(portable_recipe_key=RAY)]),
                "conflicting contributor definitions on selected row",
            ),
            (lambda j: j["rows"].pop(), "missing from join"),
        ]:
            with self.subTest(reason):
                self.edit(run, include)
                self.edit(run, lambda doc: change(doc["pso_join"]))
                self.check(reason)

    def test_same_device_for_different_arms_is_ambiguous(self):
        run = self.pairs[10][1]
        self.edit(
            run, lambda d: d["gpu_passes"]["by_contributor"][0]["key"].update(device_key=DEVICE["A"][CS])
        )
        self.check("device key reused")

    def test_held_out_cpu_regression_blocks_publication(self):
        def slower(doc):
            for f in doc["frames"]:
                f["cs_encode_ms"] = 4
            doc["present_pacing"]["cs_encode_ms"] = dict.fromkeys(("min", "max", *frames.STATS), 4)

        for pair in self.evidence["scenes"]["held_out"]["pairs"][10:]:
            self.edit(next(r for r in pair if r["namespace"] == CANDIDATE), slower)
        self.check("held_out encode.mean: repeatable regression")

    def test_tamper_and_stale_destination(self):
        (self.root / "report0").write_bytes(b"{}")
        self.check("report SHA-256 mismatch")
        (self.root / "approved").write_bytes(b"old")
        self.check("destination already exists")
        self.assertEqual((self.root / "approved").read_bytes(), b"old")


class StatisticsTests(unittest.TestCase):
    def test_sign_interval_and_ties(self):
        self.assertEqual(decision.interval(range(10)), decision.Interval(4.5, 1, 8))
        self.assertEqual(decision.interval([0] * 20), decision.Interval(0, 0, 0))
        with self.assertRaises(proof.Refusal):
            decision.interval(range(9))

    def assess(self, aa=None, ab=None, metric="gpu.mean", base=10, role="target"):
        # Every element represents a pair, independent of the number of frames.
        def arm():
            return {f"{m}.{q}": base for m in frames.PACING for q in frames.STATS} | dict(
                group_ms=2, fps=60, peak_bytes=1, encoder_busy_ms=10, mixed_ms=5
            )

        def pairs(changes, control):
            rows = []
            for i, change in enumerate(changes):
                a = arm()
                b = a.copy() if control else dict(a, **{"gpu.mean": base - 0.4, "group_ms": 1.6})
                b[metric] = a[metric] - change
                rows.append(("AA" if control else ("AB", "BA")[i % 2], a, b))
            return rows

        with redirect_stdout(io.StringIO()):
            return decision.assess("test", role, pairs(aa or [0] * 10, True), pairs(ab or [0.4] * 10, False))

    def test_either_frame_threshold_and_no_pass_only_approval(self):
        self.assertFalse(self.assess(ab=[0.25] * 10, base=20))
        self.assertFalse(self.assess(ab=[0.2] * 10))
        self.assertTrue(self.assess(ab=[0.19] * 10))
        self.assertTrue(self.assess(ab=[0] * 10))
        self.assertTrue(self.assess(metric="group_ms", ab=[0.1] * 10))

    def test_control_noise_drift_and_paired_uncertainty(self):
        self.assertIn("A/A noise", str(self.assess(aa=[-0.5, 0.5] * 5)))
        self.assertIn("drift", str(self.assess(aa=[0.01] * 10)))
        self.assertIn("GPU frame saving", str(self.assess(ab=[0, 0] + [0.4] * 8)))
        self.assertIn("GPU frame saving", str(self.assess(aa=[-0.15, 0.15] * 5, ab=[0.1, 0.1] + [0.4] * 8)))

    def test_all_scene_regressions_and_ambiguous_tails(self):
        for metric in ("dt.p95", "dt.p99", "gpu.mean", "gpu.p99", "encode.mean", "encode.p95"):
            with self.subTest(metric):
                self.assertIn(
                    "repeatable regression", str(self.assess(role="held_out", metric=metric, ab=[-0.21] * 10))
                )
                self.assertFalse(self.assess(role="held_out", metric=metric, ab=[-0.2] * 10))
        self.assertIn("cannot rule out", str(self.assess(metric="dt.p99", ab=[-0.3, 0] * 5)))


class InputTests(unittest.TestCase):
    def test_strict_json_and_keys(self):
        for raw in (b'{"a":1,"a":2}', b'{"a":NaN}', b'{"a":1e999}', b'{"a":-Infinity}'):
            with self.assertRaises(proof.Refusal):
                proof.parse(raw)
        for key in (CS.upper(), "abc", CS + "\n", None):
            with self.assertRaises(proof.Refusal):
                proof.selection(COMPILER, [key])

    def test_bad_envelope_window_percentile_and_split_timing(self):
        doc = breakdown(0, "A")
        self.assertEqual(frames.summarize(doc), frames.summarize(envelope(doc)))
        with self.assertRaises(proof.Refusal):
            frames.summarize(dict(envelope(doc), ok=False))
        doc["gpu_passes"]["timing_resolution"] = "per_operation_split"
        doc["pipeline_lifecycle"] = dict(
            compiled_count=1, critical_compiled=1, worker_compiled=0, dropped_overflow=0
        )
        blockers = str(frames.summarize(doc)["blockers"])
        self.assertIn("scheduling", blockers)
        self.assertIn("compiled_count", blockers)
        doc["present_pacing"]["dt_ms"]["p99"] += 1
        with self.assertRaisesRegex(proof.Refusal, "p99 disagrees"):
            frames.summarize(doc)
        doc["frames"].pop()
        with self.assertRaisesRegex(proof.Refusal, "truncated"):
            frames.summarize(doc)

    def test_zero_meter_is_inspectable_but_cannot_qualify(self):
        doc = breakdown(0, "A")
        for f in doc["frames"]:
            f["cs_encode_ms"] = 0
        doc["present_pacing"]["cs_encode_ms"] = dict.fromkeys(doc["present_pacing"]["cs_encode_ms"], 0)
        self.assertIn("zero cs_encode_ms", str(frames.summarize(doc)["blockers"]))

    def test_no_credit_for_mixed_bounds_missing_rows_or_ambiguous_variants(self):
        manifest = {"aliases": {CS: CS}, "recipes": {CS: {"kind": "compute", "inputs": {"cs": CS}}}}
        report = frames.summarize(breakdown(0, "A"))
        row = report["contributors"][0]
        self.assertEqual(frames.attribute(report, manifest, [CS])[CS]["solo_ms"], 1)
        report["contributors"].append(deepcopy(row))
        with self.assertRaisesRegex(proof.Refusal, "multiple"):
            frames.attribute(report, manifest, [CS])
        report["contributors"].pop()
        row["exclusive_excl_ms"] = 0
        with self.assertRaisesRegex(proof.Refusal, "non-overlap"):
            frames.attribute(report, manifest, [CS])
        row["key"]["portable_recipe_key"] = None
        with self.assertRaisesRegex(proof.Refusal, "missing selected"):
            frames.attribute(report, manifest, [CS])

    def test_impossible_rollup_totals_and_rounding(self):
        manifest = {
            "aliases": {CS: CS, ICB: GFX},
            "recipes": {
                CS: {"kind": "compute", "inputs": {"cs": CS}},
                GFX: {"kind": "graphics", "inputs": {"vs": CS, "ps": GFX}},
            },
        }
        report = frames.summarize(breakdown(0, "A"))
        report["metrics"]["encoder_busy_ms"] = 1.9999
        frames.attribute(report, manifest, [CS, GFX])
        report["metrics"]["encoder_busy_ms"] = 1.8
        with self.assertRaisesRegex(proof.Refusal, "encoder busy"):
            frames.attribute(report, manifest, [CS, GFX])
        report["metrics"]["mixed_ms"] = 9
        with self.assertRaisesRegex(proof.Refusal, "mixed bound"):
            frames.attribute(report, manifest, [CS])

    def test_publication_is_complete_and_never_overwrites(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / "new"
            promote.publish(file, b"atomic write test")
            with self.assertRaises(FileExistsError):
                promote.publish(file, b"other")
            self.assertEqual(file.read_bytes(), b"atomic write test")
            self.assertEqual(list(Path(tmp).iterdir()), [file])


if __name__ == "__main__":
    unittest.main()
