// Verify Win64 SEH search-pass DispatcherContext.ContextRecord isolation,
// opaque custom HandlerData, non-continuable rejection, and full-table
// SCOPE_TABLE validation in __C_specific_handler on both search and unwind.
#include "check.h"
#include <stddef.h>

extern uintptr_t invalid_site(void);
extern int noncont_site(void);
extern int invalid_scope(void);
extern int invalid_unwind_scope(void);
extern BYTE bad_insn[], resume_insn[];

static volatile ULONG visited, bad_args, noncont_visited;
static volatile LONG filtered, cleaned, bad_target, bad_finally;
static const DWORD cookie = 0x731901dfu;

__attribute__((used, noinline)) void raise_noncont_helper(void) {
    RaiseException(0xe1260001u, EXCEPTION_NONCONTINUABLE, 0, NULL);
}

__attribute__((used, noinline)) void raise_unwind_helper(void) {
    RaiseException(0xe1260002u, 0, 0, NULL);
}

__attribute__((used, noinline)) int WINAPI record_filter(EXCEPTION_POINTERS *ep, void *frame) {
    if (ep && ep->ExceptionRecord->ExceptionCode == EXCEPTION_ILLEGAL_INSTRUCTION && frame)
        ++filtered;
    return EXCEPTION_EXECUTE_HANDLER;
}

__attribute__((used, noinline)) void WINAPI bad_finally_handler(BOOLEAN abnormal, void *frame) {
    if (abnormal || frame) ++bad_finally;
}

__attribute__((used, noinline)) EXCEPTION_DISPOSITION WINAPI resume_frame(
    EXCEPTION_RECORD *record, void *frame, CONTEXT *ctx, DISPATCHER_CONTEXT *dispatch) {
    visited++;
    if (record->ExceptionCode != EXCEPTION_ILLEGAL_INSTRUCTION ||
        record->ExceptionAddress != bad_insn || ctx->Rip != (uintptr_t)bad_insn)
        return ExceptionContinueSearch;
    if (dispatch->ControlPc != ctx->Rip || (uintptr_t)frame != ctx->Rsp ||
        dispatch->EstablisherFrame != (uintptr_t)frame ||
        dispatch->LanguageHandler != (PEXCEPTION_ROUTINE)resume_frame ||
        !dispatch->HandlerData || *(const DWORD *)dispatch->HandlerData != cookie)
        bad_args |= 1;
    if (!dispatch->ContextRecord || dispatch->ContextRecord == ctx) bad_args |= 2;
    if (!dispatch->ContextRecord || dispatch->ContextRecord->Rsp != ctx->Rsp + 48 ||
        dispatch->ContextRecord->Rip != *(const DWORD64 *)(ctx->Rsp + 40))
        bad_args |= 4;
    ctx->Rip = (uintptr_t)resume_insn;
    ctx->Rax = 123;
    return ExceptionContinueExecution;
}

__attribute__((used, noinline)) EXCEPTION_DISPOSITION WINAPI resume_noncont(
    EXCEPTION_RECORD *record, void *frame, CONTEXT *ctx, DISPATCHER_CONTEXT *dispatch) {
    (void)frame;
    (void)ctx;
    (void)dispatch;
    if (record->ExceptionCode == 0xe1260001u &&
        (record->ExceptionFlags & EXCEPTION_NONCONTINUABLE)) {
        noncont_visited++;
        return ExceptionContinueExecution;
    }
    return ExceptionContinueSearch;
}

__asm__(
    ".text\n"
    ".p2align 4\n"
    ".globl invalid_site, bad_insn, resume_insn\n"
    ".seh_proc invalid_site\n"
    "invalid_site:\n"
    ".seh_handler resume_frame, @except\n"
    "subq $40, %rsp\n"
    ".seh_stackalloc 40\n"
    ".seh_endprologue\n"
    "xorl %eax, %eax\n"
    "bad_insn: ud2\n"
    "resume_insn: addq $40, %rsp\n"
    "retq\n"
    ".seh_handlerdata\n"
    ".long 0x731901df\n"
    ".text\n"
    ".seh_endproc\n"

    ".p2align 4\n"
    ".globl noncont_site\n"
    ".seh_proc noncont_site\n"
    "noncont_site:\n"
    ".seh_handler resume_noncont, @except\n"
    "subq $40, %rsp\n"
    ".seh_stackalloc 40\n"
    ".seh_endprologue\n"
    "callq raise_noncont_helper\n"
    "movl $55, %eax\n"
    "addq $40, %rsp\n"
    "retq\n"
    ".seh_endproc\n"

    ".p2align 4\n"
    ".globl invalid_scope\n"
    ".seh_proc invalid_scope\n"
    "invalid_scope:\n"
    ".seh_handler __C_specific_handler, @except\n"
    "subq $40, %rsp\n"
    ".seh_stackalloc 40\n"
    ".seh_endprologue\n"
    "first: ud2\n"
    "last: movl $17, %eax\n"
    "landing: incl bad_target(%rip)\n"
    "addq $40, %rsp\n"
    "retq\n"
    "func_end:\n"
    ".seh_handlerdata\n"
    ".long 2, first@IMGREL, last@IMGREL, record_filter@IMGREL, landing@IMGREL\n"
    ".long last@IMGREL, func_end@IMGREL, 1, func_end@IMGREL\n"
    ".text\n"
    ".seh_endproc\n"

    ".p2align 4\n"
    ".globl invalid_unwind_scope\n"
    ".seh_proc invalid_unwind_scope\n"
    "invalid_unwind_scope:\n"
    ".seh_handler __C_specific_handler, @except, @unwind\n"
    "subq $40, %rsp\n"
    ".seh_stackalloc 40\n"
    ".seh_endprologue\n"
    "ufirst: callq raise_unwind_helper\n"
    "ulast: movl $19, %eax\n"
    "addq $40, %rsp\n"
    "retq\n"
    "ufunc_end:\n"
    ".seh_handlerdata\n"
    ".long 2, ufirst@IMGREL, ulast@IMGREL, bad_finally_handler@IMGREL, 0\n"
    ".long ulast@IMGREL, ufunc_end@IMGREL + 16, bad_finally_handler@IMGREL, 0\n"
    ".text\n"
    ".seh_endproc\n");

__attribute__((noinline)) static int inner(int mode) {
    __try {
        if (mode == 1) return invalid_scope();
        if (mode == 2) return invalid_unwind_scope();
        RaiseException(0xe1250001u, 0, 0, NULL);
    } __finally {
        if (AbnormalTermination()) ++cleaned;
    }
    return -9;
}

__attribute__((noinline)) static int guarded(int mode) {
    DWORD expected = mode == 1 ? EXCEPTION_ILLEGAL_INSTRUCTION
                               : (mode == 2 ? 0xe1260002u : 0xe1250001u);
    __try {
        return inner(mode);
    } __except (GetExceptionCode() == expected ? EXCEPTION_EXECUTE_HANDLER
                                               : EXCEPTION_CONTINUE_SEARCH) {
        return 72;
    }
}

__attribute__((noinline)) static DWORD run_noncont(void) {
    __try {
        (void)noncont_site();
        return 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return GetExceptionCode();
    }
}

int main(void) {
    uintptr_t value = invalid_site();
    CHECK(visited == 1 && bad_args == 0 && value == 123);

    DWORD nc = run_noncont();
    CHECK(noncont_visited == 1 && nc == STATUS_NONCONTINUABLE_EXCEPTION);

    CHECK(guarded(0) == 72);
    CHECK(guarded(1) == 72);
    CHECK(guarded(2) == 72);
    CHECK(filtered == 0 && cleaned == 3 && bad_target == 0 && bad_finally == 0);
    puts("PASS seh_frame_unwind");
    return 0;
}
