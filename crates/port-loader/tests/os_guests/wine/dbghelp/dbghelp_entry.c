#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <dbghelp.h>

/* All data is synthetic, local and non-executable. Opaque DbgHelp token
 * and a virtual module suffice, with no process or thread handles. */
#define SESSION ((HANDLE)(UINT_PTR)0x2bd12365)
#define CTX UINT64_C(0xbfac012391554433)
#define BIND(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dbg, #name); \
    CHECK(p_##name)
typedef PVOID(CALLBACK *Entry)(HANDLE, DWORD64, ULONG64);
typedef BOOL(WINAPI *RegisterEntry)(HANDLE, Entry, ULONG64);
_Static_assert(offsetof(STACKFRAME64, FuncTableEntry) == 80, "frame prefix");
static BYTE module[0x600], unaligned[14];
static DWORD calls, bad, mode;
static __typeof__(&SymGetModuleBase64) module_base;
static __typeof__(&SymCleanup) cleanup;
#define BASE ((DWORD64)(UINT_PTR) & module[0])
static PVOID CALLBACK get_entry(HANDLE process, DWORD64 pc, ULONG64 ctx) {
    ++calls;
    if (process != SESSION || ctx != CTX || pc != BASE + 0x34 || module_base(process, pc) != BASE) {
        bad = __LINE__;
        return NULL;
    }
    if (mode == 1)
        return NULL;
    if (mode == 2)
        return (PVOID)(UINT_PTR)1;
    if (mode == 3 && !cleanup(process)) {
        bad = __LINE__;
        return NULL;
    }
    return unaligned + 1;
}
static __typeof__(&StackWalk64) walk;
static int lookup(int expected) {
    BYTE raw[sizeof(STACKFRAME64) + 128];
    memset(raw, 0x55, sizeof raw);
    STACKFRAME64 f;
    memset(&f, 0, sizeof f);
    DWORD64 stack[8] = {BASE + 0x115, 0, BASE + 0x222};
    f.AddrPC.Offset = BASE + 0x34;
    f.AddrStack.Offset = (DWORD64)(UINT_PTR)stack;
    f.AddrPC.Mode = f.AddrStack.Mode = AddrModeFlat;
    memcpy(raw + 1, &f, sizeof f);
    CHECK(walk(IMAGE_FILE_MACHINE_AMD64, SESSION, NULL, (STACKFRAME64 *)(raw + 1), NULL, NULL, NULL, NULL,
               NULL));
    memcpy(&f, raw + 1, sizeof f);
    CHECK(raw[0] == 0x55 && raw[sizeof(raw) - 1] == 0x55 && !bad);
    CHECK(f.FuncTableEntry == (expected ? (PVOID)(unaligned + 1) : NULL));
    CHECK(f.AddrReturn.Offset == (expected ? stack[2] : stack[0]));
    return 0;
}
int main(void) {
    HMODULE dbg = LoadLibraryA("dbghelp.dll"), img = LoadLibraryA("imagehlp.dll");
    CHECK(dbg && img);
    BIND(SymInitialize);
    BIND(SymLoadModuleEx);
    BIND(SymGetModuleBase64);
    BIND(SymCleanup);
    BIND(StackWalk64);
    walk = p_StackWalk64;
    module_base = p_SymGetModuleBase64;
    cleanup = p_SymCleanup;
    RegisterEntry reg = (void *)GetProcAddress(dbg, "SymRegisterFunctionEntryCallback64");
    RegisterEntry other = (void *)GetProcAddress(img, "SymRegisterFunctionEntryCallback64");
    CHECK(reg && other);
    CHECK((void *)reg == (void *)GetProcAddress(dbg, "SymRegisterFunctionEntryCallback"));
    CHECK((void *)other == (void *)GetProcAddress(img, "SymRegisterFunctionEntryCallback"));
    CHECK(!reg(SESSION, get_entry, CTX) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(p_SymInitialize(SESSION, ".", FALSE));
    CHECK(p_SymLoadModuleEx(SESSION, NULL, "local.dll", "local", BASE, sizeof module, NULL,
                            SLMFLAG_VIRTUAL) == BASE);
    CHECK(!lookup(0) && !calls);
    /* Version 1, ALLOC_SMALL 16, 4 prolog bytes. */
    const BYTE info[] = {1, 4, 1, 0, 4, 0x12, 0, 0};
    const DWORD rf[] = {0x20, 0x90, 0x300};
    memcpy(module + 0x300, info, sizeof info);
    memcpy(unaligned + 1, rf, sizeof rf);
    CHECK(other(SESSION, get_entry, CTX));
    CHECK(!reg(SESSION, (Entry)(UINT_PTR)1, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!lookup(1) && calls);
    for (mode = 1; mode <= 2; ++mode)
        CHECK(!lookup(0));
    mode = 0;
    CHECK(reg(SESSION, get_entry, CTX));
    DWORD before = calls;
    CHECK(!lookup(1) && calls > before);
    mode = 3;
    CHECK(!lookup(0));
    CHECK(p_SymInitialize(SESSION, ".", FALSE));
    before = calls;
    CHECK(!lookup(0) && calls == before);
    CHECK(cleanup(SESSION));
    CHECK(FreeLibrary(img) && FreeLibrary(dbg));
    puts("PASS dbghelp_entry");
    return 0;
}
