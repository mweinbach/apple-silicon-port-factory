// Dynamic Win64 guest test for wininet!UrlZonesDetach and live URLMON
// cookie zone-manager consumption (retail wininet.dll 11.00.14393.479).
// Strictly guest-local registry keys and in-memory preferences; cleans up
// all guest state before exit.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define Z_COOKIE_STATE_ACCEPT                1u
#define Z_COOKIE_STATE_REJECT                5u
#define Z_INTERNET_COOKIE_THIRD_PARTY        0x10u
#define Z_INTERNET_COOKIE_EVALUATE_P3P       0x40u
#define Z_INTERNET_OPTION_END_BROWSER_SESS   42u
#define Z_PRIVACY_TEMPLATE_NO_COOKIES        0u
#define Z_PRIVACY_TEMPLATE_CUSTOM            100u
#define Z_URLZONE_TRUSTED                    2u
#define Z_URLZONE_INTERNET                   3u
#define Z_URLZONE_UNTRUSTED                  4u
#define Z_URLPOLICY_ALLOW                    0u
#define Z_URLPOLICY_DISALLOW                 3u

typedef void  (WINAPI *fn_UrlZonesDetach)(void);
typedef DWORD (WINAPI *fn_InternetSetCookieExA)(LPCSTR, LPCSTR, LPCSTR, DWORD, DWORD_PTR);
typedef DWORD (WINAPI *fn_InternetSetCookieExW)(LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD_PTR);
typedef BOOL  (WINAPI *fn_InternetGetCookieExA)(LPCSTR, LPCSTR, LPSTR, LPDWORD, DWORD, LPVOID);
typedef BOOL  (WINAPI *fn_InternetSetOptionA)(LPVOID, DWORD, LPVOID, DWORD);
typedef DWORD (WINAPI *fn_PrivacyGetZonePreferenceW)(DWORD, DWORD, LPDWORD, LPWSTR, LPDWORD);
typedef DWORD (WINAPI *fn_PrivacySetZonePreferenceW)(DWORD, DWORD, DWORD, LPCWSTR);

typedef LONG  (WINAPI *fn_RegSetKeyValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPCVOID, DWORD);
typedef LONG  (WINAPI *fn_RegDeleteKeyValueW)(HKEY, LPCWSTR, LPCWSTR);
typedef LONG  (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);

static const WCHAR kZone3Key[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\Zones\\3";
static const WCHAR kTrustedKey[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\ZoneMap\\Domains\\z356-trusted.invalid";
static const WCHAR kBlockedKey[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\ZoneMap\\Domains\\z356-blocked.invalid";

typedef struct {
    fn_UrlZonesDetach detach;
    fn_InternetSetOptionA set_option;
    fn_PrivacySetZonePreferenceW set_pref;
    fn_RegDeleteKeyValueW del_val;
    fn_RegDeleteKeyW del_key;
    int restore_pref;
    DWORD orig_template;
    WCHAR orig_text[256];
} CleanupCtx;

static void cleanup_guest(const CleanupCtx *c) {
    if (c->del_val) {
        c->del_val(HKEY_CURRENT_USER, kZone3Key, L"1A10");
        c->del_val(HKEY_CURRENT_USER, kTrustedKey, L"https");
        c->del_val(HKEY_CURRENT_USER, kBlockedKey, L"https");
    }
    if (c->del_key) {
        c->del_key(HKEY_CURRENT_USER, kTrustedKey);
        c->del_key(HKEY_CURRENT_USER, kBlockedKey);
    }
    if (c->set_option) {
        c->set_option(NULL, Z_INTERNET_OPTION_END_BROWSER_SESS, NULL, 0);
    }
    if (c->restore_pref && c->set_pref) {
        LPCWSTR pref = (c->orig_template == Z_PRIVACY_TEMPLATE_CUSTOM) ? c->orig_text : NULL;
        c->set_pref(Z_URLZONE_INTERNET, 0, c->orig_template, pref);
    }
    if (c->detach) {
        c->detach();
    }
}

#define CHECK_CLEAN(expr) do {                                                \
    if (!(expr)) {                                                            \
        DWORD err_code = GetLastError();                                      \
        cleanup_guest(&ctx);                                                  \
        fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n",               \
                __LINE__, #expr, err_code);                                   \
        return 1;                                                             \
    }                                                                         \
} while (0)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE inet = LoadLibraryA("wininet.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(inet != NULL && adv != NULL);
    CHECK(is_port_builtin(inet) && is_port_builtin(adv));

    GET(inet, fn_UrlZonesDetach, UrlZonesDetach);
    GET(inet, fn_InternetSetCookieExA, InternetSetCookieExA);
    GET(inet, fn_InternetSetCookieExW, InternetSetCookieExW);
    GET(inet, fn_InternetGetCookieExA, InternetGetCookieExA);
    GET(inet, fn_InternetSetOptionA, InternetSetOptionA);
    GET(inet, fn_PrivacyGetZonePreferenceW, PrivacyGetZonePreferenceW);
    GET(inet, fn_PrivacySetZonePreferenceW, PrivacySetZonePreferenceW);
    GET(adv, fn_RegSetKeyValueW, RegSetKeyValueW);
    GET(adv, fn_RegDeleteKeyValueW, RegDeleteKeyValueW);
    GET(adv, fn_RegDeleteKeyW, RegDeleteKeyW);

    CleanupCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.detach = pUrlZonesDetach;
    ctx.set_option = pInternetSetOptionA;
    ctx.set_pref = pPrivacySetZonePreferenceW;
    ctx.del_val = pRegDeleteKeyValueW;
    ctx.del_key = pRegDeleteKeyW;

    // Cold detach is idempotent and preserves GetLastError.
    SetLastError(4321);
    pUrlZonesDetach();
    CHECK_CLEAN(GetLastError() == 4321);
    pUrlZonesDetach();
    CHECK_CLEAN(GetLastError() == 4321);

    // Save the existing guest preference for Internet zone first-party cookies.
    DWORD orig_len = (DWORD)(sizeof(ctx.orig_text) / sizeof(ctx.orig_text[0]));
    CHECK_CLEAN(pPrivacyGetZonePreferenceW(
        Z_URLZONE_INTERNET, 0, &ctx.orig_template, ctx.orig_text, &orig_len) == 0);
    ctx.restore_pref = 1;

    // Configure a guest custom P3P preference that must survive UrlZonesDetach.
    static const WCHAR kCustomRule[] = L"IE6-P3PSettings/V1: /FIN=a/ nopolicy=a /=r/";
    CHECK_CLEAN(pPrivacySetZonePreferenceW(
        Z_URLZONE_INTERNET, 0, Z_PRIVACY_TEMPLATE_CUSTOM, kCustomRule) == 0);

    // Configure live guest URLMON zone mappings and URLACTION_COOKIES_ENABLED (0x1a10).
    DWORD trusted_zone = Z_URLZONE_TRUSTED;
    DWORD blocked_zone = Z_URLZONE_UNTRUSTED;
    DWORD disallow_policy = Z_URLPOLICY_DISALLOW;
    CHECK_CLEAN(pRegSetKeyValueW(
        HKEY_CURRENT_USER, kTrustedKey, L"https", REG_DWORD, &trusted_zone, sizeof(trusted_zone)) == 0);
    CHECK_CLEAN(pRegSetKeyValueW(
        HKEY_CURRENT_USER, kBlockedKey, L"https", REG_DWORD, &blocked_zone, sizeof(blocked_zone)) == 0);
    CHECK_CLEAN(pRegSetKeyValueW(
        HKEY_CURRENT_USER, kZone3Key, L"1A10", REG_DWORD, &disallow_policy, sizeof(disallow_policy)) == 0);

    // Before detach: live URLMON zone & policy consumer enforces 1A10=DISALLOW
    // and ZoneMap domain assignments.
    DWORD tpl = 999;
    CHECK_CLEAN(pPrivacyGetZonePreferenceW(Z_URLZONE_INTERNET, 0, &tpl, NULL, NULL) == 0);
    CHECK_CLEAN(tpl == Z_PRIVACY_TEMPLATE_NO_COOKIES);

    const char *inet_url = "https://z356-guest.invalid/";
    const char *trusted_url = "https://z356-trusted.invalid/";
    const char *blocked_url = "https://z356-blocked.invalid/";

    CHECK_CLEAN(pInternetSetCookieExA(inet_url, NULL, "k=1", 0, 0) == Z_COOKIE_STATE_REJECT);
    CHECK_CLEAN(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK_CLEAN(pInternetSetCookieExA(blocked_url, NULL, "b=1", 0, 0) == Z_COOKIE_STATE_REJECT);
    CHECK_CLEAN(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK_CLEAN(pInternetSetCookieExA(trusted_url, NULL, "t=1", 0, 0) == Z_COOKIE_STATE_ACCEPT);

    char out[64];
    DWORD out_len = sizeof(out);
    CHECK_CLEAN(pInternetGetCookieExA(trusted_url, NULL, out, &out_len, 0, NULL));
    CHECK_CLEAN(strcmp(out, "t=1") == 0);

    // Detach releases cached URLMON managers and preserves GetLastError.
    SetLastError(7777);
    pUrlZonesDetach();
    CHECK_CLEAN(GetLastError() == 7777);

    // After detach: reinitialized managers observe updated live policy (1A10=ALLOW).
    DWORD allow_policy = Z_URLPOLICY_ALLOW;
    CHECK_CLEAN(pRegSetKeyValueW(
        HKEY_CURRENT_USER, kZone3Key, L"1A10", REG_DWORD, &allow_policy, sizeof(allow_policy)) == 0);
    CHECK_CLEAN(pInternetSetCookieExA(
        inet_url, NULL, "third=1", Z_INTERNET_COOKIE_THIRD_PARTY, 0) == Z_COOKIE_STATE_ACCEPT);
    out_len = sizeof(out);
    CHECK_CLEAN(pInternetGetCookieExA(
        inet_url, NULL, out, &out_len, Z_INTERNET_COOKIE_THIRD_PARTY, NULL));
    CHECK_CLEAN(strcmp(out, "third=1") == 0);

    // Remove 1A10 and detach again: guest custom privacy preference must remain preserved
    // and actively govern cookie evaluation.
    CHECK_CLEAN(pRegDeleteKeyValueW(HKEY_CURRENT_USER, kZone3Key, L"1A10") == 0);
    pUrlZonesDetach();

    WCHAR text[128];
    DWORD text_len = (DWORD)(sizeof(text) / sizeof(text[0]));
    tpl = 999;
    CHECK_CLEAN(pPrivacyGetZonePreferenceW(Z_URLZONE_INTERNET, 0, &tpl, text, &text_len) == 0);
    CHECK_CLEAN(tpl == Z_PRIVACY_TEMPLATE_CUSTOM);
    CHECK_CLEAN(wcscmp(text, kCustomRule) == 0);

    CHECK_CLEAN(pInternetSetCookieExW(
        L"https://z356-guest.invalid/",
        NULL,
        L"ok=1",
        Z_INTERNET_COOKIE_EVALUATE_P3P,
        (DWORD_PTR)L"CP=\"FIN\"") == Z_COOKIE_STATE_ACCEPT);
    CHECK_CLEAN(pInternetSetCookieExW(
        L"https://z356-guest.invalid/",
        NULL,
        L"no=1",
        Z_INTERNET_COOKIE_EVALUATE_P3P,
        (DWORD_PTR)L"CP=\"CON\"") == Z_COOKIE_STATE_REJECT);
    CHECK_CLEAN(GetLastError() == ERROR_ACCESS_DENIED);

    cleanup_guest(&ctx);

    // Verify original guest preference was restored cleanly.
    tpl = 999;
    CHECK(pPrivacyGetZonePreferenceW(Z_URLZONE_INTERNET, 0, &tpl, NULL, NULL) == 0);
    CHECK(tpl == ctx.orig_template);
    pUrlZonesDetach();

    puts("PASS zero_zones356");
    return 0;
}
