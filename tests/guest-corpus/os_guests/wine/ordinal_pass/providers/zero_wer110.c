// Dynamic Win64 guest test for verified guest-local wer.dll policy, disabled
// state, response URL metadata, and local store archiving exports:
//   WerpGetReportConsent, WerpIsDisabled, WerpGetResponseUrl,
//   WerpArchiveReport.
// Strictly guest-local: isolates HKLM and HKCU onto private HKEY_USERS subtrees
// via RegOverridePredefKey and cleans up all temporary files, environment
// variables, and isolated registry subtrees before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name != NULL)

#define PAGE_STRIDE 0x4000u

#define HR_OK         ((HRESULT)0x00000000L)
#define HR_FAIL       ((HRESULT)0x80004005L)
#define HR_INVALIDARG ((HRESULT)0x80070057L)

#define WER_REP_APP_CRASH        2u
#define WER_CONSENT_NOT_ASKED    1u
#define WER_CONSENT_APPROVED     2u
#define WER_CONSENT_DENIED       3u
#define WER_CONSENT_ALWAYS_ASK   4u
#define WER_CONSENT_MAX          5u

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

// Verified wer110 exports under test
typedef HRESULT (WINAPI *fn_WerpGetReportConsent)(HANDLE, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_WerpIsDisabled)(HANDLE, BOOL *);
typedef HRESULT (WINAPI *fn_WerpGetResponseUrl)(HANDLE, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpArchiveReport)(HANDLE, LPCWSTR, BOOL, HANDLE *, BOOL *);

// Existing wer.dll live report / store / string helpers
typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportSubmit)(HANDLE, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerAddExcludedApplication)(LPCWSTR, BOOL);
typedef HRESULT (WINAPI *fn_WerRemoveExcludedApplication)(LPCWSTR, BOOL);
typedef HRESULT (WINAPI *fn_WerpOpenMachineQueue)(HANDLE *);
typedef HRESULT (WINAPI *fn_WerpOpenMachineArchive)(HANDLE *);
typedef void    (WINAPI *fn_WerpCloseStore)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpEnumerateStoreStart)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpEnumerateStoreNext)(HANDLE, HANDLE *);
typedef HRESULT (WINAPI *fn_WerpLoadReport)(HANDLE, LPCWSTR, HANDLE *, DWORD, BOOL);
typedef HRESULT (WINAPI *fn_WerpDeleteReport)(HANDLE, LPCWSTR);
typedef LPCWSTR (WINAPI *fn_WerpGetWerStringData)(HANDLE);
typedef void    (WINAPI *fn_WerpDestroyWerString)(HANDLE *);

// advapi32.dll registry helpers
typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static fn_RegCreateKeyExW      g_RegCreateKeyExW;
static fn_RegOpenKeyExW        g_RegOpenKeyExW;
static fn_RegSetValueExW       g_RegSetValueExW;
static fn_RegDeleteValueW      g_RegDeleteValueW;
static fn_RegDeleteKeyW        g_RegDeleteKeyW;
static fn_RegDeleteTreeW       g_RegDeleteTreeW;
static fn_RegOverridePredefKey g_RegOverridePredefKey;
static fn_RegCloseKey          g_RegCloseKey;

static int set_reg_dword(HKEY root, const WCHAR *subkey, const WCHAR *value, DWORD val) {
    HKEY h = NULL;
    DWORD disp = 0;
    if (g_RegCreateKeyExW(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = g_RegSetValueExW(h, value, 0, REG_DWORD, (const BYTE *)&val, sizeof(val));
    g_RegCloseKey(h);
    return rc == ERROR_SUCCESS;
}

static void del_reg_value(HKEY root, const WCHAR *subkey, const WCHAR *value) {
    HKEY h = NULL;
    if (g_RegOpenKeyExW(root, subkey, 0, KEY_WRITE, &h) == ERROR_SUCCESS) {
        (void)g_RegDeleteValueW(h, value);
        g_RegCloseKey(h);
    }
}

static void join_w(WCHAR *dst, size_t cap, const WCHAR *dir, const WCHAR *leaf) {
    size_t dlen = wcslen(dir);
    size_t llen = wcslen(leaf);
    if (dlen + 1 + llen + 1 > cap) return;
    memcpy(dst, dir, dlen * sizeof(WCHAR));
    while (dlen > 0 && (dst[dlen - 1] == L'\\' || dst[dlen - 1] == L'/')) {
        dlen--;
    }
    dst[dlen++] = L'\\';
    memcpy(dst + dlen, leaf, (llen + 1) * sizeof(WCHAR));
}

static int ensure_dir_chain(const WCHAR *path) {
    WCHAR cur[MAX_PATH];
    size_t n = wcslen(path);
    if (n == 0 || n >= MAX_PATH) return 0;
    memcpy(cur, path, (n + 1) * sizeof(WCHAR));
    size_t i = 0;
    if (n >= 2 && cur[1] == L':') {
        i = 2;
        if (cur[i] == L'\\' || cur[i] == L'/') i++;
    }
    for (; i <= n; i++) {
        if (cur[i] == L'\\' || cur[i] == L'/' || cur[i] == L'\0') {
            WCHAR saved = cur[i];
            cur[i] = L'\0';
            if (cur[0] != L'\0') {
                if (!CreateDirectoryW(cur, NULL)) {
                    DWORD err = GetLastError();
                    if (err != ERROR_ALREADY_EXISTS) {
                        DWORD attrs = GetFileAttributesW(cur);
                        if (attrs == INVALID_FILE_ATTRIBUTES || !(attrs & FILE_ATTRIBUTE_DIRECTORY)) {
                            return 0;
                        }
                    }
                }
            }
            cur[i] = saved;
        }
    }
    return 1;
}

static int write_raw_file(const WCHAR *path, const void *data, DWORD len) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = (len == 0) || (WriteFile(fh, data, len, &written, NULL) && written == len);
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int write_utf16le_bom_ascii(const WCHAR *path, const char *ascii) {
    size_t n = strlen(ascii);
    BYTE buf[4096];
    if (2 + n * 2 > sizeof(buf)) return 0;
    buf[0] = 0xFF;
    buf[1] = 0xFE;
    for (size_t i = 0; i < n; i++) {
        buf[2 + i * 2] = (BYTE)ascii[i];
        buf[2 + i * 2 + 1] = 0;
    }
    return write_raw_file(path, buf, (DWORD)(2 + n * 2));
}

static int count_dir_entries(const WCHAR *dir) {
    WCHAR pat[MAX_PATH];
    join_w(pat, MAX_PATH, dir, L"*");
    WIN32_FIND_DATAW fd;
    HANDLE hf = FindFirstFileW(pat, &fd);
    if (hf == INVALID_HANDLE_VALUE) return 0;
    int n = 0;
    do {
        if (wcscmp(fd.cFileName, L".") != 0 && wcscmp(fd.cFileName, L"..") != 0) {
            n++;
        }
    } while (FindNextFileW(hf, &fd));
    FindClose(hf);
    return n;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 != NULL && wer != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(wer) && is_port_builtin(adv));

    BIND(wer, WerpGetReportConsent,          fn_WerpGetReportConsent);
    BIND(wer, WerpIsDisabled,                fn_WerpIsDisabled);
    BIND(wer, WerpGetResponseUrl,            fn_WerpGetResponseUrl);
    BIND(wer, WerpArchiveReport,             fn_WerpArchiveReport);

    BIND(wer, WerReportCreate,               fn_WerReportCreate);
    BIND(wer, WerReportSubmit,               fn_WerReportSubmit);
    BIND(wer, WerReportCloseHandle,          fn_WerReportCloseHandle);
    BIND(wer, WerAddExcludedApplication,     fn_WerAddExcludedApplication);
    BIND(wer, WerRemoveExcludedApplication,  fn_WerRemoveExcludedApplication);
    BIND(wer, WerpOpenMachineQueue,          fn_WerpOpenMachineQueue);
    BIND(wer, WerpOpenMachineArchive,        fn_WerpOpenMachineArchive);
    BIND(wer, WerpCloseStore,                fn_WerpCloseStore);
    BIND(wer, WerpEnumerateStoreStart,       fn_WerpEnumerateStoreStart);
    BIND(wer, WerpEnumerateStoreNext,        fn_WerpEnumerateStoreNext);
    BIND(wer, WerpLoadReport,                fn_WerpLoadReport);
    BIND(wer, WerpDeleteReport,              fn_WerpDeleteReport);
    BIND(wer, WerpGetWerStringData,          fn_WerpGetWerStringData);
    BIND(wer, WerpDestroyWerString,          fn_WerpDestroyWerString);

    BIND(adv, RegCreateKeyExW,               fn_RegCreateKeyExW);
    BIND(adv, RegOpenKeyExW,                 fn_RegOpenKeyExW);
    BIND(adv, RegSetValueExW,                fn_RegSetValueExW);
    BIND(adv, RegDeleteValueW,               fn_RegDeleteValueW);
    BIND(adv, RegDeleteKeyW,                 fn_RegDeleteKeyW);
    BIND(adv, RegDeleteTreeW,                fn_RegDeleteTreeW);
    BIND(adv, RegOverridePredefKey,          fn_RegOverridePredefKey);
    BIND(adv, RegCloseKey,                   fn_RegCloseKey);

    g_RegCreateKeyExW      = p_RegCreateKeyExW;
    g_RegOpenKeyExW        = p_RegOpenKeyExW;
    g_RegSetValueExW       = p_RegSetValueExW;
    g_RegDeleteValueW      = p_RegDeleteValueW;
    g_RegDeleteKeyW        = p_RegDeleteKeyW;
    g_RegDeleteTreeW       = p_RegDeleteTreeW;
    g_RegOverridePredefKey = p_RegOverridePredefKey;
    g_RegCloseKey          = p_RegCloseKey;

    // Isolate HKLM and HKCU onto private HKEY_USERS subtrees so tests never
    // read or mutate the host/guest default hives.
    WCHAR hklm_hive_name[64];
    WCHAR hkcu_hive_name[64];
    DWORD pid = GetCurrentProcessId();
    swprintf(hklm_hive_name, 64, L"Wer110GuestHKLM_%lu", (unsigned long)pid);
    swprintf(hkcu_hive_name, 64, L"Wer110GuestHKCU_%lu", (unsigned long)pid);

    HKEY h_hklm_root = NULL, h_hkcu_root = NULL;
    DWORD disp_lm = 0, disp_cu = 0;
    CHECK(g_RegCreateKeyExW(HKEY_USERS, hklm_hive_name, 0, NULL, 0, KEY_ALL_ACCESS,
                            NULL, &h_hklm_root, &disp_lm) == ERROR_SUCCESS);
    CHECK(disp_lm == REG_CREATED_NEW_KEY);
    CHECK(g_RegCreateKeyExW(HKEY_USERS, hkcu_hive_name, 0, NULL, 0, KEY_ALL_ACCESS,
                            NULL, &h_hkcu_root, &disp_cu) == ERROR_SUCCESS);
    CHECK(disp_cu == REG_CREATED_NEW_KEY);
    CHECK(g_RegOverridePredefKey(HKEY_LOCAL_MACHINE, h_hklm_root) == ERROR_SUCCESS);
    CHECK(g_RegOverridePredefKey(HKEY_CURRENT_USER, h_hkcu_root) == ERROR_SUCCESS);
    CHECK(g_RegCloseKey(h_hklm_root) == ERROR_SUCCESS);
    CHECK(g_RegCloseKey(h_hkcu_root) == ERROR_SUCCESS);

    const WCHAR *kPolRoot   = L"Software\\Policies\\Microsoft\\Windows\\Windows Error Reporting";
    const WCHAR *kSetRoot   = L"Software\\Microsoft\\Windows\\Windows Error Reporting";
    const WCHAR *kPolCons   = L"Software\\Policies\\Microsoft\\Windows\\Windows Error Reporting\\Consent";
    const WCHAR *kSetCons   = L"Software\\Microsoft\\Windows\\Windows Error Reporting\\Consent";
    const WCHAR *kPolExcl   = L"Software\\Policies\\Microsoft\\Windows\\Windows Error Reporting\\ExcludedApplications";
    const WCHAR *kSysprep   = L"Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock";
    const WCHAR *kConsentK  = L"GuestKey110";
    const WCHAR *kAppBase   = L"guest_wer110.exe";
    const WCHAR *kAppFull   = L"C:\\Apps\\guest_wer110.exe";

    // -------------------------------------------------------------------------
    // 1. WerpGetReportConsent & WerpIsDisabled
    // -------------------------------------------------------------------------
    WER_REPORT_INFO_W64 info;
    memset(&info, 0, sizeof(info));
    info.dwSize = (DWORD)sizeof(info);
    wcscpy(info.wzConsentKey, kConsentK);
    wcscpy(info.wzApplicationName, kAppFull);

    HANDLE h = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, &info, &h) == HR_OK);
    CHECK(h != NULL);

    // Invalid argument / handle errors.
    {
        DWORD c = 99u;
        BOOL dis = TRUE;
        CHECK(p_WerpGetReportConsent(NULL, WER_CONSENT_NOT_ASKED, &c) == HR_INVALIDARG);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, NULL) == HR_INVALIDARG);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_MAX, &c) == HR_INVALIDARG);
        CHECK(p_WerpGetReportConsent((HANDLE)(uintptr_t)0x1234, WER_CONSENT_NOT_ASKED, &c)
              == HR_INVALIDARG);

        CHECK(p_WerpIsDisabled(NULL, NULL) == HR_INVALIDARG);
        CHECK(p_WerpIsDisabled(h, NULL) == HR_INVALIDARG);
        CHECK(p_WerpIsDisabled((HANDLE)(uintptr_t)0x1234, &dis) == HR_FAIL);
    }

    // Clean defaults with unaligned (+1) outputs and sentinel canaries.
    {
        BYTE c_raw[sizeof(DWORD) + 2];
        BYTE b_raw[sizeof(BOOL) + 2];
        DWORD c = 0;
        BOOL b = TRUE;

        memset(c_raw, 0xA5, sizeof(c_raw));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, (DWORD *)(void *)(c_raw + 1)) == HR_OK);
        memcpy(&c, c_raw + 1, sizeof(c));
        CHECK(c == 1u && c_raw[0] == 0xA5 && c_raw[1 + sizeof(DWORD)] == 0xA5);

        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_APPROVED, (DWORD *)(void *)(c_raw + 1)) == HR_OK);
        memcpy(&c, c_raw + 1, sizeof(c));
        CHECK(c == 2u);

        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_DENIED, (DWORD *)(void *)(c_raw + 1)) == HR_OK);
        memcpy(&c, c_raw + 1, sizeof(c));
        CHECK(c == 0u);

        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_ALWAYS_ASK, (DWORD *)(void *)(c_raw + 1)) == HR_OK);
        memcpy(&c, c_raw + 1, sizeof(c));
        CHECK(c == 1u);

        memset(b_raw, 0x5A, sizeof(b_raw));
        CHECK(p_WerpIsDisabled(NULL, (BOOL *)(void *)(b_raw + 1)) == HR_OK);
        memcpy(&b, b_raw + 1, sizeof(b));
        CHECK(b == FALSE && b_raw[0] == 0x5A && b_raw[1 + sizeof(BOOL)] == 0x5A);

        CHECK(p_WerpIsDisabled(h, (BOOL *)(void *)(b_raw + 1)) == HR_OK);
        memcpy(&b, b_raw + 1, sizeof(b));
        CHECK(b == FALSE && b_raw[0] == 0x5A && b_raw[1 + sizeof(BOOL)] == 0x5A);
    }

    // Policy precedence: NewUserDefaultConsent, 4-tier DefaultConsent, per-key, DefaultOverrideBehavior.
    {
        DWORD c = 0;
        BOOL b = FALSE;

        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kSetCons, L"NewUserDefaultConsent", 2u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 2u);
        del_reg_value(HKEY_LOCAL_MACHINE, kSetCons, L"NewUserDefaultConsent");

        CHECK(set_reg_dword(HKEY_CURRENT_USER, kSetCons, L"DefaultConsent", 3u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 3u);

        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kSetCons, L"DefaultConsent", 2u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 2u);

        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kPolCons, L"DefaultConsent", 4u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 4u);

        // Out-of-range DefaultConsent clamps to 1.
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kPolCons, L"DefaultConsent", 9u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 1u);

        // Per-key Consent\<wzConsentKey> vs DefaultOverrideBehavior.
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kPolCons, L"DefaultConsent", 3u));
        CHECK(set_reg_dword(HKEY_CURRENT_USER, kSetCons, kConsentK, 4u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 4u);

        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kPolCons, L"DefaultOverrideBehavior", 1u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 3u);

        // Per-key consent == 0 disables the report (with override behavior == 0) but not global WER.
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kPolCons, L"DefaultOverrideBehavior", 0u));
        CHECK(set_reg_dword(HKEY_CURRENT_USER, kSetCons, kConsentK, 0u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 0u);
        CHECK(p_WerpIsDisabled(NULL, &b) == HR_OK && b == FALSE);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == TRUE);

        // Out-of-range per-key consent clamps to 1; Approved lifts 1 -> 2.
        CHECK(set_reg_dword(HKEY_CURRENT_USER, kSetCons, kConsentK, 7u));
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_OK && c == 1u);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_APPROVED, &c) == HR_OK && c == 2u);

        del_reg_value(HKEY_CURRENT_USER,  kSetCons, kConsentK);
        del_reg_value(HKEY_LOCAL_MACHINE, kPolCons, L"DefaultOverrideBehavior");
        del_reg_value(HKEY_LOCAL_MACHINE, kPolCons, L"DefaultConsent");
        del_reg_value(HKEY_LOCAL_MACHINE, kSetCons, L"DefaultConsent");
        del_reg_value(HKEY_CURRENT_USER,  kSetCons, L"DefaultConsent");
    }

    // WerpIsDisabled: global Disabled, excluded apps (retail & legacy), SysprepLock.
    {
        BOOL b = FALSE;
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kPolRoot, L"Disabled", 1u));
        CHECK(p_WerpIsDisabled(NULL, &b) == HR_OK && b == TRUE);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == TRUE);
        del_reg_value(HKEY_LOCAL_MACHINE, kPolRoot, L"Disabled");
        CHECK(p_WerpIsDisabled(NULL, &b) == HR_OK && b == FALSE);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == FALSE);

        // Retail ExcludedApplications policy tier.
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kPolExcl, kAppBase, 1u));
        CHECK(p_WerpIsDisabled(NULL, &b) == HR_OK && b == FALSE);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == TRUE);
        del_reg_value(HKEY_LOCAL_MACHINE, kPolExcl, kAppBase);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == FALSE);

        // Legacy WerAddExcludedApplication / WerRemoveExcludedApplication path.
        CHECK(p_WerAddExcludedApplication(kAppFull, FALSE) == HR_OK);
        CHECK(p_WerpIsDisabled(NULL, &b) == HR_OK && b == FALSE);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == TRUE);
        CHECK(p_WerRemoveExcludedApplication(kAppFull, FALSE) == HR_OK);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == FALSE);

        // SysprepLock key disables both global and per-report queries.
        HKEY hlock = NULL;
        DWORD disp = 0;
        CHECK(g_RegCreateKeyExW(HKEY_LOCAL_MACHINE, kSysprep, 0, NULL, 0, KEY_WRITE, NULL,
                                &hlock, &disp) == ERROR_SUCCESS);
        g_RegCloseKey(hlock);
        CHECK(p_WerpIsDisabled(NULL, &b) == HR_OK && b == TRUE);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == TRUE);
        (void)g_RegDeleteKeyW(HKEY_LOCAL_MACHINE, kSysprep);
        CHECK(p_WerpIsDisabled(NULL, &b) == HR_OK && b == FALSE);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == FALSE);
    }

    // -------------------------------------------------------------------------
    // 2. WerpGetResponseUrl on fresh report
    // -------------------------------------------------------------------------
    WCHAR tmp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 80);

    {
        BYTE p_raw[sizeof(LPCWSTR) + 2];
        memset(p_raw, 0xCC, sizeof(p_raw));
        CHECK(p_WerpGetResponseUrl(NULL, (LPCWSTR *)(void *)(p_raw + 1)) == HR_INVALIDARG);
        CHECK(p_WerpGetResponseUrl(h, NULL) == HR_INVALIDARG);
        CHECK(p_WerpGetResponseUrl((HANDLE)(uintptr_t)0x1234, (LPCWSTR *)(void *)(p_raw + 1))
              == HR_INVALIDARG);

        CHECK(p_WerpGetResponseUrl(h, (LPCWSTR *)(void *)(p_raw + 1)) == HR_OK);
        LPCWSTR url = (LPCWSTR)(uintptr_t)0x1;
        memcpy(&url, p_raw + 1, sizeof(url));
        CHECK(url == NULL && p_raw[0] == 0xCC && p_raw[1 + sizeof(LPCWSTR)] == 0xCC);
    }

    // -------------------------------------------------------------------------
    // 3. Queue-backed WerpGetResponseUrl & WerpArchiveReport (+ rollback / path safety)
    // -------------------------------------------------------------------------
    WCHAR orig_allusers[MAX_PATH];
    DWORD orig_au_len = GetEnvironmentVariableW(L"ALLUSERSPROFILE", orig_allusers, MAX_PATH);

    WCHAR sandbox[MAX_PATH], q_root[MAX_PATH], a_root[MAX_PATH];
    WCHAR q_r1[MAX_PATH], q_r2[MAX_PATH], q_r3[MAX_PATH], q_r4[MAX_PATH];
    WCHAR p_tmp[MAX_PATH];
    WCHAR base_leaf[64];
    swprintf(base_leaf, 64, L"wer110_sb_%lu", (unsigned long)pid);
    join_w(sandbox, MAX_PATH, tmp_root, base_leaf);
    join_w(q_root,  MAX_PATH, sandbox,  L"Microsoft\\Windows\\WER\\ReportQueue");
    join_w(a_root,  MAX_PATH, sandbox,  L"Microsoft\\Windows\\WER\\ReportArchive");
    join_w(q_r1,    MAX_PATH, q_root,   L"AppCrash_r1_1_2_3");
    join_w(q_r2,    MAX_PATH, q_root,   L"AppCrash_r2_1_2_3");
    join_w(q_r3,    MAX_PATH, q_root,   L"AppCrash_r3_1_2_3");
    join_w(q_r4,    MAX_PATH, q_root,   L"AppCrash_r4_1_2_3");

    CHECK(ensure_dir_chain(q_r1));
    CHECK(ensure_dir_chain(q_r2));
    CHECK(ensure_dir_chain(q_r3));
    CHECK(ensure_dir_chain(q_r4));

    // Report 1: Response.Str only + note1.txt (used for DisableArchive=1 then ConfigureArchive=1).
    join_w(p_tmp, MAX_PATH, q_r1, L"note1.txt");
    CHECK(write_raw_file(p_tmp, "att-one", 7));
    join_w(p_tmp, MAX_PATH, q_r1, L"Report.wer");
    CHECK(write_utf16le_bom_ascii(
        p_tmp,
        "Version=1\r\n"
        "EventType=APPCRASH\r\n"
        "ReportType=2\r\n"
        "AppName=r1.exe\r\n"
        "Response.Str=https://example.invalid/str-only\r\n"
        "File[0].Path=note1.txt\r\n"
        "File[0].Type=5\r\n"
        "File[0].Flags=0\r\n"));

    // Report 2: Response.Str + Response.AutoLaunch + note2a.txt + note2b.txt (ConfigureArchive=2).
    join_w(p_tmp, MAX_PATH, q_r2, L"note2a.txt");
    CHECK(write_raw_file(p_tmp, "att-two-a", 9));
    join_w(p_tmp, MAX_PATH, q_r2, L"note2b.txt");
    CHECK(write_raw_file(p_tmp, "att-two-b", 9));
    join_w(p_tmp, MAX_PATH, q_r2, L"Report.wer");
    CHECK(write_utf16le_bom_ascii(
        p_tmp,
        "Version=1\r\n"
        "EventType=APPCRASH\r\n"
        "ReportType=2\r\n"
        "AppName=r2.exe\r\n"
        "Response.Str=https://example.invalid/str-fallback\r\n"
        "Response.AutoLaunch=https://example.invalid/auto-primary\r\n"
        "File[0].Path=note2a.txt\r\n"
        "File[0].Type=5\r\n"
        "File[0].Flags=0\r\n"
        "File[1].Path=note2b.txt\r\n"
        "File[1].Type=5\r\n"
        "File[1].Flags=0\r\n"));

    // Report 3: ReportFlags=256 (WER_REPORT_FLAG_NO_ARCHIVE).
    join_w(p_tmp, MAX_PATH, q_r3, L"Report.wer");
    CHECK(write_utf16le_bom_ascii(
        p_tmp,
        "Version=1\r\n"
        "EventType=APPCRASH\r\n"
        "ReportType=2\r\n"
        "ReportFlags=256\r\n"
        "AppName=r3.exe\r\n"));

    // Report 4: Attachment path traversal attempt (`Flags=0x08100000` with `..\escape.txt`).
    WCHAR escape_file[MAX_PATH];
    join_w(escape_file, MAX_PATH, q_root, L"escape.txt");
    CHECK(write_raw_file(escape_file, "outside", 7));
    {
        char trav_ascii[1024];
        char q_r4_ascii[MAX_PATH];
        size_t i = 0;
        for (; q_r4[i] != L'\0' && i + 1 < sizeof(q_r4_ascii); i++) {
            q_r4_ascii[i] = (char)(q_r4[i] & 0x7Fu);
        }
        q_r4_ascii[i] = '\0';
        snprintf(trav_ascii, sizeof(trav_ascii),
                 "Version=1\r\nEventType=APPCRASH\r\nReportType=2\r\n"
                 "File[0].Path=%s\\..\\escape.txt\r\nFile[0].Type=5\r\n"
                 "File[0].Flags=135266304\r\n",
                 q_r4_ascii);
        join_w(p_tmp, MAX_PATH, q_r4, L"Report.wer");
        CHECK(write_utf16le_bom_ascii(p_tmp, trav_ascii));
    }

    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", sandbox));

    HANDLE hq = NULL;
    CHECK(p_WerpOpenMachineQueue(&hq) == HR_OK && hq != NULL);

    // Load r1 and r2 to verify Response.Str fallback, Response.AutoLaunch precedence,
    // and stable borrowed pointer ownership across repeated calls.
    {
        HANDLE hr1 = NULL, hr2 = NULL;
        LPCWSTR u1 = NULL, u2 = NULL, u2_again = NULL;
        CHECK(p_WerpLoadReport(hq, q_r1, &hr1, 0, FALSE) == HR_OK && hr1 != NULL);
        CHECK(p_WerpGetResponseUrl(hr1, &u1) == HR_OK && u1 != NULL);
        CHECK(wcscmp(u1, L"https://example.invalid/str-only") == 0);
        CHECK(p_WerReportCloseHandle(hr1) == HR_OK);

        CHECK(p_WerpLoadReport(hq, q_r2, &hr2, 0, FALSE) == HR_OK && hr2 != NULL);
        CHECK(p_WerpGetResponseUrl(hr2, &u2) == HR_OK && u2 != NULL);
        CHECK(p_WerpGetResponseUrl(hr2, &u2_again) == HR_OK && u2_again == u2);
        CHECK(wcscmp(u2, L"https://example.invalid/auto-primary") == 0);
        CHECK(p_WerReportCloseHandle(hr2) == HR_OK);
    }

    // WerpArchiveReport error checks + output ownership & aliasing validation.
    {
        BOOL archived = TRUE;
        HANDLE aws = NULL;
        CHECK(p_WerpArchiveReport(NULL, q_r1, FALSE, &aws, &archived) == HR_FAIL);
        CHECK(archived == FALSE && aws == NULL);
        archived = TRUE;
        CHECK(p_WerpArchiveReport(INVALID_HANDLE_VALUE, q_r1, FALSE, &aws, &archived) == HR_FAIL);
        CHECK(archived == FALSE && aws == NULL);
        archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, NULL, FALSE, &aws, &archived) == HR_FAIL);
        CHECK(archived == FALSE && aws == NULL);
        archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, L"", FALSE, &aws, &archived) == HR_INVALIDARG);
        CHECK(archived == FALSE && aws == NULL);
        archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, L"AppCrash_missing_0_0_0", FALSE, &aws, &archived) < 0);
        CHECK(archived == FALSE && aws == NULL);

        // Foreign non-NULL *phArchiveKey rejected upfront without mutating queue or creating archive.
        HANDLE foreign_ws = (HANDLE)(uintptr_t)0xDEADBEEFu;
        archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, q_r1, FALSE, &foreign_ws, &archived) == HR_INVALIDARG);
        CHECK(archived == FALSE && foreign_ws == (HANDLE)(uintptr_t)0xDEADBEEFu);
        CHECK(GetFileAttributesW(q_r1) != INVALID_FILE_ATTRIBUTES);
        CHECK(count_dir_entries(a_root) == 0);

        // Overlapping phArchiveKey and pbArchived rejected upfront.
        BYTE overlap[16];
        memset(overlap, 0, sizeof(overlap));
        CHECK(p_WerpArchiveReport(hq, q_r1, FALSE,
                                  (HANDLE *)(void *)overlap,
                                  (BOOL *)(void *)(overlap + 4)) == HR_INVALIDARG);
        CHECK(GetFileAttributesW(q_r1) != INVALID_FILE_ATTRIBUTES);
        CHECK(count_dir_entries(a_root) == 0);
    }

    // Path safety: attachment traversal rejected under ConfigureArchive=2 with full rollback.
    {
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kSetRoot, L"ConfigureArchive", 2u));
        HANDLE aws = NULL;
        BOOL archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, q_r4, FALSE, &aws, &archived) == HR_INVALIDARG);
        CHECK(archived == FALSE && aws == NULL);
        join_w(p_tmp, MAX_PATH, q_r4, L"Report.wer");
        CHECK(GetFileAttributesW(p_tmp) != INVALID_FILE_ATTRIBUTES);
        CHECK(count_dir_entries(a_root) == 0);
        CHECK(p_WerpDeleteReport(hq, q_r4) == HR_OK);
        (void)DeleteFileW(escape_file);
    }

    // DisableArchive = 1 -> S_OK, pbArchived == FALSE, empty WER_STRING, report stays in queue.
    {
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kPolRoot, L"DisableArchive", 1u));
        HANDLE aws = NULL;
        BOOL archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, q_r1, FALSE, &aws, &archived) == HR_OK);
        CHECK(archived == FALSE && aws != NULL);
        LPCWSTR s = p_WerpGetWerStringData(aws);
        CHECK(s != NULL && wcscmp(s, L"") == 0);
        p_WerpDestroyWerString(&aws);
        CHECK(GetFileAttributesW(q_r1) != INVALID_FILE_ATTRIBUTES);
        del_reg_value(HKEY_LOCAL_MACHINE, kPolRoot, L"DisableArchive");
    }

    // ReportFlags=256 (NO_ARCHIVE) -> S_OK, pbArchived == FALSE, report stays in queue.
    {
        HANDLE aws = NULL;
        BOOL archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, q_r3, FALSE, &aws, &archived) == HR_OK);
        CHECK(archived == FALSE && aws != NULL);
        LPCWSTR s = p_WerpGetWerStringData(aws);
        CHECK(s != NULL && wcscmp(s, L"") == 0);
        p_WerpDestroyWerString(&aws);
        CHECK(GetFileAttributesW(q_r3) != INVALID_FILE_ATTRIBUTES);
        CHECK(p_WerpDeleteReport(hq, q_r3) == HR_OK);
    }

    // ConfigureArchive = 1 -> copies Report.wer ONLY, deletes queue entry; test unaligned outputs.
    HANDLE reused_aws = NULL;
    {
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kSetRoot, L"ConfigureArchive", 1u));
        BYTE ws_raw[sizeof(HANDLE) + 2];
        BYTE b_raw[sizeof(BOOL) + 2];
        memset(ws_raw, 0x33, sizeof(ws_raw));
        memset(b_raw, 0x44, sizeof(b_raw));
        HANDLE zero_h = NULL;
        memcpy(ws_raw + 1, &zero_h, sizeof(zero_h));

        CHECK(p_WerpArchiveReport(hq, q_r1, FALSE,
                                  (HANDLE *)(void *)(ws_raw + 1),
                                  (BOOL *)(void *)(b_raw + 1)) == HR_OK);
        CHECK(ws_raw[0] == 0x33 && ws_raw[1 + sizeof(HANDLE)] == 0x33);
        CHECK(b_raw[0] == 0x44 && b_raw[1 + sizeof(BOOL)] == 0x44);

        BOOL archived = FALSE;
        memcpy(&reused_aws, ws_raw + 1, sizeof(reused_aws));
        memcpy(&archived, b_raw + 1, sizeof(archived));
        CHECK(archived == TRUE && reused_aws != NULL);
        LPCWSTR adir = p_WerpGetWerStringData(reused_aws);
        CHECK(adir != NULL && wcsstr(adir, L"ReportArchive") != NULL);

        // Source removed from queue; archive has Report.wer but NOT note1.txt.
        CHECK(GetFileAttributesW(q_r1) == INVALID_FILE_ATTRIBUTES);
        join_w(p_tmp, MAX_PATH, adir, L"Report.wer");
        CHECK(GetFileAttributesW(p_tmp) != INVALID_FILE_ATTRIBUTES);
        join_w(p_tmp, MAX_PATH, adir, L"note1.txt");
        CHECK(GetFileAttributesW(p_tmp) == INVALID_FILE_ATTRIBUTES);
    }

    // Rollback & no queue loss on partial failures (locked attachment + undeclared file),
    // while preserving caller-owned reused_aws across failures, then reusing it on success.
    {
        CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, kSetRoot, L"ConfigureArchive", 2u));

        WCHAR prev_arch[MAX_PATH];
        LPCWSTR prev_ptr = p_WerpGetWerStringData(reused_aws);
        CHECK(prev_ptr != NULL && wcslen(prev_ptr) < MAX_PATH);
        wcscpy(prev_arch, prev_ptr);
        HANDLE saved_handle = reused_aws;

        // Hold note2b.txt open without FILE_SHARE_DELETE -> must fail with zero loss of queue files.
        WCHAR n2a[MAX_PATH], n2b[MAX_PATH], w2[MAX_PATH];
        join_w(n2a, MAX_PATH, q_r2, L"note2a.txt");
        join_w(n2b, MAX_PATH, q_r2, L"note2b.txt");
        join_w(w2,  MAX_PATH, q_r2, L"Report.wer");

        HANDLE lock_h = CreateFileW(n2b, GENERIC_READ, FILE_SHARE_READ, NULL,
                                    OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(lock_h != INVALID_HANDLE_VALUE);

        BOOL archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, q_r2, FALSE, &reused_aws, &archived) < 0);
        CHECK(archived == FALSE);
        CHECK(reused_aws == saved_handle);
        CHECK(wcscmp(p_WerpGetWerStringData(reused_aws), prev_arch) == 0);
        CHECK(GetFileAttributesW(w2)  != INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(n2a) != INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(n2b) != INVALID_FILE_ATTRIBUTES);
        CHECK(count_dir_entries(a_root) == 1);
        CHECK(CloseHandle(lock_h));

        // Undeclared extra file in queue dir -> rejected with zero queue loss.
        WCHAR extra[MAX_PATH];
        join_w(extra, MAX_PATH, q_r2, L"extra.bin");
        CHECK(write_raw_file(extra, "extra", 5));
        archived = TRUE;
        CHECK(p_WerpArchiveReport(hq, q_r2, FALSE, &reused_aws, &archived) == HR_INVALIDARG);
        CHECK(archived == FALSE);
        CHECK(reused_aws == saved_handle);
        CHECK(wcscmp(p_WerpGetWerStringData(reused_aws), prev_arch) == 0);
        CHECK(GetFileAttributesW(w2)    != INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(n2a)   != INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(n2b)   != INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(extra) != INVALID_FILE_ATTRIBUTES);
        CHECK(count_dir_entries(a_root) == 1);
        CHECK(DeleteFileW(extra));

        // Now ConfigureArchive = 2 succeeds and reuses the existing WER_STRING_HANDLE.
        archived = FALSE;
        CHECK(p_WerpArchiveReport(hq, q_r2, FALSE, &reused_aws, &archived) == HR_OK);
        CHECK(archived == TRUE && reused_aws == saved_handle);
        LPCWSTR adir = p_WerpGetWerStringData(reused_aws);
        CHECK(adir != NULL && wcsstr(adir, L"ReportArchive") != NULL);
        CHECK(wcscmp(adir, prev_arch) != 0);

        CHECK(GetFileAttributesW(q_r2) == INVALID_FILE_ATTRIBUTES);
        CHECK(count_dir_entries(q_root) == 0);
        join_w(p_tmp, MAX_PATH, adir, L"Report.wer");
        CHECK(GetFileAttributesW(p_tmp) != INVALID_FILE_ATTRIBUTES);
        join_w(p_tmp, MAX_PATH, adir, L"note2a.txt");
        CHECK(GetFileAttributesW(p_tmp) != INVALID_FILE_ATTRIBUTES);
        join_w(p_tmp, MAX_PATH, adir, L"note2b.txt");
        CHECK(GetFileAttributesW(p_tmp) != INVALID_FILE_ATTRIBUTES);
        p_WerpDestroyWerString(&reused_aws);
        CHECK(reused_aws == NULL);
    }

    // Enumerate archived reports via WerpOpenMachineArchive and delete both.
    {
        HANDLE ha = NULL;
        CHECK(p_WerpOpenMachineArchive(&ha) == HR_OK && ha != NULL);
        CHECK(p_WerpEnumerateStoreStart(ha) == HR_OK);
        HANDLE ews = NULL;
        int count = 0;
        while (p_WerpEnumerateStoreNext(ha, &ews) == HR_OK) {
            LPCWSTR ek = p_WerpGetWerStringData(ews);
            CHECK(ek != NULL);
            CHECK(p_WerpDeleteReport(ha, ek) == HR_OK);
            count++;
        }
        CHECK(count == 2);
        p_WerpDestroyWerString(&ews);
        p_WerpCloseStore(ha);
    }

    // -------------------------------------------------------------------------
    // 4. 0x4000-stride Guard Pages (PAGE_NOACCESS + PAGE_READONLY + straddle)
    // -------------------------------------------------------------------------
    {
        BYTE *region = (BYTE *)VirtualAlloc(
            NULL, PAGE_STRIDE * 3u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(region != NULL);
        BYTE *rw_page = region;
        BYTE *guard   = region + PAGE_STRIDE;
        BYTE *ro_page = region + PAGE_STRIDE * 2u;

        DWORD old_prot = 0;
        CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

        // Straddling output pointers (half in rw_page, half in guard) + PAGE_NOACCESS + PAGE_READONLY.
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, (DWORD *)(void *)(guard - 2))
              == HR_INVALIDARG);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, (DWORD *)(void *)guard)
              == HR_INVALIDARG);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, (DWORD *)(void *)ro_page)
              == HR_INVALIDARG);

        CHECK(p_WerpIsDisabled(NULL, (BOOL *)(void *)(guard - 2)) == HR_INVALIDARG);
        CHECK(p_WerpIsDisabled(h,    (BOOL *)(void *)guard)       == HR_INVALIDARG);
        CHECK(p_WerpIsDisabled(h,    (BOOL *)(void *)ro_page)     == HR_INVALIDARG);

        CHECK(p_WerpGetResponseUrl(h, (LPCWSTR *)(void *)(guard - 4)) == HR_INVALIDARG);
        CHECK(p_WerpGetResponseUrl(h, (LPCWSTR *)(void *)guard)       == HR_INVALIDARG);
        CHECK(p_WerpGetResponseUrl(h, (LPCWSTR *)(void *)ro_page)     == HR_INVALIDARG);

        BOOL ok_b = FALSE;
        CHECK(p_WerpArchiveReport(hq, L"AppCrash_x_1_2_3", FALSE,
                                  (HANDLE *)(void *)(guard - 4), &ok_b) == HR_INVALIDARG);
        CHECK(p_WerpArchiveReport(hq, L"AppCrash_x_1_2_3", FALSE,
                                  (HANDLE *)(void *)ro_page, &ok_b) == HR_INVALIDARG);
        CHECK(p_WerpArchiveReport(hq, L"AppCrash_x_1_2_3", FALSE,
                                  NULL, (BOOL *)(void *)(guard - 2)) == HR_INVALIDARG);
        CHECK(p_WerpArchiveReport(hq, L"AppCrash_x_1_2_3", FALSE,
                                  NULL, (BOOL *)(void *)ro_page) == HR_INVALIDARG);

        // Unterminated UTF-16 strings right before guard page must fail safely with E_INVALIDARG.
        WCHAR *unterm = (WCHAR *)(void *)(guard - 4);
        unterm[0] = L'A';
        unterm[1] = L'B';
        CHECK(p_WerpArchiveReport(hq, unterm, FALSE, NULL, &ok_b) == HR_INVALIDARG);
        CHECK(p_WerpArchiveReport(hq, (LPCWSTR)(const void *)guard, FALSE, NULL, &ok_b)
              == HR_INVALIDARG);

        // Touch rw_page to keep compiler happy.
        rw_page[0] = 0x11;
        CHECK(VirtualFree(region, 0, MEM_RELEASE));
    }

    // -------------------------------------------------------------------------
    // 5. Submit with denied consent & closed-handle rejection
    // -------------------------------------------------------------------------
    {
        DWORD sub_res = 0;
        BOOL b = FALSE;
        DWORD c = 0;
        LPCWSTR url = NULL;
        CHECK(p_WerReportSubmit(h, WER_CONSENT_DENIED, 0, &sub_res) == HR_OK);
        CHECK(p_WerpIsDisabled(h, &b) == HR_OK && b == TRUE);

        CHECK(p_WerReportCloseHandle(h) == HR_OK);
        CHECK(p_WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &c) == HR_INVALIDARG);
        CHECK(p_WerpIsDisabled(h, &b) == HR_FAIL);
        CHECK(p_WerpGetResponseUrl(h, &url) == HR_INVALIDARG);
    }

    p_WerpCloseStore(hq);

    // Clean up sandbox directories, restore environment, and tear down isolated hives.
    {
        const WCHAR *rels[] = {
            L"Microsoft\\Windows\\WER\\ReportArchive",
            L"Microsoft\\Windows\\WER\\ReportQueue",
            L"Microsoft\\Windows\\WER",
            L"Microsoft\\Windows",
            L"Microsoft",
        };
        for (size_t i = 0; i < sizeof(rels) / sizeof(rels[0]); i++) {
            join_w(p_tmp, MAX_PATH, sandbox, rels[i]);
            (void)RemoveDirectoryW(p_tmp);
        }
        (void)RemoveDirectoryW(sandbox);
    }

    if (orig_au_len > 0 && orig_au_len < MAX_PATH) {
        (void)SetEnvironmentVariableW(L"ALLUSERSPROFILE", orig_allusers);
    } else {
        (void)SetEnvironmentVariableW(L"ALLUSERSPROFILE", NULL);
    }

    CHECK(g_RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL) == ERROR_SUCCESS);
    CHECK(g_RegOverridePredefKey(HKEY_CURRENT_USER, NULL) == ERROR_SUCCESS);
    CHECK(g_RegDeleteTreeW(HKEY_USERS, hklm_hive_name) == ERROR_SUCCESS);
    CHECK(g_RegDeleteTreeW(HKEY_USERS, hkcu_hive_name) == ERROR_SUCCESS);

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(wer));
    puts("PASS zero_wer110");
    return 0;
}
