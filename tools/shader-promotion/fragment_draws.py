#!/usr/bin/env python3
"""Run one checked fragment fixture twice and bind its GPU evidence to a Cargo build."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

import compiler_build
import fragment_profiles


# D = direct draw without preflight, C = checked, O = ordinary fallback.
# A missing write (X) may stop report collection before the ordinary counter.
# All other counters must be exact. The Rust tests check the actual pixels,
# indirect arguments, selectors, derivative lanes and specific rejection.
ROUTES = {
    "filters": "DCCCOOODXCCCOOOCOC",
    "sizes": "DDCCODCX",
    "mixed": "DDCCOOXCDC",
    "cutout": "DDDDCCCCOOOOCXC",
    "loops": "DDDDOCCCOCXC",
    "neighbors": "DDDCCOXC",
    "runs": "DDDDDDDCCOOOOOXC",
    "pair": "DDCCOXC",
    "triple": "DDCCOXC",
}
COUNTS = {"D": (0, 0, 0), "C": (1, 1, 0), "O": (1, 0, 1)}
SETTINGS = {
    "MTL_DEBUG_LAYER": "1",
    "MTL_SHADER_VALIDATION": "1",
    "MTL_SHADER_VALIDATION_REPORT_TO_STDERR": "1",
    "MTL_SHADER_VALIDATION_ABORT_ON_FAULT": "1",
    "MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING": "1",
}
ERROR = re.compile(
    r"validation (?:error|failed)|MTLCommandBufferErrorDomain|failed assertion|"
    r"invalid metal usage|shader validation error|XPC_ERROR_|panicked at", re.I
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def fixture_name(case):
    suffix = "" if case == "filters" else "_" + case
    return "indexed_draw::prepared::physical" + suffix


def check_log(case, text, validated):
    require(text.splitlines().count("running 1 test") == 1
            and text.count(f"test {fixture_name(case)} ... ") == 1,
            "missing exact test")
    require(text.count("test result: ok. 1 passed; 0 failed; 0 ignored;") == 1
            and "dyld has neither converter loaded" in text and not ERROR.search(text),
            "failed test, unexpected converter or validation error")
    for layer in ("API", "GPU"):
        require((f"Metal {layer} Validation Enabled" in text) == validated,
                f"unexpected {layer} validation state")
    expected = ROUTES[case]
    counters = re.findall(r"encoded/selected/ordinary=\[(\d+), (\d+), (\d+)\]", text)
    require(len(counters) == text.count("encoded/selected/ordinary=") == len(expected),
            "missing or extra draw reports")
    actual = [tuple(map(int, row)) for row in counters]
    for index, (mode, got) in enumerate(zip(expected, actual, strict=True)):
        allowed = [(1, 0, 0), COUNTS["O"]] if mode == "X" else [COUNTS[mode]]
        require(got in allowed, f"draw {index} expected {mode}, got {got}")
    faults = re.findall(r"rejected indexed texture SRV t(\d+) space 1, table slot (\d+): "
                        r"no tracked compatible write", text)
    slot = 36 if case == "runs" else 33
    require(faults == [(str(slot), str(slot + 1))] and text.count("rejected indexed") == 1,
            "expected the first missing descriptor")
    require(text.partition("rejected indexed")[0].count("encoded/selected/ordinary=")
            == expected.index("X"), "descriptor fault on the wrong draw")
    empty = re.findall(r"loop preflight no live mips=(\d+)", text)
    require(len(empty) == text.count("loop preflight no live mips=")
            and empty == (list("000010000000") if case == "loops" else []),
            "unexpected zero-trip report")
    return dict(counters=actual, rejected=slot, no_live_mips=empty)


def identify(profile, case, crate, transcript, executable):
    # Only launch a program explicitly selected by the caller. Verify the
    # target and feature set in addition to the embedded compiler fingerprint.
    identity = fragment_profiles.verify(profile, crate, transcript, executable, mesh=True)
    features = set(identity["features"])
    needed = {"experimental-prepared-loops"}
    if case == "neighbors":
        needed.add("experimental-prepared-regions")
    if case == "runs":
        needed.add("experimental-prepared-ranges")
    if case in ("pair", "triple"):
        needed.add("experimental-prepared-channels")
    require(needed <= features, f"missing features {sorted(needed - features)}")
    raw = transcript.read_bytes()
    require(hashlib.sha256(raw).hexdigest() == identity["cargo_sha256"], "changed transcript")
    rows = (json.loads(line) for line in raw.splitlines())
    target = compiler_build.one(
        (r for r in rows if r["reason"] == "compiler-artifact"
         and r["target"]["name"] == "gpu_native_bindings"
         and r["target"]["kind"] == ["test"]), "native bindings test")
    source = crate.resolve().parent / "d3d12-metal/tests/gpu_native_bindings.rs"
    require(target["profile"]["test"] is True and target["executable"]
            and target["features"] == identity["mesh_features"]
            and Path(target["target"]["src_path"]).resolve() == source
            and Path(target["executable"]).resolve() == executable,
            "wrong native bindings executable or checkout")
    return identity


def file_hash(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def run_one(root, exe, case, validated, inlining):
    # A new process and empty caches in each mode. Never inherit Metal
    # validation filters, a per-game override or a converter search path.
    root.mkdir()
    tmp = root / "tmp"
    tmp.mkdir()
    absent = str(root / "absent")
    env = {k: os.environ[k] for k in ("HOME", "PATH", "USER", "LOGNAME", "DEVELOPER_DIR", "LANG")
           if k in os.environ}
    env.update(TMPDIR=str(tmp) + "/", PORT_SHADER_COMPILER="native",
               PORT_SHADER_BACKEND="inprocess", PORT_SHADER_CACHE=str(root / "stages"),
               PORT_PSO_CACHE=str(root / "device"), PORT_PSO_MANIFEST="0",
               PORT_SHADER_MANIFEST="0", PORT_SHADER_CACHE_FALLBACK="0",
               PORT_REQUIRE_NATIVE_TESTS="1", PORT_ENC_STATS="1",
               PORT_SHADERD=absent, AW2_DXILCONV=absent, METAL_IRCONVERTER_DYLIB=absent)
    if validated:
        env.update(SETTINGS, MTL_SHADER_VALIDATION_COMPILER_INLINING=inlining)
    args = [str(exe), "--exact", "--test-threads=1", "--ignored", "--nocapture", fixture_name(case)]
    log = root / "test.log"
    with log.open("xb") as stream:
        subprocess.run(args, cwd=root, env=env, stdout=stream, stderr=subprocess.STDOUT,
                       timeout=300, check=True)
    result = check_log(case, log.read_text(), validated)
    stages = {str(p.relative_to(root)): file_hash(p) for p in sorted((root / "stages").rglob("*.aw2s"))}
    expected = 3 if case == "filters" else 4
    require(len(stages) == expected and all("/pf2-native-" in "/" + rel for rel in stages),
            "unexpected number or namespace of native stages")
    return dict(result, log_sha256=file_hash(log), stages=stages)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("profile", choices=sorted(fragment_profiles.PROFILES))
    cli.add_argument("case", choices=sorted(ROUTES))
    cli.add_argument("transcript", type=Path)
    cli.add_argument("executable", type=Path)
    cli.add_argument("output", type=Path, help="new private directory")
    cli.add_argument("--crate", type=Path, default=fragment_profiles.CRATE)
    cli.add_argument("--inlining", choices=("default", "full"), default="default",
                     help="inlining for Shader Validation only")
    args = cli.parse_args()
    root = args.output.resolve()
    try:
        exe = args.executable.resolve(strict=True)

        def verify():
            return identify(args.profile, args.case, args.crate, args.transcript, exe)

        build = verify()
        root.mkdir(mode=0o700)
        plan = dict(build=build, case=args.case, inlining=args.inlining, validation=SETTINGS,
                    checker_sha256=file_hash(Path(__file__)))
        (root / "plan.json").write_text(json.dumps(plan, sort_keys=True, indent=2) + "\n")
        runs = {}
        for mode in ("validated", "plain"):
            require(file_hash(exe) == build["executable_sha256"], "changed executable")
            runs[mode] = run_one(root / mode, exe, args.case, mode == "validated", args.inlining)
        require(runs["plain"]["stages"] == runs["validated"]["stages"], "stage mismatch")
        require(verify() == build and file_hash(Path(__file__)) == plan["checker_sha256"],
                "changed build or checker identity")
        report = dict(plan, runs=runs)
        (root / "report.json").write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")
        print(f"{args.case} passed {len(ROUTES[args.case])} draws in each mode")
    except (KeyError, TypeError, OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"fragment draw verification failed in {root}: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
