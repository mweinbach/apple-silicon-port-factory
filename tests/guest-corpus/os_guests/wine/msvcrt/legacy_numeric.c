// Check version-specific CRT parsing and the Win64 XMM2 / R9 bridge.
#undef _WIN32_WINNT
#include "check.h"

static int one(const WCHAR *dll, int old) {
    HMODULE crt = LoadLibraryW(dll);
    CHECK(crt);
    double(__cdecl * parse)(const char *, char **) = (void *)GetProcAddress(crt, "strtod");
    double(__cdecl * wide)(const WCHAR *, WCHAR **) = (void *)GetProcAddress(crt, "wcstod");
    int(__cdecl * extended)(void *, char **, const char *, int) = (void *)GetProcAddress(crt, "__STRINGTOLD");
    int(__cdecl * format)(char *, size_t, double, int) = (void *)GetProcAddress(crt, "_gcvt_s");
    char *(__cdecl * unsafe_format)(double, int, char *) = (void *)GetProcAddress(crt, "_gcvt");
    unsigned(__cdecl * set_format)(unsigned) = (void *)GetProcAddress(crt, "_set_output_format");
    int *(__cdecl * error)(void) = (void *)GetProcAddress(crt, "_errno");
    CHECK(parse && wide && extended && format && unsafe_format && set_format && error);
    int *err = error();
    CHECK(err);
    int saved = *err;
    unsigned mode = set_format(0);
    const char *text = " -125D-1!";
    unsigned char bytes[16], tail[10];
    memset(bytes, 0xcd, sizeof(bytes));
    memset(tail, 0xab, sizeof(tail));
    *err = 17;
    CHECK(parse(text, (char **)(tail + 1)) == -12.5);
    char *end;
    memcpy(&end, tail + 1, sizeof(end));
    CHECK(end == text + 8 && tail[0] == 0xab && tail[9] == 0xab);
    CHECK(*err == (old ? 0 : 17));
    text = "0x1.fp4";
    CHECK(parse(text, &end) == 0 && end == text + 1);
    text = "  -inf!";
    CHECK(parse(text, &end) == 0 && end == text);
    const WCHAR *wtext = L"2.25d2#";
    WCHAR *wend;
    CHECK(wide(wtext, &wend) == 225.0 && wend == wtext + 6);
    text = "-1d0t";
    CHECK(!extended(bytes + 1, &end, text, 0) && end == text + 4);
    CHECK(!memcmp(bytes + 1, "\0\0\0\0\0\0\0\x80\xff\xbf", 10));
    CHECK(bytes[0] == 0xcd && bytes[11] == 0xcd);
    CHECK(extended(bytes + 1, &end, text + 4, 0) == 4 && end == text + 4);
    char out[20];
    memset(out, '!', sizeof(out));
    CHECK(unsafe_format(123456.0, 1, out + 1) == out + 1 && !strcmp(out + 1, "1e+005"));
    CHECK(out[0] == '!' && out[8] == '!');
    CHECK(format(out + 1, 6, 123456.0, 1) == 34 && out[1] == 0);
    CHECK(set_format(1) == 0);
    CHECK(!format(out + 1, 6, 123456.0, 1) && !strcmp(out + 1, "1e+05"));
    CHECK(set_format(mode) == 1);
    *err = saved;
    CHECK(FreeLibrary(crt));
    return 0;
}

int main(void) {
    CHECK(!one(L"msvcrt.dll", 1));
    CHECK(!one(L"msvcr120.dll", 0));
    puts("PASS legacy_numeric");
    return 0;
}
