// Dynamic Win64 guest test for retail-verified setupapi.dll RunOnce node list
// exports and local guest device-installation producer:
//   - pSetupAccessRunOnceNodeList  (Win11 ord #601, RVA 0xb7e50)
//   - pSetupDestroyRunOnceNodeList (Win11 ord #611, RVA 0xb7e60)
// Strictly guest-local: exercises synthetic guest devnode installation,
// RunOnceListHead wire layout, process-heap lifetimes, deduplication, caller
// Flags mutation, destroy/repopulate cycles, and negative checks (phantom,
// removed, non-device INF install, malformed RunOnce line, host device).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <setupapi.h>

#define BIND(mod, name, type)                                \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#ifndef DICD_GENERATE_ID
#define DICD_GENERATE_ID 0x00000001u
#endif
#ifndef DI_ENUMSINGLEINF
#define DI_ENUMSINGLEINF 0x00010000u
#endif
#ifndef DIREG_DEV
#define DIREG_DEV 0x00000001u
#endif
#ifndef DICS_FLAG_GLOBAL
#define DICS_FLAG_GLOBAL 0x00000001u
#endif
#ifndef SPDIT_CLASSDRIVER
#define SPDIT_CLASSDRIVER 0x00000001u
#endif
#ifndef SPDIT_COMPATDRIVER
#define SPDIT_COMPATDRIVER 0x00000002u
#endif
#ifndef SPDRP_HARDWAREID
#define SPDRP_HARDWAREID 0x00000001u
#endif
#ifndef DIF_INSTALLDEVICE
#define DIF_INSTALLDEVICE 0x00000002u
#endif
#ifndef SPINST_REGISTRY
#define SPINST_REGISTRY 0x00000004u
#endif
#ifndef ERROR_NO_DRIVER_SELECTED
#define ERROR_NO_DRIVER_SELECTED 0xE0000203u
#endif
#ifndef ERROR_DEVINFO_NOT_REGISTERED
#define ERROR_DEVINFO_NOT_REGISTERED 0xE0000208u
#endif
#ifndef ERROR_NO_SUCH_DEVINST
#define ERROR_NO_SUCH_DEVINST 0xE000020Bu
#endif

typedef struct RunOnceNode {
    struct RunOnceNode *Next;
    PWSTR Name;
    PWSTR Value;
    DWORD Flags;
    DWORD Reserved;
} RUNONCE_NODE, *PRUNONCE_NODE;

_Static_assert(sizeof(RUNONCE_NODE) == 0x20, "Win64 RUNONCE_NODE size");
_Static_assert(offsetof(RUNONCE_NODE, Next) == 0x00, "RUNONCE_NODE.Next offset");
_Static_assert(offsetof(RUNONCE_NODE, Name) == 0x08, "RUNONCE_NODE.Name offset");
_Static_assert(offsetof(RUNONCE_NODE, Value) == 0x10, "RUNONCE_NODE.Value offset");
_Static_assert(offsetof(RUNONCE_NODE, Flags) == 0x18, "RUNONCE_NODE.Flags offset");

typedef PRUNONCE_NODE (WINAPI *pSetupAccessRunOnceNodeListFn)(void);
typedef VOID (WINAPI *pSetupDestroyRunOnceNodeListFn)(void);
typedef HDEVINFO (WINAPI *SetupDiCreateDeviceInfoListFn)(const GUID *, HWND);
typedef BOOL (WINAPI *SetupDiDestroyDeviceInfoListFn)(HDEVINFO);
typedef BOOL (WINAPI *SetupDiCreateDeviceInfoWFn)(HDEVINFO, PCWSTR, const GUID *, PCWSTR, HWND, DWORD, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiRegisterDeviceInfoFn)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, PSP_DETSIG_CMPPROC, PVOID, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiRemoveDeviceFn)(HDEVINFO, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiSetDeviceRegistryPropertyWFn)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, const BYTE *, DWORD);
typedef BOOL (WINAPI *SetupDiSetDeviceInstallParamsWFn)(HDEVINFO, PSP_DEVINFO_DATA, PSP_DEVINSTALL_PARAMS_W);
typedef BOOL (WINAPI *SetupDiBuildDriverInfoListFn)(HDEVINFO, PSP_DEVINFO_DATA, DWORD);
typedef BOOL (WINAPI *SetupDiEnumDriverInfoWFn)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, DWORD, PSP_DRVINFO_DATA_W);
typedef BOOL (WINAPI *SetupDiSetSelectedDriverWFn)(HDEVINFO, PSP_DEVINFO_DATA, PSP_DRVINFO_DATA_W);
typedef BOOL (WINAPI *SetupDiSelectBestCompatDrvFn)(HDEVINFO, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiInstallDeviceFn)(HDEVINFO, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *SetupDiCallClassInstallerFn)(DI_FUNCTION, HDEVINFO, PSP_DEVINFO_DATA);
typedef HKEY (WINAPI *SetupDiOpenDevRegKeyFn)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, DWORD, DWORD, REGSAM);
typedef HDEVINFO (WINAPI *SetupDiGetClassDevsAFn)(const GUID *, PCSTR, HWND, DWORD);
typedef BOOL (WINAPI *SetupDiEnumDeviceInfoFn)(HDEVINFO, DWORD, PSP_DEVINFO_DATA);
typedef HINF (WINAPI *SetupOpenInfFileWFn)(PCWSTR, PCWSTR, DWORD, PUINT);
typedef VOID (WINAPI *SetupCloseInfFileFn)(HINF);
typedef BOOL (WINAPI *SetupInstallFromInfSectionWFn)(HWND, HINF, PCWSTR, UINT, HKEY, PCWSTR, UINT, PSP_FILE_CALLBACK_W, PVOID, HDEVINFO, PSP_DEVINFO_DATA);

typedef LSTATUS (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LSTATUS (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

static const GUID kSynthClassGuid = {
    0xa1b2c3d4u, 0x1122u, 0x3344u,
    {0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc}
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

static BOOL set_single_inf(
    SetupDiSetDeviceInstallParamsWFn set_params,
    HDEVINFO set,
    PSP_DEVINFO_DATA dev,
    PCWSTR inf_path
) {
    SP_DEVINSTALL_PARAMS_W params;
    memset(&params, 0, sizeof(params));
    params.cbSize = sizeof(params);
    params.Flags = DI_ENUMSINGLEINF;
    wcsncpy(params.DriverPath, inf_path, MAX_PATH - 1);
    return set_params(set, dev, &params);
}

int main(void) {
    HMODULE setupapi = LoadLibraryA("setupapi.dll");
    HMODULE advapi32 = LoadLibraryA("advapi32.dll");
    CHECK(setupapi != NULL && advapi32 != NULL);

    // Probe candidate exports first.
    BIND(setupapi, pSetupAccessRunOnceNodeList, pSetupAccessRunOnceNodeListFn);
    BIND(setupapi, pSetupDestroyRunOnceNodeList, pSetupDestroyRunOnceNodeListFn);

    BIND(setupapi, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoListFn);
    BIND(setupapi, SetupDiDestroyDeviceInfoList, SetupDiDestroyDeviceInfoListFn);
    BIND(setupapi, SetupDiCreateDeviceInfoW, SetupDiCreateDeviceInfoWFn);
    BIND(setupapi, SetupDiRegisterDeviceInfo, SetupDiRegisterDeviceInfoFn);
    BIND(setupapi, SetupDiRemoveDevice, SetupDiRemoveDeviceFn);
    BIND(setupapi, SetupDiSetDeviceRegistryPropertyW, SetupDiSetDeviceRegistryPropertyWFn);
    BIND(setupapi, SetupDiSetDeviceInstallParamsW, SetupDiSetDeviceInstallParamsWFn);
    BIND(setupapi, SetupDiBuildDriverInfoList, SetupDiBuildDriverInfoListFn);
    BIND(setupapi, SetupDiEnumDriverInfoW, SetupDiEnumDriverInfoWFn);
    BIND(setupapi, SetupDiSetSelectedDriverW, SetupDiSetSelectedDriverWFn);
    BIND(setupapi, SetupDiSelectBestCompatDrv, SetupDiSelectBestCompatDrvFn);
    BIND(setupapi, SetupDiInstallDevice, SetupDiInstallDeviceFn);
    BIND(setupapi, SetupDiCallClassInstaller, SetupDiCallClassInstallerFn);
    BIND(setupapi, SetupDiOpenDevRegKey, SetupDiOpenDevRegKeyFn);
    BIND(setupapi, SetupDiGetClassDevsA, SetupDiGetClassDevsAFn);
    BIND(setupapi, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInfoFn);
    BIND(setupapi, SetupOpenInfFileW, SetupOpenInfFileWFn);
    BIND(setupapi, SetupCloseInfFile, SetupCloseInfFileFn);
    BIND(setupapi, SetupInstallFromInfSectionW, SetupInstallFromInfSectionWFn);

    BIND(advapi32, RegOpenKeyExW, RegOpenKeyExWFn);
    BIND(advapi32, RegQueryValueExW, RegQueryValueExWFn);
    BIND(advapi32, RegDeleteValueW, RegDeleteValueWFn);
    BIND(advapi32, RegCloseKey, RegCloseKeyFn);

    // 1. Empty baseline: Access returns NULL, Destroy is safe/idempotent,
    //    and neither clobbers LastError.
    ppSetupDestroyRunOnceNodeList();
    SetLastError(0x1357u);
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);
    CHECK(GetLastError() == 0x1357u);
    ppSetupDestroyRunOnceNodeList();
    CHECK(GetLastError() == 0x1357u);

    // Create guest temp workspace for test INFs.
    WCHAR tmp_base[MAX_PATH];
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_base);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH - 64);

    WCHAR tmp_dir[MAX_PATH];
    WCHAR good_inf[MAX_PATH];
    WCHAR nondev_inf[MAX_PATH];
    WCHAR bad_inf[MAX_PATH];
    _snwprintf(tmp_dir, MAX_PATH, L"%srunonce153_%lu", tmp_base, (unsigned long)GetCurrentProcessId());
    tmp_dir[MAX_PATH - 1] = 0;
    CreateDirectoryW(tmp_dir, NULL);
    _snwprintf(good_inf, MAX_PATH, L"%s\\guest_runonce.inf", tmp_dir);
    good_inf[MAX_PATH - 1] = 0;
    _snwprintf(nondev_inf, MAX_PATH, L"%s\\nondev_runonce.inf", tmp_dir);
    nondev_inf[MAX_PATH - 1] = 0;
    _snwprintf(bad_inf, MAX_PATH, L"%s\\bad_runonce.inf", tmp_dir);
    bad_inf[MAX_PATH - 1] = 0;

    const char *good_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=RunOnceTestClass\r\n"
        "ClassGUID={a1b2c3d4-1122-3344-5566-778899aabbcc}\r\n"
        "Provider=\"GuestProv\"\r\n"
        "DriverVer=01/01/2025,1.0.0.0\r\n"
        "[Manufacturer]\r\n"
        "\"GuestMfg\"=Models,NTamd64\r\n"
        "[Models.NTamd64]\r\n"
        "\"Guest RunOnce Device\"=InstallSec,ROOT\\RUNONCE153_GUEST\r\n"
        "[InstallSec.NTamd64]\r\n"
        "AddReg=RunOnceAdds\r\n"
        "[InstallSec.NTamd64.HW]\r\n"
        "AddReg=HwRunOnceAdds,GuestDevAdds\r\n"
        "[RunOnceAdds]\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,TaskOne,0,\"guest_one /a\"\r\n"
        "HKLM,SOFTWARE\\MICROSOFT\\WINDOWS\\CURRENTVERSION\\RUNONCE,TaskTwo,0x00020000,\"%SystemRoot%\\guest_two.exe\"\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,taskone,0,\"dup_ignored\"\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,EmptyCmd,0\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,SkipDelBit,0x00008000,\"ignored\"\r\n"
        "[HwRunOnceAdds]\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,HwTask,0,\"hw_cmd\"\r\n"
        "[GuestDevAdds]\r\n"
        "HKR,,GuestRo153Dword,0x00010001,99\r\n"
        "HKR,,GuestMarker,0,\"devparam_ok\"\r\n";

    const char *nondev_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "[PlainInstall]\r\n"
        "AddReg=PlainReg\r\n"
        "[PlainReg]\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,NonDevRo153,0,\"reg_only\"\r\n";

    const char *bad_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=RunOnceTestClass\r\n"
        "ClassGUID={a1b2c3d4-1122-3344-5566-778899aabbcc}\r\n"
        "Provider=\"GuestProv\"\r\n"
        "DriverVer=01/01/2025,1.0.0.0\r\n"
        "[Manufacturer]\r\n"
        "\"GuestMfg\"=Models,NTamd64\r\n"
        "[Models.NTamd64]\r\n"
        "\"Bad RunOnce Device\"=BadSec,ROOT\\RUNONCE153_BAD\r\n"
        "[BadSec.NTamd64]\r\n"
        "AddReg=BadAdds\r\n"
        "[BadAdds]\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,RollbackTask,0,\"never\"\r\n"
        "HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce\r\n";

    CHECK(write_text_file(good_inf, good_text));
    CHECK(write_text_file(nondev_inf, nondev_text));
    CHECK(write_text_file(bad_inf, bad_text));

    // 2. Negative: Unregistered (phantom) guest devnode cannot install.
    HDEVINFO set = pSetupDiCreateDeviceInfoList(&kSynthClassGuid, NULL);
    CHECK(set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA dev;
    memset(&dev, 0, sizeof(dev));
    dev.cbSize = sizeof(dev);
    CHECK(pSetupDiCreateDeviceInfoW(set, L"RUNONCE153GUEST", &kSynthClassGuid, NULL, NULL, DICD_GENERATE_ID, &dev));

    SetLastError(0);
    CHECK(pSetupDiInstallDevice(set, &dev) == FALSE);
    CHECK(GetLastError() == (DWORD)ERROR_NO_DRIVER_SELECTED);

    CHECK(set_single_inf(pSetupDiSetDeviceInstallParamsW, set, &dev, good_inf));
    CHECK(pSetupDiBuildDriverInfoList(set, &dev, SPDIT_CLASSDRIVER));
    SP_DRVINFO_DATA_W drv;
    memset(&drv, 0, sizeof(drv));
    drv.cbSize = sizeof(drv);
    CHECK(pSetupDiEnumDriverInfoW(set, &dev, SPDIT_CLASSDRIVER, 0, &drv));
    CHECK(pSetupDiSetSelectedDriverW(set, &dev, &drv));

    SetLastError(0);
    CHECK(pSetupDiInstallDevice(set, &dev) == FALSE);
    CHECK(GetLastError() == (DWORD)ERROR_DEVINFO_NOT_REGISTERED);
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);

    // 3. Positive: Register synthetic guest devnode, select compat driver, and
    //    install via SetupDiInstallDevice -> genuine RunOnceListHead producer.
    CHECK(pSetupDiRegisterDeviceInfo(set, &dev, 0, NULL, NULL, NULL));
    const WCHAR hw_id[] = L"ROOT\\RUNONCE153_GUEST\0";
    CHECK(pSetupDiSetDeviceRegistryPropertyW(
        set, &dev, SPDRP_HARDWAREID, (const BYTE *)hw_id, (DWORD)sizeof(hw_id)));
    CHECK(pSetupDiBuildDriverInfoList(set, &dev, SPDIT_COMPATDRIVER));
    CHECK(pSetupDiSelectBestCompatDrv(set, &dev));
    CHECK(pSetupDiInstallDevice(set, &dev));

    HANDLE heap = GetProcessHeap();
    CHECK(heap != NULL);

    PRUNONCE_NODE n0 = ppSetupAccessRunOnceNodeList();
    CHECK(n0 != NULL);
    CHECK(HeapSize(heap, 0, n0) == 0x20u);
    CHECK(n0->Name != NULL && n0->Value != NULL);
    CHECK(wcscmp(n0->Name, L"TaskOne") == 0);
    CHECK(wcscmp(n0->Value, L"guest_one /a") == 0);
    CHECK(n0->Flags == 0u);
    CHECK(HeapSize(heap, 0, n0->Name) == (wcslen(L"TaskOne") + 1u) * sizeof(WCHAR));
    CHECK(HeapSize(heap, 0, n0->Value) == (wcslen(L"guest_one /a") + 1u) * sizeof(WCHAR));

    PRUNONCE_NODE n1 = n0->Next;
    CHECK(n1 != NULL);
    CHECK(wcscmp(n1->Name, L"TaskTwo") == 0);
    CHECK(wcscmp(n1->Value, L"%SystemRoot%\\guest_two.exe") == 0);
    CHECK(n1->Flags == 0u);

    PRUNONCE_NODE n2 = n1->Next;
    CHECK(n2 != NULL);
    CHECK(wcscmp(n2->Name, L"EmptyCmd") == 0);
    CHECK(wcscmp(n2->Value, L"") == 0);
    CHECK(n2->Flags == 0u);

    PRUNONCE_NODE n3 = n2->Next;
    CHECK(n3 != NULL);
    CHECK(wcscmp(n3->Name, L"HwTask") == 0);
    CHECK(wcscmp(n3->Value, L"hw_cmd") == 0);
    CHECK(n3->Flags == 0u);
    CHECK(n3->Next == NULL);

    // Caller Flags mutation persists across Access and DIF_INSTALLDEVICE dedup.
    n0->Flags = 1u;
    CHECK(ppSetupAccessRunOnceNodeList() == n0);
    CHECK(n0->Flags == 1u);
    CHECK(pSetupDiCallClassInstaller(DIF_INSTALLDEVICE, set, &dev));
    CHECK(ppSetupAccessRunOnceNodeList() == n0);
    CHECK(n0->Flags == 1u);
    CHECK(n3->Next == NULL);

    HKEY ro_key = NULL;
    LSTATUS ro_status = pRegOpenKeyExW(HKEY_LOCAL_MACHINE,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce", 0, KEY_QUERY_VALUE, &ro_key);
    CHECK(ro_status == ERROR_SUCCESS || ro_status == ERROR_FILE_NOT_FOUND);
    if (ro_status == ERROR_SUCCESS) {
        const PCWSTR intercepted[] = { L"TaskOne", L"TaskTwo", L"EmptyCmd", L"HwTask", L"SkipDelBit" };
        for (size_t i = 0; i < sizeof(intercepted) / sizeof(intercepted[0]); ++i) {
            DWORD kind = 0, cb = 0;
            CHECK(pRegQueryValueExW(ro_key, intercepted[i], NULL, &kind, NULL, &cb) == ERROR_FILE_NOT_FOUND);
        }
        pRegCloseKey(ro_key);
    }

    // HKR AddReg populated the guest device's DIREG_DEV key.
    HKEY dev_key = pSetupDiOpenDevRegKey(set, &dev, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_QUERY_VALUE);
    CHECK(dev_key != INVALID_HANDLE_VALUE);
    DWORD dw_kind = 0, dw_val = 0, dw_cb = sizeof(dw_val);
    CHECK(pRegQueryValueExW(dev_key, L"GuestRo153Dword", NULL, &dw_kind, (LPBYTE)&dw_val, &dw_cb) == ERROR_SUCCESS);
    CHECK(dw_kind == REG_DWORD && dw_val == 99u);
    {
        WCHAR marker[64];
        DWORD m_kind = 0, m_cb = sizeof(marker);
        memset(marker, 0, sizeof(marker));
        CHECK(pRegQueryValueExW(dev_key, L"GuestMarker", NULL, &m_kind, (LPBYTE)marker, &m_cb) == ERROR_SUCCESS);
        CHECK(m_kind == REG_SZ && wcscmp(marker, L"devparam_ok") == 0);
    }
    pRegCloseKey(dev_key);

    // 4. Positive: Destroy clears head & frees list; double-destroy is safe;
    //    subsequent guest device install repopulates fresh nodes with Flags == 0.
    ppSetupDestroyRunOnceNodeList();
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);
    ppSetupDestroyRunOnceNodeList();
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);

    CHECK(pSetupDiCallClassInstaller(DIF_INSTALLDEVICE, set, &dev));
    PRUNONCE_NODE fresh = ppSetupAccessRunOnceNodeList();
    CHECK(fresh != NULL);
    CHECK(wcscmp(fresh->Name, L"TaskOne") == 0);
    CHECK(fresh->Flags == 0u);
    ppSetupDestroyRunOnceNodeList();
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);

    // 5. Negative: Removed guest devnode fails with ERROR_NO_SUCH_DEVINST.
    CHECK(pSetupDiRemoveDevice(set, &dev));
    SetLastError(0);
    CHECK(pSetupDiInstallDevice(set, &dev) == FALSE);
    CHECK(GetLastError() == (DWORD)ERROR_NO_SUCH_DEVINST);
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);
    CHECK(pSetupDiDestroyDeviceInfoList(set));

    // 6. Negative: Non-device SetupInstallFromInfSectionW writes registry and
    //    does NOT populate RunOnceListHead.
    HINF hinf = pSetupOpenInfFileW(nondev_inf, NULL, INF_STYLE_WIN4, NULL);
    CHECK(hinf != INVALID_HANDLE_VALUE);
    CHECK(pSetupInstallFromInfSectionW(
        NULL, hinf, L"PlainInstall", SPINST_REGISTRY, NULL, NULL, 0, NULL, NULL, NULL, NULL));
    pSetupCloseInfFile(hinf);
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);
    CHECK(pRegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce",
        0, KEY_QUERY_VALUE | KEY_SET_VALUE, &ro_key) == ERROR_SUCCESS);
    {
        WCHAR val[64];
        DWORD kind = 0, cb = sizeof(val);
        memset(val, 0, sizeof(val));
        CHECK(pRegQueryValueExW(ro_key, L"NonDevRo153", NULL, &kind, (LPBYTE)val, &cb) == ERROR_SUCCESS);
        CHECK(kind == REG_SZ && wcscmp(val, L"reg_only") == 0);
        pRegDeleteValueW(ro_key, L"NonDevRo153");
    }
    pRegCloseKey(ro_key);

    // 7. Negative: Malformed RunOnce AddReg line fails atomically with
    //    ERROR_INVALID_DATA without publishing earlier entries.
    HDEVINFO bad_set = pSetupDiCreateDeviceInfoList(&kSynthClassGuid, NULL);
    CHECK(bad_set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA bad_dev;
    memset(&bad_dev, 0, sizeof(bad_dev));
    bad_dev.cbSize = sizeof(bad_dev);
    CHECK(pSetupDiCreateDeviceInfoW(bad_set, L"RUNONCE153BAD", &kSynthClassGuid, NULL, NULL, DICD_GENERATE_ID, &bad_dev));
    CHECK(pSetupDiRegisterDeviceInfo(bad_set, &bad_dev, 0, NULL, NULL, NULL));
    const WCHAR bad_hw[] = L"ROOT\\RUNONCE153_BAD\0";
    CHECK(pSetupDiSetDeviceRegistryPropertyW(
        bad_set, &bad_dev, SPDRP_HARDWAREID, (const BYTE *)bad_hw, (DWORD)sizeof(bad_hw)));
    CHECK(set_single_inf(pSetupDiSetDeviceInstallParamsW, bad_set, &bad_dev, bad_inf));
    CHECK(pSetupDiBuildDriverInfoList(bad_set, &bad_dev, SPDIT_COMPATDRIVER));
    CHECK(pSetupDiSelectBestCompatDrv(bad_set, &bad_dev));
    SetLastError(0);
    CHECK(pSetupDiInstallDevice(bad_set, &bad_dev) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);
    CHECK(pSetupDiRemoveDevice(bad_set, &bad_dev));
    CHECK(pSetupDiDestroyDeviceInfoList(bad_set));

    // 8. Negative: Host display device stays rejected by DIF_INSTALLDEVICE and
    //    never populates RunOnceListHead.
    HDEVINFO host_set = pSetupDiGetClassDevsA(&kDisplayClassGuid, NULL, NULL, DIGCF_PRESENT);
    CHECK(host_set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA host_dev;
    memset(&host_dev, 0, sizeof(host_dev));
    host_dev.cbSize = sizeof(host_dev);
    CHECK(pSetupDiEnumDeviceInfo(host_set, 0, &host_dev));
    SetLastError(0);
    CHECK(pSetupDiCallClassInstaller(DIF_INSTALLDEVICE, host_set, &host_dev) == FALSE);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    CHECK(ppSetupAccessRunOnceNodeList() == NULL);
    CHECK(pSetupDiDestroyDeviceInfoList(host_set));

    // Clean up temporary INF files and directory.
    DeleteFileW(good_inf);
    DeleteFileW(nondev_inf);
    DeleteFileW(bad_inf);
    RemoveDirectoryW(tmp_dir);
    ppSetupDestroyRunOnceNodeList();

    puts("PASS zero_runonce153");
    return 0;
}
