#!/usr/bin/env python3
"""Generate no-CRT Windows x86-64 programs for AOT replay and SIMD verification.

Requires Zig on PATH. All three programs are standalone, have no imports and
return zero on success. Only optbench and layout time a loop. The individual
SIMD cases are discoverable through .pdata for x86-verify and its oracle.
"""

import argparse
import subprocess
from pathlib import Path

HEADER = """.intel_syntax noprefix
.text
.globl mainCRTStartup
mainCRTStartup:
"""

LOOP = """    mov ecx, 10000000
    xor eax, eax
head:
    mov edx, 12
    add edx, 9
    jmp next
    int3
next:
    add edx, 3
    mov r8d, edx
    jmp finish
    int3
finish:
    add eax, r8d
    sub ecx, 1
    jne head
    cmp eax, 240000000
    setne al
    movzx eax, al
    ret
"""

LAYOUT = """    sub rsp, 16
    mov dword ptr [rsp], 3
    mov ecx, 10000000
    xor eax, eax
head:
    add eax, dword ptr [rsp]
    jmp tail
    int3
// Independent entry between source and destination. A memory operand
// prevents region formation. The layout pass can still reorder hot code.
.seh_proc separate
separate:
.seh_endprologue
    lea eax, [rcx + 9]
    ret
.seh_endproc
tail:
    sub ecx, 1
    jne head
    cmp eax, 30000000
    setne al
    movzx eax, al
    add rsp, 16
    ret
"""


def function(name: str, body: str) -> str:
    return f"""
.p2align 4
.seh_proc {name}
{name}:
.seh_endprologue
{body}
.seh_endproc
"""


def region_case(i: int) -> str:
    return function(
        f"func{i}",
        f"""    mov edx, {i}
    add edx, 42
    jmp tail{i}
    int3
tail{i}:
    add edx, 3
    mov r8d, edx
    jmp exit{i}
    int3
exit{i}:
    add eax, r8d
    sub ecx, 1
    jne func{i}
    ret""",
    )


def simd_cases() -> str:
    forms = (
        "shufps xmm0, xmm1",
        "vshufps xmm0, xmm0, xmm1",
        "vshufps ymm0, ymm1, ymm0",
        "vpshufd ymm0, ymm0",
        "vpshufd xmm0, xmm1",
        "shufpd xmm0, xmm1",
        "vshufpd ymm0, ymm1, ymm2",
    )
    return "".join(
        function(f"shuffle_{i}_{j}", f"    {form}, {i}\n    ret")
        for i in range(256)
        for j, form in enumerate(forms)
    )


def build(folder: Path, name: str, body: str) -> None:
    folder.mkdir(parents=True, exist_ok=True)
    (folder / f"{name}.S").write_text(HEADER + body, encoding="ascii")
    subprocess.run(
        [
            "zig", "cc", "-target", "x86_64-windows-gnu", "-nostdlib",
            "-Wl,--entry,mainCRTStartup", "-Wl,--subsystem,console",
            "-o", f"{name}.exe", f"{name}.S",
        ],
        check=True,
        cwd=folder,
    )
    print(folder / f"{name}.exe")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", type=Path, default=Path("out/translator-fixtures"))
    args = parser.parse_args()
    build(args.out_dir / "regions", "optbench", LOOP + "".join(map(region_case, range(12000))))
    build(args.out_dir / "layout", "layout", LAYOUT)
    build(args.out_dir / "simd", "shuffles", "    xor eax, eax\n    ret\n" + simd_cases())


if __name__ == "__main__":
    main()
