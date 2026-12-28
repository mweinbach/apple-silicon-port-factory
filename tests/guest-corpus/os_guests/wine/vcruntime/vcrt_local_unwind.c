#undef _WIN32_WINNT
#include "check.h"

/* Win64 _local_unwind(frame, target) is RtlUnwind(frame, target, NULL, 0).
 * Reference: Wine 12.0-rc2 dlls/msvcrt/except_x86_64.c.
 * Copyright 2011 Alexandre Julliard, LGPL-2.1-or-later.
 * Two .pdata entries have real UNW_FLAG_UHANDLER scope tables. The second
 * scope in the outer frame also contains the continuation, so its finally
 * must not run. R8 and R9 deliberately contain non-default values when the
 * two-argument helper is used, unlike the four-argument reference call. */
extern int begin_test(void);
FARPROC unwinder;
void *volatile inner_frame, *volatile outer_frame, *volatile resume_pc;
void *volatile input_rec;
uintptr_t volatile input_ret;
static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile int stage, failure;

__asm__(".text\n.p2align 4\n.globl begin_test\n.seh_proc begin_test\n"
        "begin_test:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_unwind,@unwind\n.seh_endprologue\n"
        " movq %rsp,outer_frame(%rip)\n movq %rsp,%rcx\n"
        " leaq resumed(%rip),%rdx\n movq %rdx,resume_pc(%rip)\n"
        "outer_start:\n callq invoke_test\n nop\n xorl %eax,%eax\n jmp outer_end\n"
        "outer_after:\n nop\n"
        "resumed:\n testq %rax,%rax\n sete %al\n movzbl %al,%eax\n"
        "outer_end:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 2\n"
        ".rva outer_start,outer_after,outer_cleanup\n.long 0\n"
        ".rva outer_start,outer_end,unwanted_cleanup\n.long 0\n"
        ".text\n.seh_endproc\n"
        ".p2align 4\n.seh_proc invoke_test\n"
        "invoke_test:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_unwind,@unwind\n.seh_endprologue\n"
        " movq %rsp,inner_frame(%rip)\n"
        " movq input_rec(%rip),%r8\n movq input_ret(%rip),%r9\n"
        "inner_start:\n callq *unwinder(%rip)\n nop\n"
        "inner_after:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva inner_start,inner_after,inner_cleanup\n.long 0\n"
        ".text\n.seh_endproc\n");

#define REQUIRE(x)              \
    do {                        \
        if (!(x) && !failure)   \
            failure = __LINE__; \
    } while (0)
__attribute__((used, noinline)) int inspect_unwind(EXCEPTION_RECORD *r, void *f, CONTEXT *c,
                                                   DISPATCHER_CONTEXT *dc) {
    REQUIRE(r && c && dc && dc->HandlerData && dc->ContextRecord == c);
    REQUIRE(dc->EstablisherFrame == (uintptr_t)f && dc->TargetIp == (uintptr_t)resume_pc);
    REQUIRE(r->ExceptionCode == 0xC0000027 && r->NumberParameters == 0);
    REQUIRE(dc->ScopeIndex == 0 && dc->ControlPc == c->Rip);
    if (stage == 0) {
        REQUIRE(f == inner_frame && r->ExceptionFlags == EXCEPTION_UNWINDING);
        stage = 1;
    } else {
        REQUIRE(stage == 2 && f == outer_frame);
        REQUIRE(r->ExceptionFlags == (EXCEPTION_UNWINDING | EXCEPTION_TARGET_UNWIND));
        stage = 3;
    }
    int result = c_handler(r, f, c, dc);
    REQUIRE(result == 1 && dc->ScopeIndex == 1);
    return result;
}
__attribute__((used, noinline)) void inner_cleanup(BOOLEAN abnormal, void *f) {
    REQUIRE(stage == 1 && abnormal && f == inner_frame);
    stage = 2;
}
__attribute__((used, noinline)) void outer_cleanup(BOOLEAN abnormal, void *f) {
    REQUIRE(stage == 3 && abnormal && f == outer_frame);
    stage = 4;
}
__attribute__((used, noinline)) void unwanted_cleanup(BOOLEAN abnormal, void *f) {
    (void)abnormal;
    (void)f;
    REQUIRE(0);
}

static int run_test(HMODULE dll, const char *name, int local) {
    EXCEPTION_RECORD poison = {0};
    poison.ExceptionCode = 0x12345678;
    input_rec = local ? &poison : NULL;
    input_ret = local ? 0xFEDCBA98 : 0;
    unwinder = GetProcAddress(dll, name);
    CHECK(unwinder);
    stage = failure = 0;
    int success = begin_test();
    if (failure)
        fprintf(stderr, "unwind assertion line %d in %s\n", failure, name);
    CHECK(!failure && success == 1 && stage == 4);
    CHECK(poison.ExceptionCode == 0x12345678 && poison.ExceptionFlags == 0);
    printf("verified %s\n", name);
    return 0;
}

int main(void) {
    HMODULE vc = LoadLibraryA("vcruntime140.dll");
    HMODULE nt = GetModuleHandleA("ntdll.dll");
    CHECK(vc && nt);
    c_handler = (void *)GetProcAddress(vc, "__C_specific_handler");
    CHECK(c_handler);
    CHECK(!run_test(nt, "RtlUnwind", 0));
#ifndef LOCAL_UNWIND_REFERENCE_ONLY
    CHECK(!run_test(vc, "_local_unwind", 1));
    puts("PASS vcrt_local_unwind");
#else
    puts("PASS vcrt_unwind_reference");
#endif
    return 0;
}
