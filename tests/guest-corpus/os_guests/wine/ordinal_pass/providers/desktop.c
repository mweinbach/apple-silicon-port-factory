// USER32 desktop operations and private ordinals verified in the wine desktop pass.
#undef _WIN32_WINNT
#include "check.h"

typedef UINT (WINAPI *get_menu_index_fn)(HMENU, HMENU);
typedef BOOL (WINAPI *dde_set_qos_fn)(HWND, const SECURITY_QUALITY_OF_SERVICE *, PSECURITY_QUALITY_OF_SERVICE);
typedef BOOL (WINAPI *dde_get_qos_fn)(HWND, HWND, PSECURITY_QUALITY_OF_SERVICE);
typedef BOOL (WINAPI *cli_imm_set_hotkey_fn)(DWORD, UINT, UINT, HKL);
typedef BOOL (WINAPI *imm_get_hotkey_fn)(DWORD, LPUINT, LPUINT, LPHKL);
typedef BOOL (WINAPI *query_send_msg_fn)(LPMSG);
typedef int (WINAPI *mb_to_wcs_ex_fn)(WORD, LPCSTR, int, LPWSTR *, int, BOOL);
typedef int (WINAPI *wcs_to_mb_ex_fn)(WORD, LPCWSTR, int, LPSTR *, int, BOOL);
typedef BOOL (WINAPI *is_queue_attached_fn)(DWORD);
typedef BOOL (WINAPI *set_child_no_activate_fn)(HWND);
typedef BOOL (WINAPI *set_rot_pref_fn)(DWORD);
typedef BOOL (WINAPI *get_rot_pref_pid_fn)(DWORD, DWORD *, BOOL *);
typedef DWORD (WINAPI *get_qs_ro_fn)(UINT);
typedef BOOL (WINAPI *enable_mip_win_fn)(HWND, BOOL);
typedef BOOL (WINAPI *query_hwnd_bool_fn)(HWND);
typedef LRESULT (WINAPI *enable_child_dpi_fn)(HWND, BOOL);
typedef BOOL (WINAPI *enable_gdi_dpi_fn)(HWND, BOOL);
typedef BOOL (WINAPI *dpi_point_win_fn)(HWND, LPPOINT);
typedef DPI_AWARENESS_CONTEXT (WINAPI *set_thread_dpi_fn)(DPI_AWARENESS_CONTEXT);
typedef BOOL (WINAPI *enable_nc_dpi_fn)(HWND);

#define SLOT(u, n) GetProcAddress((u), MAKEINTRESOURCEA(n))
#define GET(m, name, ty) ((ty)(void *)GetProcAddress((m), (name)))
#define WM_PROBE_SEND (WM_USER + 0x41)

static query_send_msg_fn g_query_send;
static volatile LONG g_query_ok;
static volatile LONG g_query_outside_ok;
static HWND g_worker_hwnd;
static HANDLE g_ready_event;
static HANDLE g_stop_event;
static DWORD g_worker_tid;

static LRESULT CALLBACK probe_wndproc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_PROBE_SEND) {
        BYTE raw[sizeof(MSG) + 4];
        memset(raw, 0x5a, sizeof(raw));
        MSG *unaligned = (MSG *)(raw + 1);
        MSG copy;
        if (g_query_send && g_query_send(unaligned)) {
            memcpy(&copy, unaligned, sizeof(copy));
            if (copy.hwnd == h && copy.message == m && copy.wParam == w && copy.lParam == l &&
                raw[0] == 0x5a && raw[sizeof(MSG) + 1] == 0x5a) {
                InterlockedExchange(&g_query_ok, 1);
            }
        }
        return 0x2244;
    }
    return DefWindowProcW(h, m, w, l);
}

static DWORD WINAPI worker_proc(LPVOID unused) {
    (void)unused;
    g_worker_tid = GetCurrentThreadId();
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = probe_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"WineDesktopProbeWnd";
    if (!RegisterClassW(&wc)) return 1;
    g_worker_hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"", WS_POPUP, 0, 0, 40, 40, HWND_MESSAGE, NULL, wc.hInstance, NULL);
    if (!g_worker_hwnd) return 2;
    MSG probe;
    memset(&probe, 0x33, sizeof(probe));
    if (g_query_send && !g_query_send(&probe) && probe.message == 0x33333333u) {
        InterlockedExchange(&g_query_outside_ok, 1);
    }
    SetEvent(g_ready_event);
    while (WaitForSingleObject(g_stop_event, 0) != WAIT_OBJECT_0) {
        MSG msg;
        while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) {
            DispatchMessageW(&msg);
        }
        Sleep(1);
    }
    DestroyWindow(g_worker_hwnd);
    UnregisterClassW(wc.lpszClassName, wc.hInstance);
    return 0;
}

static LRESULT CALLBACK dde_server_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == 0x03e0 /* WM_DDE_INITIATE */) {
        SendMessageW((HWND)w, 0x03e4 /* WM_DDE_ACK */, (WPARAM)h, l);
        return 0;
    }
    return DefWindowProcW(h, m, w, l);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    CHECK(u && imm);

    get_menu_index_fn get_menu_index = GET(u, "GetMenuIndex", get_menu_index_fn);
    dde_set_qos_fn dde_set_qos = GET(u, "DdeSetQualityOfService", dde_set_qos_fn);
    dde_get_qos_fn dde_get_qos = GET(u, "DdeGetQualityOfService", dde_get_qos_fn);
    cli_imm_set_hotkey_fn cli_imm_set = GET(u, "CliImmSetHotKey", cli_imm_set_hotkey_fn);
    imm_get_hotkey_fn imm_get_hk = GET(imm, "ImmGetHotKey", imm_get_hotkey_fn);
    g_query_send = GET(u, "QuerySendMessage", query_send_msg_fn);
    mb_to_wcs_ex_fn mb_to_wcs = GET(u, "MBToWCSEx", mb_to_wcs_ex_fn);
    wcs_to_mb_ex_fn wcs_to_mb = GET(u, "WCSToMBEx", wcs_to_mb_ex_fn);
    is_queue_attached_fn is_attached = GET(u, "IsThreadMessageQueueAttached", is_queue_attached_fn);
    set_rot_pref_fn set_rot_pref = GET(u, "SetDisplayAutoRotationPreferences", set_rot_pref_fn);
    set_thread_dpi_fn set_thread_dpi = GET(u, "SetThreadDpiAwarenessContext", set_thread_dpi_fn);
    enable_nc_dpi_fn enable_nc_dpi = GET(u, "EnableNonClientDpiScaling", enable_nc_dpi_fn);

    set_child_no_activate_fn set_child_noact = (set_child_no_activate_fn)(void *)SLOT(u, 2005);
    get_rot_pref_pid_fn get_rot_pid = (get_rot_pref_pid_fn)(void *)SLOT(u, 2512);
    get_qs_ro_fn get_qs_ro = (get_qs_ro_fn)(void *)SLOT(u, 2541);
    enable_mip_win_fn enable_mip_win = (enable_mip_win_fn)(void *)SLOT(u, 2656);
    query_hwnd_bool_fn is_nc_dpi = (query_hwnd_bool_fn)(void *)SLOT(u, 2703);
    enable_child_dpi_fn enable_child_dpi = (enable_child_dpi_fn)(void *)SLOT(u, 2704);
    query_hwnd_bool_fn is_bcast_dpi = (query_hwnd_bool_fn)(void *)SLOT(u, 2706);
    enable_gdi_dpi_fn enable_gdi_dpi = (enable_gdi_dpi_fn)(void *)SLOT(u, 2709);
    query_hwnd_bool_fn is_gdi_dpi = (query_hwnd_bool_fn)(void *)SLOT(u, 2710);
    dpi_point_win_fn log_to_phys_dpi = (dpi_point_win_fn)(void *)SLOT(u, 2715);
    dpi_point_win_fn phys_to_log_dpi = (dpi_point_win_fn)(void *)SLOT(u, 2716);

    CHECK(get_menu_index && dde_set_qos && dde_get_qos && cli_imm_set && imm_get_hk);
    CHECK(g_query_send && mb_to_wcs && wcs_to_mb && is_attached && set_rot_pref);
    CHECK(set_thread_dpi && enable_nc_dpi);
    CHECK(set_child_noact && get_rot_pid && get_qs_ro && enable_mip_win);
    CHECK(is_nc_dpi && enable_child_dpi && is_bcast_dpi && enable_gdi_dpi && is_gdi_dpi);
    CHECK(log_to_phys_dpi && phys_to_log_dpi);

    // Fixed named ordinal 2528 matches name lookup; private ordinals stay hidden by name.
    CHECK(SLOT(u, 2528) == GetProcAddress(u, "IsThreadMessageQueueAttached"));
    CHECK(!GetProcAddress(u, "#2005") && !GetProcAddress(u, "SetChildWindowNoActivate"));
    CHECK(!GetProcAddress(u, "#2512") && !GetProcAddress(u, "GetDisplayAutoRotationPreferencesByProcessId"));
    CHECK(!GetProcAddress(u, "#2541") && !GetProcAddress(u, "GetQueueStatusReadonly"));
    CHECK(!GetProcAddress(u, "#2656") && !GetProcAddress(u, "EnableMouseInPointerForWindow"));
    CHECK(!GetProcAddress(u, "#2703") && !GetProcAddress(u, "IsNonClientDpiScalingEnabled"));
    CHECK(!GetProcAddress(u, "#2706") && !GetProcAddress(u, "IsWindowBroadcastingDpiToChildren"));
    CHECK(!GetProcAddress(u, "#2709") && !GetProcAddress(u, "EnableWindowGDIScaledDpiMessage"));
    CHECK(!GetProcAddress(u, "#2710") && !GetProcAddress(u, "IsWindowGDIScaledDpiMessageEnabled"));
    CHECK(!GetProcAddress(u, "#2715") && !GetProcAddress(u, "LogicalToPhysicalDpiPointForWindow"));
    CHECK(!GetProcAddress(u, "#2716") && !GetProcAddress(u, "PhysicalToLogicalDpiPointForWindow"));

    // 1. GetMenuIndex
    HMENU root = CreateMenu();
    HMENU sub1 = CreatePopupMenu();
    HMENU sub2 = CreatePopupMenu();
    HMENU orphan = CreatePopupMenu();
    CHECK(root && sub1 && sub2 && orphan);
    CHECK(AppendMenuW(root, MF_STRING, 10, L"Item"));
    CHECK(AppendMenuW(root, MF_POPUP, (UINT_PTR)sub1, L"First"));
    CHECK(AppendMenuW(root, MF_POPUP, (UINT_PTR)sub2, L"Second"));
    CHECK(get_menu_index(root, sub1) == 1);
    CHECK(get_menu_index(root, sub2) == 2);
    CHECK(get_menu_index(root, orphan) == (UINT)-1);
    CHECK(get_menu_index(NULL, sub1) == (UINT)-1 && GetLastError() == ERROR_INVALID_MENU_HANDLE);
    CHECK(DestroyMenu(orphan) && DestroyMenu(root));

    // 2. DdeGetQualityOfService (client preference + active raw DDE conversation)
    WNDCLASSW dwc;
    memset(&dwc, 0, sizeof(dwc));
    dwc.lpfnWndProc = dde_server_proc;
    dwc.hInstance = GetModuleHandleW(NULL);
    dwc.lpszClassName = L"WineDdeSrv";
    CHECK(RegisterClassW(&dwc));
    HWND dde_client = CreateWindowExW(0, L"STATIC", L"", WS_POPUP, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    HWND dde_server = CreateWindowExW(0, dwc.lpszClassName, L"", WS_POPUP, 0, 0, 32, 32, NULL, NULL, dwc.hInstance, NULL);
    CHECK(dde_client && dde_server);
    SECURITY_QUALITY_OF_SERVICE qnew = { sizeof(SECURITY_QUALITY_OF_SERVICE), SecurityIdentification, SECURITY_STATIC_TRACKING, TRUE };
    BYTE qbuf[sizeof(SECURITY_QUALITY_OF_SERVICE) + 4];
    memset(qbuf, 0xaa, sizeof(qbuf));
    SECURITY_QUALITY_OF_SERVICE *qout = (SECURITY_QUALITY_OF_SERVICE *)(qbuf + 1);
    CHECK(dde_set_qos(dde_client, &qnew, qout));
    CHECK(dde_get_qos(dde_client, NULL, qout));
    SECURITY_QUALITY_OF_SERVICE qcopy;
    memcpy(&qcopy, qout, sizeof(qcopy));
    CHECK(qcopy.ImpersonationLevel == SecurityIdentification && qbuf[0] == 0xaa && qbuf[sizeof(qcopy) + 1] == 0xaa);
    CHECK(!dde_get_qos(dde_client, dde_server, qout) && GetLastError() == ERROR_INVALID_PARAMETER);
    SendMessageW(dde_server, 0x03e0 /* WM_DDE_INITIATE */, (WPARAM)dde_client, 0x00010002);
    qnew.ImpersonationLevel = SecurityAnonymous;
    CHECK(dde_set_qos(dde_client, &qnew, qout));
    CHECK(dde_get_qos(dde_client, dde_server, qout));
    memcpy(&qcopy, qout, sizeof(qcopy));
    CHECK(qcopy.ImpersonationLevel == SecurityIdentification);
    CHECK(dde_get_qos(dde_client, NULL, qout));
    memcpy(&qcopy, qout, sizeof(qcopy));
    CHECK(qcopy.ImpersonationLevel == SecurityAnonymous);
    CHECK(DestroyWindow(dde_client) && DestroyWindow(dde_server));
    CHECK(UnregisterClassW(dwc.lpszClassName, dwc.hInstance));

    // 3. CliImmSetHotKey + ImmGetHotKey
    CHECK(!cli_imm_set(0x10b, 2, 'Q', NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!cli_imm_set(0x31, 2, 'Q', (HKL)(uintptr_t)0x04090409) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(cli_imm_set(0x10b, 2, 'Q', (HKL)(uintptr_t)0x04090409));
    UINT mods = 0, vk = 0;
    HKL hkl = NULL;
    CHECK(imm_get_hk(0x10b, &mods, &vk, &hkl) && mods == 2 && vk == 'Q' && hkl == (HKL)(uintptr_t)0x04090409);
    CHECK(cli_imm_set(0x10b, 0, 0, NULL));
    CHECK(!imm_get_hk(0x10b, &mods, &vk, &hkl));

    // 4. MBToWCSEx & WCSToMBEx (unaligned pointer slots + LocalFree)
    BYTE ptr_slot[sizeof(LPWSTR) + 4];
    memset(ptr_slot, 0xcc, sizeof(ptr_slot));
    LPWSTR *unaligned_w = (LPWSTR *)(ptr_slot + 1);
    const char *src_utf8 = "Port\xC3\xA9";
    int wn = mb_to_wcs(CP_UTF8, src_utf8, -1, unaligned_w, 0, TRUE);
    CHECK(wn == 6 && ptr_slot[0] == 0xcc && ptr_slot[sizeof(LPWSTR) + 1] == 0xcc);
    LPWSTR wbuf = NULL;
    memcpy(&wbuf, unaligned_w, sizeof(wbuf));
    CHECK(wbuf && wbuf[0] == L'P' && wbuf[4] == 0x00e9 && wbuf[5] == 0);
    char mb_out[16];
    LPSTR mb_ptr = mb_out;
    CHECK(wcs_to_mb(CP_UTF8, wbuf, 5, &mb_ptr, 0, FALSE) == 6);
    CHECK(wcs_to_mb(CP_UTF8, wbuf, 5, &mb_ptr, (int)sizeof(mb_out), FALSE) == 6);
    CHECK(memcmp(mb_out, src_utf8, 6) == 0);
    LPSTR mb_alloc = NULL;
    CHECK(wcs_to_mb(CP_UTF8, wbuf, 5, &mb_alloc, 0, TRUE) == 6);
    CHECK(mb_alloc && memcmp(mb_alloc, src_utf8, 7) == 0);
    CHECK(LocalFree(mb_alloc) == NULL && LocalFree(wbuf) == NULL);

    // 5. QuerySendMessage & IsThreadMessageQueueAttached (#2528)
    g_ready_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    g_stop_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(g_ready_event && g_stop_event);
    HANDLE worker = CreateThread(NULL, 0, worker_proc, NULL, 0, NULL);
    CHECK(worker && WaitForSingleObject(g_ready_event, 5000) == WAIT_OBJECT_0);
    CHECK(g_query_outside_ok == 1);
    CHECK(!is_attached(0) && !is_attached(g_worker_tid));
    CHECK(AttachThreadInput(GetCurrentThreadId(), g_worker_tid, TRUE));
    CHECK(is_attached(0) && is_attached(GetCurrentThreadId()) && is_attached(g_worker_tid));
    CHECK(SendMessageW(g_worker_hwnd, WM_PROBE_SEND, 0x11, 0x22) == 0x2244);
    CHECK(g_query_ok == 1);
    CHECK(AttachThreadInput(GetCurrentThreadId(), g_worker_tid, FALSE));
    CHECK(!is_attached(0) && !is_attached(g_worker_tid));
    SetEvent(g_stop_event);
    CHECK(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0);
    CloseHandle(worker);
    CloseHandle(g_ready_event);
    CloseHandle(g_stop_event);

    // 6. GetQueueStatusReadonly (#2541)
    CHECK(get_qs_ro(0xFFFFFFFFu) == 0 && GetLastError() == ERROR_INVALID_FLAGS);
    CHECK(PostThreadMessageW(GetCurrentThreadId(), WM_USER + 9, 1, 2));
    DWORD expected_qs = (QS_POSTMESSAGE << 16) | QS_POSTMESSAGE;
    CHECK(get_qs_ro(QS_POSTMESSAGE) == expected_qs);
    CHECK(get_qs_ro(QS_POSTMESSAGE) == expected_qs);
    CHECK(GetQueueStatus(QS_POSTMESSAGE) == expected_qs);
    CHECK(get_qs_ro(QS_POSTMESSAGE) == (QS_POSTMESSAGE << 16));
    MSG drained;
    CHECK(PeekMessageW(&drained, NULL, 0, 0, PM_REMOVE));

    // 7. GetDisplayAutoRotationPreferencesByProcessId (#2512)
    CHECK(set_rot_pref(3));
    BYTE rot_buf[12];
    memset(rot_buf, 0x77, sizeof(rot_buf));
    DWORD *pref_out = (DWORD *)(rot_buf + 1);
    BOOL *rot_out = (BOOL *)(rot_buf + 5);
    BOOL initial_rot = TRUE;
    memcpy(rot_out, &initial_rot, sizeof(initial_rot));
    DWORD pid = GetCurrentProcessId();
    CHECK(get_rot_pid(pid, pref_out, rot_out));
    DWORD got_pref = 0;
    BOOL got_rot = TRUE;
    memcpy(&got_pref, pref_out, sizeof(got_pref));
    memcpy(&got_rot, rot_out, sizeof(got_rot));
    CHECK(got_pref == 3 && got_rot == FALSE && rot_buf[0] == 0x77 && rot_buf[9] == 0x77);
    CHECK(!get_rot_pid(0, pref_out, rot_out) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!get_rot_pid(pid + 1, pref_out, rot_out) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(set_rot_pref(0));

    // 8. SetChildWindowNoActivate (#2005) & EnableMouseInPointerForWindow (#2656)
    HWND parent = CreateWindowExW(0, L"STATIC", L"", WS_POPUP, 0, 0, 100, 80, NULL, NULL, NULL, NULL);
    HWND child = CreateWindowExW(0, L"STATIC", L"", WS_CHILD, 2, 2, 40, 20, parent, NULL, NULL, NULL);
    CHECK(parent && child);
    CHECK(!set_child_noact(parent) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(SendMessageW(child, WM_MOUSEACTIVATE, (WPARAM)parent, 1) == MA_ACTIVATE);
    CHECK(set_child_noact(child));
    CHECK(SendMessageW(child, WM_MOUSEACTIVATE, (WPARAM)parent, 1) == MA_NOACTIVATE);
    CHECK(enable_mip_win(parent, TRUE) && enable_mip_win(parent, FALSE));
    CHECK(!enable_mip_win(NULL, TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(DestroyWindow(parent));

    // 9. DPI ordinals (#2703, #2706, #2709, #2710, #2715, #2716)
    DPI_AWARENESS_CONTEXT saved_dpi = set_thread_dpi(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
    HWND pm1 = CreateWindowExW(0, L"STATIC", L"", WS_POPUP, 0, 0, 80, 40, HWND_MESSAGE, NULL, NULL, NULL);
    set_thread_dpi(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    HWND pm2 = CreateWindowExW(0, L"STATIC", L"", WS_POPUP, 0, 0, 80, 40, HWND_MESSAGE, NULL, NULL, NULL);
    set_thread_dpi(DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED);
    HWND gdiw = CreateWindowExW(0, L"STATIC", L"", WS_POPUP, 0, 0, 80, 40, HWND_MESSAGE, NULL, NULL, NULL);
    set_thread_dpi(saved_dpi);
    CHECK(pm1 && pm2 && gdiw);
    CHECK(!is_nc_dpi(pm1) && enable_nc_dpi(pm1) && is_nc_dpi(pm1));
    CHECK(is_nc_dpi(pm2) && !is_nc_dpi(gdiw));
    HWND pm2_child = CreateWindowExW(0, L"STATIC", L"", WS_CHILD, 0, 0, 20, 10, pm2, NULL, NULL, NULL);
    CHECK(pm2_child && !is_nc_dpi(pm2_child));
    CHECK(!enable_nc_dpi(pm2_child) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(DestroyWindow(pm2_child));
    CHECK(!is_bcast_dpi(pm1) && enable_child_dpi(pm1, TRUE) && is_bcast_dpi(pm1));
    CHECK(is_bcast_dpi(pm2) && !is_bcast_dpi(gdiw));
    CHECK(!enable_gdi_dpi(pm1, TRUE) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!is_gdi_dpi(gdiw) && enable_gdi_dpi(gdiw, TRUE) && is_gdi_dpi(gdiw));
    CHECK(enable_gdi_dpi(gdiw, FALSE) && !is_gdi_dpi(gdiw));

    BYTE pt_buf[sizeof(POINT) + 4];
    memset(pt_buf, 0xee, sizeof(pt_buf));
    POINT *unaligned_pt = (POINT *)(pt_buf + 1);
    POINT orig_pt = { 120, -60 };
    memcpy(unaligned_pt, &orig_pt, sizeof(orig_pt));
    CHECK(log_to_phys_dpi(gdiw, unaligned_pt));
    CHECK(phys_to_log_dpi(gdiw, unaligned_pt));
    POINT back_pt;
    memcpy(&back_pt, unaligned_pt, sizeof(back_pt));
    CHECK(back_pt.x == 120 && back_pt.y == -60 && pt_buf[0] == 0xee && pt_buf[sizeof(POINT) + 1] == 0xee);
    CHECK(!log_to_phys_dpi(NULL, unaligned_pt) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!phys_to_log_dpi(gdiw, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(DestroyWindow(pm1) && DestroyWindow(pm2) && DestroyWindow(gdiw));
    puts("PASS desktop");
    return 0;
}
