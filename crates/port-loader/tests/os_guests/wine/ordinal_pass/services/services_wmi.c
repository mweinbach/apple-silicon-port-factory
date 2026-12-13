#undef _WIN32_WINNT
#include "check.h"
#include <evntprov.h>

typedef ULONG (WINAPI *open_fn)(const GUID *, ULONG, HANDLE *);
typedef ULONG (WINAPI *close_fn)(HANDLE);
typedef ULONG (WINAPI *enum_fn)(GUID *, ULONG *);
typedef ULONG (WINAPI *info_fn)(HANDLE, void *);
typedef ULONG (WINAPI *query_fn)(HANDLE, ULONG *, void *);
typedef ULONG (WINAPI *cb_fn)(const GUID *, void *);
typedef ULONG (WINAPI *remove_fn)(const GUID *);
static void WINAPI callback(void *event) { (void)event; }
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE w = LoadLibraryA("wmi.dll"), a = LoadLibraryA("advapi32.dll");
    CHECK(w && a);
    open_fn open_block = (void *)GetProcAddress(w, "WmiOpenBlock");
    close_fn close_block = (void *)GetProcAddress(a, "WmiCloseBlock");
    enum_fn enumerate = (void *)GetProcAddress(w, "WmiEnumerateGuids");
    info_fn information = (void *)GetProcAddress(w, "WmiQueryGuidInformation");
    query_fn all = (void *)GetProcAddress(w, "WmiQueryAllDataW");
    cb_fn set = (void *)GetProcAddress(w, "SetTraceCallback");
    remove_fn remove_cb = (void *)GetProcAddress(w, "RemoveTraceCallback");
    __typeof__(&EventRegister) start = (void *)GetProcAddress(a, "EventRegister");
    __typeof__(&EventUnregister) end = (void *)GetProcAddress(a, "EventUnregister");
    CHECK(open_block && close_block && enumerate && information && all && set && remove_cb && start && end);
    const GUID guid = {0x53746172,0x4556,0x5447,{1,2,3,4,5,6,7,8}};
    HANDLE block = (HANDLE)(uintptr_t)0xcafe;
    CHECK(open_block(&guid, 1, &block) == ERROR_WMI_GUID_NOT_FOUND && (uintptr_t)block == 0xcafe);
    REGHANDLE provider = 0;
    CHECK(!start(&guid, NULL, NULL, &provider) && provider);
    CHECK(!open_block(&guid, 1, &block) && block);
    ULONG count = 0;
    CHECK(enumerate(NULL, &count) == ERROR_INSUFFICIENT_BUFFER && count);
    GUID *guids = LocalAlloc(0, count * sizeof(GUID));
    CHECK(guids && !enumerate(guids, &count));
    ULONG i;
    for (i = 0; i < count; i++) if (!memcmp(&guid, guids + i, sizeof(GUID))) break;
    CHECK(i < count && !LocalFree(guids));
    BYTE result[10];
    memset(result, 0xcc, sizeof(result));
    CHECK(!information(block, result + 1));
    CHECK(result[0] == 0xcc && result[1] == 8 && !result[5] && result[6] == 1 && result[9] == 0xcc);
    ULONG needed = 0;
    CHECK(all(block, &needed, NULL) == ERROR_WMI_INSTANCE_NOT_FOUND && !needed);
    CHECK(!set(&guid, (void *)callback) && !remove_cb(&guid));
    CHECK(remove_cb(&guid) == ERROR_WMI_GUID_NOT_FOUND);
    CHECK(!end(provider));
    CHECK(information(block, result + 1) == ERROR_WMI_GUID_DISCONNECTED);
    CHECK(!close_block(block) && close_block(block) == ERROR_INVALID_HANDLE);
    puts("PASS services_wmi");
    return 0;
}
