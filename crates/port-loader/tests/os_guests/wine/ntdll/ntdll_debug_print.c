#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stdarg.h>

typedef LONG(__cdecl *Print)(const char *, ...);
typedef LONG(__cdecl *PrintEx)(ULONG, ULONG, const char *, ...);
typedef LONG(WINAPI *PrintV)(ULONG, ULONG, const char *, va_list);
typedef LONG(WINAPI *PrintVP)(const char *, ULONG, ULONG, const char *, va_list);
typedef struct {
    USHORT len, capacity;
    const WCHAR *ptr;
} CountedText;

static LONG via_list(PrintV print, ULONG level, const char *fmt, ...) {
    va_list va;
    va_start(va, fmt);
    LONG status = print(0, level, fmt, va);
    va_end(va);
    return status;
}

static LONG with_prefix(PrintVP print, const char *prefix, const char *fmt, ...) {
    va_list va;
    va_start(va, fmt);
    LONG status = print(prefix, 0x5a, 0x80000001UL, fmt, va);
    va_end(va);
    return status;
}

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    Print basic = (void *)GetProcAddress(ntdll, "DbgPrint");
    PrintEx extended = (void *)GetProcAddress(ntdll, "DbgPrintEx");
    PrintV vprint = (void *)GetProcAddress(ntdll, "vDbgPrintEx");
    PrintVP vprefix = (void *)GetProcAddress(ntdll, "vDbgPrintExWithPrefix");
    CHECK(basic && extended && vprint && vprefix);

    /* Only local test data, with NTDLL's count directive observing the formatter. */
    int count = -1;
    SetLastError(0x23456789);
    CHECK(!basic("%x%x%x%x%x%x%x%x%x%x%x%x%x%n", 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, &count));
    CHECK(count == 13 && GetLastError() == 0x23456789);
    count = -1;
    CHECK(!extended(0, 1, "filtered%n", &count) && count == -1);
    CHECK(!extended(0, 31, "filtered%n", &count) && count == -1);
    CHECK(!extended(0, 32, "filtered%n", &count) && count == -1);
    CHECK(!extended(0, 0x80000002UL, "filtered%n", &count) && count == -1);
    CHECK(!extended(0, 0x80000001UL, "%04X %s%n", 0xbeef, "ok", &count));
    CHECK(count == 7 && GetLastError() == 0x23456789);

    count = -1;
    CHECK(!via_list(vprint, 3, "hidden%n", &count) && count == -1);
    CHECK(!via_list(vprint, 0, "%I64x%n", 0x100000001ULL, &count) && count == 9);
    CHECK(!with_prefix(vprefix, "[%] ", "%S %u%n", L"test", 42, &count) && count == 7);
    const WCHAR buf[] = {L'o', L'k'};
    CountedText text = {sizeof(buf), sizeof(buf), buf};
    CHECK(!with_prefix(vprefix, "counted ", "%wZ/%u%n", &text, 12, &count) && count == 5);
    CHECK(GetLastError() == 0x23456789);

    char prefix[514];
    memset(prefix, 'p', sizeof(prefix));
    prefix[sizeof(prefix) - 1] = 0;
    count = -1;
    CHECK(!with_prefix(vprefix, prefix, "past-limit%n", &count) && count == -1);
    CHECK((ULONG)extended(0, 0, NULL) == 0xc000000dUL);
    CHECK(GetLastError() == 0x23456789);
    puts("PASS ntdll_debug_print");
    return 0;
}
