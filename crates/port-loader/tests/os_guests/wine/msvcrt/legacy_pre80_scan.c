// The old aliases select Win64 legacy scanners. Verify that UCRT-only
// lookup names remain isolated even when the wrappers exist on this host.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stdarg.h>
#define GET(type, dll, name) ((type)(void *)GetProcAddress(dll, name))

typedef int(__cdecl *ReadA)(const char *, const char *, ...);
typedef int(__cdecl *ReadW)(const wchar_t *, const wchar_t *, ...);
typedef int(__cdecl *CountA)(const char *, size_t, const char *, ...);
typedef int(__cdecl *CountW)(const wchar_t *, size_t, const wchar_t *, ...);
typedef int(__cdecl *Common)(uint64_t, const char *, size_t, const char *, void *, va_list);
typedef void(__cdecl *Purecall)(void);
typedef Purecall(__cdecl *SetPurecall)(Purecall);

static volatile unsigned pure_calls;
static void __cdecl on_purecall(void) {
    ++pure_calls;
}

static const char *const ucrt_only[] = {"_o___conio_common_vcscanf",
                                        "_o___conio_common_vcwscanf",
                                        "_o___stdio_common_vsscanf",
                                        "_o___stdio_common_vswscanf",
                                        "_o__Gettnames",
                                        "_o__Strftime",
                                        "_o__Wcsftime",
                                        "__conio_common_vcscanf",
                                        "__conio_common_vcwscanf"};
static int scan_common(Common read, const char *src, const char *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int result = read(0, src, SIZE_MAX, fmt, NULL, args);
    va_end(args);
    return result;
}
static int ucrt_positive_controls(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    for (unsigned i = 0; i < sizeof(ucrt_only) / sizeof(*ucrt_only); ++i)
        CHECK(GetProcAddress(crt, ucrt_only[i]));
    Common read = GET(Common, crt, "_o___stdio_common_vsscanf");
    void *ptr = NULL;
    int used = -1;
    CHECK(read && scan_common(read, "0x7f", "%p%n", &ptr, &used) == 1);
    CHECK((uintptr_t)ptr == 0x7f && used == 4);
    CHECK(FreeLibrary(crt));
    return 0;
}
static int verify(const wchar_t *dll, unsigned version) {
    HMODULE crt = LoadLibraryW(dll);
    CHECK(crt);
    ReadA read = GET(ReadA, crt, "sscanf");
    ReadW wide = GET(ReadW, crt, "swscanf");
    CHECK(read && wide);
    uint8_t out[25];
    memset(out, 0xcc, sizeof(out));
    static const char text[] = "00001234567ABCDE -4294967313 %";
    CHECK(read(text, "%p %I64d %%%n", out + 1, out + 11, out + 20) == 2);
    uintptr_t pointer;
    int64_t signed_value;
    int used;
    memcpy(&pointer, out + 1, sizeof(pointer));
    memcpy(&signed_value, out + 11, sizeof(signed_value));
    memcpy(&used, out + 20, sizeof(used));
    CHECK(pointer == UINT64_C(0x1234567ABCDE) && signed_value == -INT64_C(4294967313));
    CHECK(used == (int)sizeof(text) - 1);
    CHECK(out[0] == 0xcc && out[9] == 0xcc && out[10] == 0xcc && out[19] == 0xcc && out[24] == 0xcc);

    // Distinguish old-format behavior from the UCRT positive control.
    void *ptr = (void *)(uintptr_t)1;
    used = -1;
    CHECK(read("0x7f", "%p%n", &ptr, &used) == 1 && !ptr && used == 1);
    uint32_t hh = UINT32_C(0xdeadbeef);
    CHECK(read("24910", "%hhd", &hh) == 1 && hh == 24910);
    memset(out, 0xcc, sizeof(out));
    CHECK(wide(L"\x03a9!", L"%2c%n", out + 1, &used) == 1 && used == 2);
    CHECK(out[0] == 0xcc && out[1] == 0xa9 && out[2] == 3 && out[3] == '!' && !out[4] && out[5] == 0xcc);

    if (version == 70 || version == 71) {
        CountA count = GET(CountA, crt, "_snscanf");
        CountW count_wide = GET(CountW, crt, "_snwscanf");
        static const char narrow[4] = {'1', '2', '3', '4'};
        static const wchar_t units[2] = {0x03a9, 0x03b2};
        wchar_t ch = 0;
        int n = 0;
        CHECK(count && count_wide);
        CHECK(count(narrow, 3, "%d%n", &n, &used) == 1 && n == 123 && used == 3);
        CHECK(count_wide(units, 1, L"%c%n", &ch, &used) == 1 && ch == 0x03a9 && used == 1);
    }
    if (version == 71) {
        SetPurecall set = GET(SetPurecall, crt, "_set_purecall_handler");
        CHECK(set);
        Purecall saved = set(on_purecall);
        Purecall installed = set(saved);
        CHECK(installed == on_purecall && !pure_calls);
    }
    for (unsigned i = 0; i < sizeof(ucrt_only) / sizeof(*ucrt_only); ++i) {
        SetLastError(0);
        CHECK(!GetProcAddress(crt, ucrt_only[i]));
        CHECK(GetLastError() == ERROR_PROC_NOT_FOUND);
    }
    CHECK(FreeLibrary(crt));
    return 0;
}
int main(void) {
    CHECK(!ucrt_positive_controls());
    CHECK(!verify(L"msvcrt.dll", 0));
    CHECK(!verify(L"msvcr70.dll", 70));
    CHECK(!verify(L"msvcr71.dll", 71));
    CHECK(!verify(L"msvcrtd.dll", 0));
    CHECK(!verify(L"msvcrt40.dll", 40));
    CHECK(!verify(L"msvcrt20.dll", 20));
    CHECK(!verify(L"msvcr120_app.dll", 120));
    puts("PASS legacy_pre80_scan");
    return 0;
}
