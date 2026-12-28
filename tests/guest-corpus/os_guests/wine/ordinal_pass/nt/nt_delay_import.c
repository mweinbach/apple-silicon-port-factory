// Resolve one PE32+ delay import, then reject an unknown ordinal with two
// different hooks. The failed slot must remain untouched in both cases.
#undef _WIN32_WINNT
#include "check.h"

typedef void *(WINAPI *resolver_t)(void *, const ULONG *, void *, void *, void *, ULONG);
typedef struct {
    ULONG size;
    const ULONG *desc;
    void *thunk;
    const char *dll;
    ULONG by_name;
    ULONG_PTR api;
    HMODULE loaded;
    void *unused;
    LONG status;
} failure_info;
_Static_assert(sizeof(failure_info) == 72, "Win64 failure information");

static BYTE image[160];
static ULONG descriptor[] = {1, 7, 25, 41, 73, 0, 0, 0};
static int dll_count, sys_count;
static void *WINAPI dll_hook(ULONG event, failure_info *info) {
    dll_count++;
    if (event != 4 || !info || info->size != sizeof(*info) ||
        info->desc != descriptor || info->thunk != image + 49 ||
        info->dll != (const char *)image + 7 || info->by_name ||
        info->api != 65534 || !info->loaded || info->unused || info->status >= 0)
        return NULL;
    return image + 1;
}
static void *WINAPI system_hook(const char *dll, const char *api) {
    sys_count++;
    if (strcmp(dll, "kernel32.dll") || (ULONG_PTR)api != 65534) return NULL;
    return image + 2;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll"), kernel = LoadLibraryW(L"kernel32.dll");
    CHECK(nt && kernel);
    resolver_t resolve = (resolver_t)(void *)GetProcAddress(nt, "LdrResolveDelayLoadedAPI");
    void *expected = (void *)GetProcAddress(kernel, "GetCurrentProcessId");
    CHECK(resolve && expected);
    memcpy(image + 7, "kernel32.dll", sizeof("kernel32.dll"));
    memcpy(image + 103, "GetCurrentProcessId", sizeof("GetCurrentProcessId"));
    ULONG_PTR imports[2] = {101, IMAGE_ORDINAL_FLAG64 | 65534};
    memcpy(image + 73, imports, sizeof(imports));
    memset(image + 41, 0xa5, 16);
    CHECK(!resolve(image, descriptor, NULL, NULL, image + 42, 0));
    CHECK(!resolve(image, descriptor, NULL, NULL, image + 41, 1));
    CHECK(image[41] == 0xa5);
    CHECK(resolve(image, descriptor, NULL, NULL, image + 41, 0) == expected);
    HMODULE cached;
    void *slot;
    memcpy(&cached, image + 25, 8);
    memcpy(&slot, image + 41, 8);
    CHECK(cached == kernel && slot == expected);
    CHECK(resolve(image, descriptor, NULL, (void *)system_hook, image + 49, 0) == image + 2);
    CHECK(sys_count == 1 && !dll_count);
    CHECK(resolve(image, descriptor, (void *)dll_hook, (void *)system_hook, image + 49, 0) == image + 1);
    CHECK(sys_count == 1 && dll_count == 1);
    for (int i = 49; i < 57; ++i) CHECK(image[i] == 0xa5);
    CHECK(FreeLibrary(cached));
    puts("PASS nt_delay_import");
    return 0;
}
