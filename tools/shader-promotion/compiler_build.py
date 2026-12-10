#!/usr/bin/env python3
"""Check Cargo's native compiler fingerprint against the intended source tree."""
import argparse
import hashlib
import json
import mmap
from pathlib import Path
import os
import re
import subprocess
import tempfile


def one(items, name):
    rows = list(items)
    if len(rows) != 1:
        raise ValueError(f"expected one {name}, found {len(rows)}")
    return rows[0]


def checked_id(values):
    value = one(values, "native compiler identity")
    if not isinstance(value, str) or not re.fullmatch("[0-9a-f]{32}", value):
        raise ValueError("invalid native compiler identity")
    return value


def identify(events, crate):
    artifacts = [e for e in events if e["reason"] == "compiler-artifact"]
    lib = one((e for e in artifacts if e["target"]["name"] == "dxil_metal"
               and e["target"]["kind"] == ["lib"]), "dxil-metal library")
    package = lib["package_id"]
    script = one((e for e in artifacts if e["package_id"] == package
                  and e["target"]["kind"] == ["custom-build"]), "compiler build script")
    for row, relative in [(lib, "src/lib.rs"), (script, "build.rs")]:
        if Path(row["target"]["src_path"]).resolve() != crate / relative:
            raise ValueError("Cargo and the intended checkout disagree")
    if not isinstance(lib["fresh"], bool):
        raise ValueError("invalid library reuse indicator")
    features = lib["features"]
    if not isinstance(features, list) or any(
            not isinstance(x, str) or not re.fullmatch("[A-Za-z0-9_-]+", x) for x in features):
        raise ValueError("unexpected compiler feature")
    if (len(set(features)) != len(features) or not isinstance(script["features"], list)
            or sorted(features) != sorted(script["features"])):
        raise ValueError("inconsistent compiler features")
    output = one((e for e in events if e["reason"] == "build-script-executed"
                  and e["package_id"] == package), "compiler build output")
    recorded = checked_id(v for k, v in output["env"] if k == "PORT_SHADER_BUILD")
    return recorded, sorted(features), lib["fresh"]


def rebuild(crate, features):
    # Use the project's actual traversal, feature order and hash implementation.
    # Never run a command or select a working directory from a Cargo transcript.
    with tempfile.TemporaryDirectory(prefix="shader-identity-") as tmp:
        tool = Path(tmp).resolve() / "identity"
        args = ["rustc", "--edition=2021", "build.rs", "-o", tool]
        for name in features:
            args.extend(["--cfg", f'feature="{name}"'])
        subprocess.run(args, cwd=crate, check=True)
        return run_identity(tool, crate, features)


def run_identity(tool, crate, features):
    # Reconstruct Cargo's build-script environment even if the checker
    # itself was launched from a build with a different feature set.
    env = dict(os.environ, OUT_DIR=str(tool.parent), CARGO_CFG_FEATURE=",".join(features))
    lines = subprocess.check_output([tool], cwd=crate, env=env, text=True).splitlines()
    marker = "cargo:rustc-env=PORT_SHADER_BUILD="
    return checked_id(line[len(marker):] for line in lines if line.startswith(marker))


def verify(transcript, executable, crate):
    data = transcript.read_bytes()
    events = [json.loads(line) for line in data.splitlines()]
    if not events or any(not isinstance(e, dict) for e in events):
        raise ValueError("expected Cargo build events")
    if (events[-1].get("reason") != "build-finished"
            or events[-1].get("success") is not True
            or any(e.get("reason") == "build-finished" for e in events[:-1])):
        raise ValueError("missing successful Cargo completion")
    recorded, features, reused = identify(events, crate.resolve())
    expected = rebuild(crate.resolve(), features)
    if expected != recorded:
        raise ValueError(f"stale compiler: source {expected}, Cargo {recorded}")
    with executable.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as image:
        if image.find(expected.encode("ascii")) < 0:
            raise ValueError("native compiler identity absent from executable")
        binary_sha256 = hashlib.sha256(image).hexdigest()
    return dict(compiler=expected, features=features, reused_library=reused,
                cargo_sha256=hashlib.sha256(data).hexdigest(), executable_sha256=binary_sha256)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("transcript", type=Path, help="complete Cargo --message-format=json output")
    parser.add_argument("executable", type=Path, help="exact uncompressed program selected for testing")
    parser.add_argument("--crate", type=Path,
                        default=Path(__file__).resolve().parents[2] / "crates/dxil-metal",
                        help="trusted dxil-metal checkout whose build.rs will be compiled and run")
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.transcript, args.executable, args.crate), sort_keys=True))
    except (KeyError, TypeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
