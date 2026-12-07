#!/usr/bin/env python3
"""Combine matching bench_nojit.py runs. Weight every workload equally.

Pass one run directory per suite. Compare different element counts and
external libraries separately. Each timing round stays paired, even when
the number of workloads differs between suites.
"""

import argparse
import json
from math import isfinite
from pathlib import Path
from statistics import median

from bench_nojit import MODES, comparison, digest, require
from loop_fixtures import SUITES, cases


def combine(records):
    common = None
    suites, rows, rounds = {}, {}, []
    steps = executed = 0
    for report, runs in records:
        name = report["suite"]
        require(name in SUITES and name not in suites, f"invalid or duplicate suite {name}")
        config = {key: report[key] for key in ("elements", "iterations", "samples", "runs", "oracle")}
        config["runner"] = report["sha256"]["runner"]
        if "library_opt" in report:
            config["library_opt"] = report["library_opt"]
        if common is None:
            common = config
            rounds = [{m: {} for m in MODES} for _ in range(config["runs"])]
        require(common == config, f"{name}: runner or measurement settings differ")
        expected = set(cases(name))
        require(len(runs) == common["runs"] > 0, f"{name}: incomplete process rotations")
        require(set(report["median_ns_per_iteration"]) == expected, f"{name}: inconsistent case list")
        require(set(report["results"]) == expected, f"{name}: incomplete controls")
        coverage = report["coverage"]
        require(set(coverage) == set(MODES), f"{name}: incomplete execution audit")
        total = coverage["loops"]["steps"]
        counts = coverage["loops"]["loop_ops"]
        require(total > 0 and all(row["steps"] == total for row in coverage.values()),
                f"{name}: divergent guest step counts")
        require(coverage["jit"]["compiles"] > 0 and coverage["aot"]["compiles"] == 0
                and coverage["aot"]["verified_blocks"] > 0, f"{name}: execution tier audit failed")
        require(all(v > 0 for v in counts.values()) and sum(counts.values()) <= total,
                f"{name}: inconsistent kernel counters")
        steps += total
        executed += sum(counts.values())
        for combined, run in zip(rounds, runs):
            require(set(run) == set(MODES), f"{name}: missing or unexpected timing modes")
            for mode, times in run.items():
                require(set(times) == expected, f"{name}: incomplete {mode} run")
                for case, values in times.items():
                    require(len(values) == common["samples"] > 0 and all(isfinite(v) and v > 0 for v in values),
                            f"{name}: invalid {mode} samples for {case}")
                    combined[mode][f"{name}/{case}"] = values
        for case in sorted(expected):
            row = {m: median(v for run in runs for v in run[m][case]) for m in MODES}
            saved = report["median_ns_per_iteration"][case]
            require(all(saved[m] == row[m] for m in MODES), f"{name}: stale summary for {case}")
            rows[f"{name}/{case}"] = row
        suites[name] = report["sha256"]["guest"]
    require(common is not None, "no runs to summarize")
    stats = comparison(rows, rounds, {"loops": {"steps": steps, "loop_ops": {"all": executed}}})
    return dict(config=common, guests=suites, comparison=stats, median_ns_per_iteration=rows)


def read(folder):
    report = json.loads((folder / "results.json").read_text())
    require(digest(folder / "guest" / "loops.exe") == report["sha256"]["guest"],
            f"{folder}: guest changed since timing")
    return report, json.loads((folder / "samples.json").read_text())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", nargs="+", type=Path)
    args = parser.parse_args()
    print(json.dumps(combine(read(folder) for folder in args.runs), indent=2, allow_nan=False))
