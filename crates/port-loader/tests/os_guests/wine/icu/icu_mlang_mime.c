// MLang supplemental MIME conversions and partial COM enumeration.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <mlang.h>

int main(void) {
    static const GUID multi = {0x275c23e2, 0x3747, 0x11d0, {0x9f, 0xea, 0, 0xaa, 0, 0x3f, 0x86, 0x46}};
    static const GUID factory = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID language = {0xdccfc164, 0x2b38, 0x11d2, {0xb7, 0xec, 0, 0xc0, 0x4f, 0x8f, 0x5d, 0x9a}};
    HMODULE dll = LoadLibraryW(L"mlang.dll");
    CHECK(dll);
    HRESULT(WINAPI * encode)(DWORD *, DWORD, const WCHAR *, int *, char *, int *) =
        (void *)GetProcAddress(dll, MAKEINTRESOURCEA(112));
    HRESULT(WINAPI * decode)(DWORD *, DWORD, const char *, int *, WCHAR *, int *) =
        (void *)GetProcAddress(dll, MAKEINTRESOURCEA(113));
    CHECK(encode && decode);
    static const struct {
        UINT cp;
        const WCHAR *w;
        const char *s;
    } pairs[] = {
        {424, L"A\u05d0\u05d1?", "\xc1\x41\x42\x6f"},
        {856, L"A\u05d0\u05d1?", "A\x80\x81?"},
        {1006, L"A\ufe8d?", "A\xb0?"},
        {20936, L"A\u4e2d\u6587?", "A\xd6\xd0\xce\xc4?"},
        {51949, L"A\ud55c\uad6d?", "A\xc7\xd1\xb1\xb9?"},
        {54936, L"A\U0001f600\u4e2d\u6587?", "A\x94\x39\xfc\x36\xd6\xd0\xce\xc4?"},
    };
    for (unsigned i = 0; i < sizeof(pairs) / sizeof(pairs[0]); ++i) {
        WCHAR text[16];
        char output[32];
        memset(output, 0xcc, sizeof(output));
        int n = (int)wcslen(pairs[i].w), cap = sizeof(output);
        CHECK(encode(NULL, pairs[i].cp, pairs[i].w, &n, output, &cap) == S_OK);
        CHECK(cap == (int)strlen(pairs[i].s) && !memcmp(output, pairs[i].s, cap));
        CHECK((unsigned char)output[cap] == 0xcc);
        int units = 16;
        CHECK(decode(NULL, pairs[i].cp, output, &cap, text, &units) == S_OK);
        CHECK(units == n && !memcmp(text, pairs[i].w, units * sizeof(WCHAR)));
    }
    HRESULT(WINAPI * get_class)(REFCLSID, REFIID, void **) = (void *)GetProcAddress(dll, "DllGetClassObject");
    IClassFactory *cf = NULL;
    IMultiLanguage2 *ml = NULL;
    CHECK(get_class && get_class(&multi, &factory, (void **)&cf) == S_OK && cf);
    CHECK(IClassFactory_CreateInstance(cf, NULL, &language, (void **)&ml) == S_OK && ml);
    IClassFactory_Release(cf);
    UINT total = 0;
    IEnumCodePage *pages = NULL;
    CHECK(IMultiLanguage2_GetNumberOfCodePageInfo(ml, &total) == S_OK && total > 2);
    CHECK(IMultiLanguage2_EnumCodePages(ml, 0, 0, &pages) == S_OK && pages);
    MIMECPINFO records[2];
    ULONG fetched = 0;
    CHECK(IEnumCodePage_Next(pages, 1, records, NULL) == S_FALSE);
    CHECK(IEnumCodePage_Skip(pages, total - 1) == S_OK);
    CHECK(IEnumCodePage_Next(pages, 2, records, &fetched) == S_OK && fetched == 1);
    CHECK(records[0].uiCodePage == 65001 && !wcscmp(records[0].wszWebCharset, L"utf-8"));
    CHECK(IEnumCodePage_Next(pages, 1, records, &fetched) == S_FALSE && fetched == 0);
    IEnumCodePage_Release(pages);
    IMultiLanguage2_Release(ml);
    puts("PASS icu_mlang_mime");
    return 0;
}
