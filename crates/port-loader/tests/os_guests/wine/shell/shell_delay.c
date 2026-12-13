#undef _WIN32_WINNT
#include "check.h"

/* Wine 12.0-rc2 dlls/kernelbase/loader.c and shlwapi.spec. The hook takes
 * two opaque addresses. An ordinal is an integer resource, not a string.
 * This is a noncontinuable exception. Use a real __except scope rather
 * than attempting to resume at the point that raised it. */
static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile unsigned seen, error_line;
static const char *volatile expected_module, *volatile expected_proc;
FARPROC hook;
extern int invoke_hook(const char *, const char *);
__asm__(".text\n.p2align 4\n.globl invoke_hook\n.seh_proc invoke_hook\n"
        "invoke_hook:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_delay,@except,@unwind\n.seh_endprologue\n"
        "probe_begin:\n callq *hook(%rip)\n nop\n"
        "probe_end:\n xorl %eax,%eax\n jmp probe_return\n"
        "caught:\n movl $1,%eax\n"
        "probe_return:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva probe_begin,probe_end\n.long 1\n.rva caught\n"
        ".text\n.seh_endproc\n");
#define REQUIRE(x)                 \
    do {                           \
        if (!(x) && !error_line)   \
            error_line = __LINE__; \
    } while (0)
__attribute__((used, noinline)) int inspect_delay(EXCEPTION_RECORD *rec, void *frame, CONTEXT *ctx,
                                                  DISPATCHER_CONTEXT *dc) {
    if (!(rec->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) {
        ++seen;
        REQUIRE(rec->ExceptionCode == 0x80000100u);
        REQUIRE(rec->ExceptionFlags == EXCEPTION_NONCONTINUABLE);
        REQUIRE(rec->ExceptionAddress == (void *)hook);
        REQUIRE(rec->NumberParameters == 2);
        REQUIRE(rec->ExceptionInformation[0] == (uintptr_t)expected_module);
        REQUIRE(rec->ExceptionInformation[1] == (uintptr_t)expected_proc);
    }
    return c_handler(rec, frame, ctx, dc);
}

int main(void) {
    HMODULE sh = LoadLibraryA("shlwapi.dll");
    HMODULE vc = LoadLibraryA("vcruntime140.dll");
    CHECK(sh && vc);
    c_handler = (void *)GetProcAddress(vc, "__C_specific_handler");
    hook = GetProcAddress(sh, "DelayLoadFailureHook");
    CHECK(hook && c_handler);
    const char *names[] = {"UnresolvedProcedure", MAKEINTRESOURCEA(317)};
    expected_module = "AbsentShellExample.dll";
    for (unsigned i = 0; i < 2; ++i) {
        expected_proc = names[i];
        int caught = invoke_hook(expected_module, expected_proc);
        if (error_line)
            fprintf(stderr, "bad delay-load exception record at %u\n", error_line);
        CHECK(!error_line && caught && seen == i + 1);
    }
    puts("PASS shell_delay");
    return 0;
}
