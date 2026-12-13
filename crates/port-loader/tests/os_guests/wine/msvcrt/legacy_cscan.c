#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stdarg.h>

typedef int(__cdecl *CommonA)(uint64_t, const char *, void *, va_list);
typedef int(__cdecl *CommonW)(uint64_t, const wchar_t *, void *, va_list);
typedef int(__cdecl *ScanA)(const char *, ...);
typedef int(__cdecl *LocaleScanA)(const char *, void *, ...);
typedef int(__cdecl *LocaleScanW)(const wchar_t *, void *, ...);
typedef int(__cdecl *UngetA)(int);
typedef wchar_t(__cdecl *UngetW)(wchar_t);
typedef void *(__cdecl *CreateLocale)(int, const char *);
typedef void(__cdecl *FreeLocale)(void *);

static int common_a(CommonA call, void *locale, const char *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int result = call(0, fmt, locale, args);
    va_end(args);
    return result;
}

static int common_w(CommonW call, const wchar_t *fmt, ...) {
    va_list args;
    va_start(args, fmt);
    int result = call(3, fmt, NULL, args);
    va_end(args);
    return result;
}

#define LOOKUP(m, type, name) ((type)(void *)GetProcAddress(m, name))
int main(void) {
    HMODULE c = LoadLibraryW(L"crtdll.dll");
    HMODULE m = LoadLibraryW(L"msvcrt.dll");
    HMODULE v = LoadLibraryW(L"msvcr120.dll");
    HMODULE u = LoadLibraryW(L"ucrtbase.dll");
    HMODULE api = LoadLibraryW(L"api-ms-win-crt-conio-l1-1-0.dll");
    CHECK(c && m && v && u && api);
    ScanA legacy = LOOKUP(c, ScanA, "_cscanf");
    ScanA secure = LOOKUP(m, ScanA, "_cscanf_s");
    LocaleScanA localized = LOOKUP(v, LocaleScanA, "_cscanf_s_l");
    LocaleScanW localized_w = LOOKUP(v, LocaleScanW, "_cwscanf_s_l");
    UngetA put_back = LOOKUP(m, UngetA, "_ungetch");
    UngetW put_back_w = LOOKUP(v, UngetW, "_ungetwch");
    CommonA common = LOOKUP(api, CommonA, "__conio_common_vcscanf");
    CommonW wide = LOOKUP(u, CommonW, "__conio_common_vcwscanf");
    CreateLocale create = LOOKUP(u, CreateLocale, "_create_locale");
    FreeLocale release = LOOKUP(u, FreeLocale, "_free_locale");
    CHECK(legacy && secure && localized && localized_w && put_back && put_back_w);
    CHECK(common && wide && create && release);
    void *de = create(4, "de-DE");
    CHECK(de);

    // Closed writer guarantees EOF. No host terminal is opened or read.
    HANDLE in, producer, consumer, out;
    HANDLE original_in = GetStdHandle(STD_INPUT_HANDLE);
    HANDLE original_out = GetStdHandle(STD_OUTPUT_HANDLE);
    CHECK(CreatePipe(&in, &producer, NULL, 0));
    CHECK(CreatePipe(&consumer, &out, NULL, 0));
    static const char source[] = "a7!3,5e+Q\xce\xb2 K?";
    DWORD n;
    CHECK(WriteFile(producer, source, sizeof(source) - 1, &n, NULL));
    CHECK(n == sizeof(source) - 1 && CloseHandle(producer));
    CHECK(SetStdHandle(STD_INPUT_HANDLE, in) && SetStdHandle(STD_OUTPUT_HANDLE, out));

    char block[4] = {'!', '!', '!', '!'}, letter = 0;
    int value = -1, used = -1;
    CHECK(put_back('Z') == 'Z');
    CHECK(secure("%2c%d%n", block, 2u, &value, &used) == 2);
    CHECK(!memcmp(block, "Za!!", 4) && value == 7 && used == 3);
    CHECK(legacy("%c", &letter) == 1 && letter == '!');
    double number = 0;
    CHECK(common_a(common, de, "%lf%n", &number, &used) == 1);
    CHECK(number == 3.5 && used == 3);
    CHECK(localized("%3c", de, block, 3u) == 1 && !memcmp(block, "e+Q!", 4));

    wchar_t word[3] = {0, 0, 0x5555};
    CHECK(put_back_w(0x03a9) == 0x03a9);
    CHECK(localized_w(L"%2c", de, word, 2u) == 1);
    CHECK(word[0] == 0x03a9 && word[1] == 0x03b2 && word[2] == 0x5555);
    CHECK(common_w(wide, L" %c%n", word, 1u, &used) == 1);
    CHECK(word[0] == L'K' && word[1] == 0x03b2 && used == 2);
    CHECK(legacy("%c", &letter) == 1 && letter == '?');
    CHECK(legacy("%c", &letter) == EOF && letter == '?');
    release(de);

    CHECK(SetStdHandle(STD_INPUT_HANDLE, original_in));
    CHECK(SetStdHandle(STD_OUTPUT_HANDLE, original_out));
    CHECK(CloseHandle(in) && CloseHandle(out));
    char echo[64];
    CHECK(ReadFile(consumer, echo, sizeof(echo), &n, NULL));
    CHECK(n == sizeof(source) - 1 && !memcmp(echo, source, n));
    CHECK(CloseHandle(consumer));
    puts("PASS legacy_cscan");
    return 0;
}
