#undef _WIN32_WINNT
#include "check.h"
#include <lmcons.h>
#include <lmerr.h>
#include <lmerrlog.h>
#include <lmaudit.h>
#include <lmalert.h>
#include <lmmsg.h>
#include <lmsvc.h>
#include <lmserver.h>
#include <winsvc.h>
#include <stddef.h>

_Static_assert(sizeof(HLOG) == 16, "HLOG size");
_Static_assert(offsetof(HLOG, last_flags) == 4, "HLOG last_flags offset");
_Static_assert(offsetof(HLOG, offset) == 8, "HLOG offset offset");
_Static_assert(offsetof(HLOG, rec_offset) == 12, "HLOG rec_offset offset");

_Static_assert(sizeof(ERROR_LOG) == 48, "ERROR_LOG size");
_Static_assert(offsetof(ERROR_LOG, el_name) == 16, "ERROR_LOG el_name offset");
_Static_assert(offsetof(ERROR_LOG, el_text) == 24, "ERROR_LOG el_text offset");
_Static_assert(offsetof(ERROR_LOG, el_data) == 32, "ERROR_LOG el_data offset");
_Static_assert(offsetof(ERROR_LOG, el_data_size) == 40, "ERROR_LOG el_data_size offset");
_Static_assert(offsetof(ERROR_LOG, el_nstrings) == 44, "ERROR_LOG el_nstrings offset");

_Static_assert(sizeof(AUDIT_ENTRY) == 24, "AUDIT_ENTRY size");
_Static_assert(offsetof(AUDIT_ENTRY, ae_type) == 12, "AUDIT_ENTRY ae_type offset");
_Static_assert(offsetof(AUDIT_ENTRY, ae_data_offset) == 16, "AUDIT_ENTRY ae_data_offset offset");
_Static_assert(offsetof(AUDIT_ENTRY, ae_data_size) == 20, "AUDIT_ENTRY ae_data_size offset");

_Static_assert(sizeof(STD_ALERT) == 200, "STD_ALERT size");
_Static_assert(offsetof(STD_ALERT, alrt_eventname) == 4, "STD_ALERT alrt_eventname offset");
_Static_assert(offsetof(STD_ALERT, alrt_servicename) == 38, "STD_ALERT alrt_servicename offset");

_Static_assert(sizeof(ADMIN_OTHER_INFO) == 8, "ADMIN_OTHER_INFO size");
_Static_assert(sizeof(ERRLOG_OTHER_INFO) == 8, "ERRLOG_OTHER_INFO size");
_Static_assert(sizeof(PRINT_OTHER_INFO) == 16, "PRINT_OTHER_INFO size");
_Static_assert(sizeof(USER_OTHER_INFO) == 8, "USER_OTHER_INFO size");

_Static_assert(sizeof(SERVICE_INFO_2) == 48, "SERVICE_INFO_2 size");
_Static_assert(offsetof(SERVICE_INFO_2, svci2_status) == 8, "SERVICE_INFO_2 svci2_status offset");
_Static_assert(offsetof(SERVICE_INFO_2, svci2_text) == 24, "SERVICE_INFO_2 svci2_text offset");
_Static_assert(offsetof(SERVICE_INFO_2, svci2_display_name) == 40, "SERVICE_INFO_2 svci2_display_name offset");

typedef DWORD (WINAPI *net_free_fn)(LPVOID);
typedef DWORD (WINAPI *errlog_write_fn)(LPBYTE, DWORD, LPCWSTR, LPBYTE, DWORD, LPBYTE, DWORD, LPBYTE);
typedef DWORD (WINAPI *errlog_read_fn)(LPCWSTR, LPWSTR, LPHLOG, DWORD, LPDWORD, DWORD, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *errlog_clear_fn)(LPCWSTR, LPCWSTR, LPBYTE);
typedef DWORD (WINAPI *audit_write_fn)(DWORD, LPBYTE, DWORD, LPCWSTR, LPBYTE);
typedef DWORD (WINAPI *audit_read_fn)(LPCWSTR, LPCWSTR, LPHLOG, DWORD, LPDWORD, DWORD, DWORD, LPBYTE *, DWORD, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *audit_clear_fn)(LPCWSTR, LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *alert_raise_fn)(LPCWSTR, LPVOID, DWORD);
typedef DWORD (WINAPI *alert_raise_ex_fn)(LPCWSTR, LPVOID, DWORD, LPCWSTR);
typedef DWORD (WINAPI *msg_add_fn)(LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *msg_del_fn)(LPCWSTR, LPCWSTR);
typedef DWORD (WINAPI *msg_send_fn)(LPCWSTR, LPCWSTR, LPCWSTR, LPBYTE, DWORD);
typedef DWORD (WINAPI *svc_ctrl_fn)(LPCWSTR, LPCWSTR, DWORD, DWORD, LPBYTE *);
typedef DWORD (WINAPI *svc_inst_fn)(LPCWSTR, LPCWSTR, DWORD, LPCWSTR *, LPBYTE *);
typedef DWORD (WINAPI *set_bits_fn)(LPWSTR, LPWSTR, DWORD, DWORD);
typedef DWORD (WINAPI *set_bits_ex_fn)(LPWSTR, LPWSTR, LPWSTR, DWORD, DWORD, DWORD);
typedef DWORD (WINAPI *srv_get_info_fn)(LPWSTR, DWORD, LPBYTE *);
typedef DWORD (WINAPI *srv_xport_op_fn)(LPWSTR, DWORD, LPBYTE);
typedef DWORD (WINAPI *srv_cname_add_fn)(LPWSTR, LPWSTR, LPWSTR);
typedef DWORD (WINAPI *srv_cname_del_fn)(LPWSTR, LPWSTR);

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

static SERVICE_STATUS_HANDLE g_svc_status_handle = NULL;
static volatile LONG g_svc_state = SERVICE_STOPPED;
static volatile LONG g_svc_args_ok = 0;
static volatile LONG g_svc_last_ctrl = 0;
static HANDLE g_svc_running_ev = NULL;
static HANDLE g_svc_stop_ev = NULL;

static VOID WINAPI zero_svc_ctrl_handler(DWORD ctrl) {
    InterlockedExchange(&g_svc_last_ctrl, (LONG)ctrl);
    DWORD next = (DWORD)g_svc_state;
    if (ctrl == SERVICE_CONTROL_PAUSE) {
        next = SERVICE_PAUSED;
    } else if (ctrl == SERVICE_CONTROL_CONTINUE) {
        next = SERVICE_RUNNING;
    } else if (ctrl == SERVICE_CONTROL_STOP) {
        next = SERVICE_STOPPED;
    }
    InterlockedExchange(&g_svc_state, (LONG)next);
    SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));
    st.dwServiceType = SERVICE_WIN32_SHARE_PROCESS;
    st.dwCurrentState = next;
    st.dwControlsAccepted = (next == SERVICE_STOPPED)
        ? 0
        : (SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE);
    if (g_svc_status_handle) {
        g_pSetSvcStatus(g_svc_status_handle, &st);
    }
    if (ctrl == SERVICE_CONTROL_STOP && g_svc_stop_ev) {
        SetEvent(g_svc_stop_ev);
    }
}

static VOID WINAPI zero_svc_main(DWORD argc, LPWSTR *argv) {
    if (argc == 3 && argv && argv[1] && argv[2] &&
        wcscmp(argv[1], L"alpha") == 0 && wcscmp(argv[2], L"beta") == 0) {
        InterlockedExchange(&g_svc_args_ok, 1);
    }
    g_svc_status_handle = g_pRegCtrlW(L"ZeroNetLogSvc", zero_svc_ctrl_handler);
    InterlockedExchange(&g_svc_state, SERVICE_RUNNING);
    SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));
    st.dwServiceType = SERVICE_WIN32_SHARE_PROCESS;
    st.dwCurrentState = SERVICE_RUNNING;
    st.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE;
    if (g_svc_status_handle) {
        g_pSetSvcStatus(g_svc_status_handle, &st);
    }
    if (g_svc_running_ev) {
        SetEvent(g_svc_running_ev);
    }
    if (g_svc_stop_ev) {
        WaitForSingleObject(g_svc_stop_ev, 10000);
    }
}

static DWORD WINAPI disp_thread_proc(LPVOID param) {
    (void)param;
    WCHAR svc_name[] = L"ZeroNetLogSvc";
    SERVICE_TABLE_ENTRYW table[2];
    table[0].lpServiceName = svc_name;
    table[0].lpServiceProc = zero_svc_main;
    table[1].lpServiceName = NULL;
    table[1].lpServiceProc = NULL;
    return g_pStartDispW(table) ? 0 : 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(net && srv && adv);

    GET(net, net_free_fn, pNetApiBufferFree, NetApiBufferFree);
    GET(net, errlog_write_fn, pErrWrite, NetErrorLogWrite);
    GET(net, errlog_read_fn, pErrRead, NetErrorLogRead);
    GET(net, errlog_clear_fn, pErrClear, NetErrorLogClear);
    GET(net, audit_write_fn, pAuditWrite, NetAuditWrite);
    GET(net, audit_read_fn, pAuditRead, NetAuditRead);
    GET(net, audit_clear_fn, pAuditClear, NetAuditClear);
    GET(net, alert_raise_fn, pAlertRaise, NetAlertRaise);
    GET(net, alert_raise_ex_fn, pAlertRaiseEx, NetAlertRaiseEx);
    GET(net, msg_add_fn, pMsgAdd, NetMessageNameAdd);
    GET(net, msg_del_fn, pMsgDel, NetMessageNameDel);
    GET(net, msg_send_fn, pMsgSend, NetMessageBufferSend);
    GET(net, svc_ctrl_fn, pSvcCtrl, NetServiceControl);
    GET(net, svc_inst_fn, pSvcInst, NetServiceInstall);
    GET(net, set_bits_fn, pNetSetBits, I_NetServerSetServiceBits);
    GET(net, set_bits_ex_fn, pNetSetBitsEx, I_NetServerSetServiceBitsEx);
    GET(srv, set_bits_fn, pSrvSetBits, I_NetServerSetServiceBits);
    GET(srv, set_bits_ex_fn, pSrvSetBitsEx, I_NetServerSetServiceBitsEx);
    GET(net, srv_get_info_fn, pSrvGetInfo, NetServerGetInfo);
    GET(net, srv_xport_op_fn, pSrvXportAdd, NetServerTransportAdd);
    GET(net, srv_xport_op_fn, pSrvXportDel, NetServerTransportDel);
    GET(net, srv_cname_add_fn, pSrvCNameAdd, NetServerComputerNameAdd);
    GET(net, srv_cname_del_fn, pSrvCNameDel, NetServerComputerNameDel);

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
     * 1. NetErrorLogWrite / NetErrorLogRead / NetErrorLogClear
     * ------------------------------------------------------------------ */
    CHECK(pErrClear(remote, NULL, NULL) == NERR_InvalidComputer);
    CHECK(pErrClear(NULL, NULL, (LPBYTE)remote) == ERROR_INVALID_PARAMETER);
    CHECK(pErrClear(NULL, NULL, NULL) == NERR_Success);

    static const WCHAR err_strs[] = L"FirstStr\0SecondStr";
    BYTE err_data[5] = { 0x10, 0x20, 0x30, 0x40, 0x50 };
    BYTE odd_err_strs[sizeof(err_strs) + 2];
    memset(odd_err_strs, 0x5A, sizeof(odd_err_strs));
    memcpy(odd_err_strs + 1, err_strs, sizeof(err_strs));

    CHECK(pErrWrite((LPBYTE)err_data, NELOG_Internal_Error, L"ZeroComp", NULL, 0, NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pErrWrite(NULL, NELOG_Internal_Error, NULL, NULL, 0, NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pErrWrite(NULL, NELOG_Internal_Error, L"ZeroComp", NULL, 4, NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pErrWrite(NULL, NELOG_Internal_Error, L"ZeroComp", NULL, 0, NULL, 1, NULL) == ERROR_INVALID_PARAMETER);

    CHECK(pErrWrite(NULL, NELOG_Resource_Shortage, L"ZeroCompA", err_data, sizeof(err_data),
                    odd_err_strs + 1, 2, NULL) == NERR_Success);
    CHECK(odd_err_strs[0] == 0x5A && odd_err_strs[sizeof(odd_err_strs) - 1] == 0x5A);
    CHECK(pErrWrite(NULL, NELOG_System_Error, L"ZeroCompB", NULL, 0, NULL, 0, NULL) == NERR_Success);

    BYTE odd_hlog[sizeof(HLOG) + 2];
    memset(odd_hlog, 0xA5, sizeof(odd_hlog));
    HLOG init_hlog = { 0, 0, 0xFFFFFFFFu, 0xFFFFFFFFu };
    memcpy(odd_hlog + 1, &init_hlog, sizeof(init_hlog));
    LPHLOG pHlog = (LPHLOG)(odd_hlog + 1);

    LPBYTE buf = (LPBYTE)(uintptr_t)0xdead;
    DWORD bytes_read = 99, total_bytes = 99;
    CHECK(pErrRead(remote, NULL, pHlog, 0, NULL, 0, LOGFLAGS_FORWARD, &buf, MAX_PREFERRED_LENGTH, &bytes_read, &total_bytes) == NERR_InvalidComputer);
    CHECK(buf == NULL && bytes_read == 0 && total_bytes == 0);
    CHECK(pErrRead(NULL, NULL, pHlog, 0, NULL, 0, 0x80, &buf, MAX_PREFERRED_LENGTH, &bytes_read, &total_bytes) == ERROR_INVALID_PARAMETER);
    CHECK(pErrRead(NULL, NULL, pHlog, 0, NULL, 0, LOGFLAGS_FORWARD, &buf, 16, &bytes_read, &total_bytes) == NERR_BufTooSmall);
    CHECK(buf == NULL && bytes_read == 0 && total_bytes > 48);

    /* Read first record only using prefmaxlen = total_bytes - 1 (or single record cap) */
    DWORD first_cap = 128;
    CHECK(pErrRead(NULL, NULL, pHlog, 0, NULL, 0, LOGFLAGS_FORWARD, &buf, first_cap, &bytes_read, &total_bytes) == ERROR_MORE_DATA);
    CHECK(buf && bytes_read > 0 && bytes_read < total_bytes);
    ERROR_LOG el0;
    memcpy(&el0, buf, sizeof(el0));
    CHECK(el0.el_error == NELOG_Resource_Shortage);
    CHECK(el0.el_nstrings == 2);
    CHECK(el0.el_data_size == sizeof(err_data));
    CHECK(wcscmp(el0.el_name, L"ZeroCompA") == 0);
    CHECK(wcscmp(el0.el_text, L"FirstStr") == 0);
    CHECK(wcscmp(el0.el_text + wcslen(el0.el_text) + 1, L"SecondStr") == 0);
    CHECK(memcmp(el0.el_data, err_data, sizeof(err_data)) == 0);
    DWORD tail_len = 0;
    memcpy(&tail_len, buf + el0.el_len - sizeof(DWORD), sizeof(DWORD));
    CHECK(tail_len == el0.el_len);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Continue reading second record via same HLOG -> NERR_Success */
    CHECK(pErrRead(NULL, NULL, pHlog, 0, NULL, 0, LOGFLAGS_FORWARD, &buf, MAX_PREFERRED_LENGTH, &bytes_read, &total_bytes) == NERR_Success);
    CHECK(buf && bytes_read == total_bytes && bytes_read >= sizeof(ERROR_LOG));
    ERROR_LOG el1;
    memcpy(&el1, buf, sizeof(el1));
    CHECK(el1.el_error == NELOG_System_Error);
    CHECK(el1.el_nstrings == 0 && el1.el_data_size == 0 && el1.el_data == NULL);
    CHECK(wcscmp(el1.el_name, L"ZeroCompB") == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Seek to invalid offset -> NERR_InvalidLogSeek */
    CHECK(pErrRead(NULL, NULL, pHlog, 99, NULL, 0, LOGFLAGS_SEEK, &buf, MAX_PREFERRED_LENGTH, &bytes_read, &total_bytes) == NERR_InvalidLogSeek);

    /* Clear with guest backup file; stale HLOG must report NERR_LogFileChanged */
    WCHAR err_bak[] = L"C:\\zero_errlog_backup.bin";
    DeleteFileW(err_bak);
    CHECK(pErrClear(NULL, err_bak, NULL) == NERR_Success);
    CHECK(pErrClear(NULL, err_bak, NULL) == ERROR_FILE_EXISTS);
    HANDLE hbak = CreateFileW(err_bak, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hbak != INVALID_HANDLE_VALUE);
    DWORD bak_sz = GetFileSize(hbak, NULL);
    CHECK(bak_sz > 12);
    CloseHandle(hbak);
    DeleteFileW(err_bak);

    CHECK(pErrRead(NULL, NULL, pHlog, 0, NULL, 0, LOGFLAGS_FORWARD, &buf, MAX_PREFERRED_LENGTH, &bytes_read, &total_bytes) == NERR_LogFileChanged);
    CHECK(odd_hlog[0] == 0xA5 && odd_hlog[sizeof(odd_hlog) - 1] == 0xA5);

    /* ------------------------------------------------------------------
     * 2. NetAuditWrite / NetAuditRead / NetAuditClear
     * ------------------------------------------------------------------ */
    CHECK(pAuditClear(remote, NULL, NULL) == NERR_InvalidComputer);
    CHECK(pAuditClear(NULL, NULL, L"Server") == ERROR_INVALID_PARAMETER);
    CHECK(pAuditClear(NULL, NULL, NULL) == NERR_Success);

    BYTE aud1[4] = { 1, 2, 3, 4 };
    BYTE aud2[6] = { 6, 5, 4, 3, 2, 1 };
    CHECK(pAuditWrite(AE_SRVSTATUS, aud1, 4, L"Reserved", NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pAuditWrite(AE_SRVSTATUS, NULL, 4, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pAuditWrite(AE_SRVSTATUS, aud1, sizeof(aud1), NULL, NULL) == NERR_Success);
    CHECK(pAuditWrite(AE_GENERIC_TYPE, aud2, sizeof(aud2), NULL, NULL) == NERR_Success);

    HLOG ahlog = { 0, 0, 0xFFFFFFFFu, 0xFFFFFFFFu };
    CHECK(pAuditRead(NULL, NULL, &ahlog, 99, NULL, 0, LOGFLAGS_SEEK, &buf, MAX_PREFERRED_LENGTH, &bytes_read, &total_bytes) == NERR_InvalidLogSeek);
    CHECK(pAuditRead(NULL, NULL, &ahlog, 0, NULL, 0, LOGFLAGS_BACKWARD, &buf, MAX_PREFERRED_LENGTH, &bytes_read, &total_bytes) == NERR_Success);
    CHECK(buf && bytes_read == total_bytes && bytes_read >= 2 * sizeof(AUDIT_ENTRY));

    AUDIT_ENTRY ae0, ae1;
    memcpy(&ae0, buf, sizeof(ae0));
    CHECK(ae0.ae_type == AE_GENERIC_TYPE);
    CHECK(ae0.ae_data_offset == sizeof(AUDIT_ENTRY));
    CHECK(ae0.ae_data_size == sizeof(aud2));
    CHECK(memcmp(buf + ae0.ae_data_offset, aud2, sizeof(aud2)) == 0);
    memcpy(&tail_len, buf + ae0.ae_len - sizeof(DWORD), sizeof(DWORD));
    CHECK(tail_len == ae0.ae_len);

    memcpy(&ae1, buf + ae0.ae_len, sizeof(ae1));
    CHECK(ae1.ae_type == AE_SRVSTATUS);
    CHECK(ae1.ae_data_size == sizeof(aud1));
    CHECK(memcmp(buf + ae0.ae_len + ae1.ae_data_offset, aud1, sizeof(aud1)) == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    WCHAR aud_bak[] = L"C:\\zero_audit_backup.bin";
    DeleteFileW(aud_bak);
    CHECK(pAuditClear(NULL, aud_bak, NULL) == NERR_Success);
    CHECK(pAuditClear(NULL, aud_bak, NULL) == ERROR_FILE_EXISTS);
    DeleteFileW(aud_bak);
    CHECK(pAuditRead(NULL, NULL, &ahlog, 0, NULL, 0, LOGFLAGS_BACKWARD, &buf, MAX_PREFERRED_LENGTH, &bytes_read, &total_bytes) == NERR_LogFileChanged);

    /* ------------------------------------------------------------------
     * 3. NetAlertRaise / NetAlertRaiseEx (via \\.\MAILSLOT\Alerter)
     * ------------------------------------------------------------------ */
    ADMIN_OTHER_INFO admin_info = { 77, 1 };
    CHECK(pAlertRaise(NULL, &admin_info, sizeof(STD_ALERT) + sizeof(admin_info)) == ERROR_INVALID_PARAMETER);
    CHECK(pAlertRaise(ALERT_ADMIN_EVENT, &admin_info, 100) == ERROR_INVALID_PARAMETER);
    CHECK(pAlertRaiseEx(ALERT_ADMIN_EVENT, &admin_info, 4, L"ZeroAlertSvc") == ERROR_INVALID_PARAMETER);
    CHECK(pAlertRaiseEx(ALERT_ADMIN_EVENT, &admin_info, sizeof(admin_info), L"ZeroAlertSvc") == ERROR_FILE_NOT_FOUND);

    HANDLE alerter_slot = CreateMailslotW(ALERTER_MAILSLOT, 4096, 2000, NULL);
    CHECK(alerter_slot != INVALID_HANDLE_VALUE);

    CHECK(pAlertRaiseEx(ALERT_ADMIN_EVENT, &admin_info, sizeof(admin_info), L"ZeroAlertSvc") == NERR_Success);
    BYTE alert_rx[512];
    DWORD rx_len = 0;
    CHECK(ReadFile(alerter_slot, alert_rx, sizeof(alert_rx), &rx_len, NULL));
    CHECK(rx_len == sizeof(STD_ALERT) + sizeof(ADMIN_OTHER_INFO));
    STD_ALERT got_std;
    ADMIN_OTHER_INFO got_adm;
    memcpy(&got_std, alert_rx, sizeof(got_std));
    memcpy(&got_adm, alert_rx + sizeof(STD_ALERT), sizeof(got_adm));
    CHECK(got_std.alrt_timestamp != 0);
    CHECK(wcscmp(got_std.alrt_eventname, ALERT_ADMIN_EVENT) == 0);
    CHECK(wcscmp(got_std.alrt_servicename, L"ZeroAlertSvc") == 0);
    CHECK(got_adm.alrtad_errcode == 77 && got_adm.alrtad_numstrings == 1);

    /* Odd-aligned NetAlertRaise buffer */
    BYTE odd_alert[sizeof(STD_ALERT) + sizeof(ADMIN_OTHER_INFO) + 2];
    memset(odd_alert, 0x3C, sizeof(odd_alert));
    STD_ALERT direct_hdr;
    memset(&direct_hdr, 0, sizeof(direct_hdr));
    direct_hdr.alrt_timestamp = 1700000123u;
    wcscpy(direct_hdr.alrt_servicename, L"DirectAlertSvc");
    ADMIN_OTHER_INFO direct_adm = { 88, 0 };
    memcpy(odd_alert + 1, &direct_hdr, sizeof(direct_hdr));
    memcpy(odd_alert + 1 + sizeof(STD_ALERT), &direct_adm, sizeof(direct_adm));
    CHECK(pAlertRaise(ALERT_ADMIN_EVENT, odd_alert + 1, sizeof(STD_ALERT) + sizeof(ADMIN_OTHER_INFO)) == NERR_Success);
    CHECK(odd_alert[0] == 0x3C && odd_alert[sizeof(odd_alert) - 1] == 0x3C);

    CHECK(ReadFile(alerter_slot, alert_rx, sizeof(alert_rx), &rx_len, NULL));
    CHECK(rx_len == sizeof(STD_ALERT) + sizeof(ADMIN_OTHER_INFO));
    memcpy(&got_std, alert_rx, sizeof(got_std));
    memcpy(&got_adm, alert_rx + sizeof(STD_ALERT), sizeof(got_adm));
    CHECK(got_std.alrt_timestamp == 1700000123u);
    CHECK(wcscmp(got_std.alrt_eventname, ALERT_ADMIN_EVENT) == 0);
    CHECK(wcscmp(got_std.alrt_servicename, L"DirectAlertSvc") == 0);
    CHECK(got_adm.alrtad_errcode == 88);
    CloseHandle(alerter_slot);

    /* ------------------------------------------------------------------
     * 4. NetMessageBufferSend
     * ------------------------------------------------------------------ */
    WCHAR msg_alias[] = L"ZEROMSG01";
    WCHAR msg_from[] = L"ZEROSRC01";
    WCHAR msg_text[] = L"Guest local alert text";
    DWORD msg_len = (DWORD)(wcslen(msg_text) * sizeof(WCHAR));

    CHECK(pMsgSend(remote, msg_alias, msg_from, (LPBYTE)msg_text, msg_len) == NERR_InvalidComputer);
    CHECK(pMsgSend(NULL, L"UNREGISTERED99", msg_from, (LPBYTE)msg_text, msg_len) == NERR_NameNotFound);
    CHECK(pMsgSend(NULL, msg_alias, msg_from, NULL, msg_len) == ERROR_INVALID_PARAMETER);

    CHECK(pMsgAdd(NULL, msg_alias) == NERR_Success);
    HANDLE msg_slot = CreateMailslotW(L"\\\\.\\MAILSLOT\\Messngr", 4096, 2000, NULL);
    CHECK(msg_slot != INVALID_HANDLE_VALUE);
    CHECK(pMsgSend(NULL, msg_alias, msg_from, (LPBYTE)msg_text, msg_len) == NERR_Success);

    BYTE msg_rx[512];
    CHECK(ReadFile(msg_slot, msg_rx, sizeof(msg_rx), &rx_len, NULL));
    const WCHAR *rx_from = (const WCHAR *)msg_rx;
    CHECK(wcscmp(rx_from, msg_from) == 0);
    const WCHAR *rx_to = rx_from + wcslen(rx_from) + 1;
    CHECK(wcscmp(rx_to, msg_alias) == 0);
    const BYTE *rx_body = (const BYTE *)(rx_to + wcslen(rx_to) + 1);
    CHECK((DWORD)(rx_body - msg_rx) + msg_len == rx_len);
    CHECK(memcmp(rx_body, msg_text, msg_len) == 0);
    CloseHandle(msg_slot);

    /* A registered alias alone cannot receive a message. */
    CHECK(pMsgSend(NULL, msg_alias, NULL, (LPBYTE)msg_text, msg_len) == ERROR_FILE_NOT_FOUND);
    CHECK(pMsgDel(NULL, msg_alias) == NERR_Success);
    CHECK(pMsgSend(NULL, msg_alias, msg_from, (LPBYTE)msg_text, msg_len) == NERR_NameNotFound);

    /* ------------------------------------------------------------------
     * 5. NetServiceInstall / NetServiceControl (bridged to guest SCM)
     * ------------------------------------------------------------------ */
    CHECK(pSvcInst(remote, L"ZeroNetLogSvc", 0, NULL, &buf) == NERR_InvalidComputer);
    CHECK(pSvcInst(NULL, L"NoSuchSvc999", 0, NULL, &buf) == NERR_BadServiceName);
    CHECK(pSvcCtrl(remote, L"ZeroNetLogSvc", SERVICE_CTRL_INTERROGATE, 0, &buf) == NERR_InvalidComputer);
    CHECK(pSvcCtrl(NULL, L"ZeroNetLogSvc", 99, 0, &buf) == NERR_ServiceCtlNotValid);
    CHECK(pSvcCtrl(NULL, L"NoSuchSvc999", SERVICE_CTRL_INTERROGATE, 0, &buf) == NERR_ServiceNotInstalled);

    SC_HANDLE scm = pOpenSCM(NULL, NULL, SC_MANAGER_ALL_ACCESS);
    CHECK(scm);
    SC_HANDLE hsvc = pCreateSvc(
        scm, L"ZeroNetLogSvc", L"Zero Net Log Display", SERVICE_ALL_ACCESS,
        SERVICE_WIN32_SHARE_PROCESS, SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL,
        L"C:\\Local\\zeronet.exe", NULL, NULL, NULL, NULL, NULL);
    CHECK(hsvc);

    g_svc_running_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    g_svc_stop_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(g_svc_running_ev && g_svc_stop_ev);
    HANDLE disp_th = CreateThread(NULL, 0, disp_thread_proc, NULL, 0, NULL);
    CHECK(disp_th);

    LPCWSTR svc_args[2] = { L"alpha", L"beta" };
    DWORD inst_rc = ERROR_FILE_NOT_FOUND;
    for (int i = 0; i < 100; ++i) {
        inst_rc = pSvcInst(NULL, L"ZeroNetLogSvc", 2, svc_args, &buf);
        if (inst_rc == NERR_Success) break;
        Sleep(10);
    }
    CHECK(inst_rc == NERR_Success && buf);
    SERVICE_INFO_2 si2;
    memcpy(&si2, buf, sizeof(si2));
    CHECK(wcscmp(si2.svci2_name, L"ZeroNetLogSvc") == 0);
    CHECK(wcscmp(si2.svci2_display_name, L"Zero Net Log Display") == 0);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(WaitForSingleObject(g_svc_running_ev, 5000) == WAIT_OBJECT_0);
    CHECK(g_svc_args_ok == 1);
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    CHECK(sec);
    typedef BOOL (WINAPI *sc_bits_a)(SERVICE_STATUS_HANDLE, DWORD, BOOL, BOOL, LPCSTR);
    typedef BOOL (WINAPI *sc_bits_w)(SERVICE_STATUS_HANDLE, DWORD, BOOL, BOOL, LPCWSTR);
    GET(adv, sc_bits_a, advBits, I_ScSetServiceBitsA);
    GET(sec, sc_bits_a, secBitsA, I_ScSetServiceBitsA);
    GET(sec, sc_bits_w, secBitsW, I_ScSetServiceBitsW);
    CHECK(!secBitsW(g_svc_status_handle, SV_TYPE_SQLSERVER, TRUE, TRUE, L"x"));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(advBits(g_svc_status_handle, SV_TYPE_SQLSERVER, TRUE, TRUE, NULL));
    CHECK(pSrvGetInfo(NULL, 101, &buf) == NERR_Success && buf);
    CHECK(((SERVER_INFO_101 *)buf)->sv101_type & SV_TYPE_SQLSERVER);
    CHECK(!pNetApiBufferFree(buf));
    CHECK(secBitsA(g_svc_status_handle, SV_TYPE_SQLSERVER, FALSE, FALSE, NULL));
    CHECK(pSrvGetInfo(NULL, 101, &buf) == NERR_Success && buf);
    CHECK(!(((SERVER_INFO_101 *)buf)->sv101_type & SV_TYPE_SQLSERVER));
    CHECK(!pNetApiBufferFree(buf));
    CHECK(secBitsW(g_svc_status_handle, SV_TYPE_SQLSERVER, TRUE, FALSE, NULL));
    CHECK(pSvcInst(NULL, L"ZeroNetLogSvc", 0, NULL, &buf) == NERR_ServiceInstalled);

    CHECK(pSvcCtrl(NULL, L"ZeroNetLogSvc", SERVICE_CTRL_INTERROGATE, 0, &buf) == NERR_Success && buf);
    memcpy(&si2, buf, sizeof(si2));
    CHECK((si2.svci2_status & (SERVICE_INSTALL_STATE | SERVICE_PAUSE_STATE)) == (SERVICE_INSTALLED | LM20_SERVICE_ACTIVE));
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pSvcCtrl(NULL, L"ZeroNetLogSvc", SERVICE_CTRL_PAUSE, 0, &buf) == NERR_Success && buf);
    memcpy(&si2, buf, sizeof(si2));
    CHECK((si2.svci2_status & (SERVICE_INSTALL_STATE | SERVICE_PAUSE_STATE)) == (SERVICE_INSTALLED | LM20_SERVICE_PAUSED));
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pSvcCtrl(NULL, L"ZeroNetLogSvc", SERVICE_CTRL_CONTINUE, 0, &buf) == NERR_Success && buf);
    memcpy(&si2, buf, sizeof(si2));
    CHECK((si2.svci2_status & (SERVICE_INSTALL_STATE | SERVICE_PAUSE_STATE)) == (SERVICE_INSTALLED | LM20_SERVICE_ACTIVE));
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    CHECK(pSvcCtrl(NULL, L"ZeroNetLogSvc", SERVICE_CTRL_UNINSTALL, 0, &buf) == NERR_Success && buf);
    memcpy(&si2, buf, sizeof(si2));
    CHECK((si2.svci2_status & SERVICE_INSTALL_STATE) == SERVICE_UNINSTALLED);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);
    CHECK(g_svc_last_ctrl == SERVICE_CONTROL_STOP);
    CHECK(pSrvGetInfo(NULL, 101, &buf) == NERR_Success && buf);
    CHECK(!(((SERVER_INFO_101 *)buf)->sv101_type & SV_TYPE_SQLSERVER));
    CHECK(!pNetApiBufferFree(buf));

    CHECK(WaitForSingleObject(disp_th, 5000) == WAIT_OBJECT_0);
    CloseHandle(disp_th);
    CloseHandle(g_svc_running_ev);
    CloseHandle(g_svc_stop_ev);
    CHECK(pSvcCtrl(NULL, L"ZeroNetLogSvc", SERVICE_CTRL_INTERROGATE, 0, &buf) == NERR_ServiceNotInstalled);
    CHECK(pDeleteSvc(hsvc));
    CHECK(pCloseSvc(hsvc));
    CHECK(pCloseSvc(scm));

    /* ------------------------------------------------------------------
     * 6. I_NetServerSetServiceBits / I_NetServerSetServiceBitsEx
     *    (netapi32.dll & srvcli.dll)
     * ------------------------------------------------------------------ */
    WCHAR missing_xport[] = L"\\Device\\NetBT_Tcpip_{MISSING-BITS}";
    WCHAR missing_emu[] = L"NOEMU77";
    CHECK(pNetSetBits(remote, NULL, SV_TYPE_SQLSERVER, 1) == NERR_InvalidComputer);
    CHECK(pSrvSetBits(remote, NULL, SV_TYPE_SQLSERVER, 1) == NERR_InvalidComputer);
    CHECK(pNetSetBits(NULL, NULL, SV_TYPE_LOCAL_LIST_ONLY, 1) == ERROR_INVALID_DATA);
    CHECK(pSrvSetBitsEx(NULL, NULL, NULL, SV_TYPE_DOMAIN_ENUM, SV_TYPE_DOMAIN_ENUM, 1) == ERROR_INVALID_DATA);
    CHECK(pNetSetBits(NULL, missing_xport, SV_TYPE_SQLSERVER, 1) == NERR_NetNameNotFound);
    CHECK(pSrvSetBitsEx(NULL, missing_emu, NULL, SV_TYPE_SQLSERVER, SV_TYPE_SQLSERVER, 1) == NERR_NetNameNotFound);

    /* Primary bits via netapi32 & srvcli + NetServerGetInfo visibility */
    CHECK(pNetSetBits(NULL, NULL, SV_TYPE_SQLSERVER | SV_TYPE_TIME_SOURCE, 1) == NERR_Success);
    CHECK(pSrvGetInfo(NULL, 101, &buf) == NERR_Success && buf);
    SERVER_INFO_101 si101;
    memcpy(&si101, buf, sizeof(si101));
    CHECK((si101.sv101_type & (SV_TYPE_SQLSERVER | SV_TYPE_TIME_SOURCE)) == (SV_TYPE_SQLSERVER | SV_TYPE_TIME_SOURCE));
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Masked update via srvcli!I_NetServerSetServiceBitsEx */
    CHECK(pSrvSetBitsEx(NULL, NULL, NULL, SV_TYPE_SQLSERVER | SV_TYPE_PRINTQ_SERVER, SV_TYPE_PRINTQ_SERVER, 0) == NERR_Success);
    CHECK(pSrvGetInfo(NULL, 101, &buf) == NERR_Success && buf);
    memcpy(&si101, buf, sizeof(si101));
    CHECK((si101.sv101_type & SV_TYPE_SQLSERVER) == 0);
    CHECK((si101.sv101_type & (SV_TYPE_TIME_SOURCE | SV_TYPE_PRINTQ_SERVER)) == (SV_TYPE_TIME_SOURCE | SV_TYPE_PRINTQ_SERVER));
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Scoped transport + emulated computer name via NetServerTransportAdd + NetServerComputerNameAdd */
    WCHAR xport_name[] = L"\\Device\\NetBT_Tcpip_{ZERO-BITS-1}";
    WCHAR net_addr[] = L"020000000801";
    WCHAR emu_host[] = L"ZEROBITS1";
    BYTE nb_addr[16];
    memcpy(nb_addr, "PRIMARY01       ", 16);
    SERVER_TRANSPORT_INFO_0 ti0;
    ti0.svti0_numberofvcs = 0;
    ti0.svti0_transportname = xport_name;
    ti0.svti0_transportaddress = nb_addr;
    ti0.svti0_transportaddresslength = sizeof(nb_addr);
    ti0.svti0_networkaddress = net_addr;
    CHECK(pSrvXportAdd(NULL, 0, (LPBYTE)&ti0) == NERR_Success);
    CHECK(pSrvCNameAdd(NULL, NULL, emu_host) == NERR_Success);

    CHECK(pSrvSetBits(NULL, xport_name, SV_TYPE_DIALIN_SERVER, 1) == NERR_Success);
    CHECK(pNetSetBitsEx(NULL, emu_host, xport_name, SV_TYPE_TERMINALSERVER, SV_TYPE_TERMINALSERVER, 1) == NERR_Success);
    CHECK(pSrvGetInfo(NULL, 101, &buf) == NERR_Success && buf);
    memcpy(&si101, buf, sizeof(si101));
    CHECK((si101.sv101_type & SV_TYPE_DIALIN_SERVER) == SV_TYPE_DIALIN_SERVER);
    CHECK(pNetApiBufferFree(buf) == NERR_Success);

    /* Clean up service bits and test transport bindings */
    CHECK(pSrvSetBits(NULL, xport_name, 0, 1) == NERR_Success);
    CHECK(pNetSetBitsEx(NULL, emu_host, xport_name, SV_TYPE_TERMINALSERVER, 0, 1) == NERR_Success);
    CHECK(pNetSetBits(NULL, NULL, 0, 1) == NERR_Success);
    CHECK(pSrvCNameDel(NULL, emu_host) == NERR_Success);
    CHECK(pSrvXportDel(NULL, 0, (LPBYTE)&ti0) == NERR_Success);

    printf("PASS zero_netlog\n");
    return 0;
}
