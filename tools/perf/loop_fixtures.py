"""Standalone x86-64 loops for jitted, precompiled, and interpreter-only runners.

Every kernel returns an observable result. All data, code and table values are
generated here. The same kernel text also assembles as a native x86-64 macOS
control, without the Windows timing and reporting wrapper.
"""

from pathlib import Path
import re
import struct
import subprocess
import zlib
import sqlite_fixture
import zstd_fixture

# Each call visits the same number of elements, even for the short scans.
# Keep the control-flow and memory cases independent of the optimizer.
# At least 4 KiB of data for the 1,024-entry indirect lookups. Powers
# of two also keep the fixed 16-element short scan's work exact.
ELEMENT_COUNTS = tuple(1 << shift for shift in range(8, 17))
DEFAULT_ELEMENTS = 1024
SQLITE_SUITES = ("sqlite", "sqlite-order")
LIBRARIES = ("zlib", "zstd") + SQLITE_SUITES
LIBRARY_OPTS = ("O2", "O3", "Os")
ASSEMBLY_SUITES = ("assembly", "transfers")
COPY_SUITES = ("copy-sse", "copy-avx2")
SUITES = ASSEMBLY_SUITES + COPY_SUITES + ("compiled", "scalar", "compact", "avx2", "mixed", "general", "float") + LIBRARIES


def c_source(suite: str) -> Path:
    if suite in COPY_SUITES:
        return Path(__file__).with_name("loop_copies.c")
    sources = {"mixed": "loop_mixed.c", "general": "loop_general.c",
               "float": "loop_float.c", "zlib": "loop_zlib.c", "zstd": "loop_zstd.c",
               "sqlite": "loop_sqlite.c", "sqlite-order": "loop_sqlite_order.c"}
    return Path(__file__).with_name(sources.get(suite, "loop_workloads.c"))


def cases(suite: str) -> list:
    if suite == "assembly":
        return list(kernels())
    if suite == "transfers":
        return list(transfers(DEFAULT_ELEMENTS))
    return re.findall(r"^WORKLOAD\((\w+)\)$", c_source(suite).read_text(), flags=re.MULTILINE)


def kernels(elements=DEFAULT_ELEMENTS) -> dict:
    return {
        # The counter starts at -1. Neither the prefix nor the byte following
        # the terminator belongs to this scan.
        "scan": ("mov rax, -1", """
            inc rax
            cmp byte ptr [rcx + rax], 0
            jne @loop
        """, "", elements),
        "short_scan": ("mov rax, -1", """
            inc rax
            cmp byte ptr [rcx + rax], 0
            jne @loop
        """, "", 16),
        "wide_scan": ("mov rdx, -1\n mov r8d, 0x54", """
            inc rdx
            cmp word ptr [rcx + rdx*2], r8w
            jne @loop
        """, "mov rax, rdx", elements),
        "hash64": ("""
            lea r8, [rcx + @length]
            mov rax, 0xcbf29ce484222325
            mov r9, 0x100000001b3
        """, """
            movsx rdx, byte ptr [rcx]
            xor rax, rdx
            imul rax, r9
            inc rcx
            cmp rcx, r8
            jne @loop
        """, "", elements),
        "hash32": ("lea r8, [rcx + @length]\n mov eax, 0x811c9dc5", """
            movsx edx, byte ptr [rcx]
            inc rcx
            or edx, 32
            xor edx, eax
            imul eax, edx, 0x1000193
            cmp rcx, r8
            jne @loop
        """, "", elements),
        "table": ("lea r8, [rip + lookup_table]\n mov eax, 0xd054a21c", """
            movzx edx, byte ptr [rcx]
            lea rcx, [rcx + 1]
            movzx r9d, al
            xor r9, rdx
            shr eax, 8
            xor eax, dword ptr [r8 + r9*4]
            sub r10, 1
            jne @loop
        """, "", elements),
        "sum": ("xor eax, eax", """
            add rax, qword ptr [rcx]
            lea rcx, [rcx + 8]
            sub r10, 1
            jne @loop
        """, "", elements),
        "chase": ("lea rax, [rip + links]", """
            mov rax, qword ptr [rax]
            sub r10d, 1
            jne @loop
        """, "lea rdx, [rip + links]\n sub rax, rdx", elements),
        "copy": ("lea r8, [rip + output]\n sub r8, rcx", """
            mov eax, dword ptr [rcx]
            mov dword ptr [r8 + rcx], eax
            lea rcx, [rcx + 4]
            sub r10, 1
            jne @loop
        """, "xor rax, qword ptr [rip + output + 132]", elements),
        "fill": ("lea rdx, [rip + output]\n lea r8, [rdx + 8*@length]\n mov rax, 0xbadc0de", """
            mov qword ptr [rdx], rax
            add rdx, 8
            cmp rdx, r8
            jne @loop
        """, "mov rax, qword ptr [rdx - 16]", elements),
        "alu": ("mov eax, 25\n mov edx, 1", """
            add rax, rdx
            xor rdx, rax
            shl rax, 3
            lea rdx, [rdx + rax*2 + 7]
            sub r10d, 1
            jne @loop
        """, "xor rax, rdx", elements),
        "registers": ("mov eax, 19\n mov edx, 17", """
            add rax, rdx
            xor rdx, rax
            add edx, 0x55
            sub rax, 9
            and eax, 0x7fffffff
            or rax, rdx
            xor rax, 0x5a
            mov r8, rax
            add rdx, r8
            sub r10d, 1
            jne @loop
        """, "xor rax, rdx", elements),
        "indexed": ("xor edx, edx\n lea r8, [rip + output]", """
            mov rax, qword ptr [rcx + rdx*8]
            add rax, r10
            mov qword ptr [r8 + rdx*8], rax
            add edx, 1
            and edx, 1023
            sub r10d, 1
            jne @loop
        """, "xor rax, qword ptr [r8 + 80]", elements),
        "branch": ("mov eax, 71", """
            test r10d, 1
            jz @skip
            add rax, 3
        @skip:
            sub r10d, 1
            jne @loop
        """, "", elements),
        "call": ("mov eax, 19", """
            call leaf
            sub r10d, 1
            jne @loop
        """, "", elements),
        "packed": ("pxor xmm0, xmm0", """
            movdqu xmm1, xmmword ptr [rcx]
            paddd xmm0, xmm1
            lea rcx, [rcx + 16]
            sub r10d, 1
            jne @loop
        """, "movq rax, xmm0", elements),
    }


def transfers(elements):
    """One x86 load/store pair or one store per element, at the original width."""
    result = {}
    for size, move, reg in ((2, "mov", "ax"), (4, "mov", "eax"), (8, "mov", "rax"),
                            (16, "movdqu", "xmm0"), (32, "vmovdqu", "ymm0")):
        offsets = [("aligned", 0, 0), ("skew", 1, 3)]
        if size <= 8:
            offsets.extend([("src", 1, 0), ("dst", 0, 3)])
        for label, skew, dst in offsets + [("fill", 1, 3)]:
            fill = label == "fill"
            name = f"fill{size * 8}_skew" if fill else f"copy{size * 8}_{label}"
            # A different skew on each side exercises both granule crossings and
            # unaligned accesses contained within one granule.
            setup = f"lea r8, [rip + output + {dst}]\n mov qword ptr [r8], 0\n sub r8, rcx"
            read = f"{move} {reg}, [rcx + {skew}]"
            if fill:
                setup += "\n " + read
                read = ""
            loop = f"""
                {read}
                {move} [r8 + rcx], {reg}
                lea rcx, [rcx + {size}]
                sub r10, 1
                jne @loop
            """
            # Observe the beginning, middle and end of the output. A separate
            # differential test checks every byte and the live registers.
            end = size * elements
            finish = f"""
                mov rax, [rip + output + {dst}]
                rol rax, 17
                xor rax, [rip + output + {dst + end // 2}]
                rol rax, 23
                xor rax, [rip + output + {dst + end - 8}]
            """
            result[name] = (setup, loop, finish, elements)
    return result


def payload_bytes(elements):
    payload = [1 + (i * 187 + i // 11 + 77) % 255 for i in range(elements * 16)]
    payload[elements - 1] = 0
    return bytes(payload)


def copy_control(suite, elements, iterations):
    """Derive the expected digests from the input bytes without running guest code."""
    mask = (1 << 64) - 1
    if suite in COPY_SUITES:
        data = payload_bytes(elements)
        results = {}
        for name, size in (("pixels", 4), ("samples", 2), ("records", 8), ("blocks", 16), ("ordered", 4)):
            start = 0 if name == "blocks" else 1
            end = start + size * elements
            last = int.from_bytes(data[end - 4:end], "little")
            digest = 0x7f4a7c159e3779b9
            for j in range(iterations // elements):
                pos = start + ((digest + j) & (elements - 1))
                value = (int.from_bytes(data[pos:pos + 4], "little") + last * 0x100000001) & mask
                digest = ((digest ^ value) * 0xd6e8feb86659fd93) & mask
            results[name] = digest
        return results
    if suite != "transfers":
        raise ValueError("expected a transfer suite")
    data = payload_bytes(elements * 2 + 1)
    results = {}
    for name in cases(suite):
        op, bits, mode = re.fullmatch(r"(copy|fill)(\d+)_(\w+)", name).groups()
        size = int(bits) // 8
        start = int(mode in ("skew", "src"))
        end = size * elements
        output = data[start:start + end] if op == "copy" else data[start:start + size] * elements
        digest = int.from_bytes(output[:8], "little")
        for shift, pos in ((17, end // 2), (23, end - 8)):
            digest = ((digest << shift) | (digest >> (64 - shift))) & mask
            digest ^= int.from_bytes(output[pos:pos + 8], "little")
        results[name] = digest
    return results


def float_bytes(elements):
    # Two independent streams of single precision values followed by one
    # double stream. Keep the same 16 bytes per element as the integer tests.
    singles = [((i * 3371 % 65521) - 32760) / 3191 for i in range(2 * elements)]
    doubles = [((i * 619 % 16381) - 8190) / 1977 for i in range(elements)]
    return struct.pack(f"<{2 * elements}f{elements}d", *singles, *doubles)


def zlib_control(elements, iterations):
    """Compute all three expected digests outside the guest driver."""
    source = payload_bytes(elements)[:elements]
    mask = (1 << 64) - 1
    result = {}
    for name in cases("zlib"):
        digest = 0x7f4a7c159e3779b9
        for j in range(iterations // elements):
            seed = (digest + j) & 0xffffffff
            if name == "lib_crc":
                value = zlib.crc32(source, seed)
            elif name == "lib_adler":
                value = zlib.adler32(source, seed & 0x7fff)
            elif name == "lib_inflate":
                value = (zlib.adler32(source) << 8) | source[seed & (elements - 1)]
            else:
                raise ValueError(name)
            digest = ((digest ^ value) * 0xd6e8feb86659fd93) & mask
        result[name] = digest
    return result


def zlib_files(src):
    if src is None:
        raise ValueError("the zlib suite requires a zlib source directory")
    src = src.resolve()
    files = [src / (n + ".c") for n in ("adler32", "crc32", "inflate", "inftrees", "inffast", "zutil")]
    for file in files + [src / "zlib.h", src / "zconf.h"]:
        if not file.is_file():
            raise ValueError(f"missing zlib source {file.name}")
    return files


def zlib_flags(root, elements, src):
    files = zlib_files(src)
    source = payload_bytes(elements)[:elements]
    compressed = zlib.compress(source)
    if zlib.decompress(compressed) != source:
        raise RuntimeError("zlib fixture failed round trip")
    lines = [f"#define EXPECTED_ADLER {zlib.adler32(source)}u", "static const u8 compressed[] = {"]
    lines.extend(",".join(map(str, compressed[i:i + 64])) + "," for i in range(0, len(compressed), 64))
    (root / "compressed.h").write_text("\n".join(lines + ["};", ""]), encoding="ascii")
    return ["-DZ_SOLO", "-DZ_U4=unsigned", "-ffreestanding", "-I", str(src.resolve()), *map(str, files)]


def body(iterations: int, native: bool, suite: str, elements=DEFAULT_ELEMENTS) -> str:
    if elements not in ELEMENT_COUNTS or iterations <= 0 or iterations % elements:
        raise ValueError("need a whole number of calls with a supported element count")
    code = [".intel_syntax noprefix", ".text"]
    functions = {"assembly": kernels, "transfers": transfers}.get(suite)
    functions = functions(elements) if functions else {}
    for name, (setup, loop, finish, length) in functions.items():
        prefix = f"bench_{name}"
        label = "_" + prefix if native else prefix
        entry = f".globl {label}\n{label}:" if native else f".seh_proc {label}\n{label}:\n.seh_endprologue"
        data = {"short_scan": "short_data", "wide_scan": "wide_data"}.get(name, "source")
        kernel = f"""
        .p2align 5
        {entry}
            mov r11d, {iterations // length}
        @repeat:
            lea rcx, [rip + {data}]
            mov r10d, {length}
            {setup}
        @loop:
            {loop}
            {finish}
            sub r11d, 1
            jne @repeat
            ret
        """
        code.append(kernel.replace("@length", str(length)).replace("@", prefix + "_"))
        if not native:
            code.append(".seh_endproc")
    code.extend([".p2align 4", "leaf:", "lea rax, [rax + 1]", "ret", ".data", ".p2align 6"])
    # Nonzero byte payload for scanning, including high-bit bytes. One zero at
    # the final byte of the first scan. No uninitialized data is consumed.
    if suite == "transfers":
        payload = payload_bytes(elements * 2 + 1)
    else:
        payload = float_bytes(elements) if suite == "float" else payload_bytes(elements)
    if suite not in ASSEMBLY_SUITES:
        symbol = "_source" if native else "source"
        code.extend([f".globl {symbol}", f"{symbol}:"])
    else:
        code.append("source:")
    for i in range(0, len(payload), 64):
        code.append(".byte " + ",".join(map(str, payload[i:i + 64])))
    if suite == "transfers":
        code.extend([".p2align 6", "output:", f".zero {elements * 32 + 16}"])
        return "\n".join(code) + "\n"
    if suite not in ASSEMBLY_SUITES:
        return "\n".join(code) + "\n"
    code.extend(["short_data:", ".fill 15, 1, 0x80", ".byte 0", ".p2align 4",
                 "wide_data:", f".fill {elements - 1}, 2, 0x1254", ".short 0x54",
                 ".p2align 6", "lookup_table:"])
    for i in range(256):
        n = i
        for _ in range(8):
            n = (n >> 1) ^ (0xedb88320 if n & 1 else 0)
        code.append(f".long {n}")
    code.extend([".p2align 6", "links:"])
    for i in range(509):
        code.append(f".quad links + {8 * ((i + 41) % 509)}")
    code.extend([".p2align 6", "output:", f".zero {elements * 8}"])
    return "\n".join(code) + "\n"


def windows(iterations: int, samples: int, suite: str, elements=DEFAULT_ELEMENTS) -> str:
    return timing_driver(cases(suite), samples, sqlite=suite in SQLITE_SUITES) + body(iterations, False, suite, elements)


def timing_driver(names, samples, *, sqlite=False):
    # Two QPC readings and the return value of each kernel, printed as ASCII
    # outside the timed region. Calls follow Win64 stack and shadow-space rules.
    calls = []
    for name in names:
        calls.append(f"""
            mov rcx, r12
            call qword ptr [rip + __imp_QueryPerformanceCounter]
            call bench_{name}
            mov [r12 + 16], rax
            lea rcx, [r12 + 8]
            call qword ptr [rip + __imp_QueryPerformanceCounter]
            add r12, 24
        """)
    count = 1 + 3 * (samples + 1) * len(calls)
    entry = "main" if sqlite else "mainCRTStartup"
    return f""".intel_syntax noprefix
    .text
    .globl {entry}
    {entry}:
        push r12
        push r13
        sub rsp, 56
        lea r12, [rip + stamps]
        mov rcx, r12
        call qword ptr [rip + __imp_QueryPerformanceFrequency]
        add r12, 8
        mov r13d, {samples + 1}
    next_round:
        {''.join(calls)}
        sub r13d, 1
        jne next_round
        {"call bench_sqlite_close" if sqlite else ""}
        lea r10, [rip + stamps]
        lea r11, [rip + digits]
        mov r8d, {count}
    next_word:
        mov rax, [r10]
        add r10, 8
        mov edx, 16
    next_digit:
        rol rax, 4
        mov ecx, eax
        and ecx, 15
        // Constant instruction count regardless of measured timestamp digits.
        cmp ecx, 10
        sbb r9d, r9d
        not r9d
        and r9d, 7
        add ecx, r9d
        add ecx, 48
        mov byte ptr [r11], cl
        inc r11
        dec edx
        jne next_digit
        dec r8d
        jne next_word
        mov ecx, -11
        call qword ptr [rip + __imp_GetStdHandle]
        mov rcx, rax
        lea rdx, [rip + packet]
        mov r8d, {9 + count * 16}
        lea r9, [rsp + 48]
        mov qword ptr [rsp + 32], 0
        call qword ptr [rip + __imp_WriteFile]
        xor eax, 1
        add rsp, 56
        pop r13
        pop r12
        ret
    .data
    .p2align 4
    stamps: .zero {count * 8}
    packet: .ascii "TIMING01"
    digits: .zero {count * 16}
    .byte 10
"""


def build(root: Path, iterations: int, samples: int, oracle: bool, suite="assembly",
          elements=DEFAULT_ELEMENTS, zlib_source=None, zstd_lib=None, sqlite_source=None, *,
          library_opt=None) -> Path:
    if library_opt is not None and (suite not in LIBRARIES or library_opt not in LIBRARY_OPTS):
        raise ValueError("invalid library optimization setting")
    root.mkdir(parents=True, exist_ok=True)
    (root / "loops.S").write_text(windows(iterations, samples, suite, elements), encoding="ascii")
    extra = []
    if suite not in ASSEMBLY_SUITES:
        (root / "workloads.c").write_bytes(c_source(suite).read_bytes())
        (root / "loop_driver.h").write_bytes(Path(__file__).with_name("loop_driver.h").read_bytes())
        optimization = "-Oz" if suite == "compact" else "-" + (library_opt or "O2")
        isa = "-mavx2" if suite in ("avx2", "copy-avx2") else "-msse4.2"
        extra = [optimization, "-fno-stack-protector", isa, f"-DELEMENTS={elements}",
                 f"-DREPEATS={iterations // elements}"]
        if suite == "zstd":
            extra = zstd_fixture.compile_guest(root, payload_bytes(elements)[:elements], zstd_lib, extra)
        else:
            extra.append("workloads.c")
        if suite == "zlib":
            extra.extend(zlib_flags(root, elements, zlib_source))
        if suite in SQLITE_SUITES:
            c, header = sqlite_fixture.files(sqlite_source)
            extra.extend(["-DSQLITE_THREADSAFE=0", "-DSQLITE_OMIT_LOAD_EXTENSION", "-DSQLITE_TEMP_STORE=3",
                          "-DSQLITE_DEFAULT_MEMSTATUS=0", "-DSQLITE_ENABLE_MEMSYS5",
                          "-I", str(header.parent), str(c)])
        if suite in COPY_SUITES:
            extra.extend(["-ffreestanding", "-fno-builtin"])
        if suite == "scalar":
            extra.extend(["-fno-vectorize", "-fno-slp-vectorize", "-fno-unroll-loops"])
        if suite == "float":
            extra.append("-ffp-contract=off")
    if suite != "zstd":
        # SQLite uses CRT imports. Enter the timing wrapper directly so the
        # translated call returns to the runner before shutdown accounting.
        entry = ["-Wl,--entry,main"] if suite in SQLITE_SUITES else ["-nostdlib", "-Wl,--entry,mainCRTStartup"]
        subprocess.run(["zig", "cc", "-target", "x86_64-windows-gnu", *entry, "-Wl,--subsystem,console",
                        "-o", "loops.exe", "loops.S", *extra, "-lkernel32"], cwd=root, check=True)
    if oracle:
        (root / "control.S").write_text(body(iterations, True, suite, elements), encoding="ascii")
        decls = [f"extern unsigned long long bench_{n}(void);" for n in cases(suite)]
        calls = [f'printf("{n} %llu\\n", bench_{n}());' for n in cases(suite)]
        if suite in SQLITE_SUITES:
            decls.append("extern void bench_sqlite_close(void);")
            calls.append("bench_sqlite_close();")
        (root / "control.c").write_text(
            "#include <stdio.h>\n" + "\n".join(decls)
            + "\nint main(void) {\n" + "\n".join(calls) + "\nreturn 0;\n}\n", encoding="ascii")
        subprocess.run(["xcrun", "clang", "-arch", "x86_64", "control.c", "control.S", *extra,
                        "-o", "control"], cwd=root, check=True)
        with (root / "control.txt").open("w") as out:
            subprocess.run([str((root / "control").resolve())], cwd=root, stdout=out, check=True)
    return root / "loops.exe"
