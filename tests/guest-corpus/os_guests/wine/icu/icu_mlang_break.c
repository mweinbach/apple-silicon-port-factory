// IMLangLineBreakConsole byte, UTF-16 and display column accounting.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <mlang.h>

int main(void) {
    static const GUID multi = {0x275c23e2, 0x3747, 0x11d0, {0x9f, 0xea, 0, 0xaa, 0, 0x3f, 0x86, 0x46}};
    static const GUID factory = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID lb = {0xf5be2ee1, 0xbfd7, 0x11d0, {0xb1, 0x88, 0, 0xaa, 0, 0x38, 0xc9, 0x69}};
    HMODULE dll = LoadLibraryW(L"mlang.dll");
    CHECK(dll);
    HRESULT(WINAPI * get_class)(REFCLSID, REFIID, void **) = (void *)GetProcAddress(dll, "DllGetClassObject");
    IClassFactory *cf = NULL;
    IMLangLineBreakConsole *console = NULL;
    CHECK(get_class && get_class(&multi, &factory, (void **)&cf) == S_OK && cf);
    CHECK(IClassFactory_CreateInstance(cf, NULL, &lb, (void **)&console) == S_OK && console);
    IClassFactory_Release(cf);

    LONG line = -1, skip = -1;
    CHECK(IMLangLineBreakConsole_BreakLineW(console, 0x409, L"Hello world!", 12, 8, &line, &skip) == S_OK &&
          line == 5 && skip == 1);
    CHECK(IMLangLineBreakConsole_BreakLineW(console, 0x411, L"\u65e5\u672cAB", 4, 4, &line, &skip) == S_OK &&
          line == 2 && !skip);
    CHECK(IMLangLineBreakConsole_BreakLineW(console, 0x409, L"A\U0001f642B", 4, 3, &line, &skip) == S_OK &&
          line == 3 && !skip);
    CHECK(IMLangLineBreakConsole_BreakLineA(console, 0x409, 65001,
                                            "A\xf0\x9f\x99\x82"
                                            "B",
                                            6, 3, &line, &skip) == S_OK &&
          line == 5 && !skip);
    CHECK(IMLangLineBreakConsole_BreakLineA(console, 0x411, 932, "\x93\xfa \x96\x7b", 5, 2, &line, &skip) ==
              S_OK &&
          line == 2 && skip == 1);
    CHECK(IMLangLineBreakConsole_BreakLineA(console, 0x411, 932, "\x93", 1, 2, &line, &skip) == E_FAIL &&
          line == 2 && skip == 1);
    CHECK(IMLangLineBreakConsole_BreakLineW(console, 0x409, L"A", -1, 1, &line, &skip) == E_INVALIDARG);
    CHECK(IMLangLineBreakConsole_BreakLineML(console, NULL, 0, 0, 0, 1, &line, &skip) == E_NOTIMPL);
    IMLangLineBreakConsole_Release(console);
    puts("PASS icu_mlang_break");
    return 0;
}
