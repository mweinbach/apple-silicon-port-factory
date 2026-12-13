#define PROBE_TYPE_INFO_EX 1
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <dbghelp.h>

_Static_assert(sizeof(SYMBOL_INFO) == 88 && offsetof(SYMBOL_INFO, Name) == 84, "SYMBOL_INFO");
_Static_assert(sizeof(SYMBOL_INFOW) == 88 && offsetof(SYMBOL_INFOW, Name) == 84, "SYMBOL_INFOW");
_Static_assert(offsetof(TI_FINDCHILDREN_PARAMS, ChildId) == 8, "TI_FINDCHILDREN_PARAMS");

#define SESSION ((HANDLE)(uintptr_t)0x712084)
#define BASE UINT64_C(0x145670000)
#define BIND(f)                                             \
    __typeof__(&f) p_##f = (void *)GetProcAddress(dbg, #f); \
    CHECK(p_##f)
#define INFO(id, what, out) p_SymGetTypeInfo(SESSION, BASE, id, what, out)

#ifdef PROBE_TYPE_INFO_EX
/* IMAGEHLP_GET_TYPE_INFO_PARAMS layout from the Windows SDK. */
typedef struct {
    ULONG SizeOfStruct, Flags, NumIds;
    PULONG TypeIds;
    ULONG64 TagFilter;
    ULONG NumReqs;
    IMAGEHLP_SYMBOL_TYPE_INFO *ReqKinds;
    PULONG_PTR ReqOffsets;
    PULONG ReqSizes;
    ULONG_PTR ReqStride, BufferSize;
    PVOID Buffer;
    ULONG EntriesMatched, EntriesFilled;
    ULONG64 TagsFound, AllReqsValid;
    ULONG NumReqsValid;
    PULONG64 ReqsValid;
} Batch;
typedef BOOL(WINAPI *BatchQuery)(HANDLE, DWORD64, Batch *);
_Static_assert(sizeof(Batch) == 128 && offsetof(Batch, EntriesMatched) == 88, "type batch layout");
_Static_assert(offsetof(Batch, ReqsValid) == 120, "type batch validity");
#endif

/* TPI only. No C13 records, PE file or process memory at BASE. */
enum { BLOCK = 512, PDB_SIZE = BLOCK * 6, PROBE = 0x1002, STATE = 0x1004 };
static void put32(BYTE *at, DWORD v) {
    memcpy(at, &v, 4);
}
static void put16(BYTE *at, WORD v) {
    memcpy(at, &v, 2);
}
struct stream {
    BYTE *p;
    DWORD at;
};
static void word(struct stream *s, WORD v) {
    put16(s->p + s->at, v);
    s->at += 2;
}
static void dword(struct stream *s, DWORD v) {
    put32(s->p + s->at, v);
    s->at += 4;
}
static void text(struct stream *s, const char *str) {
    size_t n = strlen(str) + 1;
    memcpy(s->p + s->at, str, n);
    s->at += (DWORD)n;
}
static void align_record(struct stream *s) {
    unsigned pad = (4 - s->at % 4) % 4;
    while (pad)
        s->p[s->at++] = (BYTE)(0xf0 + pad--);
}
static DWORD begin(struct stream *s, WORD leaf) {
    DWORD start = s->at;
    word(s, 0);
    word(s, leaf);
    return start;
}
static void finish(struct stream *s, DWORD start) {
    align_record(s);
    put16(s->p + start, (WORD)(s->at - start - 2));
}
static void member(struct stream *s, DWORD type, WORD offset, const char *name) {
    word(s, 0x150d);
    word(s, 3);
    dword(s, type);
    word(s, offset);
    text(s, name);
    align_record(s);
}
static void make_pdb(BYTE *p) {
    memset(p, 0, PDB_SIZE);
    memcpy(p,
           "Microsoft C/C++ MSF 7.00\r\n\x1a"
           "DS\0\0\0",
           32);
    put32(p + 32, BLOCK);
    put32(p + 40, 6);
    put32(p + 44, 32);
    put32(p + 52, 1);
    put32(p + BLOCK, 2);
    BYTE *info = p + BLOCK * 3;
    put32(info, 20000404);
    put32(info + 8, 3);
    memset(info + 12, 0x77, 16);
    BYTE *tpi = p + BLOCK * 4;
    put32(tpi, 20040203);
    put32(tpi + 4, 56);
    put32(tpi + 8, 0x1000);
    put32(tpi + 12, STATE + 1);
    put32(tpi + 20, UINT32_MAX);
    struct stream s = {tpi, 56};
    DWORD start = begin(&s, 0x1503); /* int[3] */
    dword(&s, 0x74);
    dword(&s, 0x23);
    word(&s, 12);
    text(&s, "");
    finish(&s, start);
    start = begin(&s, 0x1203);
    member(&s, 0x74, 0, "tag");
    member(&s, 0x1000, 4, "data");
    finish(&s, start);
    start = begin(&s, 0x1505); /* struct Probe */
    word(&s, 2);
    word(&s, 0);
    dword(&s, 0x1001);
    dword(&s, 0);
    dword(&s, 0);
    word(&s, 16);
    text(&s, "Probe");
    finish(&s, start);
    start = begin(&s, 0x1203);
    word(&s, 0x1502);
    word(&s, 3);
    word(&s, 0x8003);
    dword(&s, (DWORD)-7);
    text(&s, "Off");
    align_record(&s);
    word(&s, 0x1502);
    word(&s, 3);
    word(&s, 1);
    text(&s, "On");
    finish(&s, start);
    start = begin(&s, 0x1507); /* enum State : int */
    word(&s, 2);
    word(&s, 0);
    dword(&s, 0x74);
    dword(&s, 0x1003);
    text(&s, "State");
    finish(&s, start);
    put32(tpi + 16, s.at - 56);
    BYTE *dbi = p + BLOCK * 5;
    put32(dbi, UINT32_MAX);
    put32(dbi + 4, 19990903);
    put32(dbi + 8, 3);
    put16(dbi + 12, 0xffff);
    put16(dbi + 16, 0xffff);
    put16(dbi + 20, 0xffff);
    put16(dbi + 58, 0x8664);
    DWORD directory[] = {4, 0, 28, s.at, 64, 3, 4, 5};
    memcpy(p + BLOCK * 2, directory, sizeof(directory));
}

struct logbook {
    unsigned count, seen, errors, stop;
    __typeof__(&SymUnloadModule64) unload;
    BOOL unloaded;
};
static BOOL capture(struct logbook *log, DWORD index, ULONG size, BOOL valid) {
    if (!valid || (index != PROBE && index != STATE) || size != (index == PROBE ? 16U : 4U))
        ++log->errors;
    log->seen |= index == PROBE ? 1 : 2;
    if (++log->count == 1 && log->unload)
        log->unloaded = log->unload(SESSION, BASE);
    return !log->stop;
}
static BOOL CALLBACK collect(PSYMBOL_INFO si, ULONG size, PVOID ctx) {
    BOOL valid = si->ModBase == BASE && si->SizeOfStruct == 88 && si->Size == size && si->NameLen == 5 &&
                 !strcmp(si->Name, si->TypeIndex == PROBE ? "Probe" : "State");
    return capture(ctx, si->TypeIndex, size, valid);
}
static BOOL CALLBACK collect_w(PSYMBOL_INFOW si, ULONG size, PVOID ctx) {
    BOOL valid = si->ModBase == BASE && si->SizeOfStruct == 88 && si->Size == size && si->NameLen == 5 &&
                 !wcscmp(si->Name, si->TypeIndex == PROBE ? L"Probe" : L"State");
    return capture(ctx, si->TypeIndex, size, valid);
}

static int exercise(const char *root, const char *pdb) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    HMODULE img = LoadLibraryW(L"imagehlp.dll");
    CHECK(dbg && img);
    BIND(SymInitialize);
    BIND(SymLoadModuleEx);
    BIND(SymGetModuleInfo64);
    BIND(SymGetTypeFromName);
    BIND(SymGetTypeFromNameW);
    BIND(SymGetTypeInfo);
    BIND(SymEnumTypes);
    BIND(SymEnumTypesW);
    BIND(SymEnumTypesByName); /* The Windows SDK specifies PCWSTR. */
    typedef BOOL(WINAPI * EnumByNameW)(HANDLE, ULONG64, PCWSTR, PSYM_ENUMERATESYMBOLS_CALLBACKW, PVOID);
    EnumByNameW p_SymEnumTypesByNameW = (void *)GetProcAddress(dbg, "SymEnumTypesByNameW");
    CHECK(p_SymEnumTypesByNameW);
    BIND(SymUnloadModule64);
    BIND(SymCleanup);
    __typeof__(&SymGetTypeFromName) img_name = (void *)GetProcAddress(img, "SymGetTypeFromName");
    __typeof__(&SymGetTypeInfo) img_info = (void *)GetProcAddress(img, "SymGetTypeInfo");
    __typeof__(&SymEnumTypes) img_enum = (void *)GetProcAddress(img, "SymEnumTypes");
    CHECK(img_name && img_info && img_enum);
    CHECK(p_SymInitialize(SESSION, root, FALSE));
    CHECK(p_SymLoadModuleEx(SESSION, NULL, pdb, "alias", BASE, 0x4000, NULL, 0) == BASE);
    IMAGEHLP_MODULE64 mod = {.SizeOfStruct = sizeof(mod)};
    CHECK(p_SymGetModuleInfo64(SESSION, BASE, &mod) && mod.TypeInfo && !mod.LineNumbers);

    struct {
        SYMBOL_INFO si;
        CHAR tail[48];
    } a = {.si.SizeOfStruct = 88, .si.MaxNameLen = 48};
    struct {
        SYMBOL_INFOW si;
        WCHAR tail[48];
    } w = {.si.SizeOfStruct = 88, .si.MaxNameLen = 48};
    CHECK(p_SymGetTypeFromName(SESSION, BASE, "Probe", &a.si));
    CHECK(a.si.ModBase == BASE && a.si.TypeIndex == PROBE && a.si.Tag == 11 && a.si.Size == 16);
    CHECK(a.si.NameLen == 5 && !strcmp(a.si.Name, "Probe"));
    CHECK(!p_SymGetTypeFromName(SESSION, BASE, "Missing", &a.si) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(img_name(SESSION, BASE, "State", &a.si) && a.si.TypeIndex == STATE && a.si.Tag == 12);
    CHECK(p_SymGetTypeFromNameW(SESSION, BASE, L"State", &w.si) && w.si.TypeIndex == a.si.TypeIndex);
    CHECK(!wcscmp(w.si.Name, L"State") && w.si.Size == 4 && w.si.Tag == 12);
    DWORD n = 0;
    DWORD64 size = 0;
    CHECK(INFO(PROBE, TI_GET_LENGTH, &size) && size == 16);
    CHECK(img_info(SESSION, BASE, STATE, TI_GET_LENGTH, &size) && size == 4);
    CHECK(INFO(PROBE, TI_GET_CHILDRENCOUNT, &n) && n == 2);
    ULONG children[] = {2, 0, 0, 0, 0xcccccccc};
    CHECK(INFO(PROBE, TI_FINDCHILDREN, children) && children[4] == 0xcccccccc);
    CHECK(INFO(children[2], TI_GET_DATAKIND, &n) && n == 7);
    CHECK(INFO(children[3], TI_GET_OFFSET, &n) && n == 4);
    DWORD array = 0;
    CHECK(INFO(children[3], TI_GET_TYPEID, &array) && array == 0x1000);
    CHECK(INFO(array, TI_GET_COUNT, &n) && n == 3);
    CHECK(INFO(array, TI_GET_TYPE, &n) && n == 0x74);
    CHECK(INFO(n, TI_GET_BASETYPE, &n) && n == 6);
    WCHAR *name = NULL;
    CHECK(INFO(children[3], TI_GET_SYMNAME, &name) && name && !wcscmp(name, L"data"));
    children[1] = 1;
    CHECK(!INFO(PROBE, TI_FINDCHILDREN, children) && GetLastError() == ERROR_INVALID_PARAMETER);
    children[1] = 0;
    CHECK(INFO(STATE, TI_FINDCHILDREN, children));
    DWORD64 value[] = {0, 0, 0, 0xa5a5a5a5};
    CHECK(INFO(children[2], TI_GET_VALUE, value));
    CHECK(value[0] == 3 && (LONG)value[1] == -7 && value[3] == 0xa5a5a5a5);
    CHECK(!INFO(PROBE, TI_GET_ADDRESS, &size) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(size == 4);

#ifdef PROBE_TYPE_INFO_EX
    BatchQuery query = (void *)GetProcAddress(dbg, "SymGetTypeInfoEx");
    CHECK(query);
    ULONG ids[] = {PROBE, STATE};
    IMAGEHLP_SYMBOL_TYPE_INFO kinds[] = {TI_GET_SYMTAG, TI_GET_LENGTH, TI_GET_UDTKIND, TI_GET_SYMNAME};
    struct result {
        ULONG tag, udt;
        ULONG64 bytes;
        WCHAR *name;
    } rows[2];
    memset(rows, 0xcc, sizeof(rows));
    ULONG_PTR offsets[] = {offsetof(struct result, tag), offsetof(struct result, bytes),
                           offsetof(struct result, udt), offsetof(struct result, name)};
    ULONG sizes[] = {4, 8, 4, 8};
    ULONG64 valid[2] = {0};
    Batch batch = {sizeof(Batch), 1,    2, ids, UINT64_MAX, 4, kinds, offsets, sizes, sizeof(*rows),
                   sizeof(rows),  rows, 0, 0,   0,          0, 2,     valid};
    CHECK(query(SESSION, BASE, &batch));
    CHECK(batch.EntriesMatched == 2 && batch.EntriesFilled == 2);
    CHECK(batch.TagsFound == ((1U << 11) | (1U << 12)) && batch.AllReqsValid == 11);
    CHECK(valid[0] == 15 && valid[1] == 11);
    CHECK(rows[0].tag == 11 && rows[0].udt == 0 && rows[0].bytes == 16);
    CHECK(rows[1].tag == 12 && rows[1].udt == 0xcccccccc && rows[1].bytes == 4);
    CHECK(!wcscmp(rows[0].name, L"Probe") && !wcscmp(rows[1].name, L"State"));
    CHECK(!LocalFree(rows[0].name) && !LocalFree(rows[1].name));
    batch.Flags = 2;
    batch.NumIds = 1;
    batch.TagFilter = 1U << 7;
    batch.NumReqs = 2;
    kinds[0] = TI_GET_OFFSET;
    CHECK(query(SESSION, BASE, &batch));
    CHECK(batch.EntriesMatched == 2 && batch.EntriesFilled == 2 && batch.AllReqsValid == 3);
    CHECK(rows[0].tag == 0 && rows[1].tag == 4 && rows[0].bytes == 4 && rows[1].bytes == 12);
    offsets[1] = UINTPTR_MAX;
    CHECK(!query(SESSION, BASE, &batch) && GetLastError() == ERROR_INVALID_PARAMETER);
#endif

    struct logbook log = {.stop = 1};
    CHECK(p_SymEnumTypes(SESSION, BASE, collect, &log));
    CHECK(log.count == 1 && !log.errors);
    log = (struct logbook){0};
    CHECK(img_enum(SESSION, BASE, collect, &log));
    CHECK(log.count == 2 && log.seen == 3 && !log.errors);
    log = (struct logbook){0};
    CHECK(p_SymEnumTypesByName(SESSION, 0, "ALIAS!Pr*", collect, &log));
    CHECK(log.count == 1 && log.seen == 1 && !log.errors);
    log = (struct logbook){0};
    CHECK(p_SymEnumTypesByNameW(SESSION, BASE, L"St?te", collect_w, &log));
    CHECK(log.count == 1 && log.seen == 2 && !log.errors);
#ifdef PROBE_TYPE_CASE
    BIND(SymGetOptions);
    BIND(SymSetOptions);
    DWORD saved = p_SymGetOptions();
    p_SymSetOptions(saved & ~SYMOPT_CASE_INSENSITIVE);
    CHECK(!p_SymGetTypeFromName(SESSION, BASE, "probe", &a.si) && GetLastError() == ERROR_NOT_FOUND);
    log = (struct logbook){0};
    CHECK(p_SymEnumTypesByNameW(SESSION, BASE, L"st?TE", collect_w, &log) && !log.count);
    p_SymSetOptions(saved | SYMOPT_CASE_INSENSITIVE);
    CHECK(p_SymGetTypeFromName(SESSION, BASE, "probe", &a.si) && !strcmp(a.si.Name, "Probe"));
    CHECK(p_SymGetTypeFromNameW(SESSION, BASE, L"STaTe", &w.si) && !wcscmp(w.si.Name, L"State"));
    CHECK(p_SymEnumTypesByNameW(SESSION, BASE, L"st?TE", collect_w, &log));
    CHECK(log.count == 1 && log.seen == 2 && !log.errors);
    p_SymSetOptions(saved);
#endif
    log = (struct logbook){.unload = p_SymUnloadModule64};
    CHECK(p_SymEnumTypesW(SESSION, BASE, collect_w, &log));
    CHECK(log.count == 2 && log.seen == 3 && log.unloaded && !log.errors);
    CHECK(!INFO(PROBE, TI_GET_LENGTH, &size) && GetLastError() == ERROR_MOD_NOT_FOUND);
    CHECK(!wcscmp(name, L"data") && !LocalFree(name));
    CHECK(p_SymCleanup(SESSION));
    CHECK(FreeLibrary(img) && FreeLibrary(dbg));
    return 0;
}

int main(void) {
    char root[MAX_PATH], pdb[MAX_PATH];
    DWORD n = GetTempPathA(sizeof(root), root);
    CHECK(n > 0 && n < sizeof(root));
    int count = snprintf(pdb, sizeof(pdb), "%stpi-%lu-%lu.pdb", root, GetCurrentProcessId(), GetTickCount());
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
    puts("PASS dbghelp_type_info");
    return 0;
}
