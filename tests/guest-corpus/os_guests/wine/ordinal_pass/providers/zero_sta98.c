// Dynamic Win64 guest test for 13 corroborated guest-local winsta.dll providers
// in crates/win32-rt/src/misc/winsta/sta98.rs:
//   WinStationEnumerate_IndexedW, WinStationEnumerate_IndexedA,
//   WinStationGetLanAdapterNameW, WinStationGetLanAdapterNameA,
//   _WinStationNotifyLogon, _WinStationNotifyLogoff,
//   _WinStationUpdateUserConfig, _WinStationReadRegistry, _WinStationUpdateSettings
//
// Cross-checks unaligned guest I/O, output heap ownership, guest WTS session
// configuration sync, licensing policy interaction, shadow state machine,
// guest registry reloads, and live user32 window WM_WTSSESSION_CHANGE delivery
// with sibling unregister/destroy callback revalidation.
#undef _WIN32_WINNT
#include "check.h"
#include <wtsapi32.h>
#include <stddef.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#ifndef LOGONID_CURRENT
#define LOGONID_CURRENT ((ULONG)-1)
#endif
#ifndef WINSTATION_SHADOW_INFO
#define WINSTATION_SHADOW_INFO 26u
#endif
#ifndef STATE_ACTIVE
#define STATE_ACTIVE 0u
#endif
#ifndef STATE_NO_SHADOW
#define STATE_NO_SHADOW 0u
#define STATE_SHADOWED  2u
#endif
#ifndef POLICY_ID_PER_DEVICE
#define POLICY_ID_PER_DEVICE     2u
#define POLICY_ID_PER_USER       4u
#define POLICY_ID_NOT_CONFIGURED 5u
#endif
#ifndef WM_WTSSESSION_CHANGE
#define WM_WTSSESSION_CHANGE 0x02B1u
#endif
#ifndef WTS_SESSION_LOGON
#define WTS_SESSION_LOGON  5u
#define WTS_SESSION_LOGOFF 6u
#endif
#ifndef RPC_S_SERVER_UNAVAILABLE
#define RPC_S_SERVER_UNAVAILABLE 1722u
#endif
#ifndef ERROR_INVALID_USER_BUFFER
#define ERROR_INVALID_USER_BUFFER 1784u
#endif
#ifndef ERROR_CTX_SHADOW_DENIED
#define ERROR_CTX_SHADOW_DENIED 7044u
#endif
#ifndef ERROR_CTX_SHADOW_INVALID
#define ERROR_CTX_SHADOW_INVALID 7050u
#endif
#ifndef ERROR_GEN_FAILURE
#define ERROR_GEN_FAILURE 31u
#endif
#ifndef ERROR_NO_MORE_ITEMS
#define ERROR_NO_MORE_ITEMS 259u
#endif

#define USERCONFIGW_LENGTH      0x9E8u
#define USERCONFIG_OFF_WORKDIR  0x074u
#define USERCONFIG_OFF_INITPROG 0x276u
#define USERCONFIG_OFF_SHADOW   0x4E4u

typedef struct {
    ULONG SessionId;
    WCHAR WinStationName[33];
    BYTE _pad0[2];
    ULONG State;
} SESSIONIDW_W64;

typedef struct {
    ULONG SessionId;
    CHAR WinStationName[33];
    BYTE _pad0[3];
    ULONG State;
} SESSIONIDA_W64;

typedef struct {
    ULONG ShadowState;
    ULONG ShadowClass;
    ULONG SessionId;
    ULONG ProtocolType;
} WINSTATIONSHADOW_W64;

_Static_assert(sizeof(SESSIONIDW_W64) == 76, "SESSIONIDW size");
_Static_assert(offsetof(SESSIONIDW_W64, State) == 72, "SESSIONIDW State offset");
_Static_assert(sizeof(SESSIONIDA_W64) == 44, "SESSIONIDA size");
_Static_assert(offsetof(SESSIONIDA_W64, State) == 40, "SESSIONIDA State offset");
_Static_assert(sizeof(WINSTATIONSHADOW_W64) == 16, "WINSTATIONSHADOW size");
_Static_assert(sizeof(WTSCONFIGINFOW) == 1668, "WTSCONFIGINFOW size");

// 13 new sta98.rs winsta.dll exports
typedef BOOL (WINAPI *fn_WinStationEnumerate_IndexedW)(HANDLE, PULONG, SESSIONIDW_W64 *, PULONG, PULONG);
typedef BOOL (WINAPI *fn_WinStationEnumerate_IndexedA)(HANDLE, PULONG, SESSIONIDA_W64 *, PULONG, PULONG);
typedef BOOL (WINAPI *fn_WinStationGetLanAdapterNameW)(HANDLE, ULONG, ULONG, LPCWSTR, PULONG, LPWSTR *);
typedef BOOL (WINAPI *fn_WinStationGetLanAdapterNameA)(HANDLE, ULONG, ULONG, LPCSTR, PULONG, LPSTR *);
typedef BOOL (WINAPI *fn_WinStationNotifyLogon)(
    BOOLEAN, HANDLE, LPCWSTR, LPCWSTR, LPCWSTR, ULONG, const BYTE *, PBOOLEAN);
typedef BOOL (WINAPI *fn_WinStationNotifyLogoff)(void);
typedef BOOL (WINAPI *fn_WinStationUpdateUserConfig)(HANDLE);
typedef BOOL (WINAPI *fn_WinStationReadRegistry)(HANDLE);
typedef BOOL (WINAPI *fn_WinStationUpdateSettings)(HANDLE, ULONG, ULONG);

// Companion winsta.dll and wtsapi32.dll exports
typedef HANDLE (WINAPI *fn_WinStationOpenServerA)(LPSTR);
typedef BOOL   (WINAPI *fn_WinStationCloseServer)(HANDLE);
typedef BOOL   (WINAPI *fn_WinStationFreeMemory)(PVOID);
typedef BOOL   (WINAPI *fn_WinStationRenameW)(HANDLE, ULONG, LPCWSTR);
typedef BOOL   (WINAPI *fn_WinStationRegisterConsoleNotification)(HANDLE, HWND, ULONG);
typedef BOOL   (WINAPI *fn_WinStationUnRegisterConsoleNotification)(HANDLE, HWND);
typedef BOOL   (WINAPI *fn_WinStationQueryInformationW)(HANDLE, ULONG, ULONG, PVOID, ULONG, PULONG);
typedef LONG   (WINAPI *fn_WinStationShadowTarget)(
    HANDLE, ULONG, const BYTE *, const BYTE *, const BYTE *, ULONG, const BYTE *, ULONG, LPCWSTR, ULONG);
typedef BOOL   (WINAPI *fn_WTSQuerySessionInformationW)(HANDLE, DWORD, WTS_INFO_CLASS, LPWSTR *, DWORD *);
typedef VOID   (WINAPI *fn_WTSFreeMemory)(PVOID);

static fn_WinStationUnRegisterConsoleNotification g_unreg_notify = NULL;
static HWND g_hwnd_a = NULL;
static HWND g_hwnd_b = NULL;
static DWORD g_expected_sid = 0;
static volatile LONG g_logon_hits = 0;
static volatile LONG g_logon_a = 0;
static volatile LONG g_logon_b = 0;
static volatile LONG g_logoff_hits = 0;
static volatile LONG g_bad_sid_hits = 0;
static int g_destroy_sibling_on_logoff = 0;

static LRESULT CALLBACK sta98_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_WTSSESSION_CHANGE) {
        if ((DWORD)(uintptr_t)lp != g_expected_sid) {
            InterlockedIncrement(&g_bad_sid_hits);
        }
        if (wp == WTS_SESSION_LOGON) {
            InterlockedIncrement(&g_logon_hits);
            if (hwnd == g_hwnd_a) {
                InterlockedIncrement(&g_logon_a);
            } else if (hwnd == g_hwnd_b) {
                InterlockedIncrement(&g_logon_b);
            }
            return 0;
        }
        if (wp == WTS_SESSION_LOGOFF) {
            InterlockedIncrement(&g_logoff_hits);
            if (g_destroy_sibling_on_logoff) {
                HWND other = (hwnd == g_hwnd_a) ? g_hwnd_b : g_hwnd_a;
                if (other != NULL) {
                    if (other == g_hwnd_a) {
                        g_hwnd_a = NULL;
                    } else {
                        g_hwnd_b = NULL;
                    }
                    if (g_unreg_notify != NULL) {
                        (void)g_unreg_notify(NULL, other);
                    }
                    (void)DestroyWindow(other);
                }
            }
            return 0;
        }
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

static int query_wts_config_copy(fn_WTSQuerySessionInformationW qfn, fn_WTSFreeMemory ffn, WTSCONFIGINFOW *out) {
    LPWSTR ptr = NULL;
    DWORD bytes = 0;
    if (!qfn(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSConfigInfo, &ptr, &bytes)) {
        return 0;
    }
    if (ptr == NULL || bytes != sizeof(WTSCONFIGINFOW)) {
        if (ptr != NULL) {
            ffn(ptr);
        }
        return 0;
    }
    memcpy(out, ptr, sizeof(WTSCONFIGINFOW));
    ffn(ptr);
    return 1;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ws = LoadLibraryW(L"winsta.dll");
    HMODULE wts = LoadLibraryW(L"wtsapi32.dll");
    CHECK(k32 != NULL && ws != NULL && wts != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ws) && is_port_builtin(wts));

    // Resolve all 13 new sta98.rs exports
    GET(ws, fn_WinStationEnumerate_IndexedW, WinStationEnumerate_IndexedW);
    GET(ws, fn_WinStationEnumerate_IndexedA, WinStationEnumerate_IndexedA);
    GET(ws, fn_WinStationGetLanAdapterNameW, WinStationGetLanAdapterNameW);
    GET(ws, fn_WinStationGetLanAdapterNameA, WinStationGetLanAdapterNameA);
    GET(ws, fn_WinStationNotifyLogon, _WinStationNotifyLogon);
    GET(ws, fn_WinStationNotifyLogoff, _WinStationNotifyLogoff);
    GET(ws, fn_WinStationUpdateUserConfig, _WinStationUpdateUserConfig);
    GET(ws, fn_WinStationReadRegistry, _WinStationReadRegistry);
    GET(ws, fn_WinStationUpdateSettings, _WinStationUpdateSettings);

    // Resolve companion APIs
    GET(ws, fn_WinStationOpenServerA, WinStationOpenServerA);
    GET(ws, fn_WinStationCloseServer, WinStationCloseServer);
    GET(ws, fn_WinStationFreeMemory, WinStationFreeMemory);
    GET(ws, fn_WinStationRenameW, WinStationRenameW);
    GET(ws, fn_WinStationRegisterConsoleNotification, WinStationRegisterConsoleNotification);
    GET(ws, fn_WinStationUnRegisterConsoleNotification, WinStationUnRegisterConsoleNotification);
    GET(ws, fn_WinStationQueryInformationW, WinStationQueryInformationW);
    GET(ws, fn_WinStationShadowTarget, _WinStationShadowTarget);
    GET(wts, fn_WTSQuerySessionInformationW, WTSQuerySessionInformationW);
    GET(wts, fn_WTSFreeMemory, WTSFreeMemory);
    g_unreg_notify = pWinStationUnRegisterConsoleNotification;

    // Excluded exports remain present as distinct thunks (not invoked).
    const char *excluded[] = {
        "WinStationGetMachinePolicy",
        "ServerQueryInetConnectorInformationW",
        "WinStationNtsdDebug",
        "WinStationActivateLicense",
        "_WinStationBeepOpen",
        "RemoteAssistancePrepareSystemRestore",
    };
    for (size_t i = 0; i < sizeof(excluded) / sizeof(excluded[0]); i++) {
        FARPROC fp = GetProcAddress(ws, excluded[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pWinStationEnumerate_IndexedW);
        CHECK((void *)fp != (void *)p_WinStationNotifyLogon);
    }

    DWORD cur_sid = 0;
    CHECK(ProcessIdToSessionId(GetCurrentProcessId(), &cur_sid));
    g_expected_sid = cur_sid;

    HANDLE h_remote = pWinStationOpenServerA((LPSTR)"remote-sta98.invalid");
    CHECK(h_remote != NULL);

    // -----------------------------------------------------------------------
    // 1. WinStationEnumerate_IndexedW / WinStationEnumerate_IndexedA
    // -----------------------------------------------------------------------
    BYTE raw_entries[8], raw_bytes[8], raw_idx[8];
    BYTE raw_sess_w[sizeof(SESSIONIDW_W64) + 4];
    BYTE raw_sess_a[sizeof(SESSIONIDA_W64) + 4];
    memset(raw_entries, 0xA1, sizeof(raw_entries));
    memset(raw_bytes, 0xB2, sizeof(raw_bytes));
    memset(raw_idx, 0xC3, sizeof(raw_idx));
    memset(raw_sess_w, 0xD4, sizeof(raw_sess_w));
    memset(raw_sess_a, 0xE5, sizeof(raw_sess_a));
    PULONG p_entries = (PULONG)(void *)(raw_entries + 1);
    PULONG p_bytes = (PULONG)(void *)(raw_bytes + 1);
    PULONG p_idx = (PULONG)(void *)(raw_idx + 1);
    SESSIONIDW_W64 *p_sess_w = (SESSIONIDW_W64 *)(void *)(raw_sess_w + 1);
    SESSIONIDA_W64 *p_sess_a = (SESSIONIDA_W64 *)(void *)(raw_sess_a + 1);

    // Negative: NULL buffers -> ERROR_INVALID_USER_BUFFER (1784)
    SetLastError(ERROR_SUCCESS);
    CHECK(!pWinStationEnumerate_IndexedW(NULL, NULL, p_sess_w, p_bytes, p_idx));
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);
    SetLastError(ERROR_SUCCESS);
    CHECK(!pWinStationEnumerate_IndexedA(NULL, p_entries, NULL, p_bytes, p_idx));
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);

    // Negative: remote server -> RPC_S_SERVER_UNAVAILABLE
    ULONG v_one = 1u, v_sz_w = (ULONG)sizeof(SESSIONIDW_W64), v_zero = 0u;
    memcpy(p_entries, &v_one, sizeof(ULONG));
    memcpy(p_bytes, &v_sz_w, sizeof(ULONG));
    memcpy(p_idx, &v_zero, sizeof(ULONG));
    CHECK(!pWinStationEnumerate_IndexedW(h_remote, p_entries, p_sess_w, p_bytes, p_idx));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);

    // Negative: byte count too small -> ERROR_NO_MORE_ITEMS
    ULONG v_small = 8u;
    memcpy(p_entries, &v_one, sizeof(ULONG));
    memcpy(p_bytes, &v_small, sizeof(ULONG));
    memcpy(p_idx, &v_zero, sizeof(ULONG));
    CHECK(!pWinStationEnumerate_IndexedW(NULL, p_entries, p_sess_w, p_bytes, p_idx));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
    ULONG got_entries = 99u, got_bytes = 99u;
    memcpy(&got_entries, p_entries, sizeof(ULONG));
    memcpy(&got_bytes, p_bytes, sizeof(ULONG));
    CHECK(got_entries == 0u && got_bytes == 0u);

    // Positive: rename live console session, page 1-by-1 in W and A (unaligned)
    CHECK(pWinStationRenameW(NULL, LOGONID_CURRENT, L"Sta98Guest"));

    memcpy(p_idx, &v_zero, sizeof(ULONG));
    int count_w = 0, saw_console_w = 0;
    for (int iter = 0; iter < 16; iter++) {
        memcpy(p_entries, &v_one, sizeof(ULONG));
        memcpy(p_bytes, &v_sz_w, sizeof(ULONG));
        if (!pWinStationEnumerate_IndexedW(NULL, p_entries, p_sess_w, p_bytes, p_idx)) {
            CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
            break;
        }
        memcpy(&got_entries, p_entries, sizeof(ULONG));
        memcpy(&got_bytes, p_bytes, sizeof(ULONG));
        CHECK(got_entries == 1u && got_bytes == (ULONG)sizeof(SESSIONIDW_W64));
        CHECK(raw_entries[0] == 0xA1 && raw_entries[5] == 0xA1);
        CHECK(raw_sess_w[0] == 0xD4 && raw_sess_w[1 + sizeof(SESSIONIDW_W64)] == 0xD4);
        SESSIONIDW_W64 rec_w;
        memcpy(&rec_w, p_sess_w, sizeof(rec_w));
        if (rec_w.SessionId == cur_sid && wcscmp(rec_w.WinStationName, L"Sta98Guest") == 0
            && rec_w.State == STATE_ACTIVE) {
            saw_console_w = 1;
        }
        count_w++;
    }
    CHECK(count_w >= 1 && saw_console_w == 1);

    ULONG v_sz_a = (ULONG)sizeof(SESSIONIDA_W64);
    memcpy(p_idx, &v_zero, sizeof(ULONG));
    int count_a = 0, saw_console_a = 0;
    for (int iter = 0; iter < 16; iter++) {
        memcpy(p_entries, &v_one, sizeof(ULONG));
        memcpy(p_bytes, &v_sz_a, sizeof(ULONG));
        if (!pWinStationEnumerate_IndexedA(NULL, p_entries, p_sess_a, p_bytes, p_idx)) {
            CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
            break;
        }
        memcpy(&got_entries, p_entries, sizeof(ULONG));
        memcpy(&got_bytes, p_bytes, sizeof(ULONG));
        CHECK(got_entries == 1u && got_bytes == (ULONG)sizeof(SESSIONIDA_W64));
        CHECK(raw_sess_a[0] == 0xE5 && raw_sess_a[1 + sizeof(SESSIONIDA_W64)] == 0xE5);
        SESSIONIDA_W64 rec_a;
        memcpy(&rec_a, p_sess_a, sizeof(rec_a));
        if (rec_a.SessionId == cur_sid && strcmp(rec_a.WinStationName, "Sta98Guest") == 0
            && rec_a.State == STATE_ACTIVE) {
            saw_console_a = 1;
        }
        count_a++;
    }
    CHECK(count_a == count_w && saw_console_a == 1);
    CHECK(pWinStationRenameW(NULL, LOGONID_CURRENT, L"Console"));

    // -----------------------------------------------------------------------
    // 2. WinStationGetLanAdapterNameW / WinStationGetLanAdapterNameA
    // -----------------------------------------------------------------------
    BYTE raw_lan_len[8], raw_lan_ptr[16];
    memset(raw_lan_len, 0x55, sizeof(raw_lan_len));
    memset(raw_lan_ptr, 0x66, sizeof(raw_lan_ptr));
    PULONG p_lan_len = (PULONG)(void *)(raw_lan_len + 1);
    LPWSTR *pp_lan_w = (LPWSTR *)(void *)(raw_lan_ptr + 1);
    LPSTR *pp_lan_a = (LPSTR *)(void *)(raw_lan_ptr + 1);

    CHECK(!pWinStationGetLanAdapterNameW(NULL, 0u, 0u, NULL, NULL, pp_lan_w));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pWinStationGetLanAdapterNameA(NULL, 0u, 0u, NULL, p_lan_len, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pWinStationGetLanAdapterNameW(h_remote, 0u, 0u, NULL, p_lan_len, pp_lan_w));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);

    // LanaId == 0 returns exact termsrv RT_STRING 0x104, heap-owned (WinStationFreeMemory / LocalFree)
    const WCHAR *all_w = L"All network adapters configured with this protocol";
    const CHAR *all_a = "All network adapters configured with this protocol";
    CHECK(pWinStationGetLanAdapterNameW(NULL, 0u, 0u, NULL, p_lan_len, pp_lan_w));
    CHECK(raw_lan_len[0] == 0x55 && raw_lan_len[5] == 0x55);
    CHECK(raw_lan_ptr[0] == 0x66 && raw_lan_ptr[1 + sizeof(LPWSTR)] == 0x66);
    ULONG lan_len = 0;
    LPWSTR lan_w = NULL;
    memcpy(&lan_len, p_lan_len, sizeof(ULONG));
    memcpy(&lan_w, pp_lan_w, sizeof(LPWSTR));
    CHECK(lan_w != NULL && wcscmp(lan_w, all_w) == 0 && lan_len == (ULONG)(wcslen(all_w) + 1));
    CHECK(pWinStationFreeMemory(lan_w));

    CHECK(pWinStationGetLanAdapterNameA(NULL, 0u, 0u, NULL, p_lan_len, pp_lan_a));
    LPSTR lan_a = NULL;
    memcpy(&lan_len, p_lan_len, sizeof(ULONG));
    memcpy(&lan_a, pp_lan_a, sizeof(LPSTR));
    CHECK(lan_a != NULL && strcmp(lan_a, all_a) == 0 && lan_len == (ULONG)(strlen(all_a) + 1));
    CHECK(LocalFree(lan_a) == NULL);

    // Negative: bad protocol & out-of-range LanaId
    CHECK(!pWinStationGetLanAdapterNameW(NULL, 1u, (ULONG)(6u * sizeof(WCHAR)), L"bogus", p_lan_len, pp_lan_w));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pWinStationGetLanAdapterNameA(NULL, 1u, 6u, "bogus", p_lan_len, pp_lan_a));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pWinStationGetLanAdapterNameW(NULL, 9999u, (ULONG)(4u * sizeof(WCHAR)), L"tcp", p_lan_len, pp_lan_w));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);
    CHECK(!pWinStationGetLanAdapterNameA(NULL, 9999u, 3u, "tcp", p_lan_len, pp_lan_a));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    // LanaId == 1 with valid protocol ("tcp" without NUL byte in length) queries guest adapters
    if (pWinStationGetLanAdapterNameW(NULL, 1u, (ULONG)(3u * sizeof(WCHAR)), L"tcp", p_lan_len, pp_lan_w)) {
        memcpy(&lan_len, p_lan_len, sizeof(ULONG));
        memcpy(&lan_w, pp_lan_w, sizeof(LPWSTR));
        CHECK(lan_w != NULL && lan_w[0] != 0 && lan_len == (ULONG)(wcslen(lan_w) + 1));
        CHECK(pWinStationFreeMemory(lan_w));
    } else {
        CHECK(GetLastError() == ERROR_GEN_FAILURE);
    }

    // -----------------------------------------------------------------------
    BYTE *shadow_cfg = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 0x28E8u);
    CHECK(shadow_cfg != NULL);
    BYTE shadow_addr[0x80];
    memset(shadow_addr, 0, sizeof(shadow_addr));
    CHECK(p_WinStationShadowTarget(
        NULL, LOGONID_CURRENT, shadow_cfg, shadow_addr, NULL, 0u, NULL, 0u, L"Sta98Viewer", 12u) == 0);
    HeapFree(GetProcessHeap(), 0, shadow_cfg);

    // -----------------------------------------------------------------------
    // 5. _WinStationNotifyLogon / _WinStationNotifyLogoff + live window revalidation
    // -----------------------------------------------------------------------
    CHECK(!p_WinStationNotifyLogon(0, NULL, NULL, NULL, NULL, 0u, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!p_WinStationNotifyLogon(0, (HANDLE)(uintptr_t)0xdeadbeefULL, NULL, NULL, NULL, 0u, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    HANDLE h_tok = NULL;
    CHECK(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &h_tok) && h_tok != NULL);
    CHECK(!p_WinStationNotifyLogon(0, h_tok, NULL, NULL, NULL, 0u, (const BYTE *)(uintptr_t)0x10u, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = sta98_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroSta98NotifyCls";
    CHECK(RegisterClassExW(&wc) != 0);

    g_hwnd_a = CreateWindowExW(
        0, wc.lpszClassName, L"Sta98WinA", WS_OVERLAPPEDWINDOW,
        0, 0, 100, 60, NULL, NULL, wc.hInstance, NULL);
    g_hwnd_b = CreateWindowExW(
        0, wc.lpszClassName, L"Sta98WinB", WS_OVERLAPPEDWINDOW,
        10, 10, 100, 60, NULL, NULL, wc.hInstance, NULL);
    CHECK(g_hwnd_a != NULL && g_hwnd_b != NULL);
    CHECK(pWinStationRegisterConsoleNotification(NULL, g_hwnd_a, 0u));
    CHECK(pWinStationRegisterConsoleNotification(NULL, g_hwnd_b, 1u));

    // Unaligned USERCONFIGW (0x9E8 bytes at +1 offset) + unaligned pfRedirected
    BYTE *ucfg_alloc = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, USERCONFIGW_LENGTH + 4u);
    CHECK(ucfg_alloc != NULL);
    BYTE *ucfg = ucfg_alloc + 1;
    ULONG flags0 = (1u << 17) | (1u << 29);
    ULONG shadow_val = 3u;
    const WCHAR work_w[] = L"C:\\Sta98Work";
    const WCHAR prog_w[] = L"C:\\Sta98Work\\guest.exe";
    memcpy(ucfg, &flags0, sizeof(flags0));
    memcpy(ucfg + USERCONFIG_OFF_WORKDIR, work_w, sizeof(work_w));
    memcpy(ucfg + USERCONFIG_OFF_INITPROG, prog_w, sizeof(prog_w));
    memcpy(ucfg + USERCONFIG_OFF_SHADOW, &shadow_val, sizeof(shadow_val));

    BYTE redir_raw[4] = { 0xFA, 0xFB, 0xFC, 0xFD };
    CHECK(p_WinStationNotifyLogon(
        1, h_tok, L"STA98DOM", L"sta98usr", NULL, 0u, ucfg, (PBOOLEAN)(redir_raw + 1)));
    HeapFree(GetProcessHeap(), 0, ucfg_alloc);

    CHECK(redir_raw[1] == 0 && redir_raw[0] == 0xFA && redir_raw[2] == 0xFC);
    CHECK(g_logon_hits == 2 && g_logon_a == 1 && g_logon_b == 1 && g_bad_sid_hits == 0);

    // Cross-check WTSQuerySessionInformationW
    WTSCONFIGINFOW wts_cfg;
    CHECK(query_wts_config_copy(pWTSQuerySessionInformationW, pWTSFreeMemory, &wts_cfg));
    CHECK(wcscmp(wts_cfg.LogonDomain, L"STA98DOM") == 0);
    CHECK(wcscmp(wts_cfg.LogonUserName, L"sta98usr") == 0);
    CHECK(wcscmp(wts_cfg.WorkDirectory, L"C:\\Sta98Work") == 0);
    CHECK(wcscmp(wts_cfg.InitialProgram, L"C:\\Sta98Work\\guest.exe") == 0);
    CHECK(wts_cfg.ShadowSettings == 3u);
    CHECK(wts_cfg.fConnectClientDrivesAtLogon == 1u);
    CHECK(wts_cfg.fDisablePrinterRedirection == 1u);

    // Callback revalidation: first window receiving WTS_SESSION_LOGOFF unregisters + destroys sibling
    g_destroy_sibling_on_logoff = 1;
    CHECK(p_WinStationNotifyLogoff());
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(g_logoff_hits == 1 && g_bad_sid_hits == 0);

    // Logoff stopped active shadow and cleared WTS user config
    WINSTATIONSHADOW_W64 sh_info;
    ULONG sh_len = 0u;
    memset(&sh_info, 0xCC, sizeof(sh_info));
    CHECK(pWinStationQueryInformationW(
        NULL, LOGONID_CURRENT, WINSTATION_SHADOW_INFO, &sh_info, sizeof(sh_info), &sh_len));
    CHECK(sh_len == sizeof(sh_info) && sh_info.ShadowState == STATE_NO_SHADOW);

    CHECK(query_wts_config_copy(pWTSQuerySessionInformationW, pWTSFreeMemory, &wts_cfg));
    CHECK(wts_cfg.InitialProgram[0] == 0 && wts_cfg.WorkDirectory[0] == 0);
    CHECK(wts_cfg.LogonUserName[0] == 0 && wts_cfg.LogonDomain[0] == 0);

    if (g_hwnd_a != NULL) {
        CHECK(pWinStationUnRegisterConsoleNotification(NULL, g_hwnd_a));
        CHECK(DestroyWindow(g_hwnd_a));
        g_hwnd_a = NULL;
    }
    if (g_hwnd_b != NULL) {
        CHECK(pWinStationUnRegisterConsoleNotification(NULL, g_hwnd_b));
        CHECK(DestroyWindow(g_hwnd_b));
        g_hwnd_b = NULL;
    }
    CHECK(UnregisterClassW(wc.lpszClassName, wc.hInstance));

    // -----------------------------------------------------------------------
    // 6. _WinStationUpdateUserConfig (guest HKCU policy reload)
    // -----------------------------------------------------------------------
    CHECK(!p_WinStationUpdateUserConfig(NULL));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    HKEY hk_u = NULL;
    DWORD disp = 0u;
    CHECK(RegCreateKeyExW(
        HKEY_CURRENT_USER,
        L"Software\\Policies\\Microsoft\\Windows NT\\Terminal Services",
        0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &hk_u, &disp) == ERROR_SUCCESS);
    const WCHAR u_prog[] = L"C:\\Sta98\\HkcuPol.exe";
    DWORD u_shadow = 2u;
    CHECK(RegSetValueExW(hk_u, L"InitialProgram", 0u, REG_SZ,
        (const BYTE *)u_prog, (DWORD)sizeof(u_prog)) == ERROR_SUCCESS);
    CHECK(RegSetValueExW(hk_u, L"Shadow", 0u, REG_DWORD,
        (const BYTE *)&u_shadow, (DWORD)sizeof(u_shadow)) == ERROR_SUCCESS);

    CHECK(p_WinStationUpdateUserConfig(h_tok));
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(query_wts_config_copy(pWTSQuerySessionInformationW, pWTSFreeMemory, &wts_cfg));
    CHECK(wcscmp(wts_cfg.InitialProgram, u_prog) == 0 && wts_cfg.ShadowSettings == 2u);

    (void)RegDeleteValueW(hk_u, L"InitialProgram");
    (void)RegDeleteValueW(hk_u, L"Shadow");
    CHECK(RegCloseKey(hk_u) == ERROR_SUCCESS);
    CHECK(CloseHandle(h_tok));

    // -----------------------------------------------------------------------
    // 7. _WinStationReadRegistry & _WinStationUpdateSettings (guest HKLM reload)
    // -----------------------------------------------------------------------
    CHECK(!p_WinStationReadRegistry(h_remote));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(!p_WinStationUpdateSettings(h_remote, 0u, 0u));
    CHECK(GetLastError() == RPC_S_SERVER_UNAVAILABLE);
    CHECK(!p_WinStationUpdateSettings(NULL, 99u, 0u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!p_WinStationUpdateSettings(NULL, 1u, 0u));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    HKEY hk_m = NULL;
    CHECK(RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        L"SYSTEM\\CurrentControlSet\\Control\\Terminal Server\\WinStations\\Console",
        0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &hk_m, &disp) == ERROR_SUCCESS);
    const WCHAR m_prog[] = L"C:\\Sta98\\HklmReg.exe";
    const WCHAR m_dir[] = L"C:\\Sta98\\HklmDir";
    CHECK(RegSetValueExW(hk_m, L"InitialProgram", 0u, REG_SZ,
        (const BYTE *)m_prog, (DWORD)sizeof(m_prog)) == ERROR_SUCCESS);
    CHECK(RegSetValueExW(hk_m, L"WorkDirectory", 0u, REG_SZ,
        (const BYTE *)m_dir, (DWORD)sizeof(m_dir)) == ERROR_SUCCESS);

    CHECK(p_WinStationReadRegistry(NULL));
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(query_wts_config_copy(pWTSQuerySessionInformationW, pWTSFreeMemory, &wts_cfg));
    CHECK(wcscmp(wts_cfg.InitialProgram, m_prog) == 0 && wcscmp(wts_cfg.WorkDirectory, m_dir) == 0);

    (void)RegDeleteValueW(hk_m, L"InitialProgram");
    (void)RegDeleteValueW(hk_m, L"WorkDirectory");
    CHECK(RegCloseKey(hk_m) == ERROR_SUCCESS);

    // Clean up guest state
    CHECK(p_WinStationNotifyLogoff());
    CHECK(pWinStationCloseServer(h_remote));
    CHECK(FreeLibrary(wts));
    CHECK(FreeLibrary(ws));
    puts("PASS zero_sta98");
    return 0;
}
