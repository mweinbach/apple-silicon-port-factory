// Exercise the Win64 stack slots and fixed ordinals in the real guest bridge.
// Compile using the existing os_guests include path.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <oleauto.h>

#define BIND(name, slot)                                            \
    __typeof__(&name) p##name = (void *)GetProcAddress(ole, #name); \
    CHECK(p##name && (void *)p##name == (void *)GetProcAddress(ole, MAKEINTRESOURCEA(slot)))
#define CHECK_STRING(expression, expected)                                              \
    do {                                                                                \
        value = (BSTR)(uintptr_t)1;                                                     \
        CHECK((expression) == S_OK);                                                    \
        CHECK(value && pSysStringLen(value) == (sizeof(expected) / sizeof(WCHAR)) - 1); \
        CHECK(!wcscmp(value, (expected)));                                              \
        pSysFreeString(value);                                                          \
    } while (0)

int main(void) {
    HMODULE ole = LoadLibraryW(L"oleaut32.dll");
    CHECK(ole);
    BIND(SysFreeString, 6);
    BIND(SysStringLen, 7);
    BIND(VarFormat, 87);
    BIND(VarFormatDateTime, 97);
    BIND(VarFormatNumber, 107);
    BIND(VarFormatPercent, 117);
    BIND(VarFormatCurrency, 127);
    BIND(VarFormatFromTokens, 139);
    BIND(VarTokenizeFormatString, 140);

    BSTR value;
    VARIANT v;
    memset(&v, 0, sizeof(v));
    V_VT(&v) = VT_R8;
    V_R8(&v) = -12345.678;
    CHECK_STRING(pVarFormatNumber(&v, 2, -1, -1, -1, 0, &value), L"(12,345.68)");
    CHECK_STRING(pVarFormatCurrency(&v, 1, -1, 0, 0, 0, &value), L"-$12345.7");
    V_R8(&v) = -0.745;
    CHECK_STRING(pVarFormatPercent(&v, 2, -1, -1, -1, 0, &value), L"(74.50%)");
    V_VT(&v) = VT_DATE;
    V_DATE(&v) = 2.725;
    CHECK_STRING(pVarFormatDateTime(&v, 4, 0, &value), L"17:24");
    CHECK_STRING(pVarFormat(&v, L"yyyy-mm-dd hh:mm A/P", 1, 1, 0, &value), L"1900-01-01 05:24 P");

    BYTE scratch[19], tokens[17];
    memset(scratch, 0xcc, sizeof(scratch));
    int actual = -1;
    CHECK(pVarTokenizeFormatString(L"0.00", scratch + 1, 16, 1, 1, 0x409, &actual) == TYPE_E_BUFFERTOOSMALL);
    CHECK(pVarTokenizeFormatString(L"0.00", scratch + 1, 17, 1, 1, 0x409, &actual) == S_OK);
    CHECK(actual == 17 && scratch[1] == 17 && scratch[0] == 0xcc && scratch[18] == 0xcc);
    memcpy(tokens, scratch + 1, sizeof(tokens));
    V_VT(&v) = VT_I4;
    V_I4(&v) = 42;
    CHECK_STRING(pVarFormatFromTokens(&v, L"0.00", tokens, 0, &value, 0x409), L"42.00");
    CHECK_STRING(pVarFormatFromTokens(&v, L"0.00", tokens, 0, &value, 0x407), L"42,00");
    tokens[2] = 0xff;
    value = (BSTR)(uintptr_t)1;
    CHECK(pVarFormatFromTokens(&v, L"0.00", tokens, 0, &value, 0x409) == E_INVALIDARG && !value);
    CHECK(pVarFormat(&v, L"Fixed", 8, 0, 0, &value) == E_INVALIDARG);
    CHECK(FreeLibrary(ole));
    puts("PASS oleaut_format");
    return 0;
}
