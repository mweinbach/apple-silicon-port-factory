#undef _WIN32_WINNT
#include "check.h"
#include <lmcons.h>
#include <lmerr.h>
#include <lmconfig.h>
#include <lmmsg.h>
#include <lmsvc.h>
#include <winsvc.h>
#include <stddef.h>

_Static_assert(sizeof(CONFIG_INFO_0) == 16, "CONFIG_INFO_0 size");
_Static_assert(offsetof(CONFIG_INFO_0, cfgi0_data) == 8, "cfgi0_data offset");
_Static_assert(sizeof(MSG_INFO_0) == 8, "MSG_INFO_0 size");
_Static_assert(sizeof(MSG_INFO_1) == 24, "MSG_INFO_1 size");
_Static_assert(offsetof(MSG_INFO_1, msgi1_forward_flag) == 8, "msgi1_forward_flag offset");
_Static_assert(offsetof(MSG_INFO_1, msgi1_forward) == 16, "msgi1_forward offset");
_Static_assert(sizeof(SERVICE_INFO_0) == 8, "SERVICE_INFO_0 size");
_Static_assert(sizeof(SERVICE_INFO_1) == 24, "SERVICE_INFO_1 size");
_Static_assert(offsetof(SERVICE_INFO_1, svci1_status) == 8, "svci1_status offset");
_Static_assert(offsetof(SERVICE_INFO_1, svci1_code) == 12, "svci1_code offset");
_Static_assert(offsetof(SERVICE_INFO_1, svci1_pid) == 16, "svci1_pid offset");
_Static_assert(sizeof(SERVICE_INFO_2) == 48, "SERVICE_INFO_2 size");
_Static_assert(offsetof(SERVICE_INFO_2, svci2_text) == 24, "svci2_text offset");
_Static_assert(offsetof(SERVICE_INFO_2, svci2_specific_error) == 32, "svci2_specific_error offset");
_Static_assert(offsetof(SERVICE_INFO_2, svci2_display_name) == 40, "svci2_display_name offset");

typedef DWORD (WINAPI *net_free_fn)(LPVOID);
typedef DWORD (WINAPI *cfg_get_fn)(LPCWSTR, LPCWSTR, LPCWSTR, LPBYTE *);
typedef DWORD (WINAPI *cfg_get_all_fn)(LPCWSTR, LPCWSTR, LPBYTE *);
typedef DWORD (WINAPI *cfg_set_fn)(LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD, LPBYTE, DWORD);
typedef DWORD (WINAPI *msg_add_fn)(LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *msg_del_fn)(LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *msg_enum_fn)(LPCWSTR, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *msg_info_fn)(LPCWSTR, LPCWSTR, DWORD, LPBYTE *);
typedef DWORD (WINAPI *svc_enum_fn)(LPCWSTR, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *svc_info_fn)(LPCWSTR, LPCWSTR, DWORD, LPBYTE *);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

static VOID WINAPI dummy_svc_handler(DWORD ctrl) {
    (void)ctrl;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(net && adv);

    GET(net, net_free_fn, pNetApiBufferFree, NetApiBufferFree);
    GET(net, cfg_get_fn, pNetConfigGet, NetConfigGet);
    GET(net, cfg_get_all_fn, pNetConfigGetAll, NetConfigGetAll);
    GET(net, cfg_set_fn, pNetConfigSet, NetConfigSet);
    GET(net, msg_add_fn, pNetMessageNameAdd, NetMessageNameAdd);
    GET(net, msg_del_fn, pNetMessageNameDel, NetMessageNameDel);
    GET(net, msg_enum_fn, pNetMessageNameEnum, NetMessageNameEnum);
    GET(net, msg_info_fn, pNetMessageNameGetInfo, NetMessageNameGetInfo);
    GET(net, svc_enum_fn, pNetServiceEnum, NetServiceEnum);
    GET(net, svc_info_fn, pNetServiceGetInfo, NetServiceGetInfo);

    __typeof__(&RegOpenKeyExW) pRegOpenKeyExW = (void *)GetProcAddress(adv, "RegOpenKeyExW");
    __typeof__(&RegQueryValueExW) pRegQueryValueExW = (void *)GetProcAddress(adv, "RegQueryValueExW");
    __typeof__(&RegSetValueExW) pRegSetValueExW = (void *)GetProcAddress(adv, "RegSetValueExW");
    __typeof__(&RegDeleteTreeW) pRegDeleteTreeW = (void *)GetProcAddress(adv, "RegDeleteTreeW");
    __typeof__(&RegCloseKey) pRegCloseKey = (void *)GetProcAddress(adv, "RegCloseKey");
    __typeof__(&OpenSCManagerW) pOpenSCManagerW = (void *)GetProcAddress(adv, "OpenSCManagerW");
    __typeof__(&CreateServiceW) pCreateServiceW = (void *)GetProcAddress(adv, "CreateServiceW");
    __typeof__(&DeleteService) pDeleteService = (void *)GetProcAddress(adv, "DeleteService");
    __typeof__(&CloseServiceHandle) pCloseServiceHandle = (void *)GetProcAddress(adv, "CloseServiceHandle");
    __typeof__(&RegisterServiceCtrlHandlerW) pRegCtrlW = (void *)GetProcAddress(adv, "RegisterServiceCtrlHandlerW");
    __typeof__(&SetServiceStatus) pSetServiceStatus = (void *)GetProcAddress(adv, "SetServiceStatus");
    CHECK(pRegOpenKeyExW && pRegQueryValueExW && pRegSetValueExW && pRegDeleteTreeW && pRegCloseKey);
    CHECK(pOpenSCManagerW && pCreateServiceW && pDeleteService && pCloseServiceHandle && pRegCtrlW && pSetServiceStatus);

    /* 1. NetConfigGet / NetConfigGetAll / NetConfigSet */
    const WCHAR *comp = L"GuestNetCfgTest";
    LPBYTE buf = (LPBYTE)(uintptr_t)0xdead;
    CHECK(pNetConfigGet(L"\\\\remote.invalid", comp, L"Mode", &buf) == NERR_InvalidComputer && buf == NULL);
    CHECK(pNetConfigGet(NULL, comp, L"Mode", &buf) == NERR_CfgCompNotFound && buf == NULL);
    CHECK(pNetConfigGetAll(NULL, comp, &buf) == NERR_CfgCompNotFound && buf == NULL);
    CHECK(pNetConfigGet(NULL, L"bad\\comp", L"Mode", &buf) == ERROR_INVALID_PARAMETER);

    WCHAR key1[] = L"Mode";
    WCHAR val1[] = L"Synthetic";
    CONFIG_INFO_0 c0 = { key1, val1 };
    BYTE odd_c0[18];
    memset(odd_c0, 0x5A, sizeof(odd_c0));
    memcpy(odd_c0 + 1, &c0, sizeof(c0));

    CHECK(pNetConfigSet(L"\\\\remote.invalid", NULL, comp, 0, 0, odd_c0 + 1, 0) == NERR_InvalidComputer);
    CHECK(pNetConfigSet(NULL, NULL, comp, 1, 0, odd_c0 + 1, 0) == ERROR_INVALID_LEVEL);
    CHECK(pNetConfigSet(NULL, L"bad", comp, 0, 0, odd_c0 + 1, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNetConfigSet(NULL, NULL, comp, 0, 1, odd_c0 + 1, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNetConfigSet(NULL, NULL, comp, 0, 0, odd_c0 + 1, 1) == ERROR_INVALID_PARAMETER);
    CHECK(pNetConfigSet(NULL, NULL, comp, 0, 0, odd_c0 + 1, 0) == NERR_Success);
    CHECK(odd_c0[0] == 0x5A && odd_c0[17] == 0x5A);

    /* Verify shared guest registry visibility in both directions */
    HKEY hkey = NULL;
    CHECK(pRegOpenKeyExW(HKEY_LOCAL_MACHINE,
        L"System\\CurrentControlSet\\Services\\GuestNetCfgTest\\Parameters",
        0, KEY_READ | KEY_WRITE, &hkey) == ERROR_SUCCESS && hkey);
    WCHAR reg_val[64];
    DWORD reg_type = 0, reg_cb = sizeof(reg_val);
    CHECK(pRegQueryValueExW(hkey, L"Mode", NULL, &reg_type, (LPBYTE)reg_val, &reg_cb) == ERROR_SUCCESS);
    CHECK(reg_type == REG_SZ && wcscmp(reg_val, L"Synthetic") == 0);
    DWORD retry_val = 7;
    CHECK(pRegSetValueExW(hkey, L"Retries", 0, REG_DWORD, (const BYTE *)&retry_val, sizeof(retry_val)) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);

    CHECK(pNetConfigGet(NULL, comp, L"Mode", &buf) == NERR_Success && buf);
    CHECK(wcscmp((LPCWSTR)buf, L"Synthetic") == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetConfigGet(NULL, comp, L"Retries", &buf) == NERR_Success && buf);
    CHECK(wcscmp((LPCWSTR)buf, L"7") == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetConfigGet(NULL, comp, L"NoSuchParam", &buf) == NERR_CfgParamNotFound && buf == NULL);

    CHECK(pNetConfigGetAll(NULL, comp, &buf) == NERR_Success && buf);
    int seen_mode = 0, seen_retries = 0;
    for (LPCWSTR p = (LPCWSTR)buf; *p; p += wcslen(p) + 1) {
        if (wcscmp(p, L"Mode=Synthetic") == 0) seen_mode = 1;
        if (wcscmp(p, L"Retries=7") == 0) seen_retries = 1;
    }
    CHECK(seen_mode && seen_retries);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CONFIG_INFO_0 del_c0 = { key1, NULL };
    CHECK(pNetConfigSet(NULL, NULL, comp, 0, 0, (LPBYTE)&del_c0, 0) == NERR_Success);
    CHECK(pNetConfigSet(NULL, NULL, comp, 0, 0, (LPBYTE)&del_c0, 0) == NERR_CfgParamNotFound);
    CHECK(pRegDeleteTreeW(HKEY_LOCAL_MACHINE, L"System\\CurrentControlSet\\Services\\GuestNetCfgTest") == ERROR_SUCCESS);

    /* 2. NetMessageNameAdd / Del / Enum / GetInfo */
    WCHAR comp_name[64];
    DWORD comp_len = 64;
    CHECK(GetComputerNameW(comp_name, &comp_len));

    CHECK(pNetMessageNameAdd(L"\\\\remote.invalid", L"alias_a") == NERR_InvalidComputer);
    CHECK(pNetMessageNameAdd(NULL, L"NAME_TOO_LONG_16X") == ERROR_INVALID_NAME);
    CHECK(pNetMessageNameAdd(NULL, L"BAD*NAME") == ERROR_INVALID_NAME);
    CHECK(pNetMessageNameAdd(NULL, comp_name) == NERR_AlreadyExists);
    CHECK(pNetMessageNameDel(NULL, comp_name) == NERR_DelComputerName);

    CHECK(pNetMessageNameAdd(NULL, L"alias_a") == NERR_Success);
    CHECK(pNetMessageNameAdd(NULL, L"ALIAS_A") == NERR_AlreadyExists);
    CHECK(pNetMessageNameAdd(NULL, L"alias_b") == NERR_Success);

    CHECK(pNetMessageNameGetInfo(NULL, L"alias_a", 2, &buf) == ERROR_INVALID_LEVEL && buf == NULL);
    CHECK(pNetMessageNameGetInfo(NULL, L"alias_a", 1, &buf) == NERR_Success && buf);
    MSG_INFO_1 mi1;
    memcpy(&mi1, buf, sizeof(mi1));
    CHECK(wcscmp(mi1.msgi1_name, L"ALIAS_A") == 0);
    CHECK(mi1.msgi1_forward_flag == MSGNAME_NOT_FORWARDED);
    CHECK(mi1.msgi1_forward == NULL);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    BYTE odd_resume[6];
    memset(odd_resume, 0xCC, sizeof(odd_resume));
    DWORD zero = 0;
    memcpy(odd_resume + 1, &zero, sizeof(zero));
    DWORD entries = 0, total = 0;
    CHECK(pNetMessageNameEnum(NULL, 1, &buf, 8, &entries, &total, (LPDWORD)(odd_resume + 1)) == NERR_BufTooSmall);
    CHECK(buf == NULL && entries == 0 && total >= 3);

    /* Multi-page enumeration */
    DWORD page_cap = (DWORD)(sizeof(MSG_INFO_0) + (wcslen(comp_name) + 1) * sizeof(WCHAR));
    CHECK(pNetMessageNameEnum(NULL, 0, &buf, page_cap, &entries, &total, (LPDWORD)(odd_resume + 1)) == ERROR_MORE_DATA);
    CHECK(buf && entries == 1 && total >= 3);
    DWORD cur_resume = 0;
    memcpy(&cur_resume, odd_resume + 1, sizeof(cur_resume));
    CHECK(cur_resume == 1);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetMessageNameEnum(NULL, 0, &buf, MAX_PREFERRED_LENGTH, &entries, &total, (LPDWORD)(odd_resume + 1)) == NERR_Success);
    CHECK(buf && entries == total && entries >= 2);
    int seen_a = 0, seen_b = 0;
    for (DWORD i = 0; i < entries; ++i) {
        MSG_INFO_0 row;
        memcpy(&row, buf + i * sizeof(row), sizeof(row));
        if (wcscmp(row.msgi0_name, L"ALIAS_A") == 0) seen_a = 1;
        if (wcscmp(row.msgi0_name, L"ALIAS_B") == 0) seen_b = 1;
    }
    CHECK(seen_a && seen_b);
    memcpy(&cur_resume, odd_resume + 1, sizeof(cur_resume));
    CHECK(cur_resume == 0 && odd_resume[0] == 0xCC && odd_resume[5] == 0xCC);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetMessageNameDel(NULL, L"alias_a") == NERR_Success);
    CHECK(pNetMessageNameDel(NULL, L"alias_a") == NERR_NotLocalName);
    CHECK(pNetMessageNameGetInfo(NULL, L"alias_a", 0, &buf) == NERR_NameNotFound && buf == NULL);
    CHECK(pNetMessageNameDel(NULL, L"alias_b") == NERR_Success);

    /* 3. NetServiceEnum / NetServiceGetInfo over active guest SCM service */
    SC_HANDLE scm = pOpenSCManagerW(NULL, NULL, SC_MANAGER_ALL_ACCESS);
    CHECK(scm);
    SC_HANDLE svc = pCreateServiceW(
        scm, L"GuestNetSvcTest", L"Guest Net Service", SERVICE_ALL_ACCESS,
        SERVICE_WIN32_OWN_PROCESS, SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL,
        L"C:\\Local\\guestsvc.exe", NULL, NULL, NULL, NULL, NULL);
    CHECK(svc);

    CHECK(pNetServiceGetInfo(L"\\\\remote.invalid", L"GuestNetSvcTest", 2, &buf) == NERR_InvalidComputer);
    CHECK(pNetServiceGetInfo(NULL, L"GuestNetSvcTest", 3, &buf) == ERROR_INVALID_LEVEL);
    CHECK(pNetServiceGetInfo(NULL, L"bad\\svc", 0, &buf) == NERR_BadServiceName);
    CHECK(pNetServiceGetInfo(NULL, L"GuestNetSvcTest", 2, &buf) == NERR_ServiceNotInstalled && buf == NULL);

    SERVICE_STATUS_HANDLE sh = pRegCtrlW(L"GuestNetSvcTest", dummy_svc_handler);
    CHECK(sh);
    SERVICE_STATUS ss;
    memset(&ss, 0, sizeof(ss));
    ss.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    ss.dwCurrentState = SERVICE_RUNNING;
    ss.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE;
    CHECK(pSetServiceStatus(sh, &ss));

    SetLastError(0x4321);
    CHECK(pNetServiceGetInfo(NULL, L"GuestNetSvcTest", 2, &buf) == NERR_Success && buf);
    CHECK(GetLastError() == 0x4321);
    SERVICE_INFO_2 si2;
    memcpy(&si2, buf, sizeof(si2));
    CHECK(wcscmp(si2.svci2_name, L"GuestNetSvcTest") == 0);
    CHECK(si2.svci2_status == (SERVICE_INSTALLED | LM20_SERVICE_ACTIVE | SERVICE_UNINSTALLABLE | SERVICE_PAUSABLE));
    CHECK(si2.svci2_code == 0);
    CHECK(si2.svci2_pid == GetCurrentProcessId());
    CHECK(si2.svci2_text && wcscmp(si2.svci2_text, L"") == 0);
    CHECK(si2.svci2_specific_error == 0);
    CHECK(si2.svci2_display_name && wcscmp(si2.svci2_display_name, L"Guest Net Service") == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pNetServiceEnum(L"\\\\remote.invalid", 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_InvalidComputer);
    CHECK(pNetServiceEnum(NULL, 3, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == ERROR_INVALID_LEVEL);
    CHECK(pNetServiceEnum(NULL, 2, &buf, 8, &entries, &total, NULL) == NERR_BufTooSmall && buf == NULL && total >= 1);
    CHECK(pNetServiceEnum(NULL, 2, &buf, MAX_PREFERRED_LENGTH, &entries, &total, NULL) == NERR_Success && buf);
    int found_svc = 0;
    for (DWORD i = 0; i < entries; ++i) {
        SERVICE_INFO_2 row;
        memcpy(&row, buf + i * sizeof(row), sizeof(row));
        if (wcscmp(row.svci2_name, L"GuestNetSvcTest") == 0 &&
            wcscmp(row.svci2_display_name, L"Guest Net Service") == 0) {
            found_svc = 1;
        }
    }
    CHECK(found_svc);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pDeleteService(svc));
    CHECK(pCloseServiceHandle(svc));
    CHECK(pCloseServiceHandle(scm));

    puts("PASS netconfig");
    return 0;
}
