// Exercise accelerated and translated-only user-mode NT entry points from
// a normal application. No inline service numbers or private DLL offsets.
#include "check.h"

typedef LONG(NTAPI *nt_wait)(HANDLE, BOOLEAN, const LARGE_INTEGER *);
typedef LONG(NTAPI *nt_time)(LARGE_INTEGER *);
typedef LONG(NTAPI *nt_locale)(BOOLEAN, LCID *);

int main(void) {
    HMODULE module = GetModuleHandleW(L"ntdll.dll");
    CHECK(module);
    nt_wait wait = (nt_wait)GetProcAddress(module, "NtWaitForSingleObject");
    nt_wait zw_wait = (nt_wait)GetProcAddress(module, "ZwWaitForSingleObject");
    nt_time query = (nt_time)GetProcAddress(module, "ZwQuerySystemTime");
    CHECK(wait && zw_wait && query);
    LARGE_INTEGER poll = {0}, ticks;
    HANDLE event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(event && wait(event, FALSE, &poll) == WAIT_TIMEOUT);
    CHECK(SetEvent(event) && zw_wait(event, FALSE, &poll) == 0);
    void *unreadable = VirtualAlloc(NULL, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(unreadable);
    CHECK((DWORD)wait(event, FALSE, unreadable) == 0xc0000005u);
    CHECK(VirtualFree(unreadable, 0, MEM_RELEASE));
    CHECK(CloseHandle(event));
    CHECK((DWORD)zw_wait(event, FALSE, &poll) == 0xc0000008u);
    FILETIME clock;
    GetSystemTimeAsFileTime(&clock);
    ULARGE_INTEGER before = {.LowPart = clock.dwLowDateTime, .HighPart = clock.dwHighDateTime};
    CHECK(query(&ticks) == 0 && (ULONGLONG)ticks.QuadPart >= before.QuadPart);
    GetSystemTimeAsFileTime(&clock);
    ULARGE_INTEGER after = {.LowPart = clock.dwLowDateTime, .HighPart = clock.dwHighDateTime};
    CHECK((ULONGLONG)ticks.QuadPart <= after.QuadPart);

    // This currently goes through the guest dispatcher. An unavailable
    // operation must report the error and leave the caller's output intact.
    nt_locale locale = (nt_locale)GetProcAddress(module, "NtQueryDefaultLocale");
    nt_locale zw_locale = (nt_locale)GetProcAddress(module, "ZwQueryDefaultLocale");
    CHECK(locale && zw_locale);
    LCID id = 0xdeadbeef;
    DWORD status = (DWORD)locale(TRUE, &id);
    CHECK((DWORD)zw_locale(TRUE, &id) == status);
    CHECK((status == 0xc0000002u && id == 0xdeadbeef) || (status == 0 && id == GetUserDefaultLCID()));
    puts("PASS native_services");
    return 0;
}
