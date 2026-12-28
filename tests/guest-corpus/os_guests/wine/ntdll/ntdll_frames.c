#undef _WIN32_WINNT
#include "check.h"

/* Explicit Win64 frames and return labels avoid compiler-dependent inlining,
 * tail calls and elision of otherwise empty functions. Each stack reservation
 * has its own .pdata unwind code. */
extern ULONG_PTR rewind_outer(ULONG_PTR, ULONG_PTR, ULONG_PTR, ULONG_PTR);
extern const BYTE ret_inner[], ret_middle[], ret_outer[];
FARPROC walk_target;
__asm__(".text\n"
        ".globl rewind_outer\n.seh_proc rewind_outer\nrewind_outer:\n"
        " subq $40,%rsp\n.seh_stackalloc 40\n.seh_endprologue\n"
        " callq rewind_middle\n.globl ret_outer\nret_outer:\n"
        " nop\n addq $40,%rsp\n retq\n.seh_endproc\n"
        ".seh_proc rewind_middle\nrewind_middle:\n"
        " subq $56,%rsp\n.seh_stackalloc 56\n.seh_endprologue\n"
        " callq rewind_inner\n.globl ret_middle\nret_middle:\n"
        " nop\n addq $56,%rsp\n retq\n.seh_endproc\n"
        ".seh_proc rewind_inner\nrewind_inner:\n"
        " subq $72,%rsp\n.seh_stackalloc 72\n.seh_endprologue\n"
        " callq *walk_target(%rip)\n.globl ret_inner\nret_inner:\n"
        " nop\n addq $72,%rsp\n retq\n.seh_endproc\n");

static const void *frame(BYTE *p) {
    void *address;
    memcpy(&address, p, 8);
    return address;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    FARPROC walk = GetProcAddress(nt, "RtlWalkFrameChain");
    FARPROC callers = GetProcAddress(nt, "RtlGetCallersAddress");
    FARPROC capture = GetProcAddress(nt, "RtlCaptureStackBackTrace");
    CHECK(walk && callers && capture);
    BYTE bytes[38] __attribute__((aligned(16)));
    BYTE *out = bytes + 1;
    const BYTE *reference[] = {ret_inner, ret_middle, ret_outer};
    walk_target = capture;
    memset(bytes, 0xcc, sizeof(bytes));
    SetLastError(0x38472);
    CHECK((USHORT)rewind_outer(0, 3, (ULONG_PTR)out, (ULONG_PTR)(out + 24)) == 3);
    CHECK(GetLastError() == 0x38472);
    for (unsigned i = 0; i < 3; i++)
        CHECK(frame(out + 8 * i) == reference[i]);
    ULONG hash = 0;
    memcpy(&hash, out + 24, 4);
    CHECK(hash == (ULONG)((ULONG_PTR)ret_inner + (ULONG_PTR)ret_middle + (ULONG_PTR)ret_outer));
    CHECK(bytes[0] == 0xcc && out[28] == 0xcc);

    static const struct {
        uint64_t limit, flags, count, first;
    } cases[] = {
        {0, 0, 0, 0},     {3, 0, 3, 0},     {2, 0x100, 1, 1},      {3, 0x100, 2, 1},
        {3, 0x200, 1, 2}, {3, 0x300, 0, 0}, {3, 0xffffffff, 0, 0}, {0x100000003ull, 0x1000001ffull, 2, 1},
    };
    walk_target = walk;
    for (unsigned c = 0; c < sizeof(cases) / sizeof(cases[0]); c++) {
        memset(bytes, 0xac, sizeof(bytes));
        CHECK((ULONG)rewind_outer((ULONG_PTR)out, cases[c].limit, cases[c].flags, 0) == cases[c].count);
        CHECK(GetLastError() == 0x38472);
        for (unsigned i = 0; i < cases[c].count; i++)
            CHECK(frame(out + 8 * i) == reference[i + cases[c].first]);
        CHECK(bytes[0] == 0xac);
        for (unsigned i = 8 * cases[c].count; i < sizeof(bytes) - 1; i++)
            CHECK(out[i] == 0xac);
    }
    CHECK((ULONG)rewind_outer(1, 3, 0, 0) == 0);
    walk_target = callers;
    memset(bytes, 0xbe, sizeof(bytes));
    rewind_outer((ULONG_PTR)out, (ULONG_PTR)(out + 8), 0, 0);
    CHECK(frame(out) == ret_middle && frame(out + 8) == ret_outer);
    CHECK(bytes[0] == 0xbe && out[16] == 0xbe);
    CHECK(GetLastError() == 0x38472);
    puts("PASS ntdll_frames");
    return 0;
}
