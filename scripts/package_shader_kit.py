#!/usr/bin/env python3
"""Create a relocatable, checksummed archive from a trusted build_shader_kit.sh output."""

import argparse
import gzip
import hashlib
import io
import os
from pathlib import Path
import re
import struct
import subprocess
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[1]
TOOLS = {
    "port-factory", "port-game-launcher", "port-runner", "dxil-metald", "d3d12-replay",
    "vulkan-program", "vulkan-store", "native-coverage", "standalone-coverage",
    "vulkan-coverage", "portable_selection", "shader_inputs",
}
# The archive is a link input. It has no standalone executable signature.
FULL_KIT = TOOLS | {"libport_loader.a"}
# Offline Direct3D stages and links, shader batches and Vulkan programs.
# Keep this separate from the full distribution accepted by steam-convert.
COMPILERS = {
    "port-factory", "native-coverage", "standalone-coverage",
    "shader_inputs", "vulkan-program", "vulkan-coverage",
}
DRIVERS = {
    f"moltenvk/{kind}/{file}"
    for kind in ("capture", "sealed")
    for file in ("libMoltenVK.dylib", "MoltenVK-notices.txt")
}
# Keep the relative paths consumed by the example and the sample checker.
# Do not recursively copy workspaces, build output, or capture directories.
SUPPORT = (
    "LICENSE-APACHE", "LICENSE-LGPL-2.1", "LICENSE-MIT", "THIRD_PARTY_NOTICES.md",
    "docs/SHADER_KIT.md", "docs/SHADER_READINESS.md", "docs/SHADERS.md", "docs/WHATS_NEEDED.md",
    "docs/D3D10.md", "docs/FRAME_RECIPE_REPORT.md", "docs/OFFLINE_SHADERS.md",
    "docs/OPENGL_PROGRAMMABLE.md", "docs/PORTABLE_SHADER_COMPILERS.md",
    "docs/SM13_ARTIFACTS.md", "docs/VULKAN_PACKAGING.md", "docs/VULKAN_PROGRAMS.md",
    "docs/VULKAN_SHADERS.md", "docs/VULKAN_STORE.md", "docs/design/SHADER_KIT_COVERAGE.md",
    "crates/d3d12-metal/examples/native-coverage/README.md",
    "crates/d3d12-replay/README.md", "crates/d3d12-replay/MEASUREMENT.md",
    "crates/d3d12-replay/TEXTURE_SUBSET.md",
    "crates/dxil-metal/examples/standalone-coverage/README.md",
    "crates/dxil-metal/examples/vulkan-coverage/README.md",
    "crates/dxil-metal/examples/vulkan-coverage/package-programs.jq",
    "crates/dxil-metal/examples/vulkan-coverage/samples-cross-language.json",
    "crates/dxil-metal/examples/vulkan-coverage/samples-programs.json",
    "crates/dxil-metal/examples/vulkan-coverage/samples-zero-hit.json",
    "crates/dxil-metal/tools/spirv-reference/README.md",
    "crates/dxil-metal/tools/spirv-reference/recover-samples.py",
    "crates/dxil-metal/tools/spirv-reference/recovery.json",
    "crates/port-loader/tests/d3d12/triangle_compute.c",
    "scripts/build_d3d12_example.sh", "scripts/check_d3d12_example.py",
    "scripts/check_d3d_capture.py", "scripts/check_dispatches.py", "scripts/compare_dispatches.py",
    "scripts/locate_dispatch.py", "scripts/repeat_dispatches.py", "scripts/check_recipe_trace.py",
    "scripts/check_precompiled_app.sh", "scripts/check_shader_kit.py",
    "scripts/check_vulkan_samples.py",
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def regular(root, relative):
    file = root
    for name in Path(relative).parts:
        file /= name
        require(not file.is_symlink(), f"unexpected symlink at {file}")
    require(file.is_file() and file.stat().st_size > 0, f"missing or empty file at {file}")
    return file


def digest(stream):
    h = hashlib.sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b""):
        h.update(block)
    return h.hexdigest()


def inventory(text):
    files = {}
    for line in text.splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  (.+)", line)
        require(match, "invalid SHA256SUMS line")
        h, name = match.groups()
        require(name in FULL_KIT or name in DRIVERS, f"unknown kit entry {name!r}")
        require(name not in files, f"duplicate kit entry {name}")
        files[name] = h
    require(set(files) in (FULL_KIT, FULL_KIT | DRIVERS),
            "expected every tool, libport_loader.a and either both drivers with notices or neither")
    return files


def payload(kit, root=ROOT):
    manifest = regular(kit, "SHA256SUMS")
    content = manifest.read_bytes()
    pins = inventory(content.decode("ascii"))
    files = {"bin/SHA256SUMS": manifest}
    files.update((f"bin/{name}", regular(kit, name)) for name in pins)
    files.update((name, regular(root, name)) for name in SUPPORT)
    files["README.md"] = regular(root, "scripts/shader_kit_readme.md")
    checksums = {}
    for name, file in files.items():
        with file.open("rb") as f:
            h = digest(f)
        if name == "bin/SHA256SUMS":
            require(h == hashlib.sha256(content).hexdigest(), "kit manifest changed")
        elif name.startswith("bin/"):
            require(pins[name[4:]] == h, f"kit hash mismatch for {name}")
        checksums[name] = h
    return files, checksums


def sums_bytes(hashes):
    return "".join(f"{h}  {name}\n" for name, h in sorted(hashes.items())).encode("ascii")


def compiler_payload(files, hashes, scratch, root=ROOT):
    """Select only offline tools from a verified kit. Regenerate the inner inventory."""
    selected = {name: hashes[f"bin/{name}"] for name in COMPILERS}
    index = scratch / "SHA256SUMS"
    index.write_bytes(sums_bytes(selected))
    # Only the offline guides, fixtures and coverage checks accompany these tools.
    keep = {f"bin/{name}" for name in COMPILERS} | {
        "LICENSE-APACHE", "LICENSE-LGPL-2.1", "LICENSE-MIT", "THIRD_PARTY_NOTICES.md",
        "scripts/check_shader_kit.py", "scripts/check_d3d_capture.py",
        "scripts/check_vulkan_samples.py", "crates/d3d12-metal/examples/native-coverage/README.md",
        # The offline diagnostics read existing reports and don't need a live device.
        "scripts/check_dispatches.py", "scripts/compare_dispatches.py", "scripts/locate_dispatch.py",
        "crates/d3d12-replay/README.md", "crates/d3d12-replay/MEASUREMENT.md",
        "crates/d3d12-replay/TEXTURE_SUBSET.md",
    }
    keep.update(name for name in SUPPORT if name.startswith(("docs/", "crates/dxil-metal/")))
    data = {name: files[name] for name in keep}
    pins = {name: hashes[name] for name in keep}
    data["bin/SHA256SUMS"] = index
    data["README.md"] = regular(root, "scripts/shader_compiler_readme.md")
    for name in ("bin/SHA256SUMS", "README.md"):
        with data[name].open("rb") as stream:
            pins[name] = digest(stream)
    return data, pins


def executable(name):
    return (name.startswith("bin/") and name[4:] in TOOLS) or name.endswith((".dylib", ".sh", ".py"))


def check_host_object(stream, end):
    """Require a native macOS object usable at the static runner's link target."""
    require(end - stream.tell() >= 32, "short Mach-O archive member")
    magic, cpu, _, kind, count, size, _, _ = struct.unpack("<8I", stream.read(32))
    # mach_header_64, CPU_TYPE_ARM64, MH_OBJECT.
    require((magic, cpu, kind) == (0xFEEDFACF, 0x0100000C, 1),
            "expected a native arm64 object in the static archive")
    limit = stream.tell() + size
    require(limit <= end and count <= size // 8, "invalid Mach-O command table")
    target = None
    for _ in range(count):
        start = stream.tell()
        require(start + 8 <= limit, "short Mach-O command")
        cmd, length = struct.unpack("<II", stream.read(8))
        require(length >= 8 and length % 8 == 0 and start + length <= limit,
                "invalid Mach-O command size")
        require(cmd not in (0x24, 0x25, 0x2F, 0x30), "unexpected legacy deployment target")
        if cmd == 0x32:  # LC_BUILD_VERSION, required for arm64 macOS
            require(target is None and length >= 24, "invalid Mach-O build version")
            platform, target, _, tools = struct.unpack("<4I", stream.read(16))
            require(platform == 1 and length == 24 + 8 * tools, "expected a macOS build version")
        stream.seek(start + length)
    require(stream.tell() == limit and target, "missing macOS deployment target")
    # Match RUNNER_MIN_MACOS in port-factory's macos_bundle.rs.
    require(target <= (27 << 16), "static host object requires newer than macOS 27.0")


def check_host_objects(stream):
    """Check each member before asking nm for native symbols only."""
    # With --no-llvm-bc, nm silently skips standalone bitcode members.
    # Allow embedded IR inside native objects, but never a second link
    # input whose definitions would be invisible to the symbol check.
    limit = os.fstat(stream.fileno()).st_size
    require(stream.read(8) == b"!<arch>\n", "expected a static port-loader archive")
    objects = 0
    first = True
    has_names = False
    while stream.tell() < limit:
        header = stream.read(60)
        size = header[48:58].rstrip(b" ")
        require(len(header) == 60 and header[58:] == b"\x60\n" and size.isdigit(),
                "invalid static archive member header")
        size = int(size)
        end = stream.tell() + size
        following = end + (size & 1)
        require(following <= limit, "truncated static archive member")
        name = header[:16].rstrip(b" ")
        if name.startswith(b"#1/"):
            # BSD extended names include padding in the length. Only
            # the short archive index names are needed for classification.
            require(name[3:].isdigit() and 0 < int(name[3:]) <= size,
                    "invalid static archive member name")
            length = int(name[3:])
            start = stream.tell() + length
            name = stream.read(length).rstrip(b"\0") if length <= 32 else None
            stream.seek(start)
        index = first and name in {b"__.SYMDEF", b"__.SYMDEF SORTED", b"__.SYMDEF_64",
                                    b"__.SYMDEF_64 SORTED", b"/", b"/SYM64/"}
        first = False
        if not objects and not has_names and name == b"//":
            has_names = True
        elif not index:
            check_host_object(stream, end)
            objects += 1
        stream.seek(following)
    require(objects, "expected a nonempty static port-loader archive")


def check_static_host(file):
    # A previous host can carry the right shader identity and still lack
    # the macOS app entry point. Check the link input before compression.
    with file.open("rb") as stream:
        check_host_objects(stream)
    subprocess.run(["/usr/bin/lipo", file, "-verify_arch", "arm64"], check=True)
    # Inspect the Mach-O symbols available to the native linker. Rust objects
    # may also embed optional LLVM bitcode produced by a newer LLVM than
    # the one in Xcode. That copy can even name different functions.
    command = ["/usr/bin/nm", "--no-llvm-bc", "-arch", "arm64", "-gU", "-B", file]
    with subprocess.Popen(command, stdout=subprocess.PIPE) as symbols:
        # A release archive can contain hundreds of thousands of symbols.
        # Consume all output and check nm's status even after the first hit.
        count = sum(bool(re.fullmatch(rb"[0-9A-Fa-f]+\s+T\s+_port_static_runner_main", line.strip()))
                    for line in symbols.stdout if b"_port_static_runner_main" in line)
        if symbols.wait():
            raise subprocess.CalledProcessError(symbols.returncode, command)
    require(count == 1, f"expected one arm64 definition of _port_static_runner_main, found {count}")


def check_binaries(files, *, compiler_only=False):
    if not compiler_only:
        check_static_host(files["bin/libport_loader.a"])
    for name, file in files.items():
        if not name.startswith("bin/") or not executable(name):
            continue
        subprocess.run(["/usr/bin/lipo", file, "-verify_arch", "arm64"], check=True)
        subprocess.run(["/usr/bin/codesign", "--verify", "--strict", file], check=True)
        links = subprocess.check_output(["/usr/bin/otool", "-L", file], text=True)
        # The first line prints the input path, which the caller controls.
        links = "\n".join(links.splitlines()[1:])
        require(not re.search(r"lib(metalirconverter|dxilconv)\.dylib", links, re.I),
                f"external converter linked by {name}")


def add(archive, name, src, size, mode):
    entry = tarfile.TarInfo(name)
    entry.mode = mode
    entry.size = size
    archive.addfile(entry, src)


def write_archive(out, prefix, files, sums):
    # A fixed order, file modes and empty owner metadata keep the result
    # independent of caller identity, mtimes and temporary directory names.
    with out.open("xb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=4) as stream:
            with tarfile.open(mode="w|", fileobj=stream, format=tarfile.USTAR_FORMAT) as archive:
                add(archive, f"{prefix}/SHA256SUMS", io.BytesIO(sums), len(sums), 0o644)
                for name, file in sorted(files.items()):
                    with file.open("rb") as src:
                        add(archive, f"{prefix}/{name}", src, os.fstat(src.fileno()).st_size,
                            0o755 if executable(name) else 0o644)


def verify_archive(file, prefix, checksums):
    # Verify what actually went into the archive, without extracting it.
    expected = {f"{prefix}/{k}": v for k, v in checksums.items()}
    # Let gzip check the CRC and size at EOF, even if the tar reader
    # stops at the end marker before consuming the compressed trailer.
    with gzip.open(file, "rb") as stream:
        with tarfile.open(fileobj=stream, mode="r|") as archive:
            for entry in archive:
                name = entry.name
                require(name in expected and entry.isreg(), f"unexpected archive member {name}")
                mode = 0o755 if executable(name[len(prefix) + 1:]) else 0o644
                require(entry.mode == mode, f"wrong file mode for {name}")
                with archive.extractfile(entry) as src:
                    require(digest(src) == expected.pop(name), f"archive hash mismatch for {name}")
        while stream.read(1024 * 1024):
            pass
    require(not expected, f"missing archive members {sorted(expected)}")


def package(kit, out, *, compiler_only=False):
    require(not out.exists() and not out.is_symlink(), "choose a new output directory")
    files, hashes = payload(kit)
    check_binaries(files, compiler_only=compiler_only)
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        if compiler_only:
            files, hashes = compiler_payload(files, hashes, Path(tmp))
        sums = sums_bytes(hashes)
        identity = hashlib.sha256(sums).hexdigest()
        kind = "compiler" if compiler_only else "kit"
        prefix = f"port-factory-shader-{kind}-arm64-{identity[:16]}"
        file = Path(tmp) / f"{prefix}.tar.gz"
        write_archive(file, prefix, files, sums)
        verify_archive(file, prefix, {**hashes, "SHA256SUMS": identity})
        with file.open("rb") as src:
            checksum = digest(src)
        sidecar = Path(tmp) / f"{file.name}.sha256"
        sidecar.write_text(f"{checksum}  {file.name}\n", encoding="ascii")
        out.mkdir()
        file.rename(out / file.name)
        sidecar.rename(out / sidecar.name)
    return out / file.name


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path, help="directory written by build_shader_kit.sh")
    parser.add_argument("out", type=Path, help="new directory for the archive and its SHA-256")
    parser.add_argument("--compiler-only", action="store_true",
                        help="include only the offline compiler, coverage tools and their support files")
    args = parser.parse_args()
    try:
        print(package(args.kit.resolve(strict=True), args.out, compiler_only=args.compiler_only))
    except (OSError, EOFError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from error
