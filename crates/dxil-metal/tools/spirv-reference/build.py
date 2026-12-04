"""Explicit, local-only build. No downloads during Cargo builds or shader conversion."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
OUT = REPO / "out/spirv-reference"
BIN = OUT / "build"
PINS = HERE / "sources.json"
STAMP = BIN / "inputs.json"


def inputs():
    # Refuse to attribute a stale binary to a newer pin, wrapper or Cargo lock.
    return {
        p.name: hashlib.sha256(p.read_bytes()).hexdigest()
        for p in (
            PINS,
            HERE / "CMakeLists.txt",
            HERE / "translate.mm",
            HERE / "gpu.mm",
            HERE / "inspect.rs",
            REPO / "Cargo.lock",
        )
    }


def rustc(source, output):
    lib = REPO / "target/debug"
    return [
        "rustc",
        "--edition=2021",
        "-Cpanic=abort",
        "-Dwarnings",
        source,
        "--extern",
        f"dxil_metal={lib}/libdxil_metal.rlib",
        "-L",
        f"dependency={lib}/deps",
        "-o",
        output,
    ]


def sources(offline):
    # Extract the verified archives together, without checking out any repositories.
    target = OUT / hashlib.sha256(PINS.read_bytes()).hexdigest()
    if target.is_dir():
        return target
    cache = OUT / "archives"
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=OUT) as tmp:
        root = Path(tmp) / "src"
        for repo, commit, digest, subdir in json.loads(PINS.read_text()):
            archive = cache / f"{commit}.tgz"
            source = archive
            if not archive.exists():
                if offline:
                    raise SystemExit(f"Missing pinned source {archive}")
                url = f"https://codeload.github.com/{repo}/tar.gz/{commit}"
                source = Path(tmp) / "download"
                subprocess.run(["curl", "-fLsS", "--retry", "2", url, "-o", source], check=True)
            if hashlib.sha256(source.read_bytes()).hexdigest() != digest:
                raise SystemExit(f"SHA-256 mismatch for {repo} at {commit}")
            if source != archive:
                source.rename(archive)
            dest = root / subdir
            dest.mkdir(parents=True, exist_ok=True)
            subprocess.run(["tar", "-xf", archive, "-C", dest, "--strip-components=1"], check=True)
        root.rename(target)
    return target


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="require cached sources")
    args = parser.parse_args()
    jobs = os.environ.get("CARGO_BUILD_JOBS", "4")
    env = dict(
        os.environ,
        CARGO_TARGET_DIR=str(REPO / "target"),
        CARGO_BUILD_JOBS=jobs,
        RUSTC_WRAPPER="",
        GIT_CEILING_DIRECTORIES=str(OUT),
    )
    if args.offline:
        env["CARGO_NET_OFFLINE"] = "true"
    before = inputs()
    STAMP.unlink(missing_ok=True)

    def run(*argv):
        subprocess.run(argv, cwd=REPO, env=env, check=True)

    run(
        "cmake",
        "-S",
        HERE,
        "-B",
        BIN,
        "-G",
        "Ninja",
        f"-DDXIL_SOURCE={sources(args.offline)}",
        "-DCMAKE_BUILD_TYPE=Release",
        "-DCMAKE_POLICY_VERSION_MINIMUM=3.10",
    )
    run("cmake", "--build", BIN, "--parallel", jobs)
    # Link the existing, locked readers and Naga backend without adding a workspace
    # target, Cargo feature, second lockfile or copies of the binary codecs.
    run("cargo", "build", "--locked", "-p", "dxil-metal", "--lib", "--no-default-features")
    run(*rustc(HERE / "inspect.rs", BIN / "inspect"))
    if inputs() != before:
        raise SystemExit("Build inputs changed. Run build.py again.")
    STAMP.write_text(json.dumps(before, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
