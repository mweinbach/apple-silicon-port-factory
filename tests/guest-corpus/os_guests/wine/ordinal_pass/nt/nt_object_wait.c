#undef _WIN32_WINNT
#include "check.h"

typedef LONG (WINAPI *create_timer_t)(HANDLE *, ULONG, void *, ULONG);
typedef LONG (WINAPI *wait32_t)(ULONG, const LONG *, ULONG, BYTE, const LONGLONG *);
typedef LONG (WINAPI *query_t)(HANDLE, ULONG, void *, ULONG, ULONG *);
typedef LONG (WINAPI *close_t)(HANDLE);
typedef LONG (WINAPI *test_alert_t)(void);
typedef LONG (WINAPI *set_timer_t)(HANDLE, const LONGLONG *, void *, void *, BYTE, LONG, BYTE *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    create_timer_t create = (create_timer_t)(void *)GetProcAddress(nt, "NtCreateTimer");
    set_timer_t set = (set_timer_t)(void *)GetProcAddress(nt, "NtSetTimer");
    wait32_t wait32 = (wait32_t)(void *)GetProcAddress(nt, "NtWaitForMultipleObjects32");
    query_t query = (query_t)(void *)GetProcAddress(nt, "NtQueryObject");
    close_t close_nt = (close_t)(void *)GetProcAddress(nt, "NtClose");
    test_alert_t alert = (test_alert_t)(void *)GetProcAddress(nt, "NtTestAlert");
    CHECK(create && set && wait32 && query && close_nt && alert);

    HANDLE timer = (HANDLE)(UINT_PTR)0xcc;
    CHECK((ULONG)create(&timer, 0x1f0003, NULL, 2) == 0xc000000d && (UINT_PTR)timer == 0xcc);
    CHECK(!create(&timer, 0x1f0003, NULL, 0) && timer);
    BYTE buf[58];
    memset(buf, 0xcc, sizeof(buf));
    ULONG size = 0;
    CHECK((ULONG)query(timer, 0, buf + 1, 55, &size) == 0xc0000004 && size == 56);
    CHECK(buf[1] == 0xcc && buf[56] == 0xcc);
    CHECK(!query(timer, 0, buf + 1, 56, &size) && size == 56);
    CHECK(buf[0] == 0xcc && buf[57] == 0xcc);
    LONG slot = (LONG)(LONG_PTR)timer;
    LONGLONG zero = 0, wait = -10000000;
    CHECK((ULONG)wait32(0, &slot, 1, 0, &zero) == 0xc000000d);
    CHECK(wait32(1, &slot, 1, 0, &zero) == 0x102);
    CHECK(!set(timer, &zero, NULL, NULL, FALSE, 0, NULL));
    CHECK(wait32(1, &slot, 1, 0, &wait) == 0);
    CHECK(!alert());
    CHECK(!close_nt(timer));
    CHECK((ULONG)wait32(1, &slot, 1, 0, &zero) == 0xc0000008);
    puts("PASS nt_object_wait");
    return 0;
}
