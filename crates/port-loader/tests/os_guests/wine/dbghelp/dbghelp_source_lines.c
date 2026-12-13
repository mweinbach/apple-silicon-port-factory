#define PROBE_LINE_OMAP 1
#define PROBE_LOAD_MODULE_EX 1
#define PROBE_LINE_OFFSETS 1
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <dbghelp.h>

_Static_assert(sizeof(IMAGEHLP_LINE64) == 40 && offsetof(IMAGEHLP_LINE64, Address) == 32,
               "Win64 line layout");
_Static_assert(sizeof(SOURCEFILE) == 16 && offsetof(SOURCEFILE, FileName) == 8, "Win64 file layout");
_Static_assert(sizeof(SRCCODEINFO) == 560 && offsetof(SRCCODEINFO, LineNumber) == 548,
               "Win64 ANSI code layout");
_Static_assert(sizeof(SRCCODEINFOW) == 1080 && offsetof(SRCCODEINFOW, LineNumber) == 1068,
               "Win64 wide code layout");

#define BASE UINT64_C(0x112340000)
#define SESSION ((HANDLE)(uintptr_t)0xa71c)
#define BIND(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dbg, #name); \
    CHECK(p_##name)

typedef BOOL(WINAPI *InlineA)(HANDLE, DWORD64, ULONG, DWORD64, PDWORD, PIMAGEHLP_LINE64);
typedef BOOL(WINAPI *InlineW)(HANDLE, DWORD64, ULONG, DWORD64, PDWORD, PIMAGEHLP_LINEW64);

/* Compact MSF 7 file with one object, two C13 file blocks and repeated RVA 0x1210. */
enum {
    BLOCK = 512,
#ifdef PROBE_LINE_OMAP
    PDB_SIZE = BLOCK * 11
#else
    PDB_SIZE = BLOCK * 8
#endif
};
static void u32le(BYTE *at, DWORD n) {
    memcpy(at, &n, 4);
}
static void u16le(BYTE *at, WORD n) {
    memcpy(at, &n, 2);
}
static void make_pdb(BYTE *p) {
    const char names[] = "\0src\\entry.cpp\0inc\\header.hpp";
    const DWORD table[] = {1, 2, 1, 1, 0, 0, 4};
    const DWORD c13[] = {0xf4,  16,   1,  0,     sizeof("src\\entry.cpp") + 1,
                         0,     0xf2, 76, 0x200, 1,
                         0x100, 0,    4,  44,    0,
                         10,    0x10, 12, 0x10,  13,
                         0x20,  20,   8,  1,     20,
                         0x30,  42};
#ifdef PROBE_LINE_OMAP
    const DWORD to_src[] = {0x11f0, 0x61f0, 0x1208, 0, 0x1210, 0x6210, 0x1300, 0};
    const DWORD from_src[] = {0x61f0, 0x11f0, 0x6208, 0, 0x6210, 0x1210, 0x6300, 0};
    const DWORD dir[] = {10,
                         0,
                         39 + sizeof(table),
                         0,
                         170,
                         12 + sizeof(names),
                         40,
                         sizeof(c13),
                         40,
                         sizeof(to_src),
                         sizeof(from_src),
                         3,
                         4,
                         5,
                         6,
                         7,
                         8,
                         9,
                         10};
#else
    const DWORD dir[] = {7, 0, 39 + sizeof(table), 0, 160, 12 + sizeof(names), 40, sizeof(c13), 3, 4, 5,
                         6, 7};
#endif
    memset(p, 0, PDB_SIZE);
    memcpy(p,
           "Microsoft C/C++ MSF 7.00\r\n\x1a"
           "DS\0\0\0",
           32);
    u32le(p + 32, BLOCK);
    u32le(p + 40, PDB_SIZE / BLOCK);
    u32le(p + 44, sizeof(dir));
    u32le(p + 52, 1);
    u32le(p + BLOCK, 2);
    memcpy(p + BLOCK * 2, dir, sizeof(dir));
    BYTE *info = p + BLOCK * 3;
    u32le(info, 20000404);
    u32le(info + 8, 7);
    memset(info + 12, 3, 16);
    u32le(info + 28, 7);
    memcpy(info + 32, "/names", 7);
    memcpy(info + 39, table, sizeof(table));
    BYTE *dbi = p + BLOCK * 4;
    u32le(dbi, UINT32_MAX);
    u32le(dbi + 4, 19990903);
    u32le(dbi + 8, 7);
    u32le(dbi + 24, 84);
    u32le(dbi + 48, 12);
    u16le(dbi + 64 + 34, 6);
    u32le(dbi + 64 + 44, sizeof(c13));
    memcpy(dbi + 128, "test.obj\0test.obj", 18);
    memset(dbi + 148, 0xff, 12);
    u16le(dbi + 158, 5);
    BYTE *strings = p + BLOCK * 5;
    u32le(strings, 0xeffeeffe);
    u32le(strings + 4, 1);
    u32le(strings + 8, sizeof(names));
    memcpy(strings + 12, names, sizeof(names));
    memcpy(p + BLOCK * 6, ".text", 5);
    u32le(p + BLOCK * 6 + 12, 0x1000);
    memcpy(p + BLOCK * 7, c13, sizeof(c13));
#ifdef PROBE_LINE_OMAP
    u32le(dbi + 48, 22);
    memset(dbi + 160, 0xff, 10);
    u16le(dbi + 154, 8);
    u16le(dbi + 156, 9);
    u16le(dbi + 168, 7);
    memcpy(p + BLOCK * 8, ".text", 5);
    u32le(p + BLOCK * 8 + 12, 0x6000);
    memcpy(p + BLOCK * 9, to_src, sizeof(to_src));
    memcpy(p + BLOCK * 10, from_src, sizeof(from_src));
#endif
}

struct logbook {
    unsigned count, errors, stop;
    DWORD lines[5];
    DWORD64 addresses[5];
    __typeof__(&SymCleanup) cleanup;
    BOOL cleaned;
};

static BOOL CALLBACK file_a(PSOURCEFILE file, PVOID context) {
    struct logbook *log = context;
    if (file->ModBase != BASE || strcmp(file->FileName, "src\\entry.cpp"))
        ++log->errors;
    file->FileName[0] = '!';
    ++log->count;
    return !log->stop;
}

static BOOL CALLBACK file_w(PSOURCEFILEW file, PVOID context) {
    struct logbook *log = context;
    if (file->ModBase != BASE || wcscmp(file->FileName, L"inc\\header.hpp"))
        ++log->errors;
    ++log->count;
    return !log->stop;
}

static BOOL capture(struct logbook *log, DWORD number, DWORD64 address) {
    if (log->count < 5) {
        log->lines[log->count] = number;
        log->addresses[log->count] = address;
    }
    if (++log->count == 1 && log->cleanup)
        log->cleaned = log->cleanup(SESSION);
    return !log->stop;
}

static BOOL CALLBACK line_a(PSRCCODEINFO row, PVOID context) {
    struct logbook *log = context;
    if (row->SizeOfStruct != sizeof(*row) || !row->Key || row->ModBase != BASE ||
        strcmp(row->Obj, "test.obj") || strcmp(row->FileName, "src\\entry.cpp"))
        ++log->errors;
    return capture(log, row->LineNumber, row->Address);
}

static BOOL CALLBACK line_w(PSRCCODEINFOW row, PVOID context) {
    struct logbook *log = context;
    const WCHAR *expected = row->LineNumber == 42 ? L"inc\\header.hpp" : L"src\\entry.cpp";
    if (row->SizeOfStruct != sizeof(*row) || !row->Key || row->ModBase != BASE ||
        wcscmp(row->Obj, L"test.obj") || wcscmp(row->FileName, expected))
        ++log->errors;
    return capture(log, row->LineNumber, row->Address);
}

static int exercise(const char *root, const char *pdb, const char *stem) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    HMODULE img = LoadLibraryW(L"imagehlp.dll");
    CHECK(dbg && img);
    BIND(SymInitialize);
    BIND(SymSetOptions);
    BIND(SymGetOptions);
    BIND(SymCleanup);
    BIND(SymGetLineFromName64);
    BIND(SymGetLineFromNameW64);
    BIND(SymGetLineFromAddr64);
    BIND(SymGetLineNext64);
    BIND(SymGetLinePrev64);
    BIND(SymGetLineNextW64);
    BIND(SymGetLinePrevW64);
    BIND(SymEnumSourceFiles);
    BIND(SymEnumSourceFilesW);
    BIND(SymEnumSourceLines);
    BIND(SymEnumSourceLinesW);
    BIND(SymEnumLines);
    BIND(SymEnumLinesW);
    InlineA inline_a = (void *)GetProcAddress(dbg, "SymGetLineFromInlineContext");
    InlineW inline_w = (void *)GetProcAddress(dbg, "SymGetLineFromInlineContextW");
    CHECK(inline_a && inline_w);
    __typeof__(p_SymGetLineFromName64) names[] = {(void *)GetProcAddress(dbg, "SymGetLineFromName"),
                                                  (void *)GetProcAddress(img, "SymGetLineFromName"),
                                                  (void *)GetProcAddress(img, "SymGetLineFromName64")};
    __typeof__(p_SymGetLineNext64) next[] = {(void *)GetProcAddress(dbg, "SymGetLineNext"),
                                             (void *)GetProcAddress(img, "SymGetLineNext"),
                                             (void *)GetProcAddress(img, "SymGetLineNext64")};
    __typeof__(p_SymGetLinePrev64) prev[] = {(void *)GetProcAddress(dbg, "SymGetLinePrev"),
                                             (void *)GetProcAddress(img, "SymGetLinePrev"),
                                             (void *)GetProcAddress(img, "SymGetLinePrev64")};
    __typeof__(p_SymEnumSourceFiles) files = (void *)GetProcAddress(img, "SymEnumSourceFiles");
    CHECK(names[0] == p_SymGetLineFromName64 && next[0] == p_SymGetLineNext64 &&
          prev[0] == p_SymGetLinePrev64);
    CHECK(names[1] && names[1] == names[2] && next[1] && next[1] == next[2]);
    CHECK(prev[1] && prev[1] == prev[2] && files);

    CHECK(p_SymInitialize(SESSION, root, FALSE));
    DWORD old = p_SymGetOptions();
    p_SymSetOptions(old | SYMOPT_LOAD_LINES);
#ifdef PROBE_LOAD_MODULE_EX
    BIND(SymLoadModuleEx);
    CHECK(p_SymLoadModuleEx(SESSION, NULL, pdb, stem, BASE, 0x3000, NULL, 0) == BASE);
#else
    (void)pdb;
    BIND(SymLoadModule64);
    CHECK(p_SymLoadModule64(SESSION, NULL, NULL, stem, BASE, 0x3000) == BASE);
#endif
    LONG delta = -123;
    DWORD offset = 0;
    IMAGEHLP_LINE64 line = {.SizeOfStruct = sizeof(line)};
    IMAGEHLP_LINEW64 wide = {.SizeOfStruct = sizeof(wide)};
    CHECK(p_SymGetLineFromName64(SESSION, stem, "ENTRY.CPP", 10, &delta, &line));
    CHECK(!delta && line.LineNumber == 10 && line.Key && line.Address == BASE + 0x1200);
    CHECK(!strcmp(line.FileName, "src\\entry.cpp"));
#ifdef PROBE_LINE_OFFSETS
    typedef ULONG(WINAPI * LineOffsets)(HANDLE, PCSTR, PCSTR, PDWORD64, ULONG);
    LineOffsets offsets = (void *)GetProcAddress(dbg, "SymGetFileLineOffsets64");
    CHECK(offsets);
    DWORD64 slots[21];
    for (size_t i = 0; i < 21; ++i)
        slots[i] = UINT64_MAX;
    CHECK(offsets(SESSION, stem, line.FileName, slots, 20) == 20);
    CHECK(slots[9] == line.Address && slots[11] == BASE + 0x1210);
    CHECK(slots[12] == BASE + 0x1210 && slots[19] == BASE + 0x1220);
    for (size_t i = 0; i < 21; ++i)
        if (i != 9 && i != 11 && i != 12 && i != 19)
            CHECK(slots[i] == UINT64_MAX);
    CHECK(offsets(SESSION, NULL, "absent.hpp", slots, 20) == 0);
    CHECK(slots[9] == line.Address && slots[10] == UINT64_MAX && slots[20] == UINT64_MAX);
#endif
    for (size_t i = 0; i < 3; ++i) {
        IMAGEHLP_LINE64 other = {.SizeOfStruct = sizeof(other)};
        LONG other_delta = -1;
        CHECK(names[i](SESSION, stem, "entry.cpp", 10, &other_delta, &other));
        CHECK(other_delta == delta && other.LineNumber == line.LineNumber && other.Address == line.Address);
        CHECK(other.Key == line.Key && !strcmp(other.FileName, line.FileName));
        CHECK(next[i](SESSION, &other) && other.LineNumber == 12 && other.Address == BASE + 0x1210);
        CHECK(prev[i](SESSION, &other) && other.LineNumber == line.LineNumber && other.Key == line.Key);
        CHECK(!prev[i](SESSION, &other) && GetLastError() == ERROR_NO_MORE_ITEMS);
    }
    CHECK(!p_SymGetLinePrev64(SESSION, &line) && GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(p_SymGetLineNext64(SESSION, &line) && line.LineNumber == 12);
    CHECK(p_SymGetLineNext64(SESSION, &line) && line.LineNumber == 20);
    CHECK(!p_SymGetLineNext64(SESSION, &line) && GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(p_SymGetLinePrev64(SESSION, &line) && line.LineNumber == 13);
    CHECK(!p_SymGetLineFromName64(SESSION, stem, "entry.cpp", 11, &delta, &line));
    CHECK(GetLastError() == ERROR_NOT_FOUND && line.LineNumber == 13);
    CHECK(p_SymGetLineFromNameW64(SESSION, NULL, L"src/entry.cpp", 12, &delta, &wide));
    CHECK(!wcscmp(wide.FileName, L"src\\entry.cpp") && wide.Address == BASE + 0x1210);
    CHECK(p_SymGetLineNextW64(SESSION, &wide) && wide.LineNumber == 20);
    CHECK(p_SymGetLinePrevW64(SESSION, &wide) && wide.LineNumber == 13);
    CHECK(p_SymGetLineFromAddr64(SESSION, BASE + 0x1205, &offset, &line) && offset == 5);
#ifdef PROBE_LINE_OMAP
    CHECK(!p_SymGetLineFromAddr64(SESSION, BASE + 0x1208, &offset, &line));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS && offset == 5 && line.Address == BASE + 0x1200);
    CHECK(!p_SymGetLineFromAddr64(SESSION, BASE + 0x120f, &offset, &line));
#endif
    CHECK(p_SymGetLineNext64(SESSION, &line) && line.Address == BASE + 0x1210);
    CHECK(inline_a(SESSION, BASE + 0x1222, INLINE_FRAME_CONTEXT_IGNORE, BASE, &offset, &line));
    CHECK(offset == 2 && line.LineNumber == 20);
    CHECK(inline_w(SESSION, BASE + 0x1237, INLINE_FRAME_CONTEXT_IGNORE, 0, &offset, &wide));
    CHECK(offset == 7 && wide.LineNumber == 42 && !wcscmp(wide.FileName, L"inc\\header.hpp"));
    CHECK(!inline_w(SESSION, BASE + 0x1300, INLINE_FRAME_CONTEXT_IGNORE, BASE, &offset, &wide));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS && offset == 7 && wide.LineNumber == 42);
    CHECK(!inline_w(SESSION, BASE + 0x3000, INLINE_FRAME_CONTEXT_IGNORE, BASE, &offset, &wide));

    struct logbook log = {.stop = 1};
    CHECK(p_SymEnumSourceFiles(SESSION, BASE, NULL, file_a, &log));
    CHECK(log.count == 1 && !log.errors);
    log = (struct logbook){0};
    CHECK(files(SESSION, BASE, "*.cpp", file_a, &log));
    CHECK(log.count == 1 && !log.errors);
    log = (struct logbook){0};
    CHECK(p_SymEnumSourceFilesW(SESSION, BASE, L"*.HPP", file_w, &log));
    CHECK(log.count == 1 && !log.errors);
    log = (struct logbook){0};
    CHECK(p_SymEnumLines(SESSION, BASE, "test.obj", "*.cpp", line_a, &log));
    const DWORD expected[] = {10, 12, 13, 20};
    CHECK(log.count == 4 && !log.errors && !memcmp(log.lines, expected, sizeof(expected)));
    CHECK(log.addresses[1] == BASE + 0x1210 && log.addresses[2] == BASE + 0x1210);
    log = (struct logbook){0};
    CHECK(p_SymEnumSourceLines(SESSION, BASE, NULL, "src/entry.cpp", 20, 1, line_a, &log));
    CHECK(log.count == 1 && !log.errors && log.lines[0] == 20 && log.addresses[0] == BASE + 0x1220);
    CHECK(!p_SymEnumSourceLines(SESSION, BASE, NULL, NULL, 0, 0x80, line_a, &log));
    CHECK(GetLastError() == ERROR_INVALID_FLAGS && log.count == 1);
    log = (struct logbook){0};
    CHECK(p_SymEnumSourceLinesW(SESSION, BASE, L"test.obj", L"header.hpp", 42, 0, line_w, &log));
    CHECK(log.count == 1 && !log.errors && log.lines[0] == 42 && log.addresses[0] == BASE + 0x1230);
    log = (struct logbook){.cleanup = p_SymCleanup};
    CHECK(p_SymEnumLinesW(SESSION, BASE, NULL, NULL, line_w, &log));
    CHECK(log.count == 5 && !log.errors && log.cleaned);
    CHECK(!p_SymGetLineNext64(SESSION, &line) && GetLastError() == ERROR_INVALID_HANDLE);
    p_SymSetOptions(old);
    CHECK(FreeLibrary(img) && FreeLibrary(dbg));
    return 0;
}

int main(void) {
    char root[MAX_PATH], stem[64], pdb[MAX_PATH];
    DWORD n = GetTempPathA(sizeof(root), root);
    CHECK(n > 0 && n < sizeof(root));
    int count = snprintf(stem, sizeof(stem), "src-lines-%lu-%lu", GetCurrentProcessId(), GetTickCount());
    CHECK(count > 0 && (size_t)count < sizeof(stem));
    count = snprintf(pdb, sizeof(pdb), "%s%s.pdb", root, stem);
    CHECK(count > 0 && (size_t)count < sizeof(pdb));
    static BYTE data[PDB_SIZE];
    make_pdb(data);
    HANDLE f = CreateFileA(pdb, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    BOOL ok = WriteFile(f, data, sizeof(data), &written, NULL);
    BOOL closed = CloseHandle(f);
    int result = (ok && closed && written == sizeof(data)) ? exercise(root, pdb, stem) : 1;
    CHECK(DeleteFileA(pdb));
    CHECK(!result);
    puts("PASS dbghelp_source_lines");
    return 0;
}
