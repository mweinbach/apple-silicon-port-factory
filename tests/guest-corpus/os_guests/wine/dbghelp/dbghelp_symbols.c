#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <dbghelp.h>

/* These are deliberately opaque DbgHelp session tokens and module addresses.
 * No process query or image read is needed for a virtual module. */
#define BASE UINT64_C(0x1324670000)
#define SESSION ((HANDLE)(UINT_PTR)0x7fa11123)
#define BIND(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dbg, #name); \
    CHECK(p_##name)
#define ALIAS(alias, name) CHECK((void *)GetProcAddress(dbg, #alias) == (void *)p_##name)
_Static_assert(offsetof(SYMBOL_INFO, info) == 24, "MinGW Index field");
_Static_assert(sizeof(SYMBOL_INFO) == 88, "symbol size");
_Static_assert(offsetof(SYMBOL_INFO, Name) == 84, "symbol name");
_Static_assert(offsetof(IMAGEHLP_SYMBOL64, Name) == 28, "old symbol name");
_Static_assert(offsetof(IMAGEHLP_MODULEW64, PdbSig) == 3200, "module signature");
typedef BOOL(WINAPI *EnumProcesses)(BOOL(CALLBACK *)(HANDLE, PVOID), PVOID);
typedef BOOL(WINAPI *FromInlineA)(HANDLE, DWORD64, ULONG, PDWORD64, PSYMBOL_INFO);
typedef BOOL(WINAPI *FromInlineW)(HANDLE, DWORD64, ULONG, PDWORD64, PSYMBOL_INFOW);

struct visit {
    DWORD count, errors, first, last;
    BOOL stop, cleanup;
    __typeof__(&SymUnloadModule64) unload;
};
static DWORD option_events;
static __typeof__(&SymGetOptions) options;

static BOOL CALLBACK process_visitor(HANDLE handle, PVOID context) {
    if (handle != SESSION)
        return TRUE;
    ++*(DWORD *)context;
    return FALSE;
}
static BOOL CALLBACK option_callback(HANDLE h, ULONG code, ULONG64 data, ULONG64 ctx) {
    (void)data;
    if (h == SESSION && ctx == UINT64_C(0x11ffeeddccbb) && code == CBA_SET_OPTIONS &&
        (options() & SYMOPT_CASE_INSENSITIVE))
        ++option_events;
    return FALSE;
}
static BOOL check_entry(struct visit *v, DWORD64 addr, ULONG size, int name_matches) {
    if (!name_matches || !((addr == BASE + 0x20 && size == 9) || (addr == BASE + 0x80 && size == 3)))
        ++v->errors;
    if (!v->count)
        v->first = (DWORD)(addr - BASE);
    v->last = (DWORD)(addr - BASE);
    ++v->count;
    if (v->cleanup) {
        v->cleanup = FALSE;
        if (!v->unload(SESSION, BASE))
            ++v->errors;
    }
    return !v->stop;
}
static BOOL CALLBACK info_a(PSYMBOL_INFO sym, ULONG size, PVOID ctx) {
    return check_entry(ctx, sym->Address, size,
                       sym->ModBase == BASE && (sym->Flags & SYMFLAG_VIRTUAL) &&
                           (!strcmp(sym->Name, "first") || !strcmp(sym->Name, "second")));
}
static BOOL CALLBACK info_w(PSYMBOL_INFOW sym, ULONG size, PVOID ctx) {
    return check_entry(ctx, sym->Address, size,
                       sym->ModBase == BASE && (sym->Flags & SYMFLAG_VIRTUAL) &&
                           (!wcscmp(sym->Name, L"first") || !wcscmp(sym->Name, L"second")));
}
static BOOL CALLBACK old_a(PCSTR name, DWORD64 address, ULONG size, PVOID ctx) {
    return check_entry(ctx, address, size, !strcmp(name, "first") || !strcmp(name, "second"));
}
static BOOL CALLBACK old_w(PCWSTR name, DWORD64 address, ULONG size, PVOID ctx) {
    return check_entry(ctx, address, size, !wcscmp(name, L"first") || !wcscmp(name, L"second"));
}
int main(void) {
    HMODULE dbg = LoadLibraryA("dbghelp.dll");
    HMODULE img = LoadLibraryA("imagehlp.dll");
    CHECK(dbg && img);
    BIND(SymInitialize);
    BIND(SymCleanup);
    BIND(SymLoadModuleEx);
    BIND(SymUnloadModule64);
    BIND(SymGetOptions);
    BIND(SymSetOptions);
    BIND(SymRegisterCallback64);
    BIND(SymRegisterCallbackW64);
    ALIAS(SymRegisterCallback, SymRegisterCallback64);
    BIND(SymAddSymbol);
    BIND(SymAddSymbolW);
    BIND(SymDeleteSymbol);
    BIND(SymDeleteSymbolW);
    BIND(SymFromName);
    BIND(SymFromNameW);
    BIND(SymFromAddr);
    BIND(SymFromAddrW);
    BIND(SymFromIndex);
    BIND(SymFromIndexW);
    BIND(SymGetSymFromName64);
    BIND(SymGetSymNext64);
    BIND(SymGetSymPrev64);
    ALIAS(SymGetSymFromName, SymGetSymFromName64);
    ALIAS(SymGetSymNext, SymGetSymNext64);
    ALIAS(SymGetSymPrev, SymGetSymPrev64);
    BIND(SymNext);
    BIND(SymNextW);
    BIND(SymPrev);
    BIND(SymPrevW);
    BIND(SymEnumSymbols);
    BIND(SymEnumSymbolsW);
    BIND(SymEnumSymbolsForAddr);
    BIND(SymEnumSymbolsForAddrW);
    BIND(SymSearch);
    BIND(SymSearchW);
    BIND(SymEnumerateSymbols64);
    BIND(SymEnumerateSymbolsW64);
    ALIAS(SymEnumerateSymbols, SymEnumerateSymbols64);
    ALIAS(SymEnumerateSymbolsW, SymEnumerateSymbolsW64);
    EnumProcesses enumerate = (void *)GetProcAddress(dbg, "SymEnumProcesses");
    FromInlineA from_inline_a = (void *)GetProcAddress(dbg, "SymFromInlineContext");
    FromInlineW from_inline_w = (void *)GetProcAddress(dbg, "SymFromInlineContextW");
    __typeof__(&SymFromName) image_from_name = (void *)GetProcAddress(img, "SymFromName");
    CHECK(enumerate && from_inline_a && from_inline_w && image_from_name);
    options = p_SymGetOptions;
    CHECK(!p_SymRegisterCallback64(SESSION, option_callback, 0));
    CHECK(p_SymInitialize(SESSION, ".", FALSE));
    DWORD old = options();
    CHECK(p_SymRegisterCallbackW64(SESSION, option_callback, UINT64_C(0x11ffeeddccbb)));
    CHECK(p_SymSetOptions(SYMOPT_CASE_INSENSITIVE) == SYMOPT_CASE_INSENSITIVE && option_events == 1);
    CHECK(p_SymRegisterCallback64(SESSION, NULL, 0));
    DWORD found = 0;
    CHECK(enumerate(process_visitor, &found) && found == 1);
    CHECK(p_SymLoadModuleEx(SESSION, NULL, "atlas.dll", "alt", BASE, 0x1000, NULL, SLMFLAG_VIRTUAL) == BASE);
    CHECK(p_SymAddSymbolW(SESSION, BASE, L"second", BASE + 0x80, 3, 0));
    CHECK(p_SymAddSymbol(SESSION, BASE, "first", BASE + 0x20, 9, 0));
    CHECK(!p_SymAddSymbol(SESSION, BASE, "outside", BASE + 0x1000, 7, 0));
    SYMBOL_INFO_PACKAGE a = {0};
    struct {
        SYMBOL_INFOW siw;
        WCHAR extra[MAX_SYM_NAME + 1];
    } w = {0};
    a.si.SizeOfStruct = sizeof(a.si);
    a.si.MaxNameLen = MAX_SYM_NAME;
    w.siw.SizeOfStruct = sizeof(w.siw);
    w.siw.MaxNameLen = MAX_SYM_NAME;
    CHECK(image_from_name(SESSION, "alt!FIRST", &a.si) && a.si.Address == BASE + 0x20);
    CHECK(p_SymFromName(SESSION, "atlas!first", &a.si) && !strcmp(a.si.Name, "first"));
    ULONG first = a.si.info;
    CHECK(first && a.si.Size == 9 && a.si.Tag == 26 && (a.si.Flags & SYMFLAG_VIRTUAL));
    CHECK(p_SymNext(SESSION, &a.si) && a.si.Address == BASE + 0x80);
    CHECK(!p_SymNext(SESSION, &a.si));
    CHECK(p_SymPrev(SESSION, &a.si) && a.si.info == first);
    CHECK(p_SymFromNameW(SESSION, L"SECOND", &w.siw) && w.siw.Address == BASE + 0x80);
    CHECK(p_SymPrevW(SESSION, &w.siw) && w.siw.info == first);
    CHECK(p_SymNextW(SESSION, &w.siw) && !wcscmp(w.siw.Name, L"second"));
    CHECK(p_SymFromIndexW(SESSION, BASE, first, &w.siw) && !wcscmp(w.siw.Name, L"first"));
    CHECK(p_SymFromIndex(SESSION, BASE, first, &a.si) && !strcmp(a.si.Name, "first"));
    DWORD64 offset = 0;
    CHECK(p_SymFromAddr(SESSION, BASE + 0x28, &offset, &a.si) && offset == 8);
    CHECK(!p_SymFromAddr(SESSION, BASE + 0x29, &offset, &a.si));
    CHECK(p_SymFromAddrW(SESSION, BASE + 0x81, &offset, &w.siw) && offset == 1);
    CHECK(from_inline_a(SESSION, BASE + 0x22, 0xffffffffu, &offset, &a.si) && offset == 2);
    CHECK(from_inline_w(SESSION, BASE + 0x24, 0x80000000u, &offset, &w.siw) && offset == 4);
    CHECK(!from_inline_a(SESSION, BASE + 0x20, 0x40000000u, &offset, &a.si));
    IMAGEHLP_SYMBOL64_PACKAGE legacy = {0};
    legacy.sym.SizeOfStruct = sizeof(legacy.sym);
    legacy.sym.MaxNameLength = MAX_SYM_NAME;
    CHECK(p_SymGetSymFromName64(SESSION, "first", &legacy.sym));
    CHECK(p_SymGetSymNext64(SESSION, &legacy.sym) && legacy.sym.Address == BASE + 0x80);
    CHECK(p_SymGetSymPrev64(SESSION, &legacy.sym) && legacy.sym.Address == BASE + 0x20);
    struct visit v = {0};
    CHECK(p_SymEnumSymbols(SESSION, 0, "AL*!F?R*", info_a, &v) && v.count == 1 && v.last == 0x20);
    CHECK(p_SymEnumSymbolsW(SESSION, BASE, L"Sec*", info_w, &v) && v.count == 2 && v.last == 0x80);
    CHECK(p_SymEnumSymbolsForAddr(SESSION, BASE + 0x28, info_a, &v) && v.count == 3 && v.last == 0x20);
    CHECK(p_SymEnumSymbolsForAddrW(SESSION, BASE + 0x81, info_w, &v) && v.count == 4 && v.last == 0x80);
    CHECK(p_SymSearch(SESSION, BASE, first, 26, "*", BASE + 0x21, info_a, &v, SYMSEARCH_GLOBALSONLY));
    CHECK(v.count == 5 && v.last == 0x20);
    CHECK(p_SymSearchW(SESSION, BASE, 0, 26, L"S*", 0, info_w, &v, SYMSEARCH_GLOBALSONLY));
    CHECK(v.count == 6 && v.last == 0x80);
    CHECK(!p_SymSearch(SESSION, BASE, 0, 0, NULL, 0, info_a, &v, 2));
    v.stop = TRUE;
    CHECK(p_SymEnumerateSymbols64(SESSION, BASE, old_a, &v) && v.count == 7);
    CHECK(p_SymEnumerateSymbolsW64(SESSION, BASE, old_w, &v) && v.count == 8 && !v.errors);
    CHECK(p_SymDeleteSymbolW(SESSION, BASE, L"first", BASE + 0x20, 0));
    CHECK(p_SymDeleteSymbol(SESSION, BASE, NULL, BASE + 0x80, 0));
    CHECK(!p_SymFromIndex(SESSION, BASE, first, &a.si));
    CHECK(p_SymAddSymbol(SESSION, BASE, "first", BASE + 0x20, 9, 0));
    CHECK(p_SymAddSymbol(SESSION, BASE, "second", BASE + 0x80, 3, 0));
    v.stop = FALSE;
    v.cleanup = TRUE;
    v.unload = p_SymUnloadModule64;
    CHECK(p_SymEnumSymbols(SESSION, BASE, NULL, info_a, &v) && v.count == 10 && !v.errors);
    CHECK(!p_SymFromName(SESSION, "first", &a.si));
    CHECK(p_SymCleanup(SESSION));
    p_SymSetOptions(old);
    CHECK(FreeLibrary(img) && FreeLibrary(dbg));
    puts("PASS dbghelp_symbols");
    return 0;
}
