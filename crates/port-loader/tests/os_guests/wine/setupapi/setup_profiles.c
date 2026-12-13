// Offline guest-only registry probe. Run in the isolated runtime harness.
// All configuration data is created under a newly allocated volatile key.
#undef _WIN32_WINNT
#include "check.h"
#include <setupapi.h>
#include <cfgmgr32.h>

// Zig's MinGW headers omit this declaration. Wine 12.0-rc2 include/setupapi.h.
WINSETUPAPI BOOL WINAPI SetupDiSetDevicePropertyW(HDEVINFO, PSP_DEVINFO_DATA, const DEVPROPKEY *, DEVPROPTYPE,
                                                  const BYTE *, DWORD, DWORD);

#define LOAD(dll, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(dll, #fn); \
    CHECK(p##fn != NULL)

static int profiles(HMODULE adv, HMODULE setup, HMODULE cm) {
    LOAD(adv, RegCreateKeyExW);
    LOAD(adv, RegSetValueExW);
    LOAD(adv, RegCloseKey);
    LOAD(adv, GetCurrentHwProfileA);
    LOAD(adv, GetCurrentHwProfileW);
    LOAD(setup, SetupDiGetHwProfileList);
    LOAD(setup, SetupDiGetHwProfileListExW);
    LOAD(setup, SetupDiGetHwProfileFriendlyNameA);
    LOAD(setup, SetupDiGetHwProfileFriendlyNameExW);
    LOAD(cm, CM_Is_Dock_Station_Present);
    LOAD(cm, CM_Is_Dock_Station_Present_Ex);

    HKEY config, profile;
    DWORD active_id = 7, docked = 2;
    const WCHAR id[] = L"{13452234-BFE2-457A-9757-0123456789AB}";
    const WCHAR title[] = L"Desk profile";
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, L"SYSTEM\\CurrentControlSet\\Control\\IDConfigDB", 0, NULL,
                            REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &config, NULL));
    CHECK(!pRegSetValueExW(config, L"CurrentConfig", 0, REG_DWORD, (BYTE *)&active_id, 4));
    CHECK(!pRegCreateKeyExW(config, L"Hardware Profiles\\0007", 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS,
                            NULL, &profile, NULL));
    CHECK(!pRegSetValueExW(profile, L"FriendlyName", 0, REG_SZ, (BYTE *)title, sizeof(title)));
    CHECK(!pRegSetValueExW(profile, L"HwProfileGuid", 0, REG_SZ, (BYTE *)id, sizeof(id)));
    CHECK(!pRegSetValueExW(profile, L"DockState", 0, REG_DWORD, (BYTE *)&docked, 4));
    HW_PROFILE_INFOA a = {0};
    HW_PROFILE_INFOW w = {0};
    CHECK(pGetCurrentHwProfileW(&w) && pGetCurrentHwProfileA(&a));
    CHECK(!wcscmp(w.szHwProfileGuid, id) && !wcscmp(w.szHwProfileName, title));
    CHECK(!strcmp(a.szHwProfileGuid, "{13452234-BFE2-457A-9757-0123456789AB}"));
    CHECK(!strcmp(a.szHwProfileName, "Desk profile"));
    CHECK(a.dwDockInfo == DOCKINFO_DOCKED && w.dwDockInfo == DOCKINFO_DOCKED);
    BOOL present = FALSE;
    CHECK(pCM_Is_Dock_Station_Present(&present) == CR_SUCCESS && present == TRUE);
    docked = 1;
    CHECK(!pRegSetValueExW(profile, L"DockState", 0, REG_DWORD, (BYTE *)&docked, 4));
    CHECK(pCM_Is_Dock_Station_Present_Ex(&present, NULL) == CR_SUCCESS && present == FALSE);
    CHECK(!pRegCloseKey(profile));
    CHECK(!pRegCreateKeyExW(config, L"Hardware Profiles\\0002", 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS,
                            NULL, &profile, NULL));
    const WCHAR other[] = L"Second";
    CHECK(!pRegSetValueExW(profile, L"FriendlyName", 0, REG_SZ, (BYTE *)other, sizeof(other)));
    CHECK(!pRegCloseKey(profile));
    CHECK(!pRegCloseKey(config));

    DWORD list[3] = {99, 99, 99}, count = 0, current = 0;
    CHECK(!pSetupDiGetHwProfileList(list, 1, &count, &current));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && count == 2 && list[0] == 2 && list[1] == 99);
    CHECK(pSetupDiGetHwProfileListExW(list, 2, &count, &current, NULL, NULL));
    CHECK(count == 2 && current == 1 && list[1] == active_id && list[2] == 99);
    WCHAR name[80];
    CHAR narrow[80];
    CHECK(!pSetupDiGetHwProfileFriendlyNameExW(0, NULL, 0, &count, NULL, NULL));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && count == sizeof(title) / sizeof(WCHAR));
    CHECK(pSetupDiGetHwProfileFriendlyNameExW(0, name, count, NULL, NULL, NULL));
    CHECK(!wcscmp(name, title));
    CHECK(pSetupDiGetHwProfileFriendlyNameA(2, narrow, 80, &count));
    CHECK(count == 7 && !strcmp(narrow, "Second"));
    return 0;
}

// The current display is already present when we subscribe. Registration
// must not invent a new arrival or create an additional interface.
static DWORD CALLBACK unexpected(HCMNOTIFICATION h, PVOID context, CM_NOTIFY_ACTION action,
                                 PCM_NOTIFY_EVENT_DATA data, DWORD size) {
    (void)h;
    (void)action;
    (void)data;
    (void)size;
    *(volatile DWORD *)context = 1;
    return ERROR_SUCCESS;
}

static int registrations(HMODULE adv, HMODULE setup, HMODULE cm, HDEVINFO set, PSP_DEVINFO_DATA device) {
    LOAD(adv, RegCreateKeyExW);
    LOAD(adv, RegSetValueExW);
    LOAD(adv, RegCloseKey);
    LOAD(cm, CM_Register_Notification);
    LOAD(cm, CM_Unregister_Notification);
    LOAD(setup, SetupDiCreateDeviceInterfaceA);
    LOAD(setup, SetupDiCreateDeviceInterfaceW);
    LOAD(setup, SetupDiDeleteDeviceInterfaceData);
    LOAD(setup, SetupDiEnumDeviceInterfaces);
    LOAD(setup, SetupDiOpenDeviceInterfaceRegKey);
    LOAD(setup, SetupDiCallClassInstaller);
    const GUID display = {0x5b45201d, 0xf2f2, 0x4f3b, {0x85, 0xbb, 0x30, 0xff, 0x1f, 0x95, 0x35, 0x99}};
    CM_NOTIFY_FILTER filter = {0};
    HCMNOTIFICATION watch = NULL;
    volatile DWORD unexpected_event = 0;
    filter.cbSize = sizeof filter;
    filter.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE;
    filter.u.DeviceInterface.ClassGuid = display;
    filter.Flags = CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES;
    CHECK(pCM_Register_Notification(&filter, (void *)&unexpected_event, unexpected, &watch) ==
          CR_INVALID_DATA);
    CHECK(!watch);
    filter.Flags = 0;
    CHECK(pCM_Register_Notification(&filter, (void *)&unexpected_event, unexpected, &watch) == CR_SUCCESS);
    CHECK(watch);
    SP_DEVICE_INTERFACE_DATA data = {0};
    CHECK(!pSetupDiCreateDeviceInterfaceA(set, device, &display, NULL, 0, &data));
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);
    data.cbSize = sizeof data;
    CHECK(pSetupDiEnumDeviceInterfaces(set, device, &display, 0, &data));
    CHECK(data.Flags == SPINT_ACTIVE);
    ULONG_PTR first = data.Reserved;
    CHECK(pSetupDiCreateDeviceInterfaceW(set, device, &display, NULL, 0, &data));
    CHECK(data.Reserved == first);
    CHECK(!pSetupDiEnumDeviceInterfaces(set, device, &display, 1, &data));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(pSetupDiDeleteDeviceInterfaceData(set, &data));
    CHECK(pSetupDiCreateDeviceInterfaceA(set, device, &display, NULL, 0, &data));
    CHECK(data.Reserved != first);
    HKEY params = pSetupDiOpenDeviceInterfaceRegKey(set, &data, 0, KEY_QUERY_VALUE);
    CHECK(params && params != INVALID_HANDLE_VALUE && !pRegCloseKey(params));
    CHECK(pCM_Unregister_Notification(watch) == CR_SUCCESS);
    CHECK(!unexpected_event);
    CHECK(!pSetupDiCallClassInstaller(DIF_SELECTBESTCOMPATDRV, set, device));
    CHECK(GetLastError() == (DWORD)ERROR_NO_COMPAT_DRIVERS);

    HKEY cls;
    const WCHAR key[] = L"SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &cls,
                            NULL));
    const WCHAR empty[] = L"";
    CHECK(!pRegSetValueExW(cls, L"Installer32", 0, REG_SZ, (BYTE *)empty, sizeof empty));
    CHECK(!pRegCloseKey(cls));
    CHECK(!pSetupDiCallClassInstaller(DIF_SELECTBESTCOMPATDRV, set, device));
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    return 0;
}

static int class_list(HMODULE adv, HMODULE setup, HMODULE cm) {
    LOAD(adv, RegCreateKeyExW);
    LOAD(adv, RegSetValueExW);
    LOAD(adv, RegCloseKey);
    LOAD(setup, SetupDiBuildClassInfoList);
    LOAD(setup, SetupDiBuildClassInfoListExA);
    LOAD(setup, SetupDiClassGuidsFromNameW);
    LOAD(cm, CM_Get_Class_PropertyW);
    LOAD(cm, CM_Enumerate_Classes);

    const GUID display = {0x4d36e968, 0xe325, 0x11ce, {0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18}};
    const GUID hid = {0x745a17a0, 0x74d3, 0x11d0, {0xb6, 0xfe, 0x00, 0xa0, 0xc9, 0x0f, 0x57, 0xda}};
    const WCHAR display_key[] =
        L"SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
    const WCHAR hid_key[] =
        L"SYSTEM\\CurrentControlSet\\Control\\Class\\{745a17a0-74d3-11d0-b6fe-00a0c90f57da}";
    HKEY first, second;
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, display_key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS,
                            NULL, &first, NULL));
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, hid_key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &second, NULL));
    const WCHAR label[] = L"TestClass", empty[] = L"";
    CHECK(!pRegSetValueExW(first, L"Class", 0, REG_SZ, (BYTE *)label, sizeof label));
    CHECK(!pRegSetValueExW(second, L"Class", 0, REG_SZ, (BYTE *)label, sizeof label));
    CHECK(!pRegSetValueExW(first, L"NoDisplayClass", 0, REG_SZ, (BYTE *)empty, sizeof empty));
    CHECK(!pRegSetValueExW(second, L"NoInstallClass", 0, REG_SZ, (BYTE *)empty, sizeof empty));
    GUID out[2];
    DWORD count;
    CHECK(pSetupDiBuildClassInfoList(DIBCI_NODISPLAYCLASS, out, 2, &count));
    CHECK(count == 1 && !memcmp(&hid, out, sizeof hid));
    CHECK(pSetupDiBuildClassInfoListExA(DIBCI_NOINSTALLCLASS, out, 2, &count, NULL, NULL));
    CHECK(count == 1 && !memcmp(&display, out, sizeof display));
    CHECK(pSetupDiBuildClassInfoList(DIBCI_NOINSTALLCLASS | DIBCI_NODISPLAYCLASS, NULL, 0, &count));
    CHECK(!count);
    CHECK(pSetupDiBuildClassInfoList(0, out, 2, &count) && count == 2);
    CHECK(!pRegSetValueExW(first, L"NoUseClass", 0, REG_SZ, (BYTE *)empty, sizeof empty));
    CHECK(!pRegCloseKey(second) && !pRegCloseKey(first));
    CHECK(pSetupDiBuildClassInfoList(0, out, 2, &count) && count == 1 && !memcmp(out, &hid, sizeof hid));
    CHECK(!pSetupDiClassGuidsFromNameW(L"TESTclass", out, 1, &count));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && count == 2 && !memcmp(out, &hid, sizeof hid));
    CHECK(pSetupDiClassGuidsFromNameW(label, out, 2, &count) && count == 2 &&
          !memcmp(&out[1], &display, sizeof display));
    CHECK(pCM_Enumerate_Classes(1, out, 0) == CR_SUCCESS && !memcmp(out, &display, sizeof display));

    DEVPROPKEY no_display = {{0x259abffc, 0x50a7, 0x47ce, {0xaf, 0x08, 0x68, 0xc9, 0xa7, 0xd7, 0x33, 0x66}},
                             8};
    DEVPROPTYPE type = 0;
    ULONG length = 1;
    BYTE result[2] = {0, 0xcc};
    CHECK(pCM_Get_Class_PropertyW(&display, &no_display, &type, result, &length, 0) == CR_SUCCESS);
    CHECK(type == DEVPROP_TYPE_BOOLEAN && length == 1 && result[0] == 0xff && result[1] == 0xcc);
    CHECK(pCM_Get_Class_PropertyW(&hid, &no_display, &type, result, &length, 0) == CR_NO_SUCH_VALUE);

    const WCHAR path[] = L"SYSTEM\\CurrentControlSet\\Control\\CoDeviceInstallers";
    const WCHAR name[] = L"{4d36e968-e325-11ce-bfc1-08002be10318}";
    const WCHAR names[] = L"fixture1.dll,Handle\0fixture2.dll,Dispatch\0";
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, path, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &first, NULL));
    CHECK(!pRegSetValueExW(first, name, 0, REG_MULTI_SZ, (BYTE *)names, sizeof names));
    CHECK(!pRegCloseKey(first));
    DEVPROPKEY co = {{0x713d1703, 0xa2e2, 0x49f5, {0x92, 0x14, 0x56, 0x47, 0x2e, 0xf3, 0xda, 0x5c}}, 2};
    WCHAR actual[64];
    length = sizeof actual;
    CHECK(pCM_Get_Class_PropertyW(&display, &co, &type, (BYTE *)actual, &length, 0) == CR_SUCCESS);
    CHECK(type == DEVPROP_TYPE_STRING_LIST && length == sizeof names && !memcmp(actual, names, sizeof names));
    return 0;
}

static int service_metadata(HMODULE adv, HMODULE setup, HMODULE cm, HDEVINFO set, PSP_DEVINFO_DATA dev,
                            const WCHAR *id) {
    LOAD(adv, RegCreateKeyExW);
    LOAD(adv, RegSetValueExW);
    LOAD(adv, RegCloseKey);
    LOAD(cm, CM_Get_Device_ID_List_SizeW);
    LOAD(cm, CM_Get_Device_ID_ListW);
    LOAD(cm, CM_Get_DevNode_Registry_PropertyA);
    LOAD(cm, CM_Get_DevNode_PropertyW);
    LOAD(setup, SetupDiGetDeviceRegistryPropertyW);
    LOAD(setup, SetupDiSetDevicePropertyW);

    const WCHAR prefix[] = L"SYSTEM\\CurrentControlSet\\Enum\\";
    WCHAR path[256];
    const size_t bytes = (wcslen(id) + 1) * sizeof(WCHAR);
    CHECK(sizeof(prefix) + bytes <= sizeof(path));
    memcpy(path, prefix, sizeof(prefix) - sizeof(WCHAR));
    memcpy(path + sizeof(prefix) / sizeof(WCHAR) - 1, id, bytes);
    HKEY key;
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, path, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &key, NULL));
    const WCHAR service[] = L"DisplayProbe", ids[] = L"PCI\\FIRST\0PCI\\SECOND\0";
    DWORD flags = 0x81234567;
    CHECK(!pRegSetValueExW(key, L"CompatibleIDs", 0, REG_MULTI_SZ, (BYTE *)ids, sizeof ids));
    CHECK(!pRegSetValueExW(key, L"Service", 0, REG_SZ, (BYTE *)service, sizeof service));
    CHECK(!pRegSetValueExW(key, L"ConfigFlags", 0, REG_DWORD, (BYTE *)&flags, sizeof flags));
    CHECK(!pRegCloseKey(key));
    WCHAR out[240];
    ULONG n = 0, ty = 0;
    const ULONG filter =
        CM_GETIDLIST_FILTER_SERVICE | CM_GETIDLIST_FILTER_PRESENT | CM_GETIDLIST_DONOTGENERATE;
    CHECK(pCM_Get_Device_ID_List_SizeW(&n, L"dISPLAYprobe", filter) == CR_SUCCESS && n == wcslen(id) + 2);
    CHECK(pCM_Get_Device_ID_ListW(service, out, n, filter) == CR_SUCCESS);
    CHECK(!wcscmp(id, out) && !out[n - 1]);
    CHECK(pCM_Get_Device_ID_List_SizeW(&n, L"MissingProbe", filter) == CR_SUCCESS && n == 1);
    n = sizeof out;
    CHECK(pCM_Get_DevNode_Registry_PropertyA(dev->DevInst, CM_DRP_SERVICE, &ty, out, &n, 0) == CR_SUCCESS);
    CHECK(ty == REG_SZ && n == 13 && !strcmp((const char *)out, "DisplayProbe"));
    CHECK(
        pSetupDiGetDeviceRegistryPropertyW(set, dev, SPDRP_COMPATIBLEIDS, &ty, (BYTE *)out, sizeof out, &n));
    CHECK(ty == REG_MULTI_SZ && n == sizeof ids && !memcmp(out, ids, n));
    const DEVPROPKEY config = {{0xa45c254e, 0xdf1c, 0x4efd, {0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0}},
                               12};
    DWORD got = 0;
    n = sizeof got;
    CHECK(pCM_Get_DevNode_PropertyW(dev->DevInst, &config, &ty, (PBYTE)&got, &n, 0) == CR_SUCCESS);
    CHECK(ty == DEVPROP_TYPE_UINT32 && n == sizeof got && got == flags);
    CHECK(!pSetupDiSetDevicePropertyW(set, dev, &config, DEVPROP_TYPE_EMPTY, NULL, 0, 0));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    return 0;
}

static int device_metadata(HMODULE adv, HMODULE setup, HMODULE cm) {
    LOAD(adv, RegSetValueExW);
    LOAD(adv, RegCloseKey);
    LOAD(setup, SetupDiGetClassDevsW);
    LOAD(setup, SetupDiEnumDeviceInfo);
    LOAD(setup, SetupDiGetDeviceInstanceIdW);
    LOAD(setup, SetupDiDestroyDeviceInfoList);
    LOAD(setup, SetupDiSetDevicePropertyW);
    LOAD(setup, SetupDiGetDevicePropertyW);
    LOAD(setup, SetupDiDeleteDevRegKey);
    LOAD(cm, CM_Get_DevNode_PropertyW);
    LOAD(cm, CM_Set_DevNode_Property_ExW);
    LOAD(cm, CM_Open_DevNode_Key);
    LOAD(cm, CM_Get_HW_Prof_FlagsW);
    const GUID cls = {0x4d36e968, 0xe325, 0x11ce, {0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18}};
    HDEVINFO set = pSetupDiGetClassDevsW(&cls, NULL, NULL, DIGCF_PRESENT);
    CHECK(set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA d = {0};
    d.cbSize = sizeof(d);
    CHECK(pSetupDiEnumDeviceInfo(set, 0, &d));
    WCHAR instance[200];
    CHECK(pSetupDiGetDeviceInstanceIdW(set, &d, instance, 200, NULL));
    CHECK(!service_metadata(adv, setup, cm, set, &d, instance));
    DWORD flags = 4, actual = 0;
    HKEY key = NULL;
    CHECK(pCM_Open_DevNode_Key(d.DevInst, KEY_SET_VALUE, 0, RegDisposition_OpenAlways, &key,
                               CM_REGISTRY_CONFIG) == CR_SUCCESS);
    CHECK(!pRegSetValueExW(key, L"CSConfigFlags", 0, REG_DWORD, (BYTE *)&flags, 4));
    CHECK(!pRegCloseKey(key));
    CHECK(pCM_Get_HW_Prof_FlagsW(instance, 0, &actual, 0) == CR_SUCCESS && actual == flags);

    const DEVPROPKEY property = {
        {0xe0f42a15, 0x70ad, 0x4f62, {0x8e, 0x48, 0x61, 0x2b, 0x0d, 0x32, 0x8e, 0xcb}}, 0x12345};
    const DWORD value = 0x1234abcd;
    CHECK(pSetupDiSetDevicePropertyW(set, &d, &property, DEVPROP_TYPE_UINT32, (PBYTE)&value, 4, 0));
    DEVPROPTYPE type = 0;
    ULONG length = 4;
    DWORD got = 0;
    CHECK(pCM_Get_DevNode_PropertyW(d.DevInst, &property, &type, (PBYTE)&got, &length, 0) == CR_SUCCESS);
    CHECK(length == 4 && type == DEVPROP_TYPE_UINT32 && value == got);
    CHECK(pCM_Open_DevNode_Key(d.DevInst, KEY_QUERY_VALUE, 0, RegDisposition_OpenAlways, &key, 0) ==
          CR_SUCCESS);
    CHECK(!pRegCloseKey(key));
    CHECK(pSetupDiDeleteDevRegKey(set, &d, DICS_FLAG_GLOBAL, 0, DIREG_DEV));
    CHECK(pSetupDiGetDevicePropertyW(set, &d, &property, &type, (PBYTE)&got, 4, &length, 0));
    CHECK(got == value && length == 4);
    CHECK(pCM_Set_DevNode_Property_ExW(d.DevInst, &property, DEVPROP_TYPE_EMPTY, NULL, 0, 0, NULL) ==
          CR_SUCCESS);
    CHECK(!pSetupDiGetDevicePropertyW(set, &d, &property, &type, (PBYTE)&got, 4, &length, 0));
    CHECK(GetLastError() == ERROR_NOT_FOUND && !length);
    CHECK(!registrations(adv, setup, cm, set, &d));
    CHECK(pSetupDiDestroyDeviceInfoList(set));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryA("advapi32.dll"), setup = LoadLibraryA("setupapi.dll"),
            cm = LoadLibraryA("cfgmgr32.dll");
    CHECK(adv && setup && cm);
    LOAD(adv, RegCreateKeyExW);
    LOAD(adv, RegOverridePredefKey);
    LOAD(adv, RegCloseKey);
    LOAD(adv, RegDeleteTreeW);
    const WCHAR fixture[] = L"Software\\SetupProfileProbe_fea26090";
    DWORD disposition = 0;
    HKEY root;
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER, fixture, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &root, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    HKEY current;
    CHECK(!pRegCreateKeyExW(root, L"CurrentConfig", 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &current, NULL));
    CHECK(!pRegOverridePredefKey(HKEY_LOCAL_MACHINE, root));
    CHECK(!pRegOverridePredefKey(HKEY_CURRENT_CONFIG, current));
    int result = profiles(adv, setup, cm) || device_metadata(adv, setup, cm) || class_list(adv, setup, cm);
    CHECK(!pRegOverridePredefKey(HKEY_CURRENT_CONFIG, NULL));
    CHECK(!pRegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL));
    CHECK(!pRegCloseKey(current));
    CHECK(!pRegCloseKey(root));
    CHECK(!pRegDeleteTreeW(HKEY_CURRENT_USER, fixture));
    CHECK(!result);
    puts("setup profiles ok");
    puts("PASS setup_profiles");
    return 0;
}
