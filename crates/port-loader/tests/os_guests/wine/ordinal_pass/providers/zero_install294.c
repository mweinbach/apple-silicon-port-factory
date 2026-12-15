// Dynamic Win64 guest test for retail-verified guest-local cfgmgr32.dll exports:
//   - CM_Install_DevNodeW    (Win11 ord #162, RVA 0x23e90, x86 @32)
//   - CM_Install_DevNode_ExW (Win11 ord #163, RVA 0x2cf00, x86 @36)
// Exercises real guest-local compatible-driver installation through SetupAPI
// on validated registered guest devnodes with explicit guest INF paths,
// unaligned wide paths and pdwInstallStatus writes, LastError preservation,
// live/NULL/disconnected HMACHINE handling, rejection of bogus strong names,
// named driver nodes, reserved strings, implicit/empty INFs, and nonzero valid
// flags (ERROR_NOT_SUPPORTED with zero side effects), retail validation
// ordering, PAGE_READONLY / PAGE_NOACCESS / guard-boundary pointer safety, and
// negative cases (overlong INF, missing INF, phantom devnode, non-matching HW
// ID with no class-driver fallback, removed devnode, real host display device
// protection).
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
#define CR_INVALID_FLAG    0x04u
#define CR_INVALID_DEVNODE 0x05u
#define CR_FAILURE         0x13u

#define G_DICD_GENERATE_ID       0x00000001u
#define G_DIGCF_PRESENT          0x00000002u
#define G_DIREG_DEV              0x00000001u
#define G_DICS_FLAG_GLOBAL       0x00000001u
#define G_SPDRP_HARDWAREID       0x00000001u
#define G_SPDRP_COMPATIBLEIDS    0x00000002u
#define G_ERROR_NO_SUCH_DEVINST  0xE000020Bu
#define G_ERROR_NO_COMPAT_DRIVERS 0xE0000228u

#define PAGE_STRIDE 0x4000u

typedef struct RunOnceNode {
    struct RunOnceNode *Next;
    PWSTR Name;
    PWSTR Value;
    DWORD Flags;
    DWORD Reserved;
} RUNONCE_NODE, *PRUNONCE_NODE;

_Static_assert(sizeof(SP_DEVINFO_DATA) == 32, "Win64 SP_DEVINFO_DATA size");
_Static_assert(offsetof(SP_DEVINFO_DATA, DevInst) == 20, "SP_DEVINFO_DATA.DevInst offset");
_Static_assert(sizeof(RUNONCE_NODE) == 0x20, "Win64 RUNONCE_NODE size");
_Static_assert(offsetof(RUNONCE_NODE, Name) == 0x08, "RUNONCE_NODE.Name offset");
_Static_assert(offsetof(RUNONCE_NODE, Value) == 0x10, "RUNONCE_NODE.Value offset");

typedef DWORD (WINAPI *CM_Install_DevNodeWFn)(
    DWORD, LPCWSTR, LPCWSTR, LPCWSTR, UINT64, PDWORD, ULONG);
typedef DWORD (WINAPI *CM_Install_DevNode_ExWFn)(
    DWORD, LPCWSTR, LPCWSTR, LPCWSTR, UINT64, PDWORD, ULONG, HANDLE);
typedef DWORD (WINAPI *CM_Connect_MachineWFn)(LPCWSTR, PHANDLE);
typedef DWORD (WINAPI *CM_Disconnect_MachineFn)(HANDLE);

typedef PRUNONCE_NODE (WINAPI *pSetupAccessRunOnceNodeListFn)(void);
typedef VOID (WINAPI *pSetupDestroyRunOnceNodeListFn)(void);
typedef HDEVINFO (WINAPI *SetupDiCreateDeviceInfoListFn)(const GUID *, HWND);
typedef BOOL (WINAPI *SetupDiDestroyDeviceInfoListFn)(HDEVINFO);
typedef BOOL (WINAPI *SetupDiCreateDeviceInfoWFn)(
    HDEVINFO, PCWSTR, const GUID *, PCWSTR, HWND, DWORD, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiRegisterDeviceInfoFn)(
    HDEVINFO, PSP_DEVINFO_DATA, DWORD, PSP_DETSIG_CMPPROC, PVOID, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiRemoveDeviceFn)(HDEVINFO, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiSetDeviceRegistryPropertyWFn)(
    HDEVINFO, PSP_DEVINFO_DATA, DWORD, const BYTE *, DWORD);
typedef BOOL (WINAPI *SetupDiGetDeviceRegistryPropertyAFn)(
    HDEVINFO, PSP_DEVINFO_DATA, DWORD, PDWORD, PBYTE, DWORD, PDWORD);
typedef HKEY (WINAPI *SetupDiOpenDevRegKeyFn)(
    HDEVINFO, PSP_DEVINFO_DATA, DWORD, DWORD, DWORD, REGSAM);
typedef HDEVINFO (WINAPI *SetupDiGetClassDevsAFn)(const GUID *, PCSTR, HWND, DWORD);
typedef BOOL (WINAPI *SetupDiEnumDeviceInfoFn)(HDEVINFO, DWORD, PSP_DEVINFO_DATA);

typedef LSTATUS (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

static const GUID kSynthClassGuid = {
    0xb4c5d6e7u, 0x2233u, 0x4455u,
    {0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd}
};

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

static BOOL verify_dev_params(
    SetupDiOpenDevRegKeyFn open_key,
    RegQueryValueExWFn query_val,
    RegCloseKeyFn close_key,
    HDEVINFO set,
    PSP_DEVINFO_DATA dev,
    PCWSTR expected_tag,
    DWORD expected_ver
) {
    HKEY key = open_key(set, dev, G_DICS_FLAG_GLOBAL, 0, G_DIREG_DEV, KEY_QUERY_VALUE);
    if (key == INVALID_HANDLE_VALUE || key == NULL) {
        return FALSE;
    }
    WCHAR tag[64];
    DWORD kind = 0, cb = sizeof(tag);
    memset(tag, 0, sizeof(tag));
    BOOL ok = query_val(key, L"Install294Tag", NULL, &kind, (LPBYTE)tag, &cb) == ERROR_SUCCESS
        && kind == REG_SZ
        && wcscmp(tag, expected_tag) == 0;
    DWORD ver = 0;
    cb = sizeof(ver);
    ok = ok
        && query_val(key, L"Install294Ver", NULL, &kind, (LPBYTE)&ver, &cb) == ERROR_SUCCESS
        && kind == REG_DWORD
        && ver == expected_ver;
    close_key(key);
    return ok;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE cm = LoadLibraryW(L"cfgmgr32.dll");
    HMODULE setupapi = LoadLibraryW(L"setupapi.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && cm != NULL && setupapi != NULL && advapi32 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(cm)
        && is_port_builtin(setupapi) && is_port_builtin(advapi32));

    BIND(cm, CM_Install_DevNodeW, CM_Install_DevNodeWFn);
    BIND(cm, CM_Install_DevNode_ExW, CM_Install_DevNode_ExWFn);
    BIND(cm, CM_Connect_MachineW, CM_Connect_MachineWFn);
    BIND(cm, CM_Disconnect_Machine, CM_Disconnect_MachineFn);

    BIND(setupapi, pSetupAccessRunOnceNodeList, pSetupAccessRunOnceNodeListFn);
    BIND(setupapi, pSetupDestroyRunOnceNodeList, pSetupDestroyRunOnceNodeListFn);
    BIND(setupapi, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoListFn);
    BIND(setupapi, SetupDiDestroyDeviceInfoList, SetupDiDestroyDeviceInfoListFn);
    BIND(setupapi, SetupDiCreateDeviceInfoW, SetupDiCreateDeviceInfoWFn);
    BIND(setupapi, SetupDiRegisterDeviceInfo, SetupDiRegisterDeviceInfoFn);
    BIND(setupapi, SetupDiRemoveDevice, SetupDiRemoveDeviceFn);
    BIND(setupapi, SetupDiSetDeviceRegistryPropertyW, SetupDiSetDeviceRegistryPropertyWFn);
    BIND(setupapi, SetupDiGetDeviceRegistryPropertyA, SetupDiGetDeviceRegistryPropertyAFn);
    BIND(setupapi, SetupDiOpenDevRegKey, SetupDiOpenDevRegKeyFn);
    BIND(setupapi, SetupDiGetClassDevsA, SetupDiGetClassDevsAFn);
    BIND(setupapi, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInfoFn);

    BIND(advapi32, RegQueryValueExW, RegQueryValueExWFn);
    BIND(advapi32, RegCloseKey, RegCloseKeyFn);

    ppSetupDestroyRunOnceNodeList();

    // Prepare guest temporary INF files with normalized separator and C99 %ls.
    WCHAR tmp_base[MAX_PATH];
    memset(tmp_base, 0, sizeof(tmp_base));
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_base);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH - 80);
    const WCHAR *sep = (tmp_base[tmp_len - 1] == L'\\') ? L"" : L"\\";

    WCHAR tmp_dir[MAX_PATH];
    WCHAR guest_inf[MAX_PATH];
    WCHAR missing_inf[MAX_PATH];
    WCHAR host_inf[MAX_PATH];
    CHECK(swprintf(
        tmp_dir, MAX_PATH, L"%ls%lsinstall294_%lu",
        tmp_base, sep, (unsigned long)GetCurrentProcessId()) > 0);
    CHECK(CreateDirectoryW(tmp_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(swprintf(guest_inf, MAX_PATH, L"%ls\\install294.inf", tmp_dir) > 0);
    CHECK(swprintf(missing_inf, MAX_PATH, L"%ls\\absent294.inf", tmp_dir) > 0);
    CHECK(swprintf(host_inf, MAX_PATH, L"%ls\\hostdisp294.inf", tmp_dir) > 0);

    const char *inf_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Install294Class\r\n"
        "ClassGUID={b4c5d6e7-2233-4455-6677-8899aabbccdd}\r\n"
        "Provider=\"GuestProv294\"\r\n"
        "DriverVer=06/15/2025,2.1.0.0\r\n"
        "[Manufacturer]\r\n"
        "\"GuestProv294\"=Models,NTamd64\r\n"
        "[Models.NTamd64]\r\n"
        "\"Install294 Alpha\"=AlphaInstall,ROOT\\INSTALL294_HW\r\n"
        "\"Install294 Beta\"=BetaInstall,ROOT\\INSTALL294_ALT\r\n"
        "[AlphaInstall.NTamd64]\r\n"
        "AddReg=AlphaRunOnce\r\n"
        "[AlphaInstall.NTamd64.HW]\r\n"
        "AddReg=AlphaHwReg\r\n"
        "[AlphaRunOnce]\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,Install294Alpha,0,\"alpha_cmd\"\r\n"
        "[AlphaHwReg]\r\n"
        "HKR,,Install294Tag,0,\"alpha_installed\"\r\n"
        "HKR,,Install294Ver,0x00010001,21\r\n"
        "[BetaInstall.NTamd64]\r\n"
        "AddReg=BetaRunOnce\r\n"
        "[BetaInstall.NTamd64.HW]\r\n"
        "AddReg=BetaHwReg\r\n"
        "[BetaRunOnce]\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,Install294Beta,0,\"beta_cmd\"\r\n"
        "[BetaHwReg]\r\n"
        "HKR,,Install294Tag,0,\"beta_installed\"\r\n"
        "HKR,,Install294Ver,0x00010001,10\r\n";

    CHECK(write_text_file(guest_inf, inf_text));

    // Create and register two synthetic guest devnodes with distinct compatible IDs.
    HDEVINFO set1 = pSetupDiCreateDeviceInfoList(&kSynthClassGuid, NULL);
    CHECK(set1 != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA dev1;
    memset(&dev1, 0, sizeof(dev1));
    dev1.cbSize = sizeof(dev1);
    CHECK(pSetupDiCreateDeviceInfoW(
        set1, L"ZINST294A", &kSynthClassGuid, NULL, NULL, G_DICD_GENERATE_ID, &dev1));
    CHECK(pSetupDiRegisterDeviceInfo(set1, &dev1, 0, NULL, NULL, NULL));
    static const WCHAR hw_alpha[] = L"ROOT\\INSTALL294_HW\0";
    CHECK(pSetupDiSetDeviceRegistryPropertyW(
        set1, &dev1, G_SPDRP_HARDWAREID, (const BYTE *)hw_alpha, (DWORD)sizeof(hw_alpha)));

    HDEVINFO set2 = pSetupDiCreateDeviceInfoList(&kSynthClassGuid, NULL);
    CHECK(set2 != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA dev2;
    memset(&dev2, 0, sizeof(dev2));
    dev2.cbSize = sizeof(dev2);
    CHECK(pSetupDiCreateDeviceInfoW(
        set2, L"ZINST294B", &kSynthClassGuid, NULL, NULL, G_DICD_GENERATE_ID, &dev2));
    CHECK(pSetupDiRegisterDeviceInfo(set2, &dev2, 0, NULL, NULL, NULL));
    static const WCHAR hw_beta_only[] = L"ROOT\\INSTALL294_BETA_HW\0";
    static const WCHAR compat_beta[] = L"ROOT\\INSTALL294_ALT\0";
    CHECK(pSetupDiSetDeviceRegistryPropertyW(
        set2, &dev2, G_SPDRP_HARDWAREID, (const BYTE *)hw_beta_only, (DWORD)sizeof(hw_beta_only)));
    CHECK(pSetupDiSetDeviceRegistryPropertyW(
        set2, &dev2, G_SPDRP_COMPATIBLEIDS, (const BYTE *)compat_beta, (DWORD)sizeof(compat_beta)));

    // Prepare unaligned (+1) copy of guest_inf to verify unaligned wide string reads.
    BYTE unaligned_inf_buf[MAX_PATH * sizeof(WCHAR) + 4];
    memset(unaligned_inf_buf, 0xAA, sizeof(unaligned_inf_buf));
    size_t inf_bytes = (wcslen(guest_inf) + 1) * sizeof(WCHAR);
    CHECK(inf_bytes + 2 <= sizeof(unaligned_inf_buf));
    memcpy(unaligned_inf_buf + 1, guest_inf, inf_bytes);
    LPCWSTR unaligned_inf = (LPCWSTR)(unaligned_inf_buf + 1);

    // 1. Positive: CM_Install_DevNodeW with unaligned INF path and unaligned
    //    pdwInstallStatus installs AlphaInstall on dev1, writes Device
    //    Parameters + RunOnce, and preserves LastError.
    BYTE status_buf[6];
    memset(status_buf, 0xCC, sizeof(status_buf));
    DWORD sentinel_in = 0xDEADBEEFu;
    memcpy(status_buf + 1, &sentinel_in, sizeof(sentinel_in));
    SetLastError(0x2468u);
    CHECK(pCM_Install_DevNodeW(
        dev1.DevInst, unaligned_inf, NULL, NULL, 0x1122334455667788ULL,
        (PDWORD)(status_buf + 1), 0u) == CR_SUCCESS);
    DWORD install_err = 0xFFFFFFFFu;
    memcpy(&install_err, status_buf + 1, sizeof(install_err));
    CHECK(install_err == ERROR_SUCCESS);
    CHECK(status_buf[0] == 0xCCu && status_buf[5] == 0xCCu);
    CHECK(GetLastError() == 0x2468u);
    CHECK(verify_dev_params(
        pSetupDiOpenDevRegKey, pRegQueryValueExW, pRegCloseKey,
        set1, &dev1, L"alpha_installed", 21u));

    PRUNONCE_NODE ro = ppSetupAccessRunOnceNodeList();
    CHECK(ro != NULL);
    CHECK(wcscmp(ro->Name, L"Install294Alpha") == 0);
    CHECK(wcscmp(ro->Value, L"alpha_cmd") == 0);
    ppSetupDestroyRunOnceNodeList();

    // 2. Negative: Bogus strong names, section names, non-empty reserved,
    //    implicit/empty INF, and valid nonzero flags all write
    //    ERROR_NOT_SUPPORTED with zero side effects and cannot alter dev1.
    HANDLE hmachine = NULL;
    CHECK(pCM_Connect_MachineW(NULL, &hmachine) == CR_SUCCESS);
    CHECK(hmachine != NULL);

    static const WCHAR kBogusStrong[] =
        L"install294.inf:deadbeef:BetaInstall.NTamd64:9.9.9.9:root\\bogus";
    static const WCHAR kStrongBeta[] =
        L"install294.inf:0000:BetaInstall.NTamd64:2.1.0.0:root\\install294_alt";

    struct {
        LPCWSTR inf;
        LPCWSTR node;
        LPCWSTR res;
        ULONG flags;
        BOOL use_ex;
    } unsupported_cases[] = {
        { guest_inf, kBogusStrong, NULL, 0u, FALSE },
        { guest_inf, kBogusStrong, NULL, 0u, TRUE },
        { guest_inf, kStrongBeta, NULL, 0u, TRUE },
        { guest_inf, L"BetaInstall", NULL, 0u, FALSE },
        { guest_inf, NULL, L"reserved294", 0u, FALSE },
        { NULL, NULL, NULL, 0u, FALSE },
        { L"", NULL, NULL, 0u, FALSE },
        { guest_inf, NULL, NULL, 0x0001u, FALSE },
        { guest_inf, NULL, NULL, 0x0003u, TRUE },
        { guest_inf, NULL, NULL, 0x03FFu, FALSE },
    };
    for (size_t i = 0; i < sizeof(unsupported_cases) / sizeof(unsupported_cases[0]); i++) {
        install_err = 0xBEEFCAFEu;
        SetLastError(0x3141u);
        DWORD cr = unsupported_cases[i].use_ex
            ? pCM_Install_DevNode_ExW(
                dev1.DevInst,
                unsupported_cases[i].inf,
                unsupported_cases[i].node,
                unsupported_cases[i].res,
                0ULL,
                &install_err,
                unsupported_cases[i].flags,
                hmachine)
            : pCM_Install_DevNodeW(
                dev1.DevInst,
                unsupported_cases[i].inf,
                unsupported_cases[i].node,
                unsupported_cases[i].res,
                0ULL,
                &install_err,
                unsupported_cases[i].flags);
        CHECK(cr == CR_SUCCESS);
        CHECK(install_err == ERROR_NOT_SUPPORTED);
        CHECK(GetLastError() == 0x3141u);
    }
    CHECK(verify_dev_params(
        pSetupDiOpenDevRegKey, pRegQueryValueExW, pRegCloseKey,
        set1, &dev1, L"alpha_installed", 21u));
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);

    // 3. Positive: CM_Install_DevNode_ExW with live local HMACHINE, empty
    //    non-NULL driver node & reserved strings, and flags == 0 installs
    //    BetaInstall on dev2 via SPDRP_COMPATIBLEIDS while leaving dev1 intact.
    memset(status_buf, 0xCC, sizeof(status_buf));
    sentinel_in = 0xBEEFCAFEu;
    memcpy(status_buf + 1, &sentinel_in, sizeof(sentinel_in));
    SetLastError(0x3579u);
    CHECK(pCM_Install_DevNode_ExW(
        dev2.DevInst,
        guest_inf,
        L"",
        L"",
        0ULL,
        (PDWORD)(status_buf + 1),
        0u,
        hmachine) == CR_SUCCESS);
    memcpy(&install_err, status_buf + 1, sizeof(install_err));
    CHECK(install_err == ERROR_SUCCESS);
    CHECK(status_buf[0] == 0xCCu && status_buf[5] == 0xCCu);
    CHECK(GetLastError() == 0x3579u);
    CHECK(verify_dev_params(
        pSetupDiOpenDevRegKey, pRegQueryValueExW, pRegCloseKey,
        set2, &dev2, L"beta_installed", 10u));
    CHECK(verify_dev_params(
        pSetupDiOpenDevRegKey, pRegQueryValueExW, pRegCloseKey,
        set1, &dev1, L"alpha_installed", 21u));

    ro = ppSetupAccessRunOnceNodeList();
    CHECK(ro != NULL);
    CHECK(wcscmp(ro->Name, L"Install294Beta") == 0);
    CHECK(wcscmp(ro->Value, L"beta_cmd") == 0);
    ppSetupDestroyRunOnceNodeList();

    // Also update dev1's hardware ID to ROOT\INSTALL294_ALT and verify
    // CM_Install_DevNode_ExW with NULL local HMACHINE transitions dev1 to Beta.
    CHECK(pSetupDiSetDeviceRegistryPropertyW(
        set1, &dev1, G_SPDRP_HARDWAREID, (const BYTE *)compat_beta, (DWORD)sizeof(compat_beta)));
    install_err = 0xABCDEF01u;
    CHECK(pCM_Install_DevNode_ExW(
        dev1.DevInst, guest_inf, NULL, NULL, 0ULL, &install_err, 0u, NULL) == CR_SUCCESS);
    CHECK(install_err == ERROR_SUCCESS);
    CHECK(verify_dev_params(
        pSetupDiOpenDevRegKey, pRegQueryValueExW, pRegCloseKey,
        set1, &dev1, L"beta_installed", 10u));
    ro = ppSetupAccessRunOnceNodeList();
    CHECK(ro != NULL);
    CHECK(wcscmp(ro->Name, L"Install294Beta") == 0);
    CHECK(wcscmp(ro->Value, L"beta_cmd") == 0);
    ppSetupDestroyRunOnceNodeList();

    // 4. Negative: Disconnected / bogus HMACHINE fails with CR_INVALID_POINTER
    //    before devinst, flags, or pdwInstallStatus checks and preserves LastError.
    CHECK(pCM_Disconnect_Machine(hmachine) == CR_SUCCESS);
    install_err = 0xCAFE1234u;
    SetLastError(0x468Au);
    CHECK(pCM_Install_DevNode_ExW(
        dev1.DevInst, guest_inf, NULL, NULL, 0ULL, &install_err, 0u, hmachine) == CR_INVALID_POINTER);
    CHECK(install_err == 0xCAFE1234u);
    CHECK(GetLastError() == 0x468Au);
    CHECK(pCM_Install_DevNode_ExW(
        0u, NULL, NULL, NULL, 0ULL, NULL, 0xFFFFu, (HANDLE)(uintptr_t)0xDEADu) == CR_INVALID_POINTER);

    // 5. Negative: Retail validation order (devinst -> unknown flags -> NULL/unwritable status -> bad strings).
    CHECK(pCM_Install_DevNodeW(0u, NULL, NULL, NULL, 0ULL, NULL, 0xFFFFu) == CR_INVALID_DEVNODE);
    CHECK(pCM_Install_DevNodeW(0x7FFFFF01u, NULL, NULL, NULL, 0ULL, &install_err, 0u) == CR_INVALID_DEVNODE);
    CHECK(install_err == 0xCAFE1234u);
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, NULL, NULL, NULL, 0ULL, NULL, 0x0400u) == CR_INVALID_FLAG);
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, NULL, NULL, NULL, 0ULL, &install_err, 0x80000000u) == CR_INVALID_FLAG);
    CHECK(install_err == 0xCAFE1234u);
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, guest_inf, NULL, NULL, 0ULL, NULL, 0u) == CR_INVALID_POINTER);

    void *ro_page = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    void *guard_pair = VirtualAlloc(NULL, PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL && guard_pair != NULL);
    BYTE *no_page = (BYTE *)guard_pair + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(no_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pCM_Install_DevNodeW(dev1.DevInst, guest_inf, NULL, NULL, 0ULL, (PDWORD)ro_page, 0u) == CR_FAILURE);
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, guest_inf, NULL, NULL, 0ULL, (PDWORD)(no_page - 2), 0u) == CR_FAILURE);

    WCHAR ab[2] = { L'A', L'B' };
    memcpy(no_page - 4, ab, sizeof(ab));
    install_err = 0x77777777u;
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, (LPCWSTR)no_page, NULL, NULL, 0ULL, &install_err, 0u) == CR_FAILURE);
    CHECK(install_err == ERROR_SUCCESS);
    install_err = 0x77777777u;
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, (LPCWSTR)(no_page - 4), NULL, NULL, 0ULL, &install_err, 0x0001u) == CR_FAILURE);
    CHECK(install_err == ERROR_SUCCESS);
    install_err = 0x77777777u;
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, NULL, (LPCWSTR)no_page, NULL, 0ULL, &install_err, 0u) == CR_FAILURE);
    CHECK(install_err == ERROR_SUCCESS);
    install_err = 0x77777777u;
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, NULL, NULL, (LPCWSTR)no_page, 0ULL, &install_err, 0u) == CR_FAILURE);
    CHECK(install_err == ERROR_SUCCESS);
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // 6. Negative: Overlong INF path, missing INF, phantom devnode, non-matching
    //    hardware ID (no class driver fallback), and removed devnode.
    WCHAR overlong_inf[MAX_PATH + 8];
    for (int i = 0; i < MAX_PATH + 7; i++) {
        overlong_inf[i] = L'A';
    }
    overlong_inf[MAX_PATH + 7] = 0;
    CHECK(pCM_Install_DevNodeW(dev1.DevInst, overlong_inf, NULL, NULL, 0ULL, &install_err, 0u) == CR_SUCCESS);
    CHECK(install_err == ERROR_INVALID_PARAMETER);

    CHECK(pCM_Install_DevNodeW(dev1.DevInst, missing_inf, NULL, NULL, 0ULL, &install_err, 0u) == CR_SUCCESS);
    CHECK(install_err == ERROR_FILE_NOT_FOUND);

    HDEVINFO nomatch_set = pSetupDiCreateDeviceInfoList(&kSynthClassGuid, NULL);
    CHECK(nomatch_set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA nomatch_dev;
    memset(&nomatch_dev, 0, sizeof(nomatch_dev));
    nomatch_dev.cbSize = sizeof(nomatch_dev);
    CHECK(pSetupDiCreateDeviceInfoW(
        nomatch_set, L"ZINST294NM", &kSynthClassGuid, NULL, NULL, G_DICD_GENERATE_ID, &nomatch_dev));
    // Phantom (before SetupDiRegisterDeviceInfo) -> CR_SUCCESS with G_ERROR_NO_SUCH_DEVINST.
    CHECK(pCM_Install_DevNodeW(nomatch_dev.DevInst, guest_inf, NULL, NULL, 0ULL, &install_err, 0u) == CR_SUCCESS);
    CHECK(install_err == G_ERROR_NO_SUCH_DEVINST);

    CHECK(pSetupDiRegisterDeviceInfo(nomatch_set, &nomatch_dev, 0, NULL, NULL, NULL));
    static const WCHAR bad_hw[] = L"ROOT\\UNMATCHED_294\0";
    CHECK(pSetupDiSetDeviceRegistryPropertyW(
        nomatch_set, &nomatch_dev, G_SPDRP_HARDWAREID, (const BYTE *)bad_hw, (DWORD)sizeof(bad_hw)));
    CHECK(pCM_Install_DevNodeW(nomatch_dev.DevInst, guest_inf, NULL, NULL, 0ULL, &install_err, 0u) == CR_SUCCESS);
    CHECK(install_err == G_ERROR_NO_COMPAT_DRIVERS);
    CHECK(pSetupDiRemoveDevice(nomatch_set, &nomatch_dev));
    CHECK(pSetupDiDestroyDeviceInfoList(nomatch_set));

    // Removed devnode -> CR_INVALID_DEVNODE.
    DWORD removed_inst = dev1.DevInst;
    CHECK(pSetupDiRemoveDevice(set2, &dev2));
    CHECK(pSetupDiDestroyDeviceInfoList(set2));
    CHECK(pSetupDiRemoveDevice(set1, &dev1));
    CHECK(pSetupDiDestroyDeviceInfoList(set1));
    CHECK(pCM_Install_DevNodeW(removed_inst, guest_inf, NULL, NULL, 0ULL, &install_err, 0u) == CR_INVALID_DEVNODE);

    // 7. Negative: Real host display device with a matching compatible INF is
    //    rejected by SetupDiInstallDevice and never populates RunOnce.
    HDEVINFO host_set = pSetupDiGetClassDevsA(&kDisplayClassGuid, NULL, NULL, G_DIGCF_PRESENT);
    CHECK(host_set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA host_dev;
    memset(&host_dev, 0, sizeof(host_dev));
    host_dev.cbSize = sizeof(host_dev);
    CHECK(pSetupDiEnumDeviceInfo(host_set, 0, &host_dev));

    char host_hwid[512];
    memset(host_hwid, 0, sizeof(host_hwid));
    DWORD host_prop_type = 0, host_prop_req = 0;
    CHECK(pSetupDiGetDeviceRegistryPropertyA(
        host_set, &host_dev, G_SPDRP_HARDWAREID, &host_prop_type,
        (PBYTE)host_hwid, (DWORD)sizeof(host_hwid), &host_prop_req));
    CHECK(host_hwid[0] != '\0' && host_prop_type == REG_MULTI_SZ);

    char host_inf_text[1024];
    int host_n = snprintf(
        host_inf_text, sizeof(host_inf_text),
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Display\r\n"
        "ClassGUID={4d36e968-e325-11ce-bfc1-08002be10318}\r\n"
        "Provider=\"GuestProv294\"\r\n"
        "DriverVer=01/01/2025,1.0.0.0\r\n"
        "[Manufacturer]\r\n"
        "\"GuestProv294\"=M,NTamd64\r\n"
        "[M.NTamd64]\r\n"
        "\"HostDisp294\"=HostInst,%s\r\n"
        "[HostInst.NTamd64]\r\n"
        "AddReg=HostReg\r\n"
        "[HostReg]\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,NeverHost294,0,\"nope\"\r\n",
        host_hwid);
    CHECK(host_n > 0 && (size_t)host_n < sizeof(host_inf_text));
    CHECK(write_text_file(host_inf, host_inf_text));

    install_err = 0xDEADBEEFu;
    CHECK(pCM_Install_DevNodeW(
        host_dev.DevInst, host_inf, NULL, NULL, 0ULL, &install_err, 0u) == CR_SUCCESS);
    CHECK(install_err == ERROR_ACCESS_DENIED || install_err == ERROR_NOT_SUPPORTED);
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);
    CHECK(pSetupDiDestroyDeviceInfoList(host_set));

    // Clean up temporary INF files and directory.
    DeleteFileW(guest_inf);
    DeleteFileW(host_inf);
    RemoveDirectoryW(tmp_dir);
    ppSetupDestroyRunOnceNodeList();

    puts("PASS zero_install294");
    return 0;
}
