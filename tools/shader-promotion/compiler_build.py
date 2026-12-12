#!/usr/bin/env python3
"""Check Cargo's native compiler fingerprint against the intended source tree."""
import argparse
import hashlib
import json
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


def verified_build(transcript, crate):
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
    result = dict(compiler=expected, features=features, reused_library=reused,
                  cargo_sha256=hashlib.sha256(data).hexdigest())
    return result, events


# A release kit includes a static host archive much larger than any one
# shader. Search the same bytes we hash, including identities split by I/O.
PROGRAM_CHUNK_SIZE = 256 * 1024


def program_hash(executable, expected):
    needle = checked_id([expected]).encode("ascii") if expected is not None else None
    overlap = b""
    digest = hashlib.sha256()
    with executable.open("rb") as stream:
        while block := stream.read(PROGRAM_CHUNK_SIZE):
            digest.update(block)
            if needle is not None:
                window = overlap + block
                if needle in window:
                    needle = None
                else:
                    overlap = window[1 - len(needle):]
        if not stream.tell():
            raise ValueError(f"empty program {executable.name}")
    if needle is not None:
        raise ValueError(f"native compiler identity absent from executable {executable.name}")
    return digest.hexdigest()


def verify(transcript, executable, crate):
    result, _ = verified_build(transcript, crate)
    result["executable_sha256"] = program_hash(executable, result["compiler"])
    return result


def check_loader_pair(crate, runner, archive):
    # Both artifacts need the universal macOS CLI configuration. A shader
    # identity can also occur in an embedding library with no app entry.
    source = crate.resolve().parent / "port-loader" / "src"
    for row, relative in [(runner, "bin/port-runner.rs"), (archive, "lib.rs")]:
        if Path(row["target"]["src_path"]).resolve() != source / relative:
            raise ValueError("port-loader and the intended checkout disagree")
        features = row["features"]
        if (not isinstance(features, list) or not all(isinstance(x, str) for x in features)
                or sorted(features) not in (["cli"], ["cli", "default"])):
            raise ValueError("expected universal port-loader CLI features")
    if sorted(runner["features"]) != sorted(archive["features"]):
        raise ValueError("inconsistent port-loader features")


def kit_hashes(transcript, release, crate, programs, examples):
    """Return checksums for exactly the selected Cargo outputs before copying."""
    if not programs or not examples:
        raise ValueError("expected both kit programs and examples")
    result, events = verified_build(transcript, crate)
    hashes = {}
    for names, kind, root in [(programs, "bin", release), (examples, "example", release / "examples")]:
        for name in names:
            if name in hashes or not re.fullmatch("[a-z][a-z0-9_-]*", name):
                raise ValueError(f"invalid or duplicate kit tool {name!r}")
            # Use paths supplied by the build, never read a program chosen
            # by a transcript or substitute another target with its name.
            row = one((e for e in events if e["reason"] == "compiler-artifact"
                       and e["target"]["name"] == name and e["target"]["kind"] == [kind]
                       and e.get("executable") is not None), f"kit {kind} {name}")
            tool = root / name
            if (tool.is_symlink() or not tool.is_file() or not os.access(tool, os.X_OK)
                    or Path(row["executable"]).resolve() != tool.resolve()):
                raise ValueError(f"unexpected Cargo output for {name}")
            # This example writes fixture inputs. It does not run a
            # compiler or carry its cache identity after dead stripping.
            inputs = kind == "example" and name == "shader_inputs"
            hashes[name] = program_hash(tool, None if inputs else result["compiler"])
            if kind == "bin" and name == "port-runner":
                # A full kit links signed apps with the static library from
                # the very same port-loader build as the offline compiler.
                host = release / "libport_loader.a"
                archive = one((e for e in events if e["reason"] == "compiler-artifact"
                               and e["package_id"] == row["package_id"]
                               and e["target"]["name"] == "port_loader"
                               and isinstance(e["target"]["kind"], list)
                               and "staticlib" in e["target"]["kind"]), "static port-loader host")
                check_loader_pair(crate, row, archive)
                if (host.is_symlink() or not host.is_file() or
                        host.resolve() not in {Path(p).resolve() for p in archive["filenames"]}):
                    raise ValueError("unexpected Cargo output for libport_loader.a")
                hashes[host.name] = program_hash(host, result["compiler"])
    return hashes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("transcript", type=Path, help="complete Cargo --message-format=json output")
    parser.add_argument("executable", type=Path, help="exact test program or kit release directory")
    parser.add_argument("--crate", type=Path,
                        default=Path(__file__).resolve().parents[2] / "crates/dxil-metal",
                        help="trusted dxil-metal checkout whose build.rs will be compiled and run")
    parser.add_argument("--programs", nargs="+", help="verify these kit binaries in a release directory")
    parser.add_argument("--examples", nargs="+", help="verify these kit examples under release/examples")
    args = parser.parse_args()
    try:
        if args.programs is not None or args.examples is not None:
            hashes = kit_hashes(args.transcript, args.executable, args.crate, args.programs, args.examples)
            for name, digest in hashes.items():
                print(f"{digest}  {name}")
        else:
            print(json.dumps(verify(args.transcript, args.executable, args.crate), sort_keys=True))
    except (KeyError, TypeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
