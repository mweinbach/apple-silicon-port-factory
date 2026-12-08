#!/usr/bin/env python3
"""Measure whole-process host branch mispredictions on an oracle-checked PE replay.

Each Instruments configuration needs its own launch. Keep these diagnostic
runs separate from compare_nojit timings. The counters include startup,
PE loading, interpreter execution and teardown.
"""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile
import xml.etree.ElementTree as ET

from bench_nojit import (clean_environment, digest, image_layout, interpreter_coverage, launch,
                         mode_environment, read_times, require, saved_workload, validate_run)

SCHEMA = "MetricAggregationForProcess"
EVENTS = {
    "discarded_sampling": {"cycle", "discarded_branch", "discarded_cond_branch",
                           "discarded_other_branch", "discarded_memory"},
    "discarded_indirect_sampling": {"cycle", "discarded_indirect_branch",
                                    "discarded_call", "discarded_return"},
}


def validate_capture(toc, mode, settings):
    """Confirm what Instruments actually recorded before interpreting the counts."""
    tables = toc.findall(".//table[@counting-mode]")
    expected = f'bottleneck "{mode}" EL0'
    require(tables and all(t.get("counting-mode") == expected and t.get("target") == "SINGLE"
                           for t in tables), "unexpected CPU counter configuration")
    entries = [(i.get("key"), i.get("value")) for i in toc.findall(".//target/environment/item")
               if i.get("key", "").startswith(("PORT_", "AW2_", "TRANSLATOR_HOME"))]
    require(sorted(entries) == sorted(settings.items()), "unexpected guest environment in trace")


def process_counts(toc, export, mode):
    """Read only the launched PID. Reconcile the two overlapping time resolutions."""
    targets = toc.findall(".//process[@type='launched']")
    require(len(targets) == 1 and targets[0].get("return-exit-status") == "0", "missing or failed target")
    pid = targets[0].get("pid")
    require(pid and pid.isdecimal() and int(pid) > 0, "invalid target pid")
    schemas = export.findall(".//schema")
    require(len(schemas) == 1 and schemas[0].get("name") == SCHEMA, "unexpected Instruments schema")
    fields = [col.text for col in schemas[0].findall("col/mnemonic")]
    required = {"timestamp", "duration", "process", "metric-value-int", "metric-value-double",
                "metric-name", "is-precise"}
    require(len(fields) == len(set(fields)) and required.issubset(fields), "missing or duplicate counter columns")
    ids = {}
    for node in export.iter():
        if "id" in node.attrib:
            key = node.get("id")
            require(key and key not in ids and "ref" not in node.attrib, "ambiguous Instruments id")
            ids[key] = node

    def resolve(node):
        require(node is not None, "missing counter cell")
        if "ref" not in node.attrib:
            return node
        value = ids.get(node.get("ref"))
        require(value is not None and value.tag == node.tag, "invalid Instruments reference")
        return value

    # xctrace interns cells, including both processes and their nested PIDs.
    buckets = defaultdict(dict)
    for row in export.iter("row"):
        require(len(row) == len(fields), "incomplete counter row")
        cells = dict(zip(fields, map(resolve, row)))
        if resolve(cells["process"].find("pid")).text != pid:
            continue
        precise = cells["is-precise"].text
        require((precise, cells["duration"].text) in {("1", "1000000"), ("0", "10000000")},
                "unexpected counter timebase")
        timestamp = cells["timestamp"].text
        require(timestamp and timestamp.isdecimal(), "invalid counter timestamp")
        bucket = buckets[precise, int(timestamp)]
        name = cells["metric-name"].text
        value = cells["metric-value-int"].text
        decimal = cells["metric-value-double"].text
        require(name not in bucket and value and value.isdecimal() and re.fullmatch(r"0(?:\.0+)?", decimal or ""),
                "duplicate or invalid counter")
        bucket[name] = int(value)
    totals = {"0": Counter(), "1": Counter()}
    for (precise, _), counts in buckets.items():
        require(counts.keys() == EVENTS[mode], "incomplete or unexpected branch counters")
        totals[precise].update(counts)
    require(totals["1"]["cycle"] > 0 and totals["1"] == totals["0"],
            "missing or inconsistent process counters")
    return dict(totals["1"])


def xctrace(*args):
    return subprocess.check_output(["xcrun", "xctrace", *args], text=True,
                                   env=clean_environment(), timeout=300)


def record(runner, guest, report, mode, root):
    # Keep the full trace and its process list local and short lived.
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        folder = Path(tmp)
        trace = folder / "cpu.trace"
        options = json.loads(xctrace("record", "--template", "CPU Counters", "--show-recording-options"))
        cpu = options["CPU Counters"]
        cpu.update(countingLevel="EL0", processBucketSize=10,
                   selectedCountingMode={"analysisMode": "bottleneck", "countingMode": mode},
                   selectedCountingModeDisplayName=mode.replace("_", " ").title())
        config = folder / "options.json"
        config.write_text(json.dumps(options))
        settings = mode_environment(folder, "loops", folder / "cache")
        flags = [arg for k, v in settings.items() for arg in ("--env", f"{k}={v}")]
        xctrace("record", "--template", "CPU Counters", "--recording-options", config,
                "--output", trace, "--no-prompt", "--time-limit", "120s",
                *flags, "--launch", "--", runner, "--pe", guest)
        log = (folder / "port-runner.log").read_text()
        validate_run(log, "loops", folder)
        read_times(log, report["iterations"], report["samples"], report["results"].copy(), report["suite"])
        toc = ET.fromstring(xctrace("export", "--input", trace, "--toc"))
        validate_capture(toc, mode, settings)
        query = f"/trace-toc/run[@number='1']/data/table[@schema='{SCHEMA}']"
        export = ET.fromstring(xctrace("export", "--input", trace, "--xpath", query))
        return dict(layout=image_layout(log), events=process_counts(toc, export, mode))


def profile(folder, baseline, candidate, runs, out):
    report, guest = saved_workload(folder)
    require(report["oracle"], "counter replay requires a saved x86 oracle")
    runners = {"baseline": baseline, "candidate": candidate}
    files = dict(runners, guest=guest)
    hashes = {key: digest(file) for key, file in files.items()}
    root = Path(tempfile.mkdtemp(prefix="branches-", dir=out))
    print(root, flush=True)
    result = {k: report[k] for k in ("suite", "elements", "iterations", "samples", "results", "oracle")}
    if "library_opt" in report:
        result["library_opt"] = report["library_opt"]
    result.update(sha256=hashes, xctrace=xctrace("version").strip(), coverage={}, measurements={},
                  mode="loops", process="launched", counting_level="EL0", aggregation="1 ms", pairs=runs)
    for key, runner in runners.items():
        audit = root / ("audit-" + key)
        log = launch(runner, guest, audit, "loops", audit / "cache", audit=True)
        read_times(log, report["iterations"], report["samples"], report["results"].copy(), report["suite"])
        coverage = interpreter_coverage(log, "loops", report["suite"])
        require(coverage["steps"] == report["coverage"]["loops"]["steps"], "guest step count changed")
        result["coverage"][key] = coverage
    for mode in EVENTS:
        pairs = []
        for i in range(runs):
            order = reversed(runners) if i % 2 else runners
            pair = {key: record(runners[key], guest, report, mode, root) for key in order}
            pairs.append(pair)
            print(mode, i + 1, pair, flush=True)
            (root / f"{mode}.json").write_text(json.dumps(pairs, indent=2) + "\n")
        medians = {key: {event: median(p[key]["events"][event] for p in pairs)
                         for event in sorted(EVENTS[mode])} for key in runners}
        result["measurements"][mode] = dict(medians=medians, pairs=pairs)
    require(hashes == {key: digest(file) for key, file in files.items()}, "runner or guest changed during profiling")
    (root / "results.json").write_text(json.dumps(result, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, help="one completed bench_nojit run directory")
    parser.add_argument("--baseline-runner", type=Path, required=True)
    parser.add_argument("--runner", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=4, help="alternating pairs per counter configuration")
    parser.add_argument("--out-root", type=Path, default=Path("out/branch-counters"))
    args = parser.parse_args()
    if args.runs < 2 or args.runs % 2:
        parser.error("use a positive even number of pairs")
    args.out_root.mkdir(exist_ok=True, parents=True)
    profile(args.folder.resolve(), args.baseline_runner.resolve(), args.runner.resolve(),
            args.runs, args.out_root.resolve())


if __name__ == "__main__":
    main()
