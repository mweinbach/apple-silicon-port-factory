#!/usr/bin/env python3
"""Compare the production interpreter, live JIT and verified AOT on identical x86 loops.

Each fresh process runs one warm-up round before timing in the guest. Each
row of a round contains a QPC reading, a second reading, and the x86 return value.
Startup, disk reads, PE loading, compilation and result formatting are excluded.
"""

import argparse
from collections import defaultdict
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile

from loop_fixtures import STRIDE, SUITES, build, cases


MODES = {
    # Translation, disk cache, old ARM64 prefix, loop optimizer.
    "fast": (0, 0, 0, 0),
    "prefix": (0, 0, 1, 0),
    "loops": (0, 0, 0, 1),
    "jit": (1, 0, 0, 0),
    "aot": (1, 1, 0, 0),
}


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def read_times(log: str, iterations: int, samples: int, control: dict, suite="assembly") -> dict:
    names = cases(suite)
    packets = re.findall(r"TIMING01([0-9A-F]+)", log)
    require(len(packets) == 1, "missing or duplicated guest timing packet")
    packet = packets[0]
    require(len(packet) == 16 * (1 + 3 * len(names) * (samples + 1)), "short timing packet")
    fields = iter(int(packet[i:i + 16], 16) for i in range(0, len(packet), 16))
    frequency = next(fields)
    require(frequency > 0, "invalid guest timer frequency")
    rows = defaultdict(list)
    last_end = 0
    for sample in range(samples + 1):
        for name in names:
            start, end, output = next(fields), next(fields), next(fields)
            require(last_end <= start < end, f"{name}: non-monotonic or empty sample")
            last_end = end
            expected = control.setdefault(name, output)
            require(output == expected, f"{name}: got {output:#x}, expected {expected:#x}")
            if sample:
                rows[name].append((end - start) * 1e9 / frequency / iterations)
    return dict(rows)


def launch(runner, guest, folder, mode, cache, *, prewarm=False, audit=False):
    folder.mkdir()
    jt, aot, prefix, loops = MODES[mode]
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PORT_", "AW2_"))}
    env.update(
        AW2_JIT=str(jt), AW2_JIT_HOT="1", PORT_AOT=str(aot), PORT_AOT_OPT="1", PORT_JIT_OPT="13",
        PORT_JIT_TSO="1", PORT_JIT_TSO_VEC="1", PORT_JIT_FAST_NAN="0",
        PORT_JIT_BUDGET_LIGHT="0", PORT_INTERP_ARM64=str(prefix),
        PORT_INTERP_LOOPS=str(loops), PORT_INTERP_LOOP_STATS=str(int(audit and not jt)),
        PORT_LOG_DIR=str(folder), PORT_HEADLESS="1", PORT_AOT_THREADS="1",
        PORT_AOT_DIR=str(cache), TRANSLATOR_HOME=str(folder / "home"),
        PORT_AOT_VERIFY=str(aot), PORT_AOT_STRICT="report" if jt and audit else "off",
    )
    cmd = [runner, "--pe", guest] + (["--prewarm-aot"] if prewarm else [])
    with (folder / "stdout").open("wb") as out, (folder / "stderr").open("wb") as err:
        p = subprocess.run(cmd, env=env, stdout=out, stderr=err, timeout=240)
    require(p.returncode == 0, f"{folder}: runner exited {p.returncode}")
    log = (folder / "port-runner.log").read_text()
    if prewarm:
        require(re.search(r"built [1-9]\d* blocks", log), f"{folder}: no prewarm")
        return log
    require("entry point returned 0" in log, f"{folder}: guest failed")
    if not jt:
        require("translator disabled (AW2_JIT=0)" in log, f"{folder}: JIT active")
    else:
        require("translator enabled" in log, f"{folder}: translator disabled")
    if aot:
        require(re.search(r"([1-9]\d*)/\1 blocks live .*0 verify mismatches \(\1 verified\)", log),
                f"{folder}: incomplete live or verified AOT coverage")
    elif "blocks live" in log:
        raise RuntimeError(f"{folder}: unexpected AOT cache")
    return log


def audit_modes(root, runner, guest, args, control):
    coverage = {}
    for mode in MODES:
        log = launch(runner, guest, root / f"audit-{mode}", mode, root / "cache", audit=True)
        read_times(log, args.iterations, args.samples, control, args.suite)
        if mode in ("fast", "prefix", "loops"):
            row = re.search(r"loop-profile region_guest_ops=(\d+)", log)
            require(row and int(row[1]) > 0, f"missing {mode} step count")
            counts = dict(re.findall(r"loop-kernel (\w+) guest_ops=(\d+)", log))
            if mode == "loops" and args.suite == "assembly":
                required = {"scan", "multiply", "table", "transfer", "reduction", "chase",
                            "registers", "packed", "ring", "diamond", "leaf"}
                require(required <= counts.keys(), f"missing kernels {required - counts.keys()}")
            if mode != "loops":
                require(not counts, f"unexpected interpreter kernels in {mode}")
            executed = {k: int(v) for k, v in counts.items()}
            require(sum(executed.values()) <= int(row[1]), "more loop ops than guest steps")
            coverage[mode] = {"steps": int(row[1]), "loop_ops": executed}
        else:
            row = re.search(r"guest instrs (\d+): aot (\d+) .*?runtime_jit (\d+) ", log)
            compiles = re.search(r"runtime_jit_compiles: (\d+) ", log)
            require(row and compiles, f"missing {mode} execution counters")
            total, aot, jit = map(int, row.groups())
            count = int(compiles[1])
            require(total > 0 and (aot, jit) == ((total, 0) if mode == "aot" else (0, total)),
                    f"{mode}: interpreted or wrong-tier guest instructions")
            require((count == 0) == (mode == "aot"), f"{mode}: unexpected JIT compilation count")
            coverage[mode] = {"steps": total, "compiles": count}
    require(len({row["steps"] for row in coverage.values()}) == 1, f"guest step counts differ {coverage}")
    return coverage


def main():
    release = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "aarch64-apple-darwin/release"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", choices=SUITES, default="assembly")
    parser.add_argument("--runner", type=Path, default=release / "port-runner")
    parser.add_argument("--iterations", type=int, default=1 << 20)
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--runs", type=int, default=len(MODES))
    parser.add_argument("--out-root", type=Path, default=Path("out/bench-nojit"))
    parser.add_argument("--oracle", action="store_true", help="check every result with Rosetta")
    args = parser.parse_args()
    if args.runs < 1 or not 1 <= args.samples <= 64 or not 0 < args.iterations <= 2**31 or args.iterations % STRIDE:
        parser.error(f"need positive runs, 1..64 samples, and a positive multiple of {STRIDE} iterations up to 2**31")
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    runner = args.runner.resolve()
    guest = build(root / "guest", args.iterations, args.samples, args.oracle, args.suite)
    names = cases(args.suite)
    control = {}
    if args.oracle:
        for line in (guest.parent / "control.txt").read_text().splitlines():
            key, value = line.split()
            control[key] = int(value)
        require(set(control) == set(names), "incomplete oracle coverage")
    launch(runner, guest, root / "prewarm", "aot", root / "cache", prewarm=True)
    coverage = audit_modes(root, runner, guest, args, control)
    print(f"Audit {coverage}", flush=True)
    timings = defaultdict(list)
    runs = []
    modes = list(MODES)
    for i in range(args.runs):
        order = modes[i % len(modes):] + modes[:i % len(modes)]
        runs.append({})
        for mode in order:
            print(f"Round {i + 1}/{args.runs} {mode}", flush=True)
            log = launch(runner, guest, root / f"run-{i}-{mode}", mode, root / "cache")
            run = read_times(log, args.iterations, args.samples, control, args.suite)
            timings[mode].append(run)
            runs[-1][mode] = run
        (root / "samples.json").write_text(json.dumps(runs, indent=2) + "\n")
    print("Median ns per inner iteration, including outer loop overhead")
    print(f"{'Case':<12}" + "".join(f"{name:>10}" for name in modes) + "  fast/loops  loops/JIT")
    summary = {}
    for name in names:
        row = {m: median(v for sample in timings[m] for v in sample[name]) for m in modes}
        speed = row["fast"] / row["loops"]
        ratio = row["loops"] / row["jit"]
        print(f"{name:<12}" + "".join(f"{v:>10.3f}" for v in row.values())
              + f"{speed:>11.2f}x{ratio:>10.2f}x")
        summary[name] = dict(row, speedup=speed, relative_to_jit=ratio)
    report = dict(suite=args.suite, iterations=args.iterations, samples=args.samples, runs=args.runs, oracle=args.oracle,
                  results=control, coverage=coverage, median_ns_per_iteration=summary)
    (root / "results.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
