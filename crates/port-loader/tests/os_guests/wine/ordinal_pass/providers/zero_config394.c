// Dynamic Win64 guest test for verified guest-local wer.dll sysprep and
// unattended setup configuration exports:
//   DWORD WerSysprepSpecialize(void)
//   void  WerUnattendedSetup(void)
//
// Verified independently against official Microsoft retail x64 wer.dll
// binaries and matching public Wer.pdb symbols:
//   - Win10 RTM 10.0.10240 x64 wer.dll / Wer.pdb:
//       ?WerSysprepSpecialize@@YAKXZ (RVA 0x5560, ord #3):
//         calls RegDeleteKeyW(HKEY_LOCAL_MACHINE,
//           L"Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock")
//         and unconditionally returns 0 (ERROR_SUCCESS).
//       ?WerUnattendedSetup@@YAXXZ (RVA 0x56c0, ord #4):
//         1) RegGetValueW(HKLM,
//              L"Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting\\Consent",
//              L"DefaultConsent", RRF_RT_DWORD (0x18), NULL, &val, &cb=4):
//            if ERROR_SUCCESS && val != 0 -> CSettings::SetDefaultConsent (RVA 0x661ac)
//            validates val in 1..4 and writes REG_DWORD DefaultConsent under
//            HKLM\Software\Microsoft\Windows\Windows Error Reporting\Consent.
//         2) RegGetValueW(HKLM,
//              L"Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting",
//              L"DisableWER", RRF_RT_DWORD (0x18), NULL, &val, &cb=4):
//            if ERROR_SUCCESS -> CSettings::SetWerDisabled (RVA 0x66348)
//            normalizes (val != 0 ? 1 : 0) and writes REG_DWORD Disabled under
//            HKLM\Software\Microsoft\Windows\Windows Error Reporting.
//   - Win11 24H2 10.0.26100 x64 wer.dll / Wer.pdb:
//       ?WerUnattendedSetup@@YAXXZ (RVA 0x4bd60, ord #3) ->
//         SetDefaultConsent (RVA 0x37128) and SetWerDisabled (RVA 0x4afe0)
//         with identical registry paths, validation, and normalization.
//
// Strictly guest-local: isolates HKLM and HKCU onto private HKEY_USERS subtrees
// via RegOverridePredefKey, probes both exports early so unimplemented Wine
// stub thunks raise immediately, verifies real registry mutations and consumer
// observations (WerpIsDisabled, WerpGetReportConsent), malformed/absent inputs,
// and distinct WerSysprepCleanup / WerSysprepGeneralize exports.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name != NULL)

#ifndef REG_QWORD
#define REG_QWORD 11u
#endif

#define HR_OK                   ((HRESULT)0x00000000L)
#define WER_REP_APP_CRASH       2u
#define WER_CONSENT_NOT_ASKED   1u
#define WER_CONSENT_APPROVED    2u

typedef struct {
    DWORD  dwSize;
    HANDLE hProcess;
    WCHAR  wzConsentKey[64];
    WCHAR  wzFriendlyEventName[128];
    WCHAR  wzApplicationName[128];
    WCHAR  wzApplicationPath[260];
    WCHAR  wzDescription[512];
    HWND   hwndParent;
} WER_REPORT_INFO_W64;

_Static_assert(sizeof(WER_REPORT_INFO_W64) == 2208, "WER_REPORT_INFO_W64 size");

// Target exports under test
typedef DWORD (WINAPI *fn_WerSysprepSpecialize)(void);
typedef void  (WINAPI *fn_WerUnattendedSetup)(void);

// Existing wer.dll consumer exports
typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpIsDisabled)(HANDLE, BOOL *);
typedef HRESULT (WINAPI *fn_WerpGetReportConsent)(HANDLE, DWORD, DWORD *);

// advapi32.dll registry exports
typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static fn_RegCreateKeyExW      g_RegCreateKeyExW      = NULL;
static fn_RegOpenKeyExW        g_RegOpenKeyExW        = NULL;
static fn_RegQueryValueExW     g_RegQueryValueExW     = NULL;
static fn_RegSetValueExW       g_RegSetValueExW       = NULL;
static fn_RegDeleteValueW      g_RegDeleteValueW      = NULL;
static fn_RegDeleteKeyW        g_RegDeleteKeyW        = NULL;
static fn_RegDeleteTreeW       g_RegDeleteTreeW       = NULL;
static fn_RegOverridePredefKey g_RegOverridePredefKey = NULL;
static fn_RegCloseKey          g_RegCloseKey          = NULL;

static const WCHAR kWerRoot[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting";
static const WCHAR kWerConsent[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting\\Consent";
static const WCHAR kWerSysprepLock[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock";
static const WCHAR kWerSysprepChild[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock\\NestedChild";
static const WCHAR kWerPolicyRoot[] =
    L"Software\\Policies\\Microsoft\\Windows\\Windows Error Reporting";
static const WCHAR kWerPolicyConsent[] =
    L"Software\\Policies\\Microsoft\\Windows\\Windows Error Reporting\\Consent";
static const WCHAR kUnattendRoot[] =
    L"Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting";
static const WCHAR kUnattendConsent[] =
    L"Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting\\Consent";

static LONG reg_key_status(HKEY root, LPCWSTR subkey) {
    HKEY h = NULL;
    LONG rc = g_RegOpenKeyExW(root, subkey, 0, KEY_READ, &h);
    if (rc == ERROR_SUCCESS) {
        (void)g_RegCloseKey(h);
    }
    return rc;
}

static int reg_create_key(HKEY root, LPCWSTR subkey) {
    HKEY h = NULL;
    DWORD disp = 0;
    LONG rc = g_RegCreateKeyExW(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp);
    if (rc != ERROR_SUCCESS) {
        return 0;
    }
    (void)g_RegCloseKey(h);
    return 1;
}

static int reg_set_raw(
    HKEY root, LPCWSTR subkey, LPCWSTR value, DWORD ty, const void *data, DWORD len
) {
    HKEY h = NULL;
    DWORD disp = 0;
    if (g_RegCreateKeyExW(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = g_RegSetValueExW(h, value, 0, ty, (const BYTE *)data, len);
    (void)g_RegCloseKey(h);
    return rc == ERROR_SUCCESS;
}

static int reg_set_dword(HKEY root, LPCWSTR subkey, LPCWSTR value, DWORD val) {
    return reg_set_raw(root, subkey, value, REG_DWORD, &val, (DWORD)sizeof(val));
}

static int reg_query_dword_strict(HKEY root, LPCWSTR subkey, LPCWSTR value, DWORD *out_val) {
    HKEY h = NULL;
    if (g_RegOpenKeyExW(root, subkey, 0, KEY_READ, &h) != ERROR_SUCCESS) {
        return 0;
    }
    DWORD ty = 0;
    BYTE raw[4];
    DWORD len = (DWORD)sizeof(raw);
    LONG rc = g_RegQueryValueExW(h, value, NULL, &ty, raw, &len);
    (void)g_RegCloseKey(h);
    if (rc != ERROR_SUCCESS || ty != REG_DWORD || len != (DWORD)sizeof(DWORD)) {
        return 0;
    }
    DWORD v = 0;
    memcpy(&v, raw, sizeof(v));
    *out_val = v;
    return 1;
}

static LONG reg_value_status(HKEY root, LPCWSTR subkey, LPCWSTR value) {
    HKEY h = NULL;
    LONG rc = g_RegOpenKeyExW(root, subkey, 0, KEY_READ, &h);
    if (rc != ERROR_SUCCESS) {
        return rc;
    }
    DWORD ty = 0;
    DWORD len = 0;
    rc = g_RegQueryValueExW(h, value, NULL, &ty, NULL, &len);
    (void)g_RegCloseKey(h);
    return rc;
}

static void reg_del_value(HKEY root, LPCWSTR subkey, LPCWSTR value) {
    HKEY h = NULL;
    if (g_RegOpenKeyExW(root, subkey, 0, KEY_WRITE, &h) == ERROR_SUCCESS) {
        (void)g_RegDeleteValueW(h, value);
        (void)g_RegCloseKey(h);
    }
}

static void reg_del_tree(HKEY root, LPCWSTR subkey) {
    (void)g_RegDeleteTreeW(root, subkey);
}

static int run_tests(
    HMODULE                 wer,
    fn_WerSysprepSpecialize p_WerSysprepSpecialize,
    fn_WerUnattendedSetup   p_WerUnattendedSetup,
    fn_WerReportCreate      p_WerReportCreate,
    fn_WerReportCloseHandle p_WerReportCloseHandle,
    fn_WerpIsDisabled       p_WerpIsDisabled,
    fn_WerpGetReportConsent p_WerpGetReportConsent,
    HANDLE                 *out_report
) {
    // -------------------------------------------------------------------------
    // 1. Early probe on clean isolated HKLM/HKCU hive:
    //    Invokes both exports immediately so an unimplemented Wine stub thunk
    //    triggers its exception before any fixture setup. When implemented,
    //    both must succeed cleanly as no-ops on an empty hive.
    // -------------------------------------------------------------------------
    CHECK(p_WerSysprepSpecialize() == (DWORD)ERROR_SUCCESS);
    p_WerUnattendedSetup();

    // Cleanup and Generalize have separate machine-store effects.
    {
        FARPROC fp_cleanup    = GetProcAddress(wer, "WerSysprepCleanup");
        FARPROC fp_generalize = GetProcAddress(wer, "WerSysprepGeneralize");
        CHECK(fp_cleanup != NULL && fp_generalize != NULL);
        CHECK(fp_cleanup    != (FARPROC)(void *)p_WerSysprepSpecialize);
        CHECK(fp_cleanup    != (FARPROC)(void *)p_WerUnattendedSetup);
        CHECK(fp_generalize != (FARPROC)(void *)p_WerSysprepSpecialize);
        CHECK(fp_generalize != (FARPROC)(void *)p_WerUnattendedSetup);
    }

    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerConsent)     == ERROR_FILE_NOT_FOUND);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerRoot)        == ERROR_FILE_NOT_FOUND);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerPolicyRoot)  == ERROR_FILE_NOT_FOUND);
    CHECK(reg_key_status(HKEY_CURRENT_USER,  kWerRoot)        == ERROR_FILE_NOT_FOUND);

    // Create a guest-local report for live consumer queries (WerpIsDisabled,
    // WerpGetReportConsent).
    WER_REPORT_INFO_W64 info;
    memset(&info, 0, sizeof(info));
    info.dwSize = (DWORD)sizeof(info);
    wcscpy(info.wzConsentKey, L"GuestConfig394");
    wcscpy(info.wzApplicationName, L"C:\\Apps\\guest_config394.exe");

    HANDLE h = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, &info, &h) == HR_OK);
    CHECK(h != NULL);
    *out_report = h;

    {
        BOOL dis = TRUE;
        DWORD consent = 99u;
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == FALSE);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &consent) == HR_OK && consent == 1u);
    }

    // -------------------------------------------------------------------------
    // 2. WerSysprepSpecialize: deletes HKLM\...\WER\SysprepLock, preserves
    //    siblings, flips WerpIsDisabled TRUE -> FALSE, handles idempotency
    //    and non-empty child subkey (retail RegDeleteKeyW + return 0).
    // -------------------------------------------------------------------------
    {
        BOOL dis = FALSE;
        DWORD sentinel = 0;

        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerRoot, L"SiblingSentinel", 0x13572468u));
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerSysprepLock, L"LockMarker", 1u));
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_SUCCESS);

        // Consumer observes SysprepLock active for both global and report queries.
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == TRUE);

        // WerSysprepSpecialize removes SysprepLock (even when it contains values)
        // and leaves parent/sibling state intact.
        CHECK(p_WerSysprepSpecialize() == (DWORD)ERROR_SUCCESS);
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot, L"SiblingSentinel", &sentinel));
        CHECK(sentinel == 0x13572468u);

        // Consumer immediately observes WER unlocked.
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == FALSE);

        // Idempotent second call on absent SysprepLock still returns 0.
        CHECK(p_WerSysprepSpecialize() == (DWORD)ERROR_SUCCESS);
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);

        // Retail 10240:0x5560 calls RegDeleteKeyW (not RegDeleteTreeW) and
        // unconditionally returns 0: a SysprepLock with a nested subkey is not
        // recursively deleted, yet WerSysprepSpecialize still returns 0.
        CHECK(reg_create_key(HKEY_LOCAL_MACHINE, kWerSysprepChild));
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);
        CHECK(p_WerSysprepSpecialize() == (DWORD)ERROR_SUCCESS);
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepChild) == ERROR_SUCCESS);
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock)  == ERROR_SUCCESS);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);

        // Once the nested subkey is removed, WerSysprepSpecialize deletes SysprepLock.
        CHECK(g_RegDeleteKeyW(HKEY_LOCAL_MACHINE, kWerSysprepChild) == ERROR_SUCCESS);
        CHECK(p_WerSysprepSpecialize() == (DWORD)ERROR_SUCCESS);
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == FALSE);

        reg_del_tree(HKEY_LOCAL_MACHINE, kWerRoot);
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerRoot) == ERROR_FILE_NOT_FOUND);
    }

    // -------------------------------------------------------------------------
    // 3. WerUnattendedSetup: valid DefaultConsent 1..4 copied from
    //    HKLM\...\UnattendSettings\Windows Error Reporting\Consent\DefaultConsent
    //    to HKLM\...\Windows Error Reporting\Consent\DefaultConsent and observed
    //    by WerpGetReportConsent.
    // -------------------------------------------------------------------------
    {
        for (DWORD want = 1u; want <= 4u; want++) {
            DWORD got_target = 0;
            DWORD got_source = 0;
            DWORD consent = 0;
            DWORD approved = 0;

            CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent", want));
            p_WerUnattendedSetup();

            // Target value created/updated with exact REG_DWORD.
            CHECK(reg_query_dword_strict(
                HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got_target));
            CHECK(got_target == want);

            // Source value is preserved (retail does not delete UnattendSettings).
            CHECK(reg_query_dword_strict(
                HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent", &got_source));
            CHECK(got_source == want);

            // DisableWER was absent, so Disabled must not be created.
            CHECK(reg_value_status(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled")
                  == ERROR_FILE_NOT_FOUND);

            // Consumer WerpGetReportConsent observes the copied setting.
            CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &consent) == HR_OK);
            CHECK(consent == want);
            CHECK(p_WerpGetReportConsent(h, WER_CONSENT_APPROVED, &approved) == HR_OK);
            CHECK(approved == (want < 2u ? 2u : want));

            // No policy or HKCU leakage.
            CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerPolicyRoot) == ERROR_FILE_NOT_FOUND);
            CHECK(reg_key_status(HKEY_CURRENT_USER,  kWerRoot)       == ERROR_FILE_NOT_FOUND);
        }

        reg_del_tree(HKEY_LOCAL_MACHINE, kWerRoot);
        reg_del_tree(HKEY_LOCAL_MACHINE, kUnattendRoot);
    }

    // -------------------------------------------------------------------------
    // 4. WerUnattendedSetup: out-of-range DefaultConsent (0, 5, 9, 0xFFFFFFFF)
    //    is ignored without creating or overwriting Consent\DefaultConsent.
    // -------------------------------------------------------------------------
    {
        static const DWORD kBadConsents[4] = { 0u, 5u, 9u, 0xFFFFFFFFu };
        DWORD consent = 0;

        // Clean target: none of these may create Consent or DefaultConsent.
        for (size_t i = 0; i < sizeof(kBadConsents) / sizeof(kBadConsents[0]); i++) {
            CHECK(reg_set_dword(
                HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent", kBadConsents[i]));
            p_WerUnattendedSetup();
            CHECK(reg_value_status(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent")
                  == ERROR_FILE_NOT_FOUND);
            CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerConsent) == ERROR_FILE_NOT_FOUND);
            CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &consent) == HR_OK);
            CHECK(consent == 1u);
        }

        // Pre-populated target (3): out-of-range source values must preserve 3.
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", 3u));
        for (size_t i = 0; i < sizeof(kBadConsents) / sizeof(kBadConsents[0]); i++) {
            DWORD got_target = 0;
            CHECK(reg_set_dword(
                HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent", kBadConsents[i]));
            p_WerUnattendedSetup();
            CHECK(reg_query_dword_strict(
                HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got_target));
            CHECK(got_target == 3u);
            CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &consent) == HR_OK);
            CHECK(consent == 3u);
        }

        reg_del_tree(HKEY_LOCAL_MACHINE, kWerRoot);
        reg_del_tree(HKEY_LOCAL_MACHINE, kUnattendRoot);
    }

    // -------------------------------------------------------------------------
    // 5. WerUnattendedSetup: DisableWER (0, 1, nonzero normalization -> 1)
    //    copied to HKLM\...\Windows Error Reporting\Disabled and observed by
    //    WerpIsDisabled(NULL) and WerpIsDisabled(hReport).
    // -------------------------------------------------------------------------
    {
        DWORD got_target = 99u;
        DWORD got_source = 99u;
        BOOL dis = TRUE;

        // DisableWER = 0 on clean target explicitly writes Disabled = 0.
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER", 0u));
        p_WerUnattendedSetup();
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", &got_target));
        CHECK(got_target == 0u);
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerConsent) == ERROR_FILE_NOT_FOUND);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == FALSE);

        // DisableWER = 1 -> Disabled = 1, WerpIsDisabled == TRUE.
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER", 1u));
        p_WerUnattendedSetup();
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", &got_target));
        CHECK(got_target == 1u);
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER", &got_source));
        CHECK(got_source == 1u);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == TRUE);

        // DisableWER = 0 overwrites Disabled back to 0 -> WerpIsDisabled == FALSE.
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER", 0u));
        p_WerUnattendedSetup();
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", &got_target));
        CHECK(got_target == 0u);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == FALSE);

        // Nonzero DisableWER (0x00000042 and 0xFFFFFFFF) normalizes to exact 1.
        static const DWORD kNonZeroDisable[2] = { 0x00000042u, 0xFFFFFFFFu };
        for (size_t i = 0; i < 2u; i++) {
            CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", 0u));
            CHECK(reg_set_dword(
                HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER", kNonZeroDisable[i]));
            p_WerUnattendedSetup();
            CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", &got_target));
            CHECK(got_target == 1u);
            CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);
            CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == TRUE);
        }

        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerPolicyRoot) == ERROR_FILE_NOT_FOUND);
        CHECK(reg_key_status(HKEY_CURRENT_USER,  kWerRoot)       == ERROR_FILE_NOT_FOUND);

        reg_del_tree(HKEY_LOCAL_MACHINE, kWerRoot);
        reg_del_tree(HKEY_LOCAL_MACHINE, kUnattendRoot);
    }

    // -------------------------------------------------------------------------
    // 6. Malformed value types/sizes, wrong subkeys, and HKCU isolation:
    //    RegGetValueW(..., RRF_RT_DWORD, ..., cb=4) rejects non-DWORD types and
    //    wrong-sized values; wrong subkeys and HKCU UnattendSettings are ignored.
    // -------------------------------------------------------------------------
    {
        const WCHAR str_two[] = L"2";
        const WCHAR str_one[] = L"1";
        const BYTE  bin2_two[2] = { 0x02u, 0x00u };
        const BYTE  bin2_one[2] = { 0x01u, 0x00u };
        const BYTE  bin8_two[8] = { 0x02u, 0u, 0u, 0u, 0u, 0u, 0u, 0u };
        const BYTE  bin8_one[8] = { 0x01u, 0u, 0u, 0u, 0u, 0u, 0u, 0u };
        const uint64_t qw_two = 2ull;
        const uint64_t qw_one = 1ull;

        struct {
            DWORD       ty;
            const void *consent_data;
            DWORD       consent_len;
            const void *disable_data;
            DWORD       disable_len;
        } cases[6] = {
            { REG_SZ,        str_two,  (DWORD)sizeof(str_two),  str_one,  (DWORD)sizeof(str_one)  },
            { REG_EXPAND_SZ, str_two,  (DWORD)sizeof(str_two),  str_one,  (DWORD)sizeof(str_one)  },
            { REG_QWORD,     &qw_two,  (DWORD)sizeof(qw_two),   &qw_one,  (DWORD)sizeof(qw_one)   },
            { REG_BINARY,    bin2_two, (DWORD)sizeof(bin2_two), bin2_one, (DWORD)sizeof(bin2_one) },
            { REG_BINARY,    bin8_two, (DWORD)sizeof(bin8_two), bin8_one, (DWORD)sizeof(bin8_one) },
            { REG_DWORD,     bin8_two, (DWORD)sizeof(bin8_two), bin8_one, (DWORD)sizeof(bin8_one) },
        };

        // 6a. Clean target: malformed entries must not create target keys/values.
        for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
            CHECK(reg_set_raw(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent",
                              cases[i].ty, cases[i].consent_data, cases[i].consent_len));
            CHECK(reg_set_raw(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER",
                              cases[i].ty, cases[i].disable_data, cases[i].disable_len));
            p_WerUnattendedSetup();
            CHECK(reg_value_status(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent")
                  == ERROR_FILE_NOT_FOUND);
            CHECK(reg_value_status(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled")
                  == ERROR_FILE_NOT_FOUND);
            CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerRoot) == ERROR_FILE_NOT_FOUND);
        }

        // 6b. Pre-populated target: malformed entries must preserve existing values.
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", 4u));
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", 0u));
        for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
            DWORD got_c = 0, got_d = 99u;
            BOOL dis = TRUE;
            DWORD eff = 0;
            CHECK(reg_set_raw(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent",
                              cases[i].ty, cases[i].consent_data, cases[i].consent_len));
            CHECK(reg_set_raw(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER",
                              cases[i].ty, cases[i].disable_data, cases[i].disable_len));
            p_WerUnattendedSetup();
            CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got_c));
            CHECK(got_c == 4u);
            CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", &got_d));
            CHECK(got_d == 0u);
            CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &eff) == HR_OK && eff == 4u);
            CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
        }

        reg_del_tree(HKEY_LOCAL_MACHINE, kWerRoot);
        reg_del_tree(HKEY_LOCAL_MACHINE, kUnattendRoot);

        // 6c. Swapped subkeys (DefaultConsent under UnattendRoot without \Consent;
        //     DisableWER under UnattendConsent) and HKCU UnattendSettings are ignored.
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendRoot,    L"DefaultConsent", 4u));
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DisableWER",     1u));
        CHECK(reg_set_dword(HKEY_CURRENT_USER,  kUnattendConsent, L"DefaultConsent", 3u));
        CHECK(reg_set_dword(HKEY_CURRENT_USER,  kUnattendRoot,    L"DisableWER",     1u));
        p_WerUnattendedSetup();
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerRoot) == ERROR_FILE_NOT_FOUND);
        {
            BOOL dis = TRUE;
            DWORD eff = 0;
            CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
            CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &eff) == HR_OK && eff == 1u);
        }

        reg_del_tree(HKEY_LOCAL_MACHINE, kUnattendRoot);
        reg_del_tree(HKEY_CURRENT_USER,  kUnattendRoot);
    }

    // -------------------------------------------------------------------------
    // 7. Absent values under existing keys, independent processing, settings vs
    //    HKCU/Policies precedence, and combined SysprepLock + DisableWER flow.
    // -------------------------------------------------------------------------
    {
        DWORD got_c = 0, got_d = 0, eff = 0;
        BOOL dis = FALSE;

        // 7a. Both valid simultaneously in a single call.
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent", 4u));
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendRoot,    L"DisableWER",     1u));
        p_WerUnattendedSetup();
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got_c));
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot,    L"Disabled",       &got_d));
        CHECK(got_c == 4u && got_d == 1u);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &eff) == HR_OK && eff == 4u);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == TRUE);

        // 7b. Empty UnattendSettings keys (values absent) preserve existing target values.
        reg_del_value(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent");
        reg_del_value(HKEY_LOCAL_MACHINE, kUnattendRoot,    L"DisableWER");
        p_WerUnattendedSetup();
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got_c));
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot,    L"Disabled",       &got_d));
        CHECK(got_c == 4u && got_d == 1u);

        // 7c. Independent processing: invalid DefaultConsent (7) does not block
        //     valid DisableWER (0), and malformed DisableWER does not block
        //     valid DefaultConsent (2).
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent", 7u));
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendRoot,    L"DisableWER",     0u));
        p_WerUnattendedSetup();
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got_c));
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot,    L"Disabled",       &got_d));
        CHECK(got_c == 4u && got_d == 0u);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);

        const WCHAR bad_dis[] = L"1";
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent", 2u));
        CHECK(reg_set_raw(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER",
                          REG_SZ, bad_dis, (DWORD)sizeof(bad_dis)));
        p_WerUnattendedSetup();
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got_c));
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot,    L"Disabled",       &got_d));
        CHECK(got_c == 2u && got_d == 0u);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &eff) == HR_OK && eff == 2u);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);

        // 7d. HKLM settings tier overrides HKCU settings tier without touching
        //     HKCU or HKLM\Policies.
        CHECK(reg_set_dword(HKEY_CURRENT_USER,  kWerConsent,      L"DefaultConsent", 1u));
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerPolicyConsent, L"DefaultConsent", 3u));
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendConsent, L"DefaultConsent", 4u));
        reg_del_value(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER");
        p_WerUnattendedSetup();

        // Policy tier (3) stays untouched and still wins over settings tier (4).
        DWORD got_pol = 0, got_cu = 0;
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerPolicyConsent, L"DefaultConsent", &got_pol));
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerConsent,       L"DefaultConsent", &got_c));
        CHECK(reg_query_dword_strict(HKEY_CURRENT_USER,  kWerConsent,       L"DefaultConsent", &got_cu));
        CHECK(got_pol == 3u && got_c == 4u && got_cu == 1u);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &eff) == HR_OK && eff == 3u);

        // Removing the isolated guest policy exposes HKLM settings tier (4) over HKCU (1).
        reg_del_tree(HKEY_LOCAL_MACHINE, kWerPolicyRoot);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &eff) == HR_OK && eff == 4u);
        reg_del_tree(HKEY_CURRENT_USER, kWerRoot);

        // 7e. Combined SysprepLock + DisableWER = 1 lifecycle:
        //     WerSysprepSpecialize deletes SysprepLock while Disabled = 1 keeps
        //     WER disabled; then DisableWER = 0 via WerUnattendedSetup re-enables WER.
        CHECK(reg_create_key(HKEY_LOCAL_MACHINE, kWerSysprepLock));
        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER", 1u));
        p_WerUnattendedSetup();
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == TRUE);

        CHECK(p_WerSysprepSpecialize() == (DWORD)ERROR_SUCCESS);
        CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", &got_d));
        CHECK(got_d == 1u);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);

        CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kUnattendRoot, L"DisableWER", 0u));
        p_WerUnattendedSetup();
        CHECK(reg_query_dword_strict(HKEY_LOCAL_MACHINE, kWerRoot, L"Disabled", &got_d));
        CHECK(got_d == 0u);
        CHECK(p_WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
        CHECK(p_WerpIsDisabled(h,    &dis) == HR_OK && dis == FALSE);

        reg_del_tree(HKEY_LOCAL_MACHINE, kWerRoot);
        reg_del_tree(HKEY_LOCAL_MACHINE, kUnattendRoot);
    }

    CHECK(p_WerReportCloseHandle(h) == HR_OK);
    *out_report = NULL;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 != NULL && wer != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(wer) && is_port_builtin(adv));

    BIND(wer, WerSysprepSpecialize, fn_WerSysprepSpecialize);
    BIND(wer, WerUnattendedSetup,   fn_WerUnattendedSetup);
    BIND(wer, WerReportCreate,      fn_WerReportCreate);
    BIND(wer, WerReportCloseHandle, fn_WerReportCloseHandle);
    BIND(wer, WerpIsDisabled,       fn_WerpIsDisabled);
    BIND(wer, WerpGetReportConsent, fn_WerpGetReportConsent);

    BIND(adv, RegCreateKeyExW,      fn_RegCreateKeyExW);
    BIND(adv, RegOpenKeyExW,        fn_RegOpenKeyExW);
    BIND(adv, RegQueryValueExW,     fn_RegQueryValueExW);
    BIND(adv, RegSetValueExW,       fn_RegSetValueExW);
    BIND(adv, RegDeleteValueW,      fn_RegDeleteValueW);
    BIND(adv, RegDeleteKeyW,        fn_RegDeleteKeyW);
    BIND(adv, RegDeleteTreeW,       fn_RegDeleteTreeW);
    BIND(adv, RegOverridePredefKey, fn_RegOverridePredefKey);
    BIND(adv, RegCloseKey,          fn_RegCloseKey);

    g_RegCreateKeyExW      = p_RegCreateKeyExW;
    g_RegOpenKeyExW        = p_RegOpenKeyExW;
    g_RegQueryValueExW     = p_RegQueryValueExW;
    g_RegSetValueExW       = p_RegSetValueExW;
    g_RegDeleteValueW      = p_RegDeleteValueW;
    g_RegDeleteKeyW        = p_RegDeleteKeyW;
    g_RegDeleteTreeW       = p_RegDeleteTreeW;
    g_RegOverridePredefKey = p_RegOverridePredefKey;
    g_RegCloseKey          = p_RegCloseKey;

    // Isolate HKLM and HKCU onto private HKEY_USERS subtrees so no guest
    // identity, policy, or default registry hive is ever read or mutated.
    WCHAR hklm_hive_name[64];
    WCHAR hkcu_hive_name[64];
    DWORD pid = GetCurrentProcessId();
    swprintf(hklm_hive_name, 64, L"WerConfig394GuestHKLM_%lu", (unsigned long)pid);
    swprintf(hkcu_hive_name, 64, L"WerConfig394GuestHKCU_%lu", (unsigned long)pid);

    HKEY h_hklm_root = NULL;
    HKEY h_hkcu_root = NULL;
    DWORD disp_lm = 0;
    DWORD disp_cu = 0;
    CHECK(g_RegCreateKeyExW(HKEY_USERS, hklm_hive_name, 0, NULL, 0, KEY_ALL_ACCESS,
                            NULL, &h_hklm_root, &disp_lm) == ERROR_SUCCESS);
    CHECK(disp_lm == REG_CREATED_NEW_KEY);
    CHECK(g_RegCreateKeyExW(HKEY_USERS, hkcu_hive_name, 0, NULL, 0, KEY_ALL_ACCESS,
                            NULL, &h_hkcu_root, &disp_cu) == ERROR_SUCCESS);
    CHECK(disp_cu == REG_CREATED_NEW_KEY);
    CHECK(g_RegOverridePredefKey(HKEY_LOCAL_MACHINE, h_hklm_root) == ERROR_SUCCESS);
    CHECK(g_RegOverridePredefKey(HKEY_CURRENT_USER,  h_hkcu_root) == ERROR_SUCCESS);
    CHECK(g_RegCloseKey(h_hklm_root) == ERROR_SUCCESS);
    CHECK(g_RegCloseKey(h_hkcu_root) == ERROR_SUCCESS);

    HANDLE live_report = NULL;
    int rc = run_tests(
        wer,
        p_WerSysprepSpecialize,
        p_WerUnattendedSetup,
        p_WerReportCreate,
        p_WerReportCloseHandle,
        p_WerpIsDisabled,
        p_WerpGetReportConsent,
        &live_report
    );

    if (live_report != NULL) {
        (void)p_WerReportCloseHandle(live_report);
    }

    LONG reset_lm = g_RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL);
    LONG reset_cu = g_RegOverridePredefKey(HKEY_CURRENT_USER,  NULL);
    LONG del_lm   = (reset_lm == ERROR_SUCCESS)
        ? g_RegDeleteTreeW(HKEY_USERS, hklm_hive_name)
        : reset_lm;
    LONG del_cu   = (reset_cu == ERROR_SUCCESS)
        ? g_RegDeleteTreeW(HKEY_USERS, hkcu_hive_name)
        : reset_cu;

    CHECK(rc == 0);
    CHECK(reset_lm == ERROR_SUCCESS && reset_cu == ERROR_SUCCESS);
    CHECK(del_lm == ERROR_SUCCESS && del_cu == ERROR_SUCCESS);

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(wer));
    puts("PASS zero_config394");
    return 0;
}
