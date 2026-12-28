// Win64 extended stack frames, virtual module queries, legacy enumeration.
#undef _WIN32_WINNT
#include "check.h"
#include <dbghelp.h>
#include <stddef.h>

_Static_assert(sizeof(STACKFRAME_EX) == 272 && offsetof(STACKFRAME_EX, StackFrameSize) == 264, "Win64 frame");
typedef BOOL (WINAPI *walk_t)(DWORD, HANDLE, HANDLE, LPSTACKFRAME_EX, PVOID,
    PREAD_PROCESS_MEMORY_ROUTINE64, PFUNCTION_TABLE_ACCESS_ROUTINE64,
    PGET_MODULE_BASE_ROUTINE64, PTRANSLATE_ADDRESS_ROUTINE64, DWORD);
typedef BOOL (WINAPI *enum_t)(HANDLE, ULONG64, PSYM_ENUMERATESYMBOLS_CALLBACK, PVOID);
typedef BOOL (WINAPI *option_t)(DWORD, BOOL);
typedef BOOL (WINAPI *get_t)(DWORD);
typedef BOOL (WINAPI *info_t)(HANDLE, DWORD64, void *, DWORD);
typedef void (WINAPI *init_t)(void *, WORD, WORD);
#define BIND(name) __typeof__(&name) p_##name = (void *)GetProcAddress(dbg, #name); CHECK(p_##name)
#define BASE UINT64_C(0x1ad310000)

static BOOL CALLBACK visit(PSYMBOL_INFO symbol, ULONG size, void *user) {
    if (symbol->SizeOfStruct == sizeof(*symbol) && symbol->Address == BASE + 12 &&
        symbol->ModBase == BASE && size == 9 && !strcmp(symbol->Name, "Alpha"))
        ++*(unsigned *)user;
    return TRUE;
}

static unsigned translations;
static DWORD64 CALLBACK translate(HANDLE process, HANDLE thread, LPADDRESS64 address) {
    ++translations;
    if ((uintptr_t)process != 0x1ed2 || thread || address->Mode != AddrMode1632 ||
        address->Segment != 2 || address->Offset != 0x200) return 0;
    address->Offset = 99;
    return 0x2200;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll"), image = LoadLibraryW(L"imagehlp.dll");
    CHECK(dbg && image);
    BIND(SymInitialize); BIND(SymCleanup); BIND(SymSetParentWindow);
    BIND(SymLoadModuleEx); BIND(SymAddSymbol);
    option_t set = (void *)GetProcAddress(dbg, "SymSetExtendedOption");
    get_t get = (void *)GetProcAddress(dbg, "SymGetExtendedOption");
    info_t info = (void *)GetProcAddress(dbg, "wine_get_module_information");
    init_t init = (void *)GetProcAddress(dbg, "WinDbgExtensionDllInit");
    walk_t walk = (void *)GetProcAddress(dbg, "StackWalkEx");
    enum_t enumerate = (void *)GetProcAddress(dbg, "SymEnumSym");
    enum_t shared = (void *)GetProcAddress(image, "SymEnumSym");
    CHECK(set && get && info && init && walk && enumerate && shared);
    DWORD table[24] = {sizeof(table)};
    init(table, 10, 20);
    CHECK(table[0] == sizeof(table) && !table[1]);
    init(NULL, 0, 0);
    CHECK(p_SymSetParentWindow(NULL));
    HANDLE token = (HANDLE)(uintptr_t)0x1ed2;
    CHECK(p_SymInitialize(token, NULL, FALSE));
    CHECK(p_SymLoadModuleEx(token, NULL, NULL, NULL, BASE, 0x1000, NULL, 1) == BASE);
    BYTE out[14];
    memset(out, 0xcc, sizeof(out));
    BOOL previous = set(1001, FALSE);
    CHECK(!get(1001) && !info(token, BASE, out + 1, 12) && GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    CHECK(!set(1001, TRUE) && get(1001));
    CHECK(!info(token, BASE, out + 1, 13) && out[1] == 0xcc);
    CHECK(!info(token, BASE + 0x1000, out + 1, 12) && out[1] == 0xcc);
    CHECK(info(token, BASE + 0xfff, out + 1, 5));
    CHECK(out[0] == 0xcc && out[1] == 3 && out[5] == 6 && out[6] == 0xcc);
    CHECK(set(1001, previous));
    CHECK(p_SymAddSymbol(token, BASE, "Alpha", BASE + 12, 9, 0));
    unsigned seen = 0;
    CHECK(enumerate(token, BASE, visit, &seen) && shared(token, BASE, visit, &seen));
    CHECK(seen == 2 && !enumerate(token, BASE, NULL, &seen) && seen == 2);
    CHECK(p_SymCleanup(token));

    DWORD64 stack[6] = {0x3300};
    STACKFRAME_EX frame = {0};
    frame.AddrPC.Offset = 0x2200;
    frame.AddrPC.Mode = frame.AddrStack.Mode = frame.AddrFrame.Mode = AddrModeFlat;
    frame.AddrStack.Offset = (DWORD64)(uintptr_t)stack;
    frame.InlineFrameContext = INLINE_FRAME_CONTEXT_IGNORE;
    frame.StackFrameSize = sizeof(frame);
    STACKFRAME_EX before = frame;
    CHECK(!walk(IMAGE_FILE_MACHINE_AMD64, token, NULL, &frame, NULL, NULL, NULL, NULL, NULL, 1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && !memcmp(&before, &frame, sizeof(frame)));
    CHECK(walk(IMAGE_FILE_MACHINE_AMD64, token, NULL, &frame, NULL, NULL, NULL, NULL, NULL, 0));
    CHECK(frame.AddrPC.Offset == 0x2200 && frame.AddrReturn.Offset == 0x3300);
    CHECK(walk(IMAGE_FILE_MACHINE_AMD64, token, NULL, &frame, NULL, NULL, NULL, NULL, NULL, 0));
    CHECK(frame.AddrPC.Offset == 0x3300 && frame.InlineFrameContext == INLINE_FRAME_CONTEXT_IGNORE);
    CHECK(!walk(IMAGE_FILE_MACHINE_AMD64, token, NULL, &frame, NULL, NULL, NULL, NULL, NULL, 0));
    frame = before;
    frame.AddrPC.Mode = AddrMode1632;
    frame.AddrPC.Segment = 2;
    frame.AddrPC.Offset = 0x200;
    CHECK(walk(IMAGE_FILE_MACHINE_AMD64, token, NULL, &frame, NULL, NULL, NULL, NULL, translate, 0));
    CHECK(translations == 1 && frame.AddrPC.Mode == AddrModeFlat && frame.AddrPC.Offset == 0x2200);
    CHECK(frame.AddrReturn.Offset == 0x3300);
    puts("PASS aux_dbghelp");
    return 0;
}
