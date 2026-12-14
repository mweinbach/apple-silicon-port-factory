// Dynamic Win64 guest test for verified Win10 19041 / Win11 24H2 kernelbase.dll
// per-user NLS override query exports (nls238):
//   GetUserInfo     (Win10 19041 ord #816 RVA 0xcb0c0; Win11 26100 ord #878 RVA 0x13e0a0)
//   GetUserInfoWord (Win10 19041 ord #817 RVA 0xcb0f0; Win11 26100 ord #879 RVA 0x13e0d0)
//
// Strictly guest-local via a private HKCU override hive (RegOverridePredefKey).
// Named-only export resolution (never hijacks retail ordinals).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u
#define BIND(mod, name, type)                                   \
    type p##name = (type)(void *)GetProcAddress((mod), #name);  \
    CHECK(p##name != NULL)

#ifndef LOCALE_USER_DEFAULT
#define LOCALE_USER_DEFAULT 0x0400u
#endif
#ifndef LOCALE_IMEASURE
#define LOCALE_IMEASURE 0x000Du
#endif
#ifndef LOCALE_SDECIMAL
#define LOCALE_SDECIMAL 0x000Eu
#endif
#ifndef LOCALE_IDIGITS
#define LOCALE_IDIGITS 0x0011u
#endif
#ifndef LOCALE_ILZERO
#define LOCALE_ILZERO 0x0012u
#endif
#ifndef LOCALE_SCURRENCY
#define LOCALE_SCURRENCY 0x0014u
#endif
#ifndef LOCALE_SINTLSYMBOL
#define LOCALE_SINTLSYMBOL 0x0015u
#endif
#ifndef LOCALE_INEGCURR
#define LOCALE_INEGCURR 0x001Cu
#endif
#ifndef LOCALE_SSHORTDATE
#define LOCALE_SSHORTDATE 0x001Fu
#endif
#ifndef LOCALE_SPOSITIVESIGN
#define LOCALE_SPOSITIVESIGN 0x0050u
#endif
#ifndef LOCALE_ICALENDARTYPE
#define LOCALE_ICALENDARTYPE 0x1009u
#endif
#ifndef LOCALE_IFIRSTDAYOFWEEK
#define LOCALE_IFIRSTDAYOFWEEK 0x100Cu
#endif

/* Corroborated NLS_USER_INFO byte offsets (Win10 19041 & Win11 26100). */
#define OFF_SDECIMAL        ((SIZE_T)0x0b6u)
#define OFF_SPOSITIVESIGN   ((SIZE_T)0x122u)
#define OFF_SSHORTDATE      ((SIZE_T)0x2beu)
#define OFF_ICOUNTRY        ((SIZE_T)0x4a4u)
#define OFF_IMEASURE        ((SIZE_T)0x4a6u)
#define OFF_IDIGITS         ((SIZE_T)0x4aau)
#define OFF_ILZERO          ((SIZE_T)0x4acu)
#define OFF_INEGCURR        ((SIZE_T)0x4b6u)
#define OFF_IFIRSTDAYOFWEEK ((SIZE_T)0x4b8u)
#define OFF_SCURRENCY       ((SIZE_T)0x4bcu)
#define OFF_ICALENDARTYPE   ((SIZE_T)0x4d8u)
#define OFF_CURRENCIES      ((SIZE_T)0x4dau)

#define SENTINEL_UNSET ((WORD)0xFFFFu)

typedef BOOL (WINAPI *GetUserInfoFn)(const void *, SIZE_T, LPWSTR, SIZE_T, BOOL);
typedef BOOL (WINAPI *GetUserInfoWordFn)(const void *, SIZE_T, WORD *);
typedef const void *(WINAPI *NlsValidateLocaleFn)(LCID *, DWORD);
typedef BOOL (WINAPI *SetLocaleInfoWFn)(LCID, LCTYPE, LPCWSTR);
typedef BOOL (WINAPI *InvalidateNLSCacheFn)(void);

typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LSTATUS (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegDeleteTreeWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegOverridePredefKeyFn)(HKEY, HKEY);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

static const wchar_t kHiveName[] = L"GuestTestNls238UserOverrides";
static const wchar_t kIntlKey[]  = L"Control Panel\\International";

static int set_intl_raw(
    RegCreateKeyExWFn pRegCreateKeyExW,
    RegSetValueExWFn pRegSetValueExW,
    RegCloseKeyFn pRegCloseKey,
    const wchar_t *name,
    DWORD type,
    const void *data,
    DWORD bytes
) {
    HKEY h = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, kIntlKey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, &disp
    ) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
        h, name, 0, type, (const BYTE *)data, bytes
    ) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h) == ERROR_SUCCESS);
    return 0;
}

static int set_intl_sz(
    RegCreateKeyExWFn pRegCreateKeyExW,
    RegSetValueExWFn pRegSetValueExW,
    RegCloseKeyFn pRegCloseKey,
    const wchar_t *name,
    const wchar_t *text
) {
    DWORD bytes = (DWORD)((wcslen(text) + 1u) * sizeof(wchar_t));
    return set_intl_raw(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, name, REG_SZ, text, bytes
    );
}

static int delete_intl_val(
    RegOpenKeyExWFn pRegOpenKeyExW,
    RegDeleteValueWFn pRegDeleteValueW,
    RegCloseKeyFn pRegCloseKey,
    const wchar_t *name
) {
    HKEY h = NULL;
    CHECK(pRegOpenKeyExW(HKEY_CURRENT_USER, kIntlKey, 0, KEY_ALL_ACCESS, &h) == ERROR_SUCCESS);
    CHECK(pRegDeleteValueW(h, name) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h) == ERROR_SUCCESS);
    return 0;
}

static int run_tests(
    GetUserInfoFn pGetUserInfo,
    GetUserInfoWordFn pGetUserInfoWord,
    NlsValidateLocaleFn pNlsValidateLocale,
    SetLocaleInfoWFn pSetLocaleInfoW,
    RegCreateKeyExWFn pRegCreateKeyExW,
    RegOpenKeyExWFn pRegOpenKeyExW,
    RegSetValueExWFn pRegSetValueExW,
    RegDeleteValueWFn pRegDeleteValueW,
    RegCloseKeyFn pRegCloseKey
) {
    LCID def_lcid = LOCALE_USER_DEFAULT;
    const void *def_tok = pNlsValidateLocale(&def_lcid, 0);
    CHECK(def_tok != NULL);

    LCID user_lcid = GetUserDefaultLCID();
    LCID other_lcid = (user_lcid == 0x0411u) ? 0x0407u : 0x0411u;
    const void *other_tok = pNlsValidateLocale(&other_lcid, 0);
    CHECK(other_tok != NULL && other_tok != def_tok);

    /* 1. Early exits: fieldOffset == 0 or cchData < 2 must not touch lpData or LastError. */
    SetLastError(0x1357u);
    uint16_t untouched[4] = { 0xBEEFu, 0xBEEFu, 0xBEEFu, 0xBEEFu };
    CHECK(pGetUserInfo(def_tok, 0, (LPWSTR)untouched, 4, FALSE) == FALSE);
    CHECK(untouched[0] == 0xBEEFu && untouched[1] == 0xBEEFu);
    CHECK(pGetUserInfo(def_tok, 0, NULL, 4, FALSE) == FALSE);
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)untouched, 0, FALSE) == FALSE);
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)untouched, 1, TRUE) == FALSE);
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, NULL, 1, FALSE) == FALSE);
    CHECK(untouched[0] == 0xBEEFu && untouched[1] == 0xBEEFu);
    CHECK(GetLastError() == 0x1357u);

    /* 2. Absent overrides write 0xFFFF sentinel and return FALSE. */
    uint16_t buf[32];
    for (size_t i = 0; i < 32; ++i) buf[i] = 0x1234u;
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)buf, 32, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);

    WORD word = 0x5678u;
    CHECK(pGetUserInfoWord(def_tok, OFF_IMEASURE, &word) == FALSE);
    CHECK(word == SENTINEL_UNSET);
    CHECK(GetLastError() == 0x1357u);

    /* 3. Positive integration via SetLocaleInfoW per-user overrides. */
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, L",") == TRUE);
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SSHORTDATE, L"yyyy-MM-dd") == TRUE);
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SINTLSYMBOL, L"EUR") == TRUE);
    const wchar_t euro_w[2] = { 0x20ACu, 0 };
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SCURRENCY, euro_w) == TRUE);
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_IMEASURE, L"0") == TRUE);
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_IDIGITS, L"4") == TRUE);
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_ILZERO, L"1") == TRUE);
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_INEGCURR, L"12") == TRUE);
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_IFIRSTDAYOFWEEK, L"6") == TRUE);
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_ICALENDARTYPE, L"1") == TRUE);

    SetLastError(0x2468u);
    memset(buf, 0xAA, sizeof(buf));
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)buf, 32, FALSE) == TRUE);
    CHECK(buf[0] == 1u && buf[1] == (uint16_t)',' && buf[2] == 0u);
    CHECK(GetLastError() == 0x2468u);

    /* Exact capacity boundary: "yyyy-MM-dd" (10 chars) requires 12 WCHARs. */
    memset(buf, 0xAA, sizeof(buf));
    CHECK(pGetUserInfo(def_tok, OFF_SSHORTDATE, (LPWSTR)buf, 11, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);
    memset(buf, 0xAA, sizeof(buf));
    CHECK(pGetUserInfo(def_tok, OFF_SSHORTDATE, (LPWSTR)buf, 12, TRUE) == TRUE);
    CHECK(buf[0] == 10u && wcscmp((const wchar_t *)(buf + 1), L"yyyy-MM-dd") == 0);
    CHECK(buf[11] == 0u);

    /* Explicit Currencies (0x4da) and non-ASCII sCurrency (0x4bc). */
    memset(buf, 0xAA, sizeof(buf));
    CHECK(pGetUserInfo(def_tok, OFF_CURRENCIES, (LPWSTR)buf, 5, TRUE) == TRUE);
    CHECK(buf[0] == 3u && buf[1] == 'E' && buf[2] == 'U' && buf[3] == 'R' && buf[4] == 0u);

    memset(buf, 0xAA, sizeof(buf));
    CHECK(pGetUserInfo(def_tok, OFF_SCURRENCY, (LPWSTR)buf, 3, TRUE) == TRUE);
    CHECK(buf[0] == 1u && buf[1] == 0x20ACu && buf[2] == 0u);

    /* Word fields from SetLocaleInfoW. */
    const struct { SIZE_T off; WORD expected; } word_cases[] = {
        { OFF_IMEASURE,        0u },
        { OFF_IDIGITS,         4u },
        { OFF_ILZERO,          1u },
        { OFF_INEGCURR,       12u },
        { OFF_IFIRSTDAYOFWEEK, 6u },
        { OFF_ICALENDARTYPE,   1u },
    };
    for (size_t i = 0; i < sizeof(word_cases) / sizeof(word_cases[0]); ++i) {
        word = 0x7777u;
        CHECK(pGetUserInfoWord(def_tok, word_cases[i].off, &word) == TRUE);
        CHECK(word == word_cases[i].expected);
    }
    CHECK(GetLastError() == 0x2468u);

    /* 4. Win64 5th stack argument (fCheckNonEmpty) on empty vs non-empty strings. */
    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SPOSITIVESIGN, L"") == TRUE);
    memset(buf, 0xAA, sizeof(buf));
    CHECK(pGetUserInfo(def_tok, OFF_SPOSITIVESIGN, (LPWSTR)buf, 2, FALSE) == TRUE);
    CHECK(buf[0] == 0u && buf[1] == 0u);
    memset(buf, 0xAA, sizeof(buf));
    CHECK(pGetUserInfo(def_tok, OFF_SPOSITIVESIGN, (LPWSTR)buf, 2, TRUE) == FALSE);
    CHECK(buf[0] == 0u && buf[1] == 0u);

    CHECK(pSetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SPOSITIVESIGN, L"+") == TRUE);
    memset(buf, 0xAA, sizeof(buf));
    CHECK(pGetUserInfo(def_tok, OFF_SPOSITIVESIGN, (LPWSTR)buf, 3, TRUE) == TRUE);
    CHECK(buf[0] == 1u && buf[1] == (uint16_t)'+' && buf[2] == 0u);

    /* 5. Token mismatch, cross-type offsets, and oversized cchData (> 0x7FFFFFFF). */
    buf[0] = 0x1111u;
    CHECK(pGetUserInfo(other_tok, OFF_SDECIMAL, (LPWSTR)buf, 8, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);
    buf[0] = 0x1111u;
    CHECK(pGetUserInfo(NULL, OFF_SDECIMAL, (LPWSTR)buf, 8, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);
    buf[0] = 0x1111u;
    CHECK(pGetUserInfo((const void *)(uintptr_t)0x1000u, OFF_SDECIMAL, (LPWSTR)buf, 8, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);
    buf[0] = 0x1111u;
    CHECK(pGetUserInfo(def_tok, OFF_IMEASURE, (LPWSTR)buf, 8, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);
    buf[0] = 0x1111u;
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)buf, (SIZE_T)0x80000000ULL, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);

    word = 0x2222u;
    CHECK(pGetUserInfoWord(other_tok, OFF_IMEASURE, &word) == FALSE);
    CHECK(word == SENTINEL_UNSET);
    word = 0x2222u;
    CHECK(pGetUserInfoWord(def_tok, 0, &word) == FALSE);
    CHECK(word == SENTINEL_UNSET);
    word = 0x2222u;
    CHECK(pGetUserInfoWord(def_tok, OFF_SDECIMAL, &word) == FALSE);
    CHECK(word == SENTINEL_UNSET);
    CHECK(pGetUserInfoWord(def_tok, OFF_IMEASURE, NULL) == FALSE);

    /* 6. Registry validation: slot max length, 1..=3 digits, bad types/NUL, delete. */
    CHECK(set_intl_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"sDecimal", L"1234") == 0);
    buf[0] = 0x1111u;
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)buf, 8, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);

    CHECK(set_intl_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"sDecimal", L".,;") == 0);
    buf[0] = 0x1111u;
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)buf, 4, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)buf, 5, FALSE) == TRUE);
    CHECK(buf[0] == 3u && buf[1] == '.' && buf[2] == ',' && buf[3] == ';' && buf[4] == 0u);

    CHECK(set_intl_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"iCountry", L"358") == 0);
    word = 0;
    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, &word) == TRUE);
    CHECK(word == 358u);
    CHECK(set_intl_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"iCountry", L"999") == 0);
    word = 0;
    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, &word) == TRUE);
    CHECK(word == 999u);

    const wchar_t *bad_words[] = { L"", L"1000", L"12a", L"-1", L" 5" };
    for (size_t i = 0; i < sizeof(bad_words) / sizeof(bad_words[0]); ++i) {
        CHECK(set_intl_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"iCountry", bad_words[i]) == 0);
        word = 0x3333u;
        CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, &word) == FALSE);
        CHECK(word == SENTINEL_UNSET);
    }
    DWORD dw_val = 7u;
    CHECK(set_intl_raw(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"iCountry", REG_DWORD, &dw_val, sizeof(dw_val)
    ) == 0);
    word = 0x3333u;
    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, &word) == FALSE);
    CHECK(word == SENTINEL_UNSET);

    uint16_t no_nul = (uint16_t)'7';
    CHECK(set_intl_raw(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"iCountry", REG_SZ, &no_nul, sizeof(no_nul)
    ) == 0);
    word = 0x3333u;
    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, &word) == FALSE);
    CHECK(word == SENTINEL_UNSET);

    CHECK(delete_intl_val(pRegOpenKeyExW, pRegDeleteValueW, pRegCloseKey, L"sDecimal") == 0);
    buf[0] = 0x1111u;
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)buf, 8, FALSE) == FALSE);
    CHECK(buf[0] == SENTINEL_UNSET);

    /* 7. Odd-byte unaligned outputs with canary preservation. */
    CHECK(set_intl_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"sDecimal", L",") == 0);
    CHECK(set_intl_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, L"iCountry", L"42") == 0);

    unsigned char odd_str[8];
    memset(odd_str, 0xCC, sizeof(odd_str));
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)(void *)(odd_str + 1), 3, TRUE) == TRUE);
    CHECK(odd_str[0] == 0xCCu && odd_str[7] == 0xCCu);
    uint16_t u0 = 0, u1 = 0, u2 = 0;
    memcpy(&u0, odd_str + 1, 2);
    memcpy(&u1, odd_str + 3, 2);
    memcpy(&u2, odd_str + 5, 2);
    CHECK(u0 == 1u && u1 == (uint16_t)',' && u2 == 0u);

    unsigned char odd_word[4];
    memset(odd_word, 0xDD, sizeof(odd_word));
    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, (WORD *)(void *)(odd_word + 1)) == TRUE);
    CHECK(odd_word[0] == 0xDDu && odd_word[3] == 0xDDu);
    WORD w_odd = 0;
    memcpy(&w_odd, odd_word + 1, 2);
    CHECK(w_odd == 42u);

    /* 8. Guard-page / protection checks (0x4000 stride). */
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(region != NULL);
    BYTE *guard = region + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    SetLastError(0x369Cu);
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)(void *)guard, 4, FALSE) == FALSE);
    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, (WORD *)(void *)guard) == FALSE);

    /* Straddle RW -> NOACCESS must fail safely without partial writes. */
    memset(guard - 4, 0xAB, 4);
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)(void *)(guard - 4), 4, FALSE) == FALSE);
    CHECK(guard[-4] == 0xABu);
    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, (WORD *)(void *)(guard - 1)) == FALSE);
    CHECK(guard[-1] == 0xABu);

    /* Exact-fit tail before NOACCESS succeeds. */
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)(void *)(guard - 6), 3, TRUE) == TRUE);
    memcpy(&u0, guard - 6, 2);
    memcpy(&u1, guard - 4, 2);
    memcpy(&u2, guard - 2, 2);
    CHECK(u0 == 1u && u1 == (uint16_t)',' && u2 == 0u);

    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, (WORD *)(void *)(guard - 2)) == TRUE);
    memcpy(&w_odd, guard - 2, 2);
    CHECK(w_odd == 42u);
    CHECK(GetLastError() == 0x369Cu);

    /* PAGE_READONLY fails safely without mutating. */
    CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
    SetLastError(0x48CEu);
    CHECK(pGetUserInfo(def_tok, OFF_SDECIMAL, (LPWSTR)(void *)region, 4, FALSE) == FALSE);
    CHECK(pGetUserInfoWord(def_tok, OFF_ICOUNTRY, (WORD *)(void *)region) == FALSE);
    CHECK(GetLastError() == 0x48CEu);

    CHECK(VirtualFree(region, 0, MEM_RELEASE) == TRUE);
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb  = LoadLibraryW(L"kernelbase.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && kb != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(kb) && is_port_builtin(adv));

    BIND(kb,  GetUserInfo,          GetUserInfoFn);
    BIND(kb,  GetUserInfoWord,      GetUserInfoWordFn);
    BIND(kb,  NlsValidateLocale,    NlsValidateLocaleFn);
    BIND(kb,  SetLocaleInfoW,       SetLocaleInfoWFn);
    BIND(k32, InvalidateNLSCache,   InvalidateNLSCacheFn);
    BIND(adv, RegCreateKeyExW,      RegCreateKeyExWFn);
    BIND(adv, RegOpenKeyExW,        RegOpenKeyExWFn);
    BIND(adv, RegSetValueExW,       RegSetValueExWFn);
    BIND(adv, RegDeleteValueW,      RegDeleteValueWFn);
    BIND(adv, RegDeleteTreeW,       RegDeleteTreeWFn);
    BIND(adv, RegOverridePredefKey, RegOverridePredefKeyFn);
    BIND(adv, RegCloseKey,          RegCloseKeyFn);

    /* Isolate all per-user NLS registry mutations under a private HKCU hive. */
    (void)pRegDeleteTreeW(HKEY_CURRENT_USER, kHiveName);
    HKEY h_hive = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, kHiveName, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_hive, &disp
    ) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, h_hive) == ERROR_SUCCESS);
    CHECK(pInvalidateNLSCache() == TRUE);

    int rc = run_tests(
        pGetUserInfo,
        pGetUserInfoWord,
        pNlsValidateLocale,
        pSetLocaleInfoW,
        pRegCreateKeyExW,
        pRegOpenKeyExW,
        pRegSetValueExW,
        pRegDeleteValueW,
        pRegCloseKey
    );

    LSTATUS reset_rc  = pRegOverridePredefKey(HKEY_CURRENT_USER, NULL);
    (void)pInvalidateNLSCache();
    LSTATUS close_rc  = pRegCloseKey(h_hive);
    LSTATUS delete_rc = (reset_rc == ERROR_SUCCESS)
        ? pRegDeleteTreeW(HKEY_CURRENT_USER, kHiveName)
        : reset_rc;
    CHECK(rc == 0);
    CHECK(reset_rc == ERROR_SUCCESS && close_rc == ERROR_SUCCESS && delete_rc == ERROR_SUCCESS);

    puts("PASS zero_nls238");
    return 0;
}
