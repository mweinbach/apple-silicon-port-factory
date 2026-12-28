#include "check.h"

typedef void (WINAPI *set_fn)(HMODULE, void **, void *);
typedef void *(WINAPI *get_fn)(HMODULE, void **);
typedef DWORD (WINAPI *target_fn)(DWORD);
static DWORD WINAPI add_seven(DWORD arg) { return arg + 7; }

int main(void) {
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    CHECK(shim && is_port_builtin(shim));
    set_fn set = (set_fn)(void *)GetProcAddress(shim, "SetTargetForVTableEntry");
    get_fn get = (get_fn)(void *)GetProcAddress(shim, "GetTargetForVTableEntry");
    CHECK(set && get);
    BYTE *pages = VirtualAlloc(NULL, 0x8000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    DWORD old;
    CHECK(pages && VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old));
    void **slot = (void **)(pages + 1);
    set(shim, slot, (void *)add_seven);
    target_fn saved = (target_fn)get(shim, slot);
    CHECK(saved == add_seven && saved(35) == 42);
    CHECK(pages[0] == 0 && pages[9] == 0);
    set(shim, slot, NULL);
    CHECK(!get(shim, slot));
    slot = (void **)(pages + 0x4000 - sizeof(void *));
    set(shim, slot, (void *)add_seven);
    CHECK(get(shim, slot) == (void *)add_seven);
    set(shim, (void **)(pages + 0x4000 - 4), NULL);
    set(shim, (void **)(pages + 0x4000), NULL);
    set(shim, NULL, NULL);
    CHECK(get(shim, slot) == (void *)add_seven);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(FreeLibrary(shim));
    puts("PASS zero_clr_slot343");
    return 0;
}
