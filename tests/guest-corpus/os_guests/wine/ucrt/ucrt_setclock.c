#define TEST_LEGACY 1
/* Translator-only guest. Verify the read-only process token lacks the
 * system-time privilege before exercising any valid date. */
#undef _WIN32_WINNT
#include "check.h"

#define ADV(name)                                                   \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name)
typedef struct {
    int second, minute, hour, day, month, year, weekday, yearday, dst;
} calendar;
_Static_assert(sizeof(calendar) == 36, "Win64 CRT tm");

static int check_provider(HMODULE dll, const char *name) {
    unsigned(__cdecl * set)(calendar *, unsigned) = (void *)GetProcAddress(dll, name);
    int *(__cdecl * status)(void) = (void *)GetProcAddress(dll, "_errno");
    CHECK(set && status);
    int *error = status();
    CHECK(error);
    *error = 7;
    SetLastError(42);
    CHECK(set(NULL, 1) == ERROR_INVALID_PARAMETER);
    CHECK(GetLastError() == 42 && *error == 7);
    unsigned char storage[38];
    memset(storage, 0xab, sizeof(storage));
    calendar *odd = (calendar *)(void *)(storage + 1);
    static const struct {
        unsigned ms;
        DWORD error;
    } cases[] = {
        {1000, ERROR_INVALID_PARAMETER},
        {999, ERROR_PRIVILEGE_NOT_HELD},
        {0x10000 + 999, ERROR_PRIVILEGE_NOT_HELD},
    };
    for (unsigned i = 0; i < sizeof(cases) / sizeof(cases[0]); ++i) {
        calendar value = {120, 61, 35, 28, 1, 124, -1, -1, -1};
        memcpy(odd, &value, sizeof(value));
        SetLastError(42);
        CHECK(set(odd, cases[i].ms) == cases[i].error);
        CHECK(GetLastError() == cases[i].error && *error == 7);
        memcpy(&value, odd, sizeof(value));
        CHECK(value.second == 0 && value.minute == 3 && value.hour == 12);
        CHECK(value.day == 29 && value.month == 1 && value.year == 124);
        CHECK(value.weekday == 4 && value.yearday == 59);
        CHECK(value.dst == 0 || value.dst == 1);
        CHECK(storage[0] == 0xab && storage[37] == 0xab);
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    ADV(OpenProcessToken);
    ADV(GetTokenInformation);
    ADV(LookupPrivilegeValueW);
    HANDLE token = NULL;
    LUID need;
    CHECK(pLookupPrivilegeValueW(NULL, L"SeSystemtimePrivilege", &need));
    CHECK(need.LowPart == 12 && need.HighPart == 0);
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token));
    struct {
        DWORD count;
        LUID_AND_ATTRIBUTES entries[128];
    } privileges;
    DWORD size = 0;
    CHECK(pGetTokenInformation(token, TokenPrivileges, &privileges, sizeof(privileges), &size));
    CHECK(privileges.count <= 128 && size == 4 + 12 * privileges.count);
    for (DWORD i = 0; i < privileges.count; ++i) {
        LUID actual = privileges.entries[i].Luid;
        CHECK(actual.LowPart != need.LowPart || actual.HighPart != need.HighPart);
    }
    CHECK(CloseHandle(token));
    CHECK(FreeLibrary(adv));
    HMODULE dll = LoadLibraryW(L"ucrtbase.dll");
    CHECK(dll);
    CHECK(check_provider(dll, "_setsystime") == 0);
    CHECK(check_provider(dll, "_o__setsystime") == 0);
    CHECK(FreeLibrary(dll));
#ifdef TEST_LEGACY
    const wchar_t *names[] = {L"msvcrt.dll", L"msvcr120.dll"};
    for (unsigned i = 0; i < sizeof(names) / sizeof(*names); ++i) {
        dll = LoadLibraryW(names[i]);
        CHECK(dll && check_provider(dll, "_setsystime") == 0);
        CHECK(FreeLibrary(dll));
    }
#endif
    puts("PASS ucrt_setclock");
    return 0;
}
