#define CAPTURE_INCLUDE_110 1
#undef _WIN32_WINNT
#include "check.h"

/* Wine 12.0-rc2 dlls/msvcrt/except_x86_64.c (Alexandre Julliard, 2011,
 * LGPL-2.1-or-later). Capturing previous skips the immediate guest caller
 * if it has .pdata. Without unwind metadata it keeps that caller instead.
 * Compare to an explicit RtlVirtualUnwind while the frame is still live. */
FARPROC capture_impl;
unsigned char *out_ctx;
uintptr_t outer_sp, inner_sp, leaf_sp;
extern void outer(void), no_metadata(void);
extern const char outer_return[], inner_return[], leaf_return[];
static int previous, inspected;
static unsigned char slot[sizeof(CONTEXT) + 32] __attribute__((aligned(16)));
static PRUNTIME_FUNCTION(WINAPI *lookup)(DWORD64, PDWORD64, PUNWIND_HISTORY_TABLE);
static PEXCEPTION_ROUTINE(WINAPI *unwind)(DWORD, DWORD64, DWORD64, PRUNTIME_FUNCTION, PCONTEXT, PVOID *,
                                          PDWORD64, PKNONVOLATILE_CONTEXT_POINTERS);

#define SETUP(name)                                                       \
    ".text\n.p2align 4\n.globl " name "\n.seh_proc " name "\n" name ":\n" \
    " pushq %rbx\n.seh_pushreg %rbx\n pushq %r12\n.seh_pushreg %r12\n"    \
    " subq $56,%rsp\n.seh_stackalloc 56\n"                                \
    " movaps %xmm6,32(%rsp)\n.seh_savexmm %xmm6,32\n.seh_endprologue\n"
#define RESTORE " movaps 32(%rsp),%xmm6\n addq $56,%rsp\n popq %r12\n popq %rbx\n retq\n.seh_endproc\n"
__asm__(SETUP(
    "outer") " movl $0x22334455,%ebx\n movl $0x66778899,%r12d\n movq %rbx,%xmm6\n"
             " movq %rsp,outer_sp(%rip)\n callq inner\n.globl outer_return\nouter_return:\n nop\n" RESTORE
                 SETUP("inner") " movl $0x10203040,%ebx\n movl $0x50607080,%r12d\n movq %rbx,%xmm6\n"
                                " movq %rsp,inner_sp(%rip)\n movq out_ctx(%rip),%rcx\n callq "
                                "*capture_impl(%rip)\n"
                                ".globl inner_return\ninner_return:\n nop\n callq inspect\n" RESTORE
                                ".text\n.p2align 4\n.globl no_metadata\nno_metadata:\n"
                                " subq $40,%rsp\n movq %rsp,leaf_sp(%rip)\n"
                                " movq out_ctx(%rip),%rcx\n callq *capture_impl(%rip)\n"
                                ".globl leaf_return\nleaf_return:\n nop\n addq $40,%rsp\n retq\n");

__attribute__((used, noinline)) int inspect(void) {
    CONTEXT ctx;
    memcpy(&ctx, out_ctx, sizeof(ctx));
    CHECK((ctx.ContextFlags & CONTEXT_FULL) == CONTEXT_FULL);
    if (!previous) {
        CHECK(ctx.Rip == (uintptr_t)inner_return && ctx.Rsp == inner_sp);
        CHECK(ctx.Rbx == 0x10203040 && ctx.R12 == 0x50607080 && ctx.Xmm6.Low == ctx.Rbx);
        DWORD64 base = 0, frame = 0;
        PVOID data = NULL;
        PRUNTIME_FUNCTION fn = lookup(ctx.Rip, &base, NULL);
        CHECK(fn && base);
        CHECK(!unwind(UNW_FLAG_NHANDLER, base, ctx.Rip, fn, &ctx, &data, &frame, NULL));
        CHECK(frame == inner_sp && !data);
    }
    CHECK(ctx.Rip == (uintptr_t)outer_return && ctx.Rsp == outer_sp);
    CHECK(ctx.Rbx == 0x22334455 && ctx.R12 == 0x66778899 && ctx.Xmm6.Low == ctx.Rbx);
    ++inspected;
    return 0;
}

static int one(HMODULE dll, const char *sym, int prev, size_t offset) {
    previous = prev;
    inspected = 0;
    out_ctx = slot + offset;
    memset(slot, 0xcc, sizeof(slot));
    capture_impl = GetProcAddress(dll, sym);
    CHECK(capture_impl);
    SetLastError(0x815e);
    outer();
    CHECK(inspected == 1 && GetLastError() == 0x815e);
    CHECK(out_ctx[-1] == 0xcc && out_ctx[sizeof(CONTEXT)] == 0xcc);
    DWORD64 base = 0;
    CHECK(!lookup((uintptr_t)leaf_return, &base, NULL));
    no_metadata();
    CONTEXT ctx;
    memcpy(&ctx, out_ctx, sizeof(ctx));
    CHECK(ctx.Rip == (uintptr_t)leaf_return && ctx.Rsp == leaf_sp);
    CHECK(out_ctx[-1] == 0xcc && out_ctx[sizeof(CONTEXT)] == 0xcc);
    return 0;
}

int main(void) {
    HMODULE nt = GetModuleHandleA("ntdll.dll");
    CHECK(nt);
    lookup = (void *)GetProcAddress(nt, "RtlLookupFunctionEntry");
    unwind = (void *)GetProcAddress(nt, "RtlVirtualUnwind");
    CHECK(lookup && unwind);
    HMODULE dll = LoadLibraryA("msvcr120.dll");
    CHECK(dll);
    CHECK(!one(dll, "__crtCaptureCurrentContext", 0, 16));
#ifdef CAPTURE_REFERENCE_ONLY
    puts("PASS vcrt_capture_reference");
#else
    CHECK(!one(dll, "__crtCapturePreviousContext", 1, 1));
#ifdef CAPTURE_INCLUDE_110
    dll = LoadLibraryA("msvcr110.dll");
    CHECK(dll);
    CHECK(!one(dll, "__crtCaptureCurrentContext", 0, 16));
    CHECK(!one(dll, "__crtCapturePreviousContext", 1, 1));
    puts("PASS vcrt_capture_110");
#else
    puts("PASS vcrt_capture");
#endif
#endif
    return 0;
}
