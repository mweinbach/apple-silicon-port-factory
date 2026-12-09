#!/usr/bin/env python3
"""Exercise the built CLI and its fixtures without a game or destination GPU."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


# File, expected producer, arguments for shader-convert. Direct3D and desktop
# OpenGL also have a runtime request key and an exportable cache record.
CASES = [
    ("sample.dxil", "native-dxil", "native --root sample.root --stage compute --entry main"),
    ("guard.dxil", "native-dxil", "native --root guard.root --entry Guard"),
    ("group.dxbc", "native-dxbc", "native --stage cs --linear"),
    ("pixel.pso", "native-sm1-3", "native --stage ps"),
    ("desktop-vs.glsl", "naga", "opengl --stage vertex"),
    ("desktop-fs.glsl", "naga", "opengl --stage fragment"),
    ("desktop-cs.glsl", "naga", "opengl --stage compute"),
    (
        "store.spv",
        "naga",
        "naga --entry main --constant 11=13 --bind 0:3=buffer:2 "
        "--bind 0:7=buffer:6 --push-buffer 15",
    ),
    ("store.wgsl", "naga", "naga --entry store --constant value=12 --bind 1:2=buffer:5"),
    ("store.comp", "naga", "naga --bind 0:1=buffer:3"),
    ("functions.metal", "msl", "metal --entry increment"),
]


def convert(tool, src, env, *args):
    result = subprocess.run(
        [tool, "shader-convert", *args, "--json"],
        cwd=src,
        env=env,
        stdout=subprocess.PIPE,
        text=True,
    )
    if result.returncode:
        raise SystemExit(result.stdout or f"shader-convert exited with {result.returncode}")
    return json.loads(result.stdout)["data"]


def check_target(tool, src, work, env, sdk, target):
    build = dict(env, PORT_SHADER_CACHE=str(work / "cache"), PORT_SHADER_BACKEND="inprocess")
    absent = str(work / "absent")
    replay = dict(
        build,
        PORT_SHADER_BACKEND="cache-only",
        PATH=absent,
        PORT_SHADERD=absent,
        METAL_IRCONVERTER_DYLIB=absent,
        AW2_DXILCONV=absent,
    )
    expected = {"sdk": sdk, "deployment": target.rsplit("-", 1)[1]}
    hits = 0
    for name, producer, flags in CASES:
        compiler, *options = flags.split()
        request = [name, "--compiler", compiler, *options, "--target", target]
        runtime = compiler in ("native", "opengl")
        lib = work / (name + ".metallib")
        record = work / (name + ".aw2s")
        export = ["--aw2s-out", record] if runtime else []
        print(f"Checking {target} {name}", flush=True)
        built = convert(tool, src, build, *request, "--out", lib, *export)
        if built["action"] != "compile" or not built["converted"]:
            raise SystemExit(f"Expected a fresh build for {name}")
        if built["producer"] != producer or built["library_target"] != expected:
            raise SystemExit(
                f"Unexpected build for {name}: {built['producer']} {built['library_target']}"
            )
        original = lib.read_bytes()
        if not original.startswith(b"MTLB") or len(original) != built["metallib_bytes"]:
            raise SystemExit(f"Invalid library for {name}")
        copy = work / (name + ".copy")
        read = convert(
            tool,
            src,
            replay,
            record if runtime else lib,
            "--entry",
            built["reflection"]["metal_entry"],
            "--out",
            copy,
        )
        if read["library_target"] != expected or copy.read_bytes() != original:
            raise SystemExit(f"Library extraction changed the target or bytes for {name}")
        if runtime:
            cached = work / (name + ".cached")
            hit = convert(tool, src, replay, *request, "--out", cached)
            if (
                hit["action"] != "cache-hit"
                or hit["converted"]
                or hit["producer"] != producer
                or hit["library_target"] != expected
                or cached.read_bytes() != original
            ):
                raise SystemExit(f"Cache-only request did not reproduce {name}")
            hits += 1
    print(f"{target} passed {len(CASES)} library checks and {hits} cache-only requests")


def check_program(tool, validator, src, work, env, target):
    package = work / "programs"
    module = src / "store.spv"
    options = ["--spirv-val", validator]

    def run(environment, *args):
        return json.loads(subprocess.check_output([tool, *args], env=environment))

    build = dict(env, PORT_SHADER_BACKEND="inprocess")
    result = run(build, "build", module, "--out", package, "--target", target, *options)
    rebuilt = run(build, "reproduce", package, module, *options)
    replay = dict(env, PORT_SHADER_BACKEND="cache-only", PATH=str(work / "absent"))
    checked = run(
        replay, "verify", package, "--target", target, "--id", result["inventory_sha256"]
    )
    if (
        result["distinct_originals"] != 1
        or result["distinct_libraries"] != 1
        or not rebuilt["reproduced"]
        or result["inventory"] != rebuilt["inventory"]
        or result["inventory"] != checked["inventory"]
    ):
        raise SystemExit(f"Vulkan program mismatch for {target}")
    print(f"{target} reproduced and verified a standalone Vulkan program")


def check_batch(tool, src, root, env):
    """Prove that a portable-only batch never selects a Direct3D producer."""
    batch = root / "batch"
    batch.mkdir()
    work = root / "cache"
    data = (src / "empty.spv").read_bytes()
    for name in ("one.spv", "two.spirv"):
        (batch / name).write_bytes(data)
    # No Direct3D producer can accept this setting. The Naga path must
    # remain independent, even with a usable helper alongside the CLI.
    portable = dict(env, PORT_SHADER_COMPILER="invalid-for-direct3d", PORT_SHADER_BACKEND="inprocess")

    def run(expected, *extra, environment=portable):
        result = subprocess.run(
            [tool, "precompile-shaders", batch, "--cache", work, "--strict", "--json", "--jobs", "1", *extra],
            env=environment, capture_output=True,
        )
        if result.returncode != expected:
            raise SystemExit(f"Unexpected batch exit {result.returncode}. {result.stderr[-500:]!r} {result.stdout[-500:]!r}")
        report = json.loads(result.stdout)
        stats = report["data"]
        passed = expected == 0
        if (report["ok"] is not passed or report["exit_code"] != expected
                or stats["complete"] is not passed or stats["workers"] != 1
                or stats["direct3d_namespace"] is not None):
            raise SystemExit(f"Invalid batch report {report}")
        return stats

    cold = run(0)
    warm = run(0)
    for result in (cold, warm):
        if (result["spirv"], result["unique_containers"], result["converted"], result["failed"]) != (2, 1, 2, 0):
            raise SystemExit(f"Incorrect portable batch totals {result}")
    if (cold["new_compiles"] != 1 or warm["new_compiles"] or not warm["disk_hits"]
            or not cold["portable_namespace"] or cold["portable_namespace"] != warm["portable_namespace"]):
        raise SystemExit("The portable cache was not reused across processes")
    limited = run(4, "--limit", "1")
    if limited["omitted_by_limit"] != 1 or limited["selected"] != 1:
        raise SystemExit("The selected prefix concealed an omitted entry")
    (batch / "truncated.spv").write_bytes(data + b"\x01")
    broken = run(4)
    if broken["converted"] != 2 or len(broken["input_issues"]) != 1:
        raise SystemExit("An incomplete module was mistaken for a valid input")
    (batch / "truncated.spv").unlink()
    disabled = run(4, environment=dict(portable, PORT_SHADER_BACKEND="cache-only"))
    if disabled["failed"] != 2 or disabled["new_compiles"] or disabled["converted"]:
        raise SystemExit("A fresh cache-only process accepted unkeyed SPIR-V")
    print("Verified standalone SPIR-V conversion, fresh disk reuse and three refusal cases")


def check_drivers(kit):
    for kind in ("capture", "sealed"):
        directory = kit / "moltenvk" / kind
        driver = directory / "libMoltenVK.dylib"
        notices = (directory / "MoltenVK-notices.txt").read_text(encoding="utf-8")
        digest = hashlib.sha256(driver.read_bytes()).hexdigest()
        if f"Driver SHA-256 before application signing {digest}\n" not in notices:
            raise SystemExit(f"Vulkan driver and notices disagree in {directory}")
        subprocess.run(["codesign", "--verify", "--strict", driver], check=True)
        symbols = subprocess.check_output(["nm", "-gU", driver], text=True).split()
        if "_portSetShaderMetadataMVK1" not in symbols or (
            ("_portSealedUtilitiesMVK1" in symbols) != (kind == "sealed")
        ):
            raise SystemExit(f"Unexpected Vulkan driver exports in {directory}")
    print("Verified both Vulkan driver signatures, host exports and notice digests")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path, help="directory written by build_shader_kit.sh")
    parser.add_argument(
        "--include-ios", action="store_true", help="also compile for device and Simulator"
    )
    parser.add_argument(
        "--spirv-val", metavar="TOOL", help="also validate, package and reproduce a Vulkan program"
    )
    args = parser.parse_args()
    kit = args.kit.resolve()
    if (kit / "moltenvk").exists():
        check_drivers(kit)
    targets = [("macosx", "macos-27.0")]
    if args.include_ios:
        targets.extend([("iphoneos", "ios-26.0"), ("iphonesimulator", "ios-simulator-26.0")])

    # Exercise only the new fixture cache even inside a configured player shell.
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PORT_", "AW2_"))}
    env.update(PORT_SHADER_CACHE_FALLBACK="0", PORT_SHADER_MANIFEST="0", PORT_PSO_MANIFEST="0")
    with tempfile.TemporaryDirectory(prefix="shader-kit-") as tmp:
        root = Path(tmp).resolve()
        src = root / "src"
        subprocess.run([kit / "shader_inputs", src], env=env, check=True)
        check_batch(kit / "port-factory", src, root, env)
        for sdk, target in targets:
            work = root / target
            work.mkdir()
            check_target(kit / "port-factory", src, work, env, sdk, target)
            if args.spirv_val:
                check_program(kit / "vulkan-program", args.spirv_val, src, work, env, target)


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from error
