// WinINet guest cookie policy probe. No automatic HTTP transport or disk access.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(InternetSetPerSiteCookieDecisionA);
    BIND(InternetSetPerSiteCookieDecisionW);
    BIND(InternetGetPerSiteCookieDecisionA);
    BIND(InternetGetPerSiteCookieDecisionW);
    BIND(InternetEnumPerSiteCookieDecisionA);
    BIND(InternetEnumPerSiteCookieDecisionW);
    BIND(InternetClearAllPerSiteCookieDecisions);
    BIND(InternetSetCookieExA);
    BIND(InternetGetCookieExA);
    BIND(InternetSetOptionW);

    const CHAR site[] = "portal.site.invalid";
    const CHAR url[] = "https://portal.site.invalid/home";
    const WCHAR other[] = L"assets.site.invalid";
    CHECK(p_InternetSetPerSiteCookieDecisionA(site, COOKIE_STATE_REJECT));
    ULONG value = 0;
    CHECK(p_InternetGetPerSiteCookieDecisionW(other, &value));
    CHECK(value == COOKIE_STATE_REJECT);
    CHECK(p_InternetSetCookieExA(url, NULL, "x=1", 0, 0) == COOKIE_STATE_REJECT);
    CHECK(p_InternetSetPerSiteCookieDecisionW(other, COOKIE_STATE_DOWNGRADE));
    CHECK(p_InternetGetPerSiteCookieDecisionA(site, &value));
    CHECK(value == COOKIE_STATE_DOWNGRADE);
    CHAR out[128];
    ULONG size = 0;
    CHECK(!p_InternetEnumPerSiteCookieDecisionA(NULL, &size, &value, 0));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size == sizeof("site.invalid"));
    CHECK(p_InternetEnumPerSiteCookieDecisionA(out, &size, &value, 0));
    CHECK(size == strlen("site.invalid") && !strcmp(out, "site.invalid"));
    BYTE raw[130];
    memset(raw, 0x33, sizeof(raw));
    size = 64;
    CHECK(p_InternetEnumPerSiteCookieDecisionW((void *)(raw + 1), &size, &value, 0));
    CHECK(!memcmp(raw + 1, L"site.invalid", sizeof(L"site.invalid")));
    CHECK(raw[0] == 0x33 && raw[sizeof(L"site.invalid") + 1] == 0x33);
    CHECK(!p_InternetEnumPerSiteCookieDecisionW((void *)(raw + 1), &size, &value, 1));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(p_InternetSetCookieExA(url, NULL, "dated=1; expires=Fri, 01 Jan 2100 00:00:00 GMT", 0, 0) ==
          COOKIE_STATE_DOWNGRADE);
    size = sizeof(out);
    CHECK(p_InternetGetCookieExA(url, NULL, out, &size, 0, NULL));
    CHECK(!strcmp(out, "dated=1"));
    CHECK(p_InternetSetOptionW(NULL, INTERNET_OPTION_END_BROWSER_SESSION, NULL, 0));
    size = sizeof(out);
    CHECK(!p_InternetGetCookieExA(url, NULL, out, &size, 0, NULL));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(p_InternetSetPerSiteCookieDecisionA(site, COOKIE_STATE_ACCEPT));
    CHECK(p_InternetSetCookieExA(url, NULL, "third=ok", INTERNET_COOKIE_THIRD_PARTY, 0) ==
          COOKIE_STATE_ACCEPT);
    size = sizeof(out);
    CHECK(p_InternetGetCookieExA(url, NULL, out, &size, INTERNET_COOKIE_THIRD_PARTY, NULL));
    CHECK(!strcmp(out, "third=ok"));
    CHECK(p_InternetClearAllPerSiteCookieDecisions());
    CHECK(!p_InternetGetPerSiteCookieDecisionA(site, &value));
    CHECK(p_InternetSetOptionW(NULL, INTERNET_OPTION_END_BROWSER_SESSION, NULL, 0));
    puts("PASS wininet_cookie_sites");
    return 0;
}
