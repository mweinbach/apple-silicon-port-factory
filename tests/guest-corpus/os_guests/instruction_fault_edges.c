// The record and the saved context must identify the start of the instruction.
// Each handler changes both RIP and RAX. Check that RET uses the original stack.
#include "check.h"

typedef int (*function)(void);
static volatile LONG hits;
static uintptr_t expected_rip, resume_rip, fetch_address;
static DWORD expected_code;
static const BYTE data_ud2[16] = {0x0f, 0x0b};

#define FAULT_SITE(name, bytes) \
    __attribute__((naked, noinline)) static int name(void) { \
        __asm__ volatile(bytes "\n\tret"); \
    }

FAULT_SITE(prefix, ".byte 0x66, 0x07")
FAULT_SITE(legacy, ".byte 0x60")
FAULT_SITE(lock_nop, ".byte 0xf0, 0x90")
FAULT_SITE(bad_lea, ".byte 0x48, 0x8d, 0xc0")
FAULT_SITE(undefined, "ud2")

static LONG CALLBACK resume(EXCEPTION_POINTERS *fault) {
    EXCEPTION_RECORD *r = fault->ExceptionRecord;
    CONTEXT *c = fault->ContextRecord;
    if (r->ExceptionCode != expected_code || r->ExceptionFlags ||
        (uintptr_t)r->ExceptionAddress != expected_rip || c->Rip != expected_rip)
        return EXCEPTION_CONTINUE_SEARCH;
    if (expected_code == EXCEPTION_ACCESS_VIOLATION) {
        if (r->NumberParameters != 2 || r->ExceptionInformation[0] != 8 ||
            r->ExceptionInformation[1] != fetch_address)
            return EXCEPTION_CONTINUE_SEARCH;
    } else if (r->NumberParameters != 0) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    c->Rip = resume_rip;
    c->Rax = 100 + ++hits;
    return EXCEPTION_CONTINUE_EXECUTION;
}

static int run(function entry, uintptr_t next, DWORD code) {
    function volatile call = entry;
    LONG before = hits;
    expected_rip = (uintptr_t)entry;
    resume_rip = next;
    expected_code = code;
    int value = call();
    return hits == before + 1 && value == 101 + before;
}

int main(void) {
    void *handler = AddVectoredExceptionHandler(1, resume);
    CHECK(handler);
    CHECK(run(prefix, (uintptr_t)prefix + 2, EXCEPTION_ILLEGAL_INSTRUCTION));
    CHECK(run(legacy, (uintptr_t)legacy + 1, EXCEPTION_ILLEGAL_INSTRUCTION));
    CHECK(run(lock_nop, (uintptr_t)lock_nop + 2, EXCEPTION_ILLEGAL_INSTRUCTION));
    CHECK(run(bad_lea, (uintptr_t)bad_lea + 3, EXCEPTION_ILLEGAL_INSTRUCTION));
    CHECK(run(undefined, (uintptr_t)undefined + 2, EXCEPTION_ILLEGAL_INSTRUCTION));
    fetch_address = (uintptr_t)data_ud2;
    CHECK(run((function)data_ud2, (uintptr_t)undefined + 2, EXCEPTION_ACCESS_VIOLATION));
    // Use the same address on either side of a guest protection change.
    BYTE *page = VirtualAlloc(NULL, 8192, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(page);
    page[0] = 0x06;
    page[4095] = 0x66;
    page[4096] = 0x07;
    fetch_address = (uintptr_t)page;
    DWORD old;
    CHECK(run((function)page, (uintptr_t)undefined + 2, EXCEPTION_ACCESS_VIOLATION));
    CHECK(VirtualProtect(page, 4096, PAGE_EXECUTE_READ, &old) && old == PAGE_READWRITE);
    // A prefix on the last executable byte cannot fetch its opcode from the next page.
    fetch_address = (uintptr_t)page + 4096;
    CHECK(run((function)(page + 4095), (uintptr_t)undefined + 2, EXCEPTION_ACCESS_VIOLATION));
    fetch_address = (uintptr_t)page;
    CHECK(run((function)page, (uintptr_t)undefined + 2, EXCEPTION_ILLEGAL_INSTRUCTION));
    CHECK(VirtualProtect(page, 4096, PAGE_READONLY, &old) && old == PAGE_EXECUTE_READ);
    CHECK(run((function)page, (uintptr_t)undefined + 2, EXCEPTION_ACCESS_VIOLATION));
    CHECK(VirtualFree(page, 0, MEM_RELEASE));
    CHECK(hits == 10);
    CHECK(RemoveVectoredExceptionHandler(handler));
    puts("PASS instruction_fault_edges");
    return 0;
}
