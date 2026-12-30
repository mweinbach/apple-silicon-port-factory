// NT and Win32 consumers must see the same queue. Keep pointer-sized
// information on the NT path and exercise both signaled and pending waits.
#include "check.h"

typedef LONG NT;
typedef struct {
    uintptr_t key, context, status, information;
} Entry;
#define IMPORT(name, ...)                                                                                    \
    NT(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(ntdll, #name);                                    \
    CHECK(name)
static DWORD WINAPI signal_later(void *semaphore) {
    Sleep(30);
    return ReleaseSemaphore(semaphore, 1, NULL) ? 0 : 1;
}

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    IMPORT(NtCreateIoCompletion, HANDLE *, DWORD, void *, DWORD);
    IMPORT(NtAllocateReserveObject, HANDLE *, void *, DWORD);
    IMPORT(NtSetIoCompletion, HANDLE, uintptr_t, uintptr_t, NT, uintptr_t);
    IMPORT(NtSetIoCompletionEx, HANDLE, HANDLE, uintptr_t, uintptr_t, NT, uintptr_t);
    IMPORT(NtRemoveIoCompletionEx, HANDLE, void *, DWORD, DWORD *, INT64 *, BYTE);
    IMPORT(NtCreateWaitCompletionPacket, HANDLE *, DWORD, void *);
    IMPORT(NtAssociateWaitCompletionPacket, HANDLE, HANDLE, HANDLE, uintptr_t, uintptr_t, NT, uintptr_t,
           BYTE *);
    IMPORT(NtCancelWaitCompletionPacket, HANDLE, BYTE);
    HANDLE cp, reserve, wait, other;
    CHECK(!NtCreateIoCompletion(&cp, 0x1f0003, NULL, 0));
    CHECK(!NtAllocateReserveObject(&reserve, NULL, 1));
    CHECK(!NtCreateWaitCompletionPacket(&wait, 0x1f0001, NULL));
    CHECK(!NtCreateWaitCompletionPacket(&other, 0x1f0001, NULL));
    BYTE raw[1 + 2 * sizeof(Entry)];
    Entry e[2];
    DWORD n = 99;
    INT64 poll = 0, timeout = -30000000;
    CHECK(NtRemoveIoCompletionEx(cp, raw + 1, 2, &n, &poll, 0) == 0x102 && n == 0);
    CHECK(WaitForSingleObject(cp, 0) == WAIT_TIMEOUT);
    CHECK(!NtSetIoCompletion(cp, 11, 12, 0, 0x100000005ULL));
    CHECK(WaitForSingleObject(cp, 0) == WAIT_OBJECT_0);
    CHECK(!NtSetIoCompletionEx(cp, reserve, 21, 22, (NT)0xc0000120, 0x200000006ULL));
    CHECK(!NtRemoveIoCompletionEx(cp, raw + 1, 2, &n, &poll, 0) && n == 2);
    memcpy(e, raw + 1, sizeof(e));
    CHECK(e[0].key == 11 && e[0].context == 12 && e[0].information == 0x100000005ULL);
    CHECK(e[1].key == 21 && e[1].context == 22 && (NT)e[1].status == (NT)0xc0000120);
    CHECK(e[1].information == 0x200000006ULL);
    CHECK(WaitForSingleObject(cp, 0) == WAIT_TIMEOUT);
    CHECK(!NtSetIoCompletionEx(cp, reserve, 31, 32, 0, 33));
    DWORD bytes;
    ULONG_PTR key;
    OVERLAPPED *ov;
    CHECK(GetQueuedCompletionStatus(cp, &bytes, &key, &ov, 0) && bytes == 33 && key == 31 &&
          (uintptr_t)ov == 32);

    HANDLE event = CreateEventW(NULL, TRUE, FALSE, NULL);
    BYTE ready = 1;
    CHECK(event && !NtAssociateWaitCompletionPacket(wait, cp, event, 101, 102, 0, 103, &ready) && !ready);
    CHECK(!NtAssociateWaitCompletionPacket(other, cp, event, 101, 102, 0, 103, NULL));
    CHECK(SetEvent(event) && ResetEvent(event));
    CHECK(NtCancelWaitCompletionPacket(wait, FALSE) == 0x103);
    CHECK(!NtCancelWaitCompletionPacket(wait, TRUE));
    CHECK(!NtRemoveIoCompletionEx(cp, e, 2, &n, &poll, 0) && n == 1 && e[0].key == 101);
    CHECK(NtCancelWaitCompletionPacket(other, TRUE) == (NT)0xc0000120);
    CHECK(SetEvent(event));
    CHECK(!NtAssociateWaitCompletionPacket(wait, cp, event, 201, 202, 0, 203, &ready) && ready);
    CHECK(!NtRemoveIoCompletionEx(cp, e, 2, &n, &poll, 0) && n == 1 && e[0].information == 203);
    CHECK(ResetEvent(event));
    CHECK(!NtAssociateWaitCompletionPacket(wait, cp, event, 301, 302, 0, 303, NULL));
    CHECK(!NtCancelWaitCompletionPacket(wait, FALSE));
    CHECK(SetEvent(event));
    CHECK(NtRemoveIoCompletionEx(cp, e, 2, &n, &poll, 0) == 0x102 && !n);

    HANDLE sem = CreateSemaphoreW(NULL, 0, 1, NULL);
    CHECK(sem && !NtAssociateWaitCompletionPacket(wait, cp, sem, 401, 402, 0, 403, &ready) && !ready);
    HANDLE thread = CreateThread(NULL, 0, signal_later, sem, 0, NULL);
    CHECK(thread && !NtRemoveIoCompletionEx(cp, e, 2, &n, &timeout, 0) && n == 1);
    CHECK(e[0].key == 401 && e[0].context == 402 && e[0].information == 403);
    CHECK(WaitForSingleObject(thread, 3000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(sem, 0) == WAIT_TIMEOUT);
    CHECK(!NtAssociateWaitCompletionPacket(wait, cp, sem, 0, 0, 0, 0, NULL));
    CHECK(CloseHandle(wait) && ReleaseSemaphore(sem, 1, NULL));
    CHECK(WaitForSingleObject(sem, 3000) == WAIT_OBJECT_0);
    CHECK(NtRemoveIoCompletionEx(cp, e, 2, &n, &poll, 0) == 0x102);
    CloseHandle(thread);
    CloseHandle(sem);
    CloseHandle(event);
    CloseHandle(other);
    CloseHandle(reserve);
    CloseHandle(cp);
    puts("PASS completion");
    return 0;
}
