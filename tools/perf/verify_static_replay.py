#!/usr/bin/env python3
"""Verify a signed macOS rebuild after a computed guest jump misses static discovery.

The generated x86-64 PE reaches a loop at a computed address, without a
pointer table, unwind entry, direct jump or reference to the loop's label.
Only typed RVA observations travel from the first run to the rebuild.
"""

import argparse
import json
from pathlib import Path
from statistics import median
import subprocess
import tempfile

from bench_nojit import digest, launch, read_kernel_times, require
from bench_static_aot import audit, changed_entry, check_static
from build_static_runner import BUILD_ROOT, build, environment, run, verify_signature
from loop_fixtures import timing_driver


ITERATIONS = 262144
SAMPLES = 5
NAME = "scramble"
# Each timer call executes the seven-instruction indirect jump, eight
# instructions per turn and RET. The driver prints 1 + 3 * calls words,
# each in exactly 213 instructions regardless of timestamp digits.
CALLS = SAMPLES + 1
STEPS = 8 + CALLS * (9 + 7 + 8 * ITERATIONS + 1) + 3 + (1 + 3 * CALLS) * 213 + 13


def generate(folder):
    folder.mkdir()
    body = f"""
        .data
    delta: .short 1
        .text
        .p2align 8, 0xcc
    bench_{NAME}:
        mov ecx, {ITERATIONS}
        mov eax, 0x12345678
        lea r10, [rip + bench_{NAME}]
        movzx edx, word ptr [rip + delta]
        rol dx, 8
        add r10, rdx
        jmp r10
        .p2align 8, 0xcc
    hidden:
        mov edx, eax
        imul eax, eax, 1664525
        shr edx, 3
        xor eax, edx
        rol eax, 5
        add eax, 1013904223
        dec ecx
        jne hidden
        ret
    """
    (folder / "guest.S").write_text(timing_driver([NAME], SAMPLES) + body, encoding="ascii")
    subprocess.run(["zig", "cc", "-target", "x86_64-windows-gnu", "-nostdlib", "-Wl,--entry,mainCRTStartup",
                    "-Wl,--subsystem,console", "-o", "loops.exe", "guest.S", "-lkernel32"], cwd=folder,
                   check=True, timeout=120)
    value = 0x12345678
    for _ in range(ITERATIONS):
        mixed = (value * 1664525 & 0xffffffff) ^ (value >> 3)
        value = (((mixed << 5) | (mixed >> 27)) + 1013904223) & 0xffffffff
    return folder / "loops.exe", value


def verify(root, build_root, rounds):
    guest, expected = generate(root / "guest")
    before = root / "before"
    before.mkdir()
    builds = {"partial": build(guest, before, build_root)}
    modes = ("partial", "static", "jit")
    runners = {"partial": before / "static-runner", "jit": before / "control-runner",
               "static": root / "after/static-runner"}
    coverage = {}

    def execute(mode, dest, check):
        if mode == "jit":
            log = launch(runners[mode], guest, dest, "jit", dest / "cache", audit=check)
            require("bound static AOT module" not in log, "signed code in JIT control")
        else:
            dest.mkdir()
            env = environment(dest)
            env.update(AW2_JIT_HOT="1", PORT_AOT_STRICT="report" if check else "off",
                       PORT_INTERP_LOOP_STATS=str(int(check)))
            run([runners[mode], "--pe", guest], env, dest / "output.log", timeout=120)
            log = (dest / "port-runner.log").read_text()
            check_static(log, builds[mode]["blocks"])
            require("skipping static AOT" not in log, "unexpected static rejection")
        require(not any((dest / "cache").rglob("*.aot")), f"{dest}: unexpected disk AOT")
        if check:
            coverage[mode] = audit(log, mode, STEPS)
        return read_kernel_times(log, ITERATIONS, SAMPLES, {NAME: expected}, [NAME])[NAME]

    execute("jit", root / "audit-jit", True)
    execute("partial", root / "audit-partial", True)
    interpreted = coverage["partial"]["interp_fast"] + coverage["partial"]["interp_generic"]
    require(interpreted == (8 * ITERATIONS + 1) * CALLS, "miss was not the computed loop and return")
    # Strict accounting single-steps misses and would teach the compiler
    # every interior IP. Train in a fresh, ordinary non-instrumented run.
    execute("partial", root / "training", False)
    replay = [root / "training/cache"]
    stale = root / "stale"
    stale.mkdir()
    changed = root / "changed/loops.exe"
    changed.parent.mkdir()
    changed.write_bytes(changed_entry(guest.read_bytes()))
    try:
        build(changed, stale, build_root, replay_from=replay)
    except RuntimeError as exc:
        require("no matching executable replay" in str(exc), f"unexpected build failure: {exc}")
        require(not (stale / "static-runner").exists(), "stale replay reached the linker")
    else:
        raise RuntimeError("changed guest accepted stale replay")

    after = root / "after"
    after.mkdir()
    builds["static"] = build(guest, after, build_root, replay_from=replay)
    require(builds["static"]["blocks"] == builds["partial"]["blocks"] + 2,
            "expected just the loop and its return as new entry points")
    require(builds["static"]["sha256"]["guest"] == builds["partial"]["sha256"]["guest"],
            "PE changed between builds")
    execute("static", root / "audit-static", True)
    print(f"Rebuilt {builds['partial']['blocks']} to {builds['static']['blocks']} blocks, "
          f"{interpreted} fallback instructions to zero, stale training refused", flush=True)
    runs = []
    for i in range(rounds):
        order = modes[i % len(modes):] + modes[:i % len(modes)]
        runs.append({m: execute(m, root / f"run-{i}-{m}", False) for m in order})
    for mode, binary in runners.items():
        verify_signature(binary)
        hashes = builds["partial" if mode == "jit" else mode]["sha256"]
        require(digest(binary) == hashes["control" if mode == "jit" else "linked"], "runner changed")
        require(digest(guest) == hashes["guest"], "guest changed")
    ratios = {m: median(median(row[m]) / median(row["jit"]) for row in runs) for m in modes}
    report = dict(builds=builds, coverage=coverage, iterations=ITERATIONS, samples=SAMPLES,
                  expected=expected, runs=runs, time_over_jit=ratios)
    (root / "results.json").write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    print(f"Median paired time vs JIT, first build {ratios['partial']:.3f}x, rebuilt {ratios['static']:.3f}x")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-root", type=Path, default=Path("out/verify-static-replay"))
    parser.add_argument("--build-root", type=Path, default=BUILD_ROOT)
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 3 or args.rounds % 3:
        parser.error("use a positive multiple of three rounds to balance the process order")
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    verify(root, args.build_root, args.rounds)


if __name__ == "__main__":
    main()
