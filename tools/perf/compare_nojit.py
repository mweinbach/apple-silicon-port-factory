#!/usr/bin/env python3
"""Compare two no-JIT runners using saved bench_nojit guest programs.

Alternate the order of the two fresh processes each round. A ratio below
one means the candidate took less time. Audits run outside the timed pairs.
"""

import argparse
import json
from math import comb
from pathlib import Path
from statistics import geometric_mean, median
import tempfile

from bench_nojit import MODES, digest, interpreter_coverage, launch, read_control, read_times, require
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


def compare(folder, baseline, candidate, count, out):
    report = json.loads((folder / "results.json").read_text())
    guest = folder / "guest" / "loops.exe"
    suite, elements = report["suite"], report["elements"]
    control, names = report["results"], cases(suite)
    require(report["iterations"] > 0 and report["samples"] > 0, "invalid reference sample configuration")
    require(set(control) == set(names), "incomplete or unexpected reference results")
    if report["oracle"]:
        require(read_control((guest.parent / "control.txt").read_text(), names) == control,
                "saved x86 results differ from the report")
    require(set(report["coverage"]) == set(MODES), "incomplete reference coverage")
    expected = report["coverage"]["loops"]["steps"]
    require(expected > 0 and all(c["steps"] == expected for c in report["coverage"].values()),
            "inconsistent reference instruction counts")
    runners = {"baseline": baseline, "candidate": candidate}
    files = dict(runners, guest=guest)
    hashes = {key: digest(file) for key, file in files.items()}
    require(hashes["guest"] == report["sha256"]["guest"], "saved guest changed")
    root = Path(tempfile.mkdtemp(prefix=f"{suite}-{elements}-", dir=out))
    print(f"Logs in {root}", flush=True)
    coverage = {}

    def measure(key, label, audit=False):
        d = root / f"{label}-{key}"
        log = launch(runners[key], guest, d, "loops", d / "cache", audit=audit)
        times = read_times(log, report["iterations"], report["samples"], control, suite)
        if audit:
            coverage[key] = interpreter_coverage(log, "loops", suite)
            require(coverage[key]["steps"] == expected, f"{key} instruction count changed")
        return times

    for key in runners:
        measure(key, "audit", True)
    runs = []
    for i in range(count):
        order = reversed(runners) if i % 2 else runners
        runs.append({key: measure(key, i) for key in order})
        (root / "samples.json").write_text(json.dumps(runs, indent=2) + "\n")
    require(hashes == {key: digest(file) for key, file in files.items()}, "runner or guest changed during timing")
    summary = paired(runs, names)
    result = {k: report[k] for k in ("suite", "elements", "iterations", "samples", "oracle", "results")}
    result.update(runs=count, sha256=hashes, coverage=coverage, candidate_over_baseline=summary)
    (root / "results.json").write_text(json.dumps(result, indent=2) + "\n")
    print(f"{suite} {elements} candidate / baseline", summary, flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+", help="completed bench_nojit run directories")
    parser.add_argument("--baseline-runner", type=Path, required=True)
    parser.add_argument("--runner", type=Path, required=True, help="candidate port-runner")
    parser.add_argument("--runs", type=int, default=20, help="paired rounds per guest")
    parser.add_argument("--out-root", type=Path, default=Path("out/compare-nojit"))
    args = parser.parse_args()
    if args.runs < 2:
        parser.error("need at least two rounds to alternate runner order")
    args.out_root.mkdir(parents=True, exist_ok=True)
    for folder in args.folders:
        compare(folder.resolve(), args.baseline_runner.resolve(), args.runner.resolve(),
                args.runs, args.out_root.resolve())


if __name__ == "__main__":
    main()
