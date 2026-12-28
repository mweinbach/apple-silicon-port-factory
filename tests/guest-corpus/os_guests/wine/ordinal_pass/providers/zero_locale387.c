// Dynamic Win64 guest test for verified Win10 RTM / Win11 24H2 kernelbase.dll
// internal locale-info and fallback display name exports (locale387):
//   GetLocaleInfoHelper    (Win10 RTM ord #521 RVA 0x1bdb0; Win11 24H2 ord #641 RVA 0x1c150)
//   GetFallbackDisplayName (Win10 RTM ord #480 RVA 0xa0810; Win11 24H2 ord #590 RVA 0xc2600)
//
// Strictly guest-local via a private HKCU override hive (RegOverridePredefKey)
// and restored UI language (NtSetDefaultUILanguage). Named-only resolution.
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
#ifndef LOCALE_INVARIANT
#define LOCALE_INVARIANT 0x007Fu
#endif
#ifndef LOCALE_ALLOW_NEUTRAL_NAMES
#define LOCALE_ALLOW_NEUTRAL_NAMES 0x08000000u
#endif
#ifndef LOCALE_NOUSEROVERRIDE
#define LOCALE_NOUSEROVERRIDE 0x80000000u
#endif
#ifndef LOCALE_USE_CP_ACP
#define LOCALE_USE_CP_ACP 0x40000000u
#endif
#ifndef LOCALE_RETURN_NUMBER
#define LOCALE_RETURN_NUMBER 0x20000000u
#endif
#ifndef LOCALE_RETURN_GENITIVE_NAMES
#define LOCALE_RETURN_GENITIVE_NAMES 0x10000000u
#endif
#ifndef LOCALE_ILANGUAGE
#define LOCALE_ILANGUAGE 0x0001u
#endif
#ifndef LOCALE_SDATE
#define LOCALE_SDATE 0x001Du
#endif
#ifndef LOCALE_SSHORTDATE
#define LOCALE_SSHORTDATE 0x001Fu
#endif
#ifndef LOCALE_IDATE
#define LOCALE_IDATE 0x0021u
#endif
#ifndef LOCALE_ICENTURY
#define LOCALE_ICENTURY 0x0024u
#endif
#ifndef LOCALE_IDAYLZERO
#define LOCALE_IDAYLZERO 0x0026u
#endif
#ifndef LOCALE_IMONLZERO
#define LOCALE_IMONLZERO 0x0027u
#endif
#ifndef LOCALE_SMONTHNAME1
#define LOCALE_SMONTHNAME1 0x0038u
#endif
#ifndef LOCALE_FONTSIGNATURE
#define LOCALE_FONTSIGNATURE 0x0058u
#endif
#ifndef LOCALE_SNAME
#define LOCALE_SNAME 0x005Cu
#endif
#ifndef LOCALE_SENGLISHDISPLAYNAME
#define LOCALE_SENGLISHDISPLAYNAME 0x0072u
#endif
#ifndef LOCALE_SNATIVEDISPLAYNAME
#define LOCALE_SNATIVEDISPLAYNAME 0x0073u
#endif
#ifndef LOCALE_IDEFAULTANSICODEPAGE
#define LOCALE_IDEFAULTANSICODEPAGE 0x1004u
#endif
#ifndef LOCALE_ICALENDARTYPE
#define LOCALE_ICALENDARTYPE 0x1009u
#endif

typedef int (WINAPI *GetLocaleInfoHelperFn)(const void *, LCTYPE, LPWSTR, int);
typedef LPCWSTR (WINAPI *GetFallbackDisplayNameFn)(const void *);
typedef const void *(WINAPI *NlsValidateLocaleFn)(LCID *, DWORD);
typedef int (WINAPI *GetLocaleInfoWFn)(LCID, LCTYPE, LPWSTR, int);
typedef LANGID (WINAPI *GetUserDefaultUILanguageFn)(void);
typedef BOOL (WINAPI *InvalidateNLSCacheFn)(void);
typedef LONG (WINAPI *NtSetDefaultUILanguageFn)(LANGID);

typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegDeleteTreeWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegOverridePredefKeyFn)(HKEY, HKEY);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

static const wchar_t kHiveName[] = L"GuestTestLocale387Overrides";
static const wchar_t kIntlKey[]  = L"Control Panel\\International";

static int set_intl_sz(
    RegCreateKeyExWFn pRegCreateKeyExW,
    RegSetValueExWFn pRegSetValueExW,
    RegCloseKeyFn pRegCloseKey,
    InvalidateNLSCacheFn pInvalidateNLSCache,
    const wchar_t *name,
    const wchar_t *text
) {
    HKEY h = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, kIntlKey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, &disp
    ) == ERROR_SUCCESS);
    DWORD bytes = (DWORD)((wcslen(text) + 1u) * sizeof(wchar_t));
    CHECK(pRegSetValueExW(
        h, name, 0, REG_SZ, (const BYTE *)text, bytes
    ) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h) == ERROR_SUCCESS);
    CHECK(pInvalidateNLSCache() == TRUE);
    return 0;
}

static int check_counted_matches(LPCWSTR counted, const wchar_t *expected) {
    CHECK(counted != NULL);
    uint16_t len = 0;
    memcpy(&len, counted, 2);
    size_t exp_len = wcslen(expected);
    CHECK((size_t)len == exp_len);
    CHECK(memcmp(counted + 1, expected, (exp_len + 1u) * sizeof(wchar_t)) == 0);
    return 0;
}

typedef struct WorkerCtx {
    GetLocaleInfoHelperFn helper;
    GetFallbackDisplayNameFn fallback;
    const void *token;
    LPCWSTR expected_fb;
    const wchar_t *expected_name;
    int failed;
} WorkerCtx;

static DWORD WINAPI worker_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    wchar_t buf[64];
    for (int i = 0; i < 32; ++i) {
        int n = ctx->helper(ctx->token, LOCALE_SNAME, buf, 64);
        if (n != (int)(wcslen(ctx->expected_name) + 1u) || wcscmp(buf, ctx->expected_name) != 0) {
            ctx->failed = 1;
            return 1;
        }
        LPCWSTR fb = ctx->fallback(ctx->token);
        if (fb != ctx->expected_fb) {
            ctx->failed = 1;
            return 1;
        }
    }
    return 0;
}

static int run_tests(
    HMODULE kb,
    GetLocaleInfoHelperFn pGetLocaleInfoHelper,
    GetFallbackDisplayNameFn pGetFallbackDisplayName,
    NlsValidateLocaleFn pNlsValidateLocale,
    GetLocaleInfoWFn pGetLocaleInfoW,
    GetUserDefaultUILanguageFn pGetUserDefaultUILanguage,
    InvalidateNLSCacheFn pInvalidateNLSCache,
    NtSetDefaultUILanguageFn pNtSetDefaultUILanguage,
    RegCreateKeyExWFn pRegCreateKeyExW,
    RegSetValueExWFn pRegSetValueExW,
    RegCloseKeyFn pRegCloseKey
) {
    /* 1. Named-only resolution: retail Win7/Win10/Win11 ordinals must not alias. */
    const WORD retail_ords[] = { 224u, 248u, 480u, 521u, 590u, 641u };
    for (size_t i = 0; i < sizeof(retail_ords) / sizeof(retail_ords[0]); ++i) {
        FARPROC fp = GetProcAddress(kb, MAKEINTRESOURCEA(retail_ords[i]));
        if (fp != NULL) {
            CHECK((void *)fp != (void *)pGetLocaleInfoHelper);
            CHECK((void *)fp != (void *)pGetFallbackDisplayName);
        }
    }

    /* 2. Mint genuine tokens via NlsValidateLocale (specific, invariant, neutral). */
    LCID en_id = 0x0409u;
    LCID de_id = 0x0407u;
    LCID inv_id = LOCALE_INVARIANT;
    LCID user_id = LOCALE_USER_DEFAULT;
    LCID neutral_de_id = 0x0007u;

    const void *en_tok = pNlsValidateLocale(&en_id, 0);
    const void *de_tok = pNlsValidateLocale(&de_id, 0);
    const void *inv_tok = pNlsValidateLocale(&inv_id, 0);
    const void *user_tok = pNlsValidateLocale(&user_id, 0);
    const void *neutral_de_tok = pNlsValidateLocale(&neutral_de_id, LOCALE_ALLOW_NEUTRAL_NAMES);
    CHECK(en_tok != NULL && de_tok != NULL && inv_tok != NULL && user_tok != NULL && neutral_de_tok != NULL);

    /* 3. Parity with GetLocaleInfoW across strings, numbers, and LOCALESIGNATURE. */
    const struct { LCID lcid; const void *tok; } locales[] = {
        { 0x0409u, en_tok },
        { 0x0407u, de_tok },
        { LOCALE_INVARIANT, inv_tok },
    };
    const LCTYPE str_types[] = {
        LOCALE_SNAME,
        LOCALE_SENGLISHDISPLAYNAME,
        LOCALE_SNATIVEDISPLAYNAME,
        LOCALE_SSHORTDATE,
        LOCALE_SMONTHNAME1 | LOCALE_RETURN_GENITIVE_NAMES,
        LOCALE_SNAME | LOCALE_USE_CP_ACP,
    };
    wchar_t h_buf[128];
    wchar_t w_buf[128];
    for (size_t li = 0; li < sizeof(locales) / sizeof(locales[0]); ++li) {
        for (size_t ti = 0; ti < sizeof(str_types) / sizeof(str_types[0]); ++ti) {
            SetLastError(0x20001111u);
            int h_len = pGetLocaleInfoHelper(locales[li].tok, str_types[ti], NULL, 0);
            int w_len = pGetLocaleInfoW(locales[li].lcid, str_types[ti], NULL, 0);
            CHECK(h_len > 0 && h_len == w_len);
            CHECK(GetLastError() == 0x20001111u);

            memset(h_buf, 0x55, sizeof(h_buf));
            memset(w_buf, 0x55, sizeof(w_buf));
            int h_got = pGetLocaleInfoHelper(locales[li].tok, str_types[ti], h_buf, h_len);
            int w_got = pGetLocaleInfoW(locales[li].lcid, str_types[ti], w_buf, w_len);
            CHECK(h_got == h_len && w_got == w_len);
            CHECK(memcmp(h_buf, w_buf, (size_t)h_got * sizeof(wchar_t)) == 0);
        }
    }

    /* Neutral locale token resolves to "de". */
    memset(h_buf, 0x55, sizeof(h_buf));
    CHECK(pGetLocaleInfoHelper(neutral_de_tok, LOCALE_SNAME, h_buf, 16) == 3);
    CHECK(wcscmp(h_buf, L"de") == 0);

    /* LOCALE_RETURN_NUMBER (hex ILANGUAGE + decimal IDEFAULTANSICODEPAGE). */
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_ILANGUAGE | LOCALE_RETURN_NUMBER, NULL, 0) == 2);
    DWORD num = 0xDEADBEEFu;
    SetLastError(0);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_ILANGUAGE | LOCALE_RETURN_NUMBER, (LPWSTR)&num, 1) == 0);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(num == 0xDEADBEEFu);

    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_ILANGUAGE | LOCALE_RETURN_NUMBER, (LPWSTR)&num, 2) == 2);
    CHECK(num == 0x0409u);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER, (LPWSTR)&num, 2) == 2);
    CHECK(num == 1252u);

    /* LOCALE_FONTSIGNATURE (16 WCHARs / 32 bytes). */
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_FONTSIGNATURE, NULL, 0) == 16);
    uint16_t sig_h[16];
    uint16_t sig_w[16];
    memset(sig_h, 0xAA, sizeof(sig_h));
    memset(sig_w, 0xAA, sizeof(sig_w));
    SetLastError(0);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_FONTSIGNATURE, (LPWSTR)sig_h, 15) == 0);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(sig_h[0] == 0xAAAAu);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_FONTSIGNATURE, (LPWSTR)sig_h, 16) == 16);
    CHECK(pGetLocaleInfoW(0x0409u, LOCALE_FONTSIGNATURE, (LPWSTR)sig_w, 16) == 16);
    CHECK(memcmp(sig_h, sig_w, sizeof(sig_h)) == 0);

    /* 4. Invalid tokens, parameters, and LCTYPEs (incl. reserved bits 24..27). */
    const void *bad_toks[] = {
        NULL,
        (const BYTE *)en_tok + 1,
        (const void *)(uintptr_t)0x1000u,
    };
    for (size_t i = 0; i < sizeof(bad_toks) / sizeof(bad_toks[0]); ++i) {
        SetLastError(0);
        CHECK(pGetLocaleInfoHelper(bad_toks[i], LOCALE_SNAME, h_buf, 16) == 0);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }
    SetLastError(0);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_SNAME, h_buf, -1) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_SNAME, NULL, 8) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    uint16_t untouched[8];
    for (int i = 0; i < 8; ++i) untouched[i] = 0xBEEFu;
    const LCTYPE bad_types[] = {
        0u,
        0x005Fu,
        0x9999u,
        0x08000000u | LOCALE_SNAME,
        0x01000000u | LOCALE_SNAME,
        LOCALE_SNAME | LOCALE_RETURN_NUMBER,
        LOCALE_FONTSIGNATURE | LOCALE_RETURN_NUMBER,
    };
    for (size_t i = 0; i < sizeof(bad_types) / sizeof(bad_types[0]); ++i) {
        SetLastError(0);
        CHECK(pGetLocaleInfoHelper(en_tok, bad_types[i], (LPWSTR)untouched, 8) == 0);
        CHECK(GetLastError() == ERROR_INVALID_FLAGS);
        for (int j = 0; j < 8; ++j) CHECK(untouched[j] == 0xBEEFu);
    }

    /* 5. Calendar override restrictions:
     *    - LCTYPE bits 16..23: CAL_GREGORIAN (1) accepted; non-Gregorian/unknown rejected.
     *    - LOCALE_ICALENDARTYPE (0x1009) user overrides restricted to 1..=12 | 22..=23. */
    const LCTYPE cal_date_types[] = {
        LOCALE_SDATE,
        LOCALE_SSHORTDATE,
        LOCALE_IDATE,
        LOCALE_ICENTURY,
        LOCALE_IDAYLZERO,
        LOCALE_IMONLZERO,
        LOCALE_SNAME,
    };
    for (size_t i = 0; i < sizeof(cal_date_types) / sizeof(cal_date_types[0]); ++i) {
        int n0 = pGetLocaleInfoHelper(user_tok, cal_date_types[i], h_buf, 64);
        int n1 = pGetLocaleInfoHelper(user_tok, (1u << 16) | cal_date_types[i], w_buf, 64);
        CHECK(n0 > 0 && n1 == n0);
        CHECK(memcmp(h_buf, w_buf, (size_t)n0 * sizeof(wchar_t)) == 0);
    }
    const DWORD bad_cals[] = { 2u, 3u, 6u, 13u, 22u, 23u, 0xFFu };
    for (size_t i = 0; i < sizeof(bad_cals) / sizeof(bad_cals[0]); ++i) {
        SetLastError(0);
        CHECK(pGetLocaleInfoHelper(user_tok, (bad_cals[i] << 16) | LOCALE_SSHORTDATE, (LPWSTR)untouched, 8) == 0);
        CHECK(GetLastError() == ERROR_INVALID_FLAGS);
        for (int j = 0; j < 8; ++j) CHECK(untouched[j] == 0xBEEFu);
    }

    const struct { const wchar_t *text; DWORD val; } good_cal_overrides[] = {
        { L"1",  1u },
        { L"6",  6u },
        { L"12", 12u },
        { L"22", 22u },
        { L"23", 23u },
    };
    for (size_t i = 0; i < sizeof(good_cal_overrides) / sizeof(good_cal_overrides[0]); ++i) {
        CHECK(set_intl_sz(
            pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, pInvalidateNLSCache,
            L"iCalendarType", good_cal_overrides[i].text
        ) == 0);
        int n = pGetLocaleInfoHelper(user_tok, LOCALE_ICALENDARTYPE, h_buf, 16);
        CHECK(n == (int)(wcslen(good_cal_overrides[i].text) + 1u));
        CHECK(wcscmp(h_buf, good_cal_overrides[i].text) == 0);
        CHECK(pGetLocaleInfoHelper(user_tok, LOCALE_ICALENDARTYPE | LOCALE_RETURN_NUMBER, (LPWSTR)&num, 2) == 2);
        CHECK(num == good_cal_overrides[i].val);
        CHECK(pGetLocaleInfoHelper(user_tok, LOCALE_ICALENDARTYPE | LOCALE_NOUSEROVERRIDE | LOCALE_RETURN_NUMBER, (LPWSTR)&num, 2) == 2);
        CHECK(num == 1u);
        CHECK(pGetLocaleInfoHelper(de_tok, LOCALE_ICALENDARTYPE | LOCALE_RETURN_NUMBER, (LPWSTR)&num, 2) == 2);
        CHECK(num == 1u);
    }

    const wchar_t *bad_cal_overrides[] = { L"0", L"13", L"15", L"21", L"24", L"99", L"xyz" };
    for (size_t i = 0; i < sizeof(bad_cal_overrides) / sizeof(bad_cal_overrides[0]); ++i) {
        CHECK(set_intl_sz(
            pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, pInvalidateNLSCache,
            L"iCalendarType", bad_cal_overrides[i]
        ) == 0);
        CHECK(pGetLocaleInfoHelper(user_tok, LOCALE_ICALENDARTYPE, h_buf, 16) == 2);
        CHECK(wcscmp(h_buf, L"1") == 0);
        CHECK(pGetLocaleInfoHelper(user_tok, LOCALE_ICALENDARTYPE | LOCALE_RETURN_NUMBER, (LPWSTR)&num, 2) == 2);
        CHECK(num == 1u);
    }

    /* 6. Unaligned odd-address writes + 0x4000-stride guard/RO/straddle/exact-fit checks. */
    unsigned char odd_str[16];
    memset(odd_str, 0xCC, sizeof(odd_str));
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_SNAME, (LPWSTR)(void *)(odd_str + 1), 6) == 6);
    CHECK(odd_str[0] == 0xCCu && odd_str[13] == 0xCCu);
    wchar_t decoded_name[6];
    memcpy(decoded_name, odd_str + 1, sizeof(decoded_name));
    CHECK(wcscmp(decoded_name, L"en-US") == 0);

    unsigned char odd_num[8];
    memset(odd_num, 0xDD, sizeof(odd_num));
    CHECK(pGetLocaleInfoHelper(
        en_tok, LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
        (LPWSTR)(void *)(odd_num + 1), 2
    ) == 2);
    CHECK(odd_num[0] == 0xDDu && odd_num[5] == 0xDDu);
    DWORD odd_val = 0;
    memcpy(&odd_val, odd_num + 1, 4);
    CHECK(odd_val == 1252u);

    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 3u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(region != NULL);
    BYTE *guard = region + PAGE_STRIDE;
    BYTE *ro    = region + PAGE_STRIDE * 2u;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);

    /* cch == 0 never touches guard pointer. */
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_SNAME, (LPWSTR)(void *)guard, 0) == 6);

    SetLastError(0);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_SNAME, (LPWSTR)(void *)guard, 16) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_SNAME, (LPWSTR)(void *)ro, 16) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);

    memset(guard - 4, 0xAB, 4);
    SetLastError(0);
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_SNAME, (LPWSTR)(void *)(guard - 4), 16) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(guard[-4] == 0xABu && guard[-1] == 0xABu);

    /* Exact-fit 12 bytes ("en-US\0") right before PAGE_NOACCESS succeeds. */
    CHECK(pGetLocaleInfoHelper(en_tok, LOCALE_SNAME, (LPWSTR)(void *)(guard - 12), 16) == 6);
    CHECK(wcscmp((const wchar_t *)(const void *)(guard - 12), L"en-US") == 0);
    CHECK(VirtualFree(region, 0, MEM_RELEASE) == TRUE);

    /* 7. GetFallbackDisplayName: invalid tokens, counted [len, chars..., 0],
     *    English (lang & 0x3ff == 9 -> 0x72) vs native (0x73), process lifetime. */
    LANGID orig_ui = pGetUserDefaultUILanguage();

    SetLastError(0x30002222u);
    for (size_t i = 0; i < sizeof(bad_toks) / sizeof(bad_toks[0]); ++i) {
        CHECK(pGetFallbackDisplayName(bad_toks[i]) == NULL);
    }
    CHECK(GetLastError() == 0x30002222u);

    wchar_t exp_de_en[128];
    wchar_t exp_de_nat[128];
    CHECK(pGetLocaleInfoHelper(de_tok, LOCALE_SENGLISHDISPLAYNAME, exp_de_en, 128) > 1);
    CHECK(pGetLocaleInfoHelper(de_tok, LOCALE_SNATIVEDISPLAYNAME, exp_de_nat, 128) > 1);
    CHECK(wcscmp(exp_de_en, exp_de_nat) != 0);

    CHECK(pNtSetDefaultUILanguage(0x0409u) == 0);
    SetLastError(0x30002222u);
    LPCWSTR fb_en_us = pGetFallbackDisplayName(de_tok);
    CHECK(GetLastError() == 0x30002222u);
    CHECK(check_counted_matches(fb_en_us, exp_de_en) == 0);

    /* en-GB (0x0809 & 0x3ff == 9) selects the same English process-lifetime pointer. */
    CHECK(pNtSetDefaultUILanguage(0x0809u) == 0);
    LPCWSTR fb_en_gb = pGetFallbackDisplayName(de_tok);
    CHECK(fb_en_gb == fb_en_us);

    /* de-DE (0x0407 & 0x3ff == 7 != 9) selects native display name (0x73). */
    CHECK(pNtSetDefaultUILanguage(0x0407u) == 0);
    LPCWSTR fb_native = pGetFallbackDisplayName(de_tok);
    CHECK(fb_native != fb_en_us);
    CHECK(check_counted_matches(fb_native, exp_de_nat) == 0);

    /* Earlier English pointer remains valid and unchanged after switching UI language. */
    CHECK(check_counted_matches(fb_en_us, exp_de_en) == 0);

    /* Invariant locale display name works under non-English UI too. */
    LPCWSTR fb_inv = pGetFallbackDisplayName(inv_tok);
    CHECK(check_counted_matches(fb_inv, L"Invariant Language (Invariant Country)") == 0);

    /* 8. Concurrent reads across two worker threads. */
    WorkerCtx c1 = { pGetLocaleInfoHelper, pGetFallbackDisplayName, de_tok, fb_native, L"de-DE", 0 };
    WorkerCtx c2 = { pGetLocaleInfoHelper, pGetFallbackDisplayName, inv_tok, fb_inv, L"", 0 };
    HANDLE threads[2];
    threads[0] = CreateThread(NULL, 0, worker_proc, &c1, 0, NULL);
    threads[1] = CreateThread(NULL, 0, worker_proc, &c2, 0, NULL);
    CHECK(threads[0] != NULL && threads[1] != NULL);
    CHECK(WaitForMultipleObjects(2, threads, TRUE, 10000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(threads[0]) == TRUE && CloseHandle(threads[1]) == TRUE);
    CHECK(c1.failed == 0 && c2.failed == 0);

    CHECK(pNtSetDefaultUILanguage(orig_ui) == 0);
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb  = LoadLibraryW(L"kernelbase.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE nt  = GetModuleHandleW(L"ntdll.dll");
    CHECK(k32 != NULL && kb != NULL && adv != NULL && nt != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(kb) && is_port_builtin(adv) && is_port_builtin(nt));

    BIND(kb,  GetLocaleInfoHelper,      GetLocaleInfoHelperFn);
    BIND(kb,  GetFallbackDisplayName,   GetFallbackDisplayNameFn);
    BIND(kb,  NlsValidateLocale,        NlsValidateLocaleFn);
    BIND(kb,  GetLocaleInfoW,           GetLocaleInfoWFn);
    BIND(kb,  GetUserDefaultUILanguage, GetUserDefaultUILanguageFn);
    BIND(k32, InvalidateNLSCache,       InvalidateNLSCacheFn);
    BIND(nt,  NtSetDefaultUILanguage,   NtSetDefaultUILanguageFn);
    BIND(adv, RegCreateKeyExW,          RegCreateKeyExWFn);
    BIND(adv, RegSetValueExW,           RegSetValueExWFn);
    BIND(adv, RegDeleteTreeW,           RegDeleteTreeWFn);
    BIND(adv, RegOverridePredefKey,     RegOverridePredefKeyFn);
    BIND(adv, RegCloseKey,              RegCloseKeyFn);

    LANGID saved_ui = pGetUserDefaultUILanguage();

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
        kb,
        pGetLocaleInfoHelper,
        pGetFallbackDisplayName,
        pNlsValidateLocale,
        pGetLocaleInfoW,
        pGetUserDefaultUILanguage,
        pInvalidateNLSCache,
        pNtSetDefaultUILanguage,
        pRegCreateKeyExW,
        pRegSetValueExW,
        pRegCloseKey
    );

    (void)pNtSetDefaultUILanguage(saved_ui);
    LSTATUS reset_rc  = pRegOverridePredefKey(HKEY_CURRENT_USER, NULL);
    (void)pInvalidateNLSCache();
    LSTATUS close_rc  = pRegCloseKey(h_hive);
    LSTATUS delete_rc = (reset_rc == ERROR_SUCCESS)
        ? pRegDeleteTreeW(HKEY_CURRENT_USER, kHiveName)
        : reset_rc;
    CHECK(rc == 0);
    CHECK(reset_rc == ERROR_SUCCESS && close_rc == ERROR_SUCCESS && delete_rc == ERROR_SUCCESS);

    puts("PASS zero_locale387");
    return 0;
}
