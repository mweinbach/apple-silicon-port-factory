// Explicit guest settings, counted-host matching and cache configuration.
// For the isolated runtime fixture only. No HTTP or filesystem mutation.
#define SECURITY_WIN32
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
#include <winineti.h>
#include <stddef.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

_Static_assert(sizeof(INTERNET_CACHE_CONFIG_INFOA) == 300, "ANSI cache configuration");
_Static_assert(sizeof(INTERNET_CACHE_CONFIG_INFOW) == 560, "wide cache configuration");
_Static_assert(offsetof(INTERNET_CACHE_CONFIG_INFOA, CachePath) == 28, "inline cache path");
_Static_assert(offsetof(INTERNET_CACHE_CONFIG_INFOW, dwNormalUsage) == 552, "usage offset");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(GetUrlCacheConfigInfoA);
    BIND(GetUrlCacheConfigInfoW);
    BIND(IsHostInProxyBypassList);
    BIND(PrivacyGetZonePreferenceW);
    BIND(PrivacySetZonePreferenceW);
    BIND(InternetSetCookieExA);
    BIND(InternetSetCookieExW);
    BIND(InternetGetCookieA);
    BIND(InternetSetOptionA);
    BOOL(WINAPI * free_a)(LPCSTR, DWORD, DWORD) = (void *)GetProcAddress(inet, "FreeUrlCacheSpaceA");
    BOOL(WINAPI * free_w)(LPCWSTR, DWORD, DWORD) = (void *)GetProcAddress(inet, "FreeUrlCacheSpaceW");
    CHECK(free_a && free_w);
    CHECK(!free_a(NULL, 0, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!free_w(NULL, 101, 0) && GetLastError() == ERROR_INVALID_PARAMETER);

    INTERNET_CACHE_CONFIG_INFOA a = {0};
    a.dwStructSize = sizeof(a) - 1;
    CHECK(p_GetUrlCacheConfigInfoA(&a, NULL, CACHE_CONFIG_CONTENT_PATHS_FC));
    CHECK(a.dwStructSize == sizeof(a) - 1 && a.dwNumCachePaths == 1 && a.dwQuota > 0);
    CHECK(strstr(a.CachePath, "\\INetCache\\IE\\"));
    CHECK(p_GetUrlCacheConfigInfoA(&a, NULL, CACHE_CONFIG_COOKIES_PATHS_FC));
    CHECK(strstr(a.CachePath, "\\INetCookies\\"));
    BYTE raw[562];
    memset(raw, 0x66, sizeof(raw));
    CHECK(p_GetUrlCacheConfigInfoW((void *)(raw + 1), NULL, CACHE_CONFIG_HISTORY_PATHS_FC));
    INTERNET_CACHE_CONFIG_INFOW w;
    memcpy(&w, raw + 1, sizeof(w));
    CHECK(w.dwStructSize == 0x66666666 && raw[0] == 0x66 && raw[561] == 0x66);
    size_t suffix = sizeof(L"\\History.IE5\\") / sizeof(WCHAR) - 1, len = wcslen(w.CachePath);
    CHECK(len >= suffix &&
          !memcmp(w.CachePath + len - suffix, L"\\History.IE5\\", (suffix + 1) * sizeof(WCHAR)));
    CHECK(!p_GetUrlCacheConfigInfoW(&w, NULL, CACHE_CONFIG_HISTORY_PATHS_FC | CACHE_CONFIG_CONTENT_PATHS_FC));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(123);
    CHECK(p_IsHostInProxyBypassList(INTERNET_SCHEME_HTTP, "localhost/trailing", 9));
    CHECK(GetLastError() == 123);
    CHECK(p_IsHostInProxyBypassList(INTERNET_SCHEME_HTTPS, "127.0.0.1", 9));
    CHECK(!p_IsHostInProxyBypassList(INTERNET_SCHEME_HTTP, "example.invalid", 15));
    CHECK(!p_IsHostInProxyBypassList(INTERNET_SCHEME_HTTP, NULL, 1) &&
          GetLastError() == ERROR_INVALID_PARAMETER);

    DWORD original = 99, current = 99;
    CHECK(!p_PrivacyGetZonePreferenceW(3, 0, &original, NULL, NULL));
    CHECK(original == PRIVACY_TEMPLATE_MEDIUM);
    const WCHAR rules[] = L"IE6-P3PSettings/V1: nopolicy=d session=a";
    CHECK(!p_PrivacySetZonePreferenceW(3, 0, PRIVACY_TEMPLATE_CUSTOM, rules));
    DWORD count = 1;
    WCHAR text[128];
    CHECK(p_PrivacyGetZonePreferenceW(3, 0, &current, text, &count) == ERROR_MORE_DATA);
    CHECK(count == sizeof(rules) / sizeof(WCHAR));
    CHECK(!p_PrivacyGetZonePreferenceW(3, 0, &current, text, &count));
    CHECK(current == PRIVACY_TEMPLATE_CUSTOM && !memcmp(text, rules, sizeof(rules)));
    const CHAR url[] = "https://privacy.invalid/";
    CHECK(p_InternetSetCookieExA(url, NULL, "dated=1; expires=Fri, 01 Jan 2100 00:00:00 GMT", 0, 0) ==
          COOKIE_STATE_DOWNGRADE);
    CHECK(p_InternetSetOptionA(NULL, INTERNET_OPTION_END_BROWSER_SESSION, NULL, 0));
    CHECK(!p_InternetGetCookieA(url, NULL, NULL, &count));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
    const WCHAR compact[] = L"IE6-P3PSettings/V1: /FIN&CONi=a/ /FIN=r/ /CON&!TEL=a/ nopolicy=r /=r/";
    CHECK(!p_PrivacySetZonePreferenceW(3, 0, PRIVACY_TEMPLATE_CUSTOM, compact));
    DWORD flags = INTERNET_COOKIE_EVALUATE_P3P;
    CHECK(p_InternetSetCookieExA(url, NULL, "k=v", flags, (DWORD_PTR) "CP=\"FIN CONi\"") ==
          COOKIE_STATE_ACCEPT);
    CHECK(p_InternetSetCookieExA(url, NULL, "k=bad", flags, (DWORD_PTR) "CP=\"FIN CONo\"") ==
          COOKIE_STATE_REJECT);
    CHECK(p_InternetSetCookieExA(url, NULL, "k=bad", flags, 0) == COOKIE_STATE_REJECT);
    WCHAR p3p[] = L"P3P: CP=\"CON\"";
    BYTE unaligned[sizeof(p3p) + 2];
    memset(unaligned, 0x55, sizeof(unaligned));
    memcpy(unaligned + 1, p3p, sizeof(p3p));
    CHECK(p_InternetSetCookieExW(L"https://privacy.invalid/", NULL, L"w=1", flags,
                                 (DWORD_PTR)(unaligned + 1)) == COOKIE_STATE_ACCEPT);
    CHECK(unaligned[0] == 0x55 && unaligned[sizeof(unaligned) - 1] == 0x55);
    CHAR data[32];
    count = sizeof(data);
    CHECK(p_InternetGetCookieA(url, NULL, data, &count));
    CHECK(!strcmp(data, "k=v; w=1"));
    CHECK(!p_PrivacySetZonePreferenceW(3, 0, PRIVACY_TEMPLATE_CUSTOM, L"IE6-P3PSettings/V1: /FIN=r/ /=a/"));
    count = sizeof(data);
    CHECK(p_InternetGetCookieA(url, NULL, data, &count));
    CHECK(!strcmp(data, "w=1"));
    CHECK(p_InternetSetOptionA(NULL, INTERNET_OPTION_END_BROWSER_SESSION, NULL, 0));
    CHECK(!p_PrivacySetZonePreferenceW(3, 0, original, NULL));
    CHECK(!p_PrivacyGetZonePreferenceW(3, 0, &current, NULL, NULL));
    CHECK(current == original);
    puts("PASS wininet_offline");
    return 0;
}
