#undef _WIN32_WINNT
#include "check.h"
#include <time.h>
#include <stddef.h>

_Static_assert(sizeof(STARTUPINFOW) == 104, "Win64 STARTUPINFOW");
_Static_assert(offsetof(STARTUPINFOW, dwFlags) == 60, "Win64 dwFlags");
_Static_assert(offsetof(STARTUPINFOW, wShowWindow) == 64, "Win64 wShowWindow");

typedef unsigned(__cdecl *ClockFn)(struct tm *);
typedef int(__cdecl *ShowFn)(void);
typedef int(__cdecl *FormatFn)(LPCWSTR, DWORD, const SYSTEMTIME *, LPCWSTR, LPWSTR, int);
typedef BOOL(__cdecl *EnumFn)(LOCALE_ENUMPROCEX, DWORD, LPARAM);
typedef int(__cdecl *MapFn)(LPCWSTR, DWORD, LPCWSTR, int, LPWSTR, int);
typedef int(__cdecl *CompareFn)(LPCWSTR, DWORD, LPCWSTR, int, LPCWSTR, int);

static LPARAM seen_param;
static DWORD seen_flags;
static unsigned visits;
static MapFn nested_map;
static BOOL nested_ok;
static BOOL CALLBACK visit(LPWSTR tag, DWORD flags, LPARAM param) {
    ++visits;
    seen_param = param;
    if (tag)
        seen_flags = flags;
    unsigned char raw[8] = {0xcd, 0, 0, 0, 0, 0, 0, 0xcd};
    nested_ok = tag && nested_map(tag, LCMAP_UPPERCASE, L"aB", -1, (WCHAR *)(void *)(raw + 1), 3) == 3 &&
                !memcmp(raw + 1, L"AB", 6) && raw[0] == 0xcd && raw[7] == 0xcd;
    return FALSE;
}

int main(void) {
    const wchar_t *dlls[] = {L"ucrtbase.dll", L"msvcr120.dll", L"msvcrt.dll", L"crtdll.dll"};
    for (int i = 0; i < 4; ++i) {
        HMODULE dll = LoadLibraryW(dlls[i]);
        CHECK(dll);
        ClockFn clock_fn = (void *)GetProcAddress(dll, "_getsystime");
        CHECK(clock_fn && sizeof(struct tm) == 36);
        unsigned char raw[38];
        struct tm tm;
        memset(raw, 0xcd, sizeof(raw));
        CHECK(clock_fn((struct tm *)(void *)(raw + 1)) < 1000);
        memcpy(&tm, raw + 1, sizeof(tm));
        CHECK(tm.tm_hour >= 0 && tm.tm_hour < 24 && tm.tm_min >= 0 && tm.tm_min < 60);
        CHECK(tm.tm_yday >= 0 && tm.tm_yday <= 365 && tm.tm_wday >= 0 && tm.tm_wday <= 6);
        CHECK(raw[0] == 0xcd && raw[37] == 0xcd);
        CHECK(FreeLibrary(dll));
    }
    HMODULE crt = LoadLibraryW(L"msvcr120.dll");
    CHECK(crt);
    ShowFn show = (void *)GetProcAddress(crt, "__crtGetShowWindowMode");
    STARTUPINFOW si;
    GetStartupInfoW(&si);
    CHECK(show && show() == ((si.dwFlags & STARTF_USESHOWWINDOW) ? si.wShowWindow : SW_SHOWDEFAULT));
    CHECK(GetProcAddress(crt, "__crtTerminateProcess"));
    CHECK(GetProcAddress(crt, "__crtUnhandledException"));
    FormatFn date = (void *)GetProcAddress(crt, "__crtGetDateFormatEx");
    FormatFn time_of_day = (void *)GetProcAddress(crt, "__crtGetTimeFormatEx");
    MapFn map = (void *)GetProcAddress(crt, "__crtLCMapStringEx");
    CompareFn cmp = (void *)GetProcAddress(crt, "__crtCompareStringEx");
    EnumFn locales = (void *)GetProcAddress(crt, "__crtEnumSystemLocalesEx");
    CHECK(date && time_of_day && map && cmp && locales);
    SYSTEMTIME st = {2000, 2, 0, 29, 16, 27, 43, 0};
    WCHAR out[16];
    CHECK(date(L"en-US", 0, &st, L"yyyy-MM-dd", NULL, 0) == 11);
    CHECK(date(L"en-US", 0, &st, L"yyyy-MM-dd", out, 10) == 0 && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(date(L"en-US", 0, &st, L"yyyy-MM-dd", out, 11) == 11 && !wcscmp(out, L"2000-02-29"));
    CHECK(time_of_day(L"en-US", 0, &st, L"HH:mm:ss", out, 9) == 9 && !wcscmp(out, L"16:27:43"));
    CHECK(map(L"en-US", LCMAP_UPPERCASE, L"aB", -1, out, 3) == 3 && !wcscmp(out, L"AB"));
    CHECK(cmp(L"en-US", NORM_IGNORECASE, L"Ab", -1, out, -1) == CSTR_EQUAL);
    const LPARAM cookie = (LPARAM)0x12345678abcdef01ULL;
    nested_map = map;
    CHECK(locales(visit, LOCALE_SPECIFICDATA, cookie));
    CHECK(visits == 1 && seen_param == cookie && (seen_flags & LOCALE_SPECIFICDATA) && nested_ok);
    CHECK(FreeLibrary(crt));
    puts("PASS legacy_systime");
    return 0;
}
