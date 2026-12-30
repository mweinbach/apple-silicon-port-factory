// Real PE-relative descriptor, name table and writable delay IAT. Keep the
// module and IAT slots deliberately unaligned, as permitted on x86-64.
#include "check.h"

typedef uintptr_t(WINAPI *Resolve)(HMODULE, const DWORD *, void *, void *, void *, DWORD);
static DWORD descriptor[8];
static BYTE slots[33];
static uintptr_t names[4];
static char dll[] = "shlwapi.dll";
static char found[] = "\0\0SHCreateMemStream";
static char missing[] = "\0\0AbsentCorpusFunction";
static HMODULE image;
static int called;

static DWORD rva(const void *p) { return (DWORD)((uintptr_t)p - (uintptr_t)image); }
static uintptr_t slot(int i) {
    uintptr_t value;
    memcpy(&value, slots + 1 + i * 8, 8);
    return value;
}
static uintptr_t WINAPI dll_failure(DWORD reason, const uintptr_t *info) {
    if (reason != 4 || info[0] != 72 || info[1] != (uintptr_t)descriptor ||
        info[2] != (uintptr_t)(slots + 25) || info[3] != (uintptr_t)dll || info[4] != 1 ||
        info[5] != (uintptr_t)(missing + 2) || info[6] != slot(0) || info[7] || !info[8])
        return 0;
    ++called;
    return slot(1);
}
static uintptr_t WINAPI system_failure(const char *library, const char *symbol) {
    if (strcmp(library, dll) || strcmp(symbol, missing + 2))
        return 0;
    ++called;
    return slot(1);
}

int main(void) {
    image = GetModuleHandleW(NULL);
    Resolve resolve = (Resolve)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "ResolveDelayLoadedAPI");
    Resolve native = (Resolve)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "LdrResolveDelayLoadedAPI");
    FARPROC(WINAPI * system)(LPCSTR, LPCSTR) =
        (void *)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "DelayLoadFailureHook");
    CHECK(image && resolve && native && system);
    CHECK(!system("absent.dll", "AbsentProcedure"));
    CHECK(system("api-ms-win-core-processthreads-l1-1-0.dll", "GetCurrentProcessId") ==
          GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "GetCurrentProcessId"));
    descriptor[0] = 1;
    descriptor[1] = rva(dll);
    descriptor[2] = rva(slots + 1);
    descriptor[3] = rva(slots + 9);
    descriptor[4] = rva(names);
    names[0] = rva(found);
    names[1] = IMAGE_ORDINAL_FLAG64 | 12;
    names[2] = rva(missing);
    CHECK(!resolve(image, descriptor, NULL, NULL, slots + 10, 0));
    CHECK(!resolve(image, descriptor, NULL, NULL, slots + 9, 1));
    CHECK(!slot(0) && !slot(1));
    uintptr_t result = resolve(image, descriptor, NULL, NULL, slots + 9, 0);
    CHECK(result && slot(0) && slot(1) == result && !slot(2));
    CHECK(result == (uintptr_t)GetProcAddress((HMODULE)slot(0), "SHCreateMemStream"));
    CHECK(native(image, descriptor, NULL, NULL, slots + 17, 0) == result && slot(2) == result);
    CHECK(!resolve(image, descriptor, NULL, NULL, slots + 25, 0) && GetLastError() == ERROR_PROC_NOT_FOUND);
    CHECK(!resolve(image, descriptor, NULL, system, slots + 25, 0) && GetLastError() == ERROR_PROC_NOT_FOUND);
    CHECK(resolve(image, descriptor, dll_failure, NULL, slots + 25, 0) == result && called == 1);
    CHECK(resolve(image, descriptor, NULL, system_failure, slots + 25, 0) == result && called == 2);
    CHECK(!slot(3));
    names[2] = 0xfffffffe;
    CHECK(!resolve(image, descriptor, NULL, NULL, slots + 25, 0) && !slot(3));
    CHECK(FreeLibrary((HMODULE)slot(0)));
    puts("PASS delay_import");
    return 0;
}
