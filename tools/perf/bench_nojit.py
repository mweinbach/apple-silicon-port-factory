#!/usr/bin/env python3
"""Compare the production interpreter, live JIT and verified AOT on identical x86 loops.

Each fresh process runs one warm-up round before timing in the guest. Each
row of a round contains a QPC reading, a second reading, and the x86 return value.
Startup, disk reads, PE loading, compilation and result formatting are excluded.
"""

import argparse
from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
from statistics import geometric_mean, median
import subprocess
import tempfile

from loop_fixtures import (COPY_SUITES, DEFAULT_ELEMENTS, ELEMENT_COUNTS, LIBRARIES, LIBRARY_OPTS, SQLITE_SUITES,
                           SUITES, build, cases, copy_control, payload_bytes, zlib_control, zlib_files)
import sqlite_fixture
import zstd_fixture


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


def digest(path):
    sha = hashlib.sha256()
    with path.open("rb") as data:
        for block in iter(lambda: data.read(1024 * 1024), b""):
            sha.update(block)
    return sha.hexdigest()


def read_control(text, names):
    control = {}
    for line in text.splitlines():
        fields = line.split()
        require(len(fields) == 2 and fields[0] not in control, "duplicate or invalid oracle output")
        name, value = fields
        require(value.isascii() and value.isdecimal() and int(value) < 2**64, "invalid oracle result")
        control[name] = int(value)
    require(set(control) == set(names), "incomplete or unexpected oracle coverage")
    return control


def read_times(log: str, iterations: int, samples: int, control: dict, suite="assembly") -> dict:
    return read_kernel_times(log, iterations, samples, control, cases(suite))


def read_kernel_times(log, iterations, samples, control, names):
    packets = re.findall(r"^TIMING01([0-9A-F]+)\r?$", log, re.MULTILINE)
    require(len(packets) == log.count("TIMING01") == 1, "invalid or duplicated guest timing packet")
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


def live_blocks(log):
    rows = re.findall(r"\b(\d+)/(\d+) blocks live [^\n]*? (\d+) verify mismatches \((\d+) verified\)", log)
    require(len(rows) == 1 and log.count("blocks live") == 1, "missing or duplicated AOT registration")
    live, total, mismatches, checked = map(int, rows[0])
    require(live == total == checked > 0 and mismatches == 0, "incomplete live or verified AOT coverage")
    return total


def mode_environment(folder, mode, cache, *, audit=False):
    """Explicit guest runtime settings shared by timing and counter runs."""
    jt, aot, prefix, loops = MODES["loops" if mode == "hw-tso" else mode]
    return dict(
        AW2_JIT=str(jt), AW2_JIT_HOT="1", PORT_AOT=str(aot), PORT_AOT_OPT="1", PORT_JIT_OPT="13",
        PORT_JIT_TSO="1", PORT_JIT_TSO_VEC="1", PORT_JIT_TSO_MEMCPY="1", PORT_JIT_FAST_NAN="0",
        PORT_INTERP_HW_TSO=str(int(mode == "hw-tso")),
        PORT_JIT_BUDGET_LIGHT="0", PORT_INTERP_ARM64=str(prefix),
        PORT_INTERP_LOOPS=str(loops), PORT_INTERP_LOOP_STATS=str(int(audit and not jt)),
        PORT_LOG_DIR=str(folder), PORT_HEADLESS="1", PORT_AOT_THREADS="1",
        PORT_AOT_DIR=str(cache), TRANSLATOR_HOME=str(folder / "home"),
        PORT_AOT_VERIFY=str(aot), PORT_AOT_STRICT="report" if jt and audit else "off",
    )


def clean_environment():
    return {k: v for k, v in os.environ.items() if not k.startswith(("PORT_", "AW2_"))}


def validate_run(log, mode, folder):
    jt, aot, _, _ = MODES[mode]
    require(re.findall(r"entry point returned (\S+)", log) == ["0"], f"{folder}: guest failed")
    if not jt:
        require("translator disabled (AW2_JIT=0)" in log, f"{folder}: JIT active")
    else:
        require("translator enabled" in log, f"{folder}: translator disabled")
    if aot:
        live_blocks(log)
    elif "blocks live" in log:
        raise RuntimeError(f"{folder}: unexpected AOT cache")


def launch(runner, guest, folder, mode, cache, *, prewarm=False, audit=False):
    folder.mkdir()
    env = clean_environment()
    env.update(mode_environment(folder, mode, cache, audit=audit))
    cmd = [runner, "--pe", guest] + (["--prewarm-aot"] if prewarm else [])
    with (folder / "stdout").open("wb") as out, (folder / "stderr").open("wb") as err:
        p = subprocess.run(cmd, env=env, stdout=out, stderr=err, timeout=240)
    require(p.returncode == 0, f"{folder}: runner exited {p.returncode}")
    log = (folder / "port-runner.log").read_text()
    if prewarm:
        require(re.search(r"built [1-9]\d* blocks", log), f"{folder}: no prewarm")
        return log
    validate_run(log, "loops" if mode == "hw-tso" else mode, folder)
    return log


def image_layout(log):
    """Record PE placement separately from correctness and instruction counts."""
    # Older runners can omit the load record. Missing evidence is not
    # proof that a guest ran at its preferred address.
    marker = "module loops.exe ("
    if marker not in log:
        return None
    rows = re.findall(r"module loops\.exe \(base=(0x[\da-fA-F]+), preferred=(0x[\da-fA-F]+)\)", log)
    require(len(rows) == log.count(marker) == 1, "missing or duplicate guest image addresses")
    base, preferred = (int(value, 16) for value in rows[0])
    require(0 < base < 2**64 and 0 <= preferred < 2**64, "invalid guest image address")
    return {"base": hex(base), "preferred": hex(preferred)}


def interpreter_coverage(log, mode, suite):
    rows = re.findall(r"loop-profile region_guest_ops=(\d+)", log)
    require(len(rows) == 1 and int(rows[0]) > 0, f"missing or duplicate {mode} step count")
    steps = int(rows[0])
    counters = re.findall(r"loop-kernel (\w+) guest_ops=(\d+)", log)
    counts = dict(counters)
    require(len(counters) == len(counts) and all(int(v) > 0 for v in counts.values()),
            f"{mode}: invalid loop counters")
    if mode == "loops" and suite == "assembly":
        required = {"scan", "multiply", "table", "transfer", "reduction", "chase",
                    "registers", "packed", "ring", "diamond", "leaf", "row_scan"}
        require(required <= counts.keys(), f"missing kernels {required - counts.keys()}")
    if mode == "loops" and suite == "transfers":
        require({"transfer", "vector_transfer"} <= counts.keys(), "missing transfer kernels")
    if mode != "loops":
        require(not counts, f"unexpected interpreter kernels in {mode}")
    executed = {k: int(v) for k, v in counts.items()}
    require(sum(executed.values()) <= steps, "more loop ops than guest steps")
    result = {"steps": steps, "loop_ops": executed}
    # Older runners lack this diagnostic. Never add table links to
    # guest_ops a second time or silently accept a partial receipt.
    if "loop-scalar " in log:
        rows = re.findall(r"loop-scalar table_entries=(\d+) table_links=(\d+)\b", log)
        require(mode == "loops" and len(rows) == log.count("loop-scalar ") == 1, "invalid scalar table counters")
        entries, links = map(int, rows[0])
        require(entries > 0 and links <= executed.get("scalar_link", 0), "inconsistent scalar table counters")
        result["scalar"] = {"table_entries": entries, "table_links": links}
    return result


def compiled_coverage(log, mode):
    rows = re.findall(r"guest instrs (\d+): aot (\d+) .*?runtime_jit (\d+) ", log)
    compiles = re.findall(r"runtime_jit_compiles: (\d+) ", log)
    require(len(rows) == log.count("guest instrs ") == len(compiles) == log.count("runtime_jit_compiles:") == 1,
            f"missing or duplicate {mode} execution counters")
    total, aot, jit = map(int, rows[0])
    count = int(compiles[0])
    require(total > 0 and (aot, jit) == ((total, 0) if mode == "aot" else (0, total)),
            f"{mode}: interpreted or wrong-tier guest instructions")
    require((count == 0) == (mode == "aot"), f"{mode}: unexpected JIT compilation count")
    result = {"steps": total, "compiles": count}
    if mode == "aot":
        result["verified_blocks"] = live_blocks(log)
    return result


def audit_modes(root, runner, guest, args, control):
    coverage, layouts = {}, {}
    for mode in MODES:
        log = launch(runner, guest, root / f"audit-{mode}", mode, root / "cache", audit=True)
        read_times(log, args.iterations, args.samples, control, args.suite)
        layouts[mode] = image_layout(log)
        if mode in ("fast", "prefix", "loops"):
            coverage[mode] = interpreter_coverage(log, mode, args.suite)
        else:
            coverage[mode] = compiled_coverage(log, mode)
    require(len({row["steps"] for row in coverage.values()}) == 1, f"guest step counts differ {coverage}")
    return coverage, layouts


def comparison(summary, runs, coverage):
    """Weight cases equally, and pair processes from the same rotation."""
    pairs = []
    for run in runs:
        def ratio(a, b):
            return geometric_mean(median(run[a][case]) / median(run[b][case]) for case in summary)

        pairs.append({"fast_over_loops": ratio("fast", "loops"),
                      "loops_over_jit": ratio("loops", "jit"),
                      "aot_over_jit": ratio("aot", "jit")})
    totals = coverage["loops"]
    return dict(
        cases=len(summary),
        faster_than_fast=sum(r["loops"] < r["fast"] for r in summary.values()),
        within_2x_jit=sum(r["loops"] <= 2 * r["jit"] for r in summary.values()),
        loop_step_fraction=sum(totals["loop_ops"].values()) / totals["steps"],
        paired_geomeans=pairs,
        median_paired_geomeans={key: median(pair[key] for pair in pairs) for key in pairs[0]},
    )


def saved_workload(folder):
    """Read the inputs of a completed run. Never reuse its timings or AOT cache."""
    report = json.loads((folder / "results.json").read_text())
    guest = folder / "guest" / "loops.exe"
    suite, elements = report["suite"], report["elements"]
    iterations, samples = report["iterations"], report["samples"]
    require(suite in SUITES and type(elements) is int and elements in ELEMENT_COUNTS, "unknown reference workload")
    require(type(iterations) is int and 0 < iterations <= 2**31 and iterations % elements == 0
            and type(samples) is int and 1 <= samples <= 64, "invalid reference sample configuration")
    if "library_opt" in report:
        require(suite in LIBRARIES and report["library_opt"] in LIBRARY_OPTS, "invalid reference library optimization")
    control, names = report["results"], cases(suite)
    require(set(control) == set(names) and all(type(v) is int and 0 <= v < 2**64 for v in control.values()),
            "incomplete or invalid reference results")
    require(type(report["oracle"]) is bool, "invalid reference oracle setting")
    if suite == "transfers" or suite in COPY_SUITES:
        require(control == copy_control(suite, elements, iterations), "saved copy digest differs from input")
    if report["oracle"]:
        require(read_control((guest.parent / "control.txt").read_text(), names) == control,
                "saved x86 results differ from the report")
    require(set(report["coverage"]) == set(MODES), "incomplete reference coverage")
    expected = report["coverage"]["loops"]["steps"]
    require(type(expected) is int and expected > 0 and all(
        type(row["steps"]) is int and row["steps"] == expected for row in report["coverage"].values()
    ), "inconsistent reference instruction counts")
    require(digest(guest) == report["sha256"]["guest"], "saved guest changed")
    return report, guest


def build_workload(root, args):
    inputs = {}
    if args.zlib_source:
        lib = args.zlib_source.resolve()
        inputs = {f.name: f for f in zlib_files(lib) + sorted(lib.glob("*.h"))}
    if args.zstd_lib:
        lib = args.zstd_lib.resolve()
        headers = [f for d in (lib, lib / "common", lib / "decompress") for f in sorted(d.glob("*.h"))]
        inputs = {str(f.relative_to(lib)): f for f in zstd_fixture.files(lib) + headers}
    if args.sqlite_source:
        inputs = {f.name: f for f in sqlite_fixture.files(args.sqlite_source)}
    sources = {name: digest(f) for name, f in inputs.items()}
    guest = build(root / "guest", args.iterations, args.samples, args.oracle,
                  args.suite, args.elements, args.zlib_source, args.zstd_lib, args.sqlite_source,
                  library_opt=args.library_opt)
    if sources:
        require(sources == {name: digest(f) for name, f in inputs.items()}, "external source changed during compilation")
    names = cases(args.suite)
    control = zlib_control(args.elements, args.iterations) if args.suite == "zlib" else {}
    if args.suite == "transfers" or args.suite in COPY_SUITES:
        control = copy_control(args.suite, args.elements, args.iterations)
    if args.suite == "zstd":
        control = zstd_fixture.control(payload_bytes(args.elements)[:args.elements], args.iterations)
    if args.suite == "sqlite":
        control = sqlite_fixture.control(args.elements, args.iterations)
    if args.suite == "sqlite-order":
        control = sqlite_fixture.order_control(args.elements, args.iterations)
    if args.oracle:
        native = read_control((guest.parent / "control.txt").read_text(), names)
        require(not control or control == native, "reference and independent x86 build disagree")
        control = native
    return guest, sources, control


def replay_workload(root, reference, original):
    # Copy only the verified inputs. The new run is self-contained and can
    # be used by the same reporting and paired comparison tools.
    guest = root / "guest" / "loops.exe"
    guest.parent.mkdir()
    shutil.copyfile(original, guest)
    require(digest(guest) == reference["sha256"]["guest"], "guest changed during copy")
    if reference["oracle"]:
        dst = guest.parent / "control.txt"
        shutil.copyfile(original.parent / "control.txt", dst)
        require(read_control(dst.read_text(), cases(reference["suite"])) == reference["results"],
                "saved x86 results changed during copy")
    sources = reference["sha256"].get(reference["suite"] + "_sources", {})
    return guest, sources, reference["results"].copy()


def main():
    default_runner = os.environ.get("PORT_RUNNER") or shutil.which("port-runner")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", choices=SUITES, help="new guest program (default assembly)")
    parser.add_argument("--replay", type=Path, metavar="RUN",
                        help="reuse the guest and saved controls from a completed bench_nojit run")
    parser.add_argument("--zlib-source", type=Path, help="unmodified zlib source directory for --suite zlib")
    parser.add_argument("--zstd-lib", type=Path, help="unmodified Zstandard lib directory for --suite zstd")
    parser.add_argument("--sqlite-source", type=Path, help="SQLite amalgamation directory for sqlite or sqlite-order")
    parser.add_argument("--library-opt", choices=LIBRARY_OPTS,
                        help="C optimization level for library guests and x86 controls (default O2)")
    parser.add_argument(
        "--runner",
        type=Path,
        default=Path(default_runner) if default_runner else Path("out/port-runner"),
    )
    parser.add_argument("--iterations", type=int, help="iterations per sample (default 1048576, SQLite at least 16384)")
    parser.add_argument("--elements", type=int, choices=ELEMENT_COUNTS,
                        help="elements per call, except the fixed 16-byte short scan")
    parser.add_argument("--samples", type=int, help="samples per process (default 5)")
    parser.add_argument("--runs", type=int, default=len(MODES))
    parser.add_argument("--out-root", type=Path, default=Path("out/bench-nojit"))
    parser.add_argument("--oracle", action="store_true", help="check every result with Rosetta")
    args = parser.parse_args()
    reference = None
    if args.replay:
        if (args.suite or args.elements is not None or args.iterations is not None or args.samples is not None
                or args.oracle or args.zlib_source or args.zstd_lib or args.sqlite_source or args.library_opt):
            parser.error("--replay takes its suite, sources, controls and sample settings from the saved run")
        reference, original = saved_workload(args.replay)
        args.suite, args.elements = reference["suite"], reference["elements"]
        args.iterations, args.samples = reference["iterations"], reference["samples"]
        args.oracle = reference["oracle"]
        args.library_opt = reference.get("library_opt")
    else:
        args.suite = args.suite or "assembly"
        if args.suite in LIBRARIES:
            args.library_opt = args.library_opt or "O2"
        elif args.library_opt:
            parser.error("--library-opt requires a zlib, zstd or SQLite guest")
        args.elements = args.elements if args.elements is not None else DEFAULT_ELEMENTS
        args.samples = args.samples if args.samples is not None else 5
        if args.iterations is None:
            args.iterations = max(args.elements, 16384) if args.suite in SQLITE_SUITES else 1 << 20
        if (args.suite == "zlib") != (args.zlib_source is not None):
            parser.error("--suite zlib and --zlib-source must be specified together")
        if (args.suite == "zstd") != (args.zstd_lib is not None):
            parser.error("--suite zstd and --zstd-lib must be specified together")
        if (args.suite in SQLITE_SUITES) != (args.sqlite_source is not None):
            parser.error("select sqlite or sqlite-order together with --sqlite-source")
    if args.runs < 1 or not 1 <= args.samples <= 64 or not 0 < args.iterations <= 2**31 or args.iterations % args.elements:
        parser.error(f"need positive runs, 1..64 samples, and a positive multiple of {args.elements} iterations up to 2**31")
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    runner = args.runner.resolve()
    require(
        runner.is_file(),
        f"missing {runner}; build with `scripts/build_port_runner.sh --release --db <isolated-dir> -o out/port-runner`, set PORT_RUNNER, or pass --runner",
    )
    if reference is None:
        guest, sources, control = build_workload(root, args)
    else:
        guest, sources, control = replay_workload(root, reference, original)
    names = cases(args.suite)
    hashes = {"runner": digest(runner), "guest": digest(guest)}
    pre = launch(runner, guest, root / "prewarm", "aot", root / "cache", prewarm=True)
    coverage, audit_layouts = audit_modes(root, runner, guest, args, control)
    if reference is not None:
        require(coverage["loops"]["steps"] == reference["coverage"]["loops"]["steps"],
                "replayed instruction count changed")
    blocks = coverage["aot"]["verified_blocks"]
    require(re.findall(r"built (\d+) blocks", pre) == [str(blocks)], "prewarm and replay block counts differ")
    print(f"Audit {coverage}", flush=True)
    timings = defaultdict(list)
    runs, layouts = [], []
    modes = list(MODES)
    for i in range(args.runs):
        order = modes[i % len(modes):] + modes[:i % len(modes)]
        runs.append({})
        layouts.append({})
        for mode in order:
            print(f"Round {i + 1}/{args.runs} {mode}", flush=True)
            log = launch(runner, guest, root / f"run-{i}-{mode}", mode, root / "cache")
            if mode == "aot":
                require(live_blocks(log) == blocks, "timed run has a different AOT block count")
            run = read_times(log, args.iterations, args.samples, control, args.suite)
            layouts[-1][mode] = image_layout(log)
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
    require(hashes == {"runner": digest(runner), "guest": digest(guest)}, "runner or guest changed during timing")
    if sources:
        hashes[f"{args.suite}_sources"] = sources
    stats = comparison(summary, runs, coverage)
    print(f"Faster than FastOp {stats['faster_than_fast']}/{len(names)}, "
          f"within 2x JIT {stats['within_2x_jit']}/{len(names)}, "
          f"specialized guest steps {stats['loop_step_fraction']:.2%}")
    print("Median paired geometric means", stats["median_paired_geomeans"])
    report = dict(suite=args.suite, elements=args.elements, iterations=args.iterations,
                  samples=args.samples, runs=args.runs, oracle=args.oracle,
                  image_layouts={"audit": audit_layouts, "runs": layouts},
                  results=control, coverage=coverage, median_ns_per_iteration=summary, comparison=stats, sha256=hashes)
    if args.library_opt:
        report["library_opt"] = args.library_opt
    if reference is not None:
        report["replayed_from_runner"] = reference["sha256"]["runner"]
    (root / "results.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
