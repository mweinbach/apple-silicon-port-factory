#undef _WIN32_WINNT
#include "check.h"
#include <lmcons.h>
#include <lmerr.h>
#include <lmserver.h>
#include <lmstats.h>
#include <lmwksta.h>
#include <lmconfig.h>
#include <lmsvc.h>
#include <winsvc.h>
#include <stddef.h>

typedef struct _BROWSER_STATISTICS_Z {
    LARGE_INTEGER StatisticsStartTime;
    LARGE_INTEGER NumberOfServerAnnouncements;
    LARGE_INTEGER NumberOfDomainAnnouncements;
    ULONG NumberOfElectionPackets;
    ULONG NumberOfMailslotWrites;
    ULONG NumberOfGetBrowserServerListRequests;
    ULONG NumberOfServerEnumerations;
    ULONG NumberOfDomainEnumerations;
    ULONG NumberOfOtherEnumerations;
    ULONG NumberOfMissedServerAnnouncements;
    ULONG NumberOfMissedMailslotDatagrams;
    ULONG NumberOfMissedGetBrowserServerListRequests;
    ULONG NumberOfFailedServerAnnounceAllocations;
    ULONG NumberOfFailedMailslotAllocations;
    ULONG NumberOfFailedMailslotReceives;
    ULONG NumberOfFailedMailslotWrites;
    ULONG NumberOfFailedMailslotOpens;
    ULONG NumberOfDuplicateMasterAnnouncements;
    LARGE_INTEGER NumberOfIllegalDatagrams;
} BROWSER_STATISTICS_Z;

typedef struct _BROWSER_STATISTICS_100_Z {
    LARGE_INTEGER StartTime;
    LARGE_INTEGER NumberOfServerAnnouncements;
    LARGE_INTEGER NumberOfDomainAnnouncements;
    ULONG NumberOfElectionPackets;
    ULONG NumberOfMailslotWrites;
    ULONG NumberOfGetBrowserServerListRequests;
    LARGE_INTEGER NumberOfIllegalDatagrams;
} BROWSER_STATISTICS_100_Z;

typedef struct _BROWSER_STATISTICS_101_Z {
    LARGE_INTEGER StartTime;
    LARGE_INTEGER NumberOfServerAnnouncements;
    LARGE_INTEGER NumberOfDomainAnnouncements;
    ULONG NumberOfElectionPackets;
    ULONG NumberOfMailslotWrites;
    ULONG NumberOfGetBrowserServerListRequests;
    LARGE_INTEGER NumberOfIllegalDatagrams;
    ULONG NumberOfMissedServerAnnouncements;
    ULONG NumberOfMissedMailslotDatagrams;
    ULONG NumberOfMissedGetBrowserServerListRequests;
    ULONG NumberOfFailedServerAnnounceAllocations;
    ULONG NumberOfFailedMailslotAllocations;
    ULONG NumberOfFailedMailslotReceives;
    ULONG NumberOfFailedMailslotWrites;
    ULONG NumberOfFailedMailslotOpens;
    ULONG NumberOfDuplicateMasterAnnouncements;
} BROWSER_STATISTICS_101_Z;

typedef struct _SERVER_ALIAS_INFO_0_Z {
    LPWSTR srvai0_alias;
    LPWSTR srvai0_target;
    BOOLEAN srvai0_default;
    ULONG srvai0_reserved;
} SERVER_ALIAS_INFO_0_Z;

_Static_assert(sizeof(BROWSER_STATISTICS_Z) == 96, "BROWSER_STATISTICS size");
_Static_assert(offsetof(BROWSER_STATISTICS_Z, NumberOfServerEnumerations) == 36, "server enums offset");
_Static_assert(offsetof(BROWSER_STATISTICS_Z, NumberOfDomainEnumerations) == 40, "domain enums offset");
_Static_assert(offsetof(BROWSER_STATISTICS_Z, NumberOfOtherEnumerations) == 44, "other enums offset");
_Static_assert(offsetof(BROWSER_STATISTICS_Z, NumberOfIllegalDatagrams) == 88, "illegal datagrams offset");
_Static_assert(sizeof(BROWSER_STATISTICS_100_Z) == 48, "BROWSER_STATISTICS_100 size");
_Static_assert(offsetof(BROWSER_STATISTICS_100_Z, NumberOfIllegalDatagrams) == 40, "100 illegal offset");
_Static_assert(sizeof(BROWSER_STATISTICS_101_Z) == 88, "BROWSER_STATISTICS_101 size");
_Static_assert(offsetof(BROWSER_STATISTICS_101_Z, NumberOfDuplicateMasterAnnouncements) == 80, "101 dup master offset");
_Static_assert(sizeof(STAT_SERVER_0) == 68, "STAT_SERVER_0 size");
_Static_assert(offsetof(STAT_SERVER_0, sts0_bigbufneed) == 64, "STAT_SERVER_0 bigbufneed offset");
_Static_assert(sizeof(SERVER_INFO_100) == 16, "SERVER_INFO_100 size");
_Static_assert(sizeof(SERVER_INFO_101) == 40, "SERVER_INFO_101 size");
_Static_assert(sizeof(SERVER_ALIAS_INFO_0_Z) == 24, "SERVER_ALIAS_INFO_0 size");

typedef DWORD (WINAPI *net_free_fn)(LPVOID);
typedef DWORD (WINAPI *brws_other_fn)(LPCWSTR, LPBYTE *, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *brws_enum_fn)(LPCWSTR, LPCWSTR, LPCWSTR, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD, DWORD, LPCWSTR, LPDWORD);
typedef DWORD (WINAPI *brws_qstats_fn)(LPCWSTR, BROWSER_STATISTICS_Z **);
typedef DWORD (WINAPI *brws_rstats_fn)(LPCWSTR);
typedef DWORD (WINAPI *brws_getstats_fn)(LPCWSTR, DWORD, LPBYTE *);
typedef DWORD (WINAPI *srv_stats_fn)(LPCWSTR, DWORD, DWORD, LPBYTE *);
typedef DWORD (WINAPI *brws_setnl_fn)(LPCWSTR, LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *brws_resetnl_fn)(LPCWSTR);
typedef DWORD (WINAPI *wksta_uset_fn)(LPCWSTR, DWORD, LPBYTE, LPDWORD);
typedef DWORD (WINAPI *cfg_set_fn)(LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD, LPBYTE, DWORD);
typedef DWORD (WINAPI *cfg_open_fn)(HANDLE *, LPCWSTR, LPCWSTR, BOOL);
typedef DWORD (WINAPI *cfg_close_fn)(HANDLE);
typedef DWORD (WINAPI *cfg_setarr_fn)(HANDLE, LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *xport_addex_fn)(LPCWSTR, DWORD, LPBYTE);
typedef DWORD (WINAPI *xport_del_fn)(LPCWSTR, DWORD, LPBYTE);
typedef DWORD (WINAPI *alias_op_fn)(LPCWSTR, DWORD, LPBYTE);
typedef DWORD (WINAPI *svc_inst_fn)(LPCWSTR, LPCWSTR, DWORD, LPCWSTR *, LPBYTE *);
typedef DWORD (WINAPI *svc_ctrl_fn)(LPCWSTR, LPCWSTR, DWORD, DWORD, LPBYTE *);

typedef SC_HANDLE (WINAPI *open_scm_w_fn)(LPCWSTR, LPCWSTR, DWORD);
typedef SC_HANDLE (WINAPI *create_svc_w_fn)(SC_HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD, LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL (WINAPI *delete_svc_fn)(SC_HANDLE);
typedef BOOL (WINAPI *close_svc_fn)(SC_HANDLE);
typedef SERVICE_STATUS_HANDLE (WINAPI *reg_ctrl_w_fn)(LPCWSTR, LPHANDLER_FUNCTION);
typedef BOOL (WINAPI *set_svc_status_fn)(SERVICE_STATUS_HANDLE, LPSERVICE_STATUS);
typedef BOOL (WINAPI *start_disp_w_fn)(const SERVICE_TABLE_ENTRYW *);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

static reg_ctrl_w_fn g_pRegCtrlW = NULL;
static set_svc_status_fn g_pSetSvcStatus = NULL;
static start_disp_w_fn g_pStartDispW = NULL;
static SERVICE_STATUS_HANDLE g_srv_handle = NULL;
static HANDLE g_srv_ready_ev = NULL;
static HANDLE g_srv_stop_ev = NULL;

static VOID WINAPI lanman_ctrl_handler(DWORD ctrl) {
    DWORD next = (ctrl == SERVICE_CONTROL_STOP) ? SERVICE_STOPPED : SERVICE_RUNNING;
    SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));
    st.dwServiceType = SERVICE_WIN32_SHARE_PROCESS;
    st.dwCurrentState = next;
    st.dwControlsAccepted = (next == SERVICE_STOPPED) ? 0 : SERVICE_ACCEPT_STOP;
    if (g_srv_handle) {
        g_pSetSvcStatus(g_srv_handle, &st);
    }
    if (ctrl == SERVICE_CONTROL_STOP && g_srv_stop_ev) {
        SetEvent(g_srv_stop_ev);
    }
}

static VOID WINAPI lanman_svc_main(DWORD argc, LPWSTR *argv) {
    (void)argc;
    (void)argv;
    g_srv_handle = g_pRegCtrlW(L"LanmanServer", lanman_ctrl_handler);
    SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));
    st.dwServiceType = SERVICE_WIN32_SHARE_PROCESS;
    st.dwCurrentState = SERVICE_RUNNING;
    st.dwControlsAccepted = SERVICE_ACCEPT_STOP;
    if (g_srv_handle) {
        g_pSetSvcStatus(g_srv_handle, &st);
    }
    if (g_srv_ready_ev) {
        SetEvent(g_srv_ready_ev);
    }
    if (g_srv_stop_ev) {
        WaitForSingleObject(g_srv_stop_ev, 10000);
    }
}

static DWORD WINAPI disp_thread_proc(LPVOID param) {
    (void)param;
    WCHAR name[] = L"LanmanServer";
    SERVICE_TABLE_ENTRYW table[2];
    table[0].lpServiceName = name;
    table[0].lpServiceProc = lanman_svc_main;
    table[1].lpServiceName = NULL;
    table[1].lpServiceProc = NULL;
    return g_pStartDispW(table) ? 0 : 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(net && srv && adv);
    CHECK(is_port_builtin(net) && is_port_builtin(srv));

    GET(net, net_free_fn, pNetApiBufferFree, NetApiBufferFree);
    GET(net, brws_other_fn, pOtherDomains, I_BrowserQueryOtherDomains);
    GET(net, brws_enum_fn, pBrowserEnum, I_BrowserServerEnum);
    GET(net, brws_qstats_fn, pQueryStats, I_BrowserQueryStatistics);
    GET(net, brws_rstats_fn, pResetStats, I_BrowserResetStatistics);
    GET(net, brws_getstats_fn, pBrowserStatsGet, NetBrowserStatisticsGet);
    GET(srv, srv_stats_fn, pServerStatsGet, NetServerStatisticsGet);

    GET(net, brws_setnl_fn, pSetNetlogon, I_BrowserSetNetlogonState);
    GET(net, brws_resetnl_fn, pResetNetlogon, I_BrowserResetNetlogonState);
    GET(net, wksta_uset_fn, pWkstaUserSet, NetWkstaUserSetInfo);
    GET(net, cfg_set_fn, pCfgSet, NetConfigSet);
    GET(net, cfg_open_fn, pCfgOpen, NetpOpenConfigData);
    GET(net, cfg_close_fn, pCfgClose, NetpCloseConfigData);
    GET(net, cfg_setarr_fn, pCfgSetArr, NetpSetConfigTStrArray);
    GET(net, xport_addex_fn, pXportAddEx, NetServerTransportAddEx);
    GET(net, xport_del_fn, pXportDel, NetServerTransportDel);
    GET(srv, alias_op_fn, pAliasAdd, NetServerAliasAdd);
    GET(srv, alias_op_fn, pAliasDel, NetServerAliasDel);
    GET(net, svc_inst_fn, pSvcInst, NetServiceInstall);
    GET(net, svc_ctrl_fn, pSvcCtrl, NetServiceControl);

    GET(adv, open_scm_w_fn, pOpenSCM, OpenSCManagerW);
    GET(adv, create_svc_w_fn, pCreateSvc, CreateServiceW);
    GET(adv, delete_svc_fn, pDeleteSvc, DeleteService);
    GET(adv, close_svc_fn, pCloseSvc, CloseServiceHandle);
    GET(adv, reg_ctrl_w_fn, pRegCtrlW, RegisterServiceCtrlHandlerW);
    GET(adv, set_svc_status_fn, pSetSvcStatus, SetServiceStatus);
    GET(adv, start_disp_w_fn, pStartDispW, StartServiceCtrlDispatcherW);
    g_pRegCtrlW = pRegCtrlW;
    g_pSetSvcStatus = pSetSvcStatus;
    g_pStartDispW = pStartDispW;

    WCHAR remote[] = L"\\\\remote.invalid";

    /* ------------------------------------------------------------------
     * 1. Reset browser statistics and negative checks
     * ------------------------------------------------------------------ */
    CHECK(pResetStats(remote) == NERR_InvalidComputer);
    CHECK(pResetStats(NULL) == ERROR_ACCESS_DENIED);

    LPBYTE raw = (LPBYTE)(uintptr_t)0x1234;
    DWORD read_cnt = 99, total_cnt = 99, resume = 0;
    CHECK(pOtherDomains(NULL, NULL, &read_cnt, &total_cnt) == ERROR_INVALID_PARAMETER);
    CHECK(pOtherDomains(remote, &raw, &read_cnt, &total_cnt) == NERR_InvalidComputer);
    CHECK(raw == NULL && read_cnt == 0 && total_cnt == 0);

    CHECK(pBrowserEnum(NULL, NULL, NULL, 102, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, &resume) == ERROR_INVALID_LEVEL);
    CHECK(pBrowserEnum(remote, NULL, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, &resume) == NERR_InvalidComputer);
    CHECK(pBrowserEnum(NULL, NULL, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, 0, NULL, &resume) == ERROR_INVALID_PARAMETER);
    CHECK(pBrowserEnum(NULL, NULL, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, SV_TYPE_DOMAIN_ENUM | SV_TYPE_WORKSTATION,
                       NULL, &resume) == ERROR_INVALID_PARAMETER);
    CHECK(pBrowserEnum(NULL, NULL, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, SV_TYPE_DOMAIN_ENUM,
                       L"WORKGROUP", &resume) == ERROR_INVALID_PARAMETER);
    CHECK(pBrowserEnum(NULL, L"\\Device\\NoSuchTransport", NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, SV_TYPE_ALL, NULL, &resume) == NERR_NetNameNotFound);

    BROWSER_STATISTICS_Z *qstats = (BROWSER_STATISTICS_Z *)(uintptr_t)0x1234;
    CHECK(pQueryStats(NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pQueryStats(remote, &qstats) == NERR_InvalidComputer && qstats == NULL);
    CHECK(pBrowserStatsGet(NULL, 100, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pBrowserStatsGet(NULL, 99, &raw) == ERROR_INVALID_LEVEL && raw == NULL);
    CHECK(pBrowserStatsGet(remote, 100, &raw) == NERR_InvalidComputer && raw == NULL);

    /* ------------------------------------------------------------------
     * 2. I_BrowserQueryOtherDomains (wksta + registry REG_MULTI_SZ)
     * ------------------------------------------------------------------ */
    WCHAR wksta_doms[] = L"DOMONE DOMTWO";
    WKSTA_USER_INFO_1101 wui1101;
    wui1101.wkui1101_oth_domains = wksta_doms;
    CHECK(pWkstaUserSet(NULL, 1101, (LPBYTE)&wui1101, NULL) == ERROR_ACCESS_DENIED);

    CONFIG_INFO_0 seed;
    seed.cfgi0_key = L"ZeroBrowserSeed";
    seed.cfgi0_data = L"1";
    CHECK(pCfgSet(NULL, NULL, L"LanmanWorkstation", 0, 0, (LPBYTE)&seed, 0) == NERR_Success);
    HANDLE cfg_h = NULL;
    CHECK(pCfgOpen(&cfg_h, NULL, L"LanmanWorkstation", FALSE) == NERR_Success && cfg_h != NULL);
    static const WCHAR reg_doms[] = L"DOMONE\0DOMTWO\0domtwo\0DOMTHREE\0";
    CHECK(pCfgSetArr(cfg_h, L"OtherDomains", reg_doms) == NERR_Success);
    CHECK(pCfgClose(cfg_h) == NERR_Success);

    BYTE odd_buf[sizeof(LPBYTE) + 2];
    BYTE odd_read[sizeof(DWORD) + 2];
    BYTE odd_total[sizeof(DWORD) + 2];
    memset(odd_buf, 0xA5, sizeof(odd_buf));
    memset(odd_read, 0x5A, sizeof(odd_read));
    memset(odd_total, 0x3C, sizeof(odd_total));
    CHECK(pOtherDomains(NULL, (LPBYTE *)(odd_buf + 1),
                        (LPDWORD)(odd_read + 1), (LPDWORD)(odd_total + 1)) == NERR_Success);
    CHECK(odd_buf[0] == 0xA5 && odd_buf[sizeof(odd_buf) - 1] == 0xA5);
    CHECK(odd_read[0] == 0x5A && odd_read[sizeof(odd_read) - 1] == 0x5A);
    CHECK(odd_total[0] == 0x3C && odd_total[sizeof(odd_total) - 1] == 0x3C);
    memcpy(&raw, odd_buf + 1, sizeof(raw));
    memcpy(&read_cnt, odd_read + 1, sizeof(read_cnt));
    memcpy(&total_cnt, odd_total + 1, sizeof(total_cnt));
    CHECK(raw != NULL && read_cnt == 3 && total_cnt == 3);
    SERVER_INFO_100 *doms = (SERVER_INFO_100 *)raw;
    CHECK(doms[0].sv100_platform_id == PLATFORM_ID_NT && wcscmp(doms[0].sv100_name, L"DOMONE") == 0);
    CHECK(doms[1].sv100_platform_id == PLATFORM_ID_NT && wcscmp(doms[1].sv100_name, L"DOMTWO") == 0);
    CHECK(doms[2].sv100_platform_id == PLATFORM_ID_NT && wcscmp(doms[2].sv100_name, L"DOMTHREE") == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* ------------------------------------------------------------------
     * 3. I_BrowserServerEnum (domains, emulated servers, transports, paging)
     * ------------------------------------------------------------------ */
    CHECK(pSetNetlogon(NULL, L"BRWSDOM", L"BRWSPDC", 1) == NERR_Success);

    BYTE nb_addr[16];
    memset(nb_addr, ' ', sizeof(nb_addr));
    memcpy(nb_addr, "BRWSXPT", 7);
    WCHAR xport_name[] = L"\\Device\\NetBT_ZeroBrowser";
    WCHAR xport_dom[] = L"BRWSDOM";
    SERVER_TRANSPORT_INFO_1 xti1;
    memset(&xti1, 0, sizeof(xti1));
    xti1.svti1_transportname = xport_name;
    xti1.svti1_transportaddress = nb_addr;
    xti1.svti1_transportaddresslength = sizeof(nb_addr);
    xti1.svti1_domain = xport_dom;
    CHECK(pXportAddEx(NULL, 1, (LPBYTE)&xti1) == NERR_Success);

    WCHAR alias_name[] = L"BRWSALIAS";
    SERVER_ALIAS_INFO_0_Z alias0;
    memset(&alias0, 0, sizeof(alias0));
    alias0.srvai0_alias = alias_name;
    CHECK(pAliasAdd(NULL, 0, (LPBYTE)&alias0) == NERR_Success);

    /* Domain enumeration (level 101) */
    resume = 0;
    CHECK(pBrowserEnum(NULL, NULL, NULL, 101, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, SV_TYPE_DOMAIN_ENUM, NULL, &resume) == NERR_Success);
    CHECK(raw != NULL && read_cnt >= 4 && read_cnt == total_cnt && resume == 0);
    int found_brwsdom = 0, found_domthree = 0;
    SERVER_INFO_101 *d101 = (SERVER_INFO_101 *)raw;
    for (DWORD i = 0; i < read_cnt; ++i) {
        CHECK(d101[i].sv101_type == SV_TYPE_DOMAIN_ENUM);
        if (wcscmp(d101[i].sv101_name, L"BRWSDOM") == 0) found_brwsdom = 1;
        if (wcscmp(d101[i].sv101_name, L"DOMTHREE") == 0) found_domthree = 1;
    }
    CHECK(found_brwsdom && found_domthree);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Server enumeration in BRWSDOM with pagination */
    resume = 0;
    CHECK(pBrowserEnum(NULL, NULL, NULL, 100, &raw, 8,
                       &read_cnt, &total_cnt, SV_TYPE_ALL, L"BRWSDOM", &resume) == NERR_BufTooSmall);
    CHECK(raw == NULL && read_cnt == 0 && total_cnt == 2);

    CHECK(pBrowserEnum(NULL, NULL, NULL, 100, &raw, 48,
                       &read_cnt, &total_cnt, SV_TYPE_ALL, L"BRWSDOM", &resume) == ERROR_MORE_DATA);
    CHECK(raw != NULL && read_cnt == 1 && total_cnt == 2 && resume == 1);
    CHECK(wcscmp(((SERVER_INFO_100 *)raw)->sv100_name, L"BRWSPDC") == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    CHECK(pBrowserEnum(NULL, NULL, NULL, 100, &raw, 48,
                       &read_cnt, &total_cnt, SV_TYPE_ALL, L"BRWSDOM", &resume) == NERR_Success);
    CHECK(raw != NULL && read_cnt == 1 && total_cnt == 1 && resume == 0);
    CHECK(wcscmp(((SERVER_INFO_100 *)raw)->sv100_name, L"BRWSXPT") == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Transport-scoped server enum */
    CHECK(pBrowserEnum(NULL, xport_name, NULL, 101, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, SV_TYPE_SERVER, L"BRWSDOM", NULL) == NERR_Success);
    CHECK(raw != NULL && read_cnt == 1 && total_cnt == 1);
    CHECK(wcscmp(((SERVER_INFO_101 *)raw)->sv101_name, L"BRWSXPT") == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Default workgroup server enum includes registered alias */
    CHECK(pBrowserEnum(NULL, NULL, NULL, 100, &raw, MAX_PREFERRED_LENGTH,
                       &read_cnt, &total_cnt, SV_TYPE_WORKSTATION, NULL, NULL) == NERR_Success);
    CHECK(raw != NULL && read_cnt >= 2);
    int found_alias = 0;
    SERVER_INFO_100 *s100 = (SERVER_INFO_100 *)raw;
    for (DWORD i = 0; i < read_cnt; ++i) {
        if (wcscmp(s100[i].sv100_name, L"BRWSALIAS") == 0) found_alias = 1;
    }
    CHECK(found_alias);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* ------------------------------------------------------------------
     * 4. I_BrowserQueryStatistics / NetBrowserStatisticsGet / Reset
     * ------------------------------------------------------------------ */
    CHECK(pQueryStats(NULL, &qstats) == NERR_Success && qstats != NULL);
    CHECK(qstats->StatisticsStartTime.QuadPart > 116444736000000000LL);
    CHECK(qstats->NumberOfOtherEnumerations == 1);
    CHECK(qstats->NumberOfDomainEnumerations == 1);
    CHECK(qstats->NumberOfServerEnumerations == 5);
    LONGLONG saved_start = qstats->StatisticsStartTime.QuadPart;
    CHECK(pNetApiBufferFree(qstats) == NERR_Success);

    memset(odd_buf, 0xCC, sizeof(odd_buf));
    CHECK(pBrowserStatsGet(NULL, 100, (LPBYTE *)(odd_buf + 1)) == NERR_Success);
    CHECK(odd_buf[0] == 0xCC && odd_buf[sizeof(odd_buf) - 1] == 0xCC);
    memcpy(&raw, odd_buf + 1, sizeof(raw));
    CHECK(raw != NULL);
    BROWSER_STATISTICS_100_Z *bs100 = (BROWSER_STATISTICS_100_Z *)raw;
    CHECK(bs100->StartTime.QuadPart == saved_start);
    CHECK(bs100->NumberOfElectionPackets == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    CHECK(pBrowserStatsGet(NULL, 101, &raw) == NERR_Success && raw != NULL);
    BROWSER_STATISTICS_101_Z *bs101 = (BROWSER_STATISTICS_101_Z *)raw;
    CHECK(bs101->StartTime.QuadPart == saved_start);
    CHECK(bs101->NumberOfDuplicateMasterAnnouncements == 0);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    CHECK(pResetStats(NULL) == ERROR_ACCESS_DENIED);
    CHECK(pQueryStats(NULL, &qstats) == NERR_Success && qstats != NULL);
    CHECK(qstats->StatisticsStartTime.QuadPart == saved_start);
    CHECK(qstats->NumberOfOtherEnumerations == 1);
    CHECK(qstats->NumberOfDomainEnumerations == 1);
    CHECK(qstats->NumberOfServerEnumerations == 5);
    CHECK(pNetApiBufferFree(qstats) == NERR_Success);

    /* Cleanup browser metadata */
    CHECK(pAliasDel(NULL, 0, (LPBYTE)&alias0) == NERR_Success);
    CHECK(pXportDel(NULL, 1, (LPBYTE)&xti1) == NERR_Success);
    CHECK(pResetNetlogon(NULL) == NERR_Success);

    /* ------------------------------------------------------------------
     * 5. srvcli!NetServerStatisticsGet (live guest SCM LanmanServer)
     * ------------------------------------------------------------------ */
    CHECK(pServerStatsGet(NULL, 0, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pServerStatsGet(NULL, 0, 1, &raw) == ERROR_INVALID_PARAMETER && raw == NULL);
    CHECK(pServerStatsGet(NULL, 1, 0, &raw) == ERROR_INVALID_LEVEL && raw == NULL);
    CHECK(pServerStatsGet(remote, 0, 0, &raw) == NERR_InvalidComputer && raw == NULL);
    CHECK(pServerStatsGet(NULL, 0, 0, &raw) == ERROR_ACCESS_DENIED && raw == NULL);

    g_srv_ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    g_srv_stop_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(g_srv_ready_ev && g_srv_stop_ev);

    SC_HANDLE scm = pOpenSCM(NULL, NULL, SC_MANAGER_ALL_ACCESS);
    CHECK(scm != NULL);
    SC_HANDLE hsvc = pCreateSvc(
        scm, L"LanmanServer", L"Server", SERVICE_ALL_ACCESS,
        SERVICE_WIN32_SHARE_PROCESS, SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL,
        L"C:\\Windows\\System32\\svchost.exe", NULL, NULL, NULL, NULL, NULL);
    CHECK(hsvc != NULL);

    HANDLE disp_th = CreateThread(NULL, 0, disp_thread_proc, NULL, 0, NULL);
    CHECK(disp_th != NULL);

    LPBYTE inst_buf = NULL;
    int started = 0;
    for (int tries = 0; tries < 100; ++tries) {
        if (pSvcInst(NULL, L"LanmanServer", 0, NULL, &inst_buf) == NERR_Success) {
            started = 1;
            if (inst_buf) pNetApiBufferFree(inst_buf);
            break;
        }
        Sleep(5);
    }
    CHECK(started);
    CHECK(WaitForSingleObject(g_srv_ready_ev, 5000) == WAIT_OBJECT_0);

    memset(odd_buf, 0xEE, sizeof(odd_buf));
    CHECK(pServerStatsGet(NULL, 0, 0, (LPBYTE *)(odd_buf + 1)) == ERROR_ACCESS_DENIED);
    CHECK(odd_buf[0] == 0xEE && odd_buf[sizeof(odd_buf) - 1] == 0xEE);
    memcpy(&raw, odd_buf + 1, sizeof(raw));
    CHECK(raw == NULL);

    LPBYTE ctrl_buf = NULL;
    CHECK(pSvcCtrl(NULL, L"LanmanServer", SERVICE_CTRL_UNINSTALL, 0, &ctrl_buf) == NERR_Success);
    if (ctrl_buf) pNetApiBufferFree(ctrl_buf);
    CHECK(WaitForSingleObject(disp_th, 5000) == WAIT_OBJECT_0);
    CloseHandle(disp_th);
    CHECK(pDeleteSvc(hsvc));
    CHECK(pCloseSvc(hsvc));
    CHECK(pCloseSvc(scm));
    CloseHandle(g_srv_ready_ev);
    CloseHandle(g_srv_stop_ev);

    CHECK(pServerStatsGet(NULL, 0, 0, &raw) == ERROR_ACCESS_DENIED && raw == NULL);

    puts("PASS zero_browserstats");
    return 0;
}
