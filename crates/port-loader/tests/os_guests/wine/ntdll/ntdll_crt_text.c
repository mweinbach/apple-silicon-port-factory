#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

typedef int(__cdecl *ClassifyByte)(int);
typedef int(__cdecl *ClassifyWide)(WCHAR, unsigned short);
typedef WCHAR(__cdecl *WideCase)(WCHAR);
typedef int(__cdecl *Compare)(const char *, const char *);
typedef int(__cdecl *CompareN)(const char *, const char *, size_t);
typedef int(__cdecl *CopyMem)(void *, size_t, const void *, size_t);
typedef int(__cdecl *CopyWide)(WCHAR *, size_t, const WCHAR *);
typedef int(__cdecl *AppendWide)(WCHAR *, size_t, const WCHAR *, size_t);
typedef WCHAR *(__cdecl *Token)(WCHAR *, const WCHAR *);
typedef WCHAR *(__cdecl *TokenS)(WCHAR *, const WCHAR *, WCHAR **);
typedef size_t(__cdecl *Convert)(char *, const WCHAR *, size_t);
#define LOAD(type, var, name)                       \
    type var = (void *)GetProcAddress(ntdll, name); \
    CHECK(var)

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    LOAD(ClassifyByte, classify, "isalpha");
    LOAD(ClassifyWide, wclassify, "iswctype");
    LOAD(ClassifyByte, lower, "tolower");
    LOAD(ClassifyByte, upper, "toupper");
    LOAD(WideCase, wlower, "towlower");
    LOAD(WideCase, wupper, "towupper");
    LOAD(Compare, icmp, "_stricmp");
    LOAD(Compare, icmp_alt, "_strcmpi");
    LOAD(CompareN, nicmp, "_strnicmp");
    LOAD(CompareN, ncmp, "strncmp");
    LOAD(CopyMem, copy, "memcpy_s");
    LOAD(CopyMem, move_bytes, "memmove_s");
    LOAD(CopyWide, wcopy, "wcscpy_s");
    LOAD(AppendWide, wappend, "wcsncat_s");
    LOAD(Token, token, "wcstok");
    LOAD(TokenS, token_s, "wcstok_s");
    LOAD(Convert, convert, "wcstombs");

    CHECK(classify('A') == 1 && classify('a') == 2 && !classify(-1));
    CHECK(wclassify(9, 0xffff) == 0x68 && wclassify(0xb2, 0xffff) == 0x14);
    CHECK(wclassify(0x101, 0xffff) == 0);
    CHECK(lower(0x141) == 0x161 && upper('a') == 'A');
    CHECK(wlower(0x391) == 0x391 && wupper(0x3b1) == 0x391);
    CHECK(icmp("abc", "ABC") == 0 && icmp_alt("Ab", "az") == -24);
    CHECK(nicmp("ABC", "abc", SIZE_MAX) == 0 && ncmp("z", "a", 1) == 25);

    char bytes[] = ".abcde!";
    CHECK(copy(bytes + 2, 4, bytes + 1, 4) == 0);
    CHECK(!memcmp(bytes, ".aabcd!", 7));
    CHECK(move_bytes(bytes + 1, 2, NULL, 3) == 22 && bytes[1] == 'a');
    CHECK(copy(bytes + 1, 2, bytes + 3, 3) == 34);
    CHECK(!memcmp(bytes, ".\0\0bcd!", 7));
    CHECK(copy(NULL, 0, NULL, 0) == 0);

    WCHAR storage[9];
    unsigned char *raw = (unsigned char *)storage;
    memset(raw, 0xcd, sizeof(storage));
    WCHAR *odd = (WCHAR *)(raw + 1);
    CHECK(wcopy(odd, 4, L"A,B") == 0);
    CHECK(wappend(odd, 8, L"CDEF!", SIZE_MAX) == 80);
    CHECK(raw[0] == 0xcd && raw[17] == 0xcd);
    CHECK(token(odd, L",") == odd && raw[3] == 0 && raw[4] == 0);
    WCHAR more[] = L";xy;z";
    WCHAR *ctx = NULL;
    CHECK(token_s(more, L";", &ctx) == more + 1 && ctx == more + 4);
    CHECK(token(NULL, L",") == odd + 2);
    CHECK(token(NULL, L",") == NULL);
    CHECK(token_s(NULL, L";", &ctx) == more + 4 && ctx == more + 5);
    CHECK(token_s(NULL, L";", &ctx) == NULL);

    CHECK(GetACP() == CP_UTF8);
    CHECK(wcopy(odd, 8, L"A\u00e9") == 0);
    CHECK(convert(NULL, odd, 0) == 3);
    char out[4] = {1, 2, 3, 4};
    CHECK(convert(out, odd, 2) == 1 && out[0] == 'A' && out[1] == 0 && out[2] == 3);
    CHECK(convert(out, odd, 3) == 3 && !memcmp(out, "A\xc3\xa9", 3) && out[3] == 4);
    CHECK(convert(out, odd, 4) == 3 && out[3] == 0);
    puts("PASS ntdll_crt_text");
    return 0;
}
