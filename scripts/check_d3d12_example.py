#!/usr/bin/env python3
"""Check the signed triangle_compute.c example in a fresh home on a Metal 4 Mac."""

import argparse
import json
from pathlib import Path
import plistlib
import subprocess
import tempfile


PROFILE = r"""
(version 1)
(allow default)
(deny file-read* (regex #"/(libmetalirconverter|libdxilconv)([.][^/]*)?[.]dylib$"))
(deny process-exec (regex #"/(metal-shaderconverter|metal|metal-tt|metal-ar|metallib|dxilconv|dxil-metald|xcrun|dxc)$"))
(deny file-write* (subpath (param "APP")))
(deny file-read* (subpath (param "PRIVATE")))
(deny network-outbound (remote ip "*:*"))
"""


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check(app, denied, home):
    contents = app / "Contents"
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    exe = contents / "MacOS" / info["CFBundleExecutable"]
    signature = ["/usr/bin/codesign", "--verify", "--strict", "--deep", app]
    subprocess.run(signature, check=True)
    command = [
        "/usr/bin/sandbox-exec", "-D", f"APP={app}", "-D", f"PRIVATE={denied}",
        "-p", PROFILE, exe,
    ]
    for name in ("drive", "logs", "tmp", "empty"):
        (home / name).mkdir()
    env = {
        "HOME": str(home),
        "CFFIXED_USER_HOME": str(home),
        "TMPDIR": str(home / "tmp") + "/",
        "PATH": str(home / "empty"),
        "LANG": "en_US.UTF-8",
        "TRANSLATOR_HOME": str(home / "drive"),
        "PORT_LOG_DIR": str(home / "logs"),
        "PORT_HEADLESS": "1",
        "PORT_PREWARM_SHADER_THREADS": "2",
        "MTL_DEBUG_LAYER": "1",
        # Shader instrumentation can prevent usable device archive export.
        "MTL_SHADER_VALIDATION": "0",
    }

    def run(name, *args, expected_exit=0):
        result = subprocess.run(command + list(args), cwd=home, env=env, capture_output=True)
        (home / f"{name}.stdout").write_bytes(result.stdout)
        (home / f"{name}.stderr").write_bytes(result.stderr)
        require(result.returncode == expected_exit, f"{name} exited with {result.returncode}")
        return result

    def report(name, mode):
        data = json.loads(run(name, mode, "--json").stdout)
        require(data["ok"], f"{name} failed")
        row = data["data"]
        require(row["shader_compiler"] == "native", "Expected the native compiler")
        require(row["shader_backend"] == "cache-only", "Expected cache-only playback")
        for key in ("tier1_failed", "pso_failed", "tier1_new_compiles"):
            require(row[key] == 0, f"Unexpected {key} in {name}")
        return row

    missing = json.loads(run("missing", "--verify-pso-cache", "--json", expected_exit=1).stdout)
    require(not missing["ok"] and "archive-only cache miss" in missing["error"],
            "Strict verification did not identify the empty device cache")
    print("Strict verification rejected the empty device cache.")
    cold = report("prepare", "--prewarm-shaders")
    require(cold["was_cold_device"], "Expected a fresh device cache")
    require(cold["pso_new_compiles"] == 2, "Expected two local guest pipelines")
    print(f"Prepared two guest pipelines and {cold['utility_pipelines']} runtime pipelines.")
    warm = report("verify", "--verify-pso-cache")
    require(warm["shader_namespace"] == cold["shader_namespace"], "Compiler changed")
    verify = warm["verify"]
    require(verify["passed"], "Strict replay failed")
    for key, expected in {
        "tier1_total": 3, "tier1_hits": 3, "pso_total": 2, "pso_hits": 2,
        "archive_hits": 2, "compiles": 0, "tier1_compiles": 0,
    }.items():
        require(verify[key] == expected, f"Unexpected {key} in strict replay")

    boot = home / "boot.json"
    played = run("play", "--report-json", boot)
    log = played.stdout + b"\n" + played.stderr
    result = json.loads(boot.read_bytes())
    status = result["exit"]
    require(status["kind"] == "clean_exit" and status["code"] == 0, "Guest failed")
    shaders = result["shaders"]
    for key, expected in {
        "tier1_disk_hits": 3, "pso_archive_hits": 2, "tier1_compiles": 0,
        "pso_compiles": 0, "tier1_failures": 0, "pso_failures": 0,
    }.items():
        require(shaders[key] == expected, f"Unexpected {key} in guest playback")
    for file in (home / "logs").glob("*.log"):
        log += b"\n" + file.read_bytes()
    for error in (b"failed assertion", b"GPU Address Fault", b"IOGPUCommandBufferError"):
        require(error not in log, f"Unexpected Metal error {error!r}")
    for marker in (
        b"pixels corner=(0,64,255,255) center=(0,255,0,255) far=(0,64,255,255)",
        b"compute dispatch verified (64/64 float4 exact match)",
        b"PASS ALL",
    ):
        require(b"D3D12_E2E: " + marker in log, f"Missing {marker!r}")
    subprocess.run(signature, check=True)
    print("The Windows guest checked three pixels and 64 compute vectors.")
    print("Playback used three shader files and two archived pipelines with zero builds.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--deny-read", type=Path, help="also block a directory such as the checkout")
    args = parser.parse_args()
    home = Path(tempfile.mkdtemp(prefix="port-d3d12-")).resolve()
    print(f"Private run logs at {home}", flush=True)
    try:
        check(args.app.resolve(), (args.deny_read or home / "unused").resolve(), home)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"{error}. See {home}") from error


if __name__ == "__main__":
    main()
