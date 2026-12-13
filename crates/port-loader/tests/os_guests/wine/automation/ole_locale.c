// DATE and R8 conversions through the public locale policy by name and ordinal.
#undef _WIN32_WINNT
#include "check.h"
#include <oleauto.h>

typedef HRESULT(WINAPI *SetMode)(ULONG);
typedef HRESULT(WINAPI *GetMode)(ULONG *);
#define LOAD(name, slot)                                                       \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(lib, #name); \
    CHECK(p##name && (void *)p##name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(slot)))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE lib = LoadLibraryA("oleaut32.dll");
    CHECK(lib);
    SetMode set = (SetMode)GetProcAddress(lib, "SetVarConversionLocaleSetting");
    GetMode get = (GetMode)GetProcAddress(lib, "GetVarConversionLocaleSetting");
    CHECK(set && (void *)set == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(325)));
    CHECK(get && (void *)get == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(326)));
    LOAD(VarDateFromStr, 94);
    LOAD(VarBstrFromR8, 112);
    LOAD(SysFreeString, 6);
    BYTE slot[6] = {0xab, 255, 255, 255, 255, 0xcd};
    ULONG mode;
    CHECK(get((ULONG *)(slot + 1)) == S_OK && slot[0] == 0xab && slot[5] == 0xcd);
    memcpy(&mode, slot + 1, sizeof(mode));
    CHECK(mode == 0);
    CHECK(get(NULL) == E_POINTER);
    LCID save = GetThreadLocale();
    CHECK(SetThreadLocale(0x407));
    CHECK(set(1) == S_OK && get(&mode) == S_OK && mode == 1);
    CHECK(set(3) == E_INVALIDARG && get(&mode) == S_OK && mode == 1);
    BSTR text = NULL;
    CHECK(pVarBstrFromR8(12.5, LOCALE_USER_DEFAULT, 0, &text) == S_OK && !wcscmp(text, L"12,5"));
    pSysFreeString(text);
    DATE german = 0, us = 0, actual = 0;
    CHECK(pVarDateFromStr(L"03/02/2024", LOCALE_USER_DEFAULT, 0, &german) == S_OK);
    CHECK(pVarDateFromStr(L"03/02/2024", 0x409, 0, &us) == S_OK && german != us);
    CHECK(set(2) == S_OK && get(&mode) == S_OK && mode == 2);
    CHECK(pVarDateFromStr(L"03/02/2024", LOCALE_USER_DEFAULT, 0, &actual) == S_OK && actual == us);
    CHECK(pVarBstrFromR8(12.5, LOCALE_USER_DEFAULT, 0, &text) == S_OK && !wcscmp(text, L"12.5"));
    pSysFreeString(text);
    CHECK(set(0) == S_OK && SetThreadLocale(save));
    puts("PASS ole_locale");
    return 0;
}
