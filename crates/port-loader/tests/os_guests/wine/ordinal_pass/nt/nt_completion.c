#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    ULONG_PTR key, argument;
    union { LONG status; void *ptr; };
    ULONG_PTR count;
} packet;
typedef LONG (WINAPI *create_t)(HANDLE *, ULONG, const void *, ULONG);
typedef LONG (WINAPI *reserve_t)(HANDLE *, const void *, ULONG);
typedef LONG (WINAPI *post_t)(HANDLE, HANDLE, ULONG_PTR, ULONG_PTR, LONG, ULONG_PTR);
typedef LONG (WINAPI *take_t)(HANDLE, packet *, ULONG, ULONG *, const LONGLONG *, BYTE);
typedef void (WINAPI *callback_t)(ULONG_PTR, ULONG_PTR, ULONG_PTR);
typedef LONG (WINAPI *queue_t)(HANDLE, callback_t, ULONG_PTR, ULONG_PTR, ULONG_PTR);
typedef LONG (WINAPI *delay_t)(BYTE, const LONGLONG *);
typedef LONG (WINAPI *single_t)(HANDLE);
typedef LONG (WINAPI *many_t)(const HANDLE *, ULONG, const void *, const void *);
typedef LONG (WINAPI *wait_t)(void *, const LONGLONG *);
#define GET(type, fn) type fn = (type)(void *)GetProcAddress(nt, #fn); CHECK(fn)

static volatile ULONG_PTR seen[4];
static void WINAPI delivery(ULONG_PTR a, ULONG_PTR b, ULONG_PTR c) {
    seen[0]++;
    seen[1] = a;
    seen[2] = b;
    seen[3] = c;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    GET(create_t, NtCreateIoCompletion);
    GET(reserve_t, NtAllocateReserveObject);
    GET(post_t, NtSetIoCompletionEx);
    GET(take_t, NtRemoveIoCompletionEx);
    GET(queue_t, NtQueueApcThread);
    GET(delay_t, NtDelayExecution);
    GET(single_t, NtAlertThreadByThreadId);
    GET(many_t, NtAlertMultipleThreadByThreadId);
    GET(wait_t, NtWaitForAlertByThreadId);
    GET(single_t, NtClose);

    const ULONG_PTR key = 0x1234567800000001ULL, arg = 0x2345000000000002ULL;
    const ULONG_PTR bytes = 0xfedcba9876543210ULL;
    LONGLONG zero = 0;
    HANDLE port = NULL, reserve = NULL;
    CHECK(NtCreateIoCompletion(&port, 0x1f0003, NULL, 0) == 0);
    CHECK(NtAllocateReserveObject(&reserve, NULL, 1) == 0);
    CHECK(NtSetIoCompletionEx(port, reserve, key, arg, -37, bytes) == 0);
    packet packets[2] = {0};
    ULONG count = 99;
    CHECK(NtRemoveIoCompletionEx(port, packets, 2, &count, &zero, 0) == 0);
    CHECK(count == 1 && packets[0].key == key && packets[0].argument == arg);
    CHECK(packets[0].status == -37 && packets[0].count == bytes);
    count = 99;
    CHECK(NtRemoveIoCompletionEx(port, packets, 2, &count, &zero, 0) == 0x102);
    CHECK(count == 1 && packets[0].count == bytes);

    CHECK(NtQueueApcThread(GetCurrentThread(), delivery, key, arg, bytes) == 0);
    CHECK(NtDelayExecution(0, &zero) == 0 && seen[0] == 0);
    CHECK(NtDelayExecution(1, &zero) == 0xc0);
    CHECK(seen[0] == 1 && seen[1] == key && seen[2] == arg && seen[3] == bytes);
    CHECK(NtDelayExecution(1, &zero) == 0);

    HANDLE ids[2] = { (HANDLE)(ULONG_PTR)GetCurrentThreadId(), NULL };
    CHECK(NtAlertMultipleThreadByThreadId(ids, 2, NULL, NULL) == (LONG)0xc000000b);
    CHECK(NtWaitForAlertByThreadId(ids, &zero) == 0x102);
    ids[1] = ids[0];
    CHECK(NtAlertThreadByThreadId(ids[0]) == 0);
    CHECK(NtAlertMultipleThreadByThreadId(ids, 2, NULL, NULL) == 0);
    CHECK(NtWaitForAlertByThreadId(ids, &zero) == 0x101);
    CHECK(NtWaitForAlertByThreadId(ids, &zero) == 0x102);
    CHECK(NtClose(reserve) == 0 && NtClose(port) == 0);
    puts("PASS nt_completion");
    return 0;
}
