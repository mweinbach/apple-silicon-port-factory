#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stdarg.h>

typedef int(__cdecl *PrintA)(char *, const char *, ...);
typedef int(__cdecl *PrintW)(WCHAR *, const WCHAR *, ...);
typedef int(__cdecl *PrintNA)(char *, size_t, const char *, ...);
typedef int(__cdecl *PrintNW)(WCHAR *, size_t, const WCHAR *, ...);
typedef int(__cdecl *PrintCountA)(char *, size_t, size_t, const char *, ...);
typedef int(__cdecl *ScanA)(const char *, const char *, ...);
typedef int(__cdecl *PrintVA)(char *, const char *, va_list);
typedef int(__cdecl *PrintVW)(WCHAR *, const WCHAR *, va_list);
typedef int(__cdecl *SizeVA)(const char *, va_list);
typedef int(__cdecl *SizeVW)(const WCHAR *, va_list);
typedef int(__cdecl *PrintBoundVA)(char *, size_t, const char *, va_list);
typedef int(__cdecl *PrintBoundVW)(WCHAR *, size_t, const WCHAR *, va_list);
typedef int(__cdecl *PrintCountVA)(char *, size_t, size_t, const char *, va_list);
typedef int(__cdecl *PrintCountVW)(WCHAR *, size_t, size_t, const WCHAR *, va_list);

#define LOAD(type, var, name)                       \
    type var = (void *)GetProcAddress(ntdll, name); \
    CHECK(var)
#define TRY_V(expr, expected)        \
    do {                             \
        va_start(va, fmt);           \
        int actual = (expr);         \
        va_end(va);                  \
        CHECK(actual == (expected)); \
    } while (0)

static int narrow(HMODULE ntdll, const char *fmt, ...) {
    va_list va;
    char buf[24];
    LOAD(SizeVA, length, "_vscprintf");
    LOAD(PrintVA, unbounded, "vsprintf");
    LOAD(PrintBoundVA, bounded, "_vsnprintf");
    LOAD(PrintBoundVA, secure, "vsprintf_s");
    LOAD(PrintCountVA, counted, "_vsnprintf_s");
    TRY_V(length(fmt, va), 11);
    TRY_V(unbounded(buf, fmt, va), 11);
    CHECK(!strcmp(buf, "100000002-3"));
    memset(buf, '!', sizeof(buf));
    TRY_V(bounded(buf, 11, fmt, va), 11);
    CHECK(!memcmp(buf, "100000002-3!", 12));
    TRY_V(secure(buf, 11, fmt, va), -1);
    CHECK(buf[0] == 0 && buf[11] == '!');
    TRY_V(counted(buf, 12, 4, fmt, va), -1);
    CHECK(!strcmp(buf, "1000"));
    return 0;
}

static int wide(HMODULE ntdll, const WCHAR *fmt, ...) {
    va_list va;
    WCHAR buf[24];
    LOAD(SizeVW, length, "_vscwprintf");
    LOAD(PrintVW, unbounded, "_vswprintf");
    LOAD(PrintBoundVW, bounded, "_vsnwprintf");
    LOAD(PrintBoundVW, secure, "vswprintf_s");
    LOAD(PrintCountVW, counted, "_vsnwprintf_s");
    TRY_V(length(fmt, va), 6);
    TRY_V(unbounded(buf, fmt, va), 6);
    CHECK(!wcscmp(buf, L"ok:abc"));
    buf[6] = L'!';
    TRY_V(bounded(buf, 6, fmt, va), 6);
    CHECK(buf[6] == L'!');
    TRY_V(secure(buf, 6, fmt, va), -1);
    CHECK(buf[0] == 0 && buf[6] == L'!');
    TRY_V(counted(buf, 8, 4, fmt, va), -1);
    CHECK(!wcscmp(buf, L"ok:a"));
    return 0;
}

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    CHECK(narrow(ntdll, "%I64x-%d", 0x100000002ULL, 3) == 0);
    CHECK(wide(ntdll, L"%s:%S", L"ok", "abc") == 0);

    LOAD(PrintA, unbounded, "sprintf");
    LOAD(PrintW, unbounded_w, "swprintf");
    LOAD(PrintW, unbounded_alias, "_swprintf");
    LOAD(PrintNA, bounded, "_snprintf");
    LOAD(PrintNW, bounded_w, "_snwprintf");
    LOAD(PrintNA, secure, "sprintf_s");
    LOAD(PrintNW, secure_w, "swprintf_s");
    LOAD(PrintCountA, counted, "_snprintf_s");
    LOAD(ScanA, scan, "sscanf");
    char buf[48];
    WCHAR wbuf[48];
    int count = -1;
    CHECK(unbounded(buf, "%hd %hx%n", 987654, 0x123456, &count) == 9);
    CHECK(count == 9 && !strcmp(buf, "4614 3456"));
    CHECK(bounded(NULL, 0, "abc") == 3);
    CHECK(bounded(buf, 32, "%x%x%x%x%x%x%x%x%x%x%x%x%x", 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12) == 13);
    CHECK(!strcmp(buf, "0123456789abc"));
    CHECK(counted(buf, sizeof(buf), 4, "%s", "hello") == -1);
    CHECK(!strcmp(buf, "hell"));
    CHECK(secure(buf, 4, "%s", "test") == -1 && buf[0] == 0);
    CHECK(unbounded_w(wbuf, L"%S:%d", "a", 2) == 3 && !wcscmp(wbuf, L"a:2"));
    CHECK(unbounded_alias(wbuf, L"%s", L"word") == 4 && !wcscmp(wbuf, L"word"));
    CHECK(bounded_w(wbuf, 3, L"test") == -1 && wbuf[3] == L'd');
    CHECK(secure_w(wbuf, 5, L"%u", 1234) == 4 && !wcscmp(wbuf, L"1234"));
    long long value = -1;
    int octal = 0;
    CHECK(scan("077 0xff abc!", "%i %I64x %3[z-a]%n!", &octal, &value, buf, &count) == 3);
    CHECK(octal == 63 && value == 255 && !strcmp(buf, "abc") && count == 12);
    double d = 17;
    CHECK(scan("12", "%lf", &d) == 0 && d == 17);
    puts("PASS crt_format");
    return 0;
}
