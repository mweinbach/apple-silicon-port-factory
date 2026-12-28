#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <dbghelp.h>

_Static_assert(offsetof(IMAGEHLP_SYMBOL64, MaxNameLength) == 24, "Win64 name bound");
_Static_assert(offsetof(IMAGEHLP_SYMBOL64, Name) == 28, "Win64 inline name");

int main(void) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    HMODULE img = LoadLibraryW(L"imagehlp.dll");
    CHECK(dbg && img);
    __typeof__(&UnDecorateSymbolName) ansi = (void *)GetProcAddress(dbg, "UnDecorateSymbolName");
    __typeof__(&UnDecorateSymbolNameW) wide = (void *)GetProcAddress(dbg, "UnDecorateSymbolNameW");
    __typeof__(&SymUnDName64) sym = (void *)GetProcAddress(dbg, "SymUnDName64");
    CHECK(ansi && wide && sym);
    __typeof__(sym) alias = (void *)GetProcAddress(dbg, "SymUnDName");
    __typeof__(sym) forwards[] = {alias, (void *)GetProcAddress(img, "SymUnDName"),
                                  (void *)GetProcAddress(img, "SymUnDName64")};
    __typeof__(ansi) img_ansi = (void *)GetProcAddress(img, "UnDecorateSymbolName");
    CHECK(alias == sym && img_ansi);
    CHECK(forwards[1] && forwards[1] == forwards[2]);

    const char name[] = "?add@math@@YAHHH@Z";
    const char decl[] = "int __cdecl math::add(int,int)";
    char a[80] = {0};
    CHECK(ansi(name, a, sizeof(a), UNDNAME_COMPLETE) == sizeof(decl) - 1);
    CHECK(strcmp(a, decl) == 0);
    memset(a, '!', sizeof(a));
    CHECK(img_ansi(name, a, sizeof(a), UNDNAME_COMPLETE) == sizeof(decl) - 1 && !strcmp(a, decl));
    memset(a, '!', sizeof(a));
    CHECK(ansi(name, a, 5, 0) == 4 && memcmp(a, "int \0!", 6) == 0);
    CHECK(!ansi(name, a, 0, 0) && !ansi(name, NULL, 5, 0));

    WCHAR w[11];
    memset(w, 0x5a, sizeof(w));
    CHECK(wide(L"?add@math@@YAHHH@Z", w, 10, UNDNAME_NAME_ONLY) == 9);
    CHECK(memcmp(w, L"math::add", 20) == 0 && w[10] == 0x5a5a);
    CHECK(wide(L"?add@math@@YAHHH@Z", w, 5, UNDNAME_COMPLETE) == 4);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && memcmp(w, L"int ", 10) == 0);

    IMAGEHLP_SYMBOL64_PACKAGE pkg = {0};
    pkg.sym.SizeOfStruct = sizeof(IMAGEHLP_SYMBOL64);
    pkg.sym.MaxNameLength = sizeof(name);
    memcpy((BYTE *)&pkg + offsetof(IMAGEHLP_SYMBOL64, Name), name, sizeof(name));
    CHECK(sym(&pkg.sym, a, sizeof(a)) == TRUE && strcmp(a, decl) == 0);
    CHECK(!sym(&pkg.sym, a, 1) && !a[0]);
    for (size_t i = 0; i < sizeof(forwards) / sizeof(*forwards); ++i) {
        memset(a, '!', sizeof(a));
        CHECK(forwards[i](&pkg.sym, a, sizeof(a)) == TRUE && !strcmp(a, decl));
        CHECK(!forwards[i](&pkg.sym, a, 1) && !a[0]);
    }
    CHECK(FreeLibrary(img) && FreeLibrary(dbg));
    puts("PASS dbghelp_undname");
    return 0;
}
