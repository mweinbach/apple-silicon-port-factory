// Only process-local WLAN service settings. No scans or host interfaces.
#undef _WIN32_WINNT
#include "check.h"
#include <wlanapi.h>

#define LOAD(name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(lib, #name); CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"wlanapi.dll");
    CHECK(lib);
    LOAD(WlanOpenHandle);
    LOAD(WlanCloseHandle);
    LOAD(WlanFreeMemory);
    LOAD(WlanGetSecuritySettings);
    LOAD(WlanSetAutoConfigParameter);
    LOAD(WlanQueryAutoConfigParameter);
    LOAD(WlanSetFilterList);
    LOAD(WlanGetFilterList);
    LOAD(WlanSetPsdIEDataList);
    LOAD(WlanGetProfileCustomUserData);
    LOAD(WlanSetProfileList);
    LOAD(WlanIhvControl);
    DWORD version = 0, size = 0;
    HANDLE a = NULL, b = NULL;
    CHECK(pWlanOpenHandle(2, NULL, &version, &a) == 0 && version == 2);
    CHECK(pWlanOpenHandle(2, NULL, &version, &b) == 0 && a != b);
    DWORD period = 41;
    CHECK(pWlanSetAutoConfigParameter(a, wlan_autoconf_opcode_block_period, 4, &period, NULL) == 0);
    void *value = NULL;
    WLAN_OPCODE_VALUE_TYPE kind = wlan_opcode_value_type_invalid;
    CHECK(pWlanQueryAutoConfigParameter(b, wlan_autoconf_opcode_block_period, NULL, &size, &value, &kind) == 0);
    CHECK(kind == wlan_opcode_value_type_set_by_user && size == 4 && value && *(DWORD*)value == period);
    pWlanFreeMemory(value);
    LPWSTR descriptor = NULL;
    DWORD mask = 0;
    CHECK(pWlanGetSecuritySettings(a, wlan_secure_permit_list, &kind, &descriptor, &mask) == 0);
    CHECK(descriptor && descriptor[0] == L'D' && (mask & WLAN_WRITE_ACCESS) == WLAN_WRITE_ACCESS);
    pWlanFreeMemory(descriptor);
    DOT11_NETWORK_LIST list = {0};
    list.dwNumberOfItems = 1;
    list.Network[0].dot11BssType = dot11_BSS_type_infrastructure;
    list.Network[0].dot11Ssid.uSSIDLength = 4;
    memcpy(list.Network[0].dot11Ssid.ucSSID, "test", 4);
    CHECK(pWlanSetFilterList(a, wlan_filter_list_type_user_permit, &list, NULL) == 0);
    list.Network[0].dot11Ssid.uSSIDLength = 33;
    CHECK(pWlanSetFilterList(b, wlan_filter_list_type_user_permit, &list, NULL) == ERROR_INVALID_PARAMETER);
    PDOT11_NETWORK_LIST view = NULL;
    CHECK(pWlanGetFilterList(b, wlan_filter_list_type_user_permit, NULL, &view) == 0);
    CHECK(view && view->dwNumberOfItems == 1 && view->Network[0].dot11Ssid.uSSIDLength == 4);
    CHECK(!memcmp(view->Network[0].dot11Ssid.ucSSID, "test", 4));
    pWlanFreeMemory(view);
    CHECK(pWlanSetFilterList(a, wlan_filter_list_type_user_permit, NULL, NULL) == 0);
    DWORD raw[] = {20, 1, 8, 4, 0x04030201};
    CHECK(pWlanSetPsdIEDataList(a, L"urn:guest", (PWLAN_RAW_DATA_LIST)raw, NULL) == 0);
    raw[2] = 99;
    CHECK(pWlanSetPsdIEDataList(a, L"urn:guest", (PWLAN_RAW_DATA_LIST)raw, NULL) == ERROR_INVALID_PARAMETER);
    GUID missing = {0};
    LPBYTE marker = (LPBYTE)(UINT_PTR)1;
    size = 99;
    CHECK(pWlanGetProfileCustomUserData(a, &missing, L"profile", NULL, &size, &marker) == ERROR_INVALID_PARAMETER);
    CHECK(pWlanIhvControl(a, &missing, wlan_ihv_control_type_driver, 0, NULL, 0, NULL, &size) == ERROR_NOT_FOUND);
    CHECK(size == 99 && marker == (LPBYTE)(UINT_PTR)1);
    LPCWSTR names[] = {L"name", L"name"};
    CHECK(pWlanSetProfileList(a, &missing, 2, names, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pWlanCloseHandle(a, NULL) == 0);
    CHECK(pWlanCloseHandle(b, NULL) == 0);
    CHECK(pWlanGetFilterList(b, wlan_filter_list_type_user_permit, NULL, &view) == ERROR_INVALID_HANDLE);
    puts("PASS network_wlan");
    return 0;
}
