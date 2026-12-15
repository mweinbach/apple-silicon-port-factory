// Dynamic Win64 guest test for retail-verified guest-local cfgmgr32.dll exports:
//   - CM_Add_Driver_PackageW       (Win11 ord #11, RVA 0x22aa0, x86 @40)
//   - CM_Add_Driver_Package_ExW    (Win11 ord #12, RVA 0x27180, x86 @44)
//   - CM_Delete_Driver_PackageW    (Win11 ord #38, RVA 0x272a0, x86 @24)
//   - CM_Delete_Driver_Package_ExW (Win11 ord #39, RVA 0x27390, x86 @28)
// Exercises live SetupAPI OEM INF & DriverStore\FileRepository roundtrip
// (DriverStoreFindDriverPackageW, SetupGetInfDriverStoreLocationW,
// SetupCopyOEMInfW, DriverStoreEnumDriverPackageW), idempotent re-add,
// unaligned (+1) wide paths/outputs/lengths/statuses, LastError preservation,
// live/disconnected/bogus HMACHINE handling, AMD64-only enforcement,
// unsupported retail add-flag rejection, cataloged request rejection,
// unowned lookalike package ownership protection, bare-leaf InfPath non-match,
// delete directory-not-empty rollback guard, active synthetic guest device
// in-use enforcement + SUOI_FORCEDELETE, host/Z:/non-C:/UNC/device/traversal/
// inbox/live-host-display-device prohibitions, retail validation order, and
// PAGE_READONLY/PAGE_NOACCESS pointer safety.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <setupapi.h>

#define BIND(mod, name, type)                                \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define CR_SUCCESS         0x00u
#define CR_INVALID_POINTER 0x03u
#define CR_FAILURE         0x13u
#define CR_BUFFER_SMALL    0x1Au
#define CR_INVALID_DATA    0x1Fu

#define ARCH_INTEL 0u
#define ARCH_ARM   5u
#define ARCH_IA64  6u
#define ARCH_AMD64 9u
#define ARCH_ARM64 12u

#define G_FLAG_SKIP_TEMP_COPY   0x0001u
#define G_FLAG_NON_INTERACTIVE  0x0008u
#define G_FLAG_REPAIR           0x0020u
#define G_FLAG_UNSUPPORTED_BIT  0x0400u
#define G_FLAG_UNKNOWN_BIT      0x00020000u
#define G_SUOI_FORCEDELETE      0x00000001u

#define G_DIGCF_PRESENT         0x00000002u
#define G_SPDRP_HARDWAREID      0x00000001u
#define G_SP_COPY_REPLACEONLY   0x00000002u

#define G_ERROR_NOT_OEM_INF     0xE000023Cu
#define G_ERROR_INF_IN_USE      0xE000023Du
#define G_HRESULT_NOT_FOUND     ((HRESULT)0x80070490u)

#define PAGE_STRIDE 0x4000u

typedef struct {
    DWORD Flags;
    USHORT ProcessorArchitecture;
    WCHAR LocaleName[85];
    WCHAR PublishedInfName[260];
} DRIVERSTORE_INFO_W;

_Static_assert(sizeof(DRIVERSTORE_INFO_W) == 0x2b8, "DRIVERSTORE_INFO_W size");
_Static_assert(offsetof(DRIVERSTORE_INFO_W, ProcessorArchitecture) == 0x004, "W arch offset");
_Static_assert(offsetof(DRIVERSTORE_INFO_W, LocaleName) == 0x006, "W locale offset");
_Static_assert(offsetof(DRIVERSTORE_INFO_W, PublishedInfName) == 0x0b0, "W published offset");

typedef BOOL (CALLBACK *DriverStoreEnumCbWFn)(LPCWSTR, const DRIVERSTORE_INFO_W *, PVOID);

typedef DWORD (WINAPI *CM_Add_Driver_PackageWFn)(
    LPCWSTR, LPCWSTR, USHORT, LPCWSTR, UINT64, LPWSTR, PULONG, PDWORD, ULONG);
typedef DWORD (WINAPI *CM_Add_Driver_Package_ExWFn)(
    LPCWSTR, LPCWSTR, USHORT, LPCWSTR, UINT64, LPWSTR, PULONG, PDWORD, ULONG, HANDLE);
typedef DWORD (WINAPI *CM_Delete_Driver_PackageWFn)(
    LPCWSTR, LPCWSTR, UINT64, PDWORD, ULONG);
typedef DWORD (WINAPI *CM_Delete_Driver_Package_ExWFn)(
    LPCWSTR, LPCWSTR, UINT64, PDWORD, ULONG, HANDLE);
typedef DWORD (WINAPI *CM_Connect_MachineWFn)(LPCWSTR, PHANDLE);
typedef DWORD (WINAPI *CM_Disconnect_MachineFn)(HANDLE);

typedef HRESULT (WINAPI *DriverStoreFindDriverPackageWFn)(
    LPCWSTR, LPCVOID, LPCVOID, USHORT, LPCVOID, LPWSTR, PDWORD);
typedef HRESULT (WINAPI *DriverStoreEnumDriverPackageWFn)(DriverStoreEnumCbWFn, PVOID);
typedef BOOL (WINAPI *SetupGetInfDriverStoreLocationWFn)(
    LPCWSTR, LPCVOID, LPCWSTR, LPWSTR, DWORD, PDWORD);
typedef BOOL (WINAPI *SetupCopyOEMInfWFn)(
    LPCWSTR, LPCWSTR, DWORD, DWORD, LPWSTR, DWORD, PDWORD, LPWSTR *);
typedef HDEVINFO (WINAPI *SetupDiGetClassDevsAFn)(const GUID *, PCSTR, HWND, DWORD);
typedef BOOL (WINAPI *SetupDiEnumDeviceInfoFn)(HDEVINFO, DWORD, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiGetDeviceRegistryPropertyAFn)(
    HDEVINFO, PSP_DEVINFO_DATA, DWORD, PDWORD, PBYTE, DWORD, PDWORD);
typedef BOOL (WINAPI *SetupDiDestroyDeviceInfoListFn)(HDEVINFO);

typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

static const GUID kDisplayClassGuid = {
    0x4d36e968u, 0xe325u, 0x11ceu,
    {0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18}
};

static BOOL write_text_file(PCWSTR path, const char *text) {
    HANDLE hf = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD len = (DWORD)strlen(text);
    DWORD written = 0;
    BOOL ok = WriteFile(hf, text, len, &written, NULL) && written == len;
    CloseHandle(hf);
    return ok;
}

typedef struct {
    const WCHAR *want_path;
    USHORT want_arch;
    BOOL found;
    WCHAR published[MAX_PATH];
} EnumFindCtx;

static BOOL CALLBACK find_pkg_cb(LPCWSTR inf_path, const DRIVERSTORE_INFO_W *info, PVOID ctx_raw) {
    EnumFindCtx *ctx = (EnumFindCtx *)ctx_raw;
    if (!ctx || !inf_path || !info) {
        return FALSE;
    }
    if (_wcsicmp(inf_path, ctx->want_path) == 0 && info->ProcessorArchitecture == ctx->want_arch) {
        ctx->found = TRUE;
        wcsncpy(ctx->published, info->PublishedInfName, MAX_PATH - 1);
        ctx->published[MAX_PATH - 1] = 0;
        return FALSE;
    }
    return TRUE;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE cm = LoadLibraryW(L"cfgmgr32.dll");
    HMODULE setupapi = LoadLibraryW(L"setupapi.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && cm != NULL && setupapi != NULL && advapi32 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(cm)
        && is_port_builtin(setupapi) && is_port_builtin(advapi32));

    BIND(cm, CM_Add_Driver_PackageW, CM_Add_Driver_PackageWFn);
    BIND(cm, CM_Add_Driver_Package_ExW, CM_Add_Driver_Package_ExWFn);
    BIND(cm, CM_Delete_Driver_PackageW, CM_Delete_Driver_PackageWFn);
    BIND(cm, CM_Delete_Driver_Package_ExW, CM_Delete_Driver_Package_ExWFn);
    BIND(cm, CM_Connect_MachineW, CM_Connect_MachineWFn);
    BIND(cm, CM_Disconnect_Machine, CM_Disconnect_MachineFn);

    BIND(setupapi, DriverStoreFindDriverPackageW, DriverStoreFindDriverPackageWFn);
    BIND(setupapi, DriverStoreEnumDriverPackageW, DriverStoreEnumDriverPackageWFn);
    BIND(setupapi, SetupGetInfDriverStoreLocationW, SetupGetInfDriverStoreLocationWFn);
    BIND(setupapi, SetupCopyOEMInfW, SetupCopyOEMInfWFn);
    BIND(setupapi, SetupDiGetClassDevsA, SetupDiGetClassDevsAFn);
    BIND(setupapi, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInfoFn);
    BIND(setupapi, SetupDiGetDeviceRegistryPropertyA, SetupDiGetDeviceRegistryPropertyAFn);
    BIND(setupapi, SetupDiDestroyDeviceInfoList, SetupDiDestroyDeviceInfoListFn);

    BIND(advapi32, RegCreateKeyExW, RegCreateKeyExWFn);
    BIND(advapi32, RegSetValueExW, RegSetValueExWFn);
    BIND(advapi32, RegDeleteKeyW, RegDeleteKeyWFn);
    BIND(advapi32, RegCloseKey, RegCloseKeyFn);

    WCHAR tmp_base[MAX_PATH];
    memset(tmp_base, 0, sizeof(tmp_base));
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_base);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH - 80);
    const WCHAR *sep = (tmp_base[tmp_len - 1] == L'\\') ? L"" : L"\\";

    WCHAR tmp_dir[MAX_PATH];
    WCHAR alpha_inf[MAX_PATH];
    WCHAR beta_inf[MAX_PATH];
    WCHAR nocat_inf[MAX_PATH];
    WCHAR withcat_inf[MAX_PATH];
    WCHAR present_cat[MAX_PATH];
    WCHAR look_src_inf[MAX_PATH];
    WCHAR host_inf[MAX_PATH];
    CHECK(swprintf(
        tmp_dir, MAX_PATH, L"%ls%lspkg301_%lu",
        tmp_base, sep, (unsigned long)GetCurrentProcessId()) > 0);
    CHECK(CreateDirectoryW(tmp_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(swprintf(alpha_inf, MAX_PATH, L"%ls\\alpha301.inf", tmp_dir) > 0);
    CHECK(swprintf(beta_inf, MAX_PATH, L"%ls\\beta301.inf", tmp_dir) > 0);
    CHECK(swprintf(nocat_inf, MAX_PATH, L"%ls\\nocat301.inf", tmp_dir) > 0);
    CHECK(swprintf(withcat_inf, MAX_PATH, L"%ls\\withcat301.inf", tmp_dir) > 0);
    CHECK(swprintf(present_cat, MAX_PATH, L"%ls\\present301.cat", tmp_dir) > 0);
    CHECK(swprintf(look_src_inf, MAX_PATH, L"%ls\\look301.inf", tmp_dir) > 0);
    CHECK(swprintf(host_inf, MAX_PATH, L"%ls\\hostdisp301.inf", tmp_dir) > 0);

    CHECK(write_text_file(
        alpha_inf,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Pkg301Class\r\n"
        "ClassGUID={c1d2e3f4-1122-3344-5566-778899aabbcc}\r\n"
        "Provider=\"Pkg301Vendor\"\r\n"
        "DriverVer=06/15/2025,1.0.0.0\r\n"
        "[Manufacturer]\r\n"
        "\"Pkg301Vendor\"=Models,NTamd64\r\n"
        "[Models.NTamd64]\r\n"
        "\"Pkg301 Alpha\"=AlphaInst,ROOT\\PKG301_ALPHA\r\n"
        "[AlphaInst.NTamd64]\r\n"));

    CHECK(write_text_file(
        beta_inf,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Pkg301Class\r\n"
        "ClassGUID={c1d2e3f4-1122-3344-5566-778899aabbcc}\r\n"
        "Provider=\"Pkg301Vendor\"\r\n"
        "DriverVer=06/15/2025,1.0.0.0\r\n"
        "[Manufacturer]\r\n"
        "\"Pkg301Vendor\"=Models,NTamd64\r\n"
        "[Models.NTamd64]\r\n"
        "\"Pkg301 Beta\"=BetaInst,ROOT\\PKG301_BETA\r\n"
        "[BetaInst.NTamd64]\r\n"));

    CHECK(write_text_file(
        nocat_inf,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Pkg301Class\r\n"
        "CatalogFile=missing301.cat\r\n"));

    CHECK(write_text_file(present_cat, "dummy-cat"));
    CHECK(write_text_file(
        withcat_inf,
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Pkg301Class\r\n"
        "CatalogFile=present301.cat\r\n"));

    static const char kLookInfText[] =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Pkg301Class\r\n"
        "Provider=\"Pkg301Vendor\"\r\n"
        "[Manufacturer]\r\n"
        "\"Pkg301Vendor\"=Models,NTamd64\r\n"
        "[Models.NTamd64]\r\n"
        "\"Pkg301 Look\"=LookInst,ROOT\\PKG301_LOOK\r\n"
        "[LookInst.NTamd64]\r\n";
    CHECK(write_text_file(look_src_inf, kLookInfText));

    // 1. Positive CM_Add_Driver_PackageW with unaligned (+1) buffers, media dir,
    //    desktop string, flags == 0, and LastError preservation.
    BYTE unaligned_in[MAX_PATH * sizeof(WCHAR) + 4];
    BYTE unaligned_out[MAX_PATH * sizeof(WCHAR) + 6];
    BYTE unaligned_len[8];
    BYTE unaligned_st[8];
    memset(unaligned_in, 0xAA, sizeof(unaligned_in));
    memset(unaligned_out, 0xCC, sizeof(unaligned_out));
    memset(unaligned_len, 0xEE, sizeof(unaligned_len));
    memset(unaligned_st, 0xDD, sizeof(unaligned_st));
    memcpy(unaligned_in + 1, alpha_inf, (wcslen(alpha_inf) + 1) * sizeof(WCHAR));
    ULONG cap_val = MAX_PATH;
    DWORD st_val = 0x12345678u;
    memcpy(unaligned_len + 1, &cap_val, sizeof(cap_val));
    memcpy(unaligned_st + 1, &st_val, sizeof(st_val));

    SetLastError(0x4321u);
    CHECK(pCM_Add_Driver_PackageW(
        (LPCWSTR)(unaligned_in + 1),
        tmp_dir,
        (USHORT)ARCH_AMD64,
        L"WinSta0\\Default",
        0x1122334455667788ULL,
        (LPWSTR)(unaligned_out + 1),
        (PULONG)(unaligned_len + 1),
        (PDWORD)(unaligned_st + 1),
        0u) == CR_SUCCESS);
    CHECK(GetLastError() == 0x4321u);
    memcpy(&cap_val, unaligned_len + 1, sizeof(cap_val));
    memcpy(&st_val, unaligned_st + 1, sizeof(st_val));
    CHECK(st_val == ERROR_SUCCESS);

    WCHAR staged_alpha[MAX_PATH];
    memset(staged_alpha, 0, sizeof(staged_alpha));
    CHECK(cap_val > 10 && cap_val <= MAX_PATH);
    memcpy(staged_alpha, unaligned_out + 1, cap_val * sizeof(WCHAR));
    CHECK(wcslen(staged_alpha) + 1 == cap_val);
    CHECK(wcsstr(staged_alpha, L"DriverStore\\FileRepository\\") != NULL);
    CHECK(wcsstr(staged_alpha, L"alpha301.inf_amd64_") != NULL);

    // 2. Live SetupAPI cross-verification: Find, Enum, Location, and SetupCopyOEMInfW.
    WCHAR find_buf[MAX_PATH];
    DWORD find_len = MAX_PATH;
    memset(find_buf, 0, sizeof(find_buf));
    CHECK(pDriverStoreFindDriverPackageW(
        alpha_inf, NULL, NULL, (USHORT)ARCH_AMD64, NULL, find_buf, &find_len) == S_OK);
    CHECK(_wcsicmp(find_buf, staged_alpha) == 0);

    EnumFindCtx ectx;
    memset(&ectx, 0, sizeof(ectx));
    ectx.want_path = staged_alpha;
    ectx.want_arch = (USHORT)ARCH_AMD64;
    CHECK(pDriverStoreEnumDriverPackageW(find_pkg_cb, &ectx) == S_OK);
    CHECK(ectx.found);
    CHECK(ectx.published[0] == L'o' || ectx.published[0] == L'O');

    WCHAR loc_buf[MAX_PATH];
    DWORD loc_req = 0;
    memset(loc_buf, 0, sizeof(loc_buf));
    CHECK(pSetupGetInfDriverStoreLocationW(
        ectx.published, NULL, NULL, loc_buf, MAX_PATH, &loc_req));
    CHECK(_wcsicmp(loc_buf, staged_alpha) == 0);

    WCHAR oem_full[MAX_PATH];
    DWORD oem_req = 0;
    memset(oem_full, 0, sizeof(oem_full));
    CHECK(pSetupCopyOEMInfW(
        alpha_inf, NULL, 0, G_SP_COPY_REPLACEONLY, oem_full, MAX_PATH, &oem_req, NULL));
    CHECK(wcsstr(oem_full, ectx.published) != NULL);

    // Idempotent re-add returns the exact same FileRepository path.
    WCHAR staged_again[MAX_PATH];
    ULONG len_again = MAX_PATH;
    DWORD st_again = 99u;
    CHECK(pCM_Add_Driver_PackageW(
        alpha_inf, NULL, (USHORT)ARCH_AMD64, NULL, 0ULL,
        staged_again, &len_again, &st_again, 0u) == CR_SUCCESS);
    CHECK(st_again == ERROR_SUCCESS);
    CHECK(_wcsicmp(staged_again, staged_alpha) == 0);

    // 3. Positive CM_Add_Driver_Package_ExW with live local HMACHINE (AMD64),
    //    and rejection of all non-AMD64 architectures with ERROR_NOT_SUPPORTED.
    HANDLE hmachine = NULL;
    CHECK(pCM_Connect_MachineW(NULL, &hmachine) == CR_SUCCESS);
    CHECK(hmachine != NULL);

    static const USHORT bad_arches[] = {
        (USHORT)ARCH_INTEL,
        (USHORT)ARCH_ARM,
        (USHORT)ARCH_IA64,
        (USHORT)ARCH_ARM64,
    };
    WCHAR staged_beta[MAX_PATH];
    ULONG beta_len = MAX_PATH;
    DWORD beta_st = 99u;
    for (size_t i = 0; i < sizeof(bad_arches) / sizeof(bad_arches[0]); i++) {
        beta_len = MAX_PATH;
        beta_st = 0u;
        CHECK(pCM_Add_Driver_Package_ExW(
            beta_inf, NULL, bad_arches[i], NULL, 0ULL,
            staged_beta, &beta_len, &beta_st, 0u, hmachine) == CR_SUCCESS);
        CHECK(beta_st == ERROR_NOT_SUPPORTED && beta_len == 0u);
    }

    beta_len = MAX_PATH;
    beta_st = 99u;
    CHECK(pCM_Add_Driver_Package_ExW(
        beta_inf, NULL, (USHORT)ARCH_AMD64, NULL, 0ULL,
        staged_beta, &beta_len, &beta_st, 0u, hmachine) == CR_SUCCESS);
    CHECK(beta_st == ERROR_SUCCESS);
    CHECK(wcsstr(staged_beta, L"beta301.inf_amd64_") != NULL);

    EnumFindCtx beta_ctx;
    memset(&beta_ctx, 0, sizeof(beta_ctx));
    beta_ctx.want_path = staged_beta;
    beta_ctx.want_arch = (USHORT)ARCH_AMD64;
    CHECK(pDriverStoreEnumDriverPackageW(find_pkg_cb, &beta_ctx) == S_OK);
    CHECK(beta_ctx.found);

    // 4. Delete guard on non-empty staged package directory -> ERROR_DIR_NOT_EMPTY,
    //    oem INF and staged INF remain intact.
    WCHAR blocker_path[MAX_PATH];
    wcsncpy(blocker_path, staged_alpha, MAX_PATH - 1);
    blocker_path[MAX_PATH - 1] = 0;
    WCHAR *last_sep = wcsrchr(blocker_path, L'\\');
    CHECK(last_sep != NULL);
    wcscpy(last_sep + 1, L"keep301.txt");
    CHECK(write_text_file(blocker_path, "keep"));

    DWORD del_st = 0u;
    CHECK(pCM_Delete_Driver_PackageW(ectx.published, NULL, 0ULL, &del_st, 0u) == CR_SUCCESS);
    CHECK(del_st == ERROR_DIR_NOT_EMPTY);
    memset(loc_buf, 0, sizeof(loc_buf));
    CHECK(pSetupGetInfDriverStoreLocationW(
        ectx.published, NULL, NULL, loc_buf, MAX_PATH, &loc_req));
    CHECK(_wcsicmp(loc_buf, staged_alpha) == 0);
    CHECK(DeleteFileW(blocker_path));

    // 5. Bare-leaf InfPath on an unrelated device does NOT block deleting beta;
    //    exact OEM InfPath DOES block normal delete and allows SUOI_FORCEDELETE.
    static const WCHAR kBareLeafKey[] =
        L"SYSTEM\\CurrentControlSet\\Control\\Class\\{c1d2e3f4-1122-3344-5566-778899aabbcc}\\0001";
    HKEY bkey = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE, kBareLeafKey, 0, NULL, REG_OPTION_VOLATILE,
        KEY_SET_VALUE, NULL, &bkey, NULL) == ERROR_SUCCESS);
    static const WCHAR kBareLeafVal[] = L"beta301.inf";
    CHECK(pRegSetValueExW(
        bkey, L"InfPath", 0, REG_SZ,
        (const BYTE *)kBareLeafVal,
        (DWORD)sizeof(kBareLeafVal)) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(bkey) == ERROR_SUCCESS);

    // Delete beta by staged FileRepository path succeeds despite bare-leaf "beta301.inf".
    del_st = 99u;
    CHECK(pCM_Delete_Driver_Package_ExW(
        staged_beta, NULL, 0ULL, &del_st, 0u, hmachine) == CR_SUCCESS);
    CHECK(del_st == ERROR_SUCCESS);
    pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kBareLeafKey);

    static const WCHAR kSynthClassKey[] =
        L"SYSTEM\\CurrentControlSet\\Control\\Class\\{c1d2e3f4-1122-3344-5566-778899aabbcc}\\0000";
    HKEY skey = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE, kSynthClassKey, 0, NULL, REG_OPTION_VOLATILE,
        KEY_SET_VALUE, NULL, &skey, NULL) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
        skey, L"InfPath", 0, REG_SZ,
        (const BYTE *)ectx.published,
        (DWORD)((wcslen(ectx.published) + 1) * sizeof(WCHAR))) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(skey) == ERROR_SUCCESS);

    del_st = 0u;
    CHECK(pCM_Delete_Driver_PackageW(ectx.published, NULL, 0ULL, &del_st, 0u) == CR_SUCCESS);
    CHECK(del_st == G_ERROR_INF_IN_USE);
    CHECK(pSetupGetInfDriverStoreLocationW(
        ectx.published, NULL, NULL, loc_buf, MAX_PATH, &loc_req));

    SetLastError(0x5678u);
    del_st = 99u;
    CHECK(pCM_Delete_Driver_Package_ExW(
        ectx.published, L"WinSta0\\Default", 0ULL, &del_st, G_SUOI_FORCEDELETE, hmachine) == CR_SUCCESS);
    CHECK(GetLastError() == 0x5678u);
    CHECK(del_st == ERROR_SUCCESS);
    pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kSynthClassKey);

    find_len = MAX_PATH;
    CHECK(pDriverStoreFindDriverPackageW(
        alpha_inf, NULL, NULL, (USHORT)ARCH_AMD64, NULL, find_buf, &find_len) == G_HRESULT_NOT_FOUND);
    CHECK(!pSetupGetInfDriverStoreLocationW(
        ectx.published, NULL, NULL, loc_buf, MAX_PATH, &loc_req));

    // 6. Cataloged requests (both missing and present .cat) rejected with ERROR_NOT_SUPPORTED.
    beta_len = MAX_PATH;
    beta_st = 0u;
    CHECK(pCM_Add_Driver_PackageW(
        nocat_inf, NULL, (USHORT)ARCH_AMD64, NULL, 0ULL,
        staged_beta, &beta_len, &beta_st, 0u) == CR_SUCCESS);
    CHECK(beta_st == ERROR_NOT_SUPPORTED && beta_len == 0u);

    beta_len = MAX_PATH;
    beta_st = 0u;
    CHECK(pCM_Add_Driver_PackageW(
        withcat_inf, tmp_dir, (USHORT)ARCH_AMD64, NULL, 0ULL,
        staged_beta, &beta_len, &beta_st, 0u) == CR_SUCCESS);
    CHECK(beta_st == ERROR_NOT_SUPPORTED && beta_len == 0u);

    // 7. Unowned lookalike directory in FileRepository cannot be adopted or deleted.
    WCHAR look_dir[MAX_PATH];
    WCHAR look_staged[MAX_PATH];
    CHECK(swprintf(
        look_dir, MAX_PATH,
        L"C:\\Windows\\system32\\DriverStore\\FileRepository\\look301.inf_amd64_deadbeef%08lx",
        (unsigned long)GetCurrentProcessId()) > 0);
    CHECK(swprintf(look_staged, MAX_PATH, L"%ls\\look301.inf", look_dir) > 0);
    CHECK(CreateDirectoryW(look_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(write_text_file(look_staged, kLookInfText));

    beta_len = MAX_PATH;
    beta_st = 0u;
    CHECK(pCM_Add_Driver_PackageW(
        look_src_inf, NULL, (USHORT)ARCH_AMD64, NULL, 0ULL,
        staged_beta, &beta_len, &beta_st, 0u) == CR_SUCCESS);
    CHECK(beta_st == ERROR_ACCESS_DENIED && beta_len == 0u);

    del_st = 0u;
    CHECK(pCM_Delete_Driver_PackageW(look_staged, NULL, 0ULL, &del_st, 0u) == CR_SUCCESS);
    CHECK(del_st == ERROR_ACCESS_DENIED);
    CHECK(DeleteFileW(look_staged));
    CHECK(RemoveDirectoryW(look_dir));

    // 8. Host paths, Z:\, non-C: drives, UNC, device paths, traversal, inbox INF,
    //    and live host Display HWID rejected.
    static const LPCWSTR bad_paths[] = {
        L"/etc/hosts",
        L"Z:\\etc\\hosts",
        L"P:\\Pkg301\\drv.inf",
        L"\\\\server\\share\\drv.inf",
        L"\\\\.\\PhysicalDrive0",
        L"\\\\?\\C:\\Windows\\inf\\oem0.inf",
        L"C:\\Windows\\inf\\..\\alpha301.inf",
        L"%WINDIR%\\inf\\oem0.inf",
    };
    for (size_t i = 0; i < sizeof(bad_paths) / sizeof(bad_paths[0]); i++) {
        ULONG blen = MAX_PATH;
        DWORD bst = 0u;
        CHECK(pCM_Add_Driver_PackageW(
            bad_paths[i], NULL, (USHORT)ARCH_AMD64, NULL, 0ULL,
            staged_beta, &blen, &bst, 0u) == CR_SUCCESS);
        CHECK(bst != ERROR_SUCCESS && blen == 0u);
        DWORD dstat = 0u;
        CHECK(pCM_Delete_Driver_PackageW(bad_paths[i], NULL, 0ULL, &dstat, 0u) == CR_SUCCESS);
        CHECK(dstat != ERROR_SUCCESS);
    }

    // Inbox non-OEM INF deletion rejected.
    WCHAR inbox_inf[MAX_PATH];
    CHECK(swprintf(inbox_inf, MAX_PATH, L"C:\\Windows\\inf\\inbox301_%lu.inf", (unsigned long)GetCurrentProcessId()) > 0);
    CHECK(write_text_file(inbox_inf, "[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=Pkg301Class\r\n"));
    del_st = 0u;
    CHECK(pCM_Delete_Driver_PackageW(inbox_inf, NULL, 0ULL, &del_st, G_SUOI_FORCEDELETE) == CR_SUCCESS);
    CHECK(del_st == G_ERROR_NOT_OEM_INF);
    CHECK(DeleteFileW(inbox_inf));

    // Live host Display device HWID INF rejected on Add.
    HDEVINFO host_set = pSetupDiGetClassDevsA(&kDisplayClassGuid, NULL, NULL, G_DIGCF_PRESENT);
    CHECK(host_set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA host_dev;
    memset(&host_dev, 0, sizeof(host_dev));
    host_dev.cbSize = sizeof(host_dev);
    CHECK(pSetupDiEnumDeviceInfo(host_set, 0, &host_dev));
    char host_hwid[512];
    memset(host_hwid, 0, sizeof(host_hwid));
    DWORD hty = 0, hreq = 0;
    CHECK(pSetupDiGetDeviceRegistryPropertyA(
        host_set, &host_dev, G_SPDRP_HARDWAREID, &hty,
        (PBYTE)host_hwid, (DWORD)sizeof(host_hwid), &hreq));
    CHECK(host_hwid[0] != '\0');
    CHECK(pSetupDiDestroyDeviceInfoList(host_set));

    char host_inf_text[1024];
    int hn = snprintf(
        host_inf_text, sizeof(host_inf_text),
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Display\r\n"
        "ClassGUID={4d36e968-e325-11ce-bfc1-08002be10318}\r\n"
        "Provider=\"Pkg301HostTest\"\r\n"
        "[Manufacturer]\r\n"
        "\"Pkg301HostTest\"=M,NTamd64\r\n"
        "[M.NTamd64]\r\n"
        "\"HostDisp\"=HInst,%s\r\n"
        "[HInst.NTamd64]\r\n",
        host_hwid);
    CHECK(hn > 0 && (size_t)hn < sizeof(host_inf_text));
    CHECK(write_text_file(host_inf, host_inf_text));

    beta_len = MAX_PATH;
    beta_st = 0u;
    CHECK(pCM_Add_Driver_PackageW(
        host_inf, NULL, (USHORT)ARCH_AMD64, NULL, 0ULL,
        staged_beta, &beta_len, &beta_st, 0u) == CR_SUCCESS);
    CHECK(beta_st == ERROR_ACCESS_DENIED);

    // 9. Disconnected/bogus HMACHINE, retail validation order, unsupported flags,
    //    overlong strings, and page faults.
    CHECK(pCM_Disconnect_Machine(hmachine) == CR_SUCCESS);
    beta_len = MAX_PATH;
    beta_st = 0xCAFEBABEu;
    CHECK(pCM_Add_Driver_Package_ExW(
        alpha_inf, NULL, (USHORT)ARCH_AMD64, NULL, 0ULL,
        staged_beta, &beta_len, &beta_st, 0u, hmachine) == CR_INVALID_POINTER);
    CHECK(beta_len == MAX_PATH && beta_st == 0xCAFEBABEu);
    CHECK(pCM_Delete_Driver_Package_ExW(
        L"oem0.inf", NULL, 0ULL, &beta_st, 0u, (HANDLE)(uintptr_t)0xDEADu) == CR_INVALID_POINTER);
    CHECK(beta_st == 0xCAFEBABEu);

    CHECK(pCM_Add_Driver_PackageW(NULL, NULL, 9u, NULL, 0ULL, staged_beta, &beta_len, &beta_st, 0u) == CR_INVALID_POINTER);
    CHECK(pCM_Delete_Driver_PackageW(NULL, NULL, 0ULL, &beta_st, 0u) == CR_INVALID_POINTER);

    beta_len = 0x103u;
    beta_st = 0xFEEDFACEu;
    CHECK(pCM_Add_Driver_PackageW(alpha_inf, NULL, 99u, NULL, 0ULL, staged_beta, &beta_len, &beta_st, 0u) == CR_BUFFER_SMALL);
    CHECK(beta_len == 0x103u && beta_st == 0xFEEDFACEu);

    beta_len = MAX_PATH;
    CHECK(pCM_Add_Driver_PackageW(alpha_inf, NULL, 99u, NULL, 0ULL, staged_beta, &beta_len, &beta_st, 0u) == CR_INVALID_DATA);
    CHECK(beta_len == 0u && beta_st == 0xFEEDFACEu);

    static const ULONG unsupported_add_flags[] = {
        G_FLAG_SKIP_TEMP_COPY,
        G_FLAG_NON_INTERACTIVE,
        G_FLAG_REPAIR,
        G_FLAG_UNSUPPORTED_BIT,
    };
    for (size_t i = 0; i < sizeof(unsupported_add_flags) / sizeof(unsupported_add_flags[0]); i++) {
        beta_len = MAX_PATH;
        beta_st = 0u;
        CHECK(pCM_Add_Driver_PackageW(
            alpha_inf, NULL, 9u, NULL, 0ULL,
            staged_beta, &beta_len, &beta_st, unsupported_add_flags[i]) == CR_SUCCESS);
        CHECK(beta_st == ERROR_NOT_SUPPORTED && beta_len == 0u);
    }

    beta_len = MAX_PATH;
    CHECK(pCM_Add_Driver_PackageW(alpha_inf, NULL, 9u, NULL, 0ULL, staged_beta, &beta_len, &beta_st, G_FLAG_UNKNOWN_BIT) == CR_SUCCESS);
    CHECK(beta_st == ERROR_INVALID_FLAGS && beta_len == 0u);
    CHECK(pCM_Delete_Driver_PackageW(L"oem0.inf", NULL, 0ULL, &del_st, 0x0002u) == CR_SUCCESS);
    CHECK(del_st == ERROR_INVALID_FLAGS);

    WCHAR overlong[MAX_PATH + 8];
    for (int i = 0; i < MAX_PATH + 7; i++) {
        overlong[i] = L'A';
    }
    overlong[MAX_PATH + 7] = 0;
    beta_len = MAX_PATH;
    CHECK(pCM_Add_Driver_PackageW(overlong, NULL, 9u, NULL, 0ULL, staged_beta, &beta_len, &beta_st, 0u) == CR_SUCCESS);
    CHECK(beta_st == ERROR_INVALID_DATA);
    CHECK(pCM_Delete_Driver_PackageW(overlong, NULL, 0ULL, &del_st, 0u) == CR_SUCCESS);
    CHECK(del_st == ERROR_INVALID_DATA);

    void *ro_page = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    void *guard_pair = VirtualAlloc(NULL, PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL && guard_pair != NULL);
    *(PULONG)ro_page = MAX_PATH;
    BYTE *no_page = (BYTE *)guard_pair + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(no_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pCM_Add_Driver_PackageW(alpha_inf, NULL, 9u, NULL, 0ULL, staged_beta, (PULONG)ro_page, &beta_st, 0u) == CR_FAILURE);
    beta_len = MAX_PATH;
    CHECK(pCM_Add_Driver_PackageW(alpha_inf, NULL, 9u, NULL, 0ULL, staged_beta, &beta_len, (PDWORD)ro_page, 0u) == CR_FAILURE);
    beta_len = MAX_PATH;
    CHECK(pCM_Add_Driver_PackageW(alpha_inf, NULL, 9u, NULL, 0ULL, (LPWSTR)ro_page, &beta_len, &beta_st, 0u) == CR_FAILURE);
    beta_len = MAX_PATH;
    CHECK(pCM_Add_Driver_PackageW((LPCWSTR)no_page, NULL, 9u, NULL, 0ULL, staged_beta, &beta_len, &beta_st, 0u) == CR_FAILURE);
    CHECK(pCM_Delete_Driver_PackageW(L"oem0.inf", NULL, 0ULL, (PDWORD)ro_page, 0u) == CR_FAILURE);
    CHECK(pCM_Delete_Driver_PackageW((LPCWSTR)no_page, NULL, 0ULL, &del_st, 0u) == CR_FAILURE);

    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    DeleteFileW(alpha_inf);
    DeleteFileW(beta_inf);
    DeleteFileW(nocat_inf);
    DeleteFileW(withcat_inf);
    DeleteFileW(present_cat);
    DeleteFileW(look_src_inf);
    DeleteFileW(host_inf);
    RemoveDirectoryW(tmp_dir);

    puts("PASS zero_pkg301");
    return 0;
}
