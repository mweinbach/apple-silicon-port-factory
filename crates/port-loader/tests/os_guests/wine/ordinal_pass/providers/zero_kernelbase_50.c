// Dynamic Win64 guest test for verified retail Windows x64 kernelbase.dll
// NLS, locale, policy, and NLS registry helper exports:
//   CheckGroupPolicyEnabled   (ord #142,  RVA 0x56c00)
//   InternalLcidToName        (ord #958,  RVA 0x4c5a0)
//   Internal_EnumSystemLocales(ord #964,  RVA 0xa40b0)
//   NlsCheckPolicy            (ord #1113, RVA 0x13e130)
//   NlsDispatchAnsiEnumProc   (ord #1114, RVA 0x88270)
//   NlsUpdateLocale           (ord #1118, RVA 0x57be0)
//   NlsUpdateSystemLocale     (ord #1119, RVA 0x13e180)
//   OpenRegKey                (ord #1145, RVA 0x55200)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#ifndef ERROR_ACCESS_DISABLED_BY_POLICY
#define ERROR_ACCESS_DISABLED_BY_POLICY 1260u
#endif
#ifndef ERROR_INVALID_NAME
#define ERROR_INVALID_NAME 123u
#endif
#ifndef ERROR_INVALID_FLAGS
#define ERROR_INVALID_FLAGS 1004u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef LOCALE_ALLOW_NEUTRAL_NAMES
#define LOCALE_ALLOW_NEUTRAL_NAMES 0x08000000u
#endif
#ifndef LOCALE_USE_CP_ACP
#define LOCALE_USE_CP_ACP 0x40000000u
#endif
#ifndef LOCALE_INVARIANT
#define LOCALE_INVARIANT 0x007fu
#endif
#ifndef RRF_RT_REG_SZ
#define RRF_RT_REG_SZ 0x00000002u
#endif

typedef LONG NTSTATUS;
#define STATUS_SUCCESS_VAL          ((NTSTATUS)0x00000000L)
#define STATUS_UNSUCCESSFUL_VAL     ((NTSTATUS)0xC0000001L)
#define STATUS_ACCESS_VIOLATION_VAL ((NTSTATUS)0xC0000005L)

typedef BOOL     (WINAPI *fn_CheckGroupPolicyEnabled)(LPCWSTR, BOOL);
typedef DWORD    (WINAPI *fn_NlsCheckPolicy)(LPCWSTR, DWORD);
typedef LPCWSTR  (WINAPI *fn_InternalLcidToName)(LCID, DWORD);
typedef BOOL     (WINAPI *fn_Internal_EnumSystemLocales)(void *, DWORD, BOOL, BOOL, LPARAM, void *);
typedef BOOL     (WINAPI *fn_NlsDispatchAnsiEnumProc)(
    LCID, void *, DWORD, LPCWSTR, LPCWSTR, DWORD, DWORD, LPARAM, DWORD);
typedef DWORD    (WINAPI *fn_NlsUpdateLocale)(LPCWSTR, DWORD);
typedef DWORD    (WINAPI *fn_NlsUpdateSystemLocale)(LPCWSTR, DWORD);
typedef NTSTATUS (WINAPI *fn_OpenRegKey)(HANDLE *, LPCWSTR, LPCWSTR, DWORD, DWORD);

typedef ULONG    (WINAPI *fn_NlsGetCacheUpdateCount)(void);
typedef NTSTATUS (WINAPI *fn_NtClose)(HANDLE);
typedef LONG     (WINAPI *fn_RegSetKeyValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPCVOID, DWORD);
typedef LONG     (WINAPI *fn_RegDeleteKeyValueW)(HKEY, LPCWSTR, LPCWSTR);
typedef LONG     (WINAPI *fn_RegGetValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPDWORD, PVOID, LPDWORD);
typedef LONG     (WINAPI *fn_RegDeleteKeyExW)(HKEY, LPCWSTR, REGSAM, DWORD);

static void pack_odd_wide(unsigned char *raw, size_t raw_cap, const wchar_t *src, LPCWSTR *out_ptr) {
    size_t n = wcslen(src) + 1;
    size_t bytes = n * sizeof(wchar_t);
    memset(raw, 0xA5, raw_cap);
    memcpy(raw + 1, src, bytes);
    *out_ptr = (LPCWSTR)(raw + 1);
}

static int g_enum_w_hits = 0;
static int g_enum_a_hits = 0;
static int g_enum_ex_hits = 0;
static LPARAM g_enum_ex_param = 0;

static BOOL CALLBACK cb_enum_w(LPWSTR s) {
    if (s && wcslen(s) == 8) {
        g_enum_w_hits++;
    }
    return FALSE;
}

static BOOL CALLBACK cb_enum_a(LPSTR s) {
    if (s && strlen(s) == 8) {
        g_enum_a_hits++;
    }
    return FALSE;
}

static BOOL CALLBACK cb_enum_ex(LPWSTR name, DWORD flags, LPARAM lparam) {
    if (name && flags != 0) {
        g_enum_ex_hits++;
        g_enum_ex_param = lparam;
    }
    return FALSE;
}

static unsigned int g_dispatch_mask = 0;
static int g_dispatch_bad_version_hits = 0;

static BOOL CALLBACK cb_v0(LPSTR s1) {
    if (s1 && (unsigned char)s1[0] == 'c' && (unsigned char)s1[1] == 'a'
        && (unsigned char)s1[2] == 'f' && (unsigned char)s1[3] == 0xE9
        && s1[4] == '\0') {
        g_dispatch_mask |= (1u << 0);
        return TRUE;
    }
    g_dispatch_bad_version_hits++;
    return FALSE;
}

static BOOL CALLBACK cb_v1(LPSTR s1, DWORD v1) {
    if (s1 && v1 == 42u
        && (unsigned char)s1[0] == 0x93 && (unsigned char)s1[1] == 0xFA
        && (unsigned char)s1[2] == 0x96 && (unsigned char)s1[3] == 0x7B
        && s1[4] == '\0') {
        g_dispatch_mask |= (1u << 1);
        return TRUE;
    }
    return FALSE;
}

static BOOL CALLBACK cb_v2(DWORD v1, DWORD v2, LPSTR s1, LPARAM lparam) {
    if (v1 == 7u && v2 == 0x0409u && s1 && strcmp(s1, "00000409") == 0
        && lparam == (LPARAM)0x1122334455667788LL) {
        g_dispatch_mask |= (1u << 2);
        return TRUE;
    }
    return FALSE;
}

static BOOL CALLBACK cb_v3(DWORD v1, LPSTR s1, LPSTR s2, DWORD v2, LPARAM lparam) {
    if (v1 == 1u && v2 == 1u && s1 && s2
        && strcmp(s1, "1") == 0 && strcmp(s2, "Western") == 0
        && lparam == (LPARAM)0x2468ACE013579BDFLL) {
        g_dispatch_mask |= (1u << 3);
        return TRUE;
    }
    return FALSE;
}

static BOOL CALLBACK cb_v4(LPSTR s1, LPARAM lparam) {
    if (s1 && strcmp(s1, "0409") == 0 && lparam == (LPARAM)0x9988776655443322LL) {
        g_dispatch_mask |= (1u << 4);
        return FALSE; /* verify FALSE propagation */
    }
    return TRUE;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb = LoadLibraryW(L"kernelbase.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(k32 && kb && adv && nt);
    CHECK(is_port_builtin(k32) && is_port_builtin(kb) && is_port_builtin(adv) && is_port_builtin(nt));

    GET(kb, fn_CheckGroupPolicyEnabled, CheckGroupPolicyEnabled);
    GET(kb, fn_NlsCheckPolicy, NlsCheckPolicy);
    GET(kb, fn_InternalLcidToName, InternalLcidToName);
    GET(kb, fn_Internal_EnumSystemLocales, Internal_EnumSystemLocales);
    GET(kb, fn_NlsDispatchAnsiEnumProc, NlsDispatchAnsiEnumProc);
    GET(kb, fn_NlsUpdateLocale, NlsUpdateLocale);
    GET(kb, fn_NlsUpdateSystemLocale, NlsUpdateSystemLocale);
    GET(kb, fn_OpenRegKey, OpenRegKey);
    GET(kb, fn_NlsGetCacheUpdateCount, NlsGetCacheUpdateCount);
    GET(nt, fn_NtClose, NtClose);
    GET(adv, fn_RegSetKeyValueW, RegSetKeyValueW);
    GET(adv, fn_RegDeleteKeyValueW, RegDeleteKeyValueW);
    GET(adv, fn_RegGetValueW, RegGetValueW);
    GET(adv, fn_RegDeleteKeyExW, RegDeleteKeyExW);

    /* 1. CheckGroupPolicyEnabled & NlsCheckPolicy */
    {
        const wchar_t *subkey = L"Software\\Policies\\Microsoft\\Control Panel\\International";
        const wchar_t *val = L"GuestRetail50PolicyFlag";
        unsigned char raw[96];
        LPCWSTR odd_val = NULL;
        pack_odd_wide(raw, sizeof(raw), val, &odd_val);

        pRegDeleteKeyValueW(HKEY_LOCAL_MACHINE, subkey, val);
        pRegDeleteKeyValueW(HKEY_CURRENT_USER, subkey, val);

        SetLastError(777u);
        CHECK(!pCheckGroupPolicyEnabled(odd_val, TRUE));
        CHECK(!pCheckGroupPolicyEnabled(odd_val, FALSE));
        CHECK(!pCheckGroupPolicyEnabled(NULL, TRUE));
        CHECK(!pCheckGroupPolicyEnabled((LPCWSTR)(uintptr_t)0x1, TRUE));
        CHECK(pNlsCheckPolicy(odd_val, 0x100u) == ERROR_SUCCESS);
        CHECK(pNlsCheckPolicy(odd_val, 0x101u) == ERROR_SUCCESS);
        CHECK(pNlsCheckPolicy(odd_val, 0x102u) == ERROR_SUCCESS);
        CHECK(pNlsCheckPolicy(odd_val, 0x103u) == ERROR_SUCCESS);
        CHECK(pNlsCheckPolicy(odd_val, 0x0FFu) == ERROR_INVALID_PARAMETER);
        CHECK(pNlsCheckPolicy(odd_val, 0x104u) == ERROR_INVALID_PARAMETER);
        CHECK(GetLastError() == 777u);

        DWORD one = 1u, zero = 0u, two = 2u;
        CHECK(pRegSetKeyValueW(HKEY_CURRENT_USER, subkey, val, REG_DWORD, &one, sizeof(one)) == ERROR_SUCCESS);
        CHECK(pCheckGroupPolicyEnabled(odd_val, TRUE) == TRUE);
        CHECK(pCheckGroupPolicyEnabled(odd_val, FALSE) == FALSE);
        CHECK(pNlsCheckPolicy(odd_val, 0x100u) == ERROR_ACCESS_DISABLED_BY_POLICY);
        CHECK(pNlsCheckPolicy(odd_val, 0x101u) == ERROR_SUCCESS);
        CHECK(pNlsCheckPolicy(odd_val, 0x102u) == ERROR_SUCCESS);

        /* HKLM = 0 overrides HKCU = 1. */
        CHECK(pRegSetKeyValueW(HKEY_LOCAL_MACHINE, subkey, val, REG_DWORD, &zero, sizeof(zero)) == ERROR_SUCCESS);
        CHECK(pCheckGroupPolicyEnabled(odd_val, TRUE) == FALSE);
        CHECK(pNlsCheckPolicy(odd_val, 0x100u) == ERROR_SUCCESS);

        /* HKLM = 2 (> 1) falls through to HKCU when bCheckUser is TRUE. */
        CHECK(pRegSetKeyValueW(HKEY_LOCAL_MACHINE, subkey, val, REG_DWORD, &two, sizeof(two)) == ERROR_SUCCESS);
        CHECK(pCheckGroupPolicyEnabled(odd_val, TRUE) == TRUE);
        CHECK(pCheckGroupPolicyEnabled(odd_val, FALSE) == FALSE);

        /* HKLM = 1 enables machine-only policy check. */
        CHECK(pRegSetKeyValueW(HKEY_LOCAL_MACHINE, subkey, val, REG_DWORD, &one, sizeof(one)) == ERROR_SUCCESS);
        CHECK(pCheckGroupPolicyEnabled(odd_val, FALSE) == TRUE);
        CHECK(pNlsCheckPolicy(odd_val, 0x101u) == ERROR_ACCESS_DISABLED_BY_POLICY);
        CHECK(GetLastError() == 777u);

        pRegDeleteKeyValueW(HKEY_LOCAL_MACHINE, subkey, val);
        pRegDeleteKeyValueW(HKEY_CURRENT_USER, subkey, val);
    }

    /* 2. InternalLcidToName */
    {
        SetLastError(555u);
        LPCWSTR inv = pInternalLcidToName(LOCALE_INVARIANT, 0u);
        CHECK(inv != NULL && inv[0] == L'\0');

        LPCWSTR us1 = pInternalLcidToName(0x0409u, 0u);
        LPCWSTR us2 = pInternalLcidToName(0x0409u, 0u);
        CHECK(us1 != NULL && us1 == us2 && wcscmp(us1, L"en-US") == 0);

        LPCWSTR spec = pInternalLcidToName(0x0009u, 0u);
        LPCWSTR neut = pInternalLcidToName(0x0009u, LOCALE_ALLOW_NEUTRAL_NAMES);
        CHECK(spec != NULL && wcscmp(spec, L"en-US") == 0);
        CHECK(neut != NULL && wcscmp(neut, L"en") == 0);

        CHECK(pInternalLcidToName(LOCALE_USER_DEFAULT, 0u) != NULL);
        CHECK(pInternalLcidToName(LOCALE_SYSTEM_DEFAULT, 0u) != NULL);
        CHECK(pInternalLcidToName(0x0000FFFFu, 0u) == NULL);
        CHECK(GetLastError() == 555u);
    }

    /* 3. Internal_EnumSystemLocales */
    {
        unsigned char non_exec_buf[16];
        memset(non_exec_buf, 0xC3, sizeof(non_exec_buf));

        CHECK(!pInternal_EnumSystemLocales(NULL, 1u, TRUE, FALSE, 0, NULL));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pInternal_EnumSystemLocales(non_exec_buf, 1u, TRUE, FALSE, 0, NULL));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(!pInternal_EnumSystemLocales((void *)cb_enum_w, 0x3u, TRUE, FALSE, 0, NULL));
        CHECK(GetLastError() == ERROR_INVALID_FLAGS);
        CHECK(!pInternal_EnumSystemLocales((void *)cb_enum_w, 0x8u, TRUE, FALSE, 0, NULL));
        CHECK(GetLastError() == ERROR_INVALID_FLAGS);
        CHECK(!pInternal_EnumSystemLocales((void *)cb_enum_ex, 0x8u, TRUE, TRUE, 0, NULL));
        CHECK(GetLastError() == ERROR_INVALID_FLAGS);

        g_enum_w_hits = 0;
        CHECK(pInternal_EnumSystemLocales((void *)cb_enum_w, 1u, TRUE, FALSE, 0, NULL));
        CHECK(g_enum_w_hits == 1);

        g_enum_a_hits = 0;
        CHECK(pInternal_EnumSystemLocales((void *)cb_enum_a, 2u, FALSE, FALSE, 0, NULL));
        CHECK(g_enum_a_hits == 1);

        g_enum_ex_hits = 0;
        g_enum_ex_param = 0;
        CHECK(pInternal_EnumSystemLocales(
            (void *)cb_enum_ex, 0u, TRUE, TRUE, (LPARAM)0x1122334455667788LL, NULL));
        CHECK(g_enum_ex_hits == 1);
        CHECK(g_enum_ex_param == (LPARAM)0x1122334455667788LL);
    }

    /* 4. NlsDispatchAnsiEnumProc (all 5 dispatch versions + 9-arg Win64 ABI) */
    {
        unsigned char cafe_raw[32];
        unsigned char jp_raw[32];
        unsigned char west_raw[32];
        unsigned char non_exec_buf[16];
        memset(non_exec_buf, 0xC3, sizeof(non_exec_buf));

        const wchar_t cafe_w[] = { L'c', L'a', L'f', 0x00E9, 0 };
        const wchar_t jp_w[] = { 0x65E5, 0x672C, 0 };
        LPCWSTR cafe_odd = NULL, jp_odd = NULL, west_odd = NULL;
        pack_odd_wide(cafe_raw, sizeof(cafe_raw), cafe_w, &cafe_odd);
        pack_odd_wide(jp_raw, sizeof(jp_raw), jp_w, &jp_odd);
        pack_odd_wide(west_raw, sizeof(west_raw), L"Western", &west_odd);

        g_dispatch_mask = 0;
        g_dispatch_bad_version_hits = 0;

        CHECK(pNlsDispatchAnsiEnumProc(0x0409u, (void *)cb_v0, 0u, cafe_odd, NULL, 0u, 0u, 0, 0u) == TRUE);
        CHECK(pNlsDispatchAnsiEnumProc(0x0411u, (void *)cb_v1, 0u, jp_odd, NULL, 42u, 0u, 0, 1u) == TRUE);
        CHECK(pNlsDispatchAnsiEnumProc(
            0x0409u, (void *)cb_v2, LOCALE_USE_CP_ACP, L"00000409", NULL,
            7u, 0x0409u, (LPARAM)0x1122334455667788LL, 2u) == TRUE);
        CHECK(pNlsDispatchAnsiEnumProc(
            0x0409u, (void *)cb_v3, 0u, L"1", west_odd,
            1u, 1u, (LPARAM)0x2468ACE013579BDFLL, 3u) == TRUE);
        CHECK(pNlsDispatchAnsiEnumProc(
            0x0409u, (void *)cb_v4, 0u, L"0409", NULL,
            0u, 0u, (LPARAM)0x9988776655443322LL, 4u) == FALSE);
        CHECK(g_dispatch_mask == 0x1Fu);

        /* Version >= 5 returns FALSE without invoking callback. */
        CHECK(pNlsDispatchAnsiEnumProc(0x0409u, (void *)cb_v0, 0u, cafe_odd, NULL, 0u, 0u, 0, 5u) == FALSE);
        CHECK(g_dispatch_bad_version_hits == 0);

        /* Invalid callbacks, locale, and string pointers rejected. */
        CHECK(!pNlsDispatchAnsiEnumProc(0x0409u, NULL, 0u, cafe_odd, NULL, 0u, 0u, 0, 0u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pNlsDispatchAnsiEnumProc(0x0409u, non_exec_buf, 0u, cafe_odd, NULL, 0u, 0u, 0, 0u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pNlsDispatchAnsiEnumProc(0x0000FFFFu, (void *)cb_v0, 0u, cafe_odd, NULL, 0u, 0u, 0, 0u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pNlsDispatchAnsiEnumProc(0x0409u, (void *)cb_v0, 0u, NULL, NULL, 0u, 0u, 0, 0u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pNlsDispatchAnsiEnumProc(0x0409u, (void *)cb_v0, 0u, (LPCWSTR)(uintptr_t)0x1, NULL, 0u, 0u, 0, 0u));
        CHECK(GetLastError() == ERROR_NOACCESS);
    }

    /* 5. NlsUpdateLocale & NlsUpdateSystemLocale */
    {
        LCID orig_user = GetUserDefaultLCID();
        LCID orig_sys = GetSystemDefaultLCID();
        LPCWSTR orig_user_name_p = pInternalLcidToName(orig_user, 0u);
        LPCWSTR orig_sys_name_p = pInternalLcidToName(orig_sys, 0u);
        wchar_t orig_user_name[64];
        wchar_t orig_sys_name[64];
        CHECK(orig_user_name_p && orig_sys_name_p);
        wcsncpy(orig_user_name, orig_user_name_p, 63);
        orig_user_name[63] = L'\0';
        wcsncpy(orig_sys_name, orig_sys_name_p, 63);
        orig_sys_name[63] = L'\0';

        unsigned char de_raw[32];
        unsigned char fr_raw[32];
        LPCWSTR de_odd = NULL, fr_odd = NULL;
        pack_odd_wide(de_raw, sizeof(de_raw), L"de-DE", &de_odd);
        pack_odd_wide(fr_raw, sizeof(fr_raw), L"fr-FR", &fr_odd);

        SetLastError(444u);
        CHECK(pNlsUpdateLocale(NULL, 1u) == ERROR_INVALID_PARAMETER);
        CHECK(pNlsUpdateLocale(de_odd, 0u) == ERROR_INVALID_FLAGS);
        CHECK(pNlsUpdateLocale(de_odd, 8u) == ERROR_INVALID_FLAGS);
        CHECK(pNlsUpdateLocale(L"", 1u) == ERROR_INVALID_NAME);
        CHECK(pNlsUpdateLocale(L"en", 1u) == ERROR_INVALID_NAME);
        CHECK(pNlsUpdateLocale(L"xx-INVALID-99", 1u) == ERROR_INVALID_NAME);
        CHECK(pNlsUpdateLocale((LPCWSTR)(uintptr_t)0x1, 1u) == ERROR_NOACCESS);

        CHECK(pNlsUpdateSystemLocale(NULL, 1u) == ERROR_INVALID_PARAMETER);
        CHECK(pNlsUpdateSystemLocale(fr_odd, 0u) == ERROR_INVALID_FLAGS);
        CHECK(pNlsUpdateSystemLocale(fr_odd, 2u) == ERROR_INVALID_FLAGS);
        CHECK(pNlsUpdateSystemLocale(L"xx-INVALID-99", 1u) == ERROR_INVALID_PARAMETER);
        CHECK(pNlsUpdateSystemLocale((LPCWSTR)(uintptr_t)0x1, 1u) == ERROR_NOACCESS);
        CHECK(GetLastError() == 444u);

        CHECK(SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, L";"));
        wchar_t dec_buf[16];
        CHECK(GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, dec_buf, 16) > 0);
        CHECK(wcscmp(dec_buf, L";") == 0);

        ULONG gen0 = pNlsGetCacheUpdateCount();
        CHECK(pNlsUpdateLocale(de_odd, 1u) == ERROR_SUCCESS);
        CHECK(GetUserDefaultLCID() == 0x0407u);
        CHECK(pNlsGetCacheUpdateCount() > gen0);
        LPCWSTR cur_user = pInternalLcidToName(LOCALE_USER_DEFAULT, 0u);
        CHECK(cur_user && wcscmp(cur_user, L"de-DE") == 0);
        CHECK(GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, dec_buf, 16) > 0);
        CHECK(wcscmp(dec_buf, L";") != 0);

        wchar_t reg_loc[32];
        DWORD reg_cb = sizeof(reg_loc);
        CHECK(pRegGetValueW(
            HKEY_CURRENT_USER, L"Control Panel\\International", L"LocaleName",
            RRF_RT_REG_SZ, NULL, reg_loc, &reg_cb) == ERROR_SUCCESS);
        CHECK(wcscmp(reg_loc, L"de-DE") == 0);

        /* Explicit override reset via flag 0x2. */
        CHECK(SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, L";"));
        CHECK(GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, dec_buf, 16) > 0);
        CHECK(wcscmp(dec_buf, L";") == 0);
        CHECK(pNlsUpdateLocale(de_odd, 2u) == ERROR_SUCCESS);
        CHECK(GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, dec_buf, 16) > 0);
        CHECK(wcscmp(dec_buf, L";") != 0);

        /* System locale update. */
        CHECK(pNlsUpdateSystemLocale(fr_odd, 1u) == ERROR_SUCCESS);
        CHECK(GetSystemDefaultLCID() == 0x040Cu);
        LPCWSTR cur_sys = pInternalLcidToName(LOCALE_SYSTEM_DEFAULT, 0u);
        CHECK(cur_sys && wcscmp(cur_sys, L"fr-FR") == 0);

        /* Restore original user and system locales. */
        CHECK(pNlsUpdateLocale(orig_user_name, 1u) == ERROR_SUCCESS);
        CHECK(pNlsUpdateSystemLocale(orig_sys_name, 1u) == ERROR_SUCCESS);
        pRegDeleteKeyValueW(HKEY_CURRENT_USER, L"Control Panel\\International", L"LocaleName");
    }

    /* 6. OpenRegKey */
    {
        SetLastError(333u);
        CHECK(pOpenRegKey(NULL, NULL, NULL, KEY_READ, 0u) == STATUS_ACCESS_VIOLATION_VAL);
        CHECK(pOpenRegKey((HANDLE *)(uintptr_t)0x1, NULL, NULL, KEY_READ, 0u) == STATUS_ACCESS_VIOLATION_VAL);

        unsigned char out_raw[10];
        memset(out_raw, 0xCC, sizeof(out_raw));
        HANDLE *out_odd = (HANDLE *)(out_raw + 1);

        unsigned char sub_raw[96];
        LPCWSTR sub_odd = NULL;
        pack_odd_wide(sub_raw, sizeof(sub_raw), L"Software\\GuestRetail50OpenRegKey", &sub_odd);

        pRegDeleteKeyExW(HKEY_CURRENT_USER, L"Software\\GuestRetail50OpenRegKey", 0u, 0u);
        pRegDeleteKeyExW(HKEY_LOCAL_MACHINE, L"Software\\GuestRetail50OpenRegKeyHklm", 0u, 0u);

        /* Open missing without create -> negative NTSTATUS & zeroed output handle. */
        NTSTATUS st = pOpenRegKey(out_odd, NULL, sub_odd, KEY_READ, 0u);
        CHECK(st < 0);
        HANDLE h = (HANDLE)(uintptr_t)1;
        memcpy(&h, out_odd, sizeof(h));
        CHECK(h == NULL);
        CHECK(out_raw[0] == 0xCC && out_raw[9] == 0xCC);

        /* Create HKCU subkey via flags = 2, then reopen with empty L"" base_key. */
        CHECK(pOpenRegKey(out_odd, NULL, sub_odd, KEY_ALL_ACCESS, 2u) == STATUS_SUCCESS_VAL);
        memcpy(&h, out_odd, sizeof(h));
        CHECK(h != NULL);
        CHECK(pNtClose(h) == STATUS_SUCCESS_VAL);

        CHECK(pOpenRegKey(out_odd, L"", sub_odd, KEY_READ, 0u) == STATUS_SUCCESS_VAL);
        memcpy(&h, out_odd, sizeof(h));
        CHECK(h != NULL);
        CHECK(pNtClose(h) == STATUS_SUCCESS_VAL);

        /* Create/open HKLM subkey using explicit NT base prefix + subkey. */
        unsigned char base_raw[64];
        unsigned char hklm_sub_raw[96];
        LPCWSTR base_odd = NULL, hklm_sub_odd = NULL;
        pack_odd_wide(base_raw, sizeof(base_raw), L"\\Registry\\Machine\\", &base_odd);
        pack_odd_wide(hklm_sub_raw, sizeof(hklm_sub_raw), L"Software\\GuestRetail50OpenRegKeyHklm", &hklm_sub_odd);
        CHECK(pOpenRegKey(out_odd, base_odd, hklm_sub_odd, KEY_ALL_ACCESS, 2u) == STATUS_SUCCESS_VAL);
        memcpy(&h, out_odd, sizeof(h));
        CHECK(h != NULL);
        CHECK(pNtClose(h) == STATUS_SUCCESS_VAL);

        /* Path overflow (>= 512 WCHARs) -> STATUS_UNSUCCESSFUL & zeroed output. */
        wchar_t long_path[524];
        for (int i = 0; i < 520; ++i) long_path[i] = L'A';
        long_path[520] = L'\0';
        CHECK(pOpenRegKey(out_odd, long_path, NULL, KEY_READ, 0u) == STATUS_UNSUCCESSFUL_VAL);
        memcpy(&h, out_odd, sizeof(h));
        CHECK(h == NULL);
        CHECK(out_raw[0] == 0xCC && out_raw[9] == 0xCC);
        CHECK(GetLastError() == 333u);

        pRegDeleteKeyExW(HKEY_CURRENT_USER, L"Software\\GuestRetail50OpenRegKey", 0u, 0u);
        pRegDeleteKeyExW(HKEY_LOCAL_MACHINE, L"Software\\GuestRetail50OpenRegKeyHklm", 0u, 0u);
    }

    puts("PASS zero_kernelbase_50");
    return 0;
}
