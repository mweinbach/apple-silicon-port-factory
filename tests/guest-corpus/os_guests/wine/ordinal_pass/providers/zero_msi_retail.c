// Dynamic Win64 guest test for verified guest-local msi.dll retail exports:
//   MsiConfigureFeatureFromDescriptorA (#12)
//   MsiConfigureFeatureFromDescriptorW (#13)
//   MsiReinstallFeatureFromDescriptorA (#127)
//   MsiReinstallFeatureFromDescriptorW (#128)
//   MsiGetProductCodeFromPackageCodeA  (#183)
//   MsiGetProductCodeFromPackageCodeW  (#184)
//   MsiQueryFeatureStateFromDescriptorA (#187)
//   MsiQueryFeatureStateFromDescriptorW (#188)
//   QueryInstanceCount                 (#295)
// Cross-checks name+ordinal resolution, withheld stub thunk presence, COM
// factory/lock/automation instance counting, case-insensitive package-code
// lookup with InstanceType==1 filtering, unaligned buffers, and descriptor-
// based feature query/configure/reinstall lifecycles with rollback.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define GET_ORD(lib, type, name, ord) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL); \
    CHECK((void *)p##name == (void *)GetProcAddress((lib), MAKEINTRESOURCEA(ord)))

typedef DWORD MSIHANDLE;
typedef int INSTALLSTATE;

#ifndef ERROR_UNKNOWN_PRODUCT
#define ERROR_UNKNOWN_PRODUCT 1605u
#endif
#ifndef ERROR_UNKNOWN_FEATURE
#define ERROR_UNKNOWN_FEATURE 1606u
#endif

#define MSI_STATE_INVALIDARG  ((INSTALLSTATE)-2)
#define MSI_STATE_UNKNOWN     ((INSTALLSTATE)-1)
#define MSI_STATE_ADVERTISED  ((INSTALLSTATE)1)
#define MSI_STATE_ABSENT      ((INSTALLSTATE)2)
#define MSI_STATE_LOCAL       ((INSTALLSTATE)3)
#define MSI_STATE_DEFAULT     ((INSTALLSTATE)5)

#define MSI_DBOPEN_CREATE     ((LPCWSTR)(uintptr_t)3)

typedef UINT         (WINAPI *fn_MsiConfigureFeatureFromDescriptorA)(LPCSTR, INSTALLSTATE);
typedef UINT         (WINAPI *fn_MsiConfigureFeatureFromDescriptorW)(LPCWSTR, INSTALLSTATE);
typedef UINT         (WINAPI *fn_MsiReinstallFeatureFromDescriptorA)(LPCSTR, DWORD);
typedef UINT         (WINAPI *fn_MsiReinstallFeatureFromDescriptorW)(LPCWSTR, DWORD);
typedef UINT         (WINAPI *fn_MsiGetProductCodeFromPackageCodeA)(LPCSTR, LPSTR);
typedef UINT         (WINAPI *fn_MsiGetProductCodeFromPackageCodeW)(LPCWSTR, LPWSTR);
typedef INSTALLSTATE (WINAPI *fn_MsiQueryFeatureStateFromDescriptorA)(LPCSTR);
typedef INSTALLSTATE (WINAPI *fn_MsiQueryFeatureStateFromDescriptorW)(LPCWSTR);
typedef BOOL         (WINAPI *fn_QueryInstanceCount)(void);

typedef UINT         (WINAPI *fn_MsiDecomposeDescriptorA)(LPCSTR, LPSTR, LPSTR, LPSTR, DWORD *);
typedef UINT         (WINAPI *fn_MsiOpenDatabaseW)(LPCWSTR, LPCWSTR, MSIHANDLE *);
typedef UINT         (WINAPI *fn_MsiDatabaseOpenViewW)(MSIHANDLE, LPCWSTR, MSIHANDLE *);
typedef UINT         (WINAPI *fn_MsiViewExecute)(MSIHANDLE, MSIHANDLE);
typedef UINT         (WINAPI *fn_MsiViewClose)(MSIHANDLE);
typedef UINT         (WINAPI *fn_MsiDatabaseCommit)(MSIHANDLE);
typedef MSIHANDLE    (WINAPI *fn_MsiCreateRecord)(UINT);
typedef UINT         (WINAPI *fn_MsiRecordSetStringW)(MSIHANDLE, UINT, LPCWSTR);
typedef UINT         (WINAPI *fn_MsiRecordSetInteger)(MSIHANDLE, UINT, int);
typedef UINT         (WINAPI *fn_MsiCloseHandle)(MSIHANDLE);
typedef UINT         (WINAPI *fn_MsiBeginTransactionA)(LPCSTR, DWORD, MSIHANDLE *, HANDLE *);
typedef UINT         (WINAPI *fn_MsiEndTransaction)(DWORD);
typedef HRESULT      (WINAPI *fn_DllGetClassObject)(const GUID *, const GUID *, void **);
typedef HRESULT      (WINAPI *fn_DllCanUnloadNow)(void);

typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);

typedef struct MiniUnkVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
} MiniUnkVtbl;
typedef struct MiniUnk {
    const MiniUnkVtbl *lpVtbl;
} MiniUnk;

typedef struct MiniCfVtbl {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *CreateInstance)(void *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(void *, BOOL);
} MiniCfVtbl;
typedef struct MiniCf {
    const MiniCfVtbl *lpVtbl;
} MiniCf;

static const GUID kClsidMsiInstaller = {
    0x000c1090u, 0x0000u, 0x0000u,
    { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID kIidIClassFactory = {
    0x00000001u, 0x0000u, 0x0000u,
    { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID kIidIDispatch = {
    0x00020400u, 0x0000u, 0x0000u,
    { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};

static const char kMsiB85[] =
    "!$%&'()*+,-.0123456789=?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_`abcdefghijklmnopqrstuvwxyz{}~";
_Static_assert(sizeof(kMsiB85) == 86, "MSI base-85 alphabet");

static void encode_guid_b85(const GUID *g, char out[21]) {
    uint8_t bytes[16];
    memcpy(bytes, g, 16);
    for (int chunk = 0; chunk < 4; chunk++) {
        uint32_t v = ((uint32_t)bytes[chunk * 4 + 0])
                   | ((uint32_t)bytes[chunk * 4 + 1] << 8)
                   | ((uint32_t)bytes[chunk * 4 + 2] << 16)
                   | ((uint32_t)bytes[chunk * 4 + 3] << 24);
        for (int k = 0; k < 5; k++) {
            out[chunk * 5 + k] = kMsiB85[v % 85u];
            v /= 85u;
        }
    }
    out[20] = '\0';
}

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

static void ascii_to_wide(const char *src, WCHAR *dst, size_t cap) {
    size_t i = 0;
    while (src[i] != '\0' && i + 1 < cap) {
        dst[i] = (WCHAR)(unsigned char)src[i];
        i++;
    }
    dst[i] = L'\0';
}

static int exec_sql(
    fn_MsiDatabaseOpenViewW pOpenView,
    fn_MsiViewExecute pExec,
    fn_MsiViewClose pViewClose,
    fn_MsiCloseHandle pClose,
    MSIHANDLE db,
    LPCWSTR sql,
    MSIHANDLE params
) {
    MSIHANDLE view = 0;
    if (pOpenView(db, sql, &view) != ERROR_SUCCESS) return 0;
    UINT rc = pExec(view, params);
    pViewClose(view);
    pClose(view);
    return rc == ERROR_SUCCESS;
}

static int create_test_msi(
    HMODULE msi,
    LPCWSTR path,
    LPCWSTR product_code,
    int multi_feature
) {
    fn_MsiOpenDatabaseW pMsiOpenDatabaseW = (fn_MsiOpenDatabaseW)(void *)GetProcAddress(msi, "MsiOpenDatabaseW");
    fn_MsiDatabaseOpenViewW pMsiDatabaseOpenViewW = (fn_MsiDatabaseOpenViewW)(void *)GetProcAddress(msi, "MsiDatabaseOpenViewW");
    fn_MsiViewExecute pMsiViewExecute = (fn_MsiViewExecute)(void *)GetProcAddress(msi, "MsiViewExecute");
    fn_MsiViewClose pMsiViewClose = (fn_MsiViewClose)(void *)GetProcAddress(msi, "MsiViewClose");
    fn_MsiDatabaseCommit pMsiDatabaseCommit = (fn_MsiDatabaseCommit)(void *)GetProcAddress(msi, "MsiDatabaseCommit");
    fn_MsiCreateRecord pMsiCreateRecord = (fn_MsiCreateRecord)(void *)GetProcAddress(msi, "MsiCreateRecord");
    fn_MsiRecordSetStringW pMsiRecordSetStringW = (fn_MsiRecordSetStringW)(void *)GetProcAddress(msi, "MsiRecordSetStringW");
    fn_MsiRecordSetInteger pMsiRecordSetInteger = (fn_MsiRecordSetInteger)(void *)GetProcAddress(msi, "MsiRecordSetInteger");
    fn_MsiCloseHandle pMsiCloseHandle = (fn_MsiCloseHandle)(void *)GetProcAddress(msi, "MsiCloseHandle");
    if (!pMsiOpenDatabaseW || !pMsiDatabaseOpenViewW || !pMsiViewExecute || !pMsiViewClose
        || !pMsiDatabaseCommit || !pMsiCreateRecord || !pMsiRecordSetStringW
        || !pMsiRecordSetInteger || !pMsiCloseHandle) {
        return 0;
    }

    DeleteFileW(path);
    MSIHANDLE db = 0;
    if (pMsiOpenDatabaseW(path, MSI_DBOPEN_CREATE, &db) != ERROR_SUCCESS) return 0;

    if (!exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
            L"CREATE TABLE Property (Property CHAR(72) NOT NULL, Value CHAR(0) NOT NULL PRIMARY KEY Property)", 0)) {
        pMsiCloseHandle(db);
        return 0;
    }
    if (!exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
            L"CREATE TABLE Feature (Feature CHAR(38) NOT NULL, Feature_Parent CHAR(38), Level SHORT NOT NULL, Attributes SHORT NOT NULL PRIMARY KEY Feature)", 0)) {
        pMsiCloseHandle(db);
        return 0;
    }
    if (!exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
            L"CREATE TABLE Directory (Directory CHAR(72) NOT NULL, Directory_Parent CHAR(72), DefaultDir CHAR(255) NOT NULL PRIMARY KEY Directory)", 0)) {
        pMsiCloseHandle(db);
        return 0;
    }

    MSIHANDLE rec = pMsiCreateRecord(2);
    if (!rec) { pMsiCloseHandle(db); return 0; }
    pMsiRecordSetStringW(rec, 1, L"ProductCode");
    pMsiRecordSetStringW(rec, 2, product_code);
    int ok = exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
        L"INSERT INTO Property (Property, Value) VALUES (?, ?)", rec);
    pMsiRecordSetStringW(rec, 1, L"TARGETDIR");
    pMsiRecordSetStringW(rec, 2, L"C:\\");
    ok = ok && exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
        L"INSERT INTO Property (Property, Value) VALUES (?, ?)", rec);
    pMsiCloseHandle(rec);

    MSIHANDLE drec = pMsiCreateRecord(3);
    if (!drec) { pMsiCloseHandle(db); return 0; }
    pMsiRecordSetStringW(drec, 1, L"TARGETDIR");
    pMsiRecordSetStringW(drec, 3, L"SourceDir");
    ok = ok && exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
        L"INSERT INTO Directory (Directory, Directory_Parent, DefaultDir) VALUES (?, ?, ?)", drec);
    pMsiCloseHandle(drec);

    if (multi_feature) {
        MSIHANDLE f1 = pMsiCreateRecord(4);
        pMsiRecordSetStringW(f1, 1, L"Tree");
        pMsiRecordSetInteger(f1, 3, 1);
        pMsiRecordSetInteger(f1, 4, 0);
        ok = ok && exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
            L"INSERT INTO Feature (Feature, Feature_Parent, Level, Attributes) VALUES (?, ?, ?, ?)", f1);
        pMsiCloseHandle(f1);

        MSIHANDLE f2 = pMsiCreateRecord(4);
        pMsiRecordSetStringW(f2, 1, L"Leaf");
        pMsiRecordSetStringW(f2, 2, L"Tree");
        pMsiRecordSetInteger(f2, 3, 1);
        pMsiRecordSetInteger(f2, 4, 0);
        ok = ok && exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
            L"INSERT INTO Feature (Feature, Feature_Parent, Level, Attributes) VALUES (?, ?, ?, ?)", f2);
        pMsiCloseHandle(f2);
    } else {
        MSIHANDLE f1 = pMsiCreateRecord(4);
        pMsiRecordSetStringW(f1, 1, L"Solo");
        pMsiRecordSetInteger(f1, 3, 1);
        pMsiRecordSetInteger(f1, 4, 0);
        ok = ok && exec_sql(pMsiDatabaseOpenViewW, pMsiViewExecute, pMsiViewClose, pMsiCloseHandle, db,
            L"INSERT INTO Feature (Feature, Feature_Parent, Level, Attributes) VALUES (?, ?, ?, ?)", f1);
        pMsiCloseHandle(f1);
    }

    ok = ok && (pMsiDatabaseCommit(db) == ERROR_SUCCESS);
    pMsiCloseHandle(db);
    return ok;
}

static int reg_set_sz(fn_RegSetValueExW pSet, HKEY k, LPCWSTR name, LPCWSTR val) {
    DWORD bytes = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
    return pSet(k, name, 0, REG_SZ, (const BYTE *)val, bytes) == ERROR_SUCCESS;
}

static int reg_set_dw(fn_RegSetValueExW pSet, HKEY k, LPCWSTR name, DWORD val) {
    return pSet(k, name, 0, REG_DWORD, (const BYTE *)&val, sizeof(val)) == ERROR_SUCCESS;
}

static int register_machine_product(
    HMODULE adv,
    LPCWSTR packed_prod,
    LPCWSTR packed_pkg,
    LPCWSTR local_msi,
    int set_instance_type,
    DWORD instance_type
) {
    fn_RegCreateKeyExW pRegCreateKeyExW = (fn_RegCreateKeyExW)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    fn_RegSetValueExW pRegSetValueExW = (fn_RegSetValueExW)(void *)GetProcAddress(adv, "RegSetValueExW");
    fn_RegCloseKey pRegCloseKey = (fn_RegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");
    if (!pRegCreateKeyExW || !pRegSetValueExW || !pRegCloseKey) return 0;

    WCHAR key_pub[256];
    WCHAR key_props[256];
    if (!wjoin3(key_pub, 256, L"Software\\Classes\\Installer\\Products\\", packed_prod, NULL)) return 0;
    if (!wjoin3(key_props, 256,
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\Products\\",
            packed_prod, L"\\InstallProperties")) {
        return 0;
    }

    HKEY h_pub = NULL;
    HKEY h_props = NULL;
    if (pRegCreateKeyExW(HKEY_LOCAL_MACHINE, key_pub, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_pub, NULL) != ERROR_SUCCESS) {
        return 0;
    }
    int ok = reg_set_sz(pRegSetValueExW, h_pub, L"PackageCode", packed_pkg);
    if (set_instance_type) {
        ok = ok && reg_set_dw(pRegSetValueExW, h_pub, L"InstanceType", instance_type);
    }
    pRegCloseKey(h_pub);

    if (!ok) return 0;
    if (pRegCreateKeyExW(HKEY_LOCAL_MACHINE, key_props, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_props, NULL) != ERROR_SUCCESS) {
        return 0;
    }
    ok = reg_set_sz(pRegSetValueExW, h_props, L"LocalPackage", local_msi)
      && reg_set_dw(pRegSetValueExW, h_props, L"WindowsInstaller", 1u);
    pRegCloseKey(h_props);
    return ok;
}

static void unregister_machine_product(HMODULE adv, LPCWSTR packed_prod) {
    fn_RegDeleteKeyW pDel = (fn_RegDeleteKeyW)(void *)GetProcAddress(adv, "RegDeleteKeyW");
    if (!pDel) return;
    WCHAR buf[256];
    if (wjoin3(buf, 256,
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\Products\\",
            packed_prod, L"\\InstallProperties")) {
        pDel(HKEY_LOCAL_MACHINE, buf);
    }
    if (wjoin3(buf, 256,
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\Products\\",
            packed_prod, NULL)) {
        pDel(HKEY_LOCAL_MACHINE, buf);
    }
    if (wjoin3(buf, 256, L"Software\\Classes\\Installer\\Products\\", packed_prod, NULL)) {
        pDel(HKEY_LOCAL_MACHINE, buf);
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(k32 != NULL && adv != NULL && msi != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(msi));

    GET_ORD(msi, fn_MsiConfigureFeatureFromDescriptorA, MsiConfigureFeatureFromDescriptorA, 12);
    GET_ORD(msi, fn_MsiConfigureFeatureFromDescriptorW, MsiConfigureFeatureFromDescriptorW, 13);
    GET_ORD(msi, fn_MsiReinstallFeatureFromDescriptorA, MsiReinstallFeatureFromDescriptorA, 127);
    GET_ORD(msi, fn_MsiReinstallFeatureFromDescriptorW, MsiReinstallFeatureFromDescriptorW, 128);
    GET_ORD(msi, fn_MsiGetProductCodeFromPackageCodeA, MsiGetProductCodeFromPackageCodeA, 183);
    GET_ORD(msi, fn_MsiGetProductCodeFromPackageCodeW, MsiGetProductCodeFromPackageCodeW, 184);
    GET_ORD(msi, fn_MsiQueryFeatureStateFromDescriptorA, MsiQueryFeatureStateFromDescriptorA, 187);
    GET_ORD(msi, fn_MsiQueryFeatureStateFromDescriptorW, MsiQueryFeatureStateFromDescriptorW, 188);
    GET_ORD(msi, fn_QueryInstanceCount, QueryInstanceCount, 295);

    GET(msi, fn_MsiDecomposeDescriptorA, MsiDecomposeDescriptorA);
    GET(msi, fn_MsiBeginTransactionA, MsiBeginTransactionA);
    GET(msi, fn_MsiEndTransaction, MsiEndTransaction);
    GET(msi, fn_MsiCloseHandle, MsiCloseHandle);
    GET(msi, fn_DllGetClassObject, DllGetClassObject);
    GET(msi, fn_DllCanUnloadNow, DllCanUnloadNow);

    /* Related providers resolve by both name and ordinal. */
    const struct { const char *name; WORD ord; } related[] = {
        { "MsiInvalidateFeatureCache", 191 },
        { "MsiDeleteUserDataA",        233 },
        { "MsiDeleteUserDataW",        234 },
        { "MsiSetOfflineContextW",     288 },
    };
    for (size_t i = 0; i < sizeof(related) / sizeof(related[0]); i++) {
        FARPROC by_name = GetProcAddress(msi, related[i].name);
        FARPROC by_ord = GetProcAddress(msi, MAKEINTRESOURCEA(related[i].ord));
        CHECK(by_name != NULL && by_name == by_ord);
        CHECK((void *)by_name != (void *)pQueryInstanceCount);
        CHECK((void *)by_name != (void *)pMsiConfigureFeatureFromDescriptorW);
        CHECK((void *)by_name != (void *)pMsiGetProductCodeFromPackageCodeW);
    }

    /* 1. QueryInstanceCount lifecycle across COM factory, automation object, and LockServer. */
    CHECK(pDllCanUnloadNow() == S_OK);
    CHECK(pQueryInstanceCount() == 0);

    MiniCf *cf = NULL;
    CHECK(pDllGetClassObject(&kClsidMsiInstaller, &kIidIClassFactory, (void **)&cf) == S_OK);
    CHECK(cf != NULL);
    CHECK(pQueryInstanceCount() == 1);
    CHECK(pDllCanUnloadNow() == S_FALSE);

    MiniUnk *disp = NULL;
    CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &kIidIDispatch, (void **)&disp) == S_OK);
    CHECK(disp != NULL);
    cf->lpVtbl->Release(cf);
    cf = NULL;
    CHECK(pQueryInstanceCount() == 1);
    CHECK(pDllCanUnloadNow() == S_FALSE);

    disp->lpVtbl->Release(disp);
    disp = NULL;
    CHECK(pQueryInstanceCount() == 0);
    CHECK(pDllCanUnloadNow() == S_OK);

    CHECK(pDllGetClassObject(&kClsidMsiInstaller, &kIidIClassFactory, (void **)&cf) == S_OK);
    CHECK(cf->lpVtbl->LockServer(cf, TRUE) == S_OK);
    cf->lpVtbl->Release(cf);
    cf = NULL;
    CHECK(pQueryInstanceCount() == 1);
    CHECK(pDllCanUnloadNow() == S_FALSE);

    CHECK(pDllGetClassObject(&kClsidMsiInstaller, &kIidIClassFactory, (void **)&cf) == S_OK);
    CHECK(cf->lpVtbl->LockServer(cf, FALSE) == S_OK);
    cf->lpVtbl->Release(cf);
    cf = NULL;
    CHECK(pQueryInstanceCount() == 0);
    CHECK(pDllCanUnloadNow() == S_OK);

    /* 2. Build real temporary MSI packages & guest registrations. */
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 40);
    if (temp_dir[tlen - 1] != L'\\' && temp_dir[tlen - 1] != L'/') {
        temp_dir[tlen++] = L'\\';
        temp_dir[tlen] = L'\0';
    }
    WCHAR multi_msi[MAX_PATH];
    WCHAR solo_msi[MAX_PATH];
    CHECK(wjoin3(multi_msi, MAX_PATH, temp_dir, L"zero_msi_retail_multi.msi", NULL));
    CHECK(wjoin3(solo_msi, MAX_PATH, temp_dir, L"zero_msi_retail_solo.msi", NULL));

    /* Distinct GUIDs matching packed forms below:
       PROD_MULTI:     {7C18E24A-9B31-4D52-8A16-3E9F4C2B1D80} -> A42E81C713B925D4A861E3F9C4B2D108
       PROD_SOLO:      {8E29F35B-AC42-4E63-9B27-4FA05D3C2E91} -> B53F92E824CA36E4B972F40AD5C3E219
       PROD_INST:      {1A000001-9B31-4D52-8A16-3E9F4C2B1D80} -> 100000A113B925D4A861E3F9C4B2D108
       PROD_INST_ONLY: {1B000002-9B31-4D52-8A16-3E9F4C2B1D80} -> 200000B113B925D4A861E3F9C4B2D108
       PKG_SHARED:     {5D41A90E-2C73-4F81-9E24-6B18D3A7C592} -> E09A14D537C218F4E942B6813D7A5C29
       PKG_INST_ONLY:  {6E52BA1F-3D84-4092-AF35-7C29E4B8D6A3} -> F1AB25E648D32904FA53C7924E8B6D3A
       PKG_SOLO:       {4C3098FD-1B62-4E70-8D13-5A07C296B481} -> DF8903C426B107E4D831A5702C694B18
    */
    const char *kProdMultiA = "{7C18E24A-9B31-4D52-8A16-3E9F4C2B1D80}";
    const WCHAR *kProdMultiW = L"{7C18E24A-9B31-4D52-8A16-3E9F4C2B1D80}";
    const WCHAR *kProdSoloW = L"{8E29F35B-AC42-4E63-9B27-4FA05D3C2E91}";

    const WCHAR *kPackMulti = L"A42E81C713B925D4A861E3F9C4B2D108";
    const WCHAR *kPackSolo  = L"B53F92E824CA36E4B972F40AD5C3E219";
    const WCHAR *kPackInst  = L"100000A113B925D4A861E3F9C4B2D108";
    const WCHAR *kPackInstOnly = L"200000B113B925D4A861E3F9C4B2D108";

    const WCHAR *kPackPkgShared = L"E09A14D537C218F4E942B6813D7A5C29";
    const WCHAR *kPackPkgInstOnly = L"F1AB25E648D32904FA53C7924E8B6D3A";
    const WCHAR *kPackPkgSolo = L"DF8903C426B107E4D831A5702C694B18";

    const GUID gMulti = { 0x7C18E24Au, 0x9B31u, 0x4D52u, { 0x8A, 0x16, 0x3E, 0x9F, 0x4C, 0x2B, 0x1D, 0x80 } };
    const GUID gSolo  = { 0x8E29F35Bu, 0xAC42u, 0x4E63u, { 0x9B, 0x27, 0x4F, 0xA0, 0x5D, 0x3C, 0x2E, 0x91 } };
    const GUID gUnk   = { 0x9F3A046Cu, 0xBD53u, 0x4F74u, { 0xAC, 0x38, 0x50, 0xB1, 0x6E, 0x4D, 0x3F, 0xA2 } };
    const GUID gComp  = { 0xC4D5E6F7u, 0x1234u, 0x4567u, { 0x89, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67 } };

    CHECK(create_test_msi(msi, multi_msi, kProdMultiW, 1));
    CHECK(create_test_msi(msi, solo_msi, kProdSoloW, 0));

    CHECK(register_machine_product(adv, kPackInst, kPackPkgShared, multi_msi, 1, 1u));
    CHECK(register_machine_product(adv, kPackMulti, kPackPkgShared, multi_msi, 1, 0u));
    CHECK(register_machine_product(adv, kPackInstOnly, kPackPkgInstOnly, multi_msi, 1, 1u));
    CHECK(register_machine_product(adv, kPackSolo, kPackPkgSolo, solo_msi, 0, 0u));

    /* 3. MsiGetProductCodeFromPackageCodeA / W positive & negative checks. */
    char out_a[39];
    WCHAR out_w[39];
    memset(out_a, 0x5A, sizeof(out_a));
    for (size_t i = 0; i < 39; i++) out_w[i] = 0x5A5Au;

    CHECK(pMsiGetProductCodeFromPackageCodeA(NULL, out_a) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiGetProductCodeFromPackageCodeA("{5D41A90E-2C73-4F81-9E24-6B18D3A7C592}", NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiGetProductCodeFromPackageCodeW(NULL, out_w) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiGetProductCodeFromPackageCodeW(L"{5D41A90E-2C73-4F81-9E24-6B18D3A7C592}", NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiGetProductCodeFromPackageCodeA("{SHORT}", out_a) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiGetProductCodeFromPackageCodeW(L"{5D41A90E-2C73-4F81-9E24-6B18D3A7C592}X", out_w) == ERROR_INVALID_PARAMETER);

    /* Unknown 38-char code & InstanceType=1-only package code return ERROR_UNKNOWN_PRODUCT
       without clobbering the caller buffer. */
    CHECK(pMsiGetProductCodeFromPackageCodeA("{7F63CB20-4E95-41A3-B046-8D3AF5C9E7B4}", out_a) == ERROR_UNKNOWN_PRODUCT);
    for (size_t i = 0; i < 39; i++) CHECK((unsigned char)out_a[i] == 0x5Au);
    CHECK(pMsiGetProductCodeFromPackageCodeW(L"{6E52BA1F-3D84-4092-AF35-7C29E4B8D6A3}", out_w) == ERROR_UNKNOWN_PRODUCT);
    for (size_t i = 0; i < 39; i++) CHECK(out_w[i] == 0x5A5Au);

    /* Positive A (lowercase case-insensitive match, skipping InstanceType==1). */
    CHECK(pMsiGetProductCodeFromPackageCodeA("{5d41a90e-2c73-4f81-9e24-6b18d3a7c592}", out_a) == ERROR_SUCCESS);
    CHECK(strcmp(out_a, kProdMultiA) == 0);

    /* Positive W into unaligned output buffer at offset +1. */
    BYTE raw_prod_w[39 * sizeof(WCHAR) + 4];
    memset(raw_prod_w, 0xCC, sizeof(raw_prod_w));
    WCHAR *unaligned_prod_w = (WCHAR *)(void *)(raw_prod_w + 1);
    CHECK(pMsiGetProductCodeFromPackageCodeW(L"{5d41a90e-2c73-4f81-9e24-6b18d3a7c592}", unaligned_prod_w) == ERROR_SUCCESS);
    memcpy(out_w, unaligned_prod_w, sizeof(out_w));
    CHECK(wcscmp(out_w, kProdMultiW) == 0);

    /* 4. Descriptor-based feature query / configure / reinstall checks. */
    char b85_multi[21], b85_solo[21], b85_unk[21], b85_comp[21];
    encode_guid_b85(&gMulti, b85_multi);
    encode_guid_b85(&gSolo, b85_solo);
    encode_guid_b85(&gUnk, b85_unk);
    encode_guid_b85(&gComp, b85_comp);

    char desc_tree_a[96];
    char desc_leaf_a[96];
    char desc_solo_named_a[96];
    char desc_solo_elided_a[40];
    char desc_multi_elided_a[40];
    char desc_unk_a[64];
    _snprintf(desc_tree_a, sizeof(desc_tree_a), "%sTree>%s", b85_multi, b85_comp);
    _snprintf(desc_leaf_a, sizeof(desc_leaf_a), "|%sLeaf< /arg", b85_multi);
    _snprintf(desc_solo_named_a, sizeof(desc_solo_named_a), "%sSolo>%s /tail", b85_solo, b85_comp);
    _snprintf(desc_solo_elided_a, sizeof(desc_solo_elided_a), "%s<", b85_solo);
    _snprintf(desc_multi_elided_a, sizeof(desc_multi_elided_a), "%s<", b85_multi);
    _snprintf(desc_unk_a, sizeof(desc_unk_a), "%sTree<", b85_unk);

    /* Cross-check our base-85 encoder against MsiDecomposeDescriptorA. */
    char dec_prod[40] = { 0 }, dec_feat[40] = { 0 }, dec_comp[40] = { 0 };
    DWORD dec_used = 0;
    CHECK(pMsiDecomposeDescriptorA(desc_tree_a, dec_prod, dec_feat, dec_comp, &dec_used) == ERROR_SUCCESS);
    CHECK(strcmp(dec_prod, kProdMultiA) == 0);
    CHECK(strcmp(dec_feat, "Tree") == 0);
    CHECK(dec_used == 45u);

    WCHAR desc_leaf_w[96];
    WCHAR desc_solo_elided_w[40];
    WCHAR desc_unk_w[64];
    ascii_to_wide(desc_leaf_a, desc_leaf_w, 96);
    ascii_to_wide(desc_solo_elided_a, desc_solo_elided_w, 40);
    ascii_to_wide(desc_unk_a, desc_unk_w, 64);

    /* Negative descriptor validation checks. */
    CHECK(pMsiConfigureFeatureFromDescriptorA(NULL, MSI_STATE_LOCAL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiConfigureFeatureFromDescriptorW(NULL, MSI_STATE_LOCAL) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiReinstallFeatureFromDescriptorA("short", 2u) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiReinstallFeatureFromDescriptorW(L"short", 2u) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiQueryFeatureStateFromDescriptorA(NULL) == MSI_STATE_INVALIDARG);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(NULL) == MSI_STATE_INVALIDARG);
    CHECK(pMsiConfigureFeatureFromDescriptorA(desc_tree_a, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiReinstallFeatureFromDescriptorW(desc_leaf_w, 0x800u) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiConfigureFeatureFromDescriptorW(desc_unk_w, MSI_STATE_LOCAL) == ERROR_UNKNOWN_PRODUCT);
    CHECK(pMsiReinstallFeatureFromDescriptorW(desc_unk_w, 2u) == ERROR_UNKNOWN_PRODUCT);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(desc_unk_w) == MSI_STATE_UNKNOWN);

    /* Wrap feature state mutations in a transaction so rollback leaves registry clean. */
    MSIHANDLE tx = 0;
    HANDLE ev = NULL;
    CHECK(pMsiBeginTransactionA("zero_msi_retail", 0, &tx, &ev) == ERROR_SUCCESS);
    CHECK(tx != 0);

    CHECK(pMsiConfigureFeatureFromDescriptorA(desc_tree_a, MSI_STATE_DEFAULT) == ERROR_SUCCESS);
    CHECK(pMsiQueryFeatureStateFromDescriptorA(desc_tree_a) == MSI_STATE_LOCAL);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(desc_leaf_w) == MSI_STATE_LOCAL);

    /* Unaligned wide descriptor read for query & reinstall. */
    BYTE raw_desc_w[sizeof(desc_leaf_w) + 4];
    memset(raw_desc_w, 0xAA, sizeof(raw_desc_w));
    memcpy(raw_desc_w + 1, desc_leaf_w, (wcslen(desc_leaf_w) + 1) * sizeof(WCHAR));
    LPCWSTR unaligned_leaf_w = (LPCWSTR)(const void *)(raw_desc_w + 1);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(unaligned_leaf_w) == MSI_STATE_LOCAL);
    CHECK(pMsiReinstallFeatureFromDescriptorW(unaligned_leaf_w, 2u) == ERROR_SUCCESS);

    /* Multi-feature product rejects elided feature descriptor. */
    CHECK(pMsiQueryFeatureStateFromDescriptorA(desc_multi_elided_a) == MSI_STATE_INVALIDARG);
    CHECK(pMsiConfigureFeatureFromDescriptorA(desc_multi_elided_a, MSI_STATE_ABSENT) == ERROR_INVALID_PARAMETER);

    /* Transition Leaf -> ABSENT, verify query & reinstall failure on absent feature. */
    CHECK(pMsiConfigureFeatureFromDescriptorW(desc_leaf_w, MSI_STATE_ABSENT) == ERROR_SUCCESS);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(desc_leaf_w) == MSI_STATE_ABSENT);
    CHECK(pMsiReinstallFeatureFromDescriptorW(desc_leaf_w, 2u) == ERROR_UNKNOWN_FEATURE);

    /* Transition Tree -> ADVERTISED. */
    CHECK(pMsiConfigureFeatureFromDescriptorA(desc_tree_a, MSI_STATE_ADVERTISED) == ERROR_SUCCESS);
    CHECK(pMsiQueryFeatureStateFromDescriptorA(desc_tree_a) == MSI_STATE_ADVERTISED);

    /* Single-feature product: explicit configure, then elided-feature query/configure/reinstall. */
    CHECK(pMsiConfigureFeatureFromDescriptorA(desc_solo_named_a, MSI_STATE_DEFAULT) == ERROR_SUCCESS);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(desc_solo_elided_w) == MSI_STATE_LOCAL);
    CHECK(pMsiReinstallFeatureFromDescriptorA(desc_solo_named_a, 2u) == ERROR_SUCCESS);
    CHECK(pMsiConfigureFeatureFromDescriptorW(desc_solo_elided_w, MSI_STATE_ADVERTISED) == ERROR_SUCCESS);
    CHECK(pMsiQueryFeatureStateFromDescriptorW(desc_solo_elided_w) == MSI_STATE_ADVERTISED);

    CHECK(pMsiEndTransaction(0) == ERROR_SUCCESS);
    CHECK(pMsiCloseHandle(tx) == ERROR_SUCCESS);
    if (ev != NULL) CHECK(CloseHandle(ev));

    /* Clean up guest registry fixtures and temporary MSI files. */
    unregister_machine_product(adv, kPackSolo);
    unregister_machine_product(adv, kPackInstOnly);
    unregister_machine_product(adv, kPackMulti);
    unregister_machine_product(adv, kPackInst);
    DeleteFileW(multi_msi);
    DeleteFileW(solo_msi);

    CHECK(FreeLibrary(msi));
    CHECK(FreeLibrary(adv));
    puts("PASS zero_msi_retail");
    return 0;
}
