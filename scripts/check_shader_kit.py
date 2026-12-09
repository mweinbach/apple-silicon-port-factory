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


def check_batch(tool, src, root, env, validator):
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
    (batch / "program.wgsl").write_text(
        "@group(0) @binding(0) var<storage,read_write> dst: array<u32>;\n"
        "@compute @workgroup_size(1) fn a() { dst[0] = 1u; }\n"
        "@compute @workgroup_size(1) fn b() { dst[0] = 2u; }\n", encoding="utf-8"
    )
    (batch / "program.frag").write_text(
        "#version 450\nlayout(location=0) out vec4 c; void main() { c=vec4(1); }\n", encoding="utf-8"
    )
    # Two execution models legally share a name. Fragment writes a
    # constant color. Compute uses the same spelling and a 1x1x1 group.
    # The validated fixture is assembled here so every word is inspectable.
    words = [0x07230203, 0x00010000, 0, 13, 0]

    def op(code, *args):
        words.extend([((len(args) + 1) << 16) | code, *args])

    op(17, 1)                         # Shader
    op(14, 0, 1)                      # Logical GLSL450
    op(15, 4, 9, 0x6E69616D, 0, 8)    # Fragment main
    op(15, 5, 11, 0x6E69616D, 0)      # Compute main
    op(16, 9, 7)                      # OriginUpperLeft
    op(16, 11, 17, 1, 1, 1)           # LocalSize
    op(71, 8, 30, 0)                  # output at Location 0
    op(19, 1)                         # void
    op(33, 2, 1)                      # void()
    op(22, 3, 32)                     # float
    op(23, 4, 3, 4)                   # vec4
    op(32, 5, 3, 4)                   # Output vec4*
    op(43, 3, 6, 0x3F800000)          # 1.0
    op(44, 4, 7, 6, 6, 6, 6)
    op(59, 5, 8, 3)
    op(54, 1, 9, 0, 2)
    op(248, 10)
    op(62, 8, 7)
    op(253)
    op(56)
    op(54, 1, 11, 0, 2)
    op(248, 12)
    op(253)
    op(56)
    path = batch / "shared-entry.spv"
    path.write_bytes(b"".join(n.to_bytes(4, "little") for n in words))
    if validator:
        subprocess.run([validator, "--target-env", "vulkan1.0", path], check=True, env=env)
    mixed = run(0)
    text_warm = run(0)
    if (mixed["text_modules"] != 2 or mixed["new_compiles"] != 5
            or mixed["by_stage"] != {"Compute": 5, "Fragment": 2}
            or text_warm["by_stage"] != mixed["by_stage"]
            or text_warm["new_compiles"] or text_warm["disk_hits"] != 6):
        raise SystemExit(f"Incomplete portable text conversion {mixed}, {text_warm}")
    print("Verified standalone SPIR-V, WGSL and GLSL, fresh disk reuse and three refusal cases")


def check_target_batch(tool, src, root, env, targets):
    """Reuse one cache root across SDKs, examining every emitted library."""
    batch = root / "mixed"
    batch.mkdir()
    for name in ("empty.spv", "store.wgsl", "store.comp", "group.dxbc", "pixel.pso"):
        (batch / name).write_bytes((src / name).read_bytes())
    cache = root / "target-cache"
    command = [tool, "precompile-shaders", batch, "--cache", cache, "--jobs", "1",
               "--artifacts", "--json"]
    sources = {p.name: p.read_bytes() for p in batch.iterdir()}
    expected = {"empty.spv": "spirv", "store.wgsl": "wgsl", "store.comp": "glsl",
                "group.dxbc": "dxbc", "pixel.pso": "sm1-3"}
    namespaces = set()
    for sdk, target in targets:
        version = target.rsplit("-", 1)[1]
        # An explicit destination is local to this invocation. Even a
        # conflicting ambient target must not split the two producers.
        explicit = dict(env, PORT_SHADER_TARGET="unused", PORT_SHADER_COMPILER="msc")
        configured = dict(env, PORT_SHADER_COMPILER="native", PORT_SHADER_TARGET=target,
                          PORT_SHADER_BACKEND="inprocess")
        cold = None
        for ambient, options in ((explicit, ["--native-target", target]),
                                 (configured, ["--strict"]), (explicit, ["--native-target", target])):
            run = subprocess.run(command + options, env=ambient, capture_output=True)
            if run.returncode:
                raise SystemExit(f"Batch failed for {target}: {run.stderr[-500:]!r} {run.stdout[-500:]!r}")
            report = json.loads(run.stdout)
            data = report["data"]
            if (report["ok"] is not True or report["exit_code"] != 0 or data["complete"] is not True
                    or data["target_sdk"] != sdk or data["minimum_os"] != version
                    or data["sm1_3"] != 1 or data["dxbc"] != 1
                    or [data[k] for k in ("selected", "converted", "deployment_checked")] != [6] * 3
                    or data["failed"] or data["input_issues"]):
                raise SystemExit(f"Incomplete or mistargeted batch for {target}: {report}")
            counts = (data["new_compiles"], data["disk_hits"])
            pair = (data["direct3d_namespace"], data["portable_namespace"])
            if cold is None:
                if (counts != (6, 0) or not pair[0].startswith("pf2-native-")
                        or not pair[1].startswith("naga30-") or namespaces.intersection(pair)):
                    raise SystemExit(f"Cross-target cache reuse for {target}: {report}")
                cold = pair
                namespaces.update(pair)
                rows = data["artifacts"]
                names = [row["input"] for row in rows]
                if (sorted(names) != sorted([*expected, "store.wgsl"])
                        or sorted(row["entry"] for row in rows if row["format"] == "wgsl")
                        != ["first", "store"]):
                    raise SystemExit(f"Incorrect export list for {target}: {rows}")
                by_key = {}
                for row in rows:
                    name = row["input"]
                    source = sources[name]
                    lib = row["library"]
                    if (row["offset"] != 0 or row["format"] != expected[name] or row["error"] is not None
                            or not lib or lib["key"] in by_key or row["input_bytes"] != len(source)
                            or row["input_sha256"] != hashlib.sha256(source).hexdigest()):
                        raise SystemExit(f"Incorrect batch input for {target}: {row}")
                    by_key[lib["key"]] = lib
            elif counts != (0, 6) or pair != cold or rows != data["artifacts"]:
                raise SystemExit(f"Target cache was not reused for {target}: {report}")
        # Check independently of the batch summary. Use the same record
        # reader as a sealed player, with no tools on PATH.
        replay = dict(configured, PORT_SHADER_BACKEND="cache-only", PATH=str(root / "absent"))
        for namespace, count in zip(cold, (2, 4)):
            records = sorted((cache / namespace).rglob("*.aw2s"))
            if len(records) != count:
                raise SystemExit(f"Expected {count} records in {namespace}, found {len(records)}")
            for record in records:
                copy = record.with_suffix(".metallib")
                result = convert(tool, src, replay, record, "--out", copy)
                library = copy.read_bytes()
                expected_library = {
                    "key": result["key"], "producer": result["producer"],
                    "function": result["reflection"]["metal_entry"],
                    "stage": result["reflection"]["stage"],
                    "metallib_bytes": len(library),
                    "metallib_sha256": hashlib.sha256(library).hexdigest(),
                }
                if by_key.pop(record.stem, None) != expected_library:
                    raise SystemExit(f"Batch library did not match the stored record {record}")
                tag = {"macosx": 0x81, "iphoneos": 0x82, "iphonesimulator": 0x87}[sdk]
                header = bytes([tag]) + b"".join(int(n).to_bytes(2, "little") for n in version.split("."))
                if (result["library_target"] != {"sdk": sdk, "deployment": version}
                        or not library.startswith(b"MTLB") or library[11:16] != header
                        or int.from_bytes(library[16:24], "little") != len(library)):
                    raise SystemExit(f"Wrong library target in {record}: {result['library_target']}")
        if by_key:
            raise SystemExit(f"Missing stored records for {target}: {sorted(by_key)}")
        print(f"Checked {target} mixed batch, 6 cold libraries and 12 verified disk hits", flush=True)
    denied = subprocess.run(command + ["--native-target", targets[0][1]],
                            env=dict(env, PORT_SHADER_BACKEND="cache-only"), capture_output=True)
    if not denied.returncode or b"requires an enabled build host" not in denied.stdout + denied.stderr:
        raise SystemExit("Targeted compilation was not rejected by the sealed player")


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
        check_batch(kit / "port-factory", src, root, env, args.spirv_val)
        check_target_batch(kit / "port-factory", src, root, env, targets)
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
