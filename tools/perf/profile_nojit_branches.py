#!/usr/bin/env python3
"""Measure whole-process host branch mispredictions on an oracle-checked PE replay.

Each Instruments configuration needs its own launch. Keep these diagnostic
runs separate from compare_nojit timings. The counters include startup,
PE loading, interpreter execution and teardown. With --sites, also keep
the sampled event PCs in the runner as offsets from its __TEXT base.
A sample is not a per-instruction counter or a branch miss rate.
"""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile
import uuid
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


def launched_rows(toc, export, schema, required):
    """Resolve Instruments references and keep only rows belonging to the launched process."""
    targets = toc.findall(".//process[@type='launched']")
    require(len(targets) == 1 and targets[0].get("return-exit-status") == "0", "missing or failed target")
    pid = targets[0].get("pid")
    require(pid and pid.isdecimal() and int(pid) > 0, "invalid target pid")
    schemas = export.findall(".//schema")
    require(len(schemas) == 1 and schemas[0].get("name") == schema, "unexpected Instruments schema")
    fields = [col.text for col in schemas[0].findall("col/mnemonic")]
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
    for row in export.iter("row"):
        require(len(row) == len(fields), "incomplete counter row")
        cells = dict(zip(fields, map(resolve, row)))
        if resolve(cells["process"].find("pid")).text == pid:
            yield cells, resolve


def process_counts(toc, export, mode):
    """Reconcile the two overlapping time resolutions without double counting."""
    required = {"timestamp", "duration", "process", "metric-value-int", "metric-value-double",
                "metric-name", "is-precise"}
    buckets = defaultdict(dict)
    for cells, _ in launched_rows(toc, export, SCHEMA, required):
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


def runner_uuid(runner):
    output = subprocess.check_output(["xcrun", "dwarfdump", "--uuid", runner], text=True,
                                     env=clean_environment(), timeout=30)
    matches = re.findall(r"^UUID: ([0-9A-Fa-f-]+) \(arm64\) ", output, re.MULTILINE)
    require(len(matches) == 1, "expected one arm64 UUID in runner")
    return str(uuid.UUID(matches[0])).upper()


def sample_sites(toc, export, mode, image_uuid):
    """Retain only the top frame at the event PC. Never report a caller as the site."""
    required = {"process", "pc", "pmi-event", "backtrace"}
    totals = Counter()
    sites = defaultdict(Counter)
    for cells, resolve in launched_rows(toc, export, "SamplingModeSamples", required):
        event = cells["pmi-event"].text
        require(event in EVENTS[mode], "unexpected sampled event")
        totals[event] += 1
        top = cells["backtrace"].find("frame")
        if top is None:
            continue
        frame = resolve(top)
        binary = frame.find("binary")
        if binary is None:
            continue
        image = resolve(binary)
        if image.get("UUID") != image_uuid:
            continue
        pc = cells["pc"].text or ""
        address, base = frame.get("addr", ""), image.get("load-addr", "")
        require(image.get("arch") == "arm64" and pc.isdecimal()
                and all(re.fullmatch(r"0x[0-9a-fA-F]+", v) for v in (address, base)),
                "invalid runner frame")
        offset = int(pc) - int(base, 16)
        require(int(pc) == int(address, 16) and 0 <= offset < 1 << 64 and offset % 4 == 0,
                "inconsistent sampled PC")
        sites[event][hex(offset)] += 1
    require(sites, "no samples matched the arm64 runner UUID")
    return dict(uuid=image_uuid, process_samples=dict(totals), runner_offsets=dict(sites))


def xctrace(*args):
    return subprocess.check_output(["xcrun", "xctrace", *args], text=True,
                                   env=clean_environment(), timeout=300)


def record(runner, guest, report, mode, root, image_uuid=None):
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
        capture = dict(layout=image_layout(log), events=process_counts(toc, export, mode))
        if image_uuid:
            query = query.replace(SCHEMA, "SamplingModeSamples")
            samples = ET.fromstring(xctrace("export", "--input", trace, "--xpath", query))
            capture["sites"] = sample_sites(toc, samples, mode, image_uuid)
        return capture


def profile(folder, baseline, candidate, runs, out, *, sites=False):
    report, guest = saved_workload(folder)
    require(report["oracle"], "counter replay requires a saved x86 oracle")
    runners = {"baseline": baseline, "candidate": candidate}
    files = dict(runners, guest=guest)
    hashes = {key: digest(file) for key, file in files.items()}
    images = {key: runner_uuid(r) for key, r in runners.items()} if sites else {}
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
            pair = {key: record(runners[key], guest, report, mode, root, images.get(key)) for key in order}
            pairs.append(pair)
            print(mode, i + 1, {key: p["events"] for key, p in pair.items()}, flush=True)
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
    parser.add_argument("--sites", action="store_true",
                        help="also export sampled event PCs relative to the verified runner image")
    args = parser.parse_args()
    if args.runs < 2 or args.runs % 2:
        parser.error("use a positive even number of pairs")
    args.out_root.mkdir(exist_ok=True, parents=True)
    profile(args.folder.resolve(), args.baseline_runner.resolve(), args.runner.resolve(),
            args.runs, args.out_root.resolve(), sites=args.sites)


if __name__ == "__main__":
    main()
