// Dynamic Win64 guest test for dbghelp.dll!SymSetSymWithAddr64 (batch 285).
// Exercises insertion into the guest module symbol store, conflict detection
// (ERROR_ALREADY_EXISTS), cross-API observability (SymGetSymFromAddr64,
// SymFromAddr, SymGetSymFromName64, SymFromName, SymGetSymNext64,
// SymDeleteSymbol), manual and virtual modules, truncation, unaligned and
// guarded/read-only buffers.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name)

#define G_SLMFLAG_VIRTUAL   0x00000001u
#define G_SYMFLAG_VIRTUAL   0x00001000u

typedef struct {
    DWORD SizeOfStruct;
    DWORD64 Address;
    DWORD Size;
    DWORD Flags;
    DWORD MaxNameLength;
    CHAR Name[1];
} G_IMAGEHLP_SYMBOL64;

typedef struct {
    ULONG SizeOfStruct;
    ULONG TypeIndex;
    ULONG64 Reserved[2];
    ULONG Index;
    ULONG Size;
    ULONG64 ModBase;
    ULONG Flags;
    ULONG64 Value;
    ULONG64 Address;
    ULONG Register;
    ULONG Scope;
    ULONG Tag;
    ULONG NameLen;
    ULONG MaxNameLen;
    CHAR Name[1];
} G_SYMBOL_INFO;

_Static_assert(sizeof(G_IMAGEHLP_SYMBOL64) == 32, "IMAGEHLP_SYMBOL64 size");
_Static_assert(offsetof(G_IMAGEHLP_SYMBOL64, Address) == 8, "Address offset");
_Static_assert(offsetof(G_IMAGEHLP_SYMBOL64, Size) == 16, "Size offset");
_Static_assert(offsetof(G_IMAGEHLP_SYMBOL64, Flags) == 20, "Flags offset");
_Static_assert(offsetof(G_IMAGEHLP_SYMBOL64, MaxNameLength) == 24, "MaxNameLength offset");
_Static_assert(offsetof(G_IMAGEHLP_SYMBOL64, Name) == 28, "Name offset");
_Static_assert(sizeof(G_SYMBOL_INFO) == 88, "SYMBOL_INFO size");
_Static_assert(offsetof(G_SYMBOL_INFO, ModBase) == 32, "ModBase offset");
_Static_assert(offsetof(G_SYMBOL_INFO, Address) == 56, "SYMBOL_INFO Address offset");
_Static_assert(offsetof(G_SYMBOL_INFO, MaxNameLen) == 80, "MaxNameLen offset");
_Static_assert(offsetof(G_SYMBOL_INFO, Name) == 84, "SYMBOL_INFO Name offset");

typedef BOOL (WINAPI *fn_SymInitialize)(HANDLE, LPCSTR, BOOL);
typedef BOOL (WINAPI *fn_SymCleanup)(HANDLE);
typedef DWORD64 (WINAPI *fn_SymLoadModule64)(HANDLE, HANDLE, LPCSTR, LPCSTR, DWORD64, DWORD);
typedef DWORD64 (WINAPI *fn_SymLoadModuleEx)(HANDLE, HANDLE, LPCSTR, LPCSTR, DWORD64, DWORD, PVOID, DWORD);
typedef BOOL (WINAPI *fn_SymAddSymbol)(HANDLE, DWORD64, LPCSTR, DWORD64, DWORD, DWORD);
typedef BOOL (WINAPI *fn_SymDeleteSymbol)(HANDLE, DWORD64, LPCSTR, DWORD64, DWORD);
typedef BOOL (WINAPI *fn_SymSetSymWithAddr64)(HANDLE, DWORD64, LPCSTR, G_IMAGEHLP_SYMBOL64 *);
typedef BOOL (WINAPI *fn_SymGetSymFromAddr64)(HANDLE, DWORD64, DWORD64 *, G_IMAGEHLP_SYMBOL64 *);
typedef BOOL (WINAPI *fn_SymFromAddr)(HANDLE, DWORD64, DWORD64 *, G_SYMBOL_INFO *);
typedef BOOL (WINAPI *fn_SymGetSymFromName64)(HANDLE, LPCSTR, G_IMAGEHLP_SYMBOL64 *);
typedef BOOL (WINAPI *fn_SymFromName)(HANDLE, LPCSTR, G_SYMBOL_INFO *);
typedef BOOL (WINAPI *fn_SymGetSymNext64)(HANDLE, G_IMAGEHLP_SYMBOL64 *);

static void init_legacy(BYTE *buf, size_t total, DWORD max_name, BYTE fill) {
    memset(buf, fill, total);
    DWORD sz = (DWORD)sizeof(G_IMAGEHLP_SYMBOL64);
    memcpy(buf, &sz, 4);
    memcpy(buf + 24, &max_name, 4);
}

static void init_syminfo(BYTE *buf, size_t total, DWORD max_name) {
    memset(buf, 0, total);
    DWORD sz = (DWORD)sizeof(G_SYMBOL_INFO);
    memcpy(buf, &sz, 4);
    memcpy(buf + 80, &max_name, 4);
}

static uint64_t rd64(const BYTE *buf, size_t off) {
    uint64_t v = 0;
    memcpy(&v, buf + off, 8);
    return v;
}

static uint32_t rd32(const BYTE *buf, size_t off) {
    uint32_t v = 0;
    memcpy(&v, buf + off, 4);
    return v;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(k32 != NULL && dbg != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dbg));

    GET(dbg, fn_SymInitialize, SymInitialize);
    GET(dbg, fn_SymCleanup, SymCleanup);
    GET(dbg, fn_SymLoadModule64, SymLoadModule64);
    GET(dbg, fn_SymLoadModuleEx, SymLoadModuleEx);
    GET(dbg, fn_SymAddSymbol, SymAddSymbol);
    GET(dbg, fn_SymDeleteSymbol, SymDeleteSymbol);
    GET(dbg, fn_SymSetSymWithAddr64, SymSetSymWithAddr64);
    GET(dbg, fn_SymGetSymFromAddr64, SymGetSymFromAddr64);
    GET(dbg, fn_SymFromAddr, SymFromAddr);
    GET(dbg, fn_SymGetSymFromName64, SymGetSymFromName64);
    GET(dbg, fn_SymFromName, SymFromName);
    GET(dbg, fn_SymGetSymNext64, SymGetSymNext64);

    HANDLE proc = (HANDLE)(uintptr_t)0x285A0001u;
    const DWORD64 BASE_VIRT = 0x0000000142850000ULL;
    const DWORD64 BASE_MANUAL = 0x0000000142860000ULL;
    const DWORD MOD_SIZE = 0x2000u;

    BYTE sym_buf[128], snap_buf[128], si_buf[160];

    /* 1. Pre-init validation order: NULL SymName -> ERROR_INVALID_PARAMETER;
     *    non-NULL SymName with uninitialized handle -> ERROR_INVALID_HANDLE. */
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0xA5);
    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x10, NULL, (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x10, "uninit", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    /* 2. Initialize session and register virtual + manual modules. */
    CHECK(pSymInitialize(proc, NULL, FALSE));
    CHECK(pSymLoadModuleEx(proc, NULL, "virt285.dll", "virt285", BASE_VIRT, MOD_SIZE, NULL, G_SLMFLAG_VIRTUAL) == BASE_VIRT);
    CHECK(pSymLoadModule64(proc, NULL, "manual285.dll", "manual285", BASE_MANUAL, MOD_SIZE) == BASE_MANUAL);

    /* Out-of-module address -> ERROR_MOD_NOT_FOUND. */
    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + MOD_SIZE, "oob", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_MOD_NOT_FOUND);

    /* 3. Conflict against an existing sized symbol -> ERROR_ALREADY_EXISTS, no output clobber. */
    CHECK(pSymAddSymbol(proc, BASE_VIRT, "existing_fn", BASE_VIRT + 0x100, 0x40, 0));
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0xA5);
    memcpy(snap_buf, sym_buf, sizeof(sym_buf));
    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x100, "dup_start", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(memcmp(sym_buf, snap_buf, sizeof(sym_buf)) == 0);

    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x120, "dup_mid", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(memcmp(sym_buf, snap_buf, sizeof(sym_buf)) == 0);

    /* 4. Positive insertion right after existing_fn, preserving LastError. */
    const DWORD64 target = BASE_VIRT + 0x140;
    SetLastError(0x1234u);
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0xCC);
    CHECK(pSymSetSymWithAddr64(proc, target, "added_285", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == 0x1234u);
    CHECK(rd64(sym_buf, 8) == target);
    CHECK(rd32(sym_buf, 16) == 0u);
    CHECK(rd32(sym_buf, 20) == G_SYMFLAG_VIRTUAL);
    CHECK(strcmp((const char *)(sym_buf + 28), "added_285") == 0);

    /* Duplicate at the same address fails without touching output. */
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0x5A);
    memcpy(snap_buf, sym_buf, sizeof(sym_buf));
    CHECK(!pSymSetSymWithAddr64(proc, target, "second_285", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(memcmp(sym_buf, snap_buf, sizeof(sym_buf)) == 0);

    /* 5. Cross-API observability on the existing guest module symbol store. */
    DWORD64 disp = 0xDEADULL;
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0);
    CHECK(pSymGetSymFromAddr64(proc, target, &disp, (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(disp == 0ULL && rd64(sym_buf, 8) == target);
    CHECK(strcmp((const char *)(sym_buf + 28), "added_285") == 0);

    disp = 0xBEEFULL;
    init_syminfo(si_buf, sizeof(si_buf), 64);
    CHECK(pSymFromAddr(proc, target, &disp, (G_SYMBOL_INFO *)si_buf));
    CHECK(disp == 0ULL && rd64(si_buf, 32) == BASE_VIRT && rd64(si_buf, 56) == target);
    CHECK(strcmp((const char *)(si_buf + 84), "added_285") == 0);

    init_legacy(sym_buf, sizeof(sym_buf), 64, 0);
    CHECK(pSymGetSymFromName64(proc, "virt285!added_285", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(rd64(sym_buf, 8) == target);

    init_syminfo(si_buf, sizeof(si_buf), 64);
    CHECK(pSymFromName(proc, "added_285", (G_SYMBOL_INFO *)si_buf));
    CHECK(rd64(si_buf, 56) == target);

    init_legacy(sym_buf, sizeof(sym_buf), 64, 0);
    DWORD64 prev_addr = BASE_VIRT + 0x100;
    memcpy(sym_buf + 8, &prev_addr, 8);
    CHECK(pSymGetSymNext64(proc, (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(rd64(sym_buf, 8) == target);
    CHECK(strcmp((const char *)(sym_buf + 28), "added_285") == 0);

    /* Delete then re-register at the same address. */
    CHECK(pSymDeleteSymbol(proc, BASE_VIRT, "added_285", target, 0));
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0);
    CHECK(pSymSetSymWithAddr64(proc, target, "replaced_285", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(strcmp((const char *)(sym_buf + 28), "replaced_285") == 0);

    /* Manual SymLoadModule64 module with no prior Store. */
    const DWORD64 manual_addr = BASE_MANUAL + 0x200;
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0);
    CHECK(pSymSetSymWithAddr64(proc, manual_addr, "manual_sym", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(rd64(sym_buf, 8) == manual_addr);
    CHECK(strcmp((const char *)(sym_buf + 28), "manual_sym") == 0);

    disp = 0xCAFEULL;
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0);
    CHECK(pSymGetSymFromAddr64(proc, manual_addr, &disp, (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(disp == 0ULL && strcmp((const char *)(sym_buf + 28), "manual_sym") == 0);

    /* 6. Bad names, bad outputs, guard pages, read-only output, unaligned pointers, truncation. */
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0);
    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x20, "", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x20, "bad_out", NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    DWORD small_sz = 16u;
    memcpy(sym_buf, &small_sz, 4);
    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x20, "bad_out", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old = 0;
    CHECK(pages && VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old));

    /* Unterminated name hitting guard page fails without mutating the store. */
    memset(pages + 0x3FFC, 'x', 4);
    init_legacy(sym_buf, sizeof(sym_buf), 64, 0);
    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x20, (LPCSTR)(pages + 0x3FFC), (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    /* Output straddling into guard page fails without mutating the store. */
    DWORD full_sz = (DWORD)sizeof(G_IMAGEHLP_SYMBOL64);
    memcpy(pages + 0x3FF0, &full_sz, 4);
    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x20, "straddle", (G_IMAGEHLP_SYMBOL64 *)(void *)(pages + 0x3FF0)));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    /* Valid name ending right before guard page + unaligned output succeeds. */
    memcpy(pages + 0x3FFB, "edge", 5);
    BYTE *unaligned = pages + 1;
    init_legacy(unaligned, 48, 16, 0xEE);
    CHECK(pSymSetSymWithAddr64(proc, BASE_VIRT + 0x20, (LPCSTR)(pages + 0x3FFB), (G_IMAGEHLP_SYMBOL64 *)(void *)unaligned));
    CHECK(rd64(unaligned, 8) == BASE_VIRT + 0x20);
    CHECK(strcmp((const char *)(unaligned + 28), "edge") == 0);

    /* Read-only output fails without mutating the store. */
    CHECK(VirtualProtect(pages, 0x4000, PAGE_READONLY, &old));
    CHECK(!pSymSetSymWithAddr64(proc, BASE_VIRT + 0x30, "ro_fail", (G_IMAGEHLP_SYMBOL64 *)(void *)unaligned));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    /* Truncation (MaxNameLength = 5) succeeds at BASE_VIRT + 0x30, proving ro_fail did not insert. */
    init_legacy(sym_buf, sizeof(sym_buf), 5, 0x77);
    CHECK(pSymSetSymWithAddr64(proc, BASE_VIRT + 0x30, "abcdefgh", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(memcmp(sym_buf + 28, "abcd\0", 5) == 0 && sym_buf[33] == 0x77);

    /* Zero MaxNameLength populates header without touching Name. */
    init_legacy(sym_buf, sizeof(sym_buf), 0, 0x66);
    CHECK(pSymSetSymWithAddr64(proc, BASE_VIRT + 0x40, "zero_cap", (G_IMAGEHLP_SYMBOL64 *)sym_buf));
    CHECK(rd64(sym_buf, 8) == BASE_VIRT + 0x40 && sym_buf[28] == 0x66);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(pSymCleanup(proc));
    puts("PASS zero_addr285");
    return 0;
}
