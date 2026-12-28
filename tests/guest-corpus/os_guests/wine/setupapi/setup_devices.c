// Offline Win64 guest. All list selections and parameters belong to this HDEVINFO.
// Device and class registry data are read-only. No driver or hardware operations.
#undef _WIN32_WINNT
#include "check.h"
#include <setupapi.h>
#include <cfgmgr32.h>
#include <stddef.h>

#define LOAD(dll, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(dll, #fn); \
    CHECK(p##fn != NULL)

_Static_assert(sizeof(CM_NOTIFY_FILTER) == 416, "Win64 CM notification filter");
_Static_assert(offsetof(CM_NOTIFY_FILTER, u) == 16, "Win64 CM filter union");
_Static_assert(offsetof(CM_NOTIFY_EVENT_DATA, u.DeviceInterface.SymbolicLink) == 24, "Win64 CM path");
_Static_assert(offsetof(CM_NOTIFY_EVENT_DATA, u.DeviceInstance.InstanceId) == 8, "Win64 CM device ID");
_Static_assert(offsetof(CM_NOTIFY_EVENT_DATA, u.DeviceHandle.Data) == 32, "Win64 CM event data");
_Static_assert(sizeof(SP_DEVINFO_DATA) == 32, "Win64 devinfo");
_Static_assert(sizeof(SP_DEVICE_INTERFACE_DATA) == 32, "Win64 interface");
_Static_assert(sizeof(SP_DEVINFO_LIST_DETAIL_DATA_A) == 296, "Win64 list detail A");
_Static_assert(sizeof(SP_DEVINFO_LIST_DETAIL_DATA_W) == 560, "Win64 list detail W");
_Static_assert(offsetof(SP_DEVINFO_LIST_DETAIL_DATA_W, RemoteMachineHandle) == 24, "Win64 machine");
_Static_assert(sizeof(SP_DEVINSTALL_PARAMS_A) == 320, "Win64 install A");
_Static_assert(sizeof(SP_DEVINSTALL_PARAMS_W) == 584, "Win64 install W");
_Static_assert(offsetof(SP_DEVINSTALL_PARAMS_W, DriverPath) == 60, "Win64 driver path");

_Static_assert(sizeof(SP_DRVINFO_DATA_V1_A) == 784, "Win64 V1 driver A");
_Static_assert(sizeof(SP_DRVINFO_DATA_V1_W) == 1552, "Win64 V1 driver W");
_Static_assert(sizeof(SP_DRVINFO_DATA_A) == 800, "Win64 V2 driver A");
_Static_assert(sizeof(SP_DRVINFO_DATA_W) == 1568, "Win64 V2 driver W");
_Static_assert(offsetof(SP_DRVINFO_DATA_W, DriverDate) == 1552, "Win64 driver date");
_Static_assert(sizeof(SP_DRVINFO_DETAIL_DATA_A) == 808, "Win64 driver detail A");
_Static_assert(sizeof(SP_DRVINFO_DETAIL_DATA_W) == 1584, "Win64 driver detail W");
_Static_assert(offsetof(SP_DRVINFO_DETAIL_DATA_A, HardwareID) == 804, "Win64 driver IDs A");
_Static_assert(offsetof(SP_DRVINFO_DETAIL_DATA_W, HardwareID) == 1576, "Win64 driver IDs W");
_Static_assert(sizeof(SP_DRVINSTALL_PARAMS) == 32, "Win64 driver install");
_Static_assert(offsetof(SP_DRVINSTALL_PARAMS, PrivateData) == 16, "Win64 driver private data");

static GUID display_class = {0x4d36e968, 0xe325, 0x11ce, {0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18}};
static GUID display_interface = {
    0x5b45201d, 0xf2f2, 0x4f3b, {0x85, 0xbb, 0x30, 0xff, 0x1f, 0x95, 0x35, 0x99}};

static int class_queries(HMODULE setup, HMODULE cm) {
    LOAD(setup, SetupDiGetClassDescriptionExW);
    LOAD(setup, SetupDiGetClassRegistryPropertyW);
    LOAD(cm, CM_Get_Class_Registry_PropertyA);
    LOAD(cm, CM_Open_Class_Key_ExW);
    LOAD(cm, CM_Connect_MachineW);
    LOAD(cm, CM_Disconnect_Machine);
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(adv);
    LOAD(adv, RegCloseKey);
    LOAD(adv, RegQueryValueExW);

    DWORD len = 0, type = 0, value = 0;
    WCHAR desc[64];
    CHECK(!pSetupDiGetClassDescriptionExW(&display_class, NULL, 0, &len, NULL, NULL));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && len == 17);
    CHECK(pSetupDiGetClassDescriptionExW(&display_class, desc, len, &len, NULL, NULL));
    CHECK(!wcscmp(desc, L"Display adapters"));
    CHECK(pSetupDiGetClassRegistryPropertyW(&display_class, SPCRP_DEVTYPE, &type, (PBYTE)&value,
                                            sizeof(value), &len, NULL, NULL));
    CHECK(value == 0x23 && len == 4 && type == REG_DWORD);
    HMACHINE machine = NULL;
    CHECK(pCM_Connect_MachineW(NULL, &machine) == CR_SUCCESS);
    value = 0;
    CHECK(pCM_Get_Class_Registry_PropertyA(&display_class, CM_CRP_DEVTYPE, &type, &value, &len, 0, machine) ==
          CR_SUCCESS);
    CHECK(value == 0x23 && len == 4 && type == REG_DWORD);
    HKEY key = NULL;
    CHECK(pCM_Open_Class_Key_ExW(&display_class, NULL, KEY_QUERY_VALUE, RegDisposition_OpenExisting, &key,
                                 CM_OPEN_CLASS_KEY_INSTALLER, machine) == CR_SUCCESS);
    len = sizeof(desc);
    CHECK(pRegQueryValueExW(key, L"Class", NULL, &type, (PBYTE)desc, &len) == ERROR_SUCCESS);
    CHECK(type == REG_SZ && len == 16 && !wcscmp(desc, L"Display"));
    CHECK(pRegCloseKey(key) == ERROR_SUCCESS);
    CHECK(pCM_Disconnect_Machine(machine) == CR_SUCCESS);
    CHECK(FreeLibrary(adv));
    return 0;
}

static int list_queries(HMODULE setup, HMODULE cm) {
    LOAD(setup, SetupDiCreateDeviceInfoListExW);
    LOAD(setup, SetupDiGetDeviceInfoListClass);
    LOAD(setup, SetupDiGetDeviceInfoListDetailA);
    LOAD(setup, SetupDiGetClassDevsExA);
    LOAD(setup, SetupDiEnumDeviceInfo);
    LOAD(setup, SetupDiGetSelectedDevice);
    LOAD(setup, SetupDiSetSelectedDevice);
    LOAD(setup, SetupDiGetDeviceInstanceIdW);
    LOAD(setup, SetupDiOpenDeviceInfoW);
    LOAD(setup, SetupDiDeleteDeviceInfo);
    LOAD(setup, SetupDiEnumDeviceInterfaces);
    LOAD(setup, SetupDiGetDeviceInterfaceDetailW);
    LOAD(setup, SetupDiDeleteDeviceInterfaceData);
    LOAD(setup, SetupDiDestroyDeviceInfoList);
    LOAD(setup, SetupDiGetDeviceInstallParamsW);
    LOAD(setup, SetupDiSetClassInstallParamsA);
    LOAD(setup, SetupDiGetClassInstallParamsW);
    LOAD(cm, CM_Get_Device_IDW);
    HDEVINFO set = pSetupDiCreateDeviceInfoListExW(&display_class, NULL, NULL, NULL);
    CHECK(set != INVALID_HANDLE_VALUE);
    GUID cls = {0};
    CHECK(pSetupDiGetDeviceInfoListClass(set, &cls));
    CHECK(!memcmp(&cls, &display_class, sizeof(cls)));
    SP_DEVINFO_LIST_DETAIL_DATA_A details = {0};
    details.cbSize = sizeof(details);
    CHECK(pSetupDiGetDeviceInfoListDetailA(set, &details));
    CHECK(!memcmp(&details.ClassGuid, &display_class, sizeof(cls)));
    CHECK(!details.RemoteMachineHandle && !details.RemoteMachineName[0]);
    SP_DEVINFO_DATA data = {0};
    data.cbSize = sizeof(data);
    CHECK(!pSetupDiGetSelectedDevice(set, &data) && GetLastError() == ERROR_NO_DEVICE_SELECTED);
    CHECK(!pSetupDiEnumDeviceInfo(set, 0, &data) && GetLastError() == ERROR_NO_MORE_ITEMS);
    for (unsigned i = 0; i != 2; ++i)
        CHECK(pSetupDiGetClassDevsExA(&display_class, "PCI", NULL, DIGCF_PRESENT, set, NULL, NULL) == set);
    CHECK(pSetupDiEnumDeviceInfo(set, 0, &data));
    CHECK(!pSetupDiEnumDeviceInfo(set, 1, &data) && GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(pSetupDiSetSelectedDevice(set, &data));
    WCHAR id[200], other[200];
    DWORD len = 0;
    CHECK(pSetupDiGetDeviceInstanceIdW(set, &data, id, 200, &len));
    CHECK(pCM_Get_Device_IDW(data.DevInst, other, 200, 0) == CR_SUCCESS);
    CHECK(!wcscmp(id, other) && len == wcslen(id) + 1);
    SP_DEVICE_INTERFACE_DATA iface = {0};
    iface.cbSize = sizeof(iface);
    CHECK(pSetupDiEnumDeviceInterfaces(set, &data, &display_interface, 0, &iface));
    SP_DEVINFO_DATA found = {0};
    found.cbSize = sizeof(found);
    CHECK(!pSetupDiGetDeviceInterfaceDetailW(set, &iface, NULL, 0, &len, &found));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && found.DevInst == data.DevInst && len > 8);
    CHECK(pSetupDiDeleteDeviceInterfaceData(set, &iface));
    CHECK(!pSetupDiEnumDeviceInterfaces(set, &data, &display_interface, 0, &iface));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(pSetupDiGetSelectedDevice(set, &found) && found.DevInst == data.DevInst);

    SP_PROPCHANGE_PARAMS params = {0}, copy = {0};
    params.ClassInstallHeader.cbSize = sizeof(SP_CLASSINSTALL_HEADER);
    params.ClassInstallHeader.InstallFunction = DIF_PROPERTYCHANGE;
    params.StateChange = DICS_PROPCHANGE;
    params.Scope = DICS_FLAG_GLOBAL;
    CHECK(pSetupDiSetClassInstallParamsA(set, &data, &params.ClassInstallHeader, sizeof(params)));
    SP_DEVINSTALL_PARAMS_W install = {0};
    install.cbSize = sizeof(install);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, &data, &install));
    CHECK(install.Flags & DI_CLASSINSTALLPARAMS);
    copy.ClassInstallHeader.cbSize = sizeof(SP_CLASSINSTALL_HEADER);
    CHECK(pSetupDiGetClassInstallParamsW(set, &data, &copy.ClassInstallHeader, sizeof(copy), &len));
    CHECK(len == sizeof(params) && !memcmp(&params, &copy, sizeof(params)));
    CHECK(pSetupDiSetClassInstallParamsA(set, &data, NULL, 0));
    CHECK(pSetupDiDeleteDeviceInfo(set, &data));
    CHECK(!pSetupDiGetSelectedDevice(set, &found) && GetLastError() == ERROR_NO_DEVICE_SELECTED);
    CHECK(pSetupDiOpenDeviceInfoW(set, id, NULL, 0, &found));
    CHECK(found.DevInst == data.DevInst);
    CHECK(pSetupDiDestroyDeviceInfoList(set));
    return 0;
}

int main(void) {
    HMODULE setup = LoadLibraryA("setupapi.dll");
    HMODULE cm = LoadLibraryA("cfgmgr32.dll");
    CHECK(setup && cm);
    CHECK(!class_queries(setup, cm));
    CHECK(!list_queries(setup, cm));
    CHECK(FreeLibrary(cm));
    CHECK(FreeLibrary(setup));
    puts("setup devices ok");
    puts("PASS setup_devices");
    return 0;
}
