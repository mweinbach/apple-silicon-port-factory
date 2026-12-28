// The ordinal exports and COM methods must agree on MLang's short tags.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <mlang.h>

#define BIND(name, ordinal)                                             \
    __typeof__(&name) call_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(call_##name && (void *)call_##name == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

static int check_com(HMODULE dll) {
    static const GUID multi = {0x275c23e2, 0x3747, 0x11d0, {0x9f, 0xea, 0, 0xaa, 0, 0x3f, 0x86, 0x46}};
    static const GUID factory = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID lang2 = {0xdccfc164, 0x2b38, 0x11d2, {0xb7, 0xec, 0, 0xc0, 0x4f, 0x8f, 0x5d, 0x9a}};
    HRESULT(WINAPI * get_class)(REFCLSID, REFIID, void **) = (void *)GetProcAddress(dll, "DllGetClassObject");
    IClassFactory *cf = NULL;
    IMultiLanguage2 *ml = NULL;
    CHECK(get_class && get_class(&multi, &factory, (void **)&cf) == S_OK && cf);
    CHECK(IClassFactory_CreateInstance(cf, NULL, &lang2, (void **)&ml) == S_OK && ml);
    IClassFactory_Release(cf);

    RFC1766INFO row;
    CHECK(IMultiLanguage2_GetRfc1766Info(ml, 0x1009, 0x040c, &row) == S_OK);
    CHECK(row.lcid == 0x1009 && !wcscmp(row.wszRfc1766, L"en-ca"));
    CHECK(!wcscmp(row.wszLocaleName, L"Anglais (Canada)"));
    CHECK(IMultiLanguage2_GetRfc1766Info(ml, 0xfc09, 9, &row) == E_INVALIDARG);
    IEnumRfc1766 *enumerator = NULL;
    CHECK(IMultiLanguage2_EnumRfc1766(ml, 9, &enumerator) == S_OK && enumerator);
    ULONG fetched = 0;
    int found = 0;
    HRESULT hr;
    while ((hr = IEnumRfc1766_Next(enumerator, 1, &row, &fetched)) == S_OK) {
        CHECK(fetched == 1);
        if (row.lcid == 0x1007) {
            CHECK(!wcscmp(row.wszRfc1766, L"de-lu"));
            ++found;
        }
    }
    CHECK(hr == S_FALSE && !fetched && found == 1);
    IEnumRfc1766_Release(enumerator);
    IMultiLanguage2_Release(ml);
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"mlang.dll");
    CHECK(dll);
    BIND(LcidToRfc1766A, 120);
    BIND(LcidToRfc1766W, 121);
    BIND(Rfc1766ToLcidA, 122);
    BIND(Rfc1766ToLcidW, 123);
    BIND(IsConvertINetStringAvailable, 110);
    BIND(ConvertINetString, 111);
    BIND(ConvertINetUnicodeToMultiByte, 112);
    BIND(ConvertINetMultiByteToUnicode, 113);
    BYTE storage[24];
    WCHAR *odd = (WCHAR *)(storage + 1);
    LCID id = 0;
    char bytes[24];
    memset(storage, 0xcc, sizeof(storage));
    CHECK(call_LcidToRfc1766W(0x4c09, odd, 6) == S_OK);
    CHECK(!memcmp(odd, L"en-ae", 12) && storage[13] == 0xcc);
    CHECK(call_Rfc1766ToLcidW(&id, odd) == S_OK && id == 0x4c09);
    CHECK(call_LcidToRfc1766A(0x1007, bytes, 6) == S_OK && !strcmp(bytes, "de-lu"));
    CHECK(call_Rfc1766ToLcidA(&id, "DE-LU") == S_OK && id == 0x1007);
    CHECK(call_LcidToRfc1766W(0xfc09, odd, 6) == E_FAIL);
    CHECK(call_Rfc1766ToLcidA(&id, "qu") == E_FAIL && id == 0x1007);
    CHECK(call_LcidToRfc1766W(0x0809, odd, 4) == E_INVALIDARG);
    CHECK(!memcmp(odd, L"en-g", 8));
    CHECK(call_IsConvertINetStringAvailable(1252, 932) == S_FALSE);
    CHECK(call_IsConvertINetStringAvailable(65000, 932) == S_OK);
    static const WCHAR src[] = L"A+!\t@\0B";
    static const char expected[] = "A+-+ACE-\t+AEA-\0B";
    int n = 7, cap = sizeof(bytes);
    memset(bytes, 0xcc, sizeof(bytes));
    CHECK(call_ConvertINetUnicodeToMultiByte(NULL, 65000, src, &n, bytes, &cap) == S_OK);
    CHECK(n == 7 && cap == (int)sizeof(expected) - 1);
    CHECK(!memcmp(bytes, expected, cap) && (BYTE)bytes[cap] == 0xcc);
    CHECK(call_ConvertINetMultiByteToUnicode(NULL, 65000, bytes, &cap, odd, &n) == S_OK);
    CHECK(n == 7 && !memcmp(odd, src, 14) && storage[15] == 0xcc);
    n = 1;
    cap = 4;
    memset(bytes, 0xcc, sizeof(bytes));
    CHECK(call_ConvertINetUnicodeToMultiByte(NULL, 65000, L"\u4f60", &n, bytes, &cap) == E_FAIL);
    CHECK(!n && !cap && !memcmp(bytes, "+T2\xcc\xcc", 5));
    n = -1;
    cap = sizeof(bytes);
    CHECK(call_ConvertINetString(NULL, 28591, 65001, "caf\xe9", &n, bytes, &cap) == S_OK);
    CHECK(n == 4 && cap == 5 && !memcmp(bytes, "caf\xc3\xa9", 5));
    CHECK(check_com(dll) == 0);
    puts("PASS icu_mlang");
    return 0;
}
