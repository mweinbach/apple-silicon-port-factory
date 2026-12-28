#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stdarg.h>

typedef int(__cdecl *ScanN)(const char *, size_t, const char *, ...);
typedef int(__cdecl *ScanNL)(const char *, size_t, const char *, void *, ...);
typedef int(__cdecl *ScanNWL)(const wchar_t *, size_t, const wchar_t *, void *, ...);
typedef int(__cdecl *VScanS)(const char *, const char *, va_list);
typedef int(__cdecl *ScanW)(const wchar_t *, ...);
typedef int(__cdecl *ScanFW)(FILE *, const wchar_t *, ...);

static int scan_s(VScanS fn, const char *input, const char *format, ...) {
    va_list va;
    va_start(va, format);
    int ret = fn(input, format, va);
    va_end(va);
    return ret;
}

int main(void) {
    HMODULE m = LoadLibraryW(L"msvcrt.dll");
    HMODULE v = LoadLibraryW(L"msvcr120.dll");
    HMODULE c = LoadLibraryW(L"crtdll.dll");
    CHECK(m && v && c);
    ScanN count = (void *)GetProcAddress(m, "_snscanf");
    ScanNL many = (void *)GetProcAddress(v, "_snscanf_l");
    ScanNWL wide = (void *)GetProcAddress(v, "_snwscanf_s_l");
    VScanS secure = (void *)GetProcAddress(v, "vsscanf_s");
    void *(__cdecl * make_loc)(int, const char *) = (void *)GetProcAddress(v, "_create_locale");
    void(__cdecl * drop_loc)(void *) = (void *)GetProcAddress(v, "_free_locale");
    CHECK(count && many && wide && secure && make_loc && drop_loc);
    char raw[] = {'1', '2', '3', '4'};
    int n = 0, value = -1;
    CHECK(count(raw, 3, "%d%n", &value, &n) == 1 && value == 123 && n == 3);
    CHECK(count(raw, 0, "%d", &value) == EOF && value == 123);
    CHECK(count("45", ((size_t)1 << 32), "%d", &value) == 1 && value == 45);
    void *p = (void *)(uintptr_t)1;
    CHECK(count("0xab", 4, "%p%n", &p, &n) == 1 && p == NULL && n == 1);
    CHECK(count("1234", 4, "%P", &p) == 1 && (uintptr_t)p == 0x1234);
    int x[13] = {0};
    CHECK(many("1234567890123", 13, "%1d%1d%1d%1d%1d%1d%1d%1d%1d%1d%1d%1d%1d", NULL, x, x + 1, x + 2, x + 3,
               x + 4, x + 5, x + 6, x + 7, x + 8, x + 9, x + 10, x + 11, x + 12) == 13);
    for (int i = 0; i < 13; i++)
        CHECK(x[i] == (i + 1) % 10);
    char small[4] = "qqq";
    CHECK(scan_s(secure, "123", "%3c", small, 2u) == 0);
    CHECK(small[0] == 0 && small[1] == '2' && small[2] == 'q');
    void *loc = make_loc(4, "de-DE");
    CHECK(loc);
    wchar_t word[3] = {0, 0, 0x77};
    char bytes[4] = "xxx";
    double f = 0;
    CHECK(wide(L"skip \x03a9 ok 1,759", 14, L"%*s %s %S %lf%n", loc, word, 2u, bytes, 3u, &f, &n) == 3);
    drop_loc(loc);
    CHECK(word[0] == 0x3a9 && !word[1] && word[2] == 0x77 && !strcmp(bytes, "ok"));
    CHECK(f == 1.75 && n == 14);
    FILE *(__cdecl * iob)(void) = (void *)GetProcAddress(v, "__iob_func");
    wint_t(__cdecl * push)(wint_t, FILE *) = (void *)GetProcAddress(v, "ungetwc");
    ScanW in = (void *)GetProcAddress(v, "wscanf_s");
    CHECK(iob && push && in && push(L'Q', iob()) == L'Q');
    CHECK(in(L"%c", word, 1u) == 1 && word[0] == L'Q');
    ScanFW file = (void *)GetProcAddress(c, "fwscanf");
    FILE *(__cdecl * temp)(void) = (void *)GetProcAddress(c, "tmpfile");
    int(__cdecl * close_file)(FILE *) = (void *)GetProcAddress(c, "fclose");
    push = (void *)GetProcAddress(c, "ungetwc");
    CHECK(file && temp && close_file && push);
    FILE *fp = temp();
    CHECK(fp && push(L'X', fp) == L'X');
    CHECK(file(fp, L"%c", word) == 1 && word[0] == L'X');
    CHECK(close_file(fp) == 0);
    CHECK(FreeLibrary(c) && FreeLibrary(v) && FreeLibrary(m));
    puts("PASS legacy_scan");
    return 0;
}
