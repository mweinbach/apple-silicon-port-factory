#!/usr/bin/env python3
"""Build a private macOS ARM64 runner with an owned x86-64 PE's AOT objects in __TEXT.

Run from the project root. Cargo artifacts stay in a separate target directory.
The generated runner contains translated code from the supplied PE and its DLLs.
Keep it local. This step compiles and links the images without launching the guest.
"""

import argparse
import fcntl
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tempfile

from bench_nojit import digest, require


TARGET = "aarch64-apple-darwin"
BUILD_ROOT = Path("out/static-runner")
RUN_SETTINGS = {
    "PORT_EXEC_MODE": "static-aot", "AW2_JIT": "1", "PORT_AOT": "0", "PORT_INTERP_LOOPS": "1",
    "PORT_AOT_OPT": "1", "PORT_JIT_OPT": "13", "PORT_JIT_PLAINCALL": "0", "AW2_JIT_PLAINCALL": "0",
    "PORT_JIT_LSE2_TRAP": "0", "PORT_JIT_TSO": "1", "PORT_JIT_TSO_VEC": "1", "PORT_JIT_FAST_NAN": "0",
    "PORT_JIT_BUDGET_LIGHT": "0",
}


def environment(folder):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("AW2_", "PORT_"))}
    env.update(RUN_SETTINGS, TRANSLATOR_HOME=str(folder / "home"), PORT_AOT_DIR=str(folder / "cache"),
               PORT_LOG_DIR=str(folder), PORT_HEADLESS="1", RUST_LOG="info")
    return env


def run(cmd, env, log, timeout=1800, expected=0):
    with log.open("wb") as out:
        result = subprocess.run(cmd, env=env, stdout=out, stderr=subprocess.STDOUT, timeout=timeout)
    require(result.returncode == expected, f"{log}: got exit {result.returncode}, expected {expected}")


def verify_signature(binary):
    subprocess.run(["codesign", "--verify", "--strict", binary], check=True, timeout=120)


def build_runner(target, dest, objects=()):
    # Cargo writes both variants to the same name. Use a private target
    # and lock through the copy so parallel invocations cannot mix them up.
    target.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target.resolve()))
    cmd = ["cargo", "rustc" if objects else "build", "--release", "--locked",
           "--target", TARGET, "-p", "port-loader", "--bin", "port-runner"]
    if objects:
        cmd.append("--")
        for obj in objects:
            cmd.extend(["-C", f"link-arg={obj.resolve()}"])
    with (target / "static-runner.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        run(cmd, env, dest.with_suffix(".build.log"))
        shutil.copy2(target / TARGET / "release/port-runner", dest)
    verify_signature(dest)


def emission(log):
    pre = re.findall(r"Total: (\d+) module\(s\) prewarmed, (\d+) skipped, \d+ root\(s\), (\d+) ARM64 block", log)
    rows = re.findall(r"Total: (\d+) object\(s\), (\d+) ARM64 block\(s\) \((\d+) skipped reloc\), "
                      r"(\d+) direct link\(s\), (\d+) bytes", log)
    require(len(pre) == len(rows) == 1, "missing or duplicated prewarm or static object summary")
    modules, skipped, compiled = map(int, pre[0])
    objects, blocks, relocs, links, size = map(int, rows[0])
    require(modules == objects > 0 and blocks == compiled > 0 and size > 0 and skipped == relocs == 0,
            f"incomplete static build: prewarm {pre}, emission {rows}")
    return dict(objects=objects, blocks=blocks, direct_links=links, object_bytes=size)


def parse_base(raw):
    if not re.fullmatch("0x[0-9a-fA-F]+", raw):
        raise argparse.ArgumentTypeError("expected a 0x guest image address")
    value = int(raw, 16)
    if not 1 << 32 <= value < 1 << 47 or value & 0xffff:
        raise argparse.ArgumentTypeError("expected a 64 KiB-aligned address in [4 GiB, 128 TiB)")
    return value


def check_layout(log, guest, base):
    mapped = re.findall(rf"\bmapped {re.escape(guest.name.lower())} at (0x[\da-f]+)-", log)
    require(len(mapped) == 1 and int(mapped[0], 16) == base,
            f"expected {guest.name} at {base:#x}, got {mapped}")


def build(guest, root, build_root=BUILD_ROOT, threads=1, exe_base=None):
    require(not root.resolve().is_relative_to(guest.resolve().parent),
            "choose an output directory outside the PE directory to avoid scanning generated DLLs")
    target = build_root.resolve() / "target-linked"
    compiler = root / "control-runner"
    linked = root / "static-runner"
    before = digest(guest)
    build_runner(target, compiler)
    stage = root / "emit"
    stage.mkdir()
    env = environment(stage)
    env.pop("PORT_EXEC_MODE")  # The offline compiler runs in the ordinary macOS process.
    env["PORT_AOT_THREADS"] = str(threads)
    output = stage / "output.log"
    cmd = [compiler, "--pe", guest, "--emit-static-o", stage / "objects", "--static-platform", "macos"]
    if exe_base is not None:
        cmd.extend(["--static-exe-base", hex(exe_base)])
    run(cmd, env, output)
    report = emission(output.read_text())
    if exe_base is not None:
        check_layout((stage / "port-runner.log").read_text(), guest, exe_base)
        report["exe_base"] = hex(exe_base)
    objects = sorted((stage / "objects").glob("*.aot.o"))
    require(len(objects) == report["objects"] and sum(f.stat().st_size for f in objects) == report["object_bytes"],
            f"{stage}: missing or truncated object")
    hashes = {f.name: digest(f) for f in objects}
    build_runner(target, linked, objects)
    require(digest(guest) == before and hashes == {f.name: digest(f) for f in objects},
            "guest or static objects changed during build")
    report["sha256"] = dict(guest=before, control=digest(compiler), linked=digest(linked), objects=hashes)
    (root / "build.json").write_text(json.dumps(report, indent=2) + "\n")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pe", type=Path)
    parser.add_argument("--out-root", type=Path, default=BUILD_ROOT)
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("--exe-base", type=parse_base, help="exact guest EXE address for large macOS runners")
    args = parser.parse_args()
    if args.threads < 1 or not args.pe.is_file():
        parser.error("need an existing local PE and a positive thread count")
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="build-", dir=args.out_root.resolve()))
    print(f"Build and logs in {root}", flush=True)
    guest = args.pe.resolve()
    report = build(guest, root, args.out_root, args.threads, args.exe_base)
    print(f"Linked {report['blocks']} blocks in {report['objects']} objects. Keep the runner private.")
    print(shlex.join(["env", *(f"{k}={v}" for k, v in RUN_SETTINGS.items()),
                      str(root / "static-runner"), "--pe", str(guest)]))


if __name__ == "__main__":
    main()
