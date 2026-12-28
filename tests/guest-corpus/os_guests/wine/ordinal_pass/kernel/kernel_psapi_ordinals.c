// K32/PSAPI share the guest NT snapshot. The VM has no named paging files.
#define PSAPI_VERSION 1
#undef _WIN32_WINNT
#include "check.h"
#include <psapi.h>
#define IMPORT(name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(ps, #name); \
    CHECK(p##name && GetProcAddress(k, "K32" #name) && GetProcAddress(base, #name) && GetProcAddress(base, "K32" #name))
static BOOL CALLBACK unexpected(void *context, PENUM_PAGE_FILE_INFORMATION info, LPCWSTR file) {
    (void)info; (void)file;
    ++*(DWORD *)context;
    return FALSE;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k = LoadLibraryA("kernel32.dll"), base = LoadLibraryA("kernelbase.dll"), ps = LoadLibraryA("psapi.dll");
    CHECK(k && base && ps);
    IMPORT(EnumDeviceDrivers);
    IMPORT(GetDeviceDriverFileNameW);
    IMPORT(EnumPageFilesW);
    IMPORT(GetPerformanceInfo);
    IMPORT(EmptyWorkingSet);
    IMPORT(InitializeProcessForWsWatch);
    IMPORT(GetWsChanges);
    // SDK and Wine use PDWORD here. Older MinGW headers declare a value.
    typedef BOOL (WINAPI *watch_ex)(HANDLE, PSAPI_WS_WATCH_INFORMATION_EX *, PDWORD);
    watch_ex pGetWsChangesEx = (watch_ex)(void *)GetProcAddress(ps, "GetWsChangesEx");
    CHECK(pGetWsChangesEx && GetProcAddress(base, "K32GetWsChangesEx"));
    CHECK(!GetProcAddress(ps, "K32GetWsChanges"));
    CHECK(!GetProcAddress(k, "EnumDeviceDrivers"));
    BYTE raw[sizeof(PERFORMANCE_INFORMATION)+2];
    memset(raw, 0xcd, sizeof(raw));
    PERFORMANCE_INFORMATION p;
    CHECK(!pGetPerformanceInfo((void *)(raw+1), sizeof(p)-1) && GetLastError() == ERROR_BAD_LENGTH);
    CHECK(raw[1] == 0xcd && raw[sizeof(p)] == 0xcd);
    CHECK(pGetPerformanceInfo((void *)(raw+1), sizeof(p)));
    memcpy(&p, raw+1, sizeof(p));
    CHECK(p.cb == sizeof(p) && p.PageSize == 4096 && p.ProcessCount && p.ThreadCount);
    CHECK(p.PhysicalTotal && p.PhysicalAvailable <= p.PhysicalTotal);
    CHECK(raw[0] == 0xcd && raw[sizeof(raw)-1] == 0xcd);
    DWORD size = 0;
    void *slot = (void *)0x111;
    CHECK(pEnumDeviceDrivers(&slot, sizeof(slot)-1, &size));
    CHECK(slot == (void *)0x111 && size >= sizeof(slot));
    WCHAR text[2] = {42, 43};
    CHECK(!pGetDeviceDriverFileNameW((void *)-1, text, 2));
    CHECK(text[0] == 42 && text[1] == 43);
    DWORD seen = 0;
    CHECK(!pEnumPageFilesW(NULL, &seen) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pEnumPageFilesW(unexpected, &seen) && !seen);
    HANDLE self = GetCurrentProcess();
    CHECK(!pEmptyWorkingSet(NULL) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pInitializeProcessForWsWatch(NULL) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pInitializeProcessForWsWatch(self));
    PSAPI_WS_WATCH_INFORMATION_EX result;
    memset(&result, 0x8f, sizeof(result));
    size = sizeof(result)-1;
    CHECK(!pGetWsChangesEx(self, &result, &size));
    CHECK(size == sizeof(result) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(*(BYTE *)&result == 0x8f);
    CHECK(pGetWsChangesEx(self, &result, &size));
    CHECK(result.BasicInfo.FaultingPc == NULL && size == sizeof(result));
    CHECK(!pGetWsChanges(self, NULL, sizeof(result)) && GetLastError() == ERROR_NOACCESS);
    puts("PASS kernel_psapi_ordinals");
    return 0;
}
