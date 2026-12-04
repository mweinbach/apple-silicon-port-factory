#!/usr/bin/env python3
"""Review one measured Direct3D recipe group. See README.md for the v1 protocol."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
from statistics import median
import sys
import tempfile

from decision import assess
from frames import attribute, check_samples, summarize, unwrap
from proof import (
    Refusal,
    canonical,
    checked,
    compilers,
    digest,
    fields,
    hex_id,
    integer,
    inventory,
    items,
    name,
    number,
    obj,
    parse,
    require,
    selection,
    sha,
    verify_entries,
    where,
    zero,
)


def validate_target(target):
    labels = "engine exe gpu gpu_family os_build boot toolchain presentation_cap power thermal"
    hashes = "game_sha256 runner_sha256 settings_sha256"
    fields(target, f"api {labels} {hashes} resolution sync")
    require(target["api"] in ("d3d11", "d3d12"), "only Direct3D 11/12 recipes are selectable")
    for key in labels.split():
        name(target[key], key)
    for key in hashes.split():
        hex_id(target[key], 64)
    require(len(items(target["resolution"], "resolution")) == 2, "need width and height")
    for dim in target["resolution"]:
        integer(dim, "resolution", 1)
    integer(target["sync"], "sync")


def validate_scenes(scenes, keys, base):
    routes, roles = set(), []
    owners = {}
    for scene, spec in obj(scenes).items():
        with where(name(scene, "scene")):
            fields(spec, "role route first frames aa_pairs ab_pairs cases")
            role = spec["role"]
            require(role in ("target", "held_out", "guard"), "unknown scene role")
            roles.append(role)
            checked(base, spec["route"])
            route = spec["route"]["sha256"]
            require(route not in routes, "duplicate input route, including across holdouts")
            routes.add(route)
            integer(spec["first"], "first", 2)
            integer(spec["frames"], "frames", 100)
            for key in ("aa_pairs", "ab_pairs"):
                integer(spec[key], key, 10)
            covered = set()
            for case, expected in obj(spec["cases"]).items():
                with where(name(case, "case")):
                    fields(expected, "recipe input outputs")
                    covered.add(hex_id(expected["recipe"]))
                    checked(base, expected["input"])
                    require(
                        owners.setdefault(expected["input"]["sha256"], scene) == scene,
                        "reused replay input across scenes",
                    )
                    require(obj(expected["outputs"]), "empty expected output set")
                    for label, golden in expected["outputs"].items():
                        name(label, "output")
                        fields(golden, "bytes sha256")
                        integer(golden["bytes"], "output bytes", 1)
                        hex_id(golden["sha256"], 64)
            require(covered == set(keys), "need planned replay coverage of exactly the group")
            print(
                f"Planned {role} {scene}  route={route}  {spec['frames']} frames from {spec['first']},"
                f" {spec['aa_pairs']} A/A and {spec['ab_pairs']} A/B pairs, {len(spec['cases'])} replays"
            )
    require(
        roles.count("target") == 1 and "held_out" in roles,
        "need one predeclared target and a different held-out route",
    )


def review(evidence, base):
    fields(evidence, "schema source plan_sha256 review entries preparation scenes")
    require(evidence["schema"] == "port-shader-evidence-v1", "unknown evidence schema")
    require(evidence["source"] == "hardware", "only real hardware collections can qualify")
    review = evidence["review"]
    flags = (
        "held_out_untouched",
        "only_group_changed",
        "complete_readbacks",
        "direct_queue_and_encode_cover_work",
        "all_runs_reported",
    )
    fields(review, ["by", "notes", *flags])
    name(review["by"], "reviewer")
    checked(base, review["notes"])
    for flag in flags:
        require(review[flag] is True, f"review did not establish {flag}")
    print(f"Human review by {review['by']}  notes sha256={review['notes']['sha256']}")


class Study:
    """One immutable target, one joint intervention and one collection clock."""

    COMMON = "target namespace selection_sha256 log"
    RUN = COMMON + " route_sha256 validation validation_errors skipped fallbacks"

    def __init__(self, plan, evidence, base, manifest):
        self.plan = plan
        self.evidence = evidence
        self.base = base
        self.manifest = manifest
        self.build = plan["build"]
        self.keys = sorted(plan["recipes"])
        self.report_target = None
        self.devices = {}
        self.device_owners = {}
        self.variants = {}
        self.entries = {}
        self.windows = []
        self.outputs = set()

    def identify(self, record, scene=None, validation=None):
        require(
            canonical(record["target"]) == canonical(self.plan["target"]),
            "observed hardware, build or settings differ from the planned target",
        )
        namespace = record["namespace"]
        if namespace == self.build["reference"]:
            arm, expected_selection = "A", None
        elif namespace == self.build["candidate"]:
            arm, expected_selection = "B", self.build["selection_sha256"]
        else:
            raise Refusal(f"unexpected compiler namespace {namespace!r}")
        require(record["selection_sha256"] == expected_selection, "wrong tested selection")
        checked(self.base, record["log"])
        if scene is not None:
            require(record["route_sha256"] == scene["route"]["sha256"], "wrong scene input route")
            require(record["validation"] is validation, "wrong validation mode")
            zero(record, "validation_errors", "skipped", "fallbacks")
        return arm

    def preparation(self):
        for arm, record in fields(self.evidence["preparation"], "A B").items():
            with where(f"cold {arm}"):
                fields(record, self.COMMON + " package_bytes cold_ms first_use_stall_ms")
                require(self.identify(record) == arm, "wrong cold run identity")
                size = integer(record["package_bytes"], "package_bytes", 1)
                cold = number(record["cold_ms"], "cold_ms", positive=True)
                stall = number(record["first_use_stall_ms"], "first_use_stall_ms")
                print(
                    f"Cold {arm}  package {size} bytes, preparation {cold:g} ms,"
                    f" first-use stall {stall:g} ms (descriptive)"
                )

    def timed(self, run, scene, workload, details):
        fields(run, self.RUN + " prewarmed verbose shader_compiles peak_bytes report")
        arm = self.identify(run, scene, False)
        require(
            run["prewarmed"] is True and run["verbose"] is False,
            "timing requires prewarming and quiet logging",
        )
        zero(run, "shader_compiles")
        ref = fields(run["report"], "path sha256")
        file = self.base / name(ref["path"], "report path")
        raw = file.read_bytes()
        require(sha(raw) == hex_id(ref["sha256"], 64), f"report SHA-256 mismatch for {file}")
        doc = unwrap(parse(raw))
        report = summarize(doc)
        require(not report["blockers"], f"{file}: " + ", ".join(report["blockers"]))
        require(
            (report["first"], report["frames"]) == (scene["first"], scene["frames"]),
            "wrong scene frame window",
        )
        require(
            report["target"]["exe"] == self.plan["target"]["exe"]
            and report["sync"] == [self.plan["target"]["sync"]],
            "wrong report target or sync",
        )
        if self.report_target is None:
            self.report_target = report["target"]
        require(
            report["target"] == self.report_target, "report executable, game directory or manifest changed"
        )
        # Include the observed warmup, even when the measured ranges are disjoint.
        times = (report["origin_ns"], report["end_ns"])
        self.windows.append(times)
        rows = attribute(report, self.manifest, self.keys)
        check_samples(doc, self.manifest, rows)
        for key, row in rows.items():
            device = (row["device_key"], row["stages"])
            require(
                self.device_owners.setdefault(row["device_key"], (arm, key)) == (arm, key),
                f"device key reused across arms or recipes for {key}",
            )
            require(
                self.devices.setdefault((arm, key), device) == device,
                f"{arm} device or linked stage identity changed for {key}",
            )
            require(
                self.variants.setdefault(key, row["variant"]) == row["variant"],
                f"device variant changed for {key}",
            )
            require(
                workload.setdefault(key, row["work"]) == row["work"],
                f"draw, dispatch or ICB counts changed for {key}",
            )
            for stage, cache_key in row["stages"].items():
                group = ",".join(map(str, row["threadgroup"])) if stage == "cs" else "-"
                entry = (arm, run["namespace"], stage, group)
                require(
                    self.entries.setdefault(cache_key, entry) == entry,
                    f"ambiguous stage cache identity {cache_key}",
                )
        metrics = report["metrics"]
        metrics["group_ms"] = sum(row["solo_ms"] for row in rows.values())
        metrics["peak_bytes"] = integer(run["peak_bytes"], "peak_bytes", 1)
        details.append((arm, report["limiter"], rows))
        return arm, times, metrics

    def timings(self, scene, pairs):
        aa, ab = scene["aa_pairs"], scene["ab_pairs"]
        require(len(items(pairs, "pairs")) == aa + ab, "pair count differs from plan")
        controls, trials, details, workload = [], [], [], {}
        end, last_order = 0, None
        for i, pair in enumerate(pairs):
            with where(f"pair {i + 1}"):
                require(len(items(pair, "run pair")) == 2, "need exactly two runs")
                runs = []
                for j, run in enumerate(pair, 1):
                    with where(f"run {j}"):
                        arm, times, metrics = self.timed(run, scene, workload, details)
                        require(times[0] > end, "reused, overlapping or out-of-order report clock")
                        end = times[1]
                        runs.append((arm, metrics))
                (left, a), (right, b) = runs
                order = left + right
                if i < aa:
                    require(order == "AA", "unchanged A/A must come first")
                    controls.append((order, a, b))
                else:
                    require(
                        order in ("AB", "BA") and order != last_order,
                        "need alternating AB and BA in acquisition order",
                    )
                    last_order = order
                    trials.append((order, a, b) if order == "AB" else (order, b, a))
        # Never split the joint comparison into independent recipe approvals.
        for arm in ("A", "B"):
            rows = [r for side, _, r in details[2 * aa :] if side == arm]
            limiters = sorted({limiter for side, limiter, _ in details[2 * aa :] if side == arm})
            print(f"  {arm} limiter(s) {', '.join(limiters)}")
            for key in self.keys:
                solo, duration, bound = (
                    median(r[key][m] for r in rows) for m in ("solo_ms", "duration_ms", "mixed_bound_ms")
                )
                print(
                    f"    {key} device={self.devices[arm, key][0]} solo={solo:g} ms/f"
                    f" duration={duration:g} mixed bound={bound:g} (medians)"
                )
        for key in self.keys:
            print(f"  {key} work {canonical(workload[key])}")
        return controls, trials

    def correctness(self, scene, records):
        fields(records, scene["cases"])
        for case, spec in scene["cases"].items():
            key = spec["recipe"]
            with where(f"replay {case}"):
                for arm, result in fields(records[case], "A B").items():
                    with where(arm):
                        fields(result, self.RUN + " input_sha256 device_key outputs")
                        require(self.identify(result, scene, True) == arm, "wrong replay arm")
                        require(result["device_key"] == self.devices[arm, key][0], "wrong replay device key")
                        require(result["input_sha256"] == spec["input"]["sha256"], "wrong restored input")
                        fields(result["outputs"], spec["outputs"])
                        for label, golden in spec["outputs"].items():
                            with where(label):
                                ref = result["outputs"][label]
                                file = checked(self.base, ref)
                                st = file.stat()
                                identity = (st.st_dev, st.st_ino)
                                require(identity not in self.outputs, "readback file reused")
                                self.outputs.add(identity)
                                require(
                                    st.st_size == golden["bytes"] and ref["sha256"] == golden["sha256"],
                                    "readback differs from predeclared bytes or digest",
                                )
                print(f"  PASS replay {case} {key}  {len(spec['outputs'])} exact outputs on both arms")


def check_plan(args):
    """Check the same identity and coverage requirements before or after collection."""
    plan_raw = args.plan.read_bytes()
    plan = parse(plan_raw)
    plan_hash = sha(plan_raw)
    print(f"Plan sha256={plan_hash}")
    fields(plan, "schema target build manifest recipes scenes")
    require(plan["schema"] == "port-shader-study-v1", "unknown study schema")
    validate_target(plan["target"])
    print("Target " + canonical(plan["target"]))
    payload = selection(plan["build"]["compiler"], plan["recipes"])
    require(
        args.trial.read_bytes() == payload, "trial must be the exact canonical selection for the whole group"
    )
    manifest = inventory(args.pso_manifest)
    require(manifest["manifest"] == plan["manifest"], "portable manifest digest mismatch")
    print(f"Manifest {manifest['manifest']}  {manifest['verified_blobs']} blobs verified")
    if manifest["excluded"]:
        print("Outside selection scope " + canonical(Counter(manifest["excluded"].values())))
    keys = sorted(plan["recipes"])
    for key in keys:
        if key in manifest["excluded"]:
            raise Refusal(f"{manifest['excluded'][key]} recipe {key} is outside measured selection")
        require(key in manifest["recipes"], f"missing, unsupported or non-normalized policy key {key}")
        print(f"Joint group member {key} {canonical(manifest['recipes'][key])}")
    build = compilers(args.trial)
    require(
        build == plan["build"] and sha(payload) == build["selection_sha256"],
        "deployment, compiler, reference or tested namespace mismatch",
    )
    print("Build " + canonical(build))
    validate_scenes(plan["scenes"], keys, args.plan.parent)
    return plan, plan_hash, manifest, payload


def evaluate(args):
    plan, plan_hash, manifest, payload = check_plan(args)
    if args.expect_plan_sha256 is not None:
        require(hex_id(args.expect_plan_sha256, 64) == plan_hash, "wrong expected plan or target")
    evidence_raw = args.evidence.read_bytes()
    print(f"Evidence sha256={sha(evidence_raw)}")
    evidence = parse(evidence_raw)
    require(evidence["plan_sha256"] == plan_hash, "evidence belongs to a different plan")
    review(evidence, args.evidence.parent)
    fields(evidence["scenes"], plan["scenes"])
    study = Study(plan, evidence, args.evidence.parent, manifest)
    study.preparation()
    print("Guards apply to both orders and every scene. A/A must cover zero inside +/-2%.")
    print("Require a paired lower bound >= -2% and both order medians >= -2%.")
    print("Target medians must save >=10% group time and >=0.25 ms or >=2% GPU frame time")
    print("with the paired lower bound and both order medians above the A/A envelope.")
    failures = []
    for scene, spec in plan["scenes"].items():
        print(
            f"\nScene {scene}  route={spec['route']['sha256']} first={spec['first']} frames={spec['frames']}"
        )
        with where(scene):
            records = fields(evidence["scenes"][scene], "pairs replays")
            controls, trials = study.timings(spec, records["pairs"])
            study.correctness(spec, records["replays"])
            failures.extend(assess(scene, spec["role"], controls, trials))
    windows = sorted(study.windows)
    require(
        all(a[1] < b[0] for a, b in zip(windows, windows[1:])),
        "overlapping or reused report clocks across scenes",
    )
    print("\nMatched variants and verified stage entries")
    for key in study.keys:
        print(f"  {key} {study.variants[key]}")
        for arm in ("A", "B"):
            print(f"    {arm} stages {canonical(study.devices[arm, key][1])}")
    verify_entries(study.entries, evidence["entries"], {"A": args.cache_a, "B": args.cache_b})
    require(not failures, "\n  ".join(["statistical guards failed"] + failures))
    return payload


def publish(file, payload):
    # Link only complete bytes to a NEW destination. A failed rerun must
    # neither clobber someone's existing decision nor leave a partial policy.
    with tempfile.TemporaryDirectory(dir=file.parent) as scratch:
        tmp = Path(scratch) / "approved"
        tmp.write_bytes(payload)
        os.link(tmp, file)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    pin = actions.add_parser("pin", help="print a path and SHA-256 for an evidence file")
    pin.add_argument("file", type=Path)
    inv = actions.add_parser("inventory", help="verify a portable manifest and list normalized recipe keys")
    inv.add_argument("manifest", type=Path)
    build = actions.add_parser("compiler", help="query the exact build-host identities")
    build.add_argument("--trial", type=Path, help="also check the selected namespace")
    read = actions.add_parser(
        "inspect", help="inspect one raw breakdown or frame-report --json without approval"
    )
    read.add_argument("report", type=Path)
    read.add_argument("--pso-manifest", type=Path, help="join normalized keys from a verified capture")
    plan = actions.add_parser("check-plan", help="check the study inputs before collecting measurements")
    gate = actions.add_parser("evaluate", help="audit one group and optionally write its approved selection")
    for command in (plan, gate):
        command.add_argument("plan", type=Path)
        command.add_argument("--pso-manifest", type=Path, required=True)
        command.add_argument("--trial", type=Path, required=True)
    gate.add_argument("evidence", type=Path)
    for option in ("cache-a", "cache-b"):
        gate.add_argument("--" + option, type=Path, required=True)
    gate.add_argument("--expect-plan-sha256", help="independently pinned plan including destination target")
    gate.add_argument(
        "--selection", type=Path, help="write a NEW file on success (requires --expect-plan-sha256)"
    )
    args = parser.parse_args(argv)
    try:
        if args.action == "check-plan":
            check_plan(args)
            print("Plan inputs verified. No measurements reviewed or selection written.")
            return 0
        if args.action == "evaluate":
            if args.selection is not None:
                require(args.expect_plan_sha256 is not None, "writing requires --expect-plan-sha256")
                require(not os.path.lexists(args.selection), "destination already exists, choose a new file")
            payload = evaluate(args)
            sys.stdout.flush()
            if args.selection is not None:
                publish(args.selection, payload)
                print(f"Wrote {args.selection} sha256={sha(payload)}")
            else:
                print("Audit only. No selection written.")
            print("PASS for the entire group on the reviewed target only. No individual or delivery claim.")
            return 0
        if args.action == "pin":
            result = {"path": str(args.file), "sha256": digest(args.file)}
        elif args.action == "inventory":
            result = inventory(args.manifest)
        elif args.action == "compiler":
            result = compilers(args.trial)
        else:
            raw = args.report.read_bytes()
            result = summarize(parse(raw))
            result["report"] = {"path": str(args.report), "sha256": sha(raw)}
            if args.pso_manifest:
                manifest = inventory(args.pso_manifest)
                result["manifest"] = manifest["manifest"]
                for row in result["contributors"]:
                    raw_key = row["key"]["portable_recipe_key"]
                    row["policy_key"] = manifest["aliases"].get(raw_key)
                    row["excluded_kind"] = manifest["excluded"].get(raw_key)
            result["scope"] = "Single report only. A manifest match does not prove native execution."
        print(json.dumps(result, indent=2, sort_keys=True, allow_nan=False))
        return 0
    except (ValueError, KeyError, TypeError, OSError, OverflowError) as error:
        sys.stdout.flush()
        print(
            f"REFUSE  {error}\nNo selection written. Any existing destination is unchanged.", file=sys.stderr
        )
        return 1


if __name__ == "__main__":
    sys.exit(main())
