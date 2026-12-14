#undef _WIN32_WINNT
#include "check.h"
#include <lm.h>
#include <winsvc.h>
#include <winnetwk.h>
#include <stddef.h>

_Static_assert(sizeof(STAT_WORKSTATION_0) == 216, "STAT_WORKSTATION_0 size");
_Static_assert(offsetof(STAT_WORKSTATION_0, StatisticsStartTime) == 0, "StatisticsStartTime offset");
_Static_assert(offsetof(STAT_WORKSTATION_0, BytesReceived) == 8, "BytesReceived offset");
_Static_assert(offsetof(STAT_WORKSTATION_0, BytesTransmitted) == 56, "BytesTransmitted offset");
_Static_assert(offsetof(STAT_WORKSTATION_0, InitiallyFailedOperations) == 104, "InitiallyFailedOperations offset");
_Static_assert(offsetof(STAT_WORKSTATION_0, Sessions) == 164, "Sessions offset");
_Static_assert(offsetof(STAT_WORKSTATION_0, UseCount) == 200, "UseCount offset");
_Static_assert(offsetof(STAT_WORKSTATION_0, FailedUseCount) == 204, "FailedUseCount offset");
_Static_assert(offsetof(STAT_WORKSTATION_0, CurrentCommands) == 208, "CurrentCommands offset");

typedef DWORD (WINAPI *wksta_stats_fn)(LPCWSTR, DWORD, DWORD, LPBYTE *);
typedef DWORD (WINAPI *net_stats_fn)(LPCWSTR, LPCWSTR, DWORD, DWORD, LPBYTE *);
typedef DWORD (WINAPI *net_free_fn)(LPVOID);
typedef DWORD (WINAPI *use_add_fn)(LPCWSTR, DWORD, LPBYTE, LPDWORD);
typedef DWORD (WINAPI *use_del_fn)(LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *svc_inst_fn)(LPCWSTR, LPCWSTR, DWORD, LPCWSTR *, LPBYTE *);
typedef DWORD (WINAPI *svc_ctrl_fn)(LPCWSTR, LPCWSTR, DWORD, DWORD, LPBYTE *);
typedef DWORD (WINAPI *wnet_add2_fn)(LPNETRESOURCEW, LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *wnet_cancel2_fn)(LPCWSTR, DWORD, BOOL);

typedef SC_HANDLE (WINAPI *open_scm_w_fn)(LPCWSTR, LPCWSTR, DWORD);
typedef SC_HANDLE (WINAPI *create_svc_w_fn)(SC_HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD, LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL (WINAPI *control_svc_fn)(SC_HANDLE, DWORD, LPSERVICE_STATUS);
typedef BOOL (WINAPI *delete_svc_fn)(SC_HANDLE);
typedef BOOL (WINAPI *close_svc_fn)(SC_HANDLE);
typedef SERVICE_STATUS_HANDLE (WINAPI *reg_ctrl_w_fn)(LPCWSTR, LPHANDLER_FUNCTION);
typedef BOOL (WINAPI *set_svc_status_fn)(SERVICE_STATUS_HANDLE, LPSERVICE_STATUS);
typedef BOOL (WINAPI *start_disp_w_fn)(const SERVICE_TABLE_ENTRYW *);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

static reg_ctrl_w_fn g_pRegCtrlW = NULL;
static set_svc_status_fn g_pSetSvcStatus = NULL;
static start_disp_w_fn g_pStartDispW = NULL;
static SERVICE_STATUS_HANDLE g_wksta_handle = NULL;
static HANDLE g_wksta_ready_ev = NULL;
static HANDLE g_wksta_stop_ev = NULL;

static VOID WINAPI wksta_ctrl_handler(DWORD ctrl) {
    DWORD next = SERVICE_RUNNING;
    if (ctrl == SERVICE_CONTROL_STOP) {
        next = SERVICE_STOPPED;
    } else if (ctrl == SERVICE_CONTROL_PAUSE) {
        next = SERVICE_PAUSED;
    } else if (ctrl == SERVICE_CONTROL_CONTINUE) {
        next = SERVICE_RUNNING;
    }
    SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));
    st.dwServiceType = SERVICE_WIN32_SHARE_PROCESS;
    st.dwCurrentState = next;
    st.dwControlsAccepted = (next == SERVICE_STOPPED)
        ? 0
        : (SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE);
    if (g_wksta_handle) {
        g_pSetSvcStatus(g_wksta_handle, &st);
    }
    if (ctrl == SERVICE_CONTROL_STOP && g_wksta_stop_ev) {
        SetEvent(g_wksta_stop_ev);
    }
}

static VOID WINAPI wksta_svc_main(DWORD argc, LPWSTR *argv) {
    (void)argc;
    (void)argv;
    g_wksta_handle = g_pRegCtrlW(L"LanmanWorkstation", wksta_ctrl_handler);
    SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));
    st.dwServiceType = SERVICE_WIN32_SHARE_PROCESS;
    st.dwCurrentState = SERVICE_RUNNING;
    st.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE;
    if (g_wksta_handle) {
        g_pSetSvcStatus(g_wksta_handle, &st);
    }
    if (g_wksta_ready_ev) {
        SetEvent(g_wksta_ready_ev);
    }
    if (g_wksta_stop_ev) {
        WaitForSingleObject(g_wksta_stop_ev, 10000);
    }
}

static DWORD WINAPI disp_thread_proc(LPVOID param) {
    (void)param;
    WCHAR name[] = L"LanmanWorkstation";
    SERVICE_TABLE_ENTRYW table[2];
    table[0].lpServiceName = name;
    table[0].lpServiceProc = wksta_svc_main;
    table[1].lpServiceName = NULL;
    table[1].lpServiceProc = NULL;
    return g_pStartDispW(table) ? 0 : 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE wks = LoadLibraryW(L"wkscli.dll");
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(wks && net && mpr && adv);
    CHECK(is_port_builtin(wks) && is_port_builtin(net) && is_port_builtin(mpr));

    GET(wks, wksta_stats_fn, pWkstaStatsGet, NetWkstaStatisticsGet);
    GET(net, net_stats_fn, pNetStatsGet, NetStatisticsGet);
    GET(net, net_free_fn, pNetApiBufferFree, NetApiBufferFree);
    GET(wks, use_add_fn, pNetUseAdd, NetUseAdd);
    GET(wks, use_del_fn, pNetUseDel, NetUseDel);
    GET(net, svc_inst_fn, pSvcInst, NetServiceInstall);
    GET(net, svc_ctrl_fn, pSvcCtrl, NetServiceControl);
    GET(mpr, wnet_add2_fn, pWNetAdd2, WNetAddConnection2W);
    GET(mpr, wnet_cancel2_fn, pWNetCancel2, WNetCancelConnection2W);

    GET(adv, open_scm_w_fn, pOpenSCM, OpenSCManagerW);
    GET(adv, create_svc_w_fn, pCreateSvc, CreateServiceW);
    GET(adv, control_svc_fn, pControlSvc, ControlService);
    GET(adv, delete_svc_fn, pDeleteSvc, DeleteService);
    GET(adv, close_svc_fn, pCloseSvc, CloseServiceHandle);
    GET(adv, reg_ctrl_w_fn, pRegCtrlW, RegisterServiceCtrlHandlerW);
    GET(adv, set_svc_status_fn, pSetSvcStatus, SetServiceStatus);
    GET(adv, start_disp_w_fn, pStartDispW, StartServiceCtrlDispatcherW);
    g_pRegCtrlW = pRegCtrlW;
    g_pSetSvcStatus = pSetSvcStatus;
    g_pStartDispW = pStartDispW;

    WCHAR remote[] = L"\\\\remote.invalid";
    LPBYTE raw = (LPBYTE)(uintptr_t)0x1234;

    /* ------------------------------------------------------------------
     * 1. Negative checks while LanmanWorkstation is absent/stopped
     * ------------------------------------------------------------------ */
    CHECK(pWkstaStatsGet(NULL, 0, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pWkstaStatsGet(NULL, 0, 1, &raw) == ERROR_INVALID_PARAMETER && raw == NULL);
    raw = (LPBYTE)(uintptr_t)0x1234;
    CHECK(pWkstaStatsGet(NULL, 1, 0, &raw) == ERROR_INVALID_LEVEL && raw == NULL);
    raw = (LPBYTE)(uintptr_t)0x1234;
    CHECK(pWkstaStatsGet(remote, 0, 0, &raw) == NERR_InvalidComputer && raw == NULL);

    BYTE odd_buf[sizeof(LPBYTE) + 2];
    memset(odd_buf, 0xA5, sizeof(odd_buf));
    LPBYTE sentinel = (LPBYTE)(uintptr_t)0x1234;
    memcpy(odd_buf + 1, &sentinel, sizeof(sentinel));
    SetLastError(0x13572468u);
    CHECK(pWkstaStatsGet(NULL, 0, 0, (LPBYTE *)(odd_buf + 1)) == NERR_WkstaNotStarted);
    CHECK(GetLastError() == 0x13572468u);
    CHECK(odd_buf[0] == 0xA5 && odd_buf[sizeof(odd_buf) - 1] == 0xA5);
    memcpy(&raw, odd_buf + 1, sizeof(raw));
    CHECK(raw == NULL);

    raw = (LPBYTE)(uintptr_t)0x1234;
    CHECK(pWkstaStatsGet(L"\\\\localhost", 0, 0, &raw) == NERR_WkstaNotStarted && raw == NULL);
    raw = (LPBYTE)(uintptr_t)0x1234;
    CHECK(pNetStatsGet(NULL, L"LanmanWorkstation", 0, 0, &raw) == NERR_WkstaNotStarted && raw == NULL);

    /* ------------------------------------------------------------------
     * 2. Start live guest LanmanWorkstation in SCM
     * ------------------------------------------------------------------ */
    g_wksta_ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    g_wksta_stop_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(g_wksta_ready_ev && g_wksta_stop_ev);

    SC_HANDLE scm = pOpenSCM(NULL, NULL, SC_MANAGER_ALL_ACCESS);
    CHECK(scm != NULL);
    SC_HANDLE hsvc = pCreateSvc(
        scm, L"LanmanWorkstation", L"Workstation", SERVICE_ALL_ACCESS,
        SERVICE_WIN32_SHARE_PROCESS, SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL,
        L"C:\\Windows\\System32\\svchost.exe", NULL, NULL, NULL, NULL, NULL);
    CHECK(hsvc != NULL);

    HANDLE disp_th = CreateThread(NULL, 0, disp_thread_proc, NULL, 0, NULL);
    CHECK(disp_th != NULL);

    LPBYTE inst_buf = NULL;
    int started = 0;
    for (int tries = 0; tries < 100; ++tries) {
        if (pSvcInst(NULL, L"LanmanWorkstation", 0, NULL, &inst_buf) == NERR_Success) {
            started = 1;
            if (inst_buf) pNetApiBufferFree(inst_buf);
            break;
        }
        Sleep(5);
    }
    CHECK(started);
    CHECK(WaitForSingleObject(g_wksta_ready_ev, 5000) == WAIT_OBJECT_0);

    /* ------------------------------------------------------------------
     * 3. Baseline live STAT_WORKSTATION_0 via unaligned output slot
     * ------------------------------------------------------------------ */
    memset(odd_buf, 0xEE, sizeof(odd_buf));
    SetLastError(0x24681357u);
    CHECK(pWkstaStatsGet(NULL, 0, 0, (LPBYTE *)(odd_buf + 1)) == NERR_Success);
    CHECK(GetLastError() == 0x24681357u);
    CHECK(odd_buf[0] == 0xEE && odd_buf[sizeof(odd_buf) - 1] == 0xEE);
    memcpy(&raw, odd_buf + 1, sizeof(raw));
    CHECK(raw != NULL);
    STAT_WORKSTATION_0 *st = (STAT_WORKSTATION_0 *)raw;
    CHECK(st->StatisticsStartTime.QuadPart > 1700000000LL);
    CHECK(st->BytesReceived.QuadPart == 0 && st->SmbsReceived.QuadPart == 0);
    CHECK(st->BytesTransmitted.QuadPart == 0 && st->SmbsTransmitted.QuadPart == 0);
    CHECK(st->CurrentCommands == 0);
    LONGLONG base_start = st->StatisticsStartTime.QuadPart;
    DWORD base_uses = st->UseCount;
    DWORD base_sessions = st->Sessions;
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* ------------------------------------------------------------------
     * 4. Drive live guest redirector uses (NetUseAdd + WNetAddConnection2W)
     * ------------------------------------------------------------------ */
    WCHAR drv_q[] = L"Q:";
    WCHAR share_a1[] = L"\\\\wksta-a\\share1";
    USE_INFO_1 ui1;
    memset(&ui1, 0, sizeof(ui1));
    ui1.ui1_local = drv_q;
    ui1.ui1_remote = share_a1;
    ui1.ui1_asg_type = USE_DISKDEV;
    CHECK(pNetUseAdd(NULL, 1, (LPBYTE)&ui1, NULL) == NERR_Success);

    WCHAR share_a2[] = L"\\\\WKSTA-A\\share2";
    USE_INFO_1 ui1_dl;
    memset(&ui1_dl, 0, sizeof(ui1_dl));
    ui1_dl.ui1_remote = share_a2;
    ui1_dl.ui1_asg_type = USE_DISKDEV;
    CHECK(pNetUseAdd(NULL, 1, (LPBYTE)&ui1_dl, NULL) == NERR_Success);
    CHECK(pNetUseAdd(NULL, 1, (LPBYTE)&ui1_dl, NULL) == NERR_Success);

    WCHAR drv_r[] = L"R:";
    WCHAR share_b[] = L"\\\\wksta-b\\share3";
    NETRESOURCEW nr;
    memset(&nr, 0, sizeof(nr));
    nr.dwType = RESOURCETYPE_DISK;
    nr.lpLocalName = drv_r;
    nr.lpRemoteName = share_b;
    CHECK(pWNetAdd2(&nr, NULL, NULL, 0) == NO_ERROR);

    /* Query via wkscli!NetWkstaStatisticsGet with explicit local server name */
    CHECK(pWkstaStatsGet(L"\\\\localhost", 0, 0, &raw) == NERR_Success && raw != NULL);
    st = (STAT_WORKSTATION_0 *)raw;
    CHECK(st->StatisticsStartTime.QuadPart == base_start);
    CHECK(st->UseCount == base_uses + 4);
    CHECK(st->Sessions == base_sessions + 2);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Query via netapi32!NetStatisticsGet("LanmanWorkstation") -> identical live data */
    CHECK(pNetStatsGet(NULL, L"LanmanWorkstation", 0, 0, &raw) == NERR_Success && raw != NULL);
    st = (STAT_WORKSTATION_0 *)raw;
    CHECK(st->StatisticsStartTime.QuadPart == base_start);
    CHECK(st->UseCount == base_uses + 4);
    CHECK(st->Sessions == base_sessions + 2);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* Paused LanmanWorkstation retains the active run */
    SERVICE_STATUS cur_st;
    memset(&cur_st, 0, sizeof(cur_st));
    CHECK(pControlSvc(hsvc, SERVICE_CONTROL_PAUSE, &cur_st));
    CHECK(cur_st.dwCurrentState == SERVICE_PAUSED);
    CHECK(pWkstaStatsGet(NULL, 0, 0, &raw) == NERR_Success && raw != NULL);
    st = (STAT_WORKSTATION_0 *)raw;
    CHECK(st->StatisticsStartTime.QuadPart == base_start);
    CHECK(st->UseCount == base_uses + 4);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);
    CHECK(pControlSvc(hsvc, SERVICE_CONTROL_CONTINUE, &cur_st));
    CHECK(cur_st.dwCurrentState == SERVICE_RUNNING);

    /* Disconnect uses and confirm counters return to baseline */
    CHECK(pWNetCancel2(drv_r, 0, TRUE) == NO_ERROR);
    CHECK(pNetUseDel(NULL, drv_q, USE_NOFORCE) == NERR_Success);
    CHECK(pNetUseDel(NULL, share_a2, USE_LOTS_OF_FORCE) == NERR_Success);
    CHECK(pWkstaStatsGet(NULL, 0, 0, &raw) == NERR_Success && raw != NULL);
    st = (STAT_WORKSTATION_0 *)raw;
    CHECK(st->StatisticsStartTime.QuadPart == base_start);
    CHECK(st->UseCount == base_uses);
    CHECK(st->Sessions == base_sessions);
    CHECK(pNetApiBufferFree(raw) == NERR_Success);

    /* ------------------------------------------------------------------
     * 5. Stop LanmanWorkstation -> immediately returns NERR_WkstaNotStarted
     * ------------------------------------------------------------------ */
    LPBYTE ctrl_buf = NULL;
    CHECK(pSvcCtrl(NULL, L"LanmanWorkstation", SERVICE_CTRL_UNINSTALL, 0, &ctrl_buf) == NERR_Success);
    if (ctrl_buf) pNetApiBufferFree(ctrl_buf);
    CHECK(WaitForSingleObject(disp_th, 5000) == WAIT_OBJECT_0);
    CloseHandle(disp_th);
    CHECK(pDeleteSvc(hsvc));
    CHECK(pCloseSvc(hsvc));
    CHECK(pCloseSvc(scm));
    CloseHandle(g_wksta_ready_ev);
    CloseHandle(g_wksta_stop_ev);

    raw = (LPBYTE)(uintptr_t)0x1234;
    CHECK(pWkstaStatsGet(NULL, 0, 0, &raw) == NERR_WkstaNotStarted && raw == NULL);
    raw = (LPBYTE)(uintptr_t)0x1234;
    CHECK(pNetStatsGet(NULL, L"LanmanWorkstation", 0, 0, &raw) == NERR_WkstaNotStarted && raw == NULL);

    puts("PASS zero_wkstats");
    return 0;
}
