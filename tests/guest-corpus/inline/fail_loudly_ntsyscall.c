
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

typedef int32_t NTSTATUS;
typedef struct {
    union {
        NTSTATUS Status;
        void *Pointer;
    };
    uintptr_t Information;
} MY_IO_STATUS_BLOCK;

static __attribute__((noinline)) NTSTATUS raw_syscall5(
    uint32_t ssn, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t a4, uint64_t a5
) {
    register uint64_t r10 __asm__("r10") = a1;
    register uint64_t rdx __asm__("rdx") = a2;
    register uint64_t r8 __asm__("r8") = a3;
    register uint64_t r9 __asm__("r9") = a4;
    uint64_t rax = ssn;
    /* Place a5 at [rsp + 0x28] across the syscall per Windows x64 syscall stack ABI. */
    __asm__ __volatile__(
        "subq $0x38, %%rsp\n\t"
        "movq %[a5], 0x28(%%rsp)\n\t"
        "syscall\n\t"
        "addq $0x38, %%rsp\n\t"
        : "+a"(rax), "+r"(r10), "+r"(rdx), "+r"(r8), "+r"(r9)
        : [a5] "r"(a5)
        : "rcx", "r11", "memory", "cc"
    );
    return (NTSTATUS)rax;
}

#define CHECK(cond, msg) do { if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); fflush(stderr); return 1; } } while (0)

int main(void) {
    /* 1. Unknown direct NT syscall SSN 0x0FFE called twice -> STATUS_NOT_IMPLEMENTED (0xC0000002). */
    NTSTATUS u1 = raw_syscall5(0x0FFE, 1, 2, 3, 4, 0);
    NTSTATUS u2 = raw_syscall5(0x0FFE, 5, 6, 7, 8, 0);
    CHECK((uint32_t)u1 == 0xC0000002u, "unknown SSN #1 != STATUS_NOT_IMPLEMENTED");
    CHECK((uint32_t)u2 == 0xC0000002u, "unknown SSN #2 != STATUS_NOT_IMPLEMENTED");

    /* 2. NtReleaseSemaphore (0x000A) */
    HANDLE sem = CreateSemaphoreW(NULL, 0, 2, NULL);
    CHECK(sem != NULL, "CreateSemaphoreW");
    LONG prev = -1;
    NTSTATUS s1 = raw_syscall5(0x000A, (uint64_t)(uintptr_t)sem, 2, (uint64_t)(uintptr_t)&prev, 0, 0);
    CHECK(s1 == 0 && prev == 0, "NtReleaseSemaphore valid release");
    NTSTATUS s2 = raw_syscall5(0x000A, (uint64_t)(uintptr_t)sem, 1, (uint64_t)(uintptr_t)&prev, 0, 0);
    CHECK((uint32_t)s2 == 0xC0000047u, "NtReleaseSemaphore limit exceeded");

    /* 3. NtWaitForMultipleObjects (0x005B): WaitAny=1, WaitAll=0 */
    HANDLE ev0 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev1 = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev0 != NULL && ev1 != NULL, "CreateEventW");
    HANDLE hs[2] = { ev0, ev1 };
    int64_t zero = 0;

    NTSTATUS w0 = raw_syscall5(0x005B, 2, (uint64_t)(uintptr_t)hs, 1 /* WaitAny */, 0, (uint64_t)(uintptr_t)&zero);
    CHECK(w0 == 0x00000102, "NtWaitForMultipleObjects WaitAny timeout");

    SetEvent(ev1);
    NTSTATUS w1 = raw_syscall5(0x005B, 2, (uint64_t)(uintptr_t)hs, 1 /* WaitAny */, 0, (uint64_t)(uintptr_t)&zero);
    CHECK(w1 == 1, "NtWaitForMultipleObjects WaitAny -> STATUS_WAIT_0 + 1");

    NTSTATUS w2 = raw_syscall5(0x005B, 2, (uint64_t)(uintptr_t)hs, 0 /* WaitAll */, 0, (uint64_t)(uintptr_t)&zero);
    CHECK(w2 == 0x00000102, "NtWaitForMultipleObjects WaitAll partial timeout");

    SetEvent(ev0);
    NTSTATUS w3 = raw_syscall5(0x005B, 2, (uint64_t)(uintptr_t)hs, 0 /* WaitAll */, 0, (uint64_t)(uintptr_t)&zero);
    CHECK(w3 == 0, "NtWaitForMultipleObjects WaitAll -> STATUS_WAIT_0");

    /* Wrong handle type on NtReleaseSemaphore -> STATUS_OBJECT_TYPE_MISMATCH (0xC0000024) */
    NTSTATUS s_bad = raw_syscall5(0x000A, (uint64_t)(uintptr_t)ev0, 1, 0, 0, 0);
    CHECK((uint32_t)s_bad == 0xC0000024u, "NtReleaseSemaphore wrong handle type");

    /* 4. NtRemoveIoCompletion (0x0009) */
    HANDLE iocp = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 0);
    CHECK(iocp != NULL, "CreateIoCompletionPort");
    uintptr_t key = 0;
    void *apc = NULL;
    MY_IO_STATUS_BLOCK iosb = {0};

    NTSTATUS i0 = raw_syscall5(
        0x0009,
        (uint64_t)(uintptr_t)iocp,
        (uint64_t)(uintptr_t)&key,
        (uint64_t)(uintptr_t)&apc,
        (uint64_t)(uintptr_t)&iosb,
        (uint64_t)(uintptr_t)&zero
    );
    CHECK(i0 == 0x00000102, "NtRemoveIoCompletion empty timeout");

    CHECK(PostQueuedCompletionStatus(iocp, 0x333, 0x11223344, (LPOVERLAPPED)(uintptr_t)0x55667788), "PostQueuedCompletionStatus");
    NTSTATUS i1 = raw_syscall5(
        0x0009,
        (uint64_t)(uintptr_t)iocp,
        (uint64_t)(uintptr_t)&key,
        (uint64_t)(uintptr_t)&apc,
        (uint64_t)(uintptr_t)&iosb,
        (uint64_t)(uintptr_t)&zero
    );
    CHECK(i1 == 0, "NtRemoveIoCompletion dequeue status");
    CHECK(key == 0x11223344, "NtRemoveIoCompletion key mismatch");
    CHECK((uintptr_t)apc == 0x55667788, "NtRemoveIoCompletion apc mismatch");
    CHECK(iosb.Status == 0 && iosb.Information == 0x333, "NtRemoveIoCompletion iosb mismatch");

    CloseHandle(iocp);
    CloseHandle(ev0);
    CloseHandle(ev1);
    CloseHandle(sem);

    /* 5. Direct NtContinue (0x0043) syscall outside any exception handler (NTCONTINUE_STACK empty):
     *    captures a live CONTEXT, rewrites Rip/Rbx/R12/Rax, invokes raw `syscall`, and verifies
     *    execution resumes at the target label with the restored registers instead of crashing. */
    NTSTATUS nc_null = raw_syscall5(0x0043, 0, 0, 0, 0, 0);
    CHECK((uint32_t)nc_null == 0xC000000Du, "NtContinue(NULL) != STATUS_INVALID_PARAMETER");

    __attribute__((aligned(16))) CONTEXT cont_ctx;
    RtlCaptureContext(&cont_ctx);
    CONTEXT *volatile ctx_ptr = &cont_ctx;
    uint64_t restored_rbx = 0, restored_r12 = 0, restored_rax = 0;
    __asm__ __volatile__(
        "movq %[ctxp], %%r10\n\t"
        "leaq 1f(%%rip), %%rax\n\t"
        "movq %%rax, %c[rip_off](%%r10)\n\t"
        "movq %%rsp, %c[rsp_off](%%r10)\n\t"
        "movq %%rbp, %c[rbp_off](%%r10)\n\t"
        "movabsq $0x1122334455667788, %%rax\n\t"
        "movq %%rax, %c[rax_off](%%r10)\n\t"
        "movabsq $0xA1B2C3D4E5F60718, %%rax\n\t"
        "movq %%rax, %c[rbx_off](%%r10)\n\t"
        "movabsq $0x0F1E2D3C4B5A6978, %%rax\n\t"
        "movq %%rax, %c[r12_off](%%r10)\n\t"
        "xorl %%edx, %%edx\n\t"
        "movl $0x0043, %%eax\n\t"
        "syscall\n\t"
        "ud2\n\t"
        "1:\n\t"
        "movq %%rax, %[out_rax]\n\t"
        "movq %%rbx, %[out_rbx]\n\t"
        "movq %%r12, %[out_r12]\n\t"
        : [out_rax] "=m"(restored_rax),
          [out_rbx] "=m"(restored_rbx),
          [out_r12] "=m"(restored_r12)
        : [ctxp] "m"(ctx_ptr),
          [rip_off] "i"(offsetof(CONTEXT, Rip)),
          [rsp_off] "i"(offsetof(CONTEXT, Rsp)),
          [rbp_off] "i"(offsetof(CONTEXT, Rbp)),
          [rax_off] "i"(offsetof(CONTEXT, Rax)),
          [rbx_off] "i"(offsetof(CONTEXT, Rbx)),
          [r12_off] "i"(offsetof(CONTEXT, R12))
        : "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15", "memory", "cc"
    );
    CHECK(restored_rax == 0x1122334455667788ULL, "NtContinue direct syscall rax mismatch");
    CHECK(restored_rbx == 0xA1B2C3D4E5F60718ULL, "NtContinue direct syscall rbx mismatch");
    CHECK(restored_r12 == 0x0F1E2D3C4B5A6978ULL, "NtContinue direct syscall r12 mismatch");

    printf("NTSYSCALL_E2E: PASS ALL\n");
    fflush(stdout);
    return 0;
}
