"""Compile a caller's unmodified Zstandard decoder as a standalone PE and an x86 control."""

from pathlib import Path
import random
import subprocess


def files(lib: Path) -> list:
    if lib is None:
        raise ValueError("provide the Zstandard lib directory")
    lib = lib.resolve()
    src = [lib / "common" / f"{name}.c" for name in
           ("debug", "entropy_common", "error_private", "fse_decompress", "xxhash", "zstd_common")]
    src += [lib / "decompress" / f"{name}.c" for name in
            ("huf_decompress", "zstd_ddict", "zstd_decompress", "zstd_decompress_block")]
    for f in [*src, lib / "zstd.h", lib / "zstd_errors.h"]:
        if not f.is_file():
            raise ValueError(f"missing Zstandard file {f.relative_to(lib)}")
    return src


def inputs(periodic: bytes) -> dict:
    # A structured byte sequence and a high-entropy stream over 32 symbols
    # exercise very different parts of a real decoder.
    rng = random.Random(14)
    return {"zstd_periodic": periodic,
            "zstd_symbols": bytes(rng.getrandbits(5) for _ in periodic)}


def control(periodic: bytes, iterations: int) -> dict:
    n = len(periodic)
    result = {}
    for name, data in inputs(periodic).items():
        digest = 0x7f4a7c159e3779b9
        for j in range(iterations // n):
            k = (digest + j) % n
            value = data[k] << 8 | data[(k + n // 2) % n]
            digest = ((digest ^ value) * 0xd6e8feb86659fd93) & ((1 << 64) - 1)
        result[name] = digest
    return result


def frames(root: Path, periodic: bytes):
    def pack(data):
        frame = subprocess.run(["zstd", "-q", "-3", "-c", "--check"], input=data,
                               stdout=subprocess.PIPE, check=True).stdout
        if subprocess.run(["zstd", "-qdc"], input=frame, stdout=subprocess.PIPE, check=True).stdout != data:
            raise RuntimeError("Zstandard fixture failed round trip")
        return frame

    def array(name, data):
        lines = [f"static const u8 {name}[] = {{"]
        lines += [",".join(map(str, data[i:i + 64])) + "," for i in range(0, len(data), 64)]
        return "\n".join(lines + ["};", ""])

    stream = inputs(periodic)["zstd_symbols"]
    header = array("periodic", pack(periodic)) + array("stream", stream) + array("symbols", pack(stream))
    (root / "frames.h").write_text(header, encoding="ascii")


def compile_guest(root: Path, periodic: bytes, lib: Path, flags: list) -> list:
    src = files(lib)
    frames(root, periodic)
    # Compile with the normal Windows headers. Explicitly link the small
    # CRT interface and our own entry point, without a second CRT startup.
    (root / "msvcrt.def").write_text(
        "LIBRARY msvcrt.dll\nEXPORTS\nmemmove\nmemcpy\nmemset\nmemcmp\nfree\nmalloc\ncalloc\n",
        encoding="ascii")
    subprocess.run(["zig", "dlltool", "-m", "i386:x86-64", "-d", "msvcrt.def", "-l", "msvcrt.lib"],
                   cwd=root, check=True)
    cc = ["zig", "cc", "-target", "x86_64-windows-gnu"]
    shared = [*flags, "-DZSTD_DISABLE_ASM", "-DDYNAMIC_BMI2=0", "-I", str(lib.resolve())]
    objects = []
    for f in [Path("workloads.c"), *src]:
        objects.append(f.stem + ".o")
        subprocess.run([*cc, "-c", "-ffunction-sections", *shared, f, "-o", objects[-1]],
                       cwd=root, check=True)
    subprocess.run([*cc, "-nostdlib", "-Wl,--gc-sections", "-Wl,--entry,mainCRTStartup",
                    "-Wl,--subsystem,console", "-o", "loops.exe", "loops.S", *objects,
                    "msvcrt.lib", "-lkernel32"], cwd=root, check=True)
    return [*shared, "workloads.c", *map(str, src)]
