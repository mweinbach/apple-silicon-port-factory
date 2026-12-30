// Native wait packet lifetime, queued cancellation and mixed API consumption.
#include "check.h"

typedef LONG NT;
typedef struct { ULONG_PTR key, context, status, info; } ENTRY;
#define IMPORT(name, ...) \
    NT(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(ntdll, #name); \
    CHECK(name)
#define CANCELLED ((NT)0xc0000120)
#define BUSY ((NT)0xc0000001)
#define MISMATCH ((NT)0xc0000024)
#define BAD_HANDLE ((NT)0xc0000008)
#define DENIED ((NT)0xc0000022)
#define WIDE ((ULONG_PTR)0x3200000037ULL)

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    IMPORT(ZwCreateWaitCompletionPacket, HANDLE *, DWORD, void *);
    IMPORT(NtAssociateWaitCompletionPacket, HANDLE, HANDLE, HANDLE, ULONG_PTR, ULONG_PTR, NT, ULONG_PTR, BYTE *);
    IMPORT(ZwCancelWaitCompletionPacket, HANDLE, BYTE);
    IMPORT(NtAllocateReserveObject, HANDLE *, void *, DWORD);
    IMPORT(NtSetIoCompletionEx, HANDLE, HANDLE, ULONG_PTR, ULONG_PTR, NT, ULONG_PTR);
    IMPORT(NtRemoveIoCompletion, HANDLE, ULONG_PTR *, ULONG_PTR *, void *, INT64 *);
    IMPORT(NtRemoveIoCompletionEx, HANDLE, ENTRY *, DWORD, DWORD *, INT64 *, BYTE);
    HANDLE cp = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE packet, reserve;
    CHECK(cp && ev && !ZwCreateWaitCompletionPacket(&packet, 0x1f0001, NULL));
    CHECK(!NtAllocateReserveObject(&reserve, NULL, 1));
    CHECK(ZwCancelWaitCompletionPacket(NULL, TRUE) == BAD_HANDLE);
    CHECK(ZwCancelWaitCompletionPacket(cp, TRUE) == MISMATCH);
    CHECK(ZwCancelWaitCompletionPacket(ev, TRUE) == MISMATCH);
    CHECK(ZwCancelWaitCompletionPacket(packet, TRUE) == CANCELLED);
    CHECK(!NtAssociateWaitCompletionPacket(packet, cp, ev, 7, 8, CANCELLED, WIDE, NULL));
    CHECK(NtAssociateWaitCompletionPacket(packet, cp, ev, 3, 4, 0, 5, NULL) == BUSY);
    CHECK(PostQueuedCompletionStatus(cp, 6, 5, (OVERLAPPED *)4));
    CHECK(SetEvent(ev));
    CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);
    CHECK(PostQueuedCompletionStatus(cp, 9, 10, (OVERLAPPED *)11));
    CHECK(ZwCancelWaitCompletionPacket(packet, FALSE) == 0x103);
    CHECK(!ZwCancelWaitCompletionPacket(packet, TRUE));
    ENTRY e[4];
    DWORD n = 42;
    INT64 poll = 0;
    CHECK(!NtRemoveIoCompletionEx(cp, e, 4, &n, &poll, 0) && n == 2);
    CHECK(e[0].key == 5 && e[0].context == 4 && e[0].info == 6);
    CHECK(e[1].key == 10 && e[1].context == 11 && e[1].info == 9);

    BYTE flags[3] = {0xA1, 0, 0xA2};
    CHECK(SetEvent(ev));
    CHECK(!NtAssociateWaitCompletionPacket(packet, cp, ev, 7, 8, CANCELLED, WIDE, flags + 1));
    CHECK(flags[0] == 0xA1 && flags[1] == 1 && flags[2] == 0xA2);
    DWORD bytes = 0;
    ULONG_PTR key = 0;
    OVERLAPPED *ctx = NULL;
    CHECK(!GetQueuedCompletionStatus(cp, &bytes, &key, &ctx, 0));
    CHECK(GetLastError() == ERROR_OPERATION_ABORTED && bytes == 55 && key == 7 && (ULONG_PTR)ctx == 8);
    CHECK(ZwCancelWaitCompletionPacket(packet, TRUE) == CANCELLED);

    CHECK(!NtSetIoCompletionEx(cp, reserve, 44, 55, CANCELLED, WIDE));
    CHECK(NtSetIoCompletionEx(cp, reserve, 66, 77, 0, 0) == BUSY);
    ULONG_PTR iosb[2] = {0};
    CHECK(!NtRemoveIoCompletion(cp, &key, NULL, iosb, &poll));
    CHECK(key == 44 && (NT)iosb[0] == CANCELLED && iosb[1] == WIDE);
    // Identical Win32 fields must never match a stale, hidden copy of a packet.
    CHECK(!NtSetIoCompletionEx(cp, reserve, 44, 55, 0, WIDE));
    CHECK(GetQueuedCompletionStatus(cp, &bytes, &key, &ctx, 0) && bytes == 55);
    CHECK(PostQueuedCompletionStatus(cp, 55, 44, (OVERLAPPED *)55));
    CHECK(!NtRemoveIoCompletionEx(cp, e, 4, &n, &poll, 0) && n == 1);
    CHECK(e[0].key == 44 && e[0].context == 55 && e[0].status == 0 && e[0].info == 55);

    // Once queued, this record belongs to the reader even after handle close.
    CHECK(!NtAssociateWaitCompletionPacket(packet, cp, ev, 17, 18, 0, WIDE, NULL));
    CHECK(SetEvent(ev) && CloseHandle(packet));
    CHECK(!NtRemoveIoCompletionEx(cp, e, 1, &n, &poll, 0) && n == 1 && e[0].key == 17 && e[0].info == WIDE);
    HANDLE low;
    CHECK(!ZwCreateWaitCompletionPacket(&low, 0, NULL));
    CHECK(NtAssociateWaitCompletionPacket(low, cp, ev, 5, 6, 0, WIDE, NULL) == DENIED);
    CHECK(CloseHandle(low) && CloseHandle(ev) && CloseHandle(reserve) && CloseHandle(cp));
    puts("PASS completion_packets");
    return 0;
}
