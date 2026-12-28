// Isolated runtime fixture only. Verify process-local cache quota updates.
// No disk writes, cache clearing, downloads or settings persistence.
#define SECURITY_WIN32
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
#include <winineti.h>
#include <stddef.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

_Static_assert(sizeof(INTERNET_CACHE_CONFIG_INFOA) == 300, "Win64 A layout");
_Static_assert(sizeof(INTERNET_CACHE_CONFIG_INFOW) == 560, "Win64 W layout");
_Static_assert(offsetof(INTERNET_CACHE_CONFIG_INFOA, dwQuota) == 8, "A quota");
_Static_assert(offsetof(INTERNET_CACHE_CONFIG_INFOW, dwQuota) == 8, "W quota");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(GetUrlCacheConfigInfoA);
    BIND(GetUrlCacheConfigInfoW);
    BIND(SetUrlCacheConfigInfoA);
    BIND(SetUrlCacheConfigInfoW);
    INTERNET_CACHE_CONFIG_INFOA a = {0};
    INTERNET_CACHE_CONFIG_INFOW w = {0};
    a.dwStructSize = sizeof(a);
    w.dwStructSize = sizeof(w);
    CHECK(p_GetUrlCacheConfigInfoA(&a, NULL, CACHE_CONFIG_QUOTA_FC));
    DWORD previous = a.dwQuota;
    CHECK(previous);
    a.dwQuota = previous == 16384 ? 8192 : 16384;
    BYTE wire[sizeof(w) + 2];
    memset(wire, 0x4c, sizeof(wire));
    memcpy(wire + 1, &a, sizeof(a));
    CHECK(p_SetUrlCacheConfigInfoA((void *)(wire + 1), CACHE_CONFIG_QUOTA_FC));
    CHECK(!memcmp(wire + 1, &a, sizeof(a)) && wire[0] == 0x4c && wire[sizeof(a) + 1] == 0x4c);
    CHECK(p_GetUrlCacheConfigInfoW(&w, NULL, CACHE_CONFIG_QUOTA_FC));
    CHECK(w.dwQuota == a.dwQuota && w.dwStructSize == sizeof(w));
    DWORD current = w.dwQuota;
    w.dwQuota = previous;
    w.dwContainer = 0x400;
    CHECK(!p_SetUrlCacheConfigInfoW(&w, CACHE_CONFIG_QUOTA_FC));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    w.dwContainer = 0;
    CHECK(!p_SetUrlCacheConfigInfoW(&w, CACHE_CONFIG_QUOTA_FC | CACHE_CONFIG_DISK_CACHE_PATHS_FC));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!p_SetUrlCacheConfigInfoW((void *)(wire + 1), CACHE_CONFIG_QUOTA_FC));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!p_SetUrlCacheConfigInfoA(NULL, CACHE_CONFIG_QUOTA_FC));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(p_GetUrlCacheConfigInfoA(&a, NULL, CACHE_CONFIG_QUOTA_FC));
    CHECK(a.dwQuota == current);
    memcpy(wire + 1, &w, sizeof(w));
    CHECK(p_SetUrlCacheConfigInfoW((void *)(wire + 1), CACHE_CONFIG_QUOTA_FC));
    CHECK(!memcmp(wire + 1, &w, sizeof(w)) && wire[0] == 0x4c && wire[sizeof(w) + 1] == 0x4c);
    CHECK(p_GetUrlCacheConfigInfoA(&a, NULL, CACHE_CONFIG_QUOTA_FC));
    CHECK(a.dwQuota == previous);
    puts("PASS wininet_quota");
    return 0;
}
