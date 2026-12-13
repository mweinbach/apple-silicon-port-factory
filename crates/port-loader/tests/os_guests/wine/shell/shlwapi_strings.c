/* Self-checking Win64 SHLWAPI probe. Link shlwapi_strings.rc and define
 * WITH_STRING_TABLE to also test a real PE RT_STRING load from this image. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stdarg.h>

#define BIND(ret, sym, ...)                                                 \
    ret(WINAPI *p##sym)(__VA_ARGS__) = (void *)GetProcAddress(shell, #sym); \
    CHECK(p##sym != NULL)
#define SLOT(sym, ord) CHECK((void *)p##sym == (void *)GetProcAddress(shell, MAKEINTRESOURCEA(ord)))
#define HIDDEN(ret, sym, ord, ...)                                                           \
    ret(WINAPI *p##sym)(__VA_ARGS__) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(ord)); \
    CHECK(p##sym != NULL && GetProcAddress(shell, #sym) == NULL)

typedef int(WINAPI *PrintVA)(char *, int, const char *, va_list);
typedef int(WINAPI *PrintVW)(WCHAR *, int, const WCHAR *, va_list);

static int format_a(PrintVA fn, char *dst, int cap, const char *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int n = fn(dst, cap, fmt, args);
    va_end(args);
    return n;
}

static int format_w(PrintVW fn, WCHAR *dst, int cap, const WCHAR *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int n = fn(dst, cap, fmt, args);
    va_end(args);
    return n;
}

int main(void) {
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    CHECK(shell);
    BIND(BOOL, IsCharSpaceA, CHAR);
    BIND(BOOL, IsCharSpaceW, WCHAR);
    SLOT(IsCharSpaceW, 29);
    CHECK(pIsCharSpaceA('\t') && !pIsCharSpaceA('B'));
    CHECK(pIsCharSpaceW(0x3000) && !pIsCharSpaceW(0xd800));

    BIND(HRESULT, GetAcceptLanguagesA, char *, DWORD *);
    BIND(HRESULT, GetAcceptLanguagesW, WCHAR *, DWORD *);
    SLOT(GetAcceptLanguagesA, 14);
    SLOT(GetAcceptLanguagesW, 15);
    DWORD n = 0;
    char narrow[128];
    WCHAR wide[520];
    CHECK(pGetAcceptLanguagesA(NULL, &n) == S_OK && n == 5);
    n = 6;
    CHECK(pGetAcceptLanguagesW(wide, &n) == S_OK && n == 5 && !wcscmp(wide, L"en-us"));
    n = 2;
    memset(narrow, '!', sizeof(narrow));
    CHECK(pGetAcceptLanguagesA(narrow, &n) == HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(n == 0 && !memcmp(narrow, "en!", 3));

    BIND(int, SHFormatDateTimeA, const FILETIME *, DWORD *, char *, UINT);
    BIND(int, SHFormatDateTimeW, const FILETIME *, DWORD *, WCHAR *, UINT);
    SLOT(SHFormatDateTimeA, 353);
    SLOT(SHFormatDateTimeW, 354);
    SYSTEMTIME local = {2024, 2, 4, 29, 13, 5, 9, 0}, utc;
    FILETIME ft;
    CHECK(TzSpecificLocalTimeToSystemTime(NULL, &local, &utc));
    CHECK(SystemTimeToFileTime(&utc, &ft));
    DWORD flags = 0x40c;
    CHECK(pSHFormatDateTimeA(&ft, &flags, narrow, 128) == sizeof("Thursday, February 29, 2024, 1:05:09 PM"));
    CHECK(!strcmp(narrow, "Thursday, February 29, 2024, 1:05:09 PM"));
    CHECK(pSHFormatDateTimeW(&ft, NULL, wide, 128) == sizeof(L"2/29/2024 1:05 PM") / sizeof(WCHAR));
    CHECK(!wcscmp(wide, L"2/29/2024 1:05 PM"));

    BIND(HRESULT, SHLoadIndirectString, const WCHAR *, WCHAR *, UINT, void **);
    SLOT(SHLoadIndirectString, 487);
    CHECK(pSHLoadIndirectString(L"literal", wide, 5, NULL) == S_OK && !wcscmp(wide, L"lite"));
    CHECK(pSHLoadIndirectString(L"@bogus", wide, 5, NULL) == E_FAIL && wide[0] == 0);
#ifdef WITH_STRING_TABLE
    wide[0] = '@';
    n = GetModuleFileNameW(NULL, wide + 1, 480);
    CHECK(n && n < 480);
    memcpy(wide + 1 + n, L",-701;v2", sizeof(L",-701;v2"));
    CHECK(pSHLoadIndirectString(wide, wide, 520, NULL) == S_OK);
    CHECK(!wcscmp(wide, L"Test resource"));
#endif

    BIND(HRESULT, UrlFixupW, const WCHAR *, WCHAR *, DWORD);
    SLOT(UrlFixupW, 462);
    memcpy(wide, L"htp:example.test", sizeof(L"htp:example.test"));
    CHECK(pUrlFixupW(wide, wide, 128) == S_OK && !wcscmp(wide, L"http://example.test"));
    CHECK(pUrlFixupW(L"abc:def", wide, 128) == S_FALSE);
    BIND(DWORD, ColorAdjustLuma, DWORD, int, BOOL);
    CHECK(pColorAdjustLuma(0xff, 250, TRUE) == 0x8080ff);
    CHECK(pColorAdjustLuma(0xff, 250, FALSE) == 0x80);

    BIND(int, wnsprintfA, char *, int, const char *, ...);
    BIND(int, wnsprintfW, WCHAR *, int, const WCHAR *, ...);
    BIND(int, wvnsprintfA, char *, int, const char *, va_list);
    BIND(int, wvnsprintfW, WCHAR *, int, const WCHAR *, va_list);
    CHECK(pwnsprintfA(narrow, 128, "%d%d%d%d%d%d%d%d%d%d%d", 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11) == 13);
    CHECK(!strcmp(narrow, "1234567891011"));
    CHECK(pwnsprintfW(wide, 128, L"%s:%S:%d", L"wide", "id", -7) == 10);
    CHECK(!wcscmp(wide, L"wide:id:-7"));
    CHECK(format_a(pwvnsprintfA, narrow, 128, "%d/%I64x", 17, 0x100000001ULL) == 12);
    CHECK(!strcmp(narrow, "17/100000001"));
    wide[4] = 0xbeef;
    CHECK(format_w(pwvnsprintfW, wide, 4, L"%s", L"longer") == -1);
    CHECK(!wcscmp(wide, L"lon") && wide[4] == 0xbeef);

    HIDDEN(BOOL, GetStringType3ExW, 35, const WCHAR *, int, WORD *);
    WORD classes[2] = {0, 0xffff};
    CHECK(pGetStringType3ExW(L"A", -1, classes) && (classes[0] & C3_ALPHA) && !classes[1]);
    HIDDEN(DWORD, SHAnsiToUnicodeCP, 216, DWORD, const char *, WCHAR *, int);
    HIDDEN(DWORD, SHUnicodeToAnsiCP, 218, DWORD, const WCHAR *, char *, int);
    CHECK(pSHAnsiToUnicodeCP(1252, "A\x80", wide, 3) == 3 && wide[1] == 0x20ac);
    CHECK(pSHUnicodeToAnsiCP(1200, wide, narrow, 5) == 5 && !memcmp(narrow, "A\xe2\x82\xac", 5));
    HIDDEN(BOOL, GetMIMETypeSubKeyA, 328, const char *, char *, DWORD);
    CHECK(pGetMIMETypeSubKeyA("text/plain", narrow, 128));
    CHECK(!strcmp(narrow, "MIME\\Database\\Content Type\\text/plain"));
    HIDDEN(BOOL, DoesStringRoundTripW, 365, const WCHAR *, char *, int);
    CHECK(pDoesStringRoundTripW(L"abc", narrow, 4) && !strcmp(narrow, "abc"));
    CHECK(!pDoesStringRoundTripW(L"abc", narrow, 2) && !strcmp(narrow, "a"));
    HIDDEN(void, FixSlashesAndColonW, 448, WCHAR *);
    memcpy(wide, L"C:/A/B", sizeof(L"C:/A/B"));
    pFixSlashesAndColonW(wide);
    CHECK(!wcscmp(wide, L"C:\\A\\B"));

    HIDDEN(HRESULT, MLBuildResURLW, 406, const WCHAR *, HMODULE, DWORD, const WCHAR *, WCHAR *, DWORD);
    CHECK(pMLBuildResURLW(L"kernel32.dll", shell, 0, L"HTML", wide, 520) == S_OK);
    WCHAR path[MAX_PATH];
    n = GetModuleFileNameW(GetModuleHandleW(L"kernel32.dll"), path, MAX_PATH);
    CHECK(n && n < MAX_PATH && !memcmp(wide, L"res://", 6 * sizeof(WCHAR)));
    CHECK(!memcmp(wide + 6, path, n * sizeof(WCHAR)) && !wcscmp(wide + 6 + n, L"/HTML"));
    CHECK(FreeLibrary(shell));
    puts("PASS shlwapi_strings");
    return 0;
}
