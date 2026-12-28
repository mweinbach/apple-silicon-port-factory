#include "check.h"

typedef void *(WINAPI *resolve_fn)(LPCSTR);
typedef void *(WINAPI *alloc_fn)(DWORD, SIZE_T);
typedef BOOL (WINAPI *free_fn)(DWORD, void *);
typedef HMODULE (WINAPI *load_fn)(LPCWSTR, HANDLE, DWORD);
typedef BOOL (WINAPI *unload_fn)(HMODULE);

int main(void) {
    HMODULE rt = LoadLibraryW(L"mscorwks.dll");
    CHECK(rt && is_port_builtin(rt));
    resolve_fn resolve = (resolve_fn)(void *)GetProcAddress(rt, "GetCLRFunction");
    CHECK(resolve);
    alloc_fn alloc = (alloc_fn)resolve("EEHeapAllocInProcessHeap");
    free_fn release = (free_fn)resolve("EEHeapFreeInProcessHeap");
    CHECK(alloc && release);
    BYTE *data = alloc(HEAP_ZERO_MEMORY, 257);
    CHECK(data && HeapSize(GetProcessHeap(), 0, data) >= 257);
    for (int i = 0; i < 257; ++i) CHECK(data[i] == 0);
    data[256] = 0xb7;
    CHECK(release(0, data));
    data = HeapAlloc(GetProcessHeap(), 0, 48);
    CHECK(data && release(0, data));

    load_fn load = (load_fn)resolve("CLRLoadLibraryEx");
    unload_fn unload = (unload_fn)resolve("CLRFreeLibrary");
    CHECK(load && unload);
    HMODULE lib = load(L"version.dll", NULL, 0);
    CHECK(lib && is_port_builtin(lib) && GetProcAddress(lib, "GetFileVersionInfoW"));
    CHECK(unload(lib));
    CHECK(!resolve(NULL) && !resolve("clrfreelibrary") && !resolve("HeapAlloc"));
    char *pages = VirtualAlloc(NULL, 0x8000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    DWORD old;
    CHECK(pages && VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old));
    char *name = pages + 0x4000 - sizeof("CLRFreeLibrary");
    memcpy(name, "CLRFreeLibrary", sizeof("CLRFreeLibrary"));
    CHECK(resolve(name) == (void *)unload);
    name[sizeof("CLRFreeLibrary") - 1] = 'x';
    CHECK(!resolve(name) && !resolve(pages + 0x4000));
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(FreeLibrary(rt));
    puts("PASS zero_clr_functions343");
    return 0;
}
