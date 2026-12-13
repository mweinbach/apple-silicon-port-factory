"""Generate register-loop trials and an independent x86-64 reference on macOS."""

from dataclasses import dataclass
import os
from pathlib import Path
import random
import struct
import subprocess

from bench_nojit import digest, require

# The first 80 input bytes fit five XMM or two YMM registers. Observe
# 64 vector bytes, the seven live GPRs and all arithmetic flags each time.
INPUT_SIZE = 160
OUTPUT_SIZE = 128
COUNTS = (1, 2, 3, 15, 31, 63, 127, 128, 255, 256, 257, 258, 511, 512, 513,
          514, 771, 1024, 1025, 2047, 2049, 4097)
MASK64 = (1 << 64) - 1


@dataclass(frozen=True)
class Case:
    name: str
    body: tuple[str, ...]
    precision: int = 0
    ymm: bool = False


def cases():
    for width in (32, 64):
        reg = "r9d" if width == 32 else "r9"
        count = "r10d" if width == 32 else "r10"
        acc, tmp, coef, delta = (("eax", "r8d", "ecx", "r11d") if width == 32
                                 else ("rax", "r8", "rcx", "r11"))
        for moving in (False, True):
            x = reg if moving else count
            tail = (f"add {acc},{tmp}",) + ((f"add {reg},{delta}",) if moving else ())
            for op in ("andn", "tzcnt", "blsr", "blsi", "blsmsk", "bextr", "bzhi", "shlx",
                       "shrx", "sarx", "rorx", "pdep", "pext", "mulx"):
                if op in ("tzcnt", "blsr", "blsi", "blsmsk"):
                    args = f"{tmp},{x}"
                elif op in ("bzhi", "shlx", "shrx", "sarx"):
                    args = f"{tmp},{coef},{x}"
                elif op == "rorx":
                    args = f"{tmp},{x},13"
                elif op == "mulx":
                    # RDX is implicit. Keep it invariant; RCX receives the low half.
                    args = f"{tmp},{coef},{x}"
                else:
                    args = f"{tmp},{x},{coef}"
                body = (f"{op} {args}",)
                if op == "mulx":
                    body += (f"xor {tmp},{coef}",)
                yield Case(f"{op}-{width}-{'index' if moving else 'count'}", body + tail)
    for op, size in (("pmaddwd", "d"), ("pmaddubsw", "w"), ("psadbw", "q"),
                     ("pmullw", "w"), ("pmulld", "d"), ("punpcklbw", "b"),
                     ("punpckhwd", "w"), ("punpckldq", "d"), ("punpckhqdq", "q"),
                     ("packsswb", "b"), ("packuswb", "b"), ("packssdw", "w"),
                     ("packusdw", "w"), ("pblendw", "w"), ("pcmpeqb", ""), ("pcmpgtb", "")):
        for index, step in enumerate(("", "b", "w", "d", "q")):
            imm = ",0x6d" if op == "pblendw" else ""
            if index & 1:
                body = (f"v{op} xmm0,xmm1,xmm2{imm}",)
            else:
                body = ("movdqa xmm0,xmm1", f"{op} xmm0,xmm2{imm}")
            if size:
                combine = "psub" if index & 2 else "padd"
                body += (f"{combine}{size} xmm3,xmm0", "movdqa xmm0,xmm3")
            else:
                body += ("pmovmskb edx,xmm0", "add rax,rdx")
            if step:
                change = "psub" if index & 1 else "padd"
                body += (f"{change}{step} xmm1,xmm4",)
            yield Case(f"{op}-{step or 'constant'}", body)
    for op in ("pshufd xmm0,xmm0,0x39", "palignr xmm0,xmm0,3", "psrldq xmm0,1",
               "pshuflw xmm0,xmm0,0x56", "punpckhbw xmm0,xmm0"):
        for moving in (False, True):
            extra = ("paddd xmm0,xmm4",) if moving else ()
            yield Case(f"{op.split()[0]}-{'step' if moving else 'feedback'}", (op,) + extra)
    for width, suffix in ((32, "ss"), (64, "sd")):
        for op in ("add", "sub", "mul", "div", "sqrt", "add-sqrt"):
            if op == "sqrt":
                body = (f"sqrt{suffix} xmm0,xmm0",)
            elif op == "add-sqrt":
                body = (f"add{suffix} xmm0,xmm1", f"sqrt{suffix} xmm0,xmm0")
            else:
                body = (f"{op}{suffix} xmm0,xmm1",)
            for update in (None, 0, 1):
                if update == 1 and op == "sqrt":
                    continue
                extra = (f"sub{suffix} xmm{update},xmm2",) if update is not None else ()
                yield Case(f"{op}{suffix}-{update if extra else 'feedback'}", body + extra, width)

    # Keep the existing programs and random stream first. Exercise feedback
    # with an invariant source, a dependency chain and two live results.
    for width, suffix in ((32, "ps"), (64, "pd")):
        for form in ("legacy", "xmm", "ymm"):
            def arithmetic(op, dst=0, src=1):
                if form == "legacy":
                    return f"{op}{suffix} xmm{dst},xmm{src}"
                return f"v{op}{suffix} {form}{dst},{form}{dst},{form}{src}"

            for op in ("add", "sub", "mul", "div", "mixed"):
                if op == "mixed":
                    body = (arithmetic("add"), arithmetic("sub", 1, 0),
                            arithmetic("mul"), arithmetic("div", 1, 0))
                else:
                    body = (arithmetic(op),) * (4 if op == "add" else 1)
                yield Case(f"{op}{suffix}-{form}", body, width, form == "ymm")

    # Extend the existing random stream without shifting any earlier inputs.
    for width in (32, 64):
        acc, tmp, coef, index = (("eax", "r8d", "ecx", "r10d") if width == 32
                                 else ("rax", "r8", "rcx", "r10"))
        for op, body in (
            ("affine", (f"add {acc},{index}", f"imul {acc},{acc},-29", f"sub {acc},-13")),
            ("parallel", (f"add {acc},{coef}", f"sub {tmp},{index}", "add edx,edx")),
            ("scaled", (f"lea {acc},[rax+r10*4-19]",)),
            ("reverse", (f"bswap {acc}",)),
            ("rotate", (f"ror {acc},7",)),
            ("shift", (f"shr {acc},1", f"xor {acc},{index}")),
            ("xor", (f"xor {acc},{index}",)),
            ("scan", (f"bsr {tmp},{index}", f"add {acc},{tmp}")),
            ("population", (f"popcnt {tmp},{index}", f"add {acc},{tmp}")),
            ("carry", (f"add {tmp},{coef}", f"adc {acc},-19")),
            ("set", ("test r10d,0x9b", "setz r8b", f"add {acc},{tmp}")),
            ("select", ("test r10d,1", f"cmovne {tmp},{index}", f"add {acc},{tmp}")),
        ):
            yield Case(f"{op}-{width}", body)
    yield Case("crc-count", ("crc32 eax,r10b",))
    for fence in ("lfence", "sfence", "mfence"):
        yield Case(f"sum-{fence}", ("add rax,r10", fence))
    for op in ("pmullw", "pmulld", "pshufb"):
        yield Case(f"{op}-power", (f"{op} xmm0,xmm1",))
        for reg in ("xmm", "ymm"):
            yield Case(f"v{op}-power-{reg}", (f"v{op} {reg}0,{reg}0,{reg}1",), ymm=reg == "ymm")
    yield Case("swap-halves", ("vperm2f128 ymm0,ymm0,ymm0,1",), ymm=True)
    yield Case("broadcast-half", ("vperm2i128 ymm0,ymm0,ymm0,0x33",), ymm=True)
    for suffix, width in (("ss", 32), ("sd", 64)):
        yield Case(f"add{suffix}-serial", (f"add{suffix} xmm0,xmm1",) * 4, width)
        yield Case(f"add{suffix}-parallel", (f"add{suffix} xmm0,xmm1", f"add{suffix} xmm2,xmm3"), width)
    yield Case("addps-single", ("addps xmm0,xmm1",), 32)
    yield Case("clamp", ("addps xmm0,xmm3", "maxps xmm0,xmm1", "minps xmm0,xmm2"), 32)
    for inst in ("haddps xmm0,xmm2", "hsubps xmm0,xmm2", "dpps xmm0,xmm2,0xcf"):
        yield Case(inst.split()[0] + "-series", ("movaps xmm0,xmm1", inst, "addps xmm3,xmm0",
                                                   "movaps xmm0,xmm3"), 32)
    for cvt in ("cvtps2dq", "cvttps2dq"):
        yield Case(f"{cvt}-series", ("cvtdq2ps xmm0,xmm0", "subps xmm0,xmm1", f"{cvt} xmm0,xmm0"), 32)
    for op in ("add", "sub", "mul", "div"):
        for total in (2, 8):
            yield Case(f"packed-{op}-wide-{total}", (f"v{op}ps ymm0,ymm0,ymm1",) * total, 32, True)
        pair = (f"{op}ps xmm2,xmm3", f"{op}ps xmm0,xmm1")
        yield Case(f"packed-{op}-parallel", pair * 4, 32)
    # Quotient and remainder are both captured. Feed back the quotient
    # and regenerate a nontrivial high half on every trip.
    yield Case("division-unsigned", ("mov edx,r10d", "div rcx"))
    yield Case("division-positive", ("mov edx,r10d", "idiv rcx"))
    yield Case("division-negative", ("mov edx,r10d", "neg rdx", "idiv rcx"))


def record(rng, case, i, trips):
    result = bytearray(rng.randbytes(INPUT_SIZE))
    mode = i % 4 if i % 8 < 4 else 0
    flush = (0, 0x40, 0x8000, 0x8040)[(i // 8) % 4]
    if case.precision:
        width = case.precision
        frac, bias, fmt = (52, 1023, "<Q") if width == 64 else (23, 127, "<I")
        sign = 1 << (width - 1)
        unit = 1 << frac
        one = bias << frac
        k = rng.randrange(9, frac + 1)
        gap = 1 << (frac - k)
        # Raw bits cover ties, binade crossings, subnormals and signed inputs.
        x = [one, one + 1, one + unit - 1, one + unit // 2, 0, 1, unit, unit - 1,
             one + (1 << (k - 1)), sign - unit, sign - unit + 7][i % 11]
        if i % 3:
            x = one + rng.randrange(unit)
        if i & 1:
            x |= sign
        y = one + gap if i & 2 else one - 2 * gap
        if case.name.startswith(("add", "sub")):
            y = (bias - k) << frac
        if i % 13 == 12:
            y = (one + gap + 7) | (sign if i & 1 else 0)
        for lane, bits in enumerate((x, y, (bias - min(k + 3, frac)) << frac)):
            offset = (0, 32, 16)[lane] if case.ymm else 16 * lane
            struct.pack_into(fmt, result, offset, bits)
    elif i % 5 == 0:
        pattern = [0, 0xff, 0x80, 0x7f][(i // 5) % 4]
        result[:80] = bytes([pattern]) * 80
        if i % 10 == 0:
            result[64:80] = bytes(16)
    if case.name in ("cvtps2dq-series", "cvttps2dq-series") and i % 2:
        # Mix exact progressions with crossings of both proof limits.
        bound = (1 << 24) - trips
        step = (1.0, 0.5, 65535.0, 65536.0)[(i // 2) % 4]
        struct.pack_into("<4i4f", result, 0, -17, bound, -bound, i, 3.0, -1.0, 1.0, step)
    if case.name.startswith("packed-") and i % 3:
        # In addition to random lanes, exercise actual same-binade runs,
        # half-way ties and scaled displacements that alias after wrapping.
        add = case.name.startswith(("packed-add-", "packed-sub-"))
        step = (2.0**-13 if add else 1 + 2.0**-23)
        other = (2.0**-13, 2.0**-24, 0.25, -0.25) if add else (step, 1.0, 0.5, 2.0)
        lhs = [1.375, -1.25, 1.5, -1.625]
        rhs = [step, step, step, other[(i // 3) % 4]]
        rows = (lhs, lhs, [step] * 4, rhs) if case.ymm else (lhs, [step] * 4, lhs, rhs)
        for j, row in enumerate(rows):
            struct.pack_into("<4f", result, j * 16, *row)
    if case.name.startswith("division-"):
        # |high| <= trips. Keep every quotient in range on the hardware
        # oracle, including negative dividends and the 32-bit boundary.
        divisors = (0x8001, (1 << 31) - 1, 1 << 31, (1 << 32) - 1,
                    1 << 32, (1 << 32) + 1, (1 << 63) - 1)
        divisor = divisors[i % len(divisors)]
        require(2 * trips + 2 < divisor, "division oracle could overflow")
        if case.name != "division-unsigned" and i % 2:
            divisor = -divisor
        struct.pack_into("<q", result, 88, divisor)
    if i % 7 == 0:
        struct.pack_into("<Q", result, 112, (0, 1, MASK64, 1 << 63)[(i // 7) % 4])
        struct.pack_into("<Q", result, 128, (0, MASK64, 1, 1 << 63)[(i // 7) % 4])
    struct.pack_into("<Q", result, 120, trips)
    struct.pack_into("<I", result, 144, 0x1f80 | flush | (mode << 13))
    return result


def generate(folder: Path, trials: int, seed: int):
    """Return the shared assembly and exact successful-path instruction count."""
    rng = random.Random(seed)
    group = list(cases())
    data = bytearray()
    source = ["#ifdef __APPLE__", "#define evaluate _evaluate", "#define observed _observed", "#endif",
              ".intel_syntax noprefix", ".text", ".globl evaluate", "#ifdef _WIN32",
              ".seh_proc evaluate", "#endif", "evaluate:"]
    steps = 0

    def block(*ops, times=1):
        nonlocal steps
        steps += times * len(ops)
        source.extend("    " + line for line in ops)

    # This function has hundreds of backedges. Describe its frame so
    # normal Windows intra-function discovery can follow the entire body.
    for reg in ("r12", "r14", "r15"):
        block(f"push {reg}")
        source.extend(("#ifdef _WIN32", f".seh_pushreg {reg}", "#endif"))
    block("sub rsp,16")
    source.extend(("#ifdef _WIN32", ".seh_stackalloc 16", ".seh_endprologue", "#endif"))
    block("stmxcsr [rsp]", "lea r14,[rip+inputs]", "lea r15,[rip+observed]")
    gprs = ("rax", "rcx", "rdx", "r8", "r9", "r10", "r11")
    for index, case in enumerate(group):
        counts = [COUNTS[(i + index) % len(COUNTS)] for i in range(trials)]
        for i, count in enumerate(counts):
            data.extend(record(rng, case, i, count))
        block(f"mov r12d,{trials}")
        source.append(f"trial{index}:")
        stride, reg, move = (32, "ymm", "vmovdqu") if case.ymm else (16, "xmm", "movdqu")
        block(*(f"{move} {reg}{i},[r14+{stride*i}]" for i in range(80 // stride)),
              *(f"mov {r},[r14+{80+8*i}]" for i, r in enumerate(gprs)),
              "ldmxcsr [r14+144]", times=trials)
        source.append(f"loop{index}:")
        block(*case.body, "sub r10d,1", f"jne loop{index}", times=sum(counts))
        block(*(f"{move} [r15+{stride*i}],{reg}{i}" for i in range(64 // stride)),
              *(f"mov [r15+{64+8*i}],{r}" for i, r in enumerate(gprs)),
              "pushfq", "pop r8", "and r8d,0x8d5", "mov [r15+120],r8",
              f"add r14,{INPUT_SIZE}", f"add r15,{OUTPUT_SIZE}",
              "sub r12d,1", f"jne trial{index}", times=trials)
    block("ldmxcsr [rsp]", "add rsp,16", "pop r15", "pop r14", "pop r12", "ret")
    source.extend(("#ifdef _WIN32", ".seh_endproc", "#endif"))
    n = len(group) * trials
    require(len(data) == INPUT_SIZE * n and len({c.name for c in group}) == len(group),
            "bad register case inventory")
    (folder / "inputs.dat").write_bytes(data)
    source += [".data", ".p2align 5", "inputs:", '.incbin "inputs.dat"', ".p2align 5",
               ".globl observed", f"observed: .zero {n * OUTPUT_SIZE}"]
    return "\n".join(source) + "\n", group, steps


def build_control(folder, source, size):
    (folder / "control.S").write_text(source)
    (folder / "control.c").write_text(f"""#include <stdio.h>
#include <sys/sysctl.h>
extern unsigned char observed[];
extern void evaluate(void);
int main(void) {{
    int translated = 0;
    size_t len = sizeof translated;
    if (sysctlbyname("sysctl.proc_translated", &translated, &len, NULL, 0) || translated != 1)
        return 2;
    evaluate();
    return fwrite(observed, 1, {size}, stdout) != {size};
}}
""")
    subprocess.run(["xcrun", "clang", "-arch", "x86_64", "-O2", "control.c", "control.S",
                    "-o", "control"], cwd=folder, check=True, timeout=180)
    env = dict(os.environ, ROSETTA_ADVERTISE_AVX="1")
    expected = subprocess.check_output([folder / "control"], env=env, timeout=120)
    replay = subprocess.check_output([folder / "control"], env=env, timeout=120)
    require(expected == replay and len(expected) == size and any(expected),
            "independent x86-64 reference was missing or unstable")
    (folder / "expected.dat").write_bytes(expected)


def build_guest(folder, trials, seed):
    folder.mkdir(parents=True)
    code, group, steps = generate(folder, trials, seed)
    size = OUTPUT_SIZE * len(group) * trials
    build_control(folder, code, size)
    words = size // 8
    # A failed comparison returns the one-based index of the differing
    # qword. The ordinary path always reads every word of every record.
    entry = f""".text
.globl mainCRTStartup
mainCRTStartup:
    sub rsp,40
    call evaluate
    add rsp,40
    lea r9,[rip+observed]
    lea r10,[rip+expected]
    mov r11d,{words}
check_word:
    mov rax,[r9]
    cmp rax,[r10]
    jne different
    add r9,8
    add r10,8
    sub r11d,1
    jne check_word
    xor eax,eax
    ret
different:
    mov eax,{words+1}
    sub eax,r11d
    ret
.data
.p2align 5
expected:
.incbin "expected.dat"
"""
    (folder / "loops.S").write_text(code + entry)
    subprocess.run(["zig", "cc", "-target", "x86_64-windows-gnu", "-nostdlib",
                    "-Wl,--entry,mainCRTStartup", "-Wl,--subsystem,console", "-o",
                    "loops.exe", "loops.S"], cwd=folder, check=True, timeout=180,
                   env=dict(os.environ, SOURCE_DATE_EPOCH="1704067200"))
    return dict(seed=seed, trials=trials, programs=[c.name for c in group], words=words,
                instructions=steps + 8 + 7 * words,
                sha256={name: digest(folder / name) for name in
                        ("inputs.dat", "expected.dat", "control", "loops.exe")})
