// Win64 guest test for cfgmgr32.dll and setupapi.dll providers:
// - cfgmgr32.dll: CM_MapCrToSpErr, DevSetObjectProperties,
//   CMP_GetServerSideDeviceInstallFlags, CMP_WaitServicesAvailable
// - setupapi.dll: SetupDiDeleteDeviceRegKey, CenterWindowRelativeToParent,
//   GetVersionInfoFromImage, pSetupMakeSurePathExists,
//   AddTagToGroupOrderListEntry, pSetupAddTagToGroupOrderListEntry,
//   SetupGetInfSections, ExtensionPropSheetPageProc, SetupDiGetWizardPage,
//   SetupDiGetClassDevPropertySheetsA, SetupDiGetClassDevPropertySheetsW
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <prsht.h>
#include <setupapi.h>
#include <cfgmgr32.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress(lib, #name); CHECK(p##name)

typedef struct {
    DEVPROPKEY Key;
    ULONG Store;
    PCWSTR LocaleName;
} ZDevPropCompKey;

typedef struct {
    ZDevPropCompKey CompKey;
    DEVPROPTYPE Type;
    ULONG BufferSize;
    PVOID Buffer;
} ZDevProperty;

_Static_assert(sizeof(ZDevProperty) == 48, "Win64 DEVPROPERTY size");
_Static_assert(offsetof(ZDevProperty, Type) == 32, "DEVPROPERTY.Type offset");
_Static_assert(offsetof(ZDevProperty, BufferSize) == 36, "DEVPROPERTY.BufferSize offset");
_Static_assert(offsetof(ZDevProperty, Buffer) == 40, "DEVPROPERTY.Buffer offset");
_Static_assert(sizeof(SP_PROPSHEETPAGE_REQUEST) == 24, "Win64 SP_PROPSHEETPAGE_REQUEST size");
_Static_assert(sizeof(SP_ADDPROPERTYPAGE_DATA) == 192, "Win64 SP_ADDPROPERTYPAGE_DATA size");
_Static_assert(offsetof(SP_ADDPROPERTYPAGE_DATA, DynamicPages) == 16, "DynamicPages offset");
_Static_assert(offsetof(SP_ADDPROPERTYPAGE_DATA, NumDynamicPages) == 176, "NumDynamicPages offset");
_Static_assert(sizeof(SP_INSTALLWIZARD_DATA) == 208, "Win64 SP_INSTALLWIZARD_DATA size");
_Static_assert(sizeof(PROPSHEETHEADERA) >= 72, "Win64 PROPSHEETHEADERA size");
_Static_assert(sizeof(PROPSHEETHEADERW) >= 72, "Win64 PROPSHEETHEADERW size");
_Static_assert(offsetof(PROPSHEETHEADERW, nPages) == 40, "PROPSHEETHEADERW.nPages offset");
_Static_assert(offsetof(PROPSHEETHEADERW, phpage) == 56, "PROPSHEETHEADERW.phpage offset");

// cfgmgr32.dll
typedef DWORD (WINAPI *fn_CM_MapCrToSpErr)(CONFIGRET, DWORD);
typedef HRESULT (WINAPI *fn_DevSetObjectProperties)(ULONG, PCWSTR, ULONG, const ZDevProperty *);
typedef HRESULT (WINAPI *fn_DevGetObjectProperties)(ULONG, PCWSTR, ULONG, ULONG, const ZDevPropCompKey *, PULONG, const ZDevProperty **);
typedef VOID (WINAPI *fn_DevFreeObjectProperties)(ULONG, const ZDevProperty *);
typedef CONFIGRET (WINAPI *fn_CMP_GetServerSideDeviceInstallFlags)(PULONG, ULONG, HMACHINE);
typedef CONFIGRET (WINAPI *fn_CMP_WaitServicesAvailable)(HMACHINE);
typedef CONFIGRET (WINAPI *fn_CM_Connect_MachineW)(PCWSTR, PHMACHINE);
typedef CONFIGRET (WINAPI *fn_CM_Disconnect_Machine)(HMACHINE);
typedef CONFIGRET (WINAPI *fn_CM_Get_Device_IDW)(DEVINST, PWSTR, ULONG, ULONG);

// setupapi.dll
typedef HDEVINFO (WINAPI *fn_SetupDiCreateDeviceInfoList)(const GUID *, HWND);
typedef BOOL (WINAPI *fn_SetupDiDestroyDeviceInfoList)(HDEVINFO);
typedef BOOL (WINAPI *fn_SetupDiCreateDeviceInfoW)(HDEVINFO, PCWSTR, const GUID *, PCWSTR, HWND, DWORD, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *fn_SetupDiRegisterDeviceInfo)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, PSP_DETSIG_CMPPROC, PVOID, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *fn_SetupDiRemoveDevice)(HDEVINFO, PSP_DEVINFO_DATA);
typedef HKEY (WINAPI *fn_SetupDiCreateDevRegKeyW)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, DWORD, DWORD, HINF, PCWSTR);
typedef HKEY (WINAPI *fn_SetupDiOpenDevRegKey)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, DWORD, DWORD, REGSAM);
typedef BOOL (WINAPI *fn_SetupDiDeleteDeviceRegKey)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, DWORD, DWORD);
typedef BOOL (WINAPI *fn_SetupDiSetClassInstallParamsW)(HDEVINFO, PSP_DEVINFO_DATA, PSP_CLASSINSTALL_HEADER, DWORD);
typedef HKEY (WINAPI *fn_SetupDiOpenClassRegKeyExW)(const GUID *, REGSAM, DWORD, PCWSTR, PVOID);
typedef VOID (WINAPI *fn_CenterWindowRelativeToParent)(HWND);
typedef BOOL (WINAPI *fn_GetVersionInfoFromImage)(PCWSTR, PULARGE_INTEGER, PWORD);
typedef DWORD (WINAPI *fn_pSetupMakeSurePathExists)(PCWSTR);
typedef LONG (WINAPI *fn_AddTagToGroupOrderListEntry)(PCWSTR, DWORD, DWORD);
typedef HINF (WINAPI *fn_SetupOpenInfFileW)(PCWSTR, PCWSTR, DWORD, PUINT);
typedef BOOL (WINAPI *fn_SetupOpenAppendInfFileW)(PCWSTR, HINF, PUINT);
typedef VOID (WINAPI *fn_SetupCloseInfFile)(HINF);
typedef BOOL (WINAPI *fn_SetupGetInfSections)(HINF, PWSTR, UINT, PUINT);
typedef BOOL (WINAPI *fn_ExtensionPropSheetPageProc)(PSP_PROPSHEETPAGE_REQUEST, LPFNADDPROPSHEETPAGE, LPARAM);
typedef HPROPSHEETPAGE (WINAPI *fn_SetupDiGetWizardPage)(HDEVINFO, PSP_DEVINFO_DATA, PSP_INSTALLWIZARD_DATA, DWORD, DWORD);
typedef BOOL (WINAPI *fn_SetupDiGetClassDevPropertySheetsA)(HDEVINFO, PSP_DEVINFO_DATA, LPPROPSHEETHEADERA, DWORD, PDWORD, DWORD);
typedef BOOL (WINAPI *fn_SetupDiGetClassDevPropertySheetsW)(HDEVINFO, PSP_DEVINFO_DATA, LPPROPSHEETHEADERW, DWORD, PDWORD, DWORD);

// advapi32.dll / user32.dll / comctl32.dll
typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);
typedef HWND (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *fn_GetWindowRect)(HWND, LPRECT);
typedef BOOL (WINAPI *fn_DestroyWindow)(HWND);
typedef HPROPSHEETPAGE (WINAPI *fn_CreatePropertySheetPageW)(LPCPROPSHEETPAGEW);
typedef BOOL (WINAPI *fn_DestroyPropertySheetPage)(HPROPSHEETPAGE);

typedef struct {
    HPROPSHEETPAGE page;
    BOOL accept;
    DWORD calls;
} ExtCbState;

static BOOL CALLBACK ext_add_page_cb(HPROPSHEETPAGE page, LPARAM lparam) {
    ExtCbState *st = (ExtCbState *)(uintptr_t)lparam;
    if (!st) return FALSE;
    st->calls++;
    st->page = page;
    return st->accept;
}

static void put_u16(unsigned char *p, WORD v) {
    p[0] = (unsigned char)(v & 0xFF);
    p[1] = (unsigned char)((v >> 8) & 0xFF);
}

static void put_u32(unsigned char *p, DWORD v) {
    p[0] = (unsigned char)(v & 0xFF);
    p[1] = (unsigned char)((v >> 8) & 0xFF);
    p[2] = (unsigned char)((v >> 16) & 0xFF);
    p[3] = (unsigned char)((v >> 24) & 0xFF);
}

static size_t append_ver_node(
    unsigned char *buf,
    size_t pos,
    const char *key,
    WORD val_len,
    WORD w_type,
    const unsigned char *val,
    size_t val_bytes,
    const unsigned char *children,
    size_t child_bytes
) {
    size_t start = pos;
    put_u16(buf + pos, 0); pos += 2;
    put_u16(buf + pos, val_len); pos += 2;
    put_u16(buf + pos, w_type); pos += 2;
    for (const char *s = key; ; s++) {
        put_u16(buf + pos, (WORD)(unsigned char)*s);
        pos += 2;
        if (*s == 0) break;
    }
    while (pos % 4 != 0) buf[pos++] = 0;
    if (val_bytes > 0) {
        memcpy(buf + pos, val, val_bytes);
        pos += val_bytes;
    }
    while (pos % 4 != 0) buf[pos++] = 0;
    if (child_bytes > 0) {
        memcpy(buf + pos, children, child_bytes);
        pos += child_bytes;
    }
    put_u16(buf + start, (WORD)(pos - start));
    return pos;
}

static size_t build_version_pe(unsigned char *img, size_t cap, DWORD ver_ms, DWORD ver_ls, WORD lang_id) {
    unsigned char fixed[52];
    memset(fixed, 0, sizeof(fixed));
    put_u32(fixed + 0, 0xFEEF04BDu);
    put_u32(fixed + 8, ver_ms);
    put_u32(fixed + 12, ver_ls);

    unsigned char trans_val[4];
    put_u16(trans_val + 0, lang_id);
    put_u16(trans_val + 2, 0x04B0u);

    unsigned char trans_node[128];
    size_t trans_len = append_ver_node(trans_node, 0, "Translation", 4, 0, trans_val, 4, NULL, 0);
    unsigned char vfi_node[256];
    size_t vfi_len = append_ver_node(vfi_node, 0, "VarFileInfo", 0, 1, NULL, 0, trans_node, trans_len);
    unsigned char ver_blob[512];
    size_t ver_len = append_ver_node(ver_blob, 0, "VS_VERSION_INFO", 52, 0, fixed, 52, vfi_node, vfi_len);

    const DWORD rsrc_rva = 0x1000u;
    const size_t rsrc_off = 0x200u;
    const DWORD data_rel = 0x60u;
    const DWORD rsrc_size = data_rel + (DWORD)ver_len;
    const size_t total = rsrc_off + rsrc_size;
    if (total > cap) return 0;

    memset(img, 0, total);
    img[0] = 'M'; img[1] = 'Z';
    put_u32(img + 60, 64u);
    img[64] = 'P'; img[65] = 'E';
    put_u16(img + 70, 1u);
    put_u16(img + 84, 240u);
    const size_t opt = 88u;
    put_u16(img + opt, 0x020Bu);
    put_u32(img + opt + 108, 16u);
    put_u32(img + opt + 128, rsrc_rva);
    put_u32(img + opt + 132, rsrc_size);

    const size_t sec = opt + 240u;
    memcpy(img + sec, ".rsrc", 5);
    put_u32(img + sec + 8, rsrc_size);
    put_u32(img + sec + 12, rsrc_rva);
    put_u32(img + sec + 16, rsrc_size);
    put_u32(img + sec + 20, (DWORD)rsrc_off);

    // Level 0: RT_VERSION (16) -> subdir @ 24
    put_u16(img + rsrc_off + 14, 1u);
    put_u32(img + rsrc_off + 16, 16u);
    put_u32(img + rsrc_off + 20, 0x80000000u | 24u);
    // Level 1: ID 1 -> subdir @ 48
    put_u16(img + rsrc_off + 24 + 14, 1u);
    put_u32(img + rsrc_off + 24 + 16, 1u);
    put_u32(img + rsrc_off + 24 + 20, 0x80000000u | 48u);
    // Level 2: lang_id -> data entry @ 72
    put_u16(img + rsrc_off + 48 + 14, 1u);
    put_u32(img + rsrc_off + 48 + 16, (DWORD)lang_id);
    put_u32(img + rsrc_off + 48 + 20, 72u);
    // Data entry @ 72
    put_u32(img + rsrc_off + 72, rsrc_rva + data_rel);
    put_u32(img + rsrc_off + 76, (DWORD)ver_len);
    memcpy(img + rsrc_off + data_rel, ver_blob, ver_len);
    return total;
}

static BOOL write_all(PCWSTR path, const void *data, DWORD len) {
    HANDLE hf = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(hf, data, len, &written, NULL) && written == len;
    CloseHandle(hf);
    return ok;
}

static BOOL multisz_contains(const WCHAR *msz, PCWSTR needle) {
    const WCHAR *p = msz;
    while (*p != 0) {
        if (_wcsicmp(p, needle) == 0) return TRUE;
        p += wcslen(p) + 1;
    }
    return FALSE;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE cm = LoadLibraryA("cfgmgr32.dll");
    HMODULE setup = LoadLibraryA("setupapi.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    HMODULE user = LoadLibraryA("user32.dll");
    HMODULE comctl = LoadLibraryA("comctl32.dll");
    CHECK(cm && setup && adv && user && comctl);
    CHECK(is_port_builtin(cm) && is_port_builtin(setup));

    // Proposed cfgmgr32.dll providers (4)
    GET(cm, fn_CM_MapCrToSpErr, CM_MapCrToSpErr);
    GET(cm, fn_DevSetObjectProperties, DevSetObjectProperties);
    GET(cm, fn_CMP_GetServerSideDeviceInstallFlags, CMP_GetServerSideDeviceInstallFlags);
    GET(cm, fn_CMP_WaitServicesAvailable, CMP_WaitServicesAvailable);
    // Existing cfgmgr32.dll helpers
    GET(cm, fn_DevGetObjectProperties, DevGetObjectProperties);
    GET(cm, fn_DevFreeObjectProperties, DevFreeObjectProperties);
    GET(cm, fn_CM_Connect_MachineW, CM_Connect_MachineW);
    GET(cm, fn_CM_Disconnect_Machine, CM_Disconnect_Machine);
    GET(cm, fn_CM_Get_Device_IDW, CM_Get_Device_IDW);

    // Proposed setupapi.dll providers (11)
    GET(setup, fn_SetupDiDeleteDeviceRegKey, SetupDiDeleteDeviceRegKey);
    GET(setup, fn_CenterWindowRelativeToParent, CenterWindowRelativeToParent);
    GET(setup, fn_GetVersionInfoFromImage, GetVersionInfoFromImage);
    GET(setup, fn_pSetupMakeSurePathExists, pSetupMakeSurePathExists);
    GET(setup, fn_AddTagToGroupOrderListEntry, AddTagToGroupOrderListEntry);
    GET(setup, fn_AddTagToGroupOrderListEntry, pSetupAddTagToGroupOrderListEntry);
    GET(setup, fn_SetupGetInfSections, SetupGetInfSections);
    GET(setup, fn_ExtensionPropSheetPageProc, ExtensionPropSheetPageProc);
    GET(setup, fn_SetupDiGetWizardPage, SetupDiGetWizardPage);
    GET(setup, fn_SetupDiGetClassDevPropertySheetsA, SetupDiGetClassDevPropertySheetsA);
    GET(setup, fn_SetupDiGetClassDevPropertySheetsW, SetupDiGetClassDevPropertySheetsW);
    // Existing setupapi.dll helpers
    GET(setup, fn_SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoList);
    GET(setup, fn_SetupDiDestroyDeviceInfoList, SetupDiDestroyDeviceInfoList);
    GET(setup, fn_SetupDiCreateDeviceInfoW, SetupDiCreateDeviceInfoW);
    GET(setup, fn_SetupDiRegisterDeviceInfo, SetupDiRegisterDeviceInfo);
    GET(setup, fn_SetupDiRemoveDevice, SetupDiRemoveDevice);
    GET(setup, fn_SetupDiCreateDevRegKeyW, SetupDiCreateDevRegKeyW);
    GET(setup, fn_SetupDiOpenDevRegKey, SetupDiOpenDevRegKey);
    GET(setup, fn_SetupDiSetClassInstallParamsW, SetupDiSetClassInstallParamsW);
    GET(setup, fn_SetupDiOpenClassRegKeyExW, SetupDiOpenClassRegKeyExW);
    GET(setup, fn_SetupOpenInfFileW, SetupOpenInfFileW);
    GET(setup, fn_SetupOpenAppendInfFileW, SetupOpenAppendInfFileW);
    GET(setup, fn_SetupCloseInfFile, SetupCloseInfFile);

    // advapi32 / user32 / comctl32 helpers
    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegOpenKeyExW, RegOpenKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegQueryValueExW, RegQueryValueExW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegCloseKey, RegCloseKey);
    GET(user, fn_CreateWindowExW, CreateWindowExW);
    GET(user, fn_GetWindowRect, GetWindowRect);
    GET(user, fn_DestroyWindow, DestroyWindow);
    GET(comctl, fn_CreatePropertySheetPageW, CreatePropertySheetPageW);
    GET(comctl, fn_DestroyPropertySheetPage, DestroyPropertySheetPage);

    // 1. CM_MapCrToSpErr
    CHECK(pCM_MapCrToSpErr(CR_SUCCESS, 99u) == ERROR_SUCCESS);
    CHECK(pCM_MapCrToSpErr(CR_NO_SUCH_DEVNODE, 99u) == (DWORD)ERROR_NO_SUCH_DEVINST);
    CHECK(pCM_MapCrToSpErr(CR_INVALID_DEVNODE, 99u) == (DWORD)ERROR_NO_SUCH_DEVINST);
    CHECK(pCM_MapCrToSpErr(CR_ALREADY_SUCH_DEVNODE, 99u) == (DWORD)ERROR_DEVINST_ALREADY_EXISTS);
    CHECK(pCM_MapCrToSpErr(CR_INVALID_DEVICE_ID, 99u) == (DWORD)ERROR_INVALID_DEVINST_NAME);
    CHECK(pCM_MapCrToSpErr(CR_NO_SUCH_DEVICE_INTERFACE, 99u) == (DWORD)ERROR_NO_SUCH_DEVICE_INTERFACE);
    CHECK(pCM_MapCrToSpErr(CR_ACCESS_DENIED, 99u) == ERROR_ACCESS_DENIED);
    CHECK(pCM_MapCrToSpErr(0xFFFFu, 0x1234u) == 0x1234u);

    // 2. CMP_WaitServicesAvailable & CMP_GetServerSideDeviceInstallFlags
    CHECK(pCMP_WaitServicesAvailable(NULL) == CR_SUCCESS);
    HMACHINE mach = NULL;
    CHECK(pCM_Connect_MachineW(NULL, &mach) == CR_SUCCESS && mach != NULL);
    CHECK(pCMP_WaitServicesAvailable(mach) == CR_SUCCESS);
    CHECK(pCMP_WaitServicesAvailable((HMACHINE)(uintptr_t)0xDEAD) == CR_CALL_NOT_IMPLEMENTED);

    unsigned char flag_raw[8];
    memset(flag_raw, 0xAA, sizeof(flag_raw));
    CHECK(pCMP_GetServerSideDeviceInstallFlags(NULL, 0, NULL) == CR_INVALID_POINTER);
    CHECK(pCMP_GetServerSideDeviceInstallFlags((PULONG)(flag_raw + 1), 1, NULL) == CR_INVALID_FLAG);
    CHECK(pCMP_GetServerSideDeviceInstallFlags((PULONG)(flag_raw + 1), 0, (HMACHINE)(uintptr_t)0xDEAD) == CR_CALL_NOT_IMPLEMENTED);

    HKEY policy_key = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        L"SYSTEM\\CurrentControlSet\\Control\\DeviceInstall\\Settings",
        0, NULL, 0, KEY_ALL_ACCESS, NULL, &policy_key, NULL) == ERROR_SUCCESS);
    DWORD policy_val = 0x00000005u;
    CHECK(pRegSetValueExW(
        policy_key, L"ServerSideDeviceInstallFlags", 0, REG_DWORD,
        (const BYTE *)&policy_val, sizeof(policy_val)) == ERROR_SUCCESS);
    CHECK(pCMP_GetServerSideDeviceInstallFlags((PULONG)(flag_raw + 1), 0, mach) == CR_SUCCESS);
    DWORD got_flags = 0;
    memcpy(&got_flags, flag_raw + 1, sizeof(got_flags));
    CHECK(got_flags == policy_val);
    CHECK(flag_raw[0] == 0xAA && flag_raw[5] == 0xAA);
    pRegDeleteValueW(policy_key, L"ServerSideDeviceInstallFlags");
    CHECK(pCMP_GetServerSideDeviceInstallFlags((PULONG)(flag_raw + 1), 0, NULL) == CR_SUCCESS);
    memcpy(&got_flags, flag_raw + 1, sizeof(got_flags));
    CHECK(got_flags == 0u);
    pRegCloseKey(policy_key);
    CHECK(pCM_Disconnect_Machine(mach) == CR_SUCCESS);

    // 3. Synthetic guest device for DevSetObjectProperties, SetupDiDeleteDeviceRegKey,
    //    ExtensionPropSheetPageProc, SetupDiGetWizardPage, and SetupDiGetClassDevPropertySheetsA/W
    const GUID cls_guid = {0x99887766u, 0x5544u, 0x3322u, {0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88}};
    HDEVINFO set = pSetupDiCreateDeviceInfoList(&cls_guid, NULL);
    CHECK(set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA dev;
    memset(&dev, 0, sizeof(dev));
    dev.cbSize = sizeof(dev);
    CHECK(pSetupDiCreateDeviceInfoW(set, L"ZEROSETUPDEV", &cls_guid, NULL, NULL, DICD_GENERATE_ID, &dev));
    CHECK(pSetupDiRegisterDeviceInfo(set, &dev, 0, NULL, NULL, NULL));

    WCHAR dev_id[256];
    CHECK(pCM_Get_Device_IDW(dev.DevInst, dev_id, 256, 0) == CR_SUCCESS);

    // 3a. DevSetObjectProperties (unaligned input + round-trip via DevGetObjectProperties + delete + negatives)
    const DEVPROPKEY prop_key = {
        {0x44556677u, 0x8899u, 0xAABBu, {0xCC, 0xDD, 0xEE, 0xFF, 0x01, 0x02, 0x03, 0x04}},
        21u
    };
    DWORD prop_val = 0x13579BDFu;
    ZDevProperty prop;
    memset(&prop, 0, sizeof(prop));
    prop.CompKey.Key = prop_key;
    prop.CompKey.Store = 0; // DEVPROP_STORE_SYSTEM
    prop.Type = DEVPROP_TYPE_UINT32;
    prop.BufferSize = sizeof(prop_val);
    prop.Buffer = &prop_val;

    unsigned char unaligned_prop[sizeof(ZDevProperty) + 4];
    memset(unaligned_prop, 0xCC, sizeof(unaligned_prop));
    memcpy(unaligned_prop + 1, &prop, sizeof(prop));
    CHECK(pDevSetObjectProperties(3u, dev_id, 1u, (const ZDevProperty *)(unaligned_prop + 1)) == S_OK);

    ULONG got_count = 0;
    const ZDevProperty *got_props = NULL;
    CHECK(pDevGetObjectProperties(3u, dev_id, 0u, 1u, &prop.CompKey, &got_count, &got_props) == S_OK);
    CHECK(got_count == 1u && got_props != NULL);
    CHECK(got_props[0].Type == DEVPROP_TYPE_UINT32 && got_props[0].BufferSize == 4u && got_props[0].Buffer != NULL);
    DWORD read_back = 0;
    memcpy(&read_back, got_props[0].Buffer, sizeof(read_back));
    CHECK(read_back == prop_val);
    pDevFreeObjectProperties(got_count, got_props);

    // Delete via DEVPROP_TYPE_EMPTY
    prop.Type = DEVPROP_TYPE_EMPTY;
    prop.BufferSize = 0;
    prop.Buffer = NULL;
    CHECK(pDevSetObjectProperties(3u, dev_id, 1u, &prop) == S_OK);
    got_count = 0;
    got_props = NULL;
    CHECK(pDevGetObjectProperties(3u, dev_id, 0u, 1u, &prop.CompKey, &got_count, &got_props) == S_OK);
    CHECK(got_count == 1u && got_props != NULL && got_props[0].Type == DEVPROP_TYPE_EMPTY);
    pDevFreeObjectProperties(got_count, got_props);

    // Negative DevSetObjectProperties checks
    CHECK(pDevSetObjectProperties(0u, dev_id, 0u, NULL) == E_INVALIDARG);
    CHECK(pDevSetObjectProperties(3u, L"ROOT\\ABSENT\\9999", 0u, NULL) == (HRESULT)0x80070002u);
    prop.CompKey.Store = 1; // DEVPROP_STORE_USER
    prop.Type = DEVPROP_TYPE_UINT32;
    prop.BufferSize = sizeof(prop_val);
    prop.Buffer = &prop_val;
    CHECK(pDevSetObjectProperties(3u, dev_id, 1u, &prop) == E_NOTIMPL);

    // 3b. SetupDiDeleteDeviceRegKey
    HKEY dev_key = pSetupDiCreateDevRegKeyW(set, &dev, DICS_FLAG_GLOBAL, 0, DIREG_DEV, NULL, NULL);
    CHECK(dev_key != INVALID_HANDLE_VALUE);
    DWORD marker = 42u;
    CHECK(pRegSetValueExW(dev_key, L"ZeroMarker", 0, REG_DWORD, (const BYTE *)&marker, sizeof(marker)) == ERROR_SUCCESS);
    pRegCloseKey(dev_key);

    HKEY opened = pSetupDiOpenDevRegKey(set, &dev, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_QUERY_VALUE);
    CHECK(opened != INVALID_HANDLE_VALUE);
    pRegCloseKey(opened);

    CHECK(pSetupDiDeleteDeviceRegKey(set, &dev, DICS_FLAG_GLOBAL, 0, DIREG_DEV));
    CHECK(pSetupDiOpenDevRegKey(set, &dev, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_QUERY_VALUE) == INVALID_HANDLE_VALUE);
    CHECK(!pSetupDiDeleteDeviceRegKey(set, &dev, 0, 0, DIREG_DEV));
    CHECK(GetLastError() == ERROR_INVALID_FLAGS);
    CHECK(!pSetupDiDeleteDeviceRegKey(set, &dev, DICS_FLAG_GLOBAL, 0, 99u));
    CHECK(GetLastError() == ERROR_INVALID_FLAGS);

    // 3c. ExtensionPropSheetPageProc (unaligned request, accept + reject + negative)
    SP_PROPSHEETPAGE_REQUEST psr;
    memset(&psr, 0, sizeof(psr));
    psr.cbSize = sizeof(psr);
    psr.PageRequested = SPPSR_SELECT_DEVICE_RESOURCES;
    psr.DeviceInfoSet = set;
    psr.DeviceInfoData = &dev;
    unsigned char psr_raw[sizeof(SP_PROPSHEETPAGE_REQUEST) + 4];
    memset(psr_raw, 0, sizeof(psr_raw));
    memcpy(psr_raw + 1, &psr, sizeof(psr));

    ExtCbState cb_accept = {NULL, TRUE, 0};
    CHECK(pExtensionPropSheetPageProc((PSP_PROPSHEETPAGE_REQUEST)(psr_raw + 1), ext_add_page_cb, (LPARAM)(uintptr_t)&cb_accept));
    CHECK(cb_accept.calls == 1u && cb_accept.page != NULL);
    CHECK(pDestroyPropertySheetPage(cb_accept.page));

    ExtCbState cb_reject = {NULL, FALSE, 0};
    CHECK(!pExtensionPropSheetPageProc(&psr, ext_add_page_cb, (LPARAM)(uintptr_t)&cb_reject));
    CHECK(cb_reject.calls == 1u && cb_reject.page != NULL);
    CHECK(!pDestroyPropertySheetPage(cb_reject.page)); // already destroyed by ExtensionPropSheetPageProc

    psr.PageRequested = SPPSR_ENUM_ADV_DEVICE_PROPERTIES;
    CHECK(!pExtensionPropSheetPageProc(&psr, ext_add_page_cb, (LPARAM)(uintptr_t)&cb_accept));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 3d. SetupDiGetWizardPage
    SP_INSTALLWIZARD_DATA wiz;
    memset(&wiz, 0, sizeof(wiz));
    wiz.ClassInstallHeader.cbSize = sizeof(SP_CLASSINSTALL_HEADER);
    wiz.ClassInstallHeader.InstallFunction = DIF_INSTALLWIZARD;
    HPROPSHEETPAGE wiz_page = pSetupDiGetWizardPage(set, &dev, &wiz, SPWPT_SELECTDEVICE, SPWP_USE_DEVINFO_DATA);
    CHECK(wiz_page != NULL);
    CHECK(pDestroyPropertySheetPage(wiz_page));

    CHECK(pSetupDiGetWizardPage(set, &dev, &wiz, 99u, 0) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSetupDiGetWizardPage(set, &dev, &wiz, SPWPT_SELECTDEVICE, 0x80u) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_FLAGS);

    // 3e. SetupDiGetClassDevPropertySheetsA & SetupDiGetClassDevPropertySheetsW
    PROPSHEETPAGEW psp_desc;
    memset(&psp_desc, 0, sizeof(psp_desc));
    psp_desc.dwSize = sizeof(psp_desc);
    HPROPSHEETPAGE dyn_page = pCreatePropertySheetPageW(&psp_desc);
    CHECK(dyn_page != NULL);

    SP_ADDPROPERTYPAGE_DATA add_params;
    memset(&add_params, 0, sizeof(add_params));
    add_params.ClassInstallHeader.cbSize = sizeof(SP_CLASSINSTALL_HEADER);
    add_params.ClassInstallHeader.InstallFunction = DIF_ADDPROPERTYPAGE_ADVANCED;
    add_params.DynamicPages[0] = dyn_page;
    add_params.NumDynamicPages = 1u;
    CHECK(pSetupDiSetClassInstallParamsW(set, &dev, &add_params.ClassInstallHeader, sizeof(add_params)));

    PROPSHEETHEADERW pshw;
    memset(&pshw, 0, sizeof(pshw));
    pshw.dwSize = sizeof(pshw);
    unsigned char req_raw[8];
    memset(req_raw, 0xEE, sizeof(req_raw));
    CHECK(!pSetupDiGetClassDevPropertySheetsW(set, &dev, &pshw, 0u, (PDWORD)(req_raw + 1), DIGCDP_FLAG_ADVANCED));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    DWORD req_pages = 0;
    memcpy(&req_pages, req_raw + 1, sizeof(req_pages));
    CHECK(req_pages == 1u);

    HPROPSHEETPAGE page_arr[4] = {0};
    pshw.nPages = 0;
    pshw.phpage = page_arr;
    req_pages = 0;
    CHECK(pSetupDiGetClassDevPropertySheetsW(set, &dev, &pshw, 4u, &req_pages, DIGCDP_FLAG_ADVANCED));
    CHECK(req_pages == 1u && pshw.nPages == 1u && page_arr[0] == dyn_page);

    PROPSHEETHEADERA psha;
    memset(&psha, 0, sizeof(psha));
    psha.dwSize = sizeof(psha);
    HPROPSHEETPAGE page_arr_a[4] = {0};
    psha.phpage = page_arr_a;
    req_pages = 0;
    CHECK(pSetupDiGetClassDevPropertySheetsA(set, &dev, &psha, 4u, &req_pages, DIGCDP_FLAG_ADVANCED));
    CHECK(req_pages == 1u && psha.nPages == 1u && page_arr_a[0] == dyn_page);

    // Negative property sheet checks
    pshw.dwFlags = PSH_PROPSHEETPAGE;
    CHECK(!pSetupDiGetClassDevPropertySheetsW(set, &dev, &pshw, 4u, &req_pages, DIGCDP_FLAG_ADVANCED));
    CHECK(GetLastError() == ERROR_INVALID_FLAGS);
    pshw.dwFlags = 0;
    CHECK(!pSetupDiGetClassDevPropertySheetsW(set, &dev, &pshw, 4u, &req_pages, DIGCDP_FLAG_REMOTE_ADVANCED));
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    // Malformed EnumPropPages32 on class key -> ERROR_INVALID_PROPPAGE_PROVIDER
    HKEY cls_key = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        L"SYSTEM\\CurrentControlSet\\Control\\Class\\{99887766-5544-3322-1122-334455667788}",
        0, NULL, 0, KEY_ALL_ACCESS, NULL, &cls_key, NULL) == ERROR_SUCCESS);
    const WCHAR bad_prov[] = L"malformed_without_comma";
    CHECK(pRegSetValueExW(cls_key, L"EnumPropPages32", 0, REG_SZ, (const BYTE *)bad_prov, sizeof(bad_prov)) == ERROR_SUCCESS);
    CHECK(!pSetupDiGetClassDevPropertySheetsW(set, &dev, &pshw, 4u, &req_pages, DIGCDP_FLAG_ADVANCED));
    CHECK(GetLastError() == (DWORD)ERROR_INVALID_PROPPAGE_PROVIDER);
    pRegDeleteValueW(cls_key, L"EnumPropPages32");
    pRegCloseKey(cls_key);

    CHECK(pDestroyPropertySheetPage(dyn_page));
    CHECK(pSetupDiRemoveDevice(set, &dev));
    CHECK(pSetupDiDestroyDeviceInfoList(set));

    // 4. CenterWindowRelativeToParent
    HWND owner = pCreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 100, 200, 400, 300, NULL, NULL, NULL, NULL);
    CHECK(owner != NULL);
    HWND popup = pCreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 100, 60, owner, NULL, NULL, NULL);
    CHECK(popup != NULL);
    pCenterWindowRelativeToParent(popup);
    RECT rc = {0};
    CHECK(pGetWindowRect(popup, &rc));
    CHECK(rc.left == 250 && rc.top == 320 && (rc.right - rc.left) == 100 && (rc.bottom - rc.top) == 60);
    pCenterWindowRelativeToParent(NULL);
    pCenterWindowRelativeToParent(owner);
    CHECK(pDestroyWindow(popup));
    CHECK(pDestroyWindow(owner));

    // 5. pSetupMakeSurePathExists & GetVersionInfoFromImage
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);

    WCHAR sample_pe[MAX_PATH];
    WCHAR nested_dir[MAX_PATH];
    _snwprintf(nested_dir, MAX_PATH, L"%szsetup_dir\\sub1\\sub2", temp_dir);
    _snwprintf(sample_pe, MAX_PATH, L"%s\\sample.dll", nested_dir);

    CHECK(ppSetupMakeSurePathExists(sample_pe) == ERROR_SUCCESS);
    DWORD dir_attrs = GetFileAttributesW(nested_dir);
    CHECK(dir_attrs != INVALID_FILE_ATTRIBUTES && (dir_attrs & FILE_ATTRIBUTE_DIRECTORY) != 0);
    CHECK(GetFileAttributesW(sample_pe) == INVALID_FILE_ATTRIBUTES);
    CHECK(ppSetupMakeSurePathExists(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(ppSetupMakeSurePathExists(L"") == ERROR_INVALID_PARAMETER);

    unsigned char pe_img[1536];
    size_t pe_len = build_version_pe(pe_img, sizeof(pe_img), 0x00030007u, 0x0001002Au, 0x0409u);
    CHECK(pe_len > 0);
    CHECK(write_all(sample_pe, pe_img, (DWORD)pe_len));

    unsigned char ver_raw[12];
    unsigned char lang_raw[6];
    memset(ver_raw, 0xAA, sizeof(ver_raw));
    memset(lang_raw, 0xBB, sizeof(lang_raw));
    CHECK(pGetVersionInfoFromImage(sample_pe, (PULARGE_INTEGER)(ver_raw + 1), (PWORD)(lang_raw + 1)));
    ULONGLONG got_ver = 0;
    WORD got_lang = 0;
    memcpy(&got_ver, ver_raw + 1, sizeof(got_ver));
    memcpy(&got_lang, lang_raw + 1, sizeof(got_lang));
    CHECK(got_ver == 0x000300070001002AULL);
    CHECK(got_lang == 0x0409u);
    CHECK(ver_raw[0] == 0xAA && ver_raw[9] == 0xAA && lang_raw[0] == 0xBB && lang_raw[3] == 0xBB);
    CHECK(!pGetVersionInfoFromImage(NULL, (PULARGE_INTEGER)(ver_raw + 1), (PWORD)(lang_raw + 1)));
    WCHAR missing_pe[MAX_PATH];
    _snwprintf(missing_pe, MAX_PATH, L"%s\\missing.dll", nested_dir);
    CHECK(!pGetVersionInfoFromImage(missing_pe, (PULARGE_INTEGER)(ver_raw + 1), (PWORD)(lang_raw + 1)));
    DeleteFileW(sample_pe);

    // 6. AddTagToGroupOrderListEntry & pSetupAddTagToGroupOrderListEntry
    const WCHAR test_grp[] = L"ZeroSetupOrderGroup";
    CHECK(pAddTagToGroupOrderListEntry(test_grp, 10u, 0u) == ERROR_SUCCESS);
    CHECK(ppSetupAddTagToGroupOrderListEntry(test_grp, 20u, 0u) == ERROR_SUCCESS);
    CHECK(pAddTagToGroupOrderListEntry(test_grp, 30u, SPSVCINST_TAGTOFRONT) == ERROR_SUCCESS);
    CHECK(pAddTagToGroupOrderListEntry(NULL, 1u, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(ppSetupAddTagToGroupOrderListEntry(test_grp, 0u, 0u) == ERROR_INVALID_PARAMETER);

    HKEY gol_key = NULL;
    CHECK(pRegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        L"SYSTEM\\CurrentControlSet\\Control\\GroupOrderList",
        0, KEY_QUERY_VALUE | KEY_SET_VALUE, &gol_key) == ERROR_SUCCESS);
    DWORD gol_type = 0;
    DWORD gol_vals[8] = {0};
    DWORD gol_size = sizeof(gol_vals);
    CHECK(pRegQueryValueExW(gol_key, test_grp, NULL, &gol_type, (LPBYTE)gol_vals, &gol_size) == ERROR_SUCCESS);
    CHECK(gol_type == REG_BINARY && gol_size == 16u);
    CHECK(gol_vals[0] == 3u && gol_vals[1] == 30u && gol_vals[2] == 10u && gol_vals[3] == 20u);
    pRegDeleteValueW(gol_key, test_grp);
    pRegCloseKey(gol_key);

    // 7. SetupGetInfSections (base + appended INF, deduplication, unaligned buffer & negatives)
    WCHAR inf1_path[MAX_PATH];
    WCHAR inf2_path[MAX_PATH];
    _snwprintf(inf1_path, MAX_PATH, L"%s\\base.inf", nested_dir);
    _snwprintf(inf2_path, MAX_PATH, L"%s\\extra.inf", nested_dir);
    const char inf1_txt[] = "[Version]\r\nSignature=\"$Windows NT$\"\r\n[Alpha]\r\nk=1\r\n";
    const char inf2_txt[] = "[Version]\r\nSignature=\"$Windows NT$\"\r\n[alpha]\r\nk=2\r\n[Beta]\r\nk=3\r\n";
    CHECK(write_all(inf1_path, inf1_txt, (DWORD)(sizeof(inf1_txt) - 1)));
    CHECK(write_all(inf2_path, inf2_txt, (DWORD)(sizeof(inf2_txt) - 1)));

    HINF hinf = pSetupOpenInfFileW(inf1_path, NULL, INF_STYLE_WIN4, NULL);
    CHECK(hinf != INVALID_HANDLE_VALUE);
    CHECK(pSetupOpenAppendInfFileW(inf2_path, hinf, NULL));

    unsigned char need_raw[8];
    memset(need_raw, 0xCC, sizeof(need_raw));
    CHECK(pSetupGetInfSections(hinf, NULL, 0u, (PUINT)(need_raw + 1)));
    UINT needed = 0;
    memcpy(&needed, need_raw + 1, sizeof(needed));
    CHECK(needed == 20u); // "Version\0Alpha\0Beta\0\0"

    CHECK(!pSetupGetInfSections(hinf, NULL, 4u, NULL));
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);

    WCHAR tiny[4];
    CHECK(!pSetupGetInfSections(hinf, tiny, 4u, &needed));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && needed == 20u);

    unsigned char sec_raw[128];
    memset(sec_raw, 0xDD, sizeof(sec_raw));
    CHECK(pSetupGetInfSections(hinf, (PWSTR)(sec_raw + 1), 32u, (PUINT)(need_raw + 1)));
    memcpy(&needed, need_raw + 1, sizeof(needed));
    CHECK(needed == 20u);
    WCHAR secs[32];
    memcpy(secs, sec_raw + 1, needed * sizeof(WCHAR));
    CHECK(multisz_contains(secs, L"Version"));
    CHECK(multisz_contains(secs, L"Alpha"));
    CHECK(multisz_contains(secs, L"Beta"));

    pSetupCloseInfFile(hinf);
    CHECK(!pSetupGetInfSections(hinf, secs, 32u, &needed));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    DeleteFileW(inf1_path);
    DeleteFileW(inf2_path);

    puts("PASS zero_setup");
    return 0;
}
