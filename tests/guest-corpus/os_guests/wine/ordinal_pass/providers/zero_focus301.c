// Verified Win64 dynamic guest test for win32u::focus301:
//   - win32u!NtUserNotifyOverlayWindow
//   - win32u!NtUserMNDragOver (+ win32u!NtUserMNDragLeave integration)
//
// Retail Win64 PE/PDB evidence:
// - Windows 11 10.0.26100.863 win32kfull.sys + win32kfull.pdb (corroborated on
//   10.0.22000 & 10.0.19041 x64), win32u.dll, user32.dll + user32.pdb:
//   - NtUserNotifyOverlayWindow (0x2a2d00) -> _NotifyOverlayWindow (0x29c0b8):
//     ValidateHwnd (ERROR_INVALID_WINDOW_HANDLE=1400), per-window bit 0x10000
//     at tagWND+0x178 + session gcOverlays (session+0xe290), idempotent TRUE
//     preserving LastError, FixupOverlayWindowAttributes (0x29b4d4) ->
//     WCA_VIDEO_OVERLAY_ACTIVE (selector 14, 4-byte BOOL on top-level window),
//     SPI_GETDROPSHADOW (0x1024) forced FALSE while gcOverlays > 0
//     (EditionxxxSystemParametersInfoWorker 0x1e5259), WM_SETTINGCHANGE (0x1a)
//     wParam=SPI_SETDROPSHADOW (0x1025) lParam=0 broadcast on 0->1 and 1->0,
//     and FreeWindow_Phase3 (0x5d2ef) cleanup on destroy.
//   - NtUserMNDragOver (0x2a27a0) -> xxxMNDragOver
//     (0x2d5cd4) -> xxxMNUpdateDraggingInfo (0x2d6048) + xxxMNStartMenu
//     (0x18dead, MNS_DRAGDROP=0x20000000 -> fDragAndDrop) + user32!
//     tagMNIDROPTARGET::DragOver (0x8aad0): 8-byte POINT + 0x20-byte
//     MNDRAGOVERINFO with zeroed +0x04/+0x14 padding, MNGOF_TOPGAP (1),
//     MNGOF_BOTTOMGAP (2, increments uIndex), MNGOF_CROSSBOUNDARY (4, cleared
//     on repeat and across adjacent bottom(i)/top(i+1) gap boundary), reset by
//     NtUserMNDragLeave (0x2a2700), SEH probe faults return FALSE preserving
//     LastError.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef WM_SETTINGCHANGE
#define WM_SETTINGCHANGE 0x001Au
#endif
#ifndef WM_ENTERIDLE
#define WM_ENTERIDLE 0x0121u
#endif
#ifndef MSGF_MENU
#define MSGF_MENU 2u
#endif
#ifndef SPI_GETDROPSHADOW
#define SPI_GETDROPSHADOW 0x1024u
#endif
#ifndef SPI_SETDROPSHADOW
#define SPI_SETDROPSHADOW 0x1025u
#endif
#ifndef SM_CYDRAG
#define SM_CYDRAG 69
#endif
#ifndef MIM_STYLE
#define MIM_STYLE 0x00000010u
#endif
#ifndef MNS_DRAGDROP
#define MNS_DRAGDROP 0x20000000u
#endif
#ifndef MF_STRING
#define MF_STRING 0x00000000u
#endif
#ifndef TPM_LEFTALIGN
#define TPM_LEFTALIGN 0x0000u
#endif
#ifndef TPM_TOPALIGN
#define TPM_TOPALIGN 0x0000u
#endif
#ifndef TPM_RETURNCMD
#define TPM_RETURNCMD 0x0100u
#endif

#define WCA_VIDEO_OVERLAY_ACTIVE_LOCAL 14u

#define MNGOF_TOPGAP_LOCAL          0x00000001u
#define MNGOF_BOTTOMGAP_LOCAL       0x00000002u
#define MNGOF_CROSSBOUNDARY_LOCAL   0x00000004u
#define PAGE_STRIDE                 0x4000u

typedef struct {
    DWORD dwFlags;
    DWORD pad0;
    HMENU hmenu;
    UINT  uIndex;
    DWORD pad1;
    HWND  hwndNotify;
} MNDRAGOVERINFO_LOCAL;

_Static_assert(sizeof(MNDRAGOVERINFO_LOCAL) == 0x20, "Win64 MNDRAGOVERINFO must be 32 bytes");
_Static_assert(offsetof(MNDRAGOVERINFO_LOCAL, dwFlags) == 0x00, "dwFlags offset");
_Static_assert(offsetof(MNDRAGOVERINFO_LOCAL, pad0) == 0x04, "pad0 offset");
_Static_assert(offsetof(MNDRAGOVERINFO_LOCAL, hmenu) == 0x08, "hmenu offset");
_Static_assert(offsetof(MNDRAGOVERINFO_LOCAL, uIndex) == 0x10, "uIndex offset");
_Static_assert(offsetof(MNDRAGOVERINFO_LOCAL, pad1) == 0x14, "pad1 offset");
_Static_assert(offsetof(MNDRAGOVERINFO_LOCAL, hwndNotify) == 0x18, "hwndNotify offset");

typedef struct {
    DWORD  attrib;
    void  *pvData;
    SIZE_T cbData;
} WCA_DATA_LOCAL;

_Static_assert(sizeof(WCA_DATA_LOCAL) == 24, "Win64 WINDOWCOMPOSITIONATTRIBDATA must be 24 bytes");

typedef struct {
    DWORD     cbSize;
    DWORD     fMask;
    DWORD     dwStyle;
    UINT      cyMax;
    HBRUSH    hbrBack;
    DWORD     dwContextHelpID;
    ULONG_PTR dwMenuData;
} MENUINFO_LOCAL;

_Static_assert(sizeof(MENUINFO_LOCAL) == 40, "Win64 MENUINFO must be 40 bytes");

typedef BOOL    (WINAPI *PFN_NtUserNotifyOverlayWindow)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserMNDragOver)(const POINT *, void *);
typedef BOOL    (WINAPI *PFN_NtUserMNDragLeave)(void);
typedef BOOL    (WINAPI *PFN_NtUserGetWindowCompositionAttribute)(HWND, WCA_DATA_LOCAL *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef HWND    (WINAPI *PFN_SetParent)(HWND, HWND);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PFN_SystemParametersInfoW)(UINT, UINT, PVOID, UINT);
typedef int     (WINAPI *PFN_GetSystemMetrics)(int);
typedef HMENU   (WINAPI *PFN_CreatePopupMenu)(void);
typedef BOOL    (WINAPI *PFN_DestroyMenu)(HMENU);
typedef BOOL    (WINAPI *PFN_AppendMenuW)(HMENU, UINT, UINT_PTR, LPCWSTR);
typedef BOOL    (WINAPI *PFN_SetMenuInfo)(HMENU, const MENUINFO_LOCAL *);
typedef BOOL    (WINAPI *PFN_TrackPopupMenuEx)(HMENU, UINT, int, int, HWND, LPVOID);
typedef BOOL    (WINAPI *PFN_GetMenuItemRect)(HWND, HMENU, UINT, LPRECT);
typedef BOOL    (WINAPI *PFN_EndMenu)(void);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_NtUserNotifyOverlayWindow g_notify_overlay = NULL;
static PFN_NtUserMNDragOver g_mn_drag_over = NULL;
static PFN_NtUserMNDragLeave g_mn_drag_leave = NULL;
static PFN_GetMenuItemRect g_get_menu_item_rect = NULL;
static PFN_GetSystemMetrics g_get_system_metrics = NULL;
static PFN_SystemParametersInfoW g_spi_w = NULL;
static PFN_EndMenu g_end_menu = NULL;

// Overlay WM_SETTINGCHANGE tracking
static volatile uint32_t g_sc_count = 0;
static volatile WPARAM   g_sc_last_wp = 0;
static volatile LPARAM   g_sc_last_lp = -1;
static volatile DWORD    g_sc_observed_drop_shadow = 99u;
static volatile uint32_t g_sc_reenter_mode = 0;
static HWND              g_sc_reenter_hwnd = NULL;
static volatile int      g_cb_fail_line = 0;

// Menu drag-over callback state (exercised during WM_ENTERIDLE of TrackPopupMenuEx)
static HMENU             g_menu_active = NULL;
static int               g_menu_mode = 0; // 1 = non-dragdrop, 2 = dragdrop full test
static volatile int      g_menu_ran = 0;
static unsigned char    *g_guard_pages = NULL;

#define CB_CHECK(expr) do { if (!(expr)) { if (g_cb_fail_line == 0) g_cb_fail_line = __LINE__; if (g_end_menu) g_end_menu(); return 0; } } while (0)

static int query_wca_overlay(
    PFN_NtUserGetWindowCompositionAttribute pGetWca,
    HWND hwnd,
    DWORD *out_val)
{
    DWORD val = 0xDEADBEEFu;
    WCA_DATA_LOCAL data;
    data.attrib = WCA_VIDEO_OVERLAY_ACTIVE_LOCAL;
    data.pvData = &val;
    data.cbData = sizeof(val);
    BOOL ok = pGetWca(hwnd, &data);
    if (ok) {
        *out_val = val;
    }
    return ok ? 1 : 0;
}

static LRESULT CALLBACK focus301_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SETTINGCHANGE && wp == SPI_SETDROPSHADOW) {
        g_sc_count++;
        g_sc_last_wp = wp;
        g_sc_last_lp = lp;
        DWORD ds = 77u;
        if (g_spi_w && g_spi_w(SPI_GETDROPSHADOW, 0u, &ds, 0u)) {
            g_sc_observed_drop_shadow = ds;
        }
        if (g_sc_reenter_mode == 1u && g_sc_reenter_hwnd != NULL) {
            g_sc_reenter_mode = 0u;
            if (g_notify_overlay(g_sc_reenter_hwnd, FALSE) != TRUE) {
                if (g_cb_fail_line == 0) g_cb_fail_line = __LINE__;
            }
        }
        return 0;
    }

    if (msg == WM_ENTERIDLE && wp == MSGF_MENU && g_menu_mode != 0 && g_menu_active != NULL) {
        int mode = g_menu_mode;
        g_menu_mode = 0;

        RECT rc0, rc1, rc2;
        memset(&rc0, 0, sizeof(rc0));
        memset(&rc1, 0, sizeof(rc1));
        memset(&rc2, 0, sizeof(rc2));
        CB_CHECK(g_get_menu_item_rect(hwnd, g_menu_active, 0u, &rc0) == TRUE);
        CB_CHECK(g_get_menu_item_rect(hwnd, g_menu_active, 1u, &rc1) == TRUE);
        CB_CHECK(g_get_menu_item_rect(hwnd, g_menu_active, 2u, &rc2) == TRUE);
        CB_CHECK(rc0.right > rc0.left && rc0.bottom > rc0.top);
        CB_CHECK(rc1.top >= rc0.bottom - 1 && rc1.bottom > rc1.top);

        int mid_x = rc0.left + (rc0.right - rc0.left) / 2;
        int cy_drag = g_get_system_metrics(SM_CYDRAG);
        if (cy_drag < 1) cy_drag = 1;

        if (mode == 1) {
            // Non-MNS_DRAGDROP popup menu must return FALSE and leave output untouched.
            POINT pt = { mid_x, rc0.top + (rc0.bottom - rc0.top) / 2 };
            unsigned char raw[sizeof(MNDRAGOVERINFO_LOCAL)];
            memset(raw, 0xCC, sizeof(raw));
            SetLastError(0x3011u);
            CB_CHECK(g_mn_drag_over(&pt, raw) == FALSE);
            CB_CHECK(GetLastError() == 0x3011u);
            for (size_t i = 0; i < sizeof(raw); ++i) {
                CB_CHECK(raw[i] == 0xCCu);
            }
            CB_CHECK(g_end_menu() == TRUE);
            g_menu_ran = 1;
            return 0;
        }

        if (mode == 2) {
            MNDRAGOVERINFO_LOCAL info;
            POINT pt;

            // 1. Item 0 top gap -> TOPGAP | CROSSBOUNDARY, uIndex = 0, padding zeroed.
            pt.x = mid_x;
            pt.y = rc0.top + 1;
            memset(&info, 0xCC, sizeof(info));
            SetLastError(0x3012u);
            CB_CHECK(g_mn_drag_over(&pt, &info) == TRUE);
            CB_CHECK(GetLastError() == 0x3012u);
            CB_CHECK(info.dwFlags == (MNGOF_TOPGAP_LOCAL | MNGOF_CROSSBOUNDARY_LOCAL));
            CB_CHECK(info.pad0 == 0u);
            CB_CHECK(info.hmenu == g_menu_active);
            CB_CHECK(info.uIndex == 0u);
            CB_CHECK(info.pad1 == 0u);
            CB_CHECK(info.hwndNotify == hwnd);

            // 2. Repeat in item 0 top gap -> CROSSBOUNDARY cleared.
            pt.x = mid_x + 2;
            pt.y = rc0.top + 1;
            CB_CHECK(g_mn_drag_over(&pt, &info) == TRUE);
            CB_CHECK(info.dwFlags == MNGOF_TOPGAP_LOCAL);
            CB_CHECK(info.uIndex == 0u);

            // 3. Middle of item 0 (if tall enough outside top/bottom cy_drag gaps).
            if (rc0.bottom - rc0.top > cy_drag * 2 + 2) {
                pt.x = mid_x;
                pt.y = rc0.top + (rc0.bottom - rc0.top) / 2;
                CB_CHECK(g_mn_drag_over(&pt, &info) == TRUE);
                CB_CHECK(info.dwFlags == MNGOF_CROSSBOUNDARY_LOCAL);
                CB_CHECK(info.uIndex == 0u);
            }

            // 4. Bottom gap of item 0 -> BOTTOMGAP | CROSSBOUNDARY, uIndex incremented to 1.
            pt.x = mid_x;
            pt.y = rc0.bottom - 1;
            CB_CHECK(g_mn_drag_over(&pt, &info) == TRUE);
            CB_CHECK(info.dwFlags == (MNGOF_BOTTOMGAP_LOCAL | MNGOF_CROSSBOUNDARY_LOCAL));
            CB_CHECK(info.uIndex == 1u);

            // 5. Adjacent top gap of item 1 -> same insertion boundary (NO CROSSBOUNDARY), uIndex = 1.
            pt.x = mid_x;
            pt.y = rc1.top + 1;
            CB_CHECK(g_mn_drag_over(&pt, &info) == TRUE);
            CB_CHECK(info.dwFlags == MNGOF_TOPGAP_LOCAL);
            CB_CHECK(info.uIndex == 1u);

            // 6. Back to bottom gap of item 0 -> STILL same insertion boundary (NO CROSSBOUNDARY).
            pt.x = mid_x;
            pt.y = rc0.bottom - 1;
            CB_CHECK(g_mn_drag_over(&pt, &info) == TRUE);
            CB_CHECK(info.dwFlags == MNGOF_BOTTOMGAP_LOCAL);
            CB_CHECK(info.uIndex == 1u);

            // 7. NtUserMNDragLeave resets cached drag boundary -> next call sets CROSSBOUNDARY.
            CB_CHECK(g_mn_drag_leave() == TRUE);
            CB_CHECK(g_mn_drag_over(&pt, &info) == TRUE);
            CB_CHECK(info.dwFlags == (MNGOF_BOTTOMGAP_LOCAL | MNGOF_CROSSBOUNDARY_LOCAL));
            CB_CHECK(info.uIndex == 1u);

            // 8. Unaligned guest POINT and MNDRAGOVERINFO buffers.
            unsigned char unaligned[64];
            memset(unaligned, 0xEE, sizeof(unaligned));
            POINT pt2 = { mid_x, rc2.top + 1 };
            memcpy(unaligned + 1, &pt2, sizeof(pt2));
            CB_CHECK(g_mn_drag_over((const POINT *)(unaligned + 1), unaligned + 11) == TRUE);
            MNDRAGOVERINFO_LOCAL uinfo;
            memcpy(&uinfo, unaligned + 11, sizeof(uinfo));
            CB_CHECK(uinfo.dwFlags == (MNGOF_TOPGAP_LOCAL | MNGOF_CROSSBOUNDARY_LOCAL));
            CB_CHECK(uinfo.pad0 == 0u);
            CB_CHECK(uinfo.hmenu == g_menu_active);
            CB_CHECK(uinfo.uIndex == 2u);
            CB_CHECK(uinfo.pad1 == 0u);
            CB_CHECK(uinfo.hwndNotify == hwnd);

            // 9. Outside popup bounds -> FALSE without modifying output buffer.
            unsigned char sentinel[sizeof(MNDRAGOVERINFO_LOCAL)];
            memset(sentinel, 0xA5, sizeof(sentinel));
            POINT outside = { -500, -500 };
            CB_CHECK(g_mn_drag_over(&outside, sentinel) == FALSE);
            for (size_t i = 0; i < sizeof(sentinel); ++i) {
                CB_CHECK(sentinel[i] == 0xA5u);
            }

            // 10. Invalid / NULL / straddling 0x4000 boundary / PAGE_READONLY buffers preserve
            //     LastError and do not mutate cached drag-boundary state before hit-testing.
            CB_CHECK(g_mn_drag_leave() == TRUE);
            SetLastError(0x3019u);
            CB_CHECK(g_mn_drag_over(NULL, &info) == FALSE);
            CB_CHECK(GetLastError() == 0x3019u);
            CB_CHECK(g_mn_drag_over(&pt2, NULL) == FALSE);
            CB_CHECK(GetLastError() == 0x3019u);
            if (g_guard_pages != NULL) {
                CB_CHECK(g_mn_drag_over((const POINT *)(g_guard_pages + (PAGE_STRIDE - 4u)), &info) == FALSE);
                CB_CHECK(GetLastError() == 0x3019u);
                CB_CHECK(g_mn_drag_over(&pt2, g_guard_pages + (PAGE_STRIDE - 16u)) == FALSE);
                CB_CHECK(GetLastError() == 0x3019u);
                DWORD old_prot = 0u;
                CB_CHECK(VirtualProtect(g_guard_pages, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
                SetLastError(0x301Au);
                CB_CHECK(g_mn_drag_over(&pt2, g_guard_pages) == FALSE);
                CB_CHECK(GetLastError() == 0x301Au);
                CB_CHECK(VirtualProtect(g_guard_pages, PAGE_STRIDE, PAGE_READWRITE, &old_prot) == TRUE);
            }
            CB_CHECK(g_mn_drag_over(&pt2, &info) == TRUE);
            CB_CHECK(info.dwFlags == (MNGOF_TOPGAP_LOCAL | MNGOF_CROSSBOUNDARY_LOCAL));
            CB_CHECK(info.uIndex == 2u);

            // 11. EndMenu ends drag session -> subsequent NtUserMNDragOver returns FALSE.
            CB_CHECK(g_end_menu() == TRUE);
            CB_CHECK(g_mn_drag_over(&pt2, &info) == FALSE);

            g_menu_ran = 2;
            return 0;
        }
    }

    return g_def_wndproc(hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE win32u = LoadLibraryA("win32u.dll");
    HMODULE user32 = LoadLibraryA("user32.dll");
    CHECK(win32u != NULL && user32 != NULL);

    BIND(win32u, NtUserNotifyOverlayWindow, PFN_NtUserNotifyOverlayWindow);
    BIND(win32u, NtUserMNDragOver, PFN_NtUserMNDragOver);
    BIND(win32u, NtUserMNDragLeave, PFN_NtUserMNDragLeave);
    BIND(win32u, NtUserGetWindowCompositionAttribute, PFN_NtUserGetWindowCompositionAttribute);

    BIND(user32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(user32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, SetParent, PFN_SetParent);
    BIND(user32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(user32, SystemParametersInfoW, PFN_SystemParametersInfoW);
    BIND(user32, GetSystemMetrics, PFN_GetSystemMetrics);
    BIND(user32, CreatePopupMenu, PFN_CreatePopupMenu);
    BIND(user32, DestroyMenu, PFN_DestroyMenu);
    BIND(user32, AppendMenuW, PFN_AppendMenuW);
    BIND(user32, SetMenuInfo, PFN_SetMenuInfo);
    BIND(user32, TrackPopupMenuEx, PFN_TrackPopupMenuEx);
    BIND(user32, GetMenuItemRect, PFN_GetMenuItemRect);
    BIND(user32, EndMenu, PFN_EndMenu);

    g_def_wndproc = pDefWindowProcW;
    g_notify_overlay = pNtUserNotifyOverlayWindow;
    g_mn_drag_over = pNtUserMNDragOver;
    g_mn_drag_leave = pNtUserMNDragLeave;
    g_get_menu_item_rect = pGetMenuItemRect;
    g_get_system_metrics = pGetSystemMetrics;
    g_spi_w = pSystemParametersInfoW;
    g_end_menu = pEndMenu;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    static const WCHAR kClass[] = L"ZeroFocus301TestWnd";

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = focus301_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    // =========================================================================
    // Part A: NtUserNotifyOverlayWindow
    // =========================================================================

    // 1. Invalid, NULL, and desktop handles fail with ERROR_INVALID_WINDOW_HANDLE.
    SetLastError(0);
    CHECK(pNtUserNotifyOverlayWindow(NULL, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(pNtUserNotifyOverlayWindow((HWND)(uintptr_t)0xDEADu, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    HWND desktop = pGetDesktopWindow();
    SetLastError(0);
    CHECK(pNtUserNotifyOverlayWindow(desktop, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    HWND top_a = pCreateWindowExW(
        0u, kClass, L"TopA", WS_OVERLAPPEDWINDOW,
        32, 32, 240, 180, NULL, NULL, hinst, NULL);
    HWND top_b = pCreateWindowExW(
        0u, kClass, L"TopB", WS_OVERLAPPEDWINDOW,
        300, 32, 240, 180, NULL, NULL, hinst, NULL);
    HWND child_a = pCreateWindowExW(
        0u, kClass, L"ChildA", WS_CHILD,
        8, 8, 80, 60, top_a, NULL, hinst, NULL);
    CHECK(top_a != NULL && top_b != NULL && child_a != NULL);

    DWORD ds = 0u;
    DWORD wca_val = 99u;
    CHECK(pSystemParametersInfoW(SPI_GETDROPSHADOW, 0u, &ds, 0u) == TRUE && ds == 1u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_a, &wca_val) && wca_val == 0u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_b, &wca_val) && wca_val == 0u);
    // Child windows are rejected by retail NtUserGetWindowCompositionAttribute for selector 14.
    SetLastError(0);
    CHECK(!query_wca_overlay(pNtUserGetWindowCompositionAttribute, child_a, &wca_val));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // 2. Disabling a non-overlay window is an idempotent no-op preserving LastError.
    g_sc_count = 0u;
    SetLastError(0x1234u);
    CHECK(pNtUserNotifyOverlayWindow(top_a, FALSE) == TRUE);
    CHECK(GetLastError() == 0x1234u);
    CHECK(g_sc_count == 0u);

    // 3. 0 -> 1 enable broadcasts WM_SETTINGCHANGE(SPI_SETDROPSHADOW, 0),
    //    suppresses SPI_GETDROPSHADOW, sets WCA_VIDEO_OVERLAY_ACTIVE on top_a.
    SetLastError(0x2345u);
    CHECK(pNtUserNotifyOverlayWindow(top_a, TRUE) == TRUE);
    CHECK(GetLastError() == 0x2345u);
    uint32_t count_on = g_sc_count;
    CHECK(count_on >= 2u);
    CHECK(g_sc_last_wp == SPI_SETDROPSHADOW);
    CHECK(g_sc_last_lp == 0);
    CHECK(g_sc_observed_drop_shadow == 0u);
    CHECK(pSystemParametersInfoW(SPI_GETDROPSHADOW, 0u, &ds, 0u) == TRUE && ds == 0u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_a, &wca_val) && wca_val == 1u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_b, &wca_val) && wca_val == 0u);

    // 4. Repeat enable on top_a is idempotent (no extra broadcast).
    CHECK(pNtUserNotifyOverlayWindow(top_a, 5) == TRUE);
    CHECK(g_sc_count == count_on);

    // 5. 1 -> 2 enable on child_a: no extra broadcast.
    CHECK(pNtUserNotifyOverlayWindow(child_a, TRUE) == TRUE);
    CHECK(g_sc_count == count_on);

    // 6. 2 -> 1 disable on top_a: no extra broadcast, SPI_GETDROPSHADOW stays 0,
    //    top_a STILL reports WCA_VIDEO_OVERLAY_ACTIVE == 1 because child_a is active.
    CHECK(pNtUserNotifyOverlayWindow(top_a, FALSE) == TRUE);
    CHECK(g_sc_count == count_on);
    CHECK(pSystemParametersInfoW(SPI_GETDROPSHADOW, 0u, &ds, 0u) == TRUE && ds == 0u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_a, &wca_val) && wca_val == 1u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_b, &wca_val) && wca_val == 0u);

    // 7. Reparenting child_a from top_a to top_b transfers WCA_VIDEO_OVERLAY_ACTIVE.
    CHECK(pSetParent(child_a, top_b) == top_a);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_a, &wca_val) && wca_val == 0u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_b, &wca_val) && wca_val == 1u);

    // 8. Destroying child_a drops gcOverlays 1 -> 0, broadcasts, and restores SPI_GETDROPSHADOW.
    CHECK(pDestroyWindow(child_a) == TRUE);
    CHECK(g_sc_count > count_on);
    CHECK(g_sc_observed_drop_shadow == 1u);
    CHECK(pSystemParametersInfoW(SPI_GETDROPSHADOW, 0u, &ds, 0u) == TRUE && ds == 1u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_b, &wca_val) && wca_val == 0u);

    SetLastError(0);
    CHECK(pNtUserNotifyOverlayWindow(child_a, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // 9. Re-entrant disable inside WM_SETTINGCHANGE stays deadlock-free.
    g_cb_fail_line = 0;
    g_sc_reenter_hwnd = top_a;
    g_sc_reenter_mode = 1u;
    CHECK(pNtUserNotifyOverlayWindow(top_a, TRUE) == TRUE);
    CHECK(g_cb_fail_line == 0);
    CHECK(pSystemParametersInfoW(SPI_GETDROPSHADOW, 0u, &ds, 0u) == TRUE && ds == 1u);
    CHECK(query_wca_overlay(pNtUserGetWindowCompositionAttribute, top_a, &wca_val) && wca_val == 0u);

    // =========================================================================
    // Part B: NtUserMNDragOver + NtUserMNDragLeave via TrackPopupMenuEx
    // =========================================================================

    // 1. Outside active menu tracking -> FALSE, output untouched, LastError preserved.
    {
        POINT pt = { 50, 50 };
        unsigned char raw[sizeof(MNDRAGOVERINFO_LOCAL)];
        memset(raw, 0xCC, sizeof(raw));
        SetLastError(0x3010u);
        CHECK(pNtUserMNDragOver(&pt, raw) == FALSE);
        CHECK(GetLastError() == 0x3010u);
        for (size_t i = 0; i < sizeof(raw); ++i) {
            CHECK(raw[i] == 0xCCu);
        }
    }

    // Allocate 0x8000 bytes (0x4000 RW + 0x4000 NOACCESS) for straddling/RO guest probe tests.
    g_guard_pages = (unsigned char *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(g_guard_pages != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(g_guard_pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // 2. Non-MNS_DRAGDROP popup menu -> NtUserMNDragOver returns FALSE inside WM_ENTERIDLE.
    HMENU plain_menu = pCreatePopupMenu();
    CHECK(plain_menu != NULL);
    CHECK(pAppendMenuW(plain_menu, MF_STRING, 101u, L"Alpha") == TRUE);
    CHECK(pAppendMenuW(plain_menu, MF_STRING, 102u, L"Beta") == TRUE);
    CHECK(pAppendMenuW(plain_menu, MF_STRING, 103u, L"Gamma") == TRUE);

    g_cb_fail_line = 0;
    g_menu_ran = 0;
    g_menu_active = plain_menu;
    g_menu_mode = 1;
    (void)pTrackPopupMenuEx(plain_menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD, 40, 40, top_a, NULL);
    CHECK(g_cb_fail_line == 0);
    CHECK(g_menu_ran == 1);
    CHECK(pDestroyMenu(plain_menu) == TRUE);

    // 3. MNS_DRAGDROP popup menu -> full gap, cross-boundary, leave, unaligned, and probe checks.
    HMENU drag_menu = pCreatePopupMenu();
    CHECK(drag_menu != NULL);
    CHECK(pAppendMenuW(drag_menu, MF_STRING, 201u, L"First Item") == TRUE);
    CHECK(pAppendMenuW(drag_menu, MF_STRING, 202u, L"Second Item") == TRUE);
    CHECK(pAppendMenuW(drag_menu, MF_STRING, 203u, L"Third Item") == TRUE);

    MENUINFO_LOCAL mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = (DWORD)sizeof(mi);
    mi.fMask = MIM_STYLE;
    mi.dwStyle = MNS_DRAGDROP;
    CHECK(pSetMenuInfo(drag_menu, &mi) == TRUE);

    g_cb_fail_line = 0;
    g_menu_ran = 0;
    g_menu_active = drag_menu;
    g_menu_mode = 2;
    (void)pTrackPopupMenuEx(drag_menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD, 40, 40, top_a, NULL);
    CHECK(g_cb_fail_line == 0);
    CHECK(g_menu_ran == 2);
    CHECK(pDestroyMenu(drag_menu) == TRUE);

    // 4. After TrackPopupMenuEx exits, NtUserMNDragOver returns FALSE again.
    {
        POINT pt = { 50, 50 };
        MNDRAGOVERINFO_LOCAL info;
        CHECK(pNtUserMNDragOver(&pt, &info) == FALSE);
    }

    CHECK(VirtualFree(g_guard_pages, 0u, MEM_RELEASE) == TRUE);
    g_guard_pages = NULL;
    CHECK(pDestroyWindow(top_b) == TRUE);
    CHECK(pDestroyWindow(top_a) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_focus301");
    return 0;
}
