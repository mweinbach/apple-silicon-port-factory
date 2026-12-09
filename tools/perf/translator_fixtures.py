#!/usr/bin/env python3
"""Generate no-CRT Windows x86-64 programs for AOT replay and SIMD verification.

Requires Zig on PATH. Only the process-exit fixture imports ExitProcess.
The loop and backend guests check their results before returning. The individual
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

# Two independent comparisons share a reject path. The accepted interval
# sums to 375000375000. The final low value exercises the early exit.
DECISIONS = """    mov ecx, 1000000
    mov r8d, 125001
    mov r9d, 875000
    xor eax, eax
    jmp decide
decide:
    cmp ecx, r8d
    jb reject
    cmp ecx, r9d
    ja reject
    add rax, rcx
    sub ecx, 1
    jne decide
    jmp result
reject:
    sub ecx, 1
    jne decide
result:
    mov r8, 375000375000
    cmp rax, r8
    setne al
    movzx eax, al
    ret
    .space 512, 0xcc
"""

LAYOUT = """    sub rsp, 16
    mov dword ptr [rsp], 3
    mov ecx, 10000000
    xor eax, eax
head:
    add eax, dword ptr [rsp]
    jmp tail
    int3
// The small loop does not remove any work before the conditional backedge.
// Its independent middle entry lets the layout pass reorder hot code.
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


# Each low byte occurs 4,096 times. The sum of the unaligned words is
# 4,096 * (256 * 256 + sum(range(256))). Half the trips take each arm.
# The trailing traps leave a full bounded decode window in immutable text.
GUARDED = """    sub rsp, 32
    lea r10, [rsp + 1]
    xor eax, eax
    xor r8d, r8d
    mov ecx, 1048576
    jmp header
    int3
header:
    movzx edx, cl
    add edx, 256
    jc bad
publish:
    mov dword ptr [r10], edx
    jmp consume
    int3
consume:
    add eax, dword ptr [r10]
    jmp classify
    int3
classify:
    test byte ptr [r10], 1
    je even
    add r8d, 1
    jmp decrement
    int3
even:
    add r8d, 2
    jmp decrement
    int3
decrement:
    sub ecx, 1
    jne header
    cmp r8d, 1572864
    jne bad
    cmp eax, 402128896
    jne bad
    xor eax, eax
    add rsp, 32
    ret
bad:
    mov eax, 1
    add rsp, 32
    ret
    .fill 512, 1, 0xcc
"""


# Cross a 32-bit wrap on the first iteration. The XOR of 0..999999 is zero.
# SUB supplies the only flags observed by the branch. The register prefix is
# eligible for the static interpreter, including the zero extension in EAX.
REGISTER_BODY = """    mov ecx, 1000000
    mov rax, -1
    xor edx, edx
head:
    mov r8d, eax
    add r8, 1
    mov eax, r8d
    xor edx, eax
    sub ecx, 1
    jne head
    cmp rax, 999999
    jne fail
    test edx, edx
    jne fail
"""

INTERPRETER = REGISTER_BODY + """    xor eax, eax
    ret
fail:
    mov eax, 1
    ret
"""

# A real terminal transfer skips Rust frame destructors. Its distinctive
# exit code and instruction count must both be visible to the parent.
EXIT_PROCESS = REGISTER_BODY + """    mov ecx, 37
    sub rsp, 40
    call qword ptr [rip + __imp_ExitProcess]
    ud2
fail:
    mov eax, 1
    ret
"""


# On-stack aligned CAS (both outcomes), unaligned, indexed AVX2 loads and
# stores with both 128-bit halves checked, and a hot indirect guest call.
BACKEND = """    sub rsp, 104
    xor eax, eax
    mov qword ptr [rsp + 32], rax
    mov edx, 37
    lock cmpxchg qword ptr [rsp + 32], rdx
    jne fail
    cmp qword ptr [rsp + 32], 37
    jne fail
    mov edx, 7
    lock cmpxchg qword ptr [rsp + 32], rdx
    je fail
    cmp eax, 37
    jne fail
    cmp qword ptr [rsp + 32], 37
    jne fail

    vmovdqu ymm0, ymmword ptr [rip + lanes]
    mov ecx, 1
    lea r10, [rsp + 40]
    vmovdqu ymmword ptr [r10 + rcx], ymm0
    vpshufd ymm2, ymmword ptr [r10 + rcx], 0x1b
    vmovdqu ymmword ptr [rsp + 41], ymm2
""" + "".join(
    f"    cmp dword ptr [rsp + {41 + 4 * i}], {value}\n    jne fail\n"
    for i, value in enumerate((4, 3, 2, 1, 8, 7, 6, 5))
) + """    vzeroupper
    lea r11, [rip + increment]
    mov ecx, 1000000
    xor eax, eax
again:
    call r11
    sub ecx, 1
    jne again
    cmp eax, 1000000
    jne fail
    xor eax, eax
    add rsp, 104
    ret
fail:
    mov eax, 1
    add rsp, 104
    ret

.seh_proc increment
increment:
.seh_endprologue
    lea eax, [rax + 1]
    ret
.seh_endproc

.section .rdata,"dr"
.p2align 5
lanes:
    .long 1, 2, 3, 4, 5, 6, 7, 8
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


def build(folder: Path, name: str, body: str, *libraries: str) -> None:
    folder.mkdir(parents=True, exist_ok=True)
    (folder / f"{name}.S").write_text(HEADER + body, encoding="ascii")
    subprocess.run(
        [
            "zig", "cc", "-target", "x86_64-windows-gnu", "-nostdlib",
            "-Wl,--entry,mainCRTStartup", "-Wl,--subsystem,console",
            "-o", f"{name}.exe", f"{name}.S", *libraries,
        ],
        check=True,
        cwd=folder,
    )
    print(folder / f"{name}.exe")


def generate(out_dir: Path) -> None:
    build(out_dir / "regions", "optbench", LOOP + "".join(map(region_case, range(12000))))
    build(out_dir / "layout", "layout", LAYOUT)
    build(out_dir / "decisions", "decisions", DECISIONS)
    build(out_dir / "guarded", "guarded", GUARDED)
    build(out_dir / "backend", "backend", BACKEND)
    build(out_dir / "interpreter", "registers", INTERPRETER)
    build(out_dir / "interpreter", "exit", EXIT_PROCESS, "-lkernel32")
    build(out_dir / "simd", "shuffles", "    xor eax, eax\n    ret\n" + simd_cases())


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", type=Path, default=Path("out/translator-fixtures"))
    args = parser.parse_args()
    generate(args.out_dir)


if __name__ == "__main__":
    main()
