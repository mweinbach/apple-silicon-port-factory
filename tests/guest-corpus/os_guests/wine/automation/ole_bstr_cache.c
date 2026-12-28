// Scope this check to the runtime's direct process-heap allocation policy.
// BSTR reuse at the same address by itself says nothing about caching.
#undef _WIN32_WINNT
#include "check.h"
#include <oleauto.h>

typedef void(WINAPI *Disable)(void);
static __typeof__(&SysAllocStringByteLen) alloc;
static __typeof__(&SysFreeString) release;
static __typeof__(&SysStringByteLen) length;

static int immediate_free(void) {
    HANDLE heap = GetProcessHeap();
    for (unsigned count = 0; count < 65; count++) {
        BSTR b = alloc(NULL, count);
        CHECK(b && length(b) == count);
        uintptr_t address = (uintptr_t)b - 4;
        CHECK(HeapValidate(heap, 0, (void *)address));
        CHECK(HeapSize(heap, 0, (void *)address) == 6 + count + (count & 1));
        release(b);
        CHECK(!HeapValidate(heap, 0, (void *)address));
    }
    return 0;
}
int main(void) {
    HMODULE dll = LoadLibraryA("oleaut32.dll");
    CHECK(dll);
    Disable named = (Disable)GetProcAddress(dll, "SetOaNoCache");
    Disable numbered = (Disable)GetProcAddress(dll, MAKEINTRESOURCEA(327));
    alloc = (void *)GetProcAddress(dll, "SysAllocStringByteLen");
    release = (void *)GetProcAddress(dll, "SysFreeString");
    length = (void *)GetProcAddress(dll, "SysStringByteLen");
    CHECK(named && numbered == named && alloc && release && length);
    CHECK(immediate_free() == 0);
    BSTR live = alloc("Cache", 5);
    CHECK(live);
    uintptr_t base = (uintptr_t)live - 4;
    named();
    numbered();
    CHECK(length(live) == 5 && !memcmp(live, "Cache", 5));
    CHECK(HeapValidate(GetProcessHeap(), 0, (void *)base));
    release(live);
    CHECK(!HeapValidate(GetProcessHeap(), 0, (void *)base));
    CHECK(immediate_free() == 0);
    puts("PASS ole_bstr_cache");
    return 0;
}
