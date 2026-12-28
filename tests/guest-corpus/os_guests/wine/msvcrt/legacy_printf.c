#define LEGACY_INT_MAX_FIELDS 1
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stdarg.h>
#include <errno.h>

// Earlier translator snapshots expand all padding. Use the INT_MAX case
// only with the bounded-output formatter, as in the Rust regression tests.
#ifdef LEGACY_INT_MAX_FIELDS
#define TEST_FIELD INT32_MAX
#else
#define TEST_FIELD 32768
#endif

typedef int *(__cdecl *ErrnoPtr)(void);
typedef void(__cdecl *ParamHandler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef ParamHandler(__cdecl *SetHandler)(ParamHandler);
typedef int(__cdecl *Plain)(char *, size_t, const char *, ...);
typedef int(__cdecl *WriteList)(char *, size_t, size_t, const char *, va_list);
typedef int(__cdecl *CountList)(const char *, va_list);
typedef int(__cdecl *WriteLocale)(char *, size_t, size_t, const char *, void *, ...);
typedef int(__cdecl *WriteIndexed)(char *, size_t, const char *, void *, ...);
typedef int(__cdecl *WriteWide)(wchar_t *, size_t, size_t, const wchar_t *, ...);
typedef int(__cdecl *WriteC)(wchar_t *, size_t, const wchar_t *, ...);
typedef int(__cdecl *Count)(const char *, ...);
typedef int(__cdecl *IndexedCount)(const char *, void *, ...);

static int measure(CountList count, const char *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int ret = count(fmt, args);
    va_end(args);
    return ret;
}

static int write_list(WriteList write, char *out, size_t size, size_t limit, const char *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int ret = write(out, size, limit, fmt, args);
    va_end(args);
    return ret;
}

static volatile int handler_calls;
static void __cdecl invalid(const wchar_t *expr, const wchar_t *function, const wchar_t *file, unsigned line,
                            uintptr_t reserved) {
    (void)expr;
    (void)function;
    (void)file;
    (void)line;
    (void)reserved;
    ++handler_calls;
}

static int exercise(HMODULE crt, int is120) {
    CHECK(crt);
    WriteList write = (WriteList)GetProcAddress(crt, "_vsnprintf_s");
    CountList count = (CountList)GetProcAddress(crt, "_vscprintf");
    WriteLocale format = (WriteLocale)GetProcAddress(crt, "_snprintf_s_l");
    WriteIndexed positional = (WriteIndexed)GetProcAddress(crt, "_sprintf_p_l");
    WriteWide wide = (WriteWide)GetProcAddress(crt, "_snwprintf_s");
    WriteC terminated = (WriteC)GetProcAddress(crt, "_swprintf_c");
    Count direct = (Count)GetProcAddress(crt, "_scprintf");
    IndexedCount indexed = (IndexedCount)GetProcAddress(crt, "_scprintf_p_l");
    CHECK(indexed && write && count && format && positional && wide && terminated && direct);

    char buf[48];
    wchar_t wbuf[16];
    // Five fixed slots and ten arguments push the final integers beyond slot 12.
    const char expected[] = "4294967297|1.25|3|4|5|6|7|8|9";
    CHECK(format(buf, sizeof(buf), (size_t)-1, "%I64u|%.*f|%d|%d|%d|%d|%d|%d|%d", NULL, 4294967297ULL, 2,
                 1.25, 3, 4, 5, 6, 7, 8, 9) == sizeof(expected) - 1);
    CHECK(!strcmp(buf, expected));
    CHECK(measure(count, "%I64u/%s", 4294967297ULL, "Cat") == 14);
    // The double is in a variadic register slot for this call.
    CHECK(direct("%.*f/%s", 2, 1.25, "test") == 9);

    memset(buf, 'X', sizeof(buf));
    CHECK(write_list(write, buf + 1, 4, (size_t)-1, "%s", "abcdef") == -1);
    CHECK(!memcmp(buf, "Xabc\0X", 6));
    CHECK(write_list(write, buf, sizeof(buf), 2, "%s", "abcd") == -1);
    CHECK(!strcmp(buf, "ab"));
    CHECK(positional(buf, sizeof(buf), "%2$*3$s:%1$u", NULL, 7u, "ab", 4) == 6);
    CHECK(!strcmp(buf, "  ab:7"));
    CHECK(wide(wbuf, 6, (size_t)-1, L"%s/%S", L"OK", "hi") == 5);
    CHECK(!wcscmp(wbuf, L"OK/hi"));
    CHECK(terminated(wbuf, 10, L"%s %d", L"number", 123) == -1);
    CHECK(!wcscmp(wbuf, L"number 12"));
    Plain plain = (Plain)GetProcAddress(crt, "_snprintf");
    ErrnoPtr get_error = (ErrnoPtr)GetProcAddress(crt, "_errno");
    CHECK(plain && get_error);
    // Huge dynamic fields retain only the destination prefix.
    CHECK(measure(count, "%*u", TEST_FIELD, 42u) == TEST_FIELD);
    CHECK(indexed("%2$*1$u", NULL, TEST_FIELD, 42u) == TEST_FIELD);
    CHECK(measure(count, "%.*u", TEST_FIELD, 42u) == TEST_FIELD);
    memset(buf, 'X', 6);
    CHECK(plain(buf + 1, 4, "%.*u", TEST_FIELD, 42u) == -1);
    CHECK(!memcmp(buf, "X0000X", 6));
    CHECK(write_list(write, buf + 1, 8, 3, "%-*u", TEST_FIELD, 42u) == -1);
    CHECK(!memcmp(buf, "X42 \0X", 6));
    CHECK(wide(wbuf, 4, (size_t)-1, L"%*u", TEST_FIELD, 42u) == -1);
    CHECK(!wcscmp(wbuf, L"   "));
    CHECK(measure(count, "%.*f", TEST_FIELD - 2, 1.5) == TEST_FIELD);
    CHECK(write_list(write, buf, 7, (size_t)-1, "%.*f", TEST_FIELD - 2, 1.5) == -1);
    CHECK(!strcmp(buf, "1.5000"));
    uint64_t infinity_bits = UINT64_C(0x7ff0000000000000);
    double infinity;
    memcpy(&infinity, &infinity_bits, sizeof(infinity));
    CHECK(measure(count, "%.*f", TEST_FIELD - 2, infinity) == TEST_FIELD);
    CHECK(write_list(write, buf, 7, (size_t)-1, "%.*f", TEST_FIELD - 2, infinity) == -1);
    CHECK(!strcmp(buf, "1.#INF"));
    CHECK(plain(buf, sizeof(buf), "%hhx/%zx", 0x12345, (size_t)0x10000000bULL) > 0);
    CHECK(!strcmp(buf, is120 ? "2345/zx" : "2345/10000000b"));

    // An unversioned CRT returns nonfatally without a handler.
    // MSVCR120 invokes this guest callback once on invalid buffer size.
    SetHandler install = NULL;
    ParamHandler old = NULL;
    handler_calls = 0;
    if (is120) {
        install = (SetHandler)GetProcAddress(crt, "_set_invalid_parameter_handler");
        CHECK(install);
        old = install(invalid);
    }
    int *error = get_error();
    int saved = *error;
    *error = 0;
    memset(buf, 'X', 6);
    int result = write_list(write, buf + 1, 4, 4, "%s", "abcd");
    int reported = *error;
    *error = saved;
    if (install)
        CHECK(install(old) == invalid);
    CHECK(result == -1 && reported == ERANGE);
    CHECK(buf[0] == 'X' && buf[1] == 0 && buf[5] == 'X');
    CHECK(handler_calls == is120);

    CHECK(FreeLibrary(crt));
    return 0;
}

static int decorated_and_console(void) {
    typedef int(__cdecl * LegacyWide)(wchar_t *, unsigned, const wchar_t *, ...);
    typedef int(__cdecl * ConsoleWide)(const wchar_t *, ...);
    HMODULE m = LoadLibraryA("msvcr120.dll");
    HMODULE c = LoadLibraryA("crtdll.dll");
    CHECK(m && c);
    LegacyWide print1 = (LegacyWide)GetProcAddress(m, "?swprintf@@YAHPAGIPBGZZ");
    LegacyWide print2 = (LegacyWide)GetProcAddress(m, "?swprintf@@YAHPA_WIPB_WZZ");
    Count con = (Count)GetProcAddress(c, "_cprintf");
    ConsoleWide wcon = (ConsoleWide)GetProcAddress(m, "_cwprintf_p");
    CHECK(print1 && print2 && con && wcon);
    wchar_t out[10] = L"XXXXXXXXX";
    CHECK(print1(out, 3, L"AB%uC", 123u) == -1);
    CHECK(!memcmp(out, L"AB1X", sizeof(wchar_t) * 4));
    CHECK(print2(out, 4, L"%s", L"abcd") == 4);
    CHECK(!memcmp(out, L"abcdX", sizeof(wchar_t) * 5));

    // Capture only this guest's Win32 console output.
    HANDLE rd, wr, saved = GetStdHandle(STD_OUTPUT_HANDLE);
    CHECK(CreatePipe(&rd, &wr, NULL, 0));
    CHECK(SetStdHandle(STD_OUTPUT_HANDLE, wr));
    int n = con("%s:%d", "C", 5);
    int k = wcon(L"|%2$s:%1$d", 7, L"OK");
    CHECK(SetStdHandle(STD_OUTPUT_HANDLE, saved));
    CHECK(CloseHandle(wr));
    CHECK(n == 3 && k == 5);
    char bytes[8];
    for (DWORD pos = 0; pos < sizeof(bytes);) {
        DWORD received = 0;
        CHECK(ReadFile(rd, bytes + pos, (DWORD)sizeof(bytes) - pos, &received, NULL) && received);
        pos += received;
    }
    CHECK(CloseHandle(rd));
    CHECK(!memcmp(bytes, "C:5|OK:7", sizeof(bytes)));
    CHECK(FreeLibrary(c));
    CHECK(FreeLibrary(m));
    return 0;
}

int main(void) {
    CHECK(!exercise(LoadLibraryA("msvcrt.dll"), 0));
    CHECK(!exercise(LoadLibraryA("msvcr120.dll"), 1));
    CHECK(!decorated_and_console());
    puts("PASS legacy_printf");
    return 0;
}
