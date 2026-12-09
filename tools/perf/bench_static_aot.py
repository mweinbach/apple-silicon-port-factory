#!/usr/bin/env python3
"""Compare prelinked ARM64 code with the live JIT in alternating macOS processes.

Supply a completed bench_nojit.py --oracle run directory. The tool reuses the
generated PE and x86 control results, builds a fresh pair of runners, and
refuses timing if a modified copy of the guest can run the stale static code.
"""

import argparse
import json
from pathlib import Path
import re
from statistics import geometric_mean, median
import struct
import tempfile

from bench_nojit import digest, launch, read_control, read_times, require
from build_static_runner import BUILD_ROOT, build, check_layout, environment, parse_base, run, verify_signature
from loop_fixtures import cases
from summarize_nojit import combine, read


def changed_entry(original):
    """Patch only a disposable copy of the generated PE. Keep base, size and name."""
    def get(fmt, pos):
        require(0 <= pos <= len(original) - struct.calcsize(fmt), "truncated PE header")
        return struct.unpack_from(fmt, original, pos)[0]

    nt = get("<I", 60)
    require(original[:2] == b"MZ" and original[nt:nt + 4] == b"PE\0\0" and get("<H", nt + 4) == 0x8664,
            "expected x86-64 Windows fixture")
    opt = get("<H", nt + 20)
    require(opt >= 64 and get("<H", nt + 24) == 0x20b, "expected PE32+ header")
    entry = get("<I", nt + 40)
    first = nt + 24 + opt
    count = get("<H", nt + 6)
    end = first + count * 40
    require(0 < count <= 96 and end <= len(original), "bad PE section table")
    patch = bytes.fromhex("b8 25 00 00 00 c3")  # mov eax, 37 / ret
    offsets = []
    for section in range(first, end, 40):
        size, rva, raw_size, ptr = struct.unpack_from("<4I", original, section + 8)
        if rva <= entry and entry + len(patch) <= rva + min(size, raw_size):
            require(get("<I", section + 36) & 0x20000000 and end <= ptr <= len(original) - raw_size,
                    "entry does not map to executable file bytes")
            offsets.append(ptr + entry - rva)
    require(len(offsets) == 1, "missing or ambiguous entry section")
    pos = offsets[0]
    result = original[:pos] + patch + original[pos + len(patch):]
    require(result != original, "negative control did not change the guest")
    return result


def check_static(log, blocks, changed=False):
    require(log.count("PORT_EXEC_MODE=static-aot; MAP_JIT disabled") == 1, "missing no-JIT policy")
    require("blocks live" not in log and "translator enabled" in log, "unexpected disk cache or disabled dispatch")
    bindings = re.findall(r"bound static AOT module loops\.exe at \S+ \((\d+) blocks,", log)
    require(len(bindings) == log.count("bound static AOT module "), "unexpected or malformed binding")
    dispatch = "initialized zero-MAP_JIT static-AOT dispatch" in log
    mismatch = "image hash mismatch" in log
    if changed:
        require(mismatch and not bindings and not dispatch and "TIMING01" not in log,
                "stale guest used the prelinked object")
    else:
        require(not mismatch and bindings == [str(blocks)] and blocks > 0 and dispatch,
                "static object missing or incomplete")
    require(re.findall(r"entry point returned (\S+)", log) == ["37" if changed else "0"],
            "wrong guest exit")


def audit(log, mode, expected_steps):
    rows = re.findall(r"guest instrs (\d+): ([^\n]+)", log)
    compiles = re.findall(r"runtime_jit_compiles: (\d+) ", log)
    require(len(rows) == len(compiles) == 1 and log.count("aot-strict summary (mode=report)") == 1,
            "missing or duplicate counters")
    count, fields = rows[0]
    total = int(count)
    labels = ["aot", "runtime_jit", "interp_fast", "interp_generic", "interp_mmx", "soft_fp", "traps"]
    values = re.findall(r"(\w+) (\d+) \([\d.]+%\)", fields)
    require(total > 0 and [name for name, _ in values] == labels, "incomplete execution counters")
    counters = {name: int(n) for name, n in values}
    require(sum(counters.values()) == total, "execution counts do not balance")
    compiled = int(compiles[0])
    interpreted = counters["interp_fast"] + counters["interp_generic"]
    if mode == "changed":
        # Some fixtures run guest TLS callbacks before the two-instruction entry point.
        require(total >= 2 and interpreted == total,
                "changed PE did not run in the interpreter")
    elif mode == "partial":
        require(0 < interpreted < total and total == expected_steps == interpreted + counters["aot"],
                "expected both signed AOT execution and an interpreter miss")
    else:
        require(total == expected_steps == counters[{"jit": "runtime_jit", "static": "aot"}[mode]],
                f"{mode}: wrong tier or guest step count")
    require((compiled > 0) == (mode == "jit"), f"{mode}: unexpected compile count")
    if mode != "jit":
        require(re.findall(r"loop-profile region_guest_ops=(\d+)", log) == [str(interpreted)],
                f"{mode}: inconsistent interpreter total")
    return dict(steps=total, compiles=compiled, **counters)


def measure(folder, root, build_root, rounds, exe_base=None):
    report, samples = read(folder)
    combine([(report, samples)])  # Insist on the complete original five-mode audit.
    suite = report["suite"]
    original = folder / "guest/loops.exe"
    names = cases(suite)
    control = read_control((original.parent / "control.txt").read_text(), names)
    require(report["oracle"] is True and control == report["results"], "need a matching x86 oracle")
    # The loader recursively discovers bundled DLLs under the PE's parent.
    # Keep the runner's generated virtual Windows roots outside that tree.
    guest = root / "guest/loops.exe"
    guest.parent.mkdir()
    guest.write_bytes(original.read_bytes())
    built = build(guest, root, build_root, exe_base=exe_base)
    hashes = built["sha256"]
    require(hashes["guest"] == report["sha256"]["guest"] and built["objects"] == 1
            and built["blocks"] == report["coverage"]["aot"]["verified_blocks"], "unexpected PE or block count")
    expected = report["coverage"]["jit"]["steps"]
    runners = {"jit": root / "control-runner", "static": root / "static-runner"}
    changed = root / "changed/loops.exe"
    changed.parent.mkdir()
    changed.write_bytes(changed_entry(guest.read_bytes()))
    coverage = {}

    def execute(mode, dest, check):
        if mode == "jit":
            log = launch(runners[mode], guest, dest, mode, dest / "cache", audit=check)
            require("bound static AOT module" not in log, "static binding in JIT control")
        else:
            dest.mkdir()
            env = environment(dest)
            env.update(AW2_JIT_HOT="1", PORT_AOT_STRICT="report" if check else "off",
                       PORT_INTERP_LOOP_STATS=str(int(check)))
            negative = mode == "changed"
            run([runners["static"], "--pe", changed if negative else guest], env, dest / "output.log",
                timeout=240, expected=37 if negative else 0)
            log = (dest / "port-runner.log").read_text()
            if exe_base is not None:
                check_layout(log, guest, exe_base)
            check_static(log, built["blocks"], negative)
        require(not any((dest / "cache").rglob("*.aot")), f"{dest}: disk AOT appeared")
        if check:
            coverage[mode] = audit(log, mode, expected)
        if mode != "changed":
            return read_times(log, report["iterations"], report["samples"], control, suite)

    for mode in ("changed", "static", "jit"):
        execute(mode, root / f"audit-{mode}", True)
    print(f"Audited {built['blocks']} signed blocks, {expected} guest instructions, stale object refused", flush=True)
    runs, ratios = [], []
    for i in range(rounds):
        modes = ("jit", "static") if i % 2 == 0 else ("static", "jit")
        pair = {m: execute(m, root / f"run-{i}-{m}", False) for m in modes}
        runs.append(pair)
        ratio = geometric_mean(median(pair["static"][n]) / median(pair["jit"][n]) for n in names)
        ratios.append(ratio)
        print(f"Pair {i + 1}/{rounds} static/JIT {ratio:.4f}", flush=True)
        (root / "samples.json").write_text(json.dumps(runs, indent=2) + "\n")
    for mode, runner in runners.items():
        verify_signature(runner)
        require(digest(runner) == hashes["linked" if mode == "static" else "control"], "runner changed")
    require(digest(guest) == digest(original) == hashes["guest"]
            and changed.read_bytes() == changed_entry(guest.read_bytes()), "guest changed")
    medians = {}
    for name in names:
        row = {mode: median(x for p in runs for x in p[mode][name]) for mode in runners}
        medians[name] = dict(row, static_over_jit=row["static"] / row["jit"])
        print(f"{name:20s} JIT {row['jit']:10.3f}  static {row['static']:10.3f}  {row['static']/row['jit']:.3f}x")
    summary = dict(suite=suite, elements=report["elements"], iterations=report["iterations"],
                   samples=report["samples"], rounds=rounds, results=control, build=built, coverage=coverage,
                   median_ns_per_iteration=medians, paired_geomeans=ratios, static_over_jit=median(ratios))
    (root / "results.json").write_text(json.dumps(summary, indent=2, allow_nan=False) + "\n")
    print(f"Median paired static/JIT {median(ratios):.4f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="bench_nojit.py --oracle run directory")
    parser.add_argument("--out-root", type=Path, default=Path("out/bench-static-aot"))
    parser.add_argument("--build-root", type=Path, default=BUILD_ROOT)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--exe-base", type=parse_base, help="test a relocated static guest against the ordinary JIT")
    args = parser.parse_args()
    if args.rounds < 2 or args.rounds % 2:
        parser.error("use an even number of rounds to balance process order")
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    measure(args.run.resolve(), root, args.build_root, args.rounds, args.exe_base)


if __name__ == "__main__":
    main()
