// Bounded guest-only Win64 positive fixture for wer.dll sysprep purge exports:
//   DWORD WerSysprepCleanup(void)
//   DWORD WerSysprepGeneralize(void)
//
// Verified against retail x64 Win10 (10.0.10240) and Win11 (10.0.26100)
// wer.dll / Wer.pdb:
//   - WerSysprepCleanup (ord #1; Win10 RVA 0x5590, Win11 RVA 0x4bb90):
//       clears machine ReportQueue and ReportArchive without creating
//       SysprepLock or mutating registry state; returns ERROR_SUCCESS.
//   - WerSysprepGeneralize (ord #2; Win10 RVA 0x52a0, Win11 RVA 0x4bc40):
//       creates volatile HKLM\...\Windows Error Reporting\SysprepLock, clears
//       machine ReportQueue and ReportArchive, deletes HKLM\SOFTWARE\Microsoft\
//       SQMClient\MachineID and HKLM\...\WER\Consent\NewUserDefaultConsent when
//       parent keys exist, and returns ERROR_SUCCESS.
//   - WerSysprepSpecialize (ord #3; Win10 RVA 0x5560):
//       deletes SysprepLock and restores WER / ReportHang availability.
//
// Strictly guest-local: isolates HKLM/HKCU via RegOverridePredefKey onto
// private HKEY_USERS subtrees (as in zero_config394.c) and isolates
// ALLUSERSPROFILE under GetTempPathW. Uses faultrep!ReportHang and
// wer!WerpArchiveReport as producers, checks observable machine queue/archive
// cleanup, survival of unrelated/unowned files and caller-created reports,
// SysprepLock/Specialize lifecycle, and no deletion of arbitrary directories.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, name, type) do { \
    g.name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(g.name != NULL); \
} while (0)

#define NT_STATUS_SUCCESS      ((LONG)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL ((LONG)0xC0000001L)
#define HR_OK                  ((HRESULT)0x00000000L)
#define HR_NO_MORE_FILES       ((HRESULT)0x80070012L)
#define WER_REP_APP_CRASH      2u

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

typedef DWORD   (WINAPI *fn_WerSysprepCleanup)(void);
typedef DWORD   (WINAPI *fn_WerSysprepGeneralize)(void);
typedef DWORD   (WINAPI *fn_WerSysprepSpecialize)(void);
typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpIsDisabled)(HANDLE, BOOL *);
typedef HRESULT (WINAPI *fn_WerpOpenMachineQueue)(HANDLE *);
typedef HRESULT (WINAPI *fn_WerpOpenMachineArchive)(HANDLE *);
typedef void    (WINAPI *fn_WerpCloseStore)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpEnumerateStoreStart)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpEnumerateStoreNext)(HANDLE, HANDLE *);
typedef HRESULT (WINAPI *fn_WerpArchiveReport)(HANDLE, LPCWSTR, BOOL, HANDLE *, BOOL *);
typedef LPCWSTR (WINAPI *fn_WerpGetWerStringData)(HANDLE);
typedef void    (WINAPI *fn_WerpDestroyWerString)(HANDLE *);
typedef LONG    (WINAPI *fn_ReportHang)(HWND, DWORD);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LONG    (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);

static struct {
    fn_WerSysprepCleanup       WerSysprepCleanup;
    fn_WerSysprepGeneralize    WerSysprepGeneralize;
    fn_WerSysprepSpecialize    WerSysprepSpecialize;
    fn_WerReportCreate         WerReportCreate;
    fn_WerReportCloseHandle    WerReportCloseHandle;
    fn_WerpIsDisabled          WerpIsDisabled;
    fn_WerpOpenMachineQueue    WerpOpenMachineQueue;
    fn_WerpOpenMachineArchive  WerpOpenMachineArchive;
    fn_WerpCloseStore          WerpCloseStore;
    fn_WerpEnumerateStoreStart WerpEnumerateStoreStart;
    fn_WerpEnumerateStoreNext  WerpEnumerateStoreNext;
    fn_WerpArchiveReport       WerpArchiveReport;
    fn_WerpGetWerStringData    WerpGetWerStringData;
    fn_WerpDestroyWerString    WerpDestroyWerString;
    fn_ReportHang              ReportHang;
    fn_CreateWindowExW         CreateWindowExW;
    fn_DestroyWindow           DestroyWindow;
    fn_RegCreateKeyExW         RegCreateKeyExW;
    fn_RegOpenKeyExW           RegOpenKeyExW;
    fn_RegQueryValueExW        RegQueryValueExW;
    fn_RegSetValueExW          RegSetValueExW;
    fn_RegDeleteTreeW          RegDeleteTreeW;
    fn_RegOverridePredefKey    RegOverridePredefKey;
    fn_RegCloseKey             RegCloseKey;
} g;

static const WCHAR kWerRoot[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting";
static const WCHAR kWerConsent[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting\\Consent";
static const WCHAR kWerSysprepLock[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock";
static const WCHAR kSqmClient[] =
    L"SOFTWARE\\Microsoft\\SQMClient";

typedef struct {
    WCHAR sandbox[MAX_PATH];
    WCHAR mach_root[MAX_PATH];
    WCHAR arb_mount[MAX_PATH];
    WCHAR arb_nested[MAX_PATH];
    WCHAR sib_dir[MAX_PATH];
    WCHAR missing_mount[MAX_PATH];
    WCHAR wer_dir[MAX_PATH];
    WCHAR q_dir[MAX_PATH];
    WCHAR a_dir[MAX_PATH];
    WCHAR q_unowned_dir[MAX_PATH];
    WCHAR a_unowned_dir[MAX_PATH];
    WCHAR q_unowned_rep[MAX_PATH];
    WCHAR a_unowned_rep[MAX_PATH];
    WCHAR f_root_keep[MAX_PATH];
    WCHAR f_wer_keep[MAX_PATH];
    WCHAR f_q_keep[MAX_PATH];
    WCHAR f_a_keep[MAX_PATH];
    WCHAR f_qu_keep[MAX_PATH];
    WCHAR f_au_keep[MAX_PATH];
    WCHAR f_qu_wer[MAX_PATH];
    WCHAR f_au_wer[MAX_PATH];
    WCHAR f_sib_keep[MAX_PATH];
    WCHAR f_arb_keep[MAX_PATH];
    WCHAR f_arb_nested_keep[MAX_PATH];
} SandboxPaths;

static int join_w(WCHAR *dst, size_t cap, LPCWSTR a, LPCWSTR b) {
    size_t la = wcslen(a), lb = wcslen(b);
    while (la > 0 && (a[la - 1] == L'\\' || a[la - 1] == L'/')) {
        la--;
    }
    if (la + 1 + lb + 1 > cap) {
        return 0;
    }
    wmemcpy(dst, a, la);
    dst[la] = L'\\';
    wmemcpy(dst + la + 1, b, lb + 1);
    return 1;
}

static int ensure_dir_chain(LPCWSTR path) {
    WCHAR cur[MAX_PATH];
    size_t n = wcslen(path);
    if (n == 0 || n >= MAX_PATH) {
        return 0;
    }
    wmemcpy(cur, path, n + 1);
    for (size_t i = 0; i < n; i++) {
        if ((cur[i] == L'\\' || cur[i] == L'/') && i > 0) {
            if (i == 2 && cur[1] == L':') {
                continue;
            }
            WCHAR saved = cur[i];
            cur[i] = L'\0';
            (void)CreateDirectoryW(cur, NULL);
            cur[i] = saved;
        }
    }
    return (CreateDirectoryW(cur, NULL) || GetLastError() == ERROR_ALREADY_EXISTS) ? 1 : 0;
}

static int write_ascii(LPCWSTR path, const char *text) {
    HANDLE fh = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD len = (DWORD)strlen(text), written = 0;
    BOOL ok = WriteFile(fh, text, len, &written, NULL) && written == len;
    if (!CloseHandle(fh)) {
        ok = FALSE;
    }
    return ok ? 1 : 0;
}

static int write_utf16le_bom(LPCWSTR path, LPCWSTR text) {
    HANDLE fh = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) {
        return 0;
    }
    uint16_t bom = 0xFEFFu;
    DWORD written = 0, bytes = (DWORD)(wcslen(text) * sizeof(WCHAR));
    BOOL ok = WriteFile(fh, &bom, 2, &written, NULL) && written == 2
              && WriteFile(fh, text, bytes, &written, NULL) && written == bytes;
    if (!CloseHandle(fh)) {
        ok = FALSE;
    }
    return ok ? 1 : 0;
}

static int is_file_w(LPCWSTR p) {
    DWORD a = GetFileAttributesW(p);
    return a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

static int is_dir_w(LPCWSTR p) {
    DWORD a = GetFileAttributesW(p);
    return a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY) != 0;
}

static int path_absent_w(LPCWSTR p) {
    return GetFileAttributesW(p) == INVALID_FILE_ATTRIBUTES;
}

static LONG reg_key_status(HKEY root, LPCWSTR subkey) {
    HKEY h = NULL;
    LONG rc = g.RegOpenKeyExW(root, subkey, 0, KEY_READ, &h);
    if (rc == ERROR_SUCCESS) {
        (void)g.RegCloseKey(h);
    }
    return rc;
}

static LONG reg_value_status(HKEY root, LPCWSTR subkey, LPCWSTR value) {
    HKEY h = NULL;
    LONG rc = g.RegOpenKeyExW(root, subkey, 0, KEY_READ, &h);
    if (rc != ERROR_SUCCESS) {
        return rc;
    }
    DWORD ty = 0, len = 0;
    rc = g.RegQueryValueExW(h, value, NULL, &ty, NULL, &len);
    (void)g.RegCloseKey(h);
    return rc;
}

static int reg_set_raw(
    HKEY root, LPCWSTR subkey, LPCWSTR value, DWORD ty, const void *data, DWORD len
) {
    HKEY h = NULL;
    DWORD disp = 0;
    if (g.RegCreateKeyExW(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = g.RegSetValueExW(h, value, 0, ty, (const BYTE *)data, len);
    (void)g.RegCloseKey(h);
    return rc == ERROR_SUCCESS;
}

static int reg_set_dword(HKEY root, LPCWSTR subkey, LPCWSTR value, DWORD val) {
    return reg_set_raw(root, subkey, value, REG_DWORD, &val, (DWORD)sizeof(val));
}

static int reg_set_sz(HKEY root, LPCWSTR subkey, LPCWSTR value, LPCWSTR text) {
    return reg_set_raw(
        root, subkey, value, REG_SZ, text, (DWORD)((wcslen(text) + 1) * sizeof(WCHAR)));
}

static int reg_query_dword(HKEY root, LPCWSTR subkey, LPCWSTR value, DWORD *out_val) {
    HKEY h = NULL;
    if (g.RegOpenKeyExW(root, subkey, 0, KEY_READ, &h) != ERROR_SUCCESS) {
        return 0;
    }
    DWORD ty = 0, len = 4;
    BYTE raw[4];
    LONG rc = g.RegQueryValueExW(h, value, NULL, &ty, raw, &len);
    (void)g.RegCloseKey(h);
    if (rc != ERROR_SUCCESS || ty != REG_DWORD || len != 4u) {
        return 0;
    }
    memcpy(out_val, raw, sizeof(*out_val));
    return 1;
}

static int scan_store_counts(
    HANDLE h_store, WCHAR *last_hang, size_t cap, int *out_hang, int *out_unowned
) {
    if (g.WerpEnumerateStoreStart(h_store) != HR_OK) {
        return 0;
    }
    HANDLE h_key = NULL;
    int n_hang = 0, n_unowned = 0;
    if (last_hang != NULL && cap > 0) {
        last_hang[0] = L'\0';
    }
    for (;;) {
        HRESULT hr = g.WerpEnumerateStoreNext(h_store, &h_key);
        if (hr == HR_NO_MORE_FILES) {
            break;
        }
        if (hr != HR_OK || h_key == NULL) {
            g.WerpDestroyWerString(&h_key);
            return 0;
        }
        LPCWSTR ks = g.WerpGetWerStringData(h_key);
        if (ks == NULL) {
            g.WerpDestroyWerString(&h_key);
            return 0;
        }
        if (wcsstr(ks, L"\\AppHang_") != NULL) {
            n_hang++;
            if (last_hang != NULL && wcslen(ks) + 1 <= cap) {
                wcscpy(last_hang, ks);
            }
        } else if (wcsstr(ks, L"\\AppCrash_unowned.exe_") != NULL) {
            n_unowned++;
        }
    }
    g.WerpDestroyWerString(&h_key);
    *out_hang = n_hang;
    *out_unowned = n_unowned;
    return 1;
}

static int check_survivors(const SandboxPaths *p) {
    CHECK(is_dir_w(p->q_dir) && is_dir_w(p->a_dir));
    CHECK(is_file_w(p->f_root_keep) && is_file_w(p->f_wer_keep));
    CHECK(is_file_w(p->f_q_keep) && is_file_w(p->f_a_keep));
    CHECK(is_file_w(p->f_qu_keep) && is_file_w(p->f_au_keep));
    CHECK(is_file_w(p->f_qu_wer) && is_file_w(p->f_au_wer));
    CHECK(is_file_w(p->f_sib_keep));
    CHECK(is_file_w(p->f_arb_keep) && is_file_w(p->f_arb_nested_keep));
    return 0;
}

static int check_stores_purged(void) {
    HANDLE hq = NULL, ha = NULL;
    int nh = -1, nu = -1;
    CHECK(g.WerpOpenMachineQueue(&hq) == HR_OK && hq != NULL);
    CHECK(g.WerpOpenMachineArchive(&ha) == HR_OK && ha != NULL);
    CHECK(scan_store_counts(hq, NULL, 0, &nh, &nu) && nh == 0 && nu == 1);
    CHECK(scan_store_counts(ha, NULL, 0, &nh, &nu) && nh == 0 && nu == 1);
    g.WerpCloseStore(ha);
    g.WerpCloseStore(hq);
    return 0;
}

static int produce_queue_and_archive(
    HWND hwnd, DWORD flags_arch, DWORD flags_queue, WCHAR *out_q_dir, WCHAR *out_a_dir
) {
    HANDLE hq = NULL, ha = NULL, h_arch_key = NULL;
    WCHAR tmp_q[MAX_PATH], seen_a[MAX_PATH];
    int nh = 0, nu = 0;
    BOOL archived = FALSE;

    CHECK(g.ReportHang(hwnd, flags_arch) == NT_STATUS_SUCCESS);
    CHECK(g.WerpOpenMachineQueue(&hq) == HR_OK && hq != NULL);
    CHECK(scan_store_counts(hq, tmp_q, MAX_PATH, &nh, &nu)
          && nh == 1 && nu == 1 && tmp_q[0] != L'\0');

    CHECK(g.WerpArchiveReport(hq, tmp_q, FALSE, &h_arch_key, &archived) == HR_OK);
    CHECK(archived == TRUE && h_arch_key != NULL);
    LPCWSTR arch_s = g.WerpGetWerStringData(h_arch_key);
    CHECK(arch_s != NULL && wcslen(arch_s) + 1 <= MAX_PATH);
    wcscpy(out_a_dir, arch_s);
    g.WerpDestroyWerString(&h_arch_key);

    CHECK(g.ReportHang(hwnd, flags_queue) == NT_STATUS_SUCCESS);
    CHECK(scan_store_counts(hq, out_q_dir, MAX_PATH, &nh, &nu)
          && nh == 1 && nu == 1 && out_q_dir[0] != L'\0');

    CHECK(g.WerpOpenMachineArchive(&ha) == HR_OK && ha != NULL);
    CHECK(scan_store_counts(ha, seen_a, MAX_PATH, &nh, &nu)
          && nh == 1 && nu == 1 && wcscmp(seen_a, out_a_dir) == 0);

    CHECK(is_dir_w(out_q_dir) && is_dir_w(out_a_dir));
    g.WerpCloseStore(ha);
    g.WerpCloseStore(hq);
    return 0;
}

static void remove_hang_dirs_under(LPCWSTR store_dir) {
    WCHAR pat[MAX_PATH];
    if (!join_w(pat, MAX_PATH, store_dir, L"AppHang_*")) {
        return;
    }
    WIN32_FIND_DATAW fd;
    HANDLE hf = FindFirstFileW(pat, &fd);
    if (hf == INVALID_HANDLE_VALUE) {
        return;
    }
    do {
        if ((fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) {
            WCHAR sub[MAX_PATH], wer[MAX_PATH];
            if (join_w(sub, MAX_PATH, store_dir, fd.cFileName)
                && join_w(wer, MAX_PATH, sub, L"Report.wer")) {
                (void)DeleteFileW(wer);
                (void)RemoveDirectoryW(sub);
            }
        }
    } while (FindNextFileW(hf, &fd));
    (void)FindClose(hf);
}

static void cleanup_sandbox(const SandboxPaths *p) {
    WCHAR d_ms[MAX_PATH], d_win[MAX_PATH], d_wer[MAX_PATH], d_q[MAX_PATH], d_a[MAX_PATH];
    remove_hang_dirs_under(p->q_dir);
    remove_hang_dirs_under(p->a_dir);

    (void)DeleteFileW(p->f_qu_wer);          (void)RemoveDirectoryW(p->q_unowned_rep);
    (void)DeleteFileW(p->f_au_wer);          (void)RemoveDirectoryW(p->a_unowned_rep);
    (void)DeleteFileW(p->f_qu_keep);         (void)RemoveDirectoryW(p->q_unowned_dir);
    (void)DeleteFileW(p->f_au_keep);         (void)RemoveDirectoryW(p->a_unowned_dir);
    (void)DeleteFileW(p->f_q_keep);          (void)DeleteFileW(p->f_a_keep);
    (void)DeleteFileW(p->f_wer_keep);        (void)DeleteFileW(p->f_root_keep);
    (void)RemoveDirectoryW(p->q_dir);        (void)RemoveDirectoryW(p->a_dir);
    (void)RemoveDirectoryW(p->wer_dir);
    if (join_w(d_ms, MAX_PATH, p->mach_root, L"Microsoft")
        && join_w(d_win, MAX_PATH, d_ms, L"Windows")) {
        (void)RemoveDirectoryW(d_win);
        (void)RemoveDirectoryW(d_ms);
    }
    (void)RemoveDirectoryW(p->mach_root);

    (void)DeleteFileW(p->f_arb_nested_keep); (void)RemoveDirectoryW(p->arb_nested);
    (void)DeleteFileW(p->f_arb_keep);
    if (join_w(d_ms, MAX_PATH, p->arb_mount, L"Microsoft")
        && join_w(d_win, MAX_PATH, d_ms, L"Windows")
        && join_w(d_wer, MAX_PATH, d_win, L"WER")
        && join_w(d_q, MAX_PATH, d_wer, L"ReportQueue")
        && join_w(d_a, MAX_PATH, d_wer, L"ReportArchive")) {
        (void)RemoveDirectoryW(d_q);
        (void)RemoveDirectoryW(d_a);
        (void)RemoveDirectoryW(d_wer);
        (void)RemoveDirectoryW(d_win);
        (void)RemoveDirectoryW(d_ms);
    }
    (void)RemoveDirectoryW(p->arb_mount);
    (void)DeleteFileW(p->f_sib_keep);        (void)RemoveDirectoryW(p->sib_dir);
    (void)RemoveDirectoryW(p->sandbox);
}

static int run_tests(const SandboxPaths *p, HWND hwnd, HANDLE *out_probe) {
    WER_REPORT_INFO_W64 info;
    memset(&info, 0, sizeof(info));
    info.dwSize = (DWORD)sizeof(info);
    wcscpy(info.wzConsentKey, L"GuestPurge399");
    wcscpy(info.wzApplicationName, L"C:\\Apps\\guest_purge399.exe");

    HANDLE h_probe = NULL;
    CHECK(g.WerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, &info, &h_probe) == HR_OK);
    CHECK(h_probe != NULL);
    *out_probe = h_probe;

    BOOL dis = TRUE;
    DWORD got = 0;
    CHECK(g.WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
    CHECK(g.WerpIsDisabled(h_probe, &dis) == HR_OK && dis == FALSE);

    // 1. Arbitrary/missing mount safety: no deletion of arbitrary directories.
    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", p->arb_mount));
    CHECK(g.WerSysprepCleanup() == (DWORD)ERROR_SUCCESS);
    CHECK(is_file_w(p->f_arb_keep) && is_file_w(p->f_arb_nested_keep) && is_file_w(p->f_sib_keep));
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);

    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", p->missing_mount));
    CHECK(g.WerSysprepCleanup() == (DWORD)ERROR_SUCCESS);
    CHECK(path_absent_w(p->missing_mount) && is_file_w(p->f_sib_keep));

    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", p->mach_root));

    // Seed isolated HKLM/HKCU registry values to distinguish Cleanup vs Generalize.
    CHECK(reg_set_sz(HKEY_LOCAL_MACHINE, kSqmClient, L"MachineID",
                     L"{11111111-2222-3333-4444-555555555555}"));
    CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kSqmClient, L"KeepSqmSibling", 0x42u));
    CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerConsent, L"NewUserDefaultConsent", 2u));
    CHECK(reg_set_dword(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", 3u));
    CHECK(reg_set_sz(HKEY_CURRENT_USER, kSqmClient, L"MachineID",
                     L"{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}"));
    CHECK(reg_set_dword(HKEY_CURRENT_USER, kWerConsent, L"NewUserDefaultConsent", 4u));

    // 2. WerSysprepCleanup lifecycle: purges generated queue + archive reports,
    //    preserves unrelated/unowned files & reports, leaves registry untouched.
    WCHAR q_dir_1[MAX_PATH], a_dir_1[MAX_PATH];
    CHECK(produce_queue_and_archive(hwnd, 0x21u, 0x22u, q_dir_1, a_dir_1) == 0);
    CHECK(g.WerSysprepCleanup() == (DWORD)ERROR_SUCCESS);
    CHECK(path_absent_w(q_dir_1) && path_absent_w(a_dir_1));
    CHECK(check_survivors(p) == 0 && check_stores_purged() == 0);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);
    CHECK(g.WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
    CHECK(g.WerpIsDisabled(h_probe, &dis) == HR_OK && dis == FALSE);
    CHECK(reg_value_status(HKEY_LOCAL_MACHINE, kSqmClient, L"MachineID") == ERROR_SUCCESS);
    CHECK(reg_query_dword(HKEY_LOCAL_MACHINE, kWerConsent, L"NewUserDefaultConsent", &got)
          && got == 2u);
    CHECK(reg_query_dword(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got) && got == 3u);
    CHECK(g.WerSysprepCleanup() == (DWORD)ERROR_SUCCESS);
    CHECK(check_survivors(p) == 0);

    // 3. WerSysprepGeneralize lifecycle: purges fresh generated queue + archive
    //    reports, creates SysprepLock (blocking WerpIsDisabled & ReportHang),
    //    clears MachineID & NewUserDefaultConsent while preserving siblings/HKCU.
    WCHAR q_dir_2[MAX_PATH], a_dir_2[MAX_PATH];
    CHECK(produce_queue_and_archive(hwnd, 0x31u, 0x32u, q_dir_2, a_dir_2) == 0);
    CHECK(g.WerSysprepGeneralize() == (DWORD)ERROR_SUCCESS);
    CHECK(path_absent_w(q_dir_2) && path_absent_w(a_dir_2));
    CHECK(check_survivors(p) == 0 && check_stores_purged() == 0);

    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_SUCCESS);
    CHECK(g.WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);
    CHECK(g.WerpIsDisabled(h_probe, &dis) == HR_OK && dis == TRUE);
    CHECK(g.ReportHang(hwnd, 0u) == NT_STATUS_UNSUCCESSFUL);

    CHECK(reg_value_status(HKEY_LOCAL_MACHINE, kSqmClient, L"MachineID") == ERROR_FILE_NOT_FOUND);
    CHECK(reg_query_dword(HKEY_LOCAL_MACHINE, kSqmClient, L"KeepSqmSibling", &got) && got == 0x42u);
    CHECK(reg_value_status(HKEY_LOCAL_MACHINE, kWerConsent, L"NewUserDefaultConsent")
          == ERROR_FILE_NOT_FOUND);
    CHECK(reg_query_dword(HKEY_LOCAL_MACHINE, kWerConsent, L"DefaultConsent", &got) && got == 3u);
    CHECK(reg_value_status(HKEY_CURRENT_USER, kSqmClient, L"MachineID") == ERROR_SUCCESS);
    CHECK(reg_query_dword(HKEY_CURRENT_USER, kWerConsent, L"NewUserDefaultConsent", &got)
          && got == 4u);

    CHECK(g.WerSysprepGeneralize() == (DWORD)ERROR_SUCCESS);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_SUCCESS);
    CHECK(check_survivors(p) == 0);

    // 4. WerSysprepSpecialize removes SysprepLock and restores ReportHang.
    CHECK(g.WerSysprepSpecialize() == (DWORD)ERROR_SUCCESS);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);
    CHECK(g.WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
    CHECK(g.WerpIsDisabled(h_probe, &dis) == HR_OK && dis == FALSE);

    CHECK(g.ReportHang(hwnd, 0x41u) == NT_STATUS_SUCCESS);
    {
        HANDLE hq = NULL;
        WCHAR q_dir_3[MAX_PATH];
        int nh = 0, nu = 0;
        CHECK(g.WerpOpenMachineQueue(&hq) == HR_OK && hq != NULL);
        CHECK(scan_store_counts(hq, q_dir_3, MAX_PATH, &nh, &nu)
              && nh == 1 && nu == 1 && is_dir_w(q_dir_3));
        g.WerpCloseStore(hq);
        CHECK(g.WerSysprepCleanup() == (DWORD)ERROR_SUCCESS);
        CHECK(path_absent_w(q_dir_3) && check_survivors(p) == 0);
    }

    // 5. Generalize on clean HKLM + arbitrary mount creates only SysprepLock
    //    without fabricating SQMClient/Consent or deleting arbitrary files.
    (void)g.RegDeleteTreeW(HKEY_LOCAL_MACHINE, kSqmClient);
    (void)g.RegDeleteTreeW(HKEY_LOCAL_MACHINE, kWerRoot);
    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", p->arb_mount));
    CHECK(g.WerSysprepGeneralize() == (DWORD)ERROR_SUCCESS);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_SUCCESS);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kSqmClient) == ERROR_FILE_NOT_FOUND);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerConsent) == ERROR_FILE_NOT_FOUND);
    CHECK(g.WerpIsDisabled(NULL, &dis) == HR_OK && dis == TRUE);
    CHECK(g.WerSysprepSpecialize() == (DWORD)ERROR_SUCCESS);
    CHECK(reg_key_status(HKEY_LOCAL_MACHINE, kWerSysprepLock) == ERROR_FILE_NOT_FOUND);
    CHECK(g.WerpIsDisabled(NULL, &dis) == HR_OK && dis == FALSE);
    CHECK(check_survivors(p) == 0);

    CHECK(g.WerReportCloseHandle(h_probe) == HR_OK);
    *out_probe = NULL;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    HMODULE fr  = LoadLibraryA("faultrep.dll");
    CHECK(k32 && u32 && adv && wer && fr);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(adv));
    CHECK(is_port_builtin(wer) && is_port_builtin(fr));

    BIND(wer, WerSysprepCleanup,       fn_WerSysprepCleanup);
    BIND(wer, WerSysprepGeneralize,    fn_WerSysprepGeneralize);
    BIND(wer, WerSysprepSpecialize,    fn_WerSysprepSpecialize);
    BIND(wer, WerReportCreate,         fn_WerReportCreate);
    BIND(wer, WerReportCloseHandle,    fn_WerReportCloseHandle);
    BIND(wer, WerpIsDisabled,          fn_WerpIsDisabled);
    BIND(wer, WerpOpenMachineQueue,    fn_WerpOpenMachineQueue);
    BIND(wer, WerpOpenMachineArchive,  fn_WerpOpenMachineArchive);
    BIND(wer, WerpCloseStore,          fn_WerpCloseStore);
    BIND(wer, WerpEnumerateStoreStart, fn_WerpEnumerateStoreStart);
    BIND(wer, WerpEnumerateStoreNext,  fn_WerpEnumerateStoreNext);
    BIND(wer, WerpArchiveReport,       fn_WerpArchiveReport);
    BIND(wer, WerpGetWerStringData,    fn_WerpGetWerStringData);
    BIND(wer, WerpDestroyWerString,    fn_WerpDestroyWerString);
    BIND(fr,  ReportHang,              fn_ReportHang);
    BIND(u32, CreateWindowExW,         fn_CreateWindowExW);
    BIND(u32, DestroyWindow,           fn_DestroyWindow);
    BIND(adv, RegCreateKeyExW,         fn_RegCreateKeyExW);
    BIND(adv, RegOpenKeyExW,           fn_RegOpenKeyExW);
    BIND(adv, RegQueryValueExW,        fn_RegQueryValueExW);
    BIND(adv, RegSetValueExW,          fn_RegSetValueExW);
    BIND(adv, RegDeleteTreeW,          fn_RegDeleteTreeW);
    BIND(adv, RegOverridePredefKey,    fn_RegOverridePredefKey);
    BIND(adv, RegCloseKey,             fn_RegCloseKey);

    // Isolate HKLM and HKCU onto private HKEY_USERS subtrees (same pattern as zero_config394.c).
    WCHAR hklm_hive[64], hkcu_hive[64];
    DWORD pid = GetCurrentProcessId();
    swprintf(hklm_hive, 64, L"WerPurge399GuestHKLM_%lu", (unsigned long)pid);
    swprintf(hkcu_hive, 64, L"WerPurge399GuestHKCU_%lu", (unsigned long)pid);

    HKEY h_lm = NULL, h_cu = NULL;
    DWORD disp_lm = 0, disp_cu = 0;
    CHECK(g.RegCreateKeyExW(HKEY_USERS, hklm_hive, 0, NULL, 0, KEY_ALL_ACCESS,
                            NULL, &h_lm, &disp_lm) == ERROR_SUCCESS && disp_lm == REG_CREATED_NEW_KEY);
    CHECK(g.RegCreateKeyExW(HKEY_USERS, hkcu_hive, 0, NULL, 0, KEY_ALL_ACCESS,
                            NULL, &h_cu, &disp_cu) == ERROR_SUCCESS && disp_cu == REG_CREATED_NEW_KEY);
    CHECK(g.RegOverridePredefKey(HKEY_LOCAL_MACHINE, h_lm) == ERROR_SUCCESS);
    CHECK(g.RegOverridePredefKey(HKEY_CURRENT_USER,  h_cu) == ERROR_SUCCESS);
    CHECK(g.RegCloseKey(h_lm) == ERROR_SUCCESS && g.RegCloseKey(h_cu) == ERROR_SUCCESS);

    WCHAR saved_allusers[MAX_PATH], tmp_dir[MAX_PATH], sb_leaf[32];
    DWORD saved_len = GetEnvironmentVariableW(L"ALLUSERSPROFILE", saved_allusers, MAX_PATH);
    int had_allusers = (saved_len > 0u && saved_len < (DWORD)MAX_PATH);
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tlen > 0u && tlen < (DWORD)(MAX_PATH - 120));
    swprintf(sb_leaf, 32, L"p399_%08lx", (unsigned long)(pid ^ (GetTickCount() << 16)));

    SandboxPaths sp;
    memset(&sp, 0, sizeof(sp));
    CHECK(join_w(sp.sandbox,           MAX_PATH, tmp_dir,          sb_leaf));
    CHECK(join_w(sp.mach_root,         MAX_PATH, sp.sandbox,       L"MachineData"));
    CHECK(join_w(sp.arb_mount,         MAX_PATH, sp.sandbox,       L"ArbitraryMount"));
    CHECK(join_w(sp.arb_nested,        MAX_PATH, sp.arb_mount,     L"Nested"));
    CHECK(join_w(sp.sib_dir,           MAX_PATH, sp.sandbox,       L"SiblingArbitrary"));
    CHECK(join_w(sp.missing_mount,     MAX_PATH, sp.sandbox,       L"DoesNotExist"));
    CHECK(join_w(sp.wer_dir,           MAX_PATH, sp.mach_root,     L"Microsoft\\Windows\\WER"));
    CHECK(join_w(sp.q_dir,             MAX_PATH, sp.wer_dir,       L"ReportQueue"));
    CHECK(join_w(sp.a_dir,             MAX_PATH, sp.wer_dir,       L"ReportArchive"));
    CHECK(join_w(sp.q_unowned_dir,     MAX_PATH, sp.q_dir,         L"unowned_dir"));
    CHECK(join_w(sp.a_unowned_dir,     MAX_PATH, sp.a_dir,         L"unowned_dir"));
    CHECK(join_w(sp.q_unowned_rep,     MAX_PATH, sp.q_dir,         L"AppCrash_unowned.exe_11_22_33"));
    CHECK(join_w(sp.a_unowned_rep,     MAX_PATH, sp.a_dir,         L"AppCrash_unowned.exe_44_55_66"));
    CHECK(join_w(sp.f_root_keep,       MAX_PATH, sp.mach_root,     L"unrelated_root.txt"));
    CHECK(join_w(sp.f_wer_keep,        MAX_PATH, sp.wer_dir,       L"unrelated_wer.txt"));
    CHECK(join_w(sp.f_q_keep,          MAX_PATH, sp.q_dir,         L"unrelated_q.txt"));
    CHECK(join_w(sp.f_a_keep,          MAX_PATH, sp.a_dir,         L"unrelated_a.txt"));
    CHECK(join_w(sp.f_qu_keep,         MAX_PATH, sp.q_unowned_dir, L"keep.txt"));
    CHECK(join_w(sp.f_au_keep,         MAX_PATH, sp.a_unowned_dir, L"keep.txt"));
    CHECK(join_w(sp.f_qu_wer,          MAX_PATH, sp.q_unowned_rep, L"Report.wer"));
    CHECK(join_w(sp.f_au_wer,          MAX_PATH, sp.a_unowned_rep, L"Report.wer"));
    CHECK(join_w(sp.f_sib_keep,        MAX_PATH, sp.sib_dir,       L"sibling_keep.txt"));
    CHECK(join_w(sp.f_arb_keep,        MAX_PATH, sp.arb_mount,     L"arb_keep.txt"));
    CHECK(join_w(sp.f_arb_nested_keep, MAX_PATH, sp.arb_nested,    L"nested_keep.txt"));

    CHECK(ensure_dir_chain(sp.q_unowned_dir) && ensure_dir_chain(sp.a_unowned_dir));
    CHECK(ensure_dir_chain(sp.q_unowned_rep) && ensure_dir_chain(sp.a_unowned_rep));
    CHECK(ensure_dir_chain(sp.sib_dir) && ensure_dir_chain(sp.arb_nested));

    CHECK(write_ascii(sp.f_root_keep,       "keep-root"));
    CHECK(write_ascii(sp.f_wer_keep,        "keep-wer"));
    CHECK(write_ascii(sp.f_q_keep,          "keep-queue"));
    CHECK(write_ascii(sp.f_a_keep,          "keep-archive"));
    CHECK(write_ascii(sp.f_qu_keep,         "keep-q-unowned"));
    CHECK(write_ascii(sp.f_au_keep,         "keep-a-unowned"));
    CHECK(write_ascii(sp.f_sib_keep,        "keep-sibling"));
    CHECK(write_ascii(sp.f_arb_keep,        "keep-arb"));
    CHECK(write_ascii(sp.f_arb_nested_keep, "keep-arb-nested"));
    CHECK(write_utf16le_bom(sp.f_qu_wer,
        L"Version=1\r\nEventType=APPCRASH\r\nReportType=2\r\nAppName=unowned.exe\r\n"));
    CHECK(write_utf16le_bom(sp.f_au_wer,
        L"Version=1\r\nEventType=APPCRASH\r\nReportType=2\r\nAppName=unowned.exe\r\n"));

    HWND hwnd = g.CreateWindowExW(
        0, L"STATIC", L"zero_purge399_win", 0, 0, 0, 16, 16,
        (HWND)(intptr_t)-3, NULL, NULL, NULL);
    CHECK(hwnd != NULL);

    HANDLE live_probe = NULL;
    int rc = run_tests(&sp, hwnd, &live_probe);

    if (live_probe != NULL) {
        (void)g.WerReportCloseHandle(live_probe);
    }
    (void)g.DestroyWindow(hwnd);
    (void)SetEnvironmentVariableW(L"ALLUSERSPROFILE", had_allusers ? saved_allusers : NULL);
    cleanup_sandbox(&sp);

    LONG reset_lm = g.RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL);
    LONG reset_cu = g.RegOverridePredefKey(HKEY_CURRENT_USER,  NULL);
    LONG del_lm   = (reset_lm == ERROR_SUCCESS) ? g.RegDeleteTreeW(HKEY_USERS, hklm_hive) : reset_lm;
    LONG del_cu   = (reset_cu == ERROR_SUCCESS) ? g.RegDeleteTreeW(HKEY_USERS, hkcu_hive) : reset_cu;

    CHECK(rc == 0);
    CHECK(reset_lm == ERROR_SUCCESS && reset_cu == ERROR_SUCCESS);
    CHECK(del_lm == ERROR_SUCCESS && del_cu == ERROR_SUCCESS);

    CHECK(FreeLibrary(fr) && FreeLibrary(wer) && FreeLibrary(adv) && FreeLibrary(u32));
    puts("PASS zero_purge399");
    return 0;
}
