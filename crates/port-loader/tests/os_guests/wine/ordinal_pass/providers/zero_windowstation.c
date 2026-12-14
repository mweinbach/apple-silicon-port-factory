// Win64 guest verification for newly implemented winsta.dll (19) and wtsapi32.dll (2) providers:
// - ServerLicensingOpenA/W, ServerLicensingClose, ServerLicensingGetAvailablePolicyIds,
//   ServerLicensingGetPolicy, ServerLicensingSetPolicy, ServerLicensingDeactivateCurrentPolicy,
//   ServerLicensingGetPolicyInformationA/W, ServerLicensingFreePolicyInformation
// - WinStationRenameA/W, WinStationCheckLoopBack, WinStationQueryUpdateRequired
// - WinStationBroadcastSystemMessage, WinStationSendWindowMessage (live guest window callback)
// - WinStationShadow, WinStationShadowStop, _WinStationShadowTarget (with WINSTATIONSHADOW query)
// - WTSSetSessionInformationA/W (cross-checked via WTSQuerySessionInformationA/W)
#undef _WIN32_WINNT
#include "check.h"
#include <wtsapi32.h>
#include <stddef.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress(lib, #name); CHECK(p##name)

#ifndef LOGONID_CURRENT
#define LOGONID_CURRENT ((ULONG)-1)
#endif
#ifndef WINSTATION_SHADOW_INFO
#define WINSTATION_SHADOW_INFO 26u
#endif
#ifndef STATE_NO_SHADOW
#define STATE_NO_SHADOW 0u
#define STATE_SHADOWING 1u
#define STATE_SHADOWED  2u
#endif
#ifndef KBDSHIFT
#define KBDSHIFT 0x1u
#define KBDCTRL  0x2u
#define KBDALT   0x4u
#endif
#ifndef ERROR_CTX_WINSTATION_NOT_FOUND
#define ERROR_CTX_WINSTATION_NOT_FOUND 7022u
#endif
#ifndef ERROR_CTX_SHADOW_INVALID
#define ERROR_CTX_SHADOW_INVALID 7050u
#endif
#ifndef ERROR_CTX_SHADOW_NOT_RUNNING
#define ERROR_CTX_SHADOW_NOT_RUNNING 7057u
#endif
#ifndef RPC_S_SERVER_UNAVAILABLE
#define RPC_S_SERVER_UNAVAILABLE 1722u
#endif
#ifndef ERROR_INVALID_USER_BUFFER
#define ERROR_INVALID_USER_BUFFER 1784u
#endif
#ifndef BSM_APPLICATIONS
#define BSM_APPLICATIONS 0x00000008u
#endif
#ifndef BSF_QUERY
#define BSF_QUERY 0x00000001u
#endif
#ifndef BROADCAST_QUERY_DENY
#define BROADCAST_QUERY_DENY 0x424D5144u
#endif

typedef struct {
    ULONG Version;
    LPSTR Name;
    LPSTR Value;
} LCPOLICYINFOGENERICA_W64;

typedef struct {
    ULONG Version;
    LPWSTR Name;
    LPWSTR Value;
} LCPOLICYINFOGENERICW_W64;

typedef struct {
    ULONG ShadowState;
    ULONG ShadowClass;
    ULONG SessionId;
    ULONG ProtocolType;
} WINSTATIONSHADOW_W64;

_Static_assert(sizeof(LCPOLICYINFOGENERICA_W64) == 24, "LCPOLICYINFOGENERICA size");
_Static_assert(offsetof(LCPOLICYINFOGENERICA_W64, Name) == 8, "LCPOLICYINFOGENERICA Name offset");
_Static_assert(offsetof(LCPOLICYINFOGENERICA_W64, Value) == 16, "LCPOLICYINFOGENERICA Value offset");
_Static_assert(sizeof(LCPOLICYINFOGENERICW_W64) == 24, "LCPOLICYINFOGENERICW size");
_Static_assert(offsetof(LCPOLICYINFOGENERICW_W64, Name) == 8, "LCPOLICYINFOGENERICW Name offset");
_Static_assert(offsetof(LCPOLICYINFOGENERICW_W64, Value) == 16, "LCPOLICYINFOGENERICW Value offset");
_Static_assert(sizeof(WINSTATIONSHADOW_W64) == 16, "WINSTATIONSHADOW size");
_Static_assert(sizeof(WTS_CLIENT_DISPLAY) == 12, "WTS_CLIENT_DISPLAY size");
_Static_assert(sizeof(WTSCONFIGINFOW) == 1668, "WTSCONFIGINFOW size");
_Static_assert(sizeof(WTSCONFIGINFOA) == 848, "WTSCONFIGINFOA size");

// winsta.dll licensing function types (phnt/include/winsta.h)
typedef HANDLE (WINAPI *fn_ServerLicensingOpenA)(LPCSTR);
typedef HANDLE (WINAPI *fn_ServerLicensingOpenW)(LPCWSTR);
typedef VOID   (WINAPI *fn_ServerLicensingClose)(HANDLE);
typedef BOOL   (WINAPI *fn_ServerLicensingGetAvailablePolicyIds)(HANDLE, PULONG *, PULONG);
typedef BOOL   (WINAPI *fn_ServerLicensingGetPolicy)(HANDLE, PULONG);
typedef ULONG  (WINAPI *fn_ServerLicensingSetPolicy)(HANDLE, ULONG, PULONG);
typedef BOOL   (WINAPI *fn_ServerLicensingDeactivateCurrentPolicy)(HANDLE);
typedef BOOL   (WINAPI *fn_ServerLicensingGetPolicyInformationA)(HANDLE, ULONG, PULONG, LCPOLICYINFOGENERICA_W64 **);
typedef BOOL   (WINAPI *fn_ServerLicensingGetPolicyInformationW)(HANDLE, ULONG, PULONG, LCPOLICYINFOGENERICW_W64 **);
typedef VOID   (WINAPI *fn_ServerLicensingFreePolicyInformation)(LCPOLICYINFOGENERICW_W64 **);

// winsta.dll session/messaging/shadow function types (phnt/include/winsta.h)
typedef HANDLE (WINAPI *fn_WinStationOpenServerA)(LPSTR);
typedef BOOL   (WINAPI *fn_WinStationCloseServer)(HANDLE);
typedef BOOL   (WINAPI *fn_WinStationNameFromLogonIdW)(HANDLE, ULONG, LPWSTR);
typedef BOOL   (WINAPI *fn_WinStationNameFromLogonIdA)(HANDLE, ULONG, LPSTR);
typedef BOOL   (WINAPI *fn_LogonIdFromWinStationNameW)(HANDLE, LPCWSTR, PULONG);
typedef BOOL   (WINAPI *fn_LogonIdFromWinStationNameA)(HANDLE, LPCSTR, PULONG);
typedef BOOL   (WINAPI *fn_WinStationQueryInformationW)(HANDLE, ULONG, ULONG, PVOID, ULONG, PULONG);
typedef BOOL   (WINAPI *fn_WinStationRenameA)(HANDLE, ULONG, LPCSTR);
typedef BOOL   (WINAPI *fn_WinStationRenameW)(HANDLE, ULONG, LPCWSTR);
typedef BOOL   (WINAPI *fn_WinStationCheckLoopBack)(HANDLE, ULONG, ULONG, PBOOLEAN);
typedef BOOL   (WINAPI *fn_WinStationQueryUpdateRequired)(HANDLE, PBOOLEAN);
typedef BOOL   (WINAPI *fn_WinStationBroadcastSystemMessage)(
    HANDLE, ULONG, ULONG, ULONG, ULONG, PULONG, ULONG, WPARAM, LPARAM, PLONG);
typedef BOOL   (WINAPI *fn_WinStationSendWindowMessage)(
    HANDLE, ULONG, ULONG, ULONG_PTR, ULONG, WPARAM, LPARAM, PULONG);
typedef BOOL   (WINAPI *fn_WinStationShadow)(HANDLE, LPCWSTR, ULONG, UCHAR, USHORT);
typedef BOOL   (WINAPI *fn_WinStationShadowStop)(HANDLE, ULONG, BOOLEAN);
typedef LONG   (WINAPI *fn_WinStationShadowTarget)(
    HANDLE, ULONG, const BYTE *, const BYTE *, const BYTE *, ULONG, const BYTE *, ULONG, LPCWSTR, ULONG);

// wtsapi32.dll function types (wtsapi32.h / mingw-w64 wtsapi32.def @20)
typedef HANDLE (WINAPI *fn_WTSOpenServerA)(LPSTR);
typedef VOID   (WINAPI *fn_WTSCloseServer)(HANDLE);
typedef VOID   (WINAPI *fn_WTSFreeMemory)(PVOID);
typedef BOOL   (WINAPI *fn_WTSQuerySessionInformationW)(HANDLE, DWORD, WTS_INFO_CLASS, LPWSTR *, DWORD *);
typedef BOOL   (WINAPI *fn_WTSQuerySessionInformationA)(HANDLE, DWORD, WTS_INFO_CLASS, LPSTR *, DWORD *);
typedef BOOL   (WINAPI *fn_WTSSetSessionInformationW)(HANDLE, DWORD, WTS_INFO_CLASS, LPWSTR, DWORD);
typedef BOOL   (WINAPI *fn_WTSSetSessionInformationA)(HANDLE, DWORD, WTS_INFO_CLASS, LPSTR, DWORD);

static volatile LONG g_setting_hits = 0;
static volatile LONG g_user_hits = 0;
static int g_saw_expected_str = 0;

static LRESULT CALLBACK station_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SETTINGCHANGE) {
        InterlockedIncrement(&g_setting_hits);
        if (lp != 0 && wcscmp((LPCWSTR)(uintptr_t)lp, L"ZeroWinStation") == 0) {
            g_saw_expected_str = 1;
        }
        if (wp == 0xDEADu) {
            return (LRESULT)BROADCAST_QUERY_DENY;
        }
        return 0x1357;
    }
    if (msg == WM_USER + 7) {
        InterlockedIncrement(&g_user_hits);
        return 0x2468;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE ws = LoadLibraryW(L"winsta.dll");
    HMODULE wts = LoadLibraryW(L"wtsapi32.dll");
    CHECK(ws && wts);

    // Resolve all 19 new winsta.dll providers + companions
    GET(ws, fn_ServerLicensingOpenA, ServerLicensingOpenA);
    GET(ws, fn_ServerLicensingOpenW, ServerLicensingOpenW);
    GET(ws, fn_ServerLicensingClose, ServerLicensingClose);
    GET(ws, fn_ServerLicensingGetAvailablePolicyIds, ServerLicensingGetAvailablePolicyIds);
    GET(ws, fn_ServerLicensingGetPolicy, ServerLicensingGetPolicy);
    GET(ws, fn_ServerLicensingSetPolicy, ServerLicensingSetPolicy);
    GET(ws, fn_ServerLicensingDeactivateCurrentPolicy, ServerLicensingDeactivateCurrentPolicy);
    GET(ws, fn_ServerLicensingGetPolicyInformationA, ServerLicensingGetPolicyInformationA);
    GET(ws, fn_ServerLicensingGetPolicyInformationW, ServerLicensingGetPolicyInformationW);
    GET(ws, fn_ServerLicensingFreePolicyInformation, ServerLicensingFreePolicyInformation);

    GET(ws, fn_WinStationRenameA, WinStationRenameA);
    GET(ws, fn_WinStationRenameW, WinStationRenameW);
    GET(ws, fn_WinStationCheckLoopBack, WinStationCheckLoopBack);
    GET(ws, fn_WinStationQueryUpdateRequired, WinStationQueryUpdateRequired);
    GET(ws, fn_WinStationBroadcastSystemMessage, WinStationBroadcastSystemMessage);
    GET(ws, fn_WinStationSendWindowMessage, WinStationSendWindowMessage);
    GET(ws, fn_WinStationShadow, WinStationShadow);
    GET(ws, fn_WinStationShadowStop, WinStationShadowStop);
    GET(ws, fn_WinStationShadowTarget, _WinStationShadowTarget);

    GET(ws, fn_WinStationOpenServerA, WinStationOpenServerA);
    GET(ws, fn_WinStationCloseServer, WinStationCloseServer);
    GET(ws, fn_WinStationNameFromLogonIdW, WinStationNameFromLogonIdW);
    GET(ws, fn_WinStationNameFromLogonIdA, WinStationNameFromLogonIdA);
    GET(ws, fn_LogonIdFromWinStationNameW, LogonIdFromWinStationNameW);
    GET(ws, fn_LogonIdFromWinStationNameA, LogonIdFromWinStationNameA);
    GET(ws, fn_WinStationQueryInformationW, WinStationQueryInformationW);

    // Resolve both new wtsapi32.dll providers + companions
    GET(wts, fn_WTSSetSessionInformationA, WTSSetSessionInformationA);
    GET(wts, fn_WTSSetSessionInformationW, WTSSetSessionInformationW);
    GET(wts, fn_WTSOpenServerA, WTSOpenServerA);
    GET(wts, fn_WTSCloseServer, WTSCloseServer);
    GET(wts, fn_WTSFreeMemory, WTSFreeMemory);
    GET(wts, fn_WTSQuerySessionInformationW, WTSQuerySessionInformationW);
    GET(wts, fn_WTSQuerySessionInformationA, WTSQuerySessionInformationA);

    DWORD cur_sid = 0;
    CHECK(ProcessIdToSessionId(GetCurrentProcessId(), &cur_sid));

    HANDLE h_ws_remote = pWinStationOpenServerA((LPSTR)"remote-ws.invalid");
    CHECK(h_ws_remote != NULL);

    // -----------------------------------------------------------------------
    // 1. ServerLicensing* (10 providers)
    // -----------------------------------------------------------------------
    CHECK(pServerLicensingOpenA("remote-lic.invalid") == NULL);
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(pServerLicensingOpenW(L"remote-lic.invalid") == NULL);
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(pServerLicensingOpenW((LPCWSTR)(uintptr_t)1) == NULL);
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);

    HANDLE h_lic_a = pServerLicensingOpenA("localhost");
    HANDLE h_lic_w = pServerLicensingOpenW(NULL);
    CHECK(h_lic_a != NULL && h_lic_w != NULL && h_lic_a != h_lic_w);

    CHECK(!pServerLicensingGetAvailablePolicyIds(h_lic_w, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE odd_ids_ptr[16], odd_ids_cnt[8];
    memset(odd_ids_ptr, 0x5A, sizeof(odd_ids_ptr));
    memset(odd_ids_cnt, 0x5A, sizeof(odd_ids_cnt));
    CHECK(pServerLicensingGetAvailablePolicyIds(
        h_lic_w, (PULONG *)(odd_ids_ptr + 1), (PULONG)(odd_ids_cnt + 1)));
    PULONG ids_buf = NULL;
    ULONG ids_cnt = 0;
    memcpy(&ids_buf, odd_ids_ptr + 1, sizeof(ids_buf));
    memcpy(&ids_cnt, odd_ids_cnt + 1, sizeof(ids_cnt));
    CHECK(ids_buf != NULL && ids_cnt == 3u);
    int saw_dev = 0, saw_user = 0, saw_nc = 0;
    for (ULONG i = 0; i < ids_cnt; ++i) {
        if (ids_buf[i] == 2u) saw_dev = 1;
        if (ids_buf[i] == 4u) saw_user = 1;
        if (ids_buf[i] == 5u) saw_nc = 1;
    }
    CHECK(saw_dev && saw_user && saw_nc);
    CHECK(LocalFree(ids_buf) == NULL);

    CHECK(pServerLicensingSetPolicy(h_lic_w, 4u, NULL) == ERROR_INVALID_PARAMETER);
    BYTE odd_pol_status[8];
    memset(odd_pol_status, 0xCC, sizeof(odd_pol_status));
    CHECK(pServerLicensingSetPolicy(h_lic_w, 4u, (PULONG)(odd_pol_status + 1)) == ERROR_SUCCESS);
    ULONG pol_status = 99u;
    memcpy(&pol_status, odd_pol_status + 1, sizeof(pol_status));
    CHECK(pol_status == ERROR_SUCCESS);

    // Unknown policy ID reports ERROR_INVALID_PARAMETER in PolicyValue without changing active policy.
    CHECK(pServerLicensingSetPolicy(h_lic_w, 9999u, (PULONG)(odd_pol_status + 1)) == ERROR_SUCCESS);
    memcpy(&pol_status, odd_pol_status + 1, sizeof(pol_status));
    CHECK(pol_status == ERROR_INVALID_PARAMETER);

    BYTE odd_cur_pol[8];
    memset(odd_cur_pol, 0x77, sizeof(odd_cur_pol));
    CHECK(pServerLicensingGetPolicy(h_lic_a, (PULONG)(odd_cur_pol + 1)));
    ULONG cur_pol = 0;
    memcpy(&cur_pol, odd_cur_pol + 1, sizeof(cur_pol));
    CHECK(cur_pol == 4u);

    ULONG ver_w = 5u;
    LCPOLICYINFOGENERICW_W64 *info_w = NULL;
    CHECK(!pServerLicensingGetPolicyInformationW(h_lic_w, 4242u, &ver_w, &info_w));
    CHECK(GetLastError() == ERROR_NOT_FOUND && info_w == NULL);

    ver_w = 5u;
    CHECK(pServerLicensingGetPolicyInformationW(h_lic_w, 4u, &ver_w, &info_w));
    CHECK(ver_w == 1u && info_w != NULL);
    CHECK(info_w->Version == 1u && info_w->Name != NULL && info_w->Value != NULL);
    CHECK(wcscmp(info_w->Name, L"Per User") == 0);
    LCPOLICYINFOGENERICW_W64 *saved_w = info_w;
    pServerLicensingFreePolicyInformation(&info_w);
    CHECK(info_w == saved_w); // caller slot intentionally NOT cleared

    ULONG ver_a = 0u;
    LCPOLICYINFOGENERICA_W64 *info_a = NULL;
    CHECK(pServerLicensingGetPolicyInformationA(h_lic_a, 2u, &ver_a, &info_a));
    CHECK(ver_a == 1u && info_a != NULL);
    CHECK(info_a->Version == 1u && info_a->Name != NULL && info_a->Value != NULL);
    CHECK(strcmp(info_a->Name, "Per Device") == 0);
    pServerLicensingFreePolicyInformation((LCPOLICYINFOGENERICW_W64 **)&info_a);
    pServerLicensingFreePolicyInformation(NULL);

    CHECK(pServerLicensingDeactivateCurrentPolicy(h_lic_w));
    CHECK(pServerLicensingGetPolicy(h_lic_w, (PULONG)(odd_cur_pol + 1)));
    memcpy(&cur_pol, odd_cur_pol + 1, sizeof(cur_pol));
    CHECK(cur_pol == 0u);
    CHECK(!pServerLicensingDeactivateCurrentPolicy(h_lic_w));
    CHECK(GetLastError() == ERROR_NOT_FOUND);
    CHECK(pServerLicensingSetPolicy(h_lic_w, 5u, (PULONG)(odd_pol_status + 1)) == ERROR_SUCCESS);

    pServerLicensingClose(h_lic_a);
    pServerLicensingClose(h_lic_w);
    CHECK(!pServerLicensingGetPolicy(h_lic_w, &cur_pol));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    pServerLicensingClose(NULL);

    // -----------------------------------------------------------------------
    // 2. WinStationRenameA/W, WinStationCheckLoopBack, WinStationQueryUpdateRequired
    // -----------------------------------------------------------------------
    CHECK(!pWinStationRenameW(NULL, LOGONID_CURRENT, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pWinStationRenameW(NULL, LOGONID_CURRENT, L""));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pWinStationRenameW(h_ws_remote, LOGONID_CURRENT, L"X"));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    if (cur_sid != 0u) {
        CHECK(!pWinStationRenameW(NULL, LOGONID_CURRENT, L"Services"));
        CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    }

    CHECK(pWinStationRenameW(NULL, LOGONID_CURRENT, L"GuestConsoleW"));
    WCHAR ws_name_w[64];
    memset(ws_name_w, 0, sizeof(ws_name_w));
    CHECK(pWinStationNameFromLogonIdW(NULL, LOGONID_CURRENT, ws_name_w));
    CHECK(wcscmp(ws_name_w, L"GuestConsoleW") == 0);
    ULONG resolved_lid = 999u;
    CHECK(pLogonIdFromWinStationNameW(NULL, L"GuestConsoleW", &resolved_lid));
    CHECK(resolved_lid == cur_sid);

    // Cross-check live rename through wtsapi32.dll!WTSQuerySessionInformationW
    LPWSTR wts_str_w = NULL;
    DWORD wts_bytes = 0;
    CHECK(pWTSQuerySessionInformationW(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSWinStationName, &wts_str_w, &wts_bytes));
    CHECK(wts_str_w != NULL && wcscmp(wts_str_w, L"GuestConsoleW") == 0);
    pWTSFreeMemory(wts_str_w);

    CHECK(!pWinStationRenameA(NULL, 9999u, "BadSess"));
    CHECK(GetLastError() == ERROR_CTX_WINSTATION_NOT_FOUND);
    CHECK(pWinStationRenameA(NULL, LOGONID_CURRENT, "GuestConsoleA"));
    CHAR ws_name_a[64];
    memset(ws_name_a, 0, sizeof(ws_name_a));
    CHECK(pWinStationNameFromLogonIdA(NULL, LOGONID_CURRENT, ws_name_a));
    CHECK(strcmp(ws_name_a, "GuestConsoleA") == 0);
    resolved_lid = 999u;
    CHECK(pLogonIdFromWinStationNameA(NULL, "GuestConsoleA", &resolved_lid));
    CHECK(resolved_lid == cur_sid);
    CHECK(pWinStationRenameA(NULL, LOGONID_CURRENT, "Console"));

    // WinStationCheckLoopBack (unaligned PBOOLEAN)
    CHECK(!pWinStationCheckLoopBack(NULL, LOGONID_CURRENT, cur_sid, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    BYTE lb_raw[4] = { 0xAA, 0xAA, 0xAA, 0xAA };
    CHECK(!pWinStationCheckLoopBack(NULL, 9999u, cur_sid, (PBOOLEAN)(lb_raw + 1)));
    CHECK(GetLastError() == ERROR_CTX_WINSTATION_NOT_FOUND);
    CHECK(pWinStationCheckLoopBack(NULL, LOGONID_CURRENT, cur_sid, (PBOOLEAN)(lb_raw + 1)));
    CHECK(lb_raw[1] == 1 && lb_raw[0] == 0xAA && lb_raw[2] == 0xAA);
    if (cur_sid != 0u) {
        CHECK(pWinStationCheckLoopBack(NULL, cur_sid, 0u, (PBOOLEAN)(lb_raw + 1)));
        CHECK(lb_raw[1] == 0);
    }

    // WinStationQueryUpdateRequired (unaligned PBOOLEAN)
    CHECK(!pWinStationQueryUpdateRequired(NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    BYTE upd_raw[4] = { 0xBB, 0xBB, 0xBB, 0xBB };
    CHECK(!pWinStationQueryUpdateRequired(h_ws_remote, (PBOOLEAN)(upd_raw + 1)));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(pWinStationQueryUpdateRequired(NULL, (PBOOLEAN)(upd_raw + 1)));
    CHECK(upd_raw[1] == 0 && upd_raw[0] == 0xBB && upd_raw[2] == 0xBB);

    // -----------------------------------------------------------------------
    // 3. WinStationSendWindowMessage & WinStationBroadcastSystemMessage
    // -----------------------------------------------------------------------
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = station_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroWinStationTestCls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"ZeroWinStation", WS_OVERLAPPEDWINDOW,
        0, 0, 120, 80, NULL, NULL, wc.hInstance, NULL);
    CHECK(hwnd != NULL);
    ULONG hwnd32 = (ULONG)(uintptr_t)hwnd;

    // Negative SendWindowMessage checks
    CHECK(!pWinStationSendWindowMessage(NULL, LOGONID_CURRENT, hwnd32, 0, WM_SETTINGCHANGE, 0, 0, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    BYTE res_raw[8];
    memset(res_raw, 0x33, sizeof(res_raw));
    CHECK(!pWinStationSendWindowMessage(NULL, LOGONID_CURRENT, 0u, 0, WM_SETTINGCHANGE, 0, 0, (PULONG)(res_raw + 1)));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pWinStationSendWindowMessage(NULL, 9999u, hwnd32, 0, WM_SETTINGCHANGE, 0, 0, (PULONG)(res_raw + 1)));
    CHECK(GetLastError() == ERROR_CTX_WINSTATION_NOT_FOUND);
    // Disallowed message with non-NULL lParam must fail with ERROR_INVALID_PARAMETER
    CHECK(!pWinStationSendWindowMessage(NULL, LOGONID_CURRENT, hwnd32, 0, WM_USER + 7, 0, (LPARAM)1, (PULONG)(res_raw + 1)));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Positive SendWindowMessage: WM_SETTINGCHANGE with UTF-16 string payload
    CHECK(pWinStationSendWindowMessage(
        NULL, LOGONID_CURRENT, hwnd32, 0, WM_SETTINGCHANGE, 0, (LPARAM)L"ZeroWinStation", (PULONG)(res_raw + 1)));
    ULONG msg_res = 0;
    memcpy(&msg_res, res_raw + 1, sizeof(msg_res));
    CHECK(msg_res == 0x1357u && g_saw_expected_str == 1 && g_setting_hits == 1);

    // Positive SendWindowMessage: WM_USER + 7 with lParam == 0
    CHECK(pWinStationSendWindowMessage(
        NULL, LOGONID_CURRENT, hwnd32, 0, WM_USER + 7, 0, 0, (PULONG)(res_raw + 1)));
    memcpy(&msg_res, res_raw + 1, sizeof(msg_res));
    CHECK(msg_res == 0x2468u && g_user_hits == 1);

    // Negative BroadcastSystemMessage checks
    BYTE recip_raw[8], resp_raw[8];
    memset(recip_raw, 0x44, sizeof(recip_raw));
    memset(resp_raw, 0x44, sizeof(resp_raw));
    ULONG recip_val = BSM_APPLICATIONS;
    memcpy(recip_raw + 1, &recip_val, sizeof(recip_val));
    CHECK(!pWinStationBroadcastSystemMessage(
        h_ws_remote, 0, LOGONID_CURRENT, 500, BSF_QUERY, (PULONG)(recip_raw + 1),
        WM_SETTINGCHANGE, 0, 0, (PLONG)(resp_raw + 1)));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(!pWinStationBroadcastSystemMessage(
        NULL, 0, 9999u, 500, BSF_QUERY, (PULONG)(recip_raw + 1),
        WM_SETTINGCHANGE, 0, 0, (PLONG)(resp_raw + 1)));
    CHECK(GetLastError() == ERROR_CTX_WINSTATION_NOT_FOUND);

    // Positive BroadcastSystemMessage to current console session (accept + query-deny)
    CHECK(pWinStationBroadcastSystemMessage(
        NULL, 0, LOGONID_CURRENT, 500, BSF_QUERY, (PULONG)(recip_raw + 1),
        WM_SETTINGCHANGE, 0, (LPARAM)L"ZeroWinStation", (PLONG)(resp_raw + 1)));
    LONG bcast_resp = -1;
    memcpy(&bcast_resp, resp_raw + 1, sizeof(bcast_resp));
    CHECK(bcast_resp == 1 && g_setting_hits == 2);

    CHECK(pWinStationBroadcastSystemMessage(
        NULL, 1, 0, 500, BSF_QUERY, (PULONG)(recip_raw + 1),
        WM_SETTINGCHANGE, 0xDEADu, 0, (PLONG)(resp_raw + 1)));
    memcpy(&bcast_resp, resp_raw + 1, sizeof(bcast_resp));
    CHECK(bcast_resp == 0 && g_setting_hits == 3);

    // Non-interactive session 0 broadcast succeeds without invoking console WndProc
    if (cur_sid != 0u) {
        CHECK(pWinStationBroadcastSystemMessage(
            NULL, 0, 0, 500, BSF_QUERY, (PULONG)(recip_raw + 1),
            WM_SETTINGCHANGE, 0, 0, (PLONG)(resp_raw + 1)));
        memcpy(&bcast_resp, resp_raw + 1, sizeof(bcast_resp));
        CHECK(bcast_resp == 1 && g_setting_hits == 3);
    }

    CHECK(DestroyWindow(hwnd));

    // -----------------------------------------------------------------------
    // 4. WinStationShadow, WinStationShadowStop, _WinStationShadowTarget
    // -----------------------------------------------------------------------
    CHECK(!pWinStationShadow(h_ws_remote, NULL, 0u, VK_MULTIPLY, (USHORT)KBDCTRL));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(!pWinStationShadow(NULL, L"remote-shadow.invalid", 0u, VK_MULTIPLY, (USHORT)KBDCTRL));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(!pWinStationShadow(NULL, NULL, LOGONID_CURRENT, VK_MULTIPLY, (USHORT)KBDCTRL));
    CHECK(GetLastError() == ERROR_CTX_SHADOW_INVALID);
    CHECK(!pWinStationShadow(NULL, NULL, 0u, VK_MULTIPLY, 0x0080u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    if (cur_sid != 0u) {
        CHECK(pWinStationShadow(NULL, L"localhost", 0u, VK_MULTIPLY, (USHORT)KBDCTRL));
        CHECK(!pWinStationShadow(NULL, NULL, 0u, VK_MULTIPLY, (USHORT)KBDCTRL));
        CHECK(GetLastError() == ERROR_CTX_SHADOW_INVALID);

        WINSTATIONSHADOW_W64 sh_con, sh_svc;
        ULONG sh_len = 0;
        memset(&sh_con, 0, sizeof(sh_con));
        memset(&sh_svc, 0, sizeof(sh_svc));
        CHECK(pWinStationQueryInformationW(
            NULL, LOGONID_CURRENT, WINSTATION_SHADOW_INFO, &sh_con, sizeof(sh_con), &sh_len));
        CHECK(sh_len == sizeof(sh_con) && sh_con.ShadowState == STATE_SHADOWING && sh_con.SessionId == 0u);
        CHECK(pWinStationQueryInformationW(
            NULL, 0u, WINSTATION_SHADOW_INFO, &sh_svc, sizeof(sh_svc), &sh_len));
        CHECK(sh_len == sizeof(sh_svc) && sh_svc.ShadowState == STATE_SHADOWED && sh_svc.SessionId == cur_sid);

        CHECK(pWinStationShadowStop(NULL, LOGONID_CURRENT, 1));
        CHECK(!pWinStationShadowStop(NULL, LOGONID_CURRENT, 1));
        CHECK(GetLastError() == ERROR_CTX_SHADOW_NOT_RUNNING);

        CHECK(pWinStationQueryInformationW(
            NULL, LOGONID_CURRENT, WINSTATION_SHADOW_INFO, &sh_con, sizeof(sh_con), &sh_len));
        CHECK(sh_con.ShadowState == STATE_NO_SHADOW);
    }

    // _WinStationShadowTarget (0x28E8 config + 0x80 address)
    BYTE *shadow_cfg = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 0x28E8);
    CHECK(shadow_cfg != NULL);
    BYTE shadow_addr[0x80];
    memset(shadow_addr, 0, sizeof(shadow_addr));
    CHECK(p_WinStationShadowTarget(NULL, LOGONID_CURRENT, NULL, shadow_addr, NULL, 0, NULL, 0, NULL, 0)
          == (LONG)0xC000000Du);
    CHECK(p_WinStationShadowTarget(h_ws_remote, LOGONID_CURRENT, shadow_cfg, shadow_addr, NULL, 0, NULL, 0, NULL, 0)
          == (LONG)0xC0020017u);
    CHECK(p_WinStationShadowTarget(NULL, 9999u, shadow_cfg, shadow_addr, NULL, 0, NULL, 0, NULL, 0)
          == (LONG)0xC00A0016u);
    CHECK(p_WinStationShadowTarget(
        NULL, LOGONID_CURRENT, shadow_cfg, shadow_addr, NULL, 0, NULL, 0, L"GuestViewer", 12u) == 0);
    WINSTATIONSHADOW_W64 sh_tgt;
    ULONG sh_tgt_len = 0;
    CHECK(pWinStationQueryInformationW(
        NULL, LOGONID_CURRENT, WINSTATION_SHADOW_INFO, &sh_tgt, sizeof(sh_tgt), &sh_tgt_len));
    CHECK(sh_tgt.ShadowState == STATE_SHADOWED);
    CHECK(pWinStationShadowStop(NULL, LOGONID_CURRENT, 0));
    HeapFree(GetProcessHeap(), 0, shadow_cfg);

    CHECK(pWinStationCloseServer(h_ws_remote));

    // -----------------------------------------------------------------------
    // 5. wtsapi32.dll WTSSetSessionInformationW / WTSSetSessionInformationA
    // -----------------------------------------------------------------------
    HANDLE h_wts_remote = pWTSOpenServerA((LPSTR)"remote-wts.invalid");
    CHECK(h_wts_remote != NULL);

    WCHAR init_prog[] = L"C:\\Guest\\shell.exe";
    CHECK(!pWTSSetSessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSInitialProgram, NULL, 4u));
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);
    CHECK(!pWTSSetSessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSInitialProgram, init_prog, 0u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pWTSSetSessionInformationW(h_wts_remote, WTS_CURRENT_SESSION, WTSInitialProgram, init_prog, (DWORD)sizeof(init_prog)));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(!pWTSSetSessionInformationW(WTS_CURRENT_SERVER_HANDLE, 9999u, WTSInitialProgram, init_prog, (DWORD)sizeof(init_prog)));
    CHECK(GetLastError() == ERROR_CTX_WINSTATION_NOT_FOUND);
    DWORD ro_sid = 1u;
    CHECK(!pWTSSetSessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSSessionId, (LPWSTR)&ro_sid, sizeof(ro_sid)));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    pWTSCloseServer(h_wts_remote);

    // Unaligned WTSInitialProgram write via W, verify via W and A
    BYTE odd_prog[sizeof(init_prog) + 2];
    memset(odd_prog, 0x6B, sizeof(odd_prog));
    memcpy(odd_prog + 1, init_prog, sizeof(init_prog));
    CHECK(pWTSSetSessionInformationW(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSInitialProgram,
        (LPWSTR)(odd_prog + 1), (DWORD)sizeof(init_prog)));

    CHECK(pWTSQuerySessionInformationW(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSInitialProgram, &wts_str_w, &wts_bytes));
    CHECK(wts_str_w != NULL && wcscmp(wts_str_w, init_prog) == 0);
    pWTSFreeMemory(wts_str_w);

    LPSTR wts_str_a = NULL;
    CHECK(pWTSQuerySessionInformationA(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSInitialProgram, &wts_str_a, &wts_bytes));
    CHECK(wts_str_a != NULL && strcmp(wts_str_a, "C:\\Guest\\shell.exe") == 0);
    pWTSFreeMemory(wts_str_a);

    // WTSWorkingDirectory + unaligned WTSClientDisplay via A, verify via W
    CHAR work_dir_a[] = "C:\\Guest\\Work";
    CHECK(pWTSSetSessionInformationA(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSWorkingDirectory,
        work_dir_a, (DWORD)sizeof(work_dir_a)));
    CHECK(pWTSQuerySessionInformationW(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSWorkingDirectory, &wts_str_w, &wts_bytes));
    CHECK(wts_str_w != NULL && wcscmp(wts_str_w, L"C:\\Guest\\Work") == 0);
    pWTSFreeMemory(wts_str_w);

    WTS_CLIENT_DISPLAY disp = { 2560u, 1440u, 32u };
    BYTE odd_disp[sizeof(disp) + 2];
    memset(odd_disp, 0x99, sizeof(odd_disp));
    memcpy(odd_disp + 1, &disp, sizeof(disp));
    CHECK(pWTSSetSessionInformationA(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSClientDisplay,
        (LPSTR)(odd_disp + 1), (DWORD)sizeof(disp)));
    CHECK(pWTSQuerySessionInformationW(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSClientDisplay, &wts_str_w, &wts_bytes));
    CHECK(wts_str_w != NULL && wts_bytes == sizeof(WTS_CLIENT_DISPLAY));
    WTS_CLIENT_DISPLAY got_disp;
    memcpy(&got_disp, wts_str_w, sizeof(got_disp));
    CHECK(got_disp.HorizontalResolution == 2560u && got_disp.VerticalResolution == 1440u && got_disp.ColorDepth == 32u);
    pWTSFreeMemory(wts_str_w);

    // WTSConfigInfo W -> query A, then A -> query W
    WTSCONFIGINFOW cfg_w;
    memset(&cfg_w, 0, sizeof(cfg_w));
    cfg_w.version = 1u;
    cfg_w.fConnectClientDrivesAtLogon = 1u;
    cfg_w.ShadowSettings = 2u;
    wcscpy(cfg_w.ApplicationName, L"ZeroApp");
    wcscpy(cfg_w.WorkDirectory, L"C:\\ZeroWork");
    wcscpy(cfg_w.InitialProgram, L"C:\\ZeroWork\\zero.exe");
    CHECK(pWTSSetSessionInformationW(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSConfigInfo,
        (LPWSTR)&cfg_w, (DWORD)sizeof(cfg_w)));
    CHECK(pWTSQuerySessionInformationA(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSConfigInfo, &wts_str_a, &wts_bytes));
    CHECK(wts_str_a != NULL && wts_bytes == sizeof(WTSCONFIGINFOA));
    WTSCONFIGINFOA got_cfg_a;
    memcpy(&got_cfg_a, wts_str_a, sizeof(got_cfg_a));
    CHECK(got_cfg_a.version == 1u && got_cfg_a.fConnectClientDrivesAtLogon == 1u && got_cfg_a.ShadowSettings == 2u);
    CHECK(strcmp(got_cfg_a.ApplicationName, "ZeroApp") == 0);
    CHECK(strcmp(got_cfg_a.WorkDirectory, "C:\\ZeroWork") == 0);
    CHECK(strcmp(got_cfg_a.InitialProgram, "C:\\ZeroWork\\zero.exe") == 0);
    pWTSFreeMemory(wts_str_a);

    WTSCONFIGINFOA cfg_a;
    memset(&cfg_a, 0, sizeof(cfg_a));
    cfg_a.version = 1u;
    cfg_a.fDisablePrinterRedirection = 1u;
    strcpy(cfg_a.ApplicationName, "ZeroAppA");
    CHECK(pWTSSetSessionInformationA(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSConfigInfo,
        (LPSTR)&cfg_a, (DWORD)sizeof(cfg_a)));
    CHECK(pWTSQuerySessionInformationW(
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSConfigInfo, &wts_str_w, &wts_bytes));
    CHECK(wts_str_w != NULL && wts_bytes == sizeof(WTSCONFIGINFOW));
    WTSCONFIGINFOW got_cfg_w;
    memcpy(&got_cfg_w, wts_str_w, sizeof(got_cfg_w));
    CHECK(got_cfg_w.fDisablePrinterRedirection == 1u && wcscmp(got_cfg_w.ApplicationName, L"ZeroAppA") == 0);
    pWTSFreeMemory(wts_str_w);

    puts("PASS zero_windowstation");
    return 0;
}
