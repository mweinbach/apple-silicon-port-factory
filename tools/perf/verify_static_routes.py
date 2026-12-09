#!/usr/bin/env python3
"""Check signed direct branches with and without a native guest hook on macOS.

Run at the project root with Zig and Apple Clang installed. Both the PE and
the tiny hook library are generated privately in the run directory.
"""

import argparse
import json
from pathlib import Path
import re
import struct
import subprocess
import tempfile

from bench_nojit import digest, require
from bench_static_aot import audit
from build_static_runner import BUILD_ROOT, build, environment, run

PROGRAM = """
.text
.p2align 6
.globl main
main:
    subq $40, %rsp
    callq leaf
    addq $40, %rsp
    retq
.p2align 6
leaf:
    movl $17, %eax
    retq
"""

HOOK = """
#include <stdint.h>
#include <stddef.h>
void aw2_aot_set_image_base(uint64_t base) { (void)base; }
size_t aw2_aot_function_count(void) { return 1; }
static uint64_t leaf(void) { return 37; }
uintptr_t aw2_aot_get_entry(size_t i, uint32_t *begin, uint32_t *end) {
    if (i != 0) return 0;
    *begin = TARGET;
    *end = TARGET + 6;
    return (uintptr_t)leaf;
}
"""


def generate(root):
    assembly = root / "guest.S"
    assembly.write_text(PROGRAM)
    guest = root / "guest/routes.exe"
    guest.parent.mkdir()
    subprocess.run(["zig", "cc", "-target", "x86_64-windows-gnu", "-nostdlib",
                    "-Wl,-e,main", assembly, "-o", guest], check=True, timeout=120)
    data = guest.read_bytes()
    nt = struct.unpack_from("<I", data, 60)[0]
    entry = struct.unpack_from("<I", data, nt + 40)[0]
    require(data[nt:nt + 4] == b"PE\0\0" and data[nt + 4:nt + 6] == b"\x64\x86", "invalid fixture")
    first = nt + 24 + struct.unpack_from("<H", data, nt + 20)[0]
    text = []
    for offset in range(first, first + 40 * struct.unpack_from("<H", data, nt + 6)[0], 40):
        rva, size, raw = struct.unpack_from("<III", data, offset + 12)
        if rva <= entry and entry + 70 <= rva + size:
            start = raw + entry - rva
            text.append(data[start:start + 70])
    require(len(text) == 1 and text[0].startswith(bytes.fromhex("4883ec28e8370000004883c428c3"))
            and text[0][64:] == bytes.fromhex("b811000000c3"), "unexpected entry or direct call target")
    source = root / "hook.c"
    source.write_text(HOOK)
    hooks = {"plain": None}
    for mode, delta in (("unrelated", 32), ("target", 64)):
        lib = root / mode / "libroutes_aot.dylib"
        lib.parent.mkdir()
        subprocess.run(["cc", "-O2", "-dynamiclib", f"-DTARGET={entry + delta}", source, "-o", lib],
                       check=True, timeout=60)
        hooks[mode] = lib
    return guest, hooks


def verify(root, build_root):
    guest, hooks = generate(root)
    report = build(guest, root, build_root)
    require(report["objects"] == 1 and report["blocks"] == 3 and report["direct_links"] >= 1,
            "direct call fixture was not compiled as expected")
    results = {}
    for tier in ("control", "static"):
        for mode, lib in hooks.items():
            dest = root / f"{tier}-{mode}"
            dest.mkdir()
            env = environment(dest)
            env.update(PORT_AOT_STRICT="report", PORT_INTERP_LOOP_STATS="1", AW2_JIT_HOT="1")
            if lib:
                env["PORT_AOT_DYLIB"] = str(lib)
            expected = 37 if mode == "target" else 17
            runner = root / f"{tier}-runner"
            run([runner, "--pe", guest], env, dest / "output.log", expected=expected, timeout=60)
            log = (dest / "port-runner.log").read_text()
            require(log.count("MAP_JIT disabled") == 1 and "blocks live" not in log
                    and not list((dest / "cache").rglob("*.aot")), "unexpected writable code path")
            require(log.count("1 native ARM64 AOT functions registered") == int(lib is not None),
                    f"{dest}: unexpected hook registration count")
            require(re.findall(r"entry point returned (\S+)", log) == [str(expected)], f"{dest}: wrong result")
            require(log.count("bound static AOT module routes.exe ") == int(tier == "static"),
                    f"{dest}: wrong initial binding")
            rejected = tier == "static" and mode == "target"
            require(log.count("dispatch mismatch") == log.count("skipping static AOT") == int(rejected),
                    f"{dest}: incorrect hook invalidation")
            compiled = tier == "static" and not rejected
            counts = audit(log, "static" if compiled else "changed", 6)
            require(counts["steps"] == (4 if mode == "target" else 6), f"{dest}: incorrect guest count")
            results[dest.name] = dict(counts, returned=expected, rejected=rejected)
    require(digest(guest) == report["sha256"]["guest"], "fixture changed during verification")
    (root / "results.json").write_text(json.dumps(dict(build=report, runs=results), indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-root", type=Path, default=Path("out/verify-static-routes"))
    parser.add_argument("--build-root", type=Path, default=BUILD_ROOT)
    args = parser.parse_args()
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    verify(root, args.build_root)
    print("Verified six processes including a changed call target and an unrelated hook.")


if __name__ == "__main__":
    main()
