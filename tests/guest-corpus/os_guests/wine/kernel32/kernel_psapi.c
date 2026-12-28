// Self-checking Win64 guest for the split KernelBase and PSAPI providers.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, type, name, ...)                                           \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

static int module_refs(HMODULE k32) {
    BIND(k32, BOOL, GetModuleHandleExW, DWORD, LPCWSTR, HMODULE *);
    BIND(k32, BOOL, GetModuleHandleExA, DWORD, LPCSTR, HMODULE *);
    BIND(k32, BOOL, SetDllDirectoryW, LPCWSTR);
    BIND(k32, DWORD, GetDllDirectoryW, DWORD, LPWSTR);
    BIND(k32, DWORD, GetDllDirectoryA, DWORD, LPSTR);

    HMODULE main_exe = GetModuleHandleA(NULL), handle = k32;
    CHECK(main_exe && !pGetModuleHandleExW(3, (LPCWSTR)(uintptr_t)1, &handle));
    CHECK(!handle && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pGetModuleHandleExW(6, (LPCWSTR)((BYTE *)main_exe + 1), &handle));
    CHECK(handle == main_exe);
    CHECK(pGetModuleHandleExA(0, "kernel32", &handle) && handle == k32);
    CHECK(FreeLibrary(handle));
    CHECK(GetModuleHandleW(L"kernel32.dll") == k32);

    WCHAR previous[512];
    DWORD count = pGetDllDirectoryW(512, previous);
    CHECK(count < 512);
    static const WCHAR path[] = L"C:/tmp/../GuestDir\\";
    static const char path_a[] = "C:/tmp/../GuestDir\\";
    const DWORD needed = (DWORD)(sizeof(path) / sizeof(path[0]));
    BYTE packed[128];
    memset(packed, 0xab, sizeof(packed));
    CHECK(pSetDllDirectoryW(path));
    CHECK(pGetDllDirectoryW(0, NULL) == needed);
    CHECK(pGetDllDirectoryW(needed - 1, (WCHAR *)(packed + 1)) == needed);
    CHECK(!packed[1] && !packed[2] && packed[3] == 0xab);
    CHECK(pGetDllDirectoryW(needed, (WCHAR *)(packed + 1)) == needed - 1);
    CHECK(!memcmp(packed + 1, path, sizeof(path)));
    CHECK(packed[0] == 0xab && packed[1 + sizeof(path)] == 0xab);
    char a[128];
    CHECK(pGetDllDirectoryA(sizeof(a), a) == sizeof(path_a) - 1);
    CHECK(!memcmp(a, path_a, sizeof(path_a)));
    CHECK(pSetDllDirectoryW(count ? previous : NULL));
    return 0;
}

static int utilities(HMODULE base) {
    BIND(base, BOOL, CompareObjectHandles, HANDLE, HANDLE);
    BIND(base, BOOL, IsCharXDigitW, WCHAR);
    BIND(base, BOOL, IsCharPunctW, WCHAR);
    BIND(base, const WCHAR *, PathFindFileNameW, LPCWSTR);
    BIND(base, BOOL, StrToIntExW, LPCWSTR, DWORD, int *);
    CHECK(pIsCharXDigitW(L'f') && !pIsCharXDigitW(L'x'));
    CHECK(pIsCharPunctW(L'!') && !pIsCharPunctW(L' '));
    const WCHAR path[] = L"C:\\tmp\\0x2a";
    const WCHAR *leaf = pPathFindFileNameW(path);
    int result = 0;
    CHECK(leaf == path + 7 && pStrToIntExW(leaf, 1, &result) && result == 42);
    HANDLE self = GetCurrentProcess(), dup = NULL;
    HANDLE event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(event && DuplicateHandle(self, event, self, &dup, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(pCompareObjectHandles(dup, event));
    CHECK(!pCompareObjectHandles(self, GetCurrentThread()) && GetLastError() == 1656);
    CHECK(CloseHandle(dup));
    CHECK(!pCompareObjectHandles(dup, event) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(event));
    return 0;
}

struct module_info {
    HMODULE base;
    DWORD size;
    void *entry;
};
_Static_assert(sizeof(struct module_info) == 24, "Win64 MODULEINFO");
static int resident_pages(HMODULE api, BYTE *area) {
    BIND(api, BOOL, QueryWorkingSet, HANDLE, void *, DWORD);
    BIND(GetModuleHandleA("kernel32.dll"), BOOL, K32QueryWorkingSet, HANDLE, void *, DWORD);
    BIND(GetModuleHandleA("ntdll.dll"), LONG, NtQueryVirtualMemory, HANDLE, const void *, DWORD, void *,
         SIZE_T, SIZE_T *);
    HANDLE self = GetCurrentProcess();
    BYTE short_buf[18];
    memset(short_buf, 0xcd, sizeof(short_buf));
    CHECK(!pQueryWorkingSet(self, short_buf + 1, 15));
    CHECK(GetLastError() == ERROR_BAD_LENGTH);
    SIZE_T needed = 0, count = 0;
    CHECK((DWORD)pNtQueryVirtualMemory(self, NULL, 1, short_buf + 1, 8, &needed) == 0xc0000004u);
    memcpy(&count, short_buf + 1, 8);
    CHECK(count && count < (1u << 24) && needed == (count + 1) * sizeof(SIZE_T));
    CHECK(short_buf[0] == 0xcd && short_buf[9] == 0xcd && short_buf[17] == 0xcd);
    CHECK(!pQueryWorkingSet(GetCurrentThread(), short_buf + 1, 8));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    DWORD capacity = (DWORD)needed + 65536;
    BYTE *storage = HeapAlloc(GetProcessHeap(), 0, (SIZE_T)capacity + 2);
    CHECK(storage);
    storage[0] = storage[capacity + 1] = 0xaa;
    CHECK(pK32QueryWorkingSet(self, storage + 1, capacity));
    memcpy(&count, storage + 1, 8);
    CHECK(count && (count + 1) * 8 <= capacity);
    BOOL found = FALSE;
    SIZE_T last = 0;
    for (SIZE_T i = 1; i <= count; ++i) {
        SIZE_T block;
        memcpy(&block, storage + 1 + i * 8, 8);
        SIZE_T address = block & ~(SIZE_T)0xfff;
        CHECK(address > last);
        last = address;
        if (address == (SIZE_T)area) {
            CHECK((block & 31) == 4 && !(block & 0x100));
            found = TRUE;
        }
    }
    CHECK(found && storage[0] == 0xaa && storage[capacity + 1] == 0xaa);
    CHECK(HeapFree(GetProcessHeap(), 0, storage));
    return 0;
}

static int process_status(HMODULE api) {
    BIND(api, BOOL, EnumProcesses, DWORD *, DWORD, DWORD *);
    BIND(api, BOOL, EnumProcessModulesEx, HANDLE, HMODULE *, DWORD, DWORD *, DWORD);
    BIND(api, BOOL, GetModuleInformation, HANDLE, HMODULE, void *, DWORD);
    BIND(api, DWORD, GetProcessImageFileNameA, HANDLE, LPSTR, DWORD);
    BIND(api, BOOL, QueryWorkingSetEx, HANDLE, void *, DWORD);

    HANDLE self = GetCurrentProcess();
    DWORD count = 0, ids[2] = {0, 0xcccccccc};
    CHECK(pEnumProcesses(ids, 7, &count));
    CHECK(count == 4 && ids[0] == GetCurrentProcessId() && ids[1] == 0xcccccccc);
    HMODULE module = NULL;
    CHECK(pEnumProcessModulesEx(self, &module, sizeof(module), &count, 1));
    CHECK(!module && !count);
    CHECK(pEnumProcessModulesEx(self, &module, sizeof(module), &count, 3));
    CHECK(module && module == GetModuleHandleA(NULL) && count >= sizeof(HMODULE));
    CHECK(!pEnumProcessModulesEx(self, &module, sizeof(module), &count, 4));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE packed[32];
    memset(packed, 0xab, sizeof(packed));
    CHECK(!pGetModuleInformation(self, module, packed + 1, 23));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(!pGetModuleInformation(self, (HMODULE)(uintptr_t)1, packed + 1, 24));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && packed[1] == 0xab);
    CHECK(pGetModuleInformation(self, module, packed + 1, 24));
    struct module_info info;
    memcpy(&info, packed + 1, sizeof(info));
    CHECK(info.base == module && info.size && info.entry);
    CHECK(packed[0] == 0xab && packed[25] == 0xab);
    char native[1024], query[1024];
    count = sizeof(query);
    CHECK(QueryFullProcessImageNameA(self, 1, query, &count));
    CHECK(count && count < sizeof(query));
    CHECK(pGetProcessImageFileNameA(self, native, sizeof(native)) == count);
    CHECK(!memcmp(native, query, count + 1));
    CHECK(!pGetProcessImageFileNameA(self, native, count));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);

    BYTE *area = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(area);
    *(volatile BYTE *)(area + 7) = 0x31;
    uintptr_t slots[5] = {(uintptr_t)(area + 7), 0, 0, 1, 0xdeadbeef};
    CHECK(!pQueryWorkingSetEx(self, slots, 15) && GetLastError() == ERROR_BAD_LENGTH);
    CHECK(pQueryWorkingSetEx(self, slots, sizeof(slots)));
    CHECK(slots[0] == (uintptr_t)(area + 7) && (slots[1] & 1));
    CHECK(((slots[1] >> 4) & 0x7ff) == PAGE_READWRITE);
    CHECK(slots[2] == 0 && slots[3] == 0 && slots[4] == 0xdeadbeef);
    CHECK(!resident_pages(api, area));
    CHECK(VirtualFree(area, 0, MEM_RELEASE));
    return 0;
}

int main(void) {
    HMODULE kernel = GetModuleHandleA("kernel32.dll");
    HMODULE base = LoadLibraryA("kernelbase.dll");
    HMODULE api = LoadLibraryA("psapi.dll");
    CHECK(kernel && base && api);
    CHECK(!module_refs(kernel));
    CHECK(!utilities(base));
    CHECK(!process_status(api));
    CHECK(FreeLibrary(api) && FreeLibrary(base));
    puts("PASS kernel_psapi");
    return 0;
}
