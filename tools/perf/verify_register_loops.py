#!/usr/bin/env python3
"""Compare x86-64 register loops with the interpreter, JIT and signed AOT.

Run from the workspace root on Apple Silicon with Rosetta, Xcode, Rust and
Zig installed. This is a correctness check. It does not collect timings.
"""

import argparse
import json
from pathlib import Path
import re
import tempfile

from bench_nojit import clean_environment, digest, interpreter_coverage, launch, mode_environment, require
from bench_static_aot import audit, changed_entry, check_static
from build_static_runner import build, environment, run, verify_signature
from register_loops import OUTPUT_SIZE, build_guest


def mismatch(log, report):
    """Locate the first guest-reported mismatch, including exits larger than 255."""
    rows = re.findall(r"entry point returned (\d+)\b", log)
    if len(rows) == 1 and 0 < int(rows[0]) <= report["words"]:
        trial, word = divmod(int(rows[0]) - 1, OUTPUT_SIZE // 8)
        program, index = divmod(trial, report["trials"])
        raise RuntimeError(f"{report['programs'][program]} trial {index}, output word {word} differs")


def check_comparison(compiler, guest, folder):
    """An incorrect reference must be observable even if all accelerators agree."""
    folder.mkdir()
    image = bytearray(guest.read_bytes())
    expected = (guest.parent / "expected.dat").read_bytes()
    require(image.count(expected) == 1, "missing or ambiguous reference bytes")
    image[image.index(expected) + 11 * 8] ^= 1
    changed = folder / "guest/loops.exe"
    changed.parent.mkdir()
    changed.write_bytes(image)
    env = clean_environment()
    env.update(mode_environment(folder, "fast", folder / "cache"))
    run([compiler, "--pe", changed], env, folder / "output.log", timeout=240, expected=12)
    log = (folder / "port-runner.log").read_text()
    require(re.findall(r"entry point returned (\S+)", log) == ["12"], "failed to detect wrong word")


def verify(root, out_root, trials, seed):
    report = build_guest(root / "guest", trials, seed)
    (root / "inputs.json").write_text(json.dumps(report, indent=2) + "\n")
    guest = root / "guest/loops.exe"
    steps = report["instructions"]
    print(f"{len(report['programs'])} programs, {trials} inputs each, {report['words']} output words", flush=True)
    built = build(guest, root, out_root)
    require(built["objects"] == 1 and built["sha256"]["guest"] == report["sha256"][guest.name],
            "unexpected static input")
    compiler, linked = root / "control-runner", root / "static-runner"
    check_comparison(compiler, guest, root / "wrong-word")
    changed = root / "patched/loops.exe"
    changed.parent.mkdir()
    changed.write_bytes(changed_entry(guest.read_bytes()))
    coverage = {}
    for mode in ("fast", "loops", "jit", "static", "changed"):
        folder = root / mode
        cache = folder / "cache"
        negative = mode == "changed"
        try:
            if mode in ("static", "changed"):
                folder.mkdir()
                env = environment(folder)
                env.update(AW2_JIT_HOT="1", PORT_AOT_STRICT="report", PORT_INTERP_LOOP_STATS="1")
                run([linked, "--pe", changed if negative else guest], env, folder / "output.log",
                    timeout=240, expected=37 if negative else 0)
                log = (folder / "port-runner.log").read_text()
                check_static(log, built["blocks"], negative)
            else:
                log = launch(compiler, guest, folder, mode, cache, audit=True)
                require("bound static AOT module" not in log, "unexpected static binding")
        except RuntimeError:
            file = folder / "port-runner.log"
            if not negative and file.is_file():
                mismatch(file.read_text(), report)
            raise
        require(not any(cache.rglob("*.aot")), f"{mode}: disk cache appeared")
        if mode in ("fast", "loops"):
            result = interpreter_coverage(log, mode, "registers")
            require(result["steps"] == steps, f"{mode}: unexpected instruction count")
            if mode == "loops":
                require({"recurrence", "induction"} <= result["loop_ops"].keys(), "loop kernels not exercised")
        else:
            result = audit(log, mode, steps)
        coverage[mode] = result
        print(f"{mode} verified {result['steps']} instructions", flush=True)
    for runner, key in ((compiler, "control"), (linked, "linked")):
        verify_signature(runner)
        require(digest(runner) == built["sha256"][key], "runner changed")
    for name, expected in report["sha256"].items():
        require(digest(guest.parent / name) == expected, f"{name} changed")
    require(changed.read_bytes() == changed_entry(guest.read_bytes()), "negative control changed")
    summary = dict(inputs=report, build=built, coverage=coverage, wrong_word=12)
    (root / "results.json").write_text(json.dumps(summary, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-root", type=Path, default=Path("out/register-verification"))
    parser.add_argument("--seed", type=int, default=673918)
    parser.add_argument("--trials", type=int, default=48)
    args = parser.parse_args()
    if not 1 <= args.trials <= 1024:
        parser.error("expected 1 to 1024 inputs per program")
    out_root = args.out_root.resolve()
    out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=out_root))
    print(f"Logs in {root}", flush=True)
    verify(root, out_root, args.trials, args.seed)


if __name__ == "__main__":
    main()
