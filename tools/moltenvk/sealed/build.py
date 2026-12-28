"""Emit the pinned driver's command sources, compile them offline and embed the library."""

import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path


HERE = Path(__file__).resolve().parent
FLAGS = [
    "-target", "air64-apple-macos26.0", "-std=metal4.0", "-O2",
    "-fmetal-math-mode=fast", "-fmetal-math-fp32-functions=fast",
]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def entries(path):
    # These three pinned translation units use plain global entries or one
    # namespace per generated function. Check this inventory again on load
    # through the public MTLLibrary.functionNames API.
    scope = ""
    for line in path.read_text().splitlines():
        if match := re.match(r"namespace (\w+) \{", line):
            scope = match[1] + "::"
        if match := re.match(r"(?:kernel|vertex|fragment) \w+ (\w+)\(", line):
            yield scope + match[1]


def build(root):
    src = root / "src"
    mvk = src / "MoltenVK/MoltenVK"
    commands = mvk / "Commands"
    work = root / "utilities"
    work.mkdir()
    shutil.copyfile(HERE / "PFCommandLibrary.h", commands / "PFCommandLibrary.h")
    includes = [
        *sorted(p for p in mvk.iterdir() if p.is_dir()),
        src / "Common", src / "MoltenVK/include", src / "MoltenVKShaderConverter",
        src / "MoltenVKShaderConverter/include", src / "MoltenVKShaderConverter/SPIRV-Cross",
        src / "MoltenVKShaderConverter/SPIRV-Tools/include",
    ]
    xcrun = ["xcrun", "-sdk", "macosx"]
    subprocess.run([
        *xcrun, "clang++", "-std=c++17", "-Wno-deprecated-declarations",
        *[f"-I{p}" for p in includes], HERE / "emit.mm", mvk / "OS/NSString+MoltenVK.mm",
        "-framework", "Foundation", "-framework", "Metal", "-o", "emit",
    ], cwd=work, check=True)
    subprocess.run(["./emit"], cwd=work, check=True)

    sources = [work / f"{name}.metal" for name in ("static", "watermark", "generated")]
    names = [name for source in sources for name in entries(source)]
    # 28 upstream commands, 2 watermark, 2 clear vertices, 1 typed clear
    # fragment, 32 color blits and 9 depth/stencil blits.
    if len(names) != 74 or len(set(names)) != len(names):
        raise ValueError(f"unexpected or duplicate command entries: {names}")
    air = []
    for source in sources:
        obj = source.with_suffix(".air").name
        subprocess.run([*xcrun, "metal", *FLAGS, "-c", source.name, "-o", obj], cwd=work, check=True)
        air.append(obj)
    library = work / "commands.metallib"
    subprocess.run([*xcrun, "metallib", *air, "-o", library.name], cwd=work, check=True)
    data = library.read_bytes()
    if not data.startswith(b"MTLB"):
        raise ValueError("Metal did not produce a library")
    with (commands / "PFCommandLibrary.inc").open("w") as f:
        f.write("static const unsigned char pfCommandBytes[] = {\n")
        for i in range(0, len(data), 24):
            f.write(",".join(map(str, data[i:i+24])) + ",\n")
        f.write("};\nstatic NSArray<NSString*>* pfCommandNames() { return @[\n")
        for name in names:
            f.write(f'    @"{name}",\n')
        f.write("]; }\n")

    inputs = [
        *sorted((root / "downloads").glob("*.tgz")),
        HERE.parent / "build.sh", HERE.parent / "metadata-v1.patch",
        HERE.parent / "swapchain-race-v1.patch", HERE.parent / "sealed-v1.patch",
        HERE / "emit.mm", HERE / "PFCommandLibrary.h", HERE / "build.py",
    ]
    manifest = {
        "version": 1, "driver": "MoltenVK 1.4.0 arm64 macOS 26.0",
        "flags": FLAGS, "functions": sorted(names),
        "xcode": subprocess.check_output(["xcodebuild", "-version"], text=True).strip(),
        "sdk": subprocess.check_output([*xcrun, "--show-sdk-build-version"], text=True).strip(),
        "metal": subprocess.check_output([*xcrun, "metal", "--version"], text=True).splitlines()[0],
        "sha256": {p.name: digest(p) for p in [*inputs, *sources, library]},
    }
    (work / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    print(f"Embedded {len(names)} command functions, SHA-256 {digest(library)}")


if __name__ == "__main__":
    build(Path(sys.argv[1]).resolve())
