// The same invalid long-mode opcode must raise different exceptions in
// executable code and on a non-executable data page. Neither is a return.
#include "check.h"

typedef int (*function)(void);
static volatile LONG hits;
static const BYTE data[16] = {0x06};

__attribute__((naked, noinline)) static int invalid(void) {
    __asm__ volatile(".byte 0x06\n\t"
                     "movl $42, %eax\n\t"
                     "ret");
}

static LONG CALLBACK resume(EXCEPTION_POINTERS *fault) {
    EXCEPTION_RECORD *r = fault->ExceptionRecord;
    CONTEXT *c = fault->ContextRecord;
    if (c->Rip != (uintptr_t)r->ExceptionAddress)
        return EXCEPTION_CONTINUE_SEARCH;
    if (c->Rip == (uintptr_t)invalid && r->ExceptionCode == EXCEPTION_ILLEGAL_INSTRUCTION &&
        r->NumberParameters == 0 && hits == 0) {
        c->Rip++;
    } else if (c->Rip == (uintptr_t)data && r->ExceptionCode == EXCEPTION_ACCESS_VIOLATION &&
               r->NumberParameters == 2 && r->ExceptionInformation[0] == 8 &&
               r->ExceptionInformation[1] == (uintptr_t)data && hits == 1) {
        c->Rip = (uintptr_t)invalid + 1;
    } else {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    hits++;
    return EXCEPTION_CONTINUE_EXECUTION;
}

int main(void) {
    void *handler = AddVectoredExceptionHandler(1, resume);
    CHECK(handler);
    CHECK(invalid() == 42 && hits == 1);
    function volatile fetch = (function)data;
    CHECK(fetch() == 42 && hits == 2);
    CHECK(RemoveVectoredExceptionHandler(handler));
    puts("PASS instruction_faults");
    return 0;
}
