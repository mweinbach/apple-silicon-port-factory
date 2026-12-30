// Exercise PE32+ delay import validation and callback ownership without
// relying on the compiler's own link-time import helper.
#include "check.h"

typedef ULONG_PTR (WINAPI *Resolver)(HMODULE, const DWORD *, void *, void *, void *, DWORD);
typedef FARPROC (WINAPI *SystemHook)(const char *, const char *);
static HMODULE image;
static DWORD d[8];
static unsigned char table[49];
static ULONG_PTR names[5];
static char dll[] = "shlwapi.dll", absent[] = "missing-delay-test.dll";
static char known[] = "\0\0SHCreateMemStream", unknown[] = "\0\0NonexistentDelayExport";
static unsigned called, fallback_called;
static Resolver again;
static ULONG_PTR expected;
static ULONG_PTR replacement;
static DWORD rva(const void *p) { return (DWORD)((ULONG_PTR)p - (ULONG_PTR)image); }
static void *iat(int n) { return table + 11 + 8 * n; }
static ULONG_PTR read_word(const void *p) {
    ULONG_PTR v;
    memcpy(&v, p, sizeof(v));
    return v;
}
static ULONG_PTR WINAPI missing_library(DWORD why, const ULONG_PTR *info) {
    if (why != 4 || info[0] != 72 || info[1] != (ULONG_PTR)d || info[2] != (ULONG_PTR)iat(0)
        || info[3] != (ULONG_PTR)absent || info[4] != 1 || info[5] != (ULONG_PTR)(known + 2)
        || info[6] || info[7] || info[8] != 0xc0000135u)
        return 0;
    ++called;
    return replacement;
}
// A guest callback may cause another delay import. The outer failure
// record must remain intact until the nested resolver has returned.
static ULONG_PTR WINAPI reenter(DWORD reason, const ULONG_PTR *info) {
    if (reason != 4 || info[2] != (ULONG_PTR)iat(2) || (ULONG_PTR)(unknown + 2) != info[5] ||
        info[6] != read_word(table + 3) || (DWORD)info[8] != 0xc0000139u)
        return 0;
    ULONG_PTR nested = again(image, d, NULL, NULL, iat(0), 0);
    if (!nested || nested != expected || info[1] != (ULONG_PTR)d || info[2] != (ULONG_PTR)iat(2)) return 0;
    return nested;
}
static ULONG_PTR WINAPI ordinal_system(const char *lib, ULONG_PTR ord) {
    if (lib != dll || ord != 0x7fff)
        return 0;
    ++fallback_called;
    return replacement;
}

int main(void) {
    image = GetModuleHandleW(NULL);
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb = GetModuleHandleW(L"kernelbase.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    Resolver get = (void *)GetProcAddress(k32, "ResolveDelayLoadedAPI");
    Resolver ldr = (void *)GetProcAddress(nt, "LdrResolveDelayLoadedAPI");
    SystemHook sys = (void *)GetProcAddress(kb, "DelayLoadFailureHook");
    CHECK(image && k32 && kb && nt && get && ldr && sys);
    CHECK(!sys(NULL, "ABC") && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!sys("kernel32.dll", "GetLastError"));
    CHECK(!sys("shlwapi.dll", MAKEINTRESOURCEA(12)));
    CHECK(!sys("api-ms-win-core-processthreads-l1-1-0.dll", "NonexistentDelayExport"));
    CHECK(sys("API-MS-WIN-CORE-PROCESSTHREADS-L1-1-0.DLL", "GetCurrentProcessId") ==
          GetProcAddress(k32, "GetCurrentProcessId"));
    replacement = (ULONG_PTR)GetProcAddress(k32, "GetCurrentProcessId");
    d[0] = 1;
    d[1] = rva(absent);
    d[2] = rva(table + 3);
    d[3] = rva(iat(0));
    d[4] = rva(names);
    names[0] = rva(known);
    names[1] = IMAGE_ORDINAL_FLAG64 | 0x7fff;
    names[2] = rva(unknown);
    DWORD end = ((IMAGE_NT_HEADERS64 *)((BYTE *)image + ((IMAGE_DOS_HEADER *)image)->e_lfanew))->OptionalHeader.SizeOfImage;
    CHECK(!get(image, d, NULL, NULL, iat(0), 2) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!get(image, d, NULL, NULL, table + 4, 0) && GetLastError() == ERROR_BAD_EXE_FORMAT);
    CHECK(!get(image, d, NULL, NULL, table + 10, 0) && GetLastError() == ERROR_BAD_EXE_FORMAT);
    CHECK(!get(image, d, NULL, NULL, (BYTE *)image + end - 1, 0) && GetLastError() == ERROR_BAD_EXE_FORMAT);
    CHECK(!get(image, (DWORD *)((BYTE *)image + end - 12), NULL, NULL, iat(0), 0) &&
          GetLastError() == ERROR_BAD_EXE_FORMAT);
    CHECK(!get(image, d, NULL, NULL, iat(0), 0) && GetLastError() == ERROR_MOD_NOT_FOUND);
    CHECK(get(image, d, missing_library, NULL, iat(0), 0) == replacement && called == 1);
    CHECK(!read_word(table + 3) && !read_word(iat(0)));
    d[1] = rva(dll);
    names[0] = IMAGE_ORDINAL_FLAG64 | 0x1000c;
    CHECK(!get(image, d, missing_library, NULL, iat(0), 0) && GetLastError() == ERROR_BAD_EXE_FORMAT);
    CHECK(called == 1 && !read_word(table + 3) && !read_word(iat(0)));
    names[0] = rva(known);
    CHECK(!get(image, d, NULL, NULL, iat(3), 0) && GetLastError() == ERROR_BAD_EXE_FORMAT);
    CHECK(!read_word(table + 3));
    SetLastError(314);
    ULONG_PTR addr = ldr(image, d, NULL, NULL, iat(0), 0);
    CHECK(addr && addr == read_word(iat(0)) && GetLastError() == 314);
    CHECK(!read_word(iat(1)) && !read_word(iat(2)));
    CHECK(get(image, d, NULL, ordinal_system, iat(1), 0) == replacement && fallback_called == 1);
    CHECK(!read_word(iat(1)) && !read_word(iat(2)));
    CHECK(!get(image, d, NULL, NULL, iat(2), 0) && GetLastError() == ERROR_PROC_NOT_FOUND);
    CHECK(!read_word(iat(2)) && read_word(iat(0)) == addr);
    again = ldr;
    expected = addr;
    CHECK(get(image, d, reenter, NULL, iat(2), 0) == expected);
    CHECK(!read_word(iat(2)) && read_word(iat(0)) == addr);
    CHECK(FreeLibrary((HMODULE)read_word(table + 3)));
    puts("PASS delay_import_edges");
    return 0;
}
