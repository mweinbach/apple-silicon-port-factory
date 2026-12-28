#!/usr/bin/env python3
"""Exercise generated Windows programs in fresh processes and isolated AOT caches.

Build the native release port-runner binary first
(`scripts/build_port_runner.sh --release --db <isolated-dir> -o out/port-runner`).
Requires Zig. Pass --verifier PATH (for example, an external SIMD verifier) to run
the optional SIMD step; use --oracle on an Apple Silicon Mac with Rosetta installed
to check SIMD results independently. Save the per-process logs and machine-readable
results under out/.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from collections import Counter, defaultdict
from pathlib import Path

from bench_nojit import live_blocks
from translator_fixtures import generate


def require(condition: bool, message: str) -> None:
    if not condition:
        raise RuntimeError(message)


def run(cmd, env, log: Path, expected=0) -> None:
    with log.open("w") as stdout, log.with_suffix(".stderr").open("w") as stderr:
        proc = subprocess.run(cmd, env=env, stdout=stdout, stderr=stderr, timeout=180)
    require(proc.returncode == expected, f"{log}: exit {proc.returncode}, expected {expected}")


def environment(folder: Path) -> dict:
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PORT_", "AW2_"))}
    env.update(
        PORT_AOT="1", PORT_AOT_THREADS="4", PORT_AOT_VERIFY="1", PORT_AOT_PCMAP="1",
        PORT_JIT_BUDGET_LIGHT="0", PORT_JIT_FAST_NAN="0", PORT_HEADLESS="1",
        PORT_AOT_DIR=str(folder / "cache"), TRANSLATOR_HOME=str(folder / "home"),
    )
    return env


def replay(runner: Path, guest: Path, folder: Path, mode: int, mask: int, steps: int,
           *, light: bool = False) -> dict:
    folder.mkdir()
    env = environment(folder)
    env.update(PORT_AOT_OPT=str(mode), PORT_JIT_OPT=str(mask), PORT_INTERP_ARM64="1",
               PORT_INTERP_LOOPS="0", PORT_JIT_BUDGET_LIGHT=str(int(light)))
    cmd = [runner, "--pe", guest]

    def launch(name, strict, *args, expected=0, **overrides):
        logs = folder / name
        logs.mkdir()
        phase = dict(env, PORT_LOG_DIR=str(logs), PORT_AOT_STRICT=strict, **overrides)
        run([*cmd, *args], phase, logs / "stdout.log", expected)
        return (logs / "port-runner.log").read_text()

    pre = launch("prewarm", "fail", "--prewarm-aot")
    found = re.search(r"built (\d+) blocks", pre)
    require(found and int(found[1]) > 0, f"{folder}: no blocks built")
    blocks = int(found[1])
    require(any((folder / "cache/pcmap").glob("*.pcmap")), f"{folder}: no PC map")
    if guest.stem == "decisions" and mode:
        joined = re.search(r"\b(\d+) conditional joins", pre)
        require(joined and int(joined[1]) == int(light), f"{folder}: unexpected conditional join count")
    if mode and guest.stem == "optbench":
        require(re.search(r"\b[1-9]\d* joined edges", pre), f"{folder}: no region formed")
    if mode and guest.stem == "layout":
        require("1 additional adjacent targets" in pre, f"{folder}: no layout change")
    if mode and guest.stem == "guarded":
        joined = re.search(r"\b(\d+) joined edges", pre)
        require(joined and int(joined[1]) >= 6, f"{folder}: missing guarded joins")
        require(re.search(r"\b[1-9]\d* branches resolved", pre), f"{folder}: carry still dynamic")

    # Fail mode terminates on fallback. Report mode separately proves the counters.
    for strict in ("fail", "report"):
        log = launch(strict, strict)
        require(live_blocks(log) == blocks, f"{folder}/{strict}: wrong live block count")
        for marker in (f"PORT_AOT_STRICT={strict}", "entry point returned 0\n"):
            require(marker in log, f"{folder}/{strict}: missing {marker}")
    require(f"guest instrs {steps}: aot {steps} (100.0000%)" in log, f"{folder}: guest count")
    require("runtime_jit_compiles: 0 " in log, f"{folder}: unexpected compilation")

    # Change only one codegen input at a time. A falsely accepted stale image
    # or an ineffective fail-mode check would return 0 instead of exit 87.
    if mode and mask and guest.stem == "layout":
        mismatches = [("PORT_AOT_OPT", 0)]
        mismatches.extend(("PORT_JIT_OPT", mask ^ bit) for bit in (1, 2, 4, 8))
        for key, value in mismatches:
            log = launch(f"miss-{key}-{value}", "fail", expected=87, **{key: str(value)})
            require("no cache for this build/knobs" in log and "aot-strict: FAIL" in log,
                    f"{folder}: no cache miss and fallback rejection for {key}={value}")
        # Changing an interpreter-only setting must keep the same
        # verified image usable with fallback disabled.
        for key, value in (("PORT_INTERP_ARM64", "0"), ("PORT_INTERP_LOOPS", "1"), ("PORT_INTERP_HW_TSO", "1")):
            log = launch(f"reuse-{key}", "fail", **{key: value})
            require(live_blocks(log) == blocks and "entry point returned 0\n" in log
                    and "PORT_AOT_STRICT=fail" in log,
                    f"{folder}: {key} changed cache eligibility")
    if light:
        # Under light accounting only the loop's backedge blocks are charged.
        # A full-accounting process must reject this image, even on the same PE.
        log = launch("miss-budget", "fail", expected=87, PORT_JIT_BUDGET_LIGHT="0")
        require("no cache for this build/knobs" in log and "aot-strict: FAIL" in log,
                f"{folder}: stale light-budget cache accepted")
        print(f"{folder.name} verified {blocks} blocks and {steps} charged slots", flush=True)
        return {"blocks": blocks, "charged_slots": steps}
    print(f"{folder.name} verified {blocks} blocks and {steps} guest instructions", flush=True)
    return {"blocks": blocks, "steps": steps}


def interpreter(runner: Path, guest: Path, folder: Path) -> dict:
    """Check the standalone interpreter in actual runner processes without JIT or AOT."""
    folder.mkdir()
    results = {}
    for prefix, loops in ((0, 0), (1, 0), (0, 1), (1, 1)):
        dest = folder / f"arm64-{prefix}-loops-{loops}"
        dest.mkdir()
        env = environment(dest)
        env.update(AW2_JIT="0", PORT_AOT="0", PORT_AOT_VERIFY="0", PORT_AOT_PCMAP="0",
                   PORT_INTERP_ARM64=str(prefix), PORT_INTERP_LOOPS=str(loops),
                   PORT_INTERP_LOOP_STATS="1", PORT_LOG_DIR=str(dest))
        run([runner, "--pe", guest], env, dest / "stdout.log")
        log = (dest / "port-runner.log").read_text()
        require("block translator disabled (AW2_JIT=0)" in log and "entry point returned 0\n" in log,
                f"{dest}: expected successful interpreter-only execution")
        require(not any((dest / "cache").glob("*.aot")), f"{dest}: unexpected compiled cache")
        counts = re.findall(r"loop-profile region_guest_ops=(\d+)", log)
        registers = re.findall(r"loop-kernel registers guest_ops=(\d+)", log)
        require(counts == ["6000009"], f"{dest}: wrong guest step count")
        if loops:
            require(len(registers) == 1 and 5_900_000 <= int(registers[0]) <= int(counts[0]),
                    f"{dest}: missing register loop execution")
        else:
            require("loop-kernel " not in log, f"{dest}: loop kernels ran while disabled")
        results[dest.name] = {"steps": int(counts[0]), "register_steps": int(registers[0]) if registers else 0}
    require(len({r["steps"] for r in results.values()}) == 1, "interpreter guest step counts differ")
    terminal = folder / "process-exit"
    terminal.mkdir()
    env = environment(terminal)
    env.update(AW2_JIT="0", PORT_AOT="0", PORT_INTERP_ARM64="0", PORT_INTERP_LOOPS="1",
               PORT_INTERP_LOOP_STATS="1", PORT_LOG_DIR=str(terminal))
    run([runner, "--pe", guest.with_name("exit.exe")], env, terminal / "stdout.log", expected=37)
    log = (terminal / "port-runner.log").read_text()
    require("block translator disabled (AW2_JIT=0)" in log and "blocks live" not in log,
            f"{terminal}: expected interpreter-only execution")
    require(re.findall(r"loop-profile region_guest_ops=(\d+)", log) == ["6000010"],
            f"{terminal}: missing steps at process exit")
    require(re.findall(r"loop-kernel registers guest_ops=(\d+)", log)
            == [str(results["arm64-0-loops-1"]["register_steps"])], f"{terminal}: wrong loop count")
    print("Interpreter passed all four settings and the terminal guest with translation disabled", flush=True)
    return {"jit": False, "aot": False, "settings_tested": results, "exit_process_steps": 6_000_010}


def simd(verifier: Path, guest: Path, folder: Path, oracle: bool) -> dict:
    folder.mkdir()
    env = environment(folder)
    env.update(PORT_AOT_OPT="1", PORT_JIT_OPT="15", PORT_LOG_DIR=str(folder / "logs"))
    export = folder / "snapshots"
    cmd = [verifier, guest, "--trials", "3", "--fp-only", "--strict-nan-payload", "--json"]
    if oracle:
        cmd.extend(["--oracle-dir", export, "--oracle-sample", str(3 * 1792)])
    report = folder / "verify.json"
    run(cmd, env, report)
    data = json.loads(report.read_text())["data"]
    require(data["critical_mismatches"] == 0 and data["trials_executed"] == 3 * 1792,
            f"{report}: missing or divergent SIMD trials")
    tested = 0
    if oracle:
        # The oracle deduplicates input by IP and instruction bytes within
        # each invocation. Batch the three trial states separately so all of
        # them run, including nonzero upper halves and adversarial bit patterns.
        groups = defaultdict(list)
        for snapshot in sorted(export.glob("snap_*.json")):
            raw = bytes.fromhex(json.loads(snapshot.read_text())["bytes"])
            groups[raw].append(snapshot)
        counts = Counter(raw[-1] for raw in groups)
        require(len(counts) == 256 and set(counts.values()) == {7}, f"{folder}: selector coverage")
        require(all(len(g) == 3 for g in groups.values()), f"{folder}: missing trial states")
        snapshots = [g[i] for i in range(3) for g in groups.values()]
        script = Path(__file__).resolve().parents[1] / "debug/x86_oracle.py"
        for i in range(0, len(snapshots), 112):
            result = folder / f"oracle-{i:04}.json"
            run([sys.executable, script, *snapshots[i:i + 112], "--quiet-matches",
                 "--max", "112", "--json"], env, result)
            row = json.loads(result.read_text())["data"]
            require(row["tested"] == 112 and not row["divergences"], f"{result}: oracle mismatch")
            tested += row["tested"]
    print(f"SIMD verified {data['trials_executed']} trials and {tested} oracle samples")
    return {"trials": data["trials_executed"], "oracle": tested}


def main() -> None:
    default_runner = os.environ.get("PORT_RUNNER") or shutil.which("port-runner")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--runner",
        type=Path,
        default=Path(default_runner) if default_runner else Path("out/port-runner"),
    )
    parser.add_argument("--verifier", type=Path, default=None)
    parser.add_argument("--oracle", action="store_true")
    parser.add_argument("--out-root", type=Path, default=Path("out/translator-check"))
    args = parser.parse_args()
    require(
        args.runner.is_file(),
        f"missing {args.runner}; build with `scripts/build_port_runner.sh --release --db <isolated-dir> -o out/port-runner`, set PORT_RUNNER, or pass --runner",
    )
    if args.verifier is not None:
        require(args.verifier.is_file(), f"missing verifier {args.verifier}")
    elif args.oracle:
        parser.error("--oracle requires --verifier PATH")
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    generate(root)
    results = {}
    for case, name, steps in (("layout", "layout", 40_000_009),
                              ("guarded", "guarded", 13_631_501),
                              ("regions", "optbench", 90_000_006),
                              ("backend", "backend", 5_000_046)):
        for mode, mask in [(0, 0), (1, 0), (1, 13), (1, 15)]:
            dest = root / f"{case}-{mode}-{mask}"
            results[dest.name] = replay(args.runner.resolve(), root / case / f"{name}.exe",
                                        dest, mode, mask, steps)
    # 125k below, 750k inside, 125k above the interval. Rebuild and
    # replay in both modes with separate caches and the same guest bytes.
    for light, steps in [(False, 6_500_010), (True, 2_750_000)]:
        dest = root / ("decisions-light" if light else "decisions-full")
        results[dest.name] = replay(args.runner.resolve(), root / "decisions/decisions.exe",
                                    dest, 1, 13, steps, light=light)
    results["interpreter"] = interpreter(args.runner.resolve(), root / "interpreter/registers.exe",
                                         root / "check-interpreter")
    if args.verifier is not None:
        results["simd"] = simd(args.verifier.resolve(), root / "simd/shuffles.exe",
                               root / "check-simd", args.oracle)
    else:
        print("SIMD verifier step skipped (pass --verifier PATH to enable)", flush=True)
    (root / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
