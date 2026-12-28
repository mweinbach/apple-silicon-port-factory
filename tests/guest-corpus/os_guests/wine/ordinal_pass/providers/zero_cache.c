#undef _WIN32_WINNT
#include "check.h"

typedef BOOLEAN (WINAPI *callback)(void *, SIZE_T);
static BOOLEAN (WINAPI *unregister_cb)(callback);
static BYTE range[12];
static int received, missed;

static BOOLEAN WINAPI hit(void *p, SIZE_T len) {
    if (p != range + 1 || len != 7 || !unregister_cb(hit)) return FALSE;
    received++;
    SetLastError(31);
    return TRUE;
}

static BOOLEAN WINAPI miss(void *p, SIZE_T len) {
    if (p == range + 1 && len == 7) missed++;
    return FALSE;
}

int main(void) {
    HMODULE n = GetModuleHandleW(L"ntdll.dll"), k = GetModuleHandleW(L"kernel32.dll");
    LONG (WINAPI *reg)(callback) = (void *)GetProcAddress(n, "RtlRegisterSecureMemoryCacheCallback");
    unregister_cb = (void *)GetProcAddress(n, "RtlDeregisterSecureMemoryCacheCallback");
    BOOLEAN (WINAPI *flush)(void *, SIZE_T) = (void *)GetProcAddress(n, "RtlFlushSecureMemoryCache");
    BOOL (WINAPI *add)(callback) = (void *)GetProcAddress(k, "AddSecureMemoryCacheCallback");
    BOOL (WINAPI *del)(callback) = (void *)GetProcAddress(k, "RemoveSecureMemoryCacheCallback");
    CHECK(reg && unregister_cb && flush && add && del);
    CHECK(reg(NULL) < 0 && !add(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!reg(hit) && add(miss));
    SetLastError(73);
    CHECK(flush(range + 1, 7) && GetLastError() == 73);
    CHECK(received == 1 && missed == 1 && !unregister_cb(hit));
    CHECK(!flush(range + 1, 7) && received == 1 && missed == 2);
    CHECK(del(miss) && !del(miss));
    CHECK(!flush(range + 1, 7) && missed == 2);
    puts("PASS zero_cache");
    return 0;
}
