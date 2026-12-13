#undef _WIN32_WINNT
#include "check.h"

/* Wine 12.0-rc2 dlls/msvcrt/handler4.c, copyright 2020 Piotr Caban,
 * LGPL-2.1-or-later. Ordinary RaiseException belongs to /EHa cleanup
 * and catch(...) but must pass through /EHs without touching either.
 * Both personality formats are exercised with the same guest call and
 * outside C scope table, so an erroneous catch, cleanup or resumption
 * cannot pass just by reaching some other handler. */
FARPROC handler_c, handler_3, handler_4;
void *volatile expected_frame;
extern int outer(int (*call)(void));
extern int eh3_async(void), eh3_sync(void), eh4_async(void), eh4_sync(void);
static EXCEPTION_RECORD **(*current)(void);
static CONTEXT **(*context)(void);
static unsigned char (*uncaught)(void);
static volatile int stage, failed, flavor;
static const DWORD code = 0xe0404343;
#define VERIFY(expr)            \
    do {                        \
        if (!(expr) && !failed) \
            failed = __LINE__;  \
    } while (0)
__asm__(".text\n.p2align 4\n.globl outer\n.seh_proc outer\n"
        "outer:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler call_c,@unwind,@except\n.seh_endprologue\n"
        "outer_begin:\n callq *%rcx\n nop\n jmp outer_ret\n"
        "outer_resumed:\n movl $1,%eax\n"
        "outer_ret:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva outer_begin,outer_resumed\n.long 1\n.rva outer_resumed\n"
        ".text\n.seh_endproc\n"
        "call_c:\n jmpq *handler_c(%rip)\n"
        "call_3:\n jmpq *handler_3(%rip)\n"
        "call_4:\n jmpq *handler_4(%rip)\n");
#define COMMON(name, handler)                                                                        \
    ".text\n.p2align 4\n.globl " name "\n.seh_proc " name "\n" name                                  \
    ":\n subq $56,%rsp\n.seh_stackalloc 56\n"                                                        \
    ".seh_handler " handler ",@unwind,@except\n.seh_endprologue\n"                                   \
    " movq $-2,40(%rsp)\n movq %rsp,expected_frame(%rip)\n"                                          \
    " callq raise_event\n xorl %eax,%eax\n jmp " name "_ret\n" name "_resume:\n movl $2,%eax\n" name \
    "_ret:\n addq $56,%rsp\n retq\n"                                                                 \
    ".seh_handlerdata\n.rva " name "_info\n.text\n.seh_endproc\n"
#define FH4(name, flags)                                                                                     \
    COMMON(name, "call_4")                                                                                   \
    ".section .rdata,\"dr\"\n.p2align 2\n" name "_info:\n.byte " flags "\n.rva " name "_uw," name            \
    "_tries," name "_states\n" name "_uw:\n.byte 4,8,14\n.rva cleanup\n" name                                \
    "_tries:\n.byte 2,0,2,4\n.rva " name "_handlers\n" name "_handlers:\n.byte 2,0x18\n.rva catch_all," name \
    "_resume\n" name "_states:\n.byte 2,0,4\n.text\n"
#define FH3(name, flags)                                                                                 \
    COMMON(name, "call_3")                                                                               \
    ".section .rdata,\"dr\"\n.p2align 2\n" name "_info:\n.long 0x19930522,2\n.rva " name                 \
    "_uw\n.long 1\n.rva " name "_tries\n.long 1\n.rva " name "_states\n.long 40,0," flags "\n" name      \
    "_uw:\n.long -1,0,0\n.rva cleanup\n" name "_tries:\n.long 0,1,2,1\n.rva " name "_handlers\n" name    \
    "_handlers:\n.long 0,0,0\n.rva " name "_catch\n.long 56\n" name "_states:\n.rva " name "\n.long 1\n" \
    ".text\n.seh_proc " name "_catch\n" name                                                             \
    "_catch:\n subq $40,%rsp\n.seh_stackalloc 40\n.seh_endprologue\n"                                    \
    " callq catch_all\n leaq " name "_resume(%rip),%rax\n addq $40,%rsp\n retq\n.seh_endproc\n"
__asm__(FH3("eh3_async", "0") FH3("eh3_sync", "1") FH4("eh4_async", "0x18") FH4("eh4_sync", "0x38"));

__attribute__((used, noinline)) void raise_event(void) {
    VERIFY(!*current() && !*context() && !uncaught());
    stage = 1;
    RaiseException(code, EXCEPTION_NONCONTINUABLE, 0, NULL);
    VERIFY(0);
}
__attribute__((used, noinline)) void cleanup(void *target, void *frame) {
    VERIFY(target && frame == expected_frame && stage == 1 && uncaught() && flavor == 2);
    stage = 2;
}
__attribute__((used, noinline)) uintptr_t catch_all(void *target, void *frame) {
    VERIFY(target && frame == expected_frame && stage == 2 && flavor == 2 && !uncaught());
    EXCEPTION_RECORD *r = *current();
    VERIFY(*context() && r && r->ExceptionCode == code && !r->NumberParameters);
    stage = 3;
    return 0;
}
static int one(int (*fn)(void), int async) {
    stage = failed = 0;
    flavor = async ? 2 : 1;
    int result = outer(fn);
    if (failed)
        fprintf(stderr, "callback line %d failed, stage %d, result %d\n", failed, stage, result);
    CHECK(!failed && stage == (async ? 3 : 1) && result == flavor);
    CHECK(!*current() && !*context() && !uncaught());
    return 0;
}
int main(void) {
    HMODULE vc = LoadLibraryA("vcruntime140.dll"), vc1 = LoadLibraryA("vcruntime140_1.dll");
    CHECK(vc && vc1);
    handler_c = GetProcAddress(vc, "__C_specific_handler");
    handler_3 = GetProcAddress(vc, "__CxxFrameHandler3");
    handler_4 = GetProcAddress(vc1, "__CxxFrameHandler4");
    current = (void *)GetProcAddress(vc, "__current_exception");
    context = (void *)GetProcAddress(vc, "__current_exception_context");
    uncaught = (void *)GetProcAddress(vc, "__uncaught_exception");
    CHECK(handler_c && handler_3 && handler_4 && current && context && uncaught);
    CHECK(!one(eh3_async, 1));
    CHECK(!one(eh3_sync, 0));
    CHECK(!one(eh4_async, 1));
    CHECK(!one(eh4_sync, 0));
    puts("PASS vcrt_ehs");
    return 0;
}
