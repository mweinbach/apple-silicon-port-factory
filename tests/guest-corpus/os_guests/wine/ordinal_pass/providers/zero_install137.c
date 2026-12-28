// Dynamic Win64 guest test for verified guest-local msi.dll user-data teardown
// and read-only offline servicing context providers (misc/msi/install137.rs):
//   MsiDeleteUserDataA     (retail ord #233, RVA 0x99210)
//   MsiDeleteUserDataW     (retail ord #234, RVA 0x99320)
//   MsiSetOfflineContextW  (retail ord #288, RVA 0xbf520 -> 0xbf250)
// MSI 2.0 feature cache (exercised in zero_cache238):
//   MsiInvalidateFeatureCache (retail ord #191, RVA 0x12200)
//
// Exercises:
// - direct candidate probes first (name + ordinal binding + immediate calls)
// - 0x4000 guard-page, PAGE_NOACCESS, odd-aligned (+1 byte) inputs, and
//   GetLastError preservation
// - MsiDeleteUserDataA/W real guest elevation enforcement (CheckTokenMembership
//   for BUILTIN\Administrators), non-NULL szProduct early-success retail behavior,
//   LOCAL_SYSTEM/traversal guards, and failure preservation of files, keys, and
//   SharedDLLs counters
// - genuine guest registry ACL preflight enforcement (OWNER_RIGHTS and DENY ACEs
//   preserving files, counters, and keys)
// - MsiSetOfflineContextW read-only offline servicing, guest path confinement
//   (rejecting .., %, Z:\, non-dirs, bad SystemRoot), real read-only MSI consumers
//   (MsiQueryProductStateW, MsiGetProductInfoExW, MsiOpenProductW, MsiGetPropertyW),
//   offline teardown rejection (preserving offline & online files/keys), and
//   open-transaction toggle guard (ERROR_FUNCTION_NOT_CALLED).
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u

#define GET_ORD(lib, type, name, ord)                                       \
    type p##name = (type)(void *)GetProcAddress((lib), #name);              \
    CHECK(p##name != NULL);                                                 \
    CHECK((void *)p##name == (void *)GetProcAddress((lib), MAKEINTRESOURCEA(ord)))

#define GET_FN(lib, type, name)                                             \
    type p##name = (type)(void *)GetProcAddress((lib), #name);              \
    CHECK(p##name != NULL)

typedef DWORD MSIHANDLE;
typedef int INSTALLSTATE;

#ifndef ERROR_FUNCTION_NOT_CALLED
#define ERROR_FUNCTION_NOT_CALLED 1626u
#endif
#ifndef ERROR_FUNCTION_FAILED
#define ERROR_FUNCTION_FAILED 1627u
#endif
#ifndef MSI_STATE_UNKNOWN
#define MSI_STATE_UNKNOWN ((INSTALLSTATE)-1)
#endif
#ifndef MSI_STATE_DEFAULT
#define MSI_STATE_DEFAULT ((INSTALLSTATE)5)
#endif
#define MSI_DBOPEN_CREATE ((LPCWSTR)(uintptr_t)3)

typedef UINT         (WINAPI *fn_MsiDeleteUserDataA)(LPCSTR, LPCSTR, LPVOID);
typedef UINT         (WINAPI *fn_MsiDeleteUserDataW)(LPCWSTR, LPCWSTR, LPVOID);
typedef UINT         (WINAPI *fn_MsiSetOfflineContextW)(DWORD, LPCWSTR);

typedef INSTALLSTATE (WINAPI *fn_MsiQueryProductStateW)(LPCWSTR);
typedef UINT         (WINAPI *fn_MsiGetProductInfoExW)(LPCWSTR, LPCWSTR, DWORD, LPCWSTR, LPWSTR, DWORD *);
typedef UINT         (WINAPI *fn_MsiOpenProductW)(LPCWSTR, MSIHANDLE *);
typedef UINT         (WINAPI *fn_MsiGetPropertyW)(MSIHANDLE, LPCWSTR, LPWSTR, DWORD *);
typedef UINT         (WINAPI *fn_MsiOpenDatabaseW)(LPCWSTR, LPCWSTR, MSIHANDLE *);
typedef UINT         (WINAPI *fn_MsiDatabaseOpenViewW)(MSIHANDLE, LPCWSTR, MSIHANDLE *);
typedef UINT         (WINAPI *fn_MsiViewExecute)(MSIHANDLE, MSIHANDLE);
typedef UINT         (WINAPI *fn_MsiViewClose)(MSIHANDLE);
typedef UINT         (WINAPI *fn_MsiDatabaseCommit)(MSIHANDLE);
typedef UINT         (WINAPI *fn_MsiCloseHandle)(MSIHANDLE);
typedef UINT         (WINAPI *fn_MsiBeginTransactionW)(LPCWSTR, DWORD, MSIHANDLE *, HANDLE *);
typedef UINT         (WINAPI *fn_MsiEndTransaction)(DWORD);

typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);
typedef LSTATUS (WINAPI *fn_RegSetKeySecurity)(HKEY, SECURITY_INFORMATION, PSECURITY_DESCRIPTOR);
typedef BOOL    (WINAPI *fn_InitializeSecurityDescriptor)(PSECURITY_DESCRIPTOR, DWORD);
typedef BOOL    (WINAPI *fn_SetSecurityDescriptorDacl)(PSECURITY_DESCRIPTOR, BOOL, PACL, BOOL);
typedef BOOL    (WINAPI *fn_OpenProcessToken)(HANDLE, DWORD, PHANDLE);
typedef BOOL    (WINAPI *fn_GetTokenInformation)(HANDLE, TOKEN_INFORMATION_CLASS, LPVOID, DWORD, PDWORD);
typedef BOOL    (WINAPI *fn_CheckTokenMembership)(HANDLE, PSID, PBOOL);

static int wjoin3(WCHAR *dst, size_t cap, LPCWSTR a, LPCWSTR b, LPCWSTR c) {
    size_t la = a ? wcslen(a) : 0;
    size_t lb = b ? wcslen(b) : 0;
    size_t lc = c ? wcslen(c) : 0;
    if (la + lb + lc + 1 > cap) return 0;
    if (la) memcpy(dst, a, la * sizeof(WCHAR));
    if (lb) memcpy(dst + la, b, lb * sizeof(WCHAR));
    if (lc) memcpy(dst + la + lb, c, lc * sizeof(WCHAR));
    dst[la + lb + lc] = L'\0';
    return 1;
}

static int reg_create_sz(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR sub,
    LPCWSTR name,
    LPCWSTR val
) {
    HKEY h = NULL;
    if (pCreate(root, sub, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, NULL) != ERROR_SUCCESS) {
        return 0;
    }
    int ok = 1;
    if (name != NULL && val != NULL) {
        DWORD cb = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
        ok = (pSet(h, name, 0, REG_SZ, (const BYTE *)val, cb) == ERROR_SUCCESS);
    }
    pClose(h);
    return ok;
}

static int reg_create_dw(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR sub,
    LPCWSTR name,
    DWORD val
) {
    HKEY h = NULL;
    if (pCreate(root, sub, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, NULL) != ERROR_SUCCESS) {
        return 0;
    }
    int ok = (pSet(h, name, 0, REG_DWORD, (const BYTE *)&val, sizeof(val)) == ERROR_SUCCESS);
    pClose(h);
    return ok;
}

static int reg_read_dw(
    fn_RegOpenKeyExW pOpen,
    fn_RegQueryValueExW pQuery,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR sub,
    LPCWSTR name,
    DWORD *out
) {
    HKEY h = NULL;
    if (pOpen(root, sub, 0, KEY_READ, &h) != ERROR_SUCCESS) return 0;
    DWORD ty = 0, cb = sizeof(DWORD), val = 0;
    LSTATUS rc = pQuery(h, name, NULL, &ty, (LPBYTE)&val, &cb);
    pClose(h);
    if (rc != ERROR_SUCCESS || ty != REG_DWORD || cb != sizeof(DWORD)) return 0;
    *out = val;
    return 1;
}

static int reg_key_exists(fn_RegOpenKeyExW pOpen, fn_RegCloseKey pClose, HKEY root, LPCWSTR sub) {
    HKEY h = NULL;
    if (pOpen(root, sub, 0, KEY_READ, &h) != ERROR_SUCCESS) return 0;
    pClose(h);
    return 1;
}

static int write_dummy_file(LPCWSTR path, const char *text) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    DWORD len = (DWORD)strlen(text);
    BOOL ok = WriteFile(f, text, len, &written, NULL);
    CloseHandle(f);
    return ok && written == len;
}

static int exec_sql(
    fn_MsiDatabaseOpenViewW pOpenView,
    fn_MsiViewExecute pExec,
    fn_MsiViewClose pViewClose,
    fn_MsiCloseHandle pClose,
    MSIHANDLE db,
    LPCWSTR sql
) {
    MSIHANDLE view = 0;
    if (pOpenView(db, sql, &view) != ERROR_SUCCESS) return 0;
    UINT rc = pExec(view, 0);
    pViewClose(view);
    pClose(view);
    return rc == ERROR_SUCCESS;
}

static int create_offline_msi(HMODULE msi, LPCWSTR path) {
    fn_MsiOpenDatabaseW pOpen = (fn_MsiOpenDatabaseW)(void *)GetProcAddress(msi, "MsiOpenDatabaseW");
    fn_MsiDatabaseOpenViewW pOpenView = (fn_MsiDatabaseOpenViewW)(void *)GetProcAddress(msi, "MsiDatabaseOpenViewW");
    fn_MsiViewExecute pExec = (fn_MsiViewExecute)(void *)GetProcAddress(msi, "MsiViewExecute");
    fn_MsiViewClose pViewClose = (fn_MsiViewClose)(void *)GetProcAddress(msi, "MsiViewClose");
    fn_MsiDatabaseCommit pCommit = (fn_MsiDatabaseCommit)(void *)GetProcAddress(msi, "MsiDatabaseCommit");
    fn_MsiCloseHandle pClose = (fn_MsiCloseHandle)(void *)GetProcAddress(msi, "MsiCloseHandle");
    if (!pOpen || !pOpenView || !pExec || !pViewClose || !pCommit || !pClose) return 0;

    DeleteFileW(path);
    MSIHANDLE db = 0;
    if (pOpen(path, MSI_DBOPEN_CREATE, &db) != ERROR_SUCCESS) return 0;

    int ok = exec_sql(pOpenView, pExec, pViewClose, pClose, db,
        L"CREATE TABLE Property (Property CHAR(72) NOT NULL, Value CHAR(0) NOT NULL PRIMARY KEY Property)");
    ok = ok && exec_sql(pOpenView, pExec, pViewClose, pClose, db,
        L"INSERT INTO Property (Property, Value) VALUES ('ProductCode', '{9A137001-4B22-4C33-8D44-5E6F7A8B9C0D}')");
    ok = ok && exec_sql(pOpenView, pExec, pViewClose, pClose, db,
        L"INSERT INTO Property (Property, Value) VALUES ('ProductName', 'OfflineGuest137App')");
    ok = ok && exec_sql(pOpenView, pExec, pViewClose, pClose, db,
        L"CREATE TABLE Directory (Directory CHAR(72) NOT NULL, Directory_Parent CHAR(72), DefaultDir CHAR(255) NOT NULL PRIMARY KEY Directory)");
    ok = ok && exec_sql(pOpenView, pExec, pViewClose, pClose, db,
        L"INSERT INTO Directory (Directory, Directory_Parent, DefaultDir) VALUES ('TARGETDIR', '', 'SourceDir')");
    ok = ok && (pCommit(db) == ERROR_SUCCESS);
    pClose(db);
    return ok;
}

typedef struct {
    BYTE ace_type;
    DWORD mask;
    const BYTE *sid;
    DWORD sid_len;
} AceSpec;

static int build_explicit_dacl(BYTE *out, DWORD cap, const AceSpec *specs, size_t count) {
    DWORD off = 8u;
    for (size_t i = 0; i < count; ++i) {
        DWORD ace_len = 8u + specs[i].sid_len;
        if (off + ace_len > cap) return 0;
        out[off + 0] = specs[i].ace_type;
        out[off + 1] = 0u;
        uint16_t sz16 = (uint16_t)ace_len;
        memcpy(out + off + 2, &sz16, 2);
        memcpy(out + off + 4, &specs[i].mask, 4);
        memcpy(out + off + 8, specs[i].sid, specs[i].sid_len);
        off += ace_len;
    }
    if (off > 0xFFFFu) return 0;
    out[0] = 2u; // ACL_REVISION
    out[1] = 0u;
    uint16_t tot16 = (uint16_t)off;
    uint16_t cnt16 = (uint16_t)count;
    uint16_t zero16 = 0u;
    memcpy(out + 2, &tot16, 2);
    memcpy(out + 4, &cnt16, 2);
    memcpy(out + 6, &zero16, 2);
    return 1;
}

static int apply_key_dacl(
    fn_RegOpenKeyExW pOpen,
    fn_RegSetKeySecurity pSetSec,
    fn_RegCloseKey pClose,
    fn_InitializeSecurityDescriptor pInitSd,
    fn_SetSecurityDescriptorDacl pSetDacl,
    HKEY root,
    LPCWSTR path,
    const BYTE *dacl
) {
    HKEY h = NULL;
    if (pOpen(root, path, 0, READ_CONTROL | WRITE_DAC, &h) != ERROR_SUCCESS) return 0;
    BYTE sd[40];
    memset(sd, 0, sizeof(sd));
    int ok = pInitSd(sd, 1u)
          && pSetDacl(sd, TRUE, (PACL)(void *)dacl, FALSE)
          && (pSetSec(h, DACL_SECURITY_INFORMATION, sd) == ERROR_SUCCESS);
    pClose(h);
    return ok;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE msi = LoadLibraryW(L"msi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && msi != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(msi) && is_port_builtin(adv));

    // -----------------------------------------------------------------------
    // 0. Direct candidate probes FIRST (name + ordinal + immediate safe calls)
    // -----------------------------------------------------------------------
    GET_ORD(msi, fn_MsiDeleteUserDataA, MsiDeleteUserDataA, 233);
    GET_ORD(msi, fn_MsiDeleteUserDataW, MsiDeleteUserDataW, 234);
    GET_ORD(msi, fn_MsiSetOfflineContextW, MsiSetOfflineContextW, 288);

    SetLastError(0x1370CAFEu);
    CHECK(pMsiDeleteUserDataA(NULL, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x1370CAFEu);
    CHECK(pMsiDeleteUserDataW(NULL, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x1370CAFEu);
    CHECK(pMsiSetOfflineContextW(5u, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x1370CAFEu);
    CHECK(pMsiSetOfflineContextW(0u, NULL) == ERROR_SUCCESS);
    CHECK(pMsiSetOfflineContextW(1u, NULL) == ERROR_FUNCTION_FAILED);

    // MsiInvalidateFeatureCache (#191) resolves distinctly.
    FARPROC inv_name = GetProcAddress(msi, "MsiInvalidateFeatureCache");
    FARPROC inv_ord = GetProcAddress(msi, MAKEINTRESOURCEA(191));
    CHECK(inv_name != NULL && inv_name == inv_ord);
    CHECK((void *)inv_name != (void *)pMsiDeleteUserDataA);
    CHECK((void *)inv_name != (void *)pMsiDeleteUserDataW);
    CHECK((void *)inv_name != (void *)pMsiSetOfflineContextW);

    // Bind supporting MSI and Advapi32 helpers.
    GET_FN(msi, fn_MsiQueryProductStateW, MsiQueryProductStateW);
    GET_FN(msi, fn_MsiGetProductInfoExW, MsiGetProductInfoExW);
    GET_FN(msi, fn_MsiOpenProductW, MsiOpenProductW);
    GET_FN(msi, fn_MsiGetPropertyW, MsiGetPropertyW);
    GET_FN(msi, fn_MsiCloseHandle, MsiCloseHandle);
    GET_FN(msi, fn_MsiBeginTransactionW, MsiBeginTransactionW);
    GET_FN(msi, fn_MsiEndTransaction, MsiEndTransaction);

    GET_FN(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET_FN(adv, fn_RegOpenKeyExW, RegOpenKeyExW);
    GET_FN(adv, fn_RegSetValueExW, RegSetValueExW);
    GET_FN(adv, fn_RegQueryValueExW, RegQueryValueExW);
    GET_FN(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET_FN(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET_FN(adv, fn_RegCloseKey, RegCloseKey);
    GET_FN(adv, fn_RegSetKeySecurity, RegSetKeySecurity);
    GET_FN(adv, fn_InitializeSecurityDescriptor, InitializeSecurityDescriptor);
    GET_FN(adv, fn_SetSecurityDescriptorDacl, SetSecurityDescriptorDacl);
    GET_FN(adv, fn_OpenProcessToken, OpenProcessToken);
    GET_FN(adv, fn_GetTokenInformation, GetTokenInformation);
    GET_FN(adv, fn_CheckTokenMembership, CheckTokenMembership);

    // -----------------------------------------------------------------------
    // 1. Guard-page (0x4000), PAGE_NOACCESS, and invalid parameter checks
    // -----------------------------------------------------------------------
    BYTE *guard_pair = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    memcpy(guard_pair + PAGE_STRIDE - 8u, "S-1-5-21", 8u);
    LPCSTR noaccess_a = (LPCSTR)(guard_pair + PAGE_STRIDE);
    LPCWSTR noaccess_w = (LPCWSTR)(void *)(guard_pair + PAGE_STRIDE);
    LPCSTR straddle_a = (LPCSTR)(guard_pair + PAGE_STRIDE - 8u);

    CHECK(pMsiDeleteUserDataA(noaccess_a, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiDeleteUserDataA(straddle_a, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiDeleteUserDataW(noaccess_w, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiDeleteUserDataW(L"S-1-5-21-137-1-1-100", noaccess_w, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiDeleteUserDataW(L"S-1-5-21-137-1-1-100", NULL, (LPVOID)(uintptr_t)1) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiDeleteUserDataW(L"S-1-5-18", NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiDeleteUserDataA("S-1-5-21-1\\bad", NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiDeleteUserDataA("", NULL, NULL) == ERROR_INVALID_PARAMETER);

    CHECK(pMsiSetOfflineContextW(2u, noaccess_w) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(3u, noaccess_w) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(4u, noaccess_w) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(2u, L"") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(3u, L"") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(4u, L"") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(4u, L"C:\\Windows\\..\\Windows") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(4u, L"C:\\%SystemRoot%") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(4u, L"Z:\\") == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(4u, L"relative\\dir") == ERROR_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 2. MsiDeleteUserDataW & MsiDeleteUserDataA elevation & preservation checks
    // -----------------------------------------------------------------------
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 2u && tlen < MAX_PATH - 64u);
    if (temp_dir[tlen - 1] != L'\\' && temp_dir[tlen - 1] != L'/') {
        temp_dir[tlen++] = L'\\';
        temp_dir[tlen] = L'\0';
    }

    WCHAR msi_path[MAX_PATH], msp_path[MAX_PATH], mst_path[MAX_PATH];
    CHECK(wjoin3(msi_path, MAX_PATH, temp_dir, L"del137_pkg.msi", NULL));
    CHECK(wjoin3(msp_path, MAX_PATH, temp_dir, L"del137_fix.msp", NULL));
    CHECK(wjoin3(mst_path, MAX_PATH, temp_dir, L"del137_tx.mst", NULL));
    CHECK(write_dummy_file(msi_path, "msi-137"));
    CHECK(write_dummy_file(msp_path, "msp-137"));
    CHECK(write_dummy_file(mst_path, "mst-137"));

    WCHAR shared_dll[MAX_PATH];
    WCHAR shared_marked1[MAX_PATH];
    WCHAR shared_marked2[MAX_PATH];
    CHECK(wjoin3(shared_dll, MAX_PATH, temp_dir, L"shared137.dll", NULL));
    wcscpy(shared_marked1, shared_dll);
    CHECK(shared_marked1[1] == L':');
    shared_marked1[1] = L'?';
    shared_marked2[0] = shared_dll[0];
    shared_marked2[1] = L':';
    shared_marked2[2] = L'\\';
    shared_marked2[3] = L'?';
    wcscpy(shared_marked2 + 4, shared_dll + 3);

    static const LPCWSTR kSharedDllsKey = L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\SharedDLLs";
    static const LPCWSTR kSidW = L"S-1-5-21-13700-9900-1100-5001";
    static const LPCSTR  kSidA = "S-1-5-21-13700-9900-1100-5002";
    static const LPCWSTR kSidAW = L"S-1-5-21-13700-9900-1100-5002";
    static const LPCWSTR kUserRoot1 =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-5001";
    static const LPCWSTR kUserRoot2 =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-5002";

    WCHAR keybuf[320];
    CHECK(reg_create_dw(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kSharedDllsKey, shared_dll, 2u));

    CHECK(wjoin3(keybuf, 320, kUserRoot1, L"\\Components\\11112222333344445555666677778888", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"AAAABBBBCCCCDDDDEEEEFFFF00001111", shared_marked1));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"00000000000000000000000000000000", shared_dll));

    CHECK(wjoin3(keybuf, 320, kUserRoot1, L"\\Patches\\99998888777766665555444433332222", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"LocalPackage", msp_path));

    CHECK(wjoin3(keybuf, 320, kUserRoot1, L"\\Products\\AAAABBBBCCCCDDDDEEEEFFFF00001111\\InstallProperties", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"LocalPackage", msi_path));

    CHECK(wjoin3(keybuf, 320, kUserRoot1, L"\\Products\\AAAABBBBCCCCDDDDEEEEFFFF00001111\\Transforms", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"t1.mst", mst_path));

    CHECK(wjoin3(keybuf, 320, kUserRoot2, L"\\Components\\22223333444455556666777788889999", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"BBBBCCCCDDDDEEEEFFFF000011112222", shared_marked2));

    // Retail non-NULL szProduct returns ERROR_SUCCESS without modifying UserData.
    CHECK(pMsiDeleteUserDataW(kSidW, L"{11111111-2222-3333-4444-555555555555}", NULL) == ERROR_SUCCESS);
    CHECK(reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kUserRoot1));
    CHECK(GetFileAttributesW(msi_path) != INVALID_FILE_ATTRIBUTES);
    DWORD ref_count = 0u;
    CHECK(reg_read_dw(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kSharedDllsKey, shared_dll, &ref_count) && ref_count == 2u);

    static const BYTE kAdminsSid[16] = {
        1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0
    }; // S-1-5-32-544 (BUILTIN\Administrators)
    BOOL is_admin = FALSE;
    CHECK(pCheckTokenMembership(NULL, (PSID)(const void *)kAdminsSid, &is_admin));

    // Odd-aligned (+1 byte) wide SID pointer.
    BYTE raw_sid_w[128];
    memset(raw_sid_w, 0xCC, sizeof(raw_sid_w));
    memcpy(raw_sid_w + 1, kSidW, (wcslen(kSidW) + 1) * sizeof(WCHAR));
    LPCWSTR odd_sid_w = (LPCWSTR)(const void *)(raw_sid_w + 1);

    if (!is_admin) {
        // Standard guest lacks elevation -> destructive teardown MUST fail closed
        // and preserve every file, registry key, and SharedDLLs counter.
        CHECK(pMsiDeleteUserDataW(odd_sid_w, NULL, NULL) == ERROR_ACCESS_DENIED);
        CHECK(pMsiDeleteUserDataA(kSidA, NULL, NULL) == ERROR_ACCESS_DENIED);
        CHECK(reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kUserRoot1));
        CHECK(reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kUserRoot2));
        CHECK(GetFileAttributesW(msi_path) != INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(msp_path) != INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(mst_path) != INVALID_FILE_ATTRIBUTES);
        CHECK(reg_read_dw(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
            HKEY_LOCAL_MACHINE, kSharedDllsKey, shared_dll, &ref_count) && ref_count == 2u);
        pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kUserRoot1);
        pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kUserRoot2);
        DeleteFileW(msi_path);
        DeleteFileW(msp_path);
        DeleteFileW(mst_path);
    } else {
        CHECK(pMsiDeleteUserDataW(odd_sid_w, NULL, NULL) == ERROR_SUCCESS);
        CHECK(!reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kUserRoot1));
        CHECK(GetFileAttributesW(msi_path) == INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(msp_path) == INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(mst_path) == INVALID_FILE_ATTRIBUTES);
        CHECK(reg_read_dw(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
            HKEY_LOCAL_MACHINE, kSharedDllsKey, shared_dll, &ref_count) && ref_count == 1u);

        CHECK(pMsiDeleteUserDataA(kSidA, NULL, NULL) == ERROR_SUCCESS);
        CHECK(!reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kUserRoot2));
        CHECK(reg_read_dw(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
            HKEY_LOCAL_MACHINE, kSharedDllsKey, shared_dll, &ref_count) && ref_count == 0u);
        CHECK(pMsiDeleteUserDataW(kSidAW, NULL, NULL) == ERROR_SUCCESS);
    }

    // -----------------------------------------------------------------------
    // 3. Guest registry ACL preflight & failure preservation checks
    // -----------------------------------------------------------------------
    HANDLE tok = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &tok));
    BYTE tok_buf[128];
    DWORD tok_len = 0;
    CHECK(pGetTokenInformation(tok, TokenUser, tok_buf, sizeof(tok_buf), &tok_len));
    CloseHandle(tok);
    const BYTE *user_sid_ptr = NULL;
    memcpy(&user_sid_ptr, tok_buf, sizeof(user_sid_ptr));
    CHECK(user_sid_ptr != NULL && user_sid_ptr[0] == 1u);
    DWORD user_sid_len = 8u + (DWORD)user_sid_ptr[1] * 4u;
    CHECK(user_sid_len >= 12u && user_sid_len <= 68u);

    static const BYTE kOwnerRightsSid[12] = { 1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0 }; // S-1-3-4
    static const BYTE kEveryoneSid[12]    = { 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0 }; // S-1-1-0

    WCHAR acl_msi[MAX_PATH];
    CHECK(wjoin3(acl_msi, MAX_PATH, temp_dir, L"acl_keep137.msi", NULL));
    CHECK(write_dummy_file(acl_msi, "acl-keep"));
    CHECK(reg_create_dw(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kSharedDllsKey, shared_dll, 3u));

    // ACL Case A: OWNER_RIGHTS(READ_CONTROL) lock with cached .msi & SharedDLL counter ->
    // must return ERROR_ACCESS_DENIED and preserve key, file, and counter.
    static const LPCWSTR kSidAclLock = L"S-1-5-21-13700-9900-1100-6002";
    static const LPCWSTR kRootAclLock =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-6002";
    static const LPCWSTR kLeafAclLock =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-6002\\Products\\22222222222222222222222222222222";
    CHECK(wjoin3(keybuf, 320, kRootAclLock, L"\\Components\\11112222333344445555666677778888", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"22222222222222222222222222222222", shared_marked1));
    CHECK(wjoin3(keybuf, 320, kLeafAclLock, L"\\InstallProperties", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"LocalPackage", acl_msi));
    BYTE dacl_buf[256];
    AceSpec aces_lock[2] = {
        { 0u, READ_CONTROL, kOwnerRightsSid, sizeof(kOwnerRightsSid) },
        { 0u, KEY_READ,     user_sid_ptr,    user_sid_len },
    };
    CHECK(build_explicit_dacl(dacl_buf, sizeof(dacl_buf), aces_lock, 2u));
    CHECK(apply_key_dacl(pRegOpenKeyExW, pRegSetKeySecurity, pRegCloseKey,
        pInitializeSecurityDescriptor, pSetSecurityDescriptorDacl,
        HKEY_LOCAL_MACHINE, kLeafAclLock, dacl_buf));
    CHECK(pMsiDeleteUserDataW(kSidAclLock, NULL, NULL) == ERROR_ACCESS_DENIED);
    CHECK(reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kLeafAclLock));
    CHECK(GetFileAttributesW(acl_msi) != INVALID_FILE_ATTRIBUTES);
    CHECK(reg_read_dw(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kSharedDllsKey, shared_dll, &ref_count) && ref_count == 3u);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kRootAclLock);

    // ACL Case B: explicit DENY(Everyone, DELETE) -> must fail with ERROR_ACCESS_DENIED
    // and preserve key, file, and counter.
    static const LPCWSTR kSidAclDeny = L"S-1-5-21-13700-9900-1100-6003";
    static const LPCWSTR kRootAclDeny =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-6003";
    static const LPCWSTR kLeafAclDeny =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-6003\\Products\\33333333333333333333333333333333";
    CHECK(wjoin3(keybuf, 320, kRootAclDeny, L"\\Components\\11112222333344445555666677778888", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"33333333333333333333333333333333", shared_marked1));
    CHECK(wjoin3(keybuf, 320, kLeafAclDeny, L"\\InstallProperties", NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"LocalPackage", acl_msi));
    AceSpec aces_deny[2] = {
        { 1u, DELETE,         kEveryoneSid, sizeof(kEveryoneSid) },
        { 0u, KEY_ALL_ACCESS, user_sid_ptr, user_sid_len },
    };
    CHECK(build_explicit_dacl(dacl_buf, sizeof(dacl_buf), aces_deny, 2u));
    CHECK(apply_key_dacl(pRegOpenKeyExW, pRegSetKeySecurity, pRegCloseKey,
        pInitializeSecurityDescriptor, pSetSecurityDescriptorDacl,
        HKEY_LOCAL_MACHINE, kLeafAclDeny, dacl_buf));
    CHECK(pMsiDeleteUserDataW(kSidAclDeny, NULL, NULL) == ERROR_ACCESS_DENIED);
    CHECK(reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kLeafAclDeny));
    CHECK(GetFileAttributesW(acl_msi) != INVALID_FILE_ATTRIBUTES);
    CHECK(reg_read_dw(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kSharedDllsKey, shared_dll, &ref_count) && ref_count == 3u);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kRootAclDeny);
    DeleteFileW(acl_msi);

    // -----------------------------------------------------------------------
    // 4. MsiSetOfflineContextW read-only mode, guards & real MSI consumers
    // -----------------------------------------------------------------------
    WCHAR offline_win[MAX_PATH], offline_inst[MAX_PATH];
    WCHAR offline_msi[MAX_PATH], offline_user_msi[MAX_PATH];
    WCHAR missing_dir[MAX_PATH], not_a_dir[MAX_PATH];
    CHECK(wjoin3(offline_win, MAX_PATH, temp_dir, L"OfflineWin137", NULL));
    CHECK(wjoin3(offline_inst, MAX_PATH, offline_win, L"\\Installer", NULL));
    CHECK(wjoin3(offline_msi, MAX_PATH, offline_inst, L"\\offline137.msi", NULL));
    CHECK(wjoin3(offline_user_msi, MAX_PATH, offline_inst, L"\\offline_user137.msi", NULL));
    CHECK(wjoin3(missing_dir, MAX_PATH, temp_dir, L"MissingOfflineDir137", NULL));
    CHECK(wjoin3(not_a_dir, MAX_PATH, temp_dir, L"NotADir137.txt", NULL));

    CreateDirectoryW(offline_win, NULL);
    CreateDirectoryW(offline_inst, NULL);
    CHECK(create_offline_msi(msi, offline_msi));
    CHECK(write_dummy_file(offline_user_msi, "offline-user-msi"));
    CHECK(write_dummy_file(not_a_dir, "not-a-dir"));

    static const LPCWSTR kOffProdGuid = L"{9A137001-4B22-4C33-8D44-5E6F7A8B9C0D}";
    static const LPCWSTR kOffProdPack = L"100731A922B433C4D844E5F6A7B8C9D0";
    static const LPCWSTR kOffSwHive   = L"OfflineGuest137\\SOFTWARE";
    static const LPCWSTR kOffBadHive  = L"OfflineGuest137\\BAD_SW";
    static const LPCWSTR kOffBadRoot  = L"OfflineGuest137\\BAD_SYSROOT";
    static const LPCWSTR kOffUsrHive  = L"OfflineGuest137\\USER";
    static const LPCWSTR kOffSid      = L"S-1-5-21-13700-9900-1100-7001";
    static const LPCWSTR kOnlineSent  =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-7001";

    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kOffBadHive, L"Marker", L"no-systemroot"));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, L"OfflineGuest137\\BAD_SYSROOT\\Microsoft\\Windows NT\\CurrentVersion",
        L"SystemRoot", L"C:\\Windows\\..\\Bad"));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, L"OfflineGuest137\\BAD_SYSROOT\\Classes", NULL, NULL));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, L"OfflineGuest137\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
        L"SystemRoot", L"C:\\Windows"));
    CHECK(wjoin3(keybuf, 320, kOffSwHive, L"\\Classes\\Installer\\Products\\", kOffProdPack));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, keybuf, L"ProductName", L"OfflineGuest137App"));

    WCHAR off_props[320];
    CHECK(wjoin3(off_props, 320,
        L"OfflineGuest137\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\Products\\",
        kOffProdPack, L"\\InstallProperties"));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, off_props, L"LocalPackage", L"C:\\Windows\\Installer\\offline137.msi"));
    CHECK(reg_create_dw(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, off_props, L"WindowsInstaller", 1u));

    WCHAR off_user_props[320];
    CHECK(wjoin3(off_user_props, 320,
        L"OfflineGuest137\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-7001\\Products\\",
        kOffProdPack, L"\\InstallProperties"));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, off_user_props, L"LocalPackage", L"C:\\Windows\\Installer\\offline_user137.msi"));

    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kOffUsrHive, L"Marker", L"offline-user"));
    CHECK(reg_create_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE, kOnlineSent, L"Marker", L"online-keep"));

    // Negative offline configuration & path checks.
    CHECK(pMsiSetOfflineContextW(2u, kOffBadHive) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(2u, kOffBadRoot) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(4u, missing_dir) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(4u, not_a_dir) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiSetOfflineContextW(1u, NULL) == ERROR_FUNCTION_FAILED);

    // Open transaction must block MsiSetOfflineContextW toggling.
    MSIHANDLE tx_h = 0;
    HANDLE tx_ev = NULL;
    CHECK(pMsiBeginTransactionW(L"install137-tx", 0u, &tx_h, &tx_ev) == ERROR_SUCCESS);
    CHECK(tx_h != 0 && tx_ev != NULL);
    CloseHandle(tx_ev);
    CHECK(pMsiSetOfflineContextW(0u, NULL) == ERROR_FUNCTION_NOT_CALLED);
    CHECK(pMsiSetOfflineContextW(1u, NULL) == ERROR_FUNCTION_NOT_CALLED);
    CHECK(pMsiSetOfflineContextW(2u, kOffSwHive) == ERROR_FUNCTION_NOT_CALLED);
    CHECK(pMsiEndTransaction(0u) == ERROR_SUCCESS);
    CHECK(pMsiCloseHandle(tx_h) == ERROR_SUCCESS);

    // Configure offline context using odd-aligned (+1 byte) UTF-16 paths.
    BYTE odd_buf[MAX_PATH * sizeof(WCHAR) + 8u];
    memset(odd_buf, 0xEE, sizeof(odd_buf));
    memcpy(odd_buf + 1, kOffSwHive, (wcslen(kOffSwHive) + 1) * sizeof(WCHAR));
    CHECK(pMsiSetOfflineContextW(2u, (LPCWSTR)(const void *)(odd_buf + 1)) == ERROR_SUCCESS);
    CHECK(pMsiSetOfflineContextW(1u, NULL) == ERROR_FUNCTION_FAILED);

    memcpy(odd_buf + 1, kOffUsrHive, (wcslen(kOffUsrHive) + 1) * sizeof(WCHAR));
    CHECK(pMsiSetOfflineContextW(3u, (LPCWSTR)(const void *)(odd_buf + 1)) == ERROR_SUCCESS);
    CHECK(pMsiSetOfflineContextW(1u, NULL) == ERROR_FUNCTION_FAILED);

    memcpy(odd_buf + 1, offline_win, (wcslen(offline_win) + 1) * sizeof(WCHAR));
    CHECK(pMsiSetOfflineContextW(4u, (LPCWSTR)(const void *)(odd_buf + 1)) == ERROR_SUCCESS);
    CHECK(pMsiSetOfflineContextW(1u, NULL) == ERROR_SUCCESS);

    // Real read-only MSI consumers read from the offline hive and remapped Installer dir.
    CHECK(pMsiQueryProductStateW(kOffProdGuid) == MSI_STATE_DEFAULT);
    WCHAR info_val[128];
    DWORD info_len = 128u;
    CHECK(pMsiGetProductInfoExW(kOffProdGuid, NULL, 4u, L"LocalPackage", info_val, &info_len) == ERROR_SUCCESS);
    CHECK(wcscmp(info_val, L"C:\\Windows\\Installer\\offline137.msi") == 0);

    MSIHANDLE prod_h = 0;
    CHECK(pMsiOpenProductW(kOffProdGuid, &prod_h) == ERROR_SUCCESS);
    CHECK(prod_h != 0);
    WCHAR prop_val[128];
    DWORD prop_len = 128u;
    CHECK(pMsiGetPropertyW(prod_h, L"ProductName", prop_val, &prop_len) == ERROR_SUCCESS);
    CHECK(wcscmp(prop_val, L"OfflineGuest137App") == 0);
    CHECK(pMsiCloseHandle(prod_h) == ERROR_SUCCESS);

    // Offline mode is read-only: MsiDeleteUserDataW must reject teardown and
    // preserve both offline and online cached files and registry keys.
    CHECK(pMsiDeleteUserDataW(kOffSid, NULL, NULL) == ERROR_FUNCTION_NOT_CALLED);
    CHECK(GetFileAttributesW(offline_user_msi) != INVALID_FILE_ATTRIBUTES);
    CHECK(reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE,
        L"OfflineGuest137\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-21-13700-9900-1100-7001"));
    CHECK(reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kOnlineSent));

    // Reset offline context -> offline product disappears and online sentinel remains intact.
    CHECK(pMsiSetOfflineContextW(0u, NULL) == ERROR_SUCCESS);
    CHECK(pMsiQueryProductStateW(kOffProdGuid) == MSI_STATE_UNKNOWN);
    CHECK(reg_key_exists(pRegOpenKeyExW, pRegCloseKey, HKEY_LOCAL_MACHINE, kOnlineSent));

    // Clean up test fixtures.
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kOnlineSent);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, L"OfflineGuest137");
    HKEY h_shared = NULL;
    if (pRegOpenKeyExW(HKEY_LOCAL_MACHINE, kSharedDllsKey, 0, KEY_ALL_ACCESS, &h_shared) == ERROR_SUCCESS) {
        pRegDeleteValueW(h_shared, shared_dll);
        pRegCloseKey(h_shared);
    }
    DeleteFileW(offline_user_msi);
    DeleteFileW(offline_msi);
    DeleteFileW(not_a_dir);
    RemoveDirectoryW(offline_inst);
    RemoveDirectoryW(offline_win);
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(msi));
    puts("PASS zero_install137");
    return 0;
}
