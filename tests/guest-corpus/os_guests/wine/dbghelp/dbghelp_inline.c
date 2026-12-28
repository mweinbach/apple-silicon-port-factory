#define PROBE_INLINE_SCOPE 1
#define PROBE_INLINE_COMPARE 1
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <dbghelp.h>

#define BASE UINT64_C(0x132c00000)
#define PC (BASE + 0x1200)
#define SESSION ((HANDLE)(uintptr_t)0x711119)
#define FRAME_INLINE 0x40000000ul
#define FRAME_REGULAR 0x80000000ul
#define BIND(f)                                             \
    __typeof__(&f) p_##f = (void *)GetProcAddress(dbg, #f); \
    CHECK(p_##f)
#define LOAD(fn, name, type)                     \
    type fn = (void *)GetProcAddress(dbg, name); \
    CHECK(fn)

_Static_assert(sizeof(IMAGEHLP_LINE64) == 40 && offsetof(IMAGEHLP_LINE64, Address) == 32, "line layout");
_Static_assert(sizeof(SYMBOL_INFO) == 88 && offsetof(SYMBOL_INFO, Name) == 84, "symbol layout");
_Static_assert(sizeof(SYMBOL_INFOW) == 88 && offsetof(SYMBOL_INFOW, Name) == 84, "wide symbol layout");

typedef DWORD(WINAPI *Depth)(HANDLE, DWORD64);
typedef DWORD(WINAPI *CompareTraces)(HANDLE, DWORD64, DWORD, DWORD64, DWORD64, DWORD64);
typedef BOOL(WINAPI *Trace)(HANDLE, DWORD64, DWORD, DWORD64, DWORD64, PDWORD, PDWORD);
typedef BOOL(WINAPI *LineA)(HANDLE, DWORD64, DWORD, DWORD64, PDWORD, PIMAGEHLP_LINE64);
typedef BOOL(WINAPI *LineW)(HANDLE, DWORD64, DWORD, DWORD64, PDWORD, PIMAGEHLP_LINEW64);
typedef BOOL(WINAPI *FrameA)(HANDLE, DWORD64, DWORD, PDWORD64, PSYMBOL_INFO);
typedef BOOL(WINAPI *FrameW)(HANDLE, DWORD64, DWORD, PDWORD64, PSYMBOL_INFOW);
typedef BOOL(WINAPI *IndexA)(HANDLE, DWORD64, DWORD, PSYMBOL_INFO);
typedef BOOL(WINAPI *IndexW)(HANDLE, DWORD64, DWORD, PSYMBOL_INFOW);

/* A self-contained MSF 7 PDB with two nested CodeView inline sites. */
enum { BLOCK = 512, PDB_SIZE = BLOCK * 10 };
static void put32(BYTE *at, DWORD v) {
    memcpy(at, &v, 4);
}
static void put16(BYTE *at, WORD v) {
    memcpy(at, &v, 2);
}
static DWORD record(BYTE *p, DWORD at, WORD kind, DWORD body, int types) {
    DWORD end = (at + 4 + body + 3) & ~3u;
    put16(p + at, (WORD)(end - at - 2));
    put16(p + at + 2, kind);
    if (types)
        for (DWORD pos = at + 4 + body; pos < end; ++pos)
            p[pos] = (BYTE)(0xf0 + end - pos);
    return end;
}
#ifdef PROBE_INLINE_SCOPE
static DWORD local(BYTE *p, DWORD at, DWORD type, WORD flags, const char *name) {
    DWORD n = (DWORD)strlen(name) + 1;
    put32(p + at + 4, type);
    put16(p + at + 8, flags);
    memcpy(p + at + 10, name, n);
    return record(p, at, 0x113e, 6 + n, 0);
}
#endif
static DWORD type_stream(BYTE *p, int ids) {
    put32(p, 20040203);
    put32(p + 4, 56);
    put32(p + 8, 0x1000);
    put32(p + 12, ids ? 0x1003 : 0x1002);
    put32(p + 20, UINT32_MAX);
    DWORD at = 56;
    if (ids) {
        memcpy(p + at + 8, "demo", 5);
        at = record(p, at, 0x1605, 9, 1);
        const char *names[] = {"leaf", "outer"};
        for (unsigned i = 0; i < 2; ++i) {
            DWORD n = (DWORD)strlen(names[i]) + 1;
            put32(p + at + 4, 0x1000);
            put32(p + at + 8, 0x1001);
            memcpy(p + at + 12, names[i], n);
            at = record(p, at, 0x1601, 8 + n, 1);
        }
    } else {
        at = record(p, at, 0x1201, 4, 1);
        put32(p + at + 4, 0x74);
        put32(p + at + 12, 0x1000);
        at = record(p, at, 0x1008, 12, 1);
    }
    put32(p + 16, at - 56);
    return at;
}
static DWORD procedure(BYTE *p) {
    put32(p, 4);
    DWORD top = 4;
    put32(p + top + 16, 64);
    put32(p + top + 28, 0x1001);
    put32(p + top + 32, 0x200);
    put16(p + top + 36, 1);
    memcpy(p + top + 39, "top", 4);
    DWORD outer = record(p, top, 0x1110, 39, 0);
    put32(p + outer + 4, top);
    put32(p + outer + 12, 0x1002);
    const BYTE first[] = {11, 0x20, 11, 0x24, 11, 0x28, 4, 4};
    memcpy(p + outer + 16, first, sizeof(first));
    DWORD inner = record(p, outer, 0x114d, 12 + sizeof(first), 0);
    put32(p + inner + 4, outer);
    put32(p + inner + 12, 0x1001);
    put32(p + inner + 16, 3);
    const BYTE second[] = {11, 0x24, 11, 0x24, 4, 4};
    memcpy(p + inner + 20, second, sizeof(second));
    DWORD at = record(p, inner, 0x115d, 16 + sizeof(second), 0);
#ifdef PROBE_INLINE_SCOPE
    at = local(p, at, 0x74, 0, "temp");
    at = local(p, at, 0x74, 4, "hidden");
    at = local(p, at, UINT32_MAX, 0, "invalid");
    DWORD block = at;
    put32(p + block + 4, inner);
    put32(p + block + 12, 4);
    put32(p + block + 16, 0x208);
    put16(p + block + 20, 1);
    at = record(p, block, 0x1103, 19, 0);
    at = local(p, at, 0x75, 0, "nested");
    put32(p + block + 8, at);
    at = record(p, at, 6, 0, 0);
#endif
    put32(p + inner + 8, at);
    at = record(p, at, 0x114e, 0, 0);
#ifdef PROBE_INLINE_SCOPE
    at = local(p, at, 0x23, 3, "input");
#endif
    put32(p + outer + 8, at);
    at = record(p, at, 0x114e, 0, 0);
    put32(p + top + 8, at);
    return record(p, at, 6, 0, 0);
}

static void make_pdb(BYTE *p) {
    memset(p, 0, PDB_SIZE);
    memcpy(p,
           "Microsoft C/C++ MSF 7.00\r\n\x1a"
           "DS\0\0\0",
           32);
    put32(p + 32, BLOCK);
    put32(p + 40, 10);
    put32(p + 44, 64);
    put32(p + 52, 1);
    put32(p + BLOCK, 2);
    BYTE *info = p + BLOCK * 3;
    put32(info, 20000404);
    put32(info + 8, 8);
    memset(info + 12, 4, 16);
    const DWORD named[] = {1, 2, 1, 1, 0, 0, 7};
    put32(info + 28, 7);
    memcpy(info + 32, "/names", 7);
    memcpy(info + 39, named, sizeof(named));
    DWORD tpi = type_stream(p + BLOCK * 4, 0);
    DWORD ipi = type_stream(p + BLOCK * 6, 1);
    BYTE *module = p + BLOCK * 8;
    DWORD symbols = procedure(module);
    const DWORD c13[] = {0xf4, 16,  1, 0, 10,   0,  0xf6,  44, 1,  0x1001, 8, 10, 1, 0, 0x1002,
                         0,    100, 1, 8, 0xf2, 32, 0x200, 1,  64, 0,      1, 20, 0, 70};
    memcpy(module + symbols, c13, sizeof(c13));
    BYTE *dbi = p + BLOCK * 5;
    put32(dbi, UINT32_MAX);
    put32(dbi + 4, 19990903);
    put32(dbi + 8, 8);
    put16(dbi + 12, 0xffff);
    put16(dbi + 16, 0xffff);
    put16(dbi + 20, 0xffff);
    put32(dbi + 24, 84);
    put32(dbi + 48, 12);
    put16(dbi + 58, 0x8664);
    put16(dbi + 98, 6);
    put32(dbi + 100, symbols);
    put32(dbi + 108, sizeof(c13));
    memcpy(dbi + 128, "test.obj\0test.obj", 18);
    memset(dbi + 148, 0xff, 12);
    put16(dbi + 158, 5);
    BYTE *sections = p + BLOCK * 7;
    memcpy(sections, ".text", 5);
    put32(sections + 8, 0x1000);
    put32(sections + 12, 0x1000);
    const char files[] = "\0main.cpp\0header.hpp";
    BYTE *strings = p + BLOCK * 9;
    put32(strings, 0xeffeeffe);
    put32(strings + 4, 1);
    put32(strings + 8, sizeof(files));
    memcpy(strings + 12, files, sizeof(files));
    const DWORD directory[] = {
        8, 0, 39 + sizeof(named), tpi, 160, ipi, 40, symbols + sizeof(c13), 12 + sizeof(files), 3, 4, 5, 6, 7,
        8, 9};
    memcpy(p + BLOCK * 2, directory, sizeof(directory));
}

#ifndef PROBE_INLINE_LINES_ONLY
/* SDK Index field. Some mingw headers use a different member name. */
static DWORD symbol_index(const BYTE *p) {
    DWORD v;
    memcpy(&v, p + 24, 4);
    return v;
}
#ifdef PROBE_INLINE_SCOPE
typedef BOOL(WINAPI *SetInline)(HANDLE, DWORD64, DWORD);
typedef struct {
    const char *name;
    DWORD owner, type, size, flags, index, count, errors;
} Expected;
static BOOL CALLBACK inspect_local(PSYMBOL_INFO sym, ULONG size, PVOID ctx) {
    Expected *e = ctx;
    if (!sym || size != e->size || sym->Size != size || sym->Tag != 7 || sym->ModBase != BASE ||
        sym->Address || sym->Register || sym->Value || sym->Scope != e->owner || sym->Flags != e->flags ||
        sym->TypeIndex != e->type || strcmp(sym->Name, e->name) || sym->NameLen != strlen(e->name)) {
        ++e->errors;
        return FALSE;
    }
    e->index = symbol_index((const BYTE *)sym);
    ++e->count;
    return TRUE;
}
#endif
#endif

static int exercise(const char *root, const char *pdb) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(dbg);
    BIND(SymInitialize);
    BIND(SymLoadModuleEx);
    BIND(SymUnloadModule64);
    BIND(SymCleanup);
    BIND(SymGetOptions);
    BIND(SymSetOptions);
    BIND(SymGetLineNext64);
    LOAD(depth, "SymAddrIncludeInlineTrace", Depth);
    LOAD(query, "SymQueryInlineTrace", Trace);
    LOAD(ansi, "SymGetLineFromInlineContext", LineA);
    LOAD(wide, "SymGetLineFromInlineContextW", LineW);
    CHECK(p_SymInitialize(SESSION, root, FALSE));
    DWORD old = p_SymGetOptions();
    p_SymSetOptions(old | SYMOPT_LOAD_LINES);
    CHECK(p_SymLoadModuleEx(SESSION, NULL, pdb, "probe", BASE, 0x4000, NULL, 0) == BASE);
    DWORD context = 0, count = 0;
    for (unsigned i = 0; i <= 16; ++i) {
        DWORD want = i == 16 ? 0 : i >= 4 && i < 12 ? 2 : 1;
        CHECK(depth(SESSION, PC + i) == want);
        CHECK(query(SESSION, PC, 0, 0, PC + i, &context, &count));
        CHECK(count == want && context == (want ? FRAME_INLINE : FRAME_REGULAR));
    }
#ifdef PROBE_INLINE_COMPARE
    LOAD(compare_traces, "SymCompareInlineTrace", CompareTraces);
    CHECK(compare_traces(SESSION, PC, FRAME_INLINE, BASE, PC + 12, BASE) == 1);
    CHECK(compare_traces(SESSION, PC + 3, FRAME_INLINE, BASE, PC + 4, BASE) == 2);
    CHECK(compare_traces(SESSION, PC + 11, FRAME_INLINE, BASE, PC + 12, BASE) == 3);
    CHECK(compare_traces(SESSION, PC + 15, 0, 0, PC + 16, 0) == 3);
    CHECK(compare_traces(SESSION, PC + 16, FRAME_REGULAR, 0, PC, 0) == 2);
    CHECK(!compare_traces(SESSION, PC + 4, FRAME_INLINE, BASE, PC + 16, BASE));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!compare_traces(SESSION, PC, FRAME_INLINE, BASE, PC + 4, 0));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!compare_traces(SESSION, PC, FRAME_INLINE, BASE, PC + 64, BASE));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);
#endif
    CHECK(!query(SESSION, PC - 1, 0, 0, PC + 9, &context, &count));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && !count && context == FRAME_REGULAR);
    CHECK(!query(SESSION, PC, FRAME_INLINE, 0, PC + 9, &context, &count));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED && !count && context == FRAME_REGULAR);
    CHECK(query(SESSION, PC, 0, PC, PC + 9, &context, &count) && count == 2);
    CHECK(context == FRAME_INLINE);
    DWORD disp = 0;
    IMAGEHLP_LINE64 line = {.SizeOfStruct = sizeof(line)};
    IMAGEHLP_LINEW64 line_w = {.SizeOfStruct = sizeof(line_w)};
    CHECK(ansi(SESSION, PC + 9, context, BASE, &disp, &line));
    CHECK(line.Address == PC + 8 && !line.Key && line.LineNumber == 12 && disp == 1);
    CHECK(!strcmp(line.FileName, "header.hpp") && !p_SymGetLineNext64(SESSION, &line));
    CHECK(wide(SESSION, PC + 9, context + 1, 0, &disp, &line_w));
    CHECK(line_w.Address == PC + 4 && !line_w.Key && line_w.LineNumber == 102 && disp == 5);
    CHECK(!wcscmp(line_w.FileName, L"main.cpp"));
    CHECK(!wide(SESSION, PC + 9, context + 2, 0, &disp, &line_w));
    CHECK(line_w.LineNumber == 102 && disp == 5);
    CHECK(ansi(SESSION, PC + 9, INLINE_FRAME_CONTEXT_IGNORE, 0, &disp, &line));
    CHECK(line.LineNumber == 70 && line.Key && disp == 9);

#ifndef PROBE_INLINE_LINES_ONLY
    LOAD(frame_a, "SymFromInlineContext", FrameA);
    LOAD(frame_w, "SymFromInlineContextW", FrameW);
    LOAD(index_a, "SymFromIndex", IndexA);
    LOAD(index_w, "SymFromIndexW", IndexW);
    BIND(SymGetTypeInfo);
    union {
        SYMBOL_INFO a;
        SYMBOL_INFOW w;
        BYTE b[320];
    } si;
    memset(&si, 0xcc, sizeof(si));
    si.a.SizeOfStruct = sizeof(SYMBOL_INFO);
    si.a.MaxNameLen = 64;
    DWORD64 offset = 0;
    CHECK(frame_a(SESSION, PC + 9, context, &offset, &si.a));
    CHECK(offset == 5 && si.a.Address == PC + 4 && si.a.ModBase == BASE && symbol_index(si.b));
    CHECK(si.a.Tag == 32 && si.a.TypeIndex == 0x1001 && !strcmp(si.a.Name, "demo::leaf"));
    DWORD inner = symbol_index(si.b), tag = 0;
    CHECK(p_SymGetTypeInfo(SESSION, BASE, si.a.TypeIndex, TI_GET_SYMTAG, &tag) && tag == 13);
    CHECK(frame_w(SESSION, PC + 9, context + 1, &offset, &si.w));
    CHECK(offset == 9 && si.w.Address == PC && symbol_index(si.b) && symbol_index(si.b) != inner);
    CHECK(si.w.Tag == 32 && si.w.TypeIndex == 0x1001 && !wcscmp(si.w.Name, L"demo::outer"));
    DWORD outer = symbol_index(si.b);
    CHECK(index_a(SESSION, BASE, inner, &si.a) && !strcmp(si.a.Name, "demo::leaf"));
    CHECK(symbol_index(si.b) == inner && si.a.TypeIndex == 0x1001 && si.a.Tag == 32);
    CHECK(index_w(SESSION, BASE, outer, &si.w) && !wcscmp(si.w.Name, L"demo::outer"));
    CHECK(symbol_index(si.b) == outer && si.w.TypeIndex == 0x1001 && si.w.Tag == 32);
#ifdef PROBE_INLINE_SCOPE
    LOAD(set_inline, "SymSetScopeFromInlineContext", SetInline);
    LOAD(scope_a, "SymGetScope", IndexA);
    LOAD(scope_w, "SymGetScopeW", IndexW);
    BIND(SymFromName);
    BIND(SymEnumSymbols);
    CHECK(set_inline(SESSION, PC + 9, context));
    Expected leaf = {"temp", inner, 0x74, 4, 0x80, 0, 0, 0};
    CHECK(p_SymEnumSymbols(SESSION, 0, "*", inspect_local, &leaf));
    CHECK(!leaf.errors && leaf.count == 1 && leaf.index && leaf.index != inner);
    CHECK(!p_SymFromName(SESSION, "input", &si.a));
    CHECK(!p_SymFromName(SESSION, "nested", &si.a));
    CHECK(!p_SymFromName(SESSION, "hidden", &si.a));
    CHECK(scope_w(SESSION, BASE, leaf.index, &si.w) && si.w.Scope == inner);
    CHECK(!wcscmp(si.w.Name, L"temp") && symbol_index(si.b) == leaf.index);
    CHECK(set_inline(SESSION, PC + 9, context + 1));
    Expected parent = {"input", outer, 0x23, 8, 0xc0, 0, 0, 0};
    CHECK(p_SymEnumSymbols(SESSION, 0, "*", inspect_local, &parent));
    CHECK(!parent.errors && parent.count == 1 && parent.index && parent.index != leaf.index);
    CHECK(!p_SymFromName(SESSION, "temp", &si.a));
    CHECK(!set_inline(SESSION, PC + 9, context + 2));
    CHECK(GetLastError() == ERROR_NOT_FOUND);
    CHECK(p_SymFromName(SESSION, "input", &si.a) && symbol_index(si.b) == parent.index);
    CHECK(set_inline(SESSION, PC, context));
    CHECK(p_SymFromName(SESSION, "input", &si.a) && symbol_index(si.b) == parent.index);
    CHECK(scope_a(SESSION, BASE, parent.index, &si.a) && si.a.Scope == outer);
    CHECK(!strcmp(si.a.Name, "input") && si.a.Flags == 0xc0);
    CHECK(set_inline(SESSION, PC + 5, context));
    CHECK(p_SymFromName(SESSION, "temp", &si.a) && symbol_index(si.b) == leaf.index);
    CHECK(index_a(SESSION, BASE, leaf.index, &si.a) && si.a.Scope == inner);
    CHECK(index_w(SESSION, BASE, parent.index, &si.w) && si.w.Scope == outer);
#endif
#endif
    CHECK(p_SymUnloadModule64(SESSION, BASE));
    CHECK(!depth(SESSION, PC + 9));
#ifndef PROBE_INLINE_LINES_ONLY
    CHECK(!index_a(SESSION, BASE, inner, &si.a));
#ifdef PROBE_INLINE_SCOPE
    CHECK(!scope_a(SESSION, BASE, leaf.index, &si.a));
    CHECK(!index_w(SESSION, BASE, parent.index, &si.w));
#endif
#endif
    p_SymSetOptions(old);
    CHECK(p_SymCleanup(SESSION) && FreeLibrary(dbg));
    return 0;
}
int main(void) {
    char root[MAX_PATH], pdb[MAX_PATH];
    DWORD n = GetTempPathA(sizeof(root), root);
    CHECK(n > 0 && n < sizeof(root));
    int count =
        snprintf(pdb, sizeof(pdb), "%sinline-%lu-%lu.pdb", root, GetCurrentProcessId(), GetTickCount());
    CHECK(count > 0 && (size_t)count < sizeof(pdb));
    static BYTE data[PDB_SIZE];
    make_pdb(data);
    HANDLE f = CreateFileA(pdb, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    BOOL ok = WriteFile(f, data, sizeof(data), &written, NULL);
    BOOL closed = CloseHandle(f);
    int result = (ok && closed && written == sizeof(data)) ? exercise(root, pdb) : 1;
    CHECK(DeleteFileA(pdb));
    CHECK(!result);
    puts("PASS dbghelp_inline");
    return 0;
}
