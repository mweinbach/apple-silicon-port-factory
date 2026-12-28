// Keyed event synchronization within this one translated process.
#undef _WIN32_WINNT
#include "check.h"
typedef LONG(WINAPI *keyed_call)(HANDLE, const void *, BYTE, const LONGLONG *);
typedef struct {
    USHORT len, max;
    WCHAR *buf;
} counted;
typedef struct {
    ULONG size;
    HANDLE root;
    counted *name;
    ULONG flags;
    void *security, *qos;
} attrs;
typedef struct {
    HANDLE handle;
    keyed_call wait, release;
    ULONG rounds;
} paired;
_Static_assert(sizeof(attrs) == 48, "Win64 object attributes");
#define GET(name, ret, ...)                                                \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(nt, #name); \
    CHECK(p##name)
#define TIMEOUT_STATUS 0x102
#define DENIED ((LONG)0xc0000022)
#define WRONG_TYPE ((LONG)0xc0000024)
#define BAD_KEY ((LONG)0xc00000ef)
#define MISSING ((LONG)0xc0000034)
#define UNSUPPORTED ((LONG)0xc00000bb)
#define INVALID ((LONG)0xc000000d)
#define NOACCESS ((LONG)0xc0000005)
#define INVALID_H ((LONG)0xc0000008)

static DWORD run(paired *p, ULONG side) {
    LONGLONG timeout = -50000000;
    for (ULONG i = 0; i < p->rounds; i++) {
        keyed_call call = (i + side) & 1 ? p->wait : p->release;
        const void *key = (const void *)((ULONG_PTR)i * 2);
        LONG status = call(p->handle, key, 0, &timeout);
        if (status)
            return (DWORD)status;
    }
    return 0;
}
static DWORD WINAPI worker(void *arg) {
    return run(arg, 1);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    GET(NtCreateKeyedEvent, LONG, HANDLE *, ULONG, const attrs *, ULONG);
    GET(NtOpenKeyedEvent, LONG, HANDLE *, ULONG, const attrs *);
    GET(NtReleaseKeyedEvent, LONG, HANDLE, const void *, BYTE, const LONGLONG *);
    GET(NtWaitForKeyedEvent, LONG, HANDLE, const void *, BYTE, const LONGLONG *);
    GET(NtWaitForMultipleObjects, LONG, ULONG, const HANDLE *, ULONG, BYTE, const LONGLONG *);
    GET(NtCompareObjects, LONG, HANDLE, HANDLE);
    GET(NtDuplicateObject, LONG, HANDLE, HANDLE, HANDLE, HANDLE *, ULONG, ULONG, ULONG);
    GET(NtPulseEvent, LONG, HANDLE, LONG *);
    WCHAR path[] = L"\\BaseNamedObjects\\GuestKeyedFixture";
    counted name = {sizeof(path) - 2, sizeof(path), path};
    attrs a = {sizeof(a), NULL, &name, 2, NULL, NULL};
    BYTE output[10];
    memset(output, 0xa5, sizeof(output));
    CHECK(!pNtCreateKeyedEvent((HANDLE *)(output + 1), 0x1f0003, &a, 0));
    HANDLE first;
    memcpy(&first, output + 1, 8);
    DWORD flags;
    CHECK(first && output[0] == 0xa5 && output[9] == 0xa5);
    CHECK(GetHandleInformation(first, &flags) && flags == HANDLE_FLAG_INHERIT);
    HANDLE second = NULL;
    CHECK(!pNtOpenKeyedEvent(&second, 0xf0003, &a));
    CHECK(!pNtCompareObjects(first, second));
    CHECK(WaitForSingleObject(first, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(second, 0) == WAIT_FAILED && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pNtPulseEvent(first, NULL) == WRONG_TYPE);
    LONGLONG zero = 0;
    CHECK(pNtWaitForKeyedEvent(second, NULL, 0, &zero) == TIMEOUT_STATUS);
    CHECK(pNtReleaseKeyedEvent(second, NULL, 0, &zero) == TIMEOUT_STATUS);
    CHECK(pNtReleaseKeyedEvent(second, NULL, 1, &zero) == UNSUPPORTED);
    CHECK(pNtWaitForKeyedEvent(second, NULL, 0, (const LONGLONG *)1) == NOACCESS);
    CHECK(pNtWaitForKeyedEvent((HANDLE)0xfeed, (void *)9, 0, &zero) == BAD_KEY);
    CHECK(pNtReleaseKeyedEvent((HANDLE)0xfeed, (void *)8, 0, &zero) == INVALID_H);
    HANDLE proc = GetCurrentProcess(), read = NULL, reduced = NULL, denied = NULL;
    CHECK(DuplicateHandle(proc, first, proc, &read, GENERIC_READ, FALSE, 0));
    CHECK(!pNtCompareObjects(read, second));
    CHECK(pNtReleaseKeyedEvent(read, NULL, 0, &zero) == DENIED);
    CHECK(pNtWaitForKeyedEvent(read, NULL, 0, &zero) == TIMEOUT_STATUS);
    CHECK(pNtDuplicateObject(proc, read, proc, &denied, 2, 0, 0) == DENIED && !denied);
    CHECK(!pNtDuplicateObject(proc, first, proc, &reduced, SYNCHRONIZE, 0, 0));
    HANDLE both[] = {first, reduced};
    CHECK(pNtWaitForMultipleObjects(2, both, 0, 0, &zero) == INVALID);
    CHECK(!pNtWaitForMultipleObjects(2, both, 1, 0, &zero));
    CHECK(pNtWaitForMultipleObjects(2, both, 1, 0, (const LONGLONG *)1) == NOACCESS);

    for (ULONG use_default = 0; use_default <= 1; use_default++) {
        paired child = {use_default ? NULL : second, pNtWaitForKeyedEvent, pNtReleaseKeyedEvent, 128};
        paired main_side = child;
        main_side.handle = use_default ? NULL : first;
        HANDLE th = CreateThread(NULL, 0, worker, &child, 0, NULL);
        CHECK(th && !run(&main_side, 0));
        CHECK(WaitForSingleObject(th, 10000) == WAIT_OBJECT_0);
        DWORD result = 1;
        CHECK(GetExitCodeThread(th, &result) && !result);
        CHECK(CloseHandle(th));
    }
    CHECK(CloseHandle(second) && CloseHandle(first) && CloseHandle(read) && CloseHandle(reduced));
    CHECK(pNtOpenKeyedEvent(&second, 0xf0003, &a) == MISSING && !second);
    HANDLE e = CreateEventW(NULL, TRUE, FALSE, L"GuestKeyedFixture");
    CHECK(e);
    CHECK(pNtOpenKeyedEvent(&second, 0xf0003, &a) == WRONG_TYPE);
    CHECK(pNtWaitForKeyedEvent(e, NULL, 0, &zero) == WRONG_TYPE);
    CHECK(CloseHandle(e));
    puts("PASS ntdll_keyed");
    return 0;
}
