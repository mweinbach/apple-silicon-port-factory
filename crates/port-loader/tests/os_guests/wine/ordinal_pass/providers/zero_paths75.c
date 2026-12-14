// Verified Win64 dynamic guest test for retail-verified setupapi.dll exports:
//   InfIsFromOemLocation,
//   pSetupGetOsLoaderDriveAndPath,
//   pSetupDirectoryIdToPath,
//   pSetupGetVersionDatum.
// Strictly guest-local: creates a real temporary guest INF file under %TEMP%,
// exercises SetupOpenInfFileW/SetupGetInfInformationW/SetupQueryInfVersionInformationW
// and winspool.drv producers, and restores all temporary guest registry,
// environment, and filesystem state before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif
#ifndef ERROR_INVALID_DATA
#define ERROR_INVALID_DATA 13u
#endif
#ifndef ERROR_OUTOFMEMORY
#define ERROR_OUTOFMEMORY 14u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef INFINFO_INF_SPEC_IS_HINF
#define INFINFO_INF_SPEC_IS_HINF 1u
#endif
#ifndef INF_STYLE_WIN4
#define INF_STYLE_WIN4 2u
#endif

typedef struct {
    FILETIME LastWriteTime;
    UINT     FilenameSize;
    PCWSTR   DataBlock;
    UINT     DataSize;
    WORD     DatumCount;
    WCHAR    Filename[260];
} INF_VERSION_NODE_W64;

_Static_assert(sizeof(INF_VERSION_NODE_W64) == 0x228, "INF_VERSION_NODE_W64 size");
_Static_assert(offsetof(INF_VERSION_NODE_W64, DataBlock) == 0x10, "DataBlock offset");
_Static_assert(offsetof(INF_VERSION_NODE_W64, DatumCount) == 0x1c, "DatumCount offset");
_Static_assert(offsetof(INF_VERSION_NODE_W64, Filename) == 0x1e, "Filename offset");

typedef BOOL   (WINAPI *InfIsFromOemLocationFn)(PCWSTR, BOOL);
typedef DWORD  (WINAPI *pSetupGetOsLoaderDriveAndPathFn)(BOOL, PWSTR, DWORD, PDWORD);
typedef PWSTR  (WINAPI *pSetupDirectoryIdToPathFn)(PCWSTR, PUINT, PCWSTR, PCWSTR, PWSTR *);
typedef PCWSTR (WINAPI *pSetupGetVersionDatumFn)(const void *, PCWSTR);

typedef HANDLE (WINAPI *SetupOpenInfFileWFn)(PCWSTR, PCWSTR, DWORD, PUINT);
typedef VOID   (WINAPI *SetupCloseInfFileFn)(HANDLE);
typedef BOOL   (WINAPI *SetupGetInfInformationWFn)(LPCVOID, DWORD, PVOID, DWORD, PDWORD);
typedef BOOL   (WINAPI *SetupQueryInfVersionInformationWFn)(const void *, UINT, PCWSTR, PWSTR, DWORD, PDWORD);
typedef VOID   (WINAPI *MyFreeFn)(LPVOID);

typedef BOOL (WINAPI *GetPrinterDriverDirectoryWFn)(LPWSTR, LPWSTR, DWORD, LPBYTE, DWORD, LPDWORD);
typedef BOOL (WINAPI *GetPrintProcessorDirectoryWFn)(LPWSTR, LPWSTR, DWORD, LPBYTE, DWORD, LPDWORD);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

typedef struct {
    const WCHAR *subkey;
    const WCHAR *value_name;
    BOOL         had_saved;
    DWORD        saved_ty;
    DWORD        saved_len;
    BYTE         saved_data[2048];
} SavedRegVal;

static void reg_save(
    RegOpenKeyExWFn pOpen,
    RegQueryValueExWFn pQuery,
    RegCloseKeyFn pClose,
    SavedRegVal *sv,
    const WCHAR *subkey,
    const WCHAR *value_name
) {
    HKEY h = NULL;
    sv->subkey = subkey;
    sv->value_name = value_name;
    sv->had_saved = FALSE;
    sv->saved_ty = 0;
    sv->saved_len = sizeof(sv->saved_data);
    if (pOpen(HKEY_LOCAL_MACHINE, subkey, 0, KEY_READ, &h) == ERROR_SUCCESS) {
        if (pQuery(h, value_name, NULL, &sv->saved_ty, sv->saved_data, &sv->saved_len) == ERROR_SUCCESS) {
            sv->had_saved = TRUE;
        }
        pClose(h);
    }
}

static int reg_set_sz(
    RegCreateKeyExWFn pCreate,
    RegSetValueExWFn pSet,
    RegCloseKeyFn pClose,
    const WCHAR *subkey,
    const WCHAR *value_name,
    DWORD ty,
    const WCHAR *text
) {
    HKEY h = NULL;
    DWORD disp = 0;
    if (pCreate(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = pSet(h, value_name, 0, ty, (const BYTE *)text, (DWORD)((wcslen(text) + 1) * sizeof(WCHAR)));
    pClose(h);
    return rc == ERROR_SUCCESS;
}

static void reg_del(
    RegOpenKeyExWFn pOpen,
    RegDeleteValueWFn pDel,
    RegCloseKeyFn pClose,
    const WCHAR *subkey,
    const WCHAR *value_name
) {
    HKEY h = NULL;
    if (pOpen(HKEY_LOCAL_MACHINE, subkey, 0, KEY_WRITE, &h) == ERROR_SUCCESS) {
        (void)pDel(h, value_name);
        pClose(h);
    }
}

static void reg_restore(
    RegCreateKeyExWFn pCreate,
    RegOpenKeyExWFn pOpen,
    RegSetValueExWFn pSet,
    RegDeleteValueWFn pDel,
    RegCloseKeyFn pClose,
    const SavedRegVal *sv
) {
    if (sv->had_saved) {
        HKEY h = NULL;
        DWORD disp = 0;
        if (pCreate(HKEY_LOCAL_MACHINE, sv->subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, &disp) == ERROR_SUCCESS) {
            (void)pSet(h, sv->value_name, 0, sv->saved_ty, sv->saved_data, sv->saved_len);
            pClose(h);
        }
    } else {
        reg_del(pOpen, pDel, pClose, sv->subkey, sv->value_name);
    }
}

int main(void) {
    HMODULE k32   = GetModuleHandleA("kernel32.dll");
    HMODULE setup = LoadLibraryA("setupapi.dll");
    HMODULE adv   = LoadLibraryA("advapi32.dll");
    HMODULE spool = LoadLibraryA("winspool.drv");
    CHECK(k32 && setup && adv && spool);
    CHECK(is_port_builtin(k32) && is_port_builtin(setup) &&
          is_port_builtin(adv) && is_port_builtin(spool));

    BIND(setup, InfIsFromOemLocation,          InfIsFromOemLocationFn);
    BIND(setup, pSetupGetOsLoaderDriveAndPath, pSetupGetOsLoaderDriveAndPathFn);
    BIND(setup, pSetupDirectoryIdToPath,       pSetupDirectoryIdToPathFn);
    BIND(setup, pSetupGetVersionDatum,         pSetupGetVersionDatumFn);

    BIND(setup, SetupOpenInfFileW,                SetupOpenInfFileWFn);
    BIND(setup, SetupCloseInfFile,                SetupCloseInfFileFn);
    BIND(setup, SetupGetInfInformationW,          SetupGetInfInformationWFn);
    BIND(setup, SetupQueryInfVersionInformationW, SetupQueryInfVersionInformationWFn);
    BIND(setup, MyFree,                           MyFreeFn);

    BIND(adv, RegCreateKeyExW,  RegCreateKeyExWFn);
    BIND(adv, RegOpenKeyExW,    RegOpenKeyExWFn);
    BIND(adv, RegQueryValueExW, RegQueryValueExWFn);
    BIND(adv, RegSetValueExW,   RegSetValueExWFn);
    BIND(adv, RegDeleteValueW,  RegDeleteValueWFn);
    BIND(adv, RegCloseKey,      RegCloseKeyFn);

    BIND(spool, GetPrinterDriverDirectoryW,  GetPrinterDriverDirectoryWFn);
    BIND(spool, GetPrintProcessorDirectoryW, GetPrintProcessorDirectoryWFn);

    // Create a real guest INF file under %TEMP%\paths75_inf\sample.inf.
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 40);
    while (tlen > 0 && temp_root[tlen - 1] == L'\\') {
        temp_root[--tlen] = 0;
    }

    WCHAR inf_dir[MAX_PATH];
    WCHAR inf_file[MAX_PATH];
    wcscpy(inf_dir, temp_root);
    wcscat(inf_dir, L"\\paths75_inf");
    wcscpy(inf_file, inf_dir);
    wcscat(inf_file, L"\\sample.inf");
    (void)CreateDirectoryW(inf_dir, NULL);

    static const char kInfText[] =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Display\r\n"
        "ClassGUID={4d36e968-e325-11ce-bfc1-08002be10318}\r\n"
        "Provider=%VendorName%\r\n"
        "DriverVer=03/20/2025,2.4.6.8\r\n"
        "[Strings]\r\n"
        "VendorName=\"Paths75 Guest Vendor\"\r\n";
    HANDLE hf = CreateFileW(inf_file, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(hf, kInfText, (DWORD)(sizeof(kInfText) - 1), &written, NULL));
    CHECK(written == (DWORD)(sizeof(kInfText) - 1));
    CHECK(CloseHandle(hf));

    // ------------------------------------------------------------------------
    // 1. InfIsFromOemLocation
    // ------------------------------------------------------------------------
    {
        const WCHAR *cv_key = L"Software\\Microsoft\\Windows\\CurrentVersion";
        SavedRegVal saved_dp;
        reg_save(RegOpenKeyExW, RegQueryValueExW, RegCloseKey, &saved_dp, cv_key, L"DevicePath");

        // Negative: null and unmapped pointers.
        SetLastError(0);
        CHECK(InfIsFromOemLocation(NULL, FALSE) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(InfIsFromOemLocation((PCWSTR)(uintptr_t)0x1000u, TRUE) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Standard C:\Windows\inf matches case-insensitively; subdirectory is OEM.
        CHECK(InfIsFromOemLocation(L"c:\\windows\\INF\\layout.inf", TRUE) == FALSE);
        CHECK(InfIsFromOemLocation(L"C:\\Windows\\inf\\oem0.inf", FALSE) == FALSE);
        CHECK(InfIsFromOemLocation(L"C:\\Windows\\inf\\nested\\drv.inf", TRUE) == TRUE);
        CHECK(InfIsFromOemLocation(L"C:\\root.inf", FALSE) == TRUE);
        CHECK(InfIsFromOemLocation(L"bare.inf", TRUE) == TRUE);

        // External real guest INF file is OEM before adding its folder to DevicePath.
        CHECK(InfIsFromOemLocation(inf_file, FALSE) == TRUE);
        CHECK(InfIsFromOemLocation(inf_file, TRUE) == TRUE);

        // Add inf_dir via REG_EXPAND_SZ DevicePath -> FALSE when InfDirOnly == FALSE, TRUE when TRUE.
        CHECK(SetEnvironmentVariableW(L"PORT_PATHS75_INF_DIR", inf_dir));
        CHECK(reg_set_sz(RegCreateKeyExW, RegSetValueExW, RegCloseKey,
                         cv_key, L"DevicePath", REG_EXPAND_SZ,
                         L"%SystemRoot%\\inf;%PORT_PATHS75_INF_DIR%\\"));

        // Exercise odd-aligned UTF-16 input path.
        size_t inf_units = wcslen(inf_file) + 1;
        unsigned char raw_inf[1 + MAX_PATH * sizeof(WCHAR) + 1];
        memset(raw_inf, 0x5A, sizeof(raw_inf));
        memcpy(raw_inf + 1, inf_file, inf_units * sizeof(WCHAR));
        CHECK(InfIsFromOemLocation((PCWSTR)(const void *)(raw_inf + 1), FALSE) == FALSE);
        CHECK(InfIsFromOemLocation((PCWSTR)(const void *)(raw_inf + 1), TRUE) == TRUE);
        CHECK(raw_inf[0] == 0x5A && raw_inf[sizeof(raw_inf) - 1] == 0x5A);

        reg_restore(RegCreateKeyExW, RegOpenKeyExW, RegSetValueExW, RegDeleteValueW, RegCloseKey, &saved_dp);
        (void)SetEnvironmentVariableW(L"PORT_PATHS75_INF_DIR", NULL);
    }

    // ------------------------------------------------------------------------
    // 2. pSetupGetOsLoaderDriveAndPath & 3. pSetupDirectoryIdToPath
    // ------------------------------------------------------------------------
    {
        const WCHAR *setup_key = L"Software\\Microsoft\\Windows\\CurrentVersion\\Setup";
        const WCHAR *sys_setup = L"SYSTEM\\Setup";
        SavedRegVal saved_boot, saved_src, saved_part, saved_rel;
        reg_save(RegOpenKeyExW, RegQueryValueExW, RegCloseKey, &saved_boot, setup_key, L"BootDir");
        reg_save(RegOpenKeyExW, RegQueryValueExW, RegCloseKey, &saved_src,  setup_key, L"SourcePath");
        reg_save(RegOpenKeyExW, RegQueryValueExW, RegCloseKey, &saved_part, sys_setup, L"SystemPartition");
        reg_save(RegOpenKeyExW, RegQueryValueExW, RegCloseKey, &saved_rel,  sys_setup, L"OsLoaderPath");

        WCHAR saved_user[MAX_PATH];
        DWORD ulen = GetEnvironmentVariableW(L"USERPROFILE", saved_user, MAX_PATH);
        BOOL had_user = (ulen > 0 && ulen < MAX_PATH);

        // Absent BootDir and SystemPartition -> ERROR_OUTOFMEMORY (14).
        reg_del(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, setup_key, L"BootDir");
        reg_del(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, sys_setup, L"SystemPartition");
        reg_del(RegOpenKeyExW, RegDeleteValueW, RegCloseKey, sys_setup, L"OsLoaderPath");

        WCHAR out[MAX_PATH];
        DWORD req = 0;
        CHECK(pSetupGetOsLoaderDriveAndPath(FALSE, out, MAX_PATH, &req) == ERROR_OUTOFMEMORY);

        // SystemPartition fallback with and without DriveOnly.
        CHECK(reg_set_sz(RegCreateKeyExW, RegSetValueExW, RegCloseKey,
                         sys_setup, L"SystemPartition", REG_SZ, L"\\Device\\HarddiskVolume2"));
        CHECK(reg_set_sz(RegCreateKeyExW, RegSetValueExW, RegCloseKey,
                         sys_setup, L"OsLoaderPath", REG_SZ, L"\\EFI\\Microsoft\\Boot"));
        CHECK(pSetupGetOsLoaderDriveAndPath(TRUE, out, MAX_PATH, &req) == ERROR_SUCCESS);
        CHECK(wcscmp(out, L"\\\\?\\GLOBALROOT\\Device\\HarddiskVolume2") == 0);
        CHECK(pSetupGetOsLoaderDriveAndPath(FALSE, out, MAX_PATH, &req) == ERROR_SUCCESS);
        CHECK(wcscmp(out, L"\\\\?\\GLOBALROOT\\Device\\HarddiskVolume2\\EFI\\Microsoft\\Boot") == 0);

        // BootDir overrides SystemPartition; probe size with NULL buffer & size 0, then unaligned read.
        CHECK(reg_set_sz(RegCreateKeyExW, RegSetValueExW, RegCloseKey,
                         setup_key, L"BootDir", REG_SZ, L"D:\\"));
        DWORD probe_req = 0;
        CHECK(pSetupGetOsLoaderDriveAndPath(FALSE, NULL, 0, &probe_req) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(probe_req == (DWORD)(wcslen(L"D:\\EFI\\Microsoft\\Boot") + 1));

        unsigned char raw_out[1 + 128 * sizeof(WCHAR) + 1];
        unsigned char raw_req[1 + sizeof(DWORD) + 1];
        memset(raw_out, 0x99, sizeof(raw_out));
        memset(raw_req, 0x77, sizeof(raw_req));
        CHECK(pSetupGetOsLoaderDriveAndPath(
                  FALSE,
                  (PWSTR)(void *)(raw_out + 1),
                  probe_req,
                  (PDWORD)(void *)(raw_req + 1)) == ERROR_SUCCESS);
        CHECK(raw_out[0] == 0x99 && raw_out[sizeof(raw_out) - 1] == 0x99);
        CHECK(raw_req[0] == 0x77 && raw_req[sizeof(raw_req) - 1] == 0x77);
        DWORD got_req = 0;
        memcpy(&got_req, raw_req + 1, sizeof(got_req));
        CHECK(got_req == probe_req);
        WCHAR aligned_out[128];
        memset(aligned_out, 0, sizeof(aligned_out));
        memcpy(aligned_out, raw_out + 1, probe_req * sizeof(WCHAR));
        CHECK(wcscmp(aligned_out, L"D:\\EFI\\Microsoft\\Boot") == 0);

        // DriveOnly == TRUE omits OsLoaderPath.
        CHECK(pSetupGetOsLoaderDriveAndPath(TRUE, out, MAX_PATH, &req) == ERROR_SUCCESS);
        CHECK(wcscmp(out, L"D:\\") == 0);

        // Negative parameter checks.
        CHECK(pSetupGetOsLoaderDriveAndPath(TRUE, NULL, 16, &req) == ERROR_INVALID_PARAMETER);
        CHECK(pSetupGetOsLoaderDriveAndPath(TRUE, out, MAX_PATH, (PDWORD)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);

        // --- pSetupDirectoryIdToPath ---
        CHECK(reg_set_sz(RegCreateKeyExW, RegSetValueExW, RegCloseKey,
                         setup_key, L"SourcePath", REG_SZ, L"F:\\GuestSrc"));
        CHECK(SetEnvironmentVariableW(L"USERPROFILE", L"C:\\Users\\Paths75User"));

        // String DirID with unaligned DirectoryIdInt out + SubDirectory trailing slash trim.
        unsigned char raw_id[1 + sizeof(UINT) + 1];
        memset(raw_id, 0x44, sizeof(raw_id));
        PWSTR p11 = pSetupDirectoryIdToPath(L"11", (PUINT)(void *)(raw_id + 1), L"\\drivers\\etc\\", NULL, NULL);
        CHECK(p11 != NULL);
        CHECK(raw_id[0] == 0x44 && raw_id[sizeof(raw_id) - 1] == 0x44);
        UINT parsed_id = 0;
        memcpy(&parsed_id, raw_id + 1, sizeof(parsed_id));
        CHECK(parsed_id == 11u);
        CHECK(wcscmp(p11, L"C:\\Windows\\system32\\drivers\\etc") == 0);
        MyFree(p11);

        // Standard DirIDs 10, 17, 24, 1 (explicit & registry), 53 (USERPROFILE), 99 (unknown).
        UINT id = 10u;
        PWSTR p10 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL);
        CHECK(p10 && wcscmp(p10, L"C:\\Windows") == 0);
        MyFree(p10);

        id = 17u;
        PWSTR p17 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL);
        CHECK(p17 && wcscmp(p17, L"C:\\Windows\\inf") == 0);
        MyFree(p17);

        id = 24u;
        PWSTR p24 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL);
        CHECK(p24 && wcscmp(p24, L"C:") == 0);
        MyFree(p24);

        id = 1u;
        PWSTR p1_exp = pSetupDirectoryIdToPath(NULL, &id, NULL, inf_dir, NULL);
        CHECK(p1_exp && wcscmp(p1_exp, inf_dir) == 0);
        MyFree(p1_exp);

        PWSTR p1_reg = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL);
        CHECK(p1_reg && wcscmp(p1_reg, L"F:\\GuestSrc") == 0);
        MyFree(p1_reg);

        id = 53u;
        PWSTR p53 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL);
        CHECK(p53 && wcscmp(p53, L"C:\\Users\\Paths75User") == 0);
        MyFree(p53);

        // DIRID 52 & 55 match live winspool.drv producers.
        WCHAR exp_drv[MAX_PATH] = { 0 };
        WCHAR exp_pp[MAX_PATH]  = { 0 };
        DWORD needed = 0;
        CHECK(GetPrinterDriverDirectoryW(NULL, NULL, 1, (LPBYTE)exp_drv, sizeof(exp_drv), &needed));
        id = 52u;
        PWSTR p52 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL);
        CHECK(p52 && wcscmp(p52, exp_drv) == 0);
        MyFree(p52);

        CHECK(GetPrintProcessorDirectoryW(NULL, NULL, 1, (LPBYTE)exp_pp, sizeof(exp_pp), &needed));
        id = 55u;
        PWSTR p55 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL);
        CHECK(p55 && wcscmp(p55, exp_pp) == 0);
        MyFree(p55);

        // DIRID 30 & 54 populate and reuse the MyMalloc-owned *OsLoaderPath cache.
        PWSTR cached_loader = NULL;
        id = 30u;
        PWSTR p30 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, &cached_loader);
        CHECK(p30 && wcscmp(p30, L"D:\\") == 0);
        CHECK(cached_loader && wcscmp(cached_loader, L"D:\\EFI\\Microsoft\\Boot") == 0);
        MyFree(p30);

        CHECK(reg_set_sz(RegCreateKeyExW, RegSetValueExW, RegCloseKey,
                         setup_key, L"BootDir", REG_SZ, L"Z:\\"));
        id = 54u;
        PWSTR p54 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, &cached_loader);
        CHECK(p54 && wcscmp(p54, L"D:\\EFI\\Microsoft\\Boot") == 0);
        MyFree(p54);
        MyFree(cached_loader);

        // DIRID -1 (0xFFFFFFFF) duplicates SubDirectory directly; DIRID 99 -> System32\unknown.
        UINT parsed_neg = 0;
        PWSTR p_abs = pSetupDirectoryIdToPath(L"-1", &parsed_neg, L"C:\\AbsSub\\", NULL, NULL);
        CHECK(parsed_neg == 0xFFFFFFFFu && p_abs && wcscmp(p_abs, L"C:\\AbsSub") == 0);
        MyFree(p_abs);

        id = 99u;
        PWSTR p99 = pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL);
        CHECK(p99 && wcscmp(p99, L"C:\\Windows\\system32\\unknown") == 0);
        MyFree(p99);

        // CSIDL (0x4026) and user DIRID (0x8000) return NULL with LastError == 0.
        SetLastError(ERROR_INVALID_DATA);
        id = 0x4026u;
        CHECK(pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL) == NULL);
        CHECK(GetLastError() == ERROR_SUCCESS);
        SetLastError(ERROR_INVALID_DATA);
        id = 0x8000u;
        CHECK(pSetupDirectoryIdToPath(NULL, &id, NULL, NULL, NULL) == NULL);
        CHECK(GetLastError() == ERROR_SUCCESS);

        // Negative: invalid decimal string -> ERROR_INVALID_DATA; both null -> ERROR_INVALID_PARAMETER.
        SetLastError(0);
        CHECK(pSetupDirectoryIdToPath(L"10bad", NULL, NULL, NULL, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_DATA);
        SetLastError(0);
        CHECK(pSetupDirectoryIdToPath(NULL, NULL, NULL, NULL, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Restore USERPROFILE and registry values.
        if (had_user) {
            (void)SetEnvironmentVariableW(L"USERPROFILE", saved_user);
        } else {
            (void)SetEnvironmentVariableW(L"USERPROFILE", NULL);
        }
        reg_restore(RegCreateKeyExW, RegOpenKeyExW, RegSetValueExW, RegDeleteValueW, RegCloseKey, &saved_boot);
        reg_restore(RegCreateKeyExW, RegOpenKeyExW, RegSetValueExW, RegDeleteValueW, RegCloseKey, &saved_src);
        reg_restore(RegCreateKeyExW, RegOpenKeyExW, RegSetValueExW, RegDeleteValueW, RegCloseKey, &saved_part);
        reg_restore(RegCreateKeyExW, RegOpenKeyExW, RegSetValueExW, RegDeleteValueW, RegCloseKey, &saved_rel);
    }

    // ------------------------------------------------------------------------
    // 4. pSetupGetVersionDatum (backed by real guest INF via SetupGetInfInformationW)
    // ------------------------------------------------------------------------
    {
        UINT err_line = 0;
        HANDLE hinf = SetupOpenInfFileW(inf_file, NULL, INF_STYLE_WIN4, &err_line);
        CHECK(hinf != INVALID_HANDLE_VALUE);

        DWORD info_bytes = 0;
        CHECK(SetupGetInfInformationW(hinf, INFINFO_INF_SPEC_IS_HINF, NULL, 0, &info_bytes));
        CHECK(info_bytes > 12 && info_bytes <= 16384);
        BYTE info_buf[16384];
        CHECK(SetupGetInfInformationW(hinf, INFINFO_INF_SPEC_IS_HINF, info_buf, info_bytes, &info_bytes));

        DWORD keys_len = 0;
        CHECK(SetupQueryInfVersionInformationW(info_buf, 0, NULL, NULL, 0, &keys_len));
        CHECK(keys_len > 2 && keys_len <= 1024);
        WCHAR keys_msz[1024];
        memset(keys_msz, 0, sizeof(keys_msz));
        CHECK(SetupQueryInfVersionInformationW(info_buf, 0, NULL, keys_msz, keys_len, &keys_len));

        // Pack all real (key\0value\0) pairs into a contiguous UTF-16 DataBlock.
        WCHAR data_block[2048];
        size_t db_pos = 0;
        WORD datum_count = 0;
        size_t kpos = 0;
        while (kpos < keys_len && keys_msz[kpos] != 0) {
            const WCHAR *key = keys_msz + kpos;
            size_t klen = wcslen(key);
            DWORD vlen = 0;
            CHECK(SetupQueryInfVersionInformationW(info_buf, 0, key, NULL, 0, &vlen));
            CHECK(vlen > 0 && db_pos + klen + 1 + vlen < 2048);
            memcpy(data_block + db_pos, key, (klen + 1) * sizeof(WCHAR));
            db_pos += klen + 1;
            CHECK(SetupQueryInfVersionInformationW(info_buf, 0, key, data_block + db_pos, vlen, &vlen));
            db_pos += vlen;
            datum_count++;
            kpos += klen + 1;
        }
        CHECK(datum_count >= 5);

        // Place both DataBlock and INF_VERSION_NODE_W64 at odd alignment (+1 byte).
        unsigned char raw_data[1 + sizeof(data_block) + 1];
        memset(raw_data, 0xA5, sizeof(raw_data));
        memcpy(raw_data + 1, data_block, db_pos * sizeof(WCHAR));
        const WCHAR *odd_data = (const WCHAR *)(const void *)(raw_data + 1);

        unsigned char raw_node[1 + sizeof(INF_VERSION_NODE_W64) + 1];
        memset(raw_node, 0x5A, sizeof(raw_node));
        INF_VERSION_NODE_W64 node;
        memset(&node, 0, sizeof(node));
        node.DataBlock = odd_data;
        node.DataSize = (UINT)(db_pos * sizeof(WCHAR));
        node.DatumCount = datum_count;
        memcpy(raw_node + 1, &node, sizeof(node));

        // Positive: case-insensitive lookup returns direct pointer inside odd_data.
        PCWSTR p_prov = pSetupGetVersionDatum(raw_node + 1, L"provider");
        CHECK(p_prov != NULL);
        CHECK((uintptr_t)p_prov >= (uintptr_t)odd_data &&
              (uintptr_t)p_prov < (uintptr_t)odd_data + db_pos * sizeof(WCHAR));
        WCHAR val_copy[128];
        memset(val_copy, 0, sizeof(val_copy));
        memcpy(val_copy, p_prov, (wcslen(L"Paths75 Guest Vendor") + 1) * sizeof(WCHAR));
        CHECK(wcscmp(val_copy, L"Paths75 Guest Vendor") == 0);

        PCWSTR p_guid = pSetupGetVersionDatum(raw_node + 1, L"CLASSGUID");
        CHECK(p_guid != NULL);
        memset(val_copy, 0, sizeof(val_copy));
        memcpy(val_copy, p_guid, (wcslen(L"{4d36e968-e325-11ce-bfc1-08002be10318}") + 1) * sizeof(WCHAR));
        CHECK(wcscmp(val_copy, L"{4d36e968-e325-11ce-bfc1-08002be10318}") == 0);

        PCWSTR p_ver = pSetupGetVersionDatum(raw_node + 1, L"DriverVer");
        CHECK(p_ver != NULL);
        memset(val_copy, 0, sizeof(val_copy));
        memcpy(val_copy, p_ver, (wcslen(L"03/20/2025,2.4.6.8") + 1) * sizeof(WCHAR));
        CHECK(wcscmp(val_copy, L"03/20/2025,2.4.6.8") == 0);

        // Negative: absent datum, zero DatumCount, null and unmapped pointers.
        CHECK(pSetupGetVersionDatum(raw_node + 1, L"CatalogFile") == NULL);
        CHECK(pSetupGetVersionDatum(NULL, L"Provider") == NULL);
        CHECK(pSetupGetVersionDatum(raw_node + 1, NULL) == NULL);
        CHECK(pSetupGetVersionDatum((const void *)(uintptr_t)0x1000u, L"Provider") == NULL);
        CHECK(pSetupGetVersionDatum(raw_node + 1, (PCWSTR)(uintptr_t)0x1000u) == NULL);

        node.DatumCount = 0;
        memcpy(raw_node + 1, &node, sizeof(node));
        CHECK(pSetupGetVersionDatum(raw_node + 1, L"Provider") == NULL);
        CHECK(raw_node[0] == 0x5A && raw_node[sizeof(raw_node) - 1] == 0x5A);
        CHECK(raw_data[0] == 0xA5 && raw_data[sizeof(raw_data) - 1] == 0xA5);

        SetupCloseInfFile(hinf);
    }

    (void)DeleteFileW(inf_file);
    (void)RemoveDirectoryW(inf_dir);

    puts("PASS zero_paths75");
    return 0;
}
