#!/usr/bin/env python3
"""Run the paired ARM64 translator benchmarks and save all samples under out/."""

import argparse
import json
import os
import re
import statistics
import subprocess
import tempfile
from collections import defaultdict
from pathlib import Path

from bench_nojit import digest, require
from bench_pe_loops import add_binary_options, resolve_binary


CASES = ("Regions", "CondRegions", "BoundRegions", "CarryRegions", "DynamicRegions", "MemoryRegions", "ProbeRegions", "LoadRegions",
         "Decisions", "MixedDecisions", "Layout",
         "Cas", "Cas32", "Xadd32", "Plain", "PlainIndirect",
         "Shuffle", "MemoryShuffle", "Indirect", "Registers", "Memory", "Scratch")


def parse(log: str) -> dict:
    rows = defaultdict(list)
    for name, index, before, after in re.findall(
        r"opt case=(\w+) sample=(\d+) ns_baseline=([\d.]+) ns_opt=([\d.]+)", log
    ):
        if int(index) != len(rows[name]):
            raise ValueError(f"missing or repeated sample for {name}")
        rows[name].append((float(before), float(after)))
    for name, pattern in (
        ("Regions", r"linked AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("CondRegions", r"linked conditional AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("BoundRegions", r"linked bounds AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("CarryRegions", r"linked carry AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("DynamicRegions", r"linked dynamic AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("MemoryRegions", r"linked memory comparison AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("ProbeRegions", r"linked load and compare AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("LoadRegions", r"linked load AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("Decisions", r"linked decision AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("MixedDecisions", r"linked mixed decision AOT ns/iteration baseline=([\d.]+) region=([\d.]+)"),
        ("Layout", r"linked layout ns/iteration baseline=([\d.]+) layout=([\d.]+)"),
        ("Scratch", r"scratch\s+ns/block\s+clear=([\d.]+)\s+reuse=([\d.]+)"),
    ):
        rows[name].extend((float(a), float(b)) for a, b in re.findall(pattern, log))
    if set(rows) != set(CASES):
        raise ValueError(f"benchmark cases changed or missing: {sorted(set(rows) ^ set(CASES))}")
    for name, pairs in rows.items():
        if len(pairs) != (6 if name == "Scratch" else 10) or any(min(p) <= 0 for p in pairs):
            raise ValueError(f"incomplete or invalid samples for {name}")
    return rows


def summarize(pairs: list) -> dict:
    before, after = map(statistics.median, zip(*pairs))
    return {
        "control_ns": before,
        "optimized_ns": after,
        "percent_time_saved": 100 * (1 - after / before),
        "wins": sum(a > b for a, b in pairs),
        "pairs": len(pairs),
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--out-root", type=Path, default=Path("out/translator-bench"))
    add_binary_options(parser)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    tests, test_sha = resolve_binary(args, root)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("AW2_", "PORT_"))}
    env.update(PORT_JIT_BUDGET_LIGHT="0", PORT_AOT_DIR=str(root / "cache"))
    cmd = [
        tests, "bench_linked_aot", "bench_aot_worker_scratch", "bench_optimization_switches",
        "--ignored", "--nocapture", "--test-threads=1",
    ]
    samples = []
    for i in range(args.runs):
        log = root / f"run-{i + 1}.log"
        with log.open("w") as stream:
            subprocess.run(cmd, stdout=stream, stderr=subprocess.STDOUT, env=env,
                           cwd=Path(__file__).resolve().parents[2], check=True)
        samples.append(parse(log.read_text()))
        require(digest(tests) == test_sha, "test executable changed during timing")
    print("Median ns per loop iteration (Scratch in ns per block). Positive savings are faster.")
    print(f"{'Case':<16}{'Control':>12}{'Optimized':>12}{'Saved':>10}{'Wins':>10}")
    summary = {}
    for name in CASES:
        row = summarize([pair for run in samples for pair in run[name]])
        row["unit"] = "ns/block" if name == "Scratch" else "ns/iteration"
        summary[name] = row
        print(f"{name:<16}{row['control_ns']:>12.4f}{row['optimized_ns']:>12.4f}"
              f"{row['percent_time_saved']:>+9.2f}%{row['wins']:>7}/{row['pairs']}")
    report = {"test_sha256": test_sha, "summary": summary, "pairs_by_run": samples}
    (root / "results.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
