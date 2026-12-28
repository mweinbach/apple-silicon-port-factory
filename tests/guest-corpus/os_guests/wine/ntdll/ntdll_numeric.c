#undef _WIN32_WINNT
#include "check.h"

int main(void) {
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
#define NT(name) ((void *)GetProcAddress(nt, #name))
    int *(__cdecl * err)(void) = NT(_errno);
    int(__cdecl * as_int)(const char *) = NT(atoi);
    int64_t(__cdecl * as_i64)(const char *) = NT(_atoi64);
    LONG(__cdecl * parse_l)(const char *, char **, int) = NT(strtol);
    ULONG(__cdecl * parse_ul)(const char *, char **, int) = NT(strtoul);
    LONG(__cdecl * parse_w)(const WCHAR *, WCHAR **, int) = NT(wcstol);
    int64_t(__cdecl * parse_i64)(const WCHAR *, WCHAR **, int) = NT(_wcstoi64);
    uint64_t(__cdecl * parse_u64)(const WCHAR *, WCHAR **, int) = NT(_wcstoui64);
    char *(__cdecl * render)(int, char *, int) = NT(_itoa);
    int(__cdecl * render_i64)(int64_t, WCHAR *, size_t, int) = NT(_i64tow_s);
    int(__cdecl * render_u64)(uint64_t, char *, size_t, int) = NT(_ui64toa_s);
    double(__cdecl * root)(double) = NT(sqrt);
    double(__cdecl * power)(double, double) = NT(pow);
    double(__cdecl * angle)(double, double) = NT(atan2);
    CHECK(err && as_int && as_i64 && parse_l && parse_ul && parse_w);
    CHECK(parse_i64 && parse_u64 && render && render_i64 && render_u64);
    CHECK(root && power && angle);
    int *slot = err();
    CHECK(slot);
    int old = *slot;
    *slot = 0x7021;

    const char text[] = " -0xAbC.";
    char *end = NULL;
    CHECK(parse_l(text, &end, 0) == -0xabc && end == text + 7);
    CHECK(parse_l(text, &end, 1) == 0 && end == text + 7);
    CHECK(parse_ul("-4294967296", NULL, 10) == 1);
    CHECK(as_int("4294967297") == 1);
    CHECK(as_i64("-18446744073709551618") == -2);

    const WCHAR digits[] = {0xa0, '-', 0x0e50, 'x', 0xff19, 'f', 0x0e59, 0xff46, 0};
    WCHAR *wend = NULL;
    CHECK(parse_w(digits, &wend, 0) == -0x9f9 && wend == digits + 7);
    CHECK(parse_u64(L"18446744073709551616!", NULL, 10) == UINT64_MAX);
    CHECK(parse_i64(L"9223372036854775808", NULL, 10) == INT64_MAX);

    char buf[66];
    WCHAR wbuf[22];
    CHECK(render(-1, buf, 16) == buf && !strcmp(buf, "ffffffff"));
    buf[65] = 'X';
    CHECK(render_u64(UINT64_MAX, buf, 65, 2) == 0 && !buf[64] && buf[65] == 'X');
    for (int i = 0; i < 64; ++i)
        CHECK(buf[i] == '1');
    wbuf[21] = 'Y';
    CHECK(render_i64(INT64_MIN, wbuf, 21, 10) == 0);
    CHECK(!wcscmp(wbuf, L"-9223372036854775808") && wbuf[21] == 'Y');
    CHECK(render_i64(INT64_MIN, wbuf, 20, 10) == 34 && !wbuf[0] && wbuf[1] == '9');
    CHECK(render_u64(0, buf, 2, 37) == 22 && !buf[0]);
    CHECK(err() == slot && *slot == 0x7021);
    *slot = old;

    CHECK(root(81.0) == 9.0 && power(2.0, -3.0) == 0.125);
    double a = angle(1.0, -1.0);
    CHECK(a > 2.356 && a < 2.357);
    CHECK(FreeLibrary(nt));
    puts("PASS ntdll_numeric");
    return 0;
}
