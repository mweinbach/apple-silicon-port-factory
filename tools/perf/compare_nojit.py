#!/usr/bin/env python3
"""Compare interpreter or warm JIT time across two runners on one saved guest.

Compare two fresh processes in alternating order, or measure both builds
and both modes in balanced groups of four. Audits run outside timed rounds.
"""

import argparse
import json
from math import comb
from pathlib import Path
import re
from statistics import geometric_mean, median
import tempfile

from bench_nojit import (compiled_coverage, digest, image_layout, interpreter_coverage, launch, read_times,
                         require, saved_workload)
from loop_fixtures import cases


def summarize(ratios):
    """Median and a distribution-free interval from the paired round ratios."""
    ordered = sorted(ratios)
    n = len(ordered)
    result = {"ratio": median(ordered)}
    # Under an independent continuous null each side of the population
    # median has probability 1/2. Never report an interval for too few pairs.
    tail = 0
    for i in range(n // 2):
        tail += comb(n, i)
        if 40 * tail > 2 ** n:
            break
        result["median_interval_95"] = [ordered[i], ordered[-1 - i]]
    return result


def paired(runs, names):
    ratios = [{k: median(run["candidate"][k]) / median(run["baseline"][k]) for k in names}
              for run in runs]
    return {
        "cases": {k: summarize(row[k] for row in ratios) for k in names},
        "overall": summarize(geometric_mean(row.values()) for row in ratios),
    }


# A four-round Williams design. Each build and execution mode occupies
# each position once, and each ordered pair occurs once back to back.
GAP_ORDER = (
    (0, 1, 3, 2),
    (1, 2, 0, 3),
    (2, 3, 1, 0),
    (3, 0, 2, 1),
)


def gap_summary(runs, names):
    """Compute all four comparisons within rounds, including each build's own JIT."""
    def ratio(numerator, denominator):
        return paired([{"candidate": run[numerator], "baseline": run[denominator]} for run in runs], names)

    return {
        "loops": ratio("candidate_loops", "baseline_loops"),
        "jit": ratio("candidate_jit", "baseline_jit"),
        "baseline_over_jit": ratio("baseline_loops", "baseline_jit"),
        "candidate_over_jit": ratio("candidate_loops", "candidate_jit"),
    }


def hardware_coverage(log, enabled, audit):
    """Require evidence from each process, including the uninstrumented timed runs."""
    marker = "hardware TSO transfer completed and ARM ordering restored"
    require(log.count(marker) == log.count("hardware TSO ") == int(enabled),
            "hardware TSO activation or restoration failed")
    require(log.count("loop-hw-tso ") == int(enabled and audit), "unexpected hardware TSO counters")
    if not enabled or not audit:
        return None
    rows = re.findall(r"loop-hw-tso entered=(\d+) restored=(\d+) denied_threads=(\d+) "
                      r"scalar_elements=(\d+) vector_elements=(\d+) mapped_vectors=(\d+)\b", log)
    require(len(rows) == 1, "invalid hardware TSO counters")
    entered, restored, denied, scalar, vector, mapped = map(int, rows[0])
    # The shortest eligible transfer removes two fences per element.
    require(0 < entered == restored and denied == 0 and scalar + vector + mapped >= 512 * entered,
            "inconsistent hardware TSO counters")
    return {"entered": entered, "restored": restored, "denied_threads": denied,
            "scalar_elements": scalar, "vector_elements": vector, "mapped_vectors": mapped}


def compare(folder, baseline, candidate, count, out, *, mode="loops"):
    require(mode in ("loops", "jit", "gap", "hw-tso"), "unsupported comparison mode")
    if mode == "gap":
        require(count >= 4 and count % 4 == 0, "gap mode requires complete sets of four rounds")
    report, guest = saved_workload(folder)
    if mode == "hw-tso":
        require(baseline == candidate, "hardware TSO comparison requires the same signed runner")
        require(report["oracle"], "hardware TSO comparison requires a saved x86 oracle")
    suite, elements = report["suite"], report["elements"]
    control, names = report["results"], cases(suite)
    expected = report["coverage"]["loops"]["steps"]
    runners = {"baseline": baseline, "candidate": candidate}
    files = dict(runners, guest=guest)
    hashes = {key: digest(file) for key, file in files.items()}
    require(hashes["guest"] == report["sha256"]["guest"], "saved guest changed")
    root = Path(tempfile.mkdtemp(prefix=f"{suite}-{elements}-", dir=out))
    print(f"Logs in {root}", flush=True)
    coverage = {}
    if mode == "hw-tso":
        arms = {"baseline": (baseline, "loops"), "candidate": (candidate, "hw-tso")}
    elif mode == "gap":
        arms = {f"{key}_{tier}": (runner, tier)
                for tier in ("loops", "jit") for key, runner in runners.items()}
    else:
        arms = {key: (runner, mode) for key, runner in runners.items()}

    def measure(key, label, layouts, *, audit=False):
        runner, tier = arms[key]
        d = root / f"{label}-{key}"
        log = launch(runner, guest, d, tier, d / "cache", audit=audit)
        hw = None
        if mode == "hw-tso":
            hw = hardware_coverage(log, tier == "hw-tso", audit)
            tier = "loops"
        layouts[key] = image_layout(log)
        times = read_times(log, report["iterations"], report["samples"], control, suite)
        if audit:
            coverage[key] = compiled_coverage(log, tier) if tier == "jit" else interpreter_coverage(log, tier, suite)
            require(coverage[key]["steps"] == expected, f"{key} instruction count changed")
            if hw is not None:
                require(coverage[key] == coverage["baseline"], "hardware TSO changed loop coverage")
                ops = coverage[key]["loop_ops"]
                require(hw["scalar_elements"] <= ops.get("transfer", 0)
                        and hw["vector_elements"] <= ops.get("vector_transfer", 0)
                        and hw["mapped_vectors"] <= ops.get("float", 0),
                        "hardware TSO elements exceed guest transfer instructions")
                coverage[key]["hw_tso"] = hw
        return times

    audit_layouts = {}
    for key in arms:
        measure(key, "audit", audit_layouts, audit=True)
    runs, layouts = [], []
    keys = list(arms)
    for i in range(count):
        if mode == "gap":
            order = [keys[j] for j in GAP_ORDER[i % 4]]
        else:
            order = reversed(keys) if i % 2 else keys
        layouts.append({})
        runs.append({key: measure(key, i, layouts[-1]) for key in order})
        (root / "samples.json").write_text(json.dumps(runs, indent=2) + "\n")
    require(hashes == {key: digest(file) for key, file in files.items()}, "runner or guest changed during timing")
    result = {k: report[k] for k in ("suite", "elements", "iterations", "samples", "oracle", "results")}
    if "library_opt" in report:
        result["library_opt"] = report["library_opt"]
    result.update(mode=mode, runs=count, sha256=hashes, coverage=coverage,
                  image_layouts={"audit": audit_layouts, "runs": layouts})
    if mode == "gap":
        result["comparisons"] = gap_summary(runs, names)
        summary = {k: v["overall"] for k, v in result["comparisons"].items()}
    else:
        summary = result["candidate_over_baseline"] = paired(runs, names)
    (root / "results.json").write_text(json.dumps(result, indent=2) + "\n")
    label = "gap" if mode == "gap" else f"{mode} candidate / baseline"
    print(f"{suite} {elements} {label}", summary, flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+", help="completed bench_nojit run directories")
    parser.add_argument("--baseline-runner", type=Path, help="required except in single-runner hw-tso mode")
    parser.add_argument("--runner", type=Path, required=True, help="candidate port-runner")
    parser.add_argument("--mode", choices=("loops", "jit", "gap", "hw-tso"), default="loops",
                        help="compare interpreter, JIT, both tiers, or one signed interpreter with hardware TSO off/on")
    parser.add_argument("--runs", type=int, default=20, help="paired rounds per guest")
    parser.add_argument("--out-root", type=Path, default=Path("out/compare-nojit"))
    args = parser.parse_args()
    if args.mode == "hw-tso" and args.baseline_runner is None:
        args.baseline_runner = args.runner
    if args.baseline_runner is None:
        parser.error("--baseline-runner is required for two-runner comparisons")
    if args.runs < 2:
        parser.error("need at least two rounds to alternate runner order")
    if args.mode == "gap" and args.runs % 4:
        parser.error("--mode gap requires --runs to be a multiple of four")
    args.out_root.mkdir(parents=True, exist_ok=True)
    for folder in args.folders:
        compare(folder.resolve(), args.baseline_runner.resolve(), args.runner.resolve(),
                args.runs, args.out_root.resolve(), mode=args.mode)


if __name__ == "__main__":
    main()
