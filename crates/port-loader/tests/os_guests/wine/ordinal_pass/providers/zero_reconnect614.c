// Dynamic Win64 guest test for mpr.dll ordinals #5, #6, #7 (reconnect614).
//
// Verified against static AMD64 Windows mpr.dll and mprext.dll (+ mprext.pdb):
//   - #5 ShowReconnectDialog(HWND hWnd, PARAMETERS *Params) -> DWORD
//       Forwards to mprext.dll!ShowReconnectDialogWorker:
//       runs modal DialogBoxParamW(hDLL, 0x1b67, hWnd, ShowReconnectDlgProc, Params).
//       On -1: signals *(HANDLE*)(Params + 0x10) and returns GetLastError().
//       On 0x4c7 (1223, ERROR_CANCELLED): writes 1223 to *(DWORD*)(Params + 0x28)
//       and returns 1223. On 0 (closed via #6): leaves +0x28 intact and returns 0.
//   - #6 ShowReconnectDialogEnd(PARAMETERS *Params) -> void
//       Forwards to mprext.dll!ShowReconnectDialogEndWorker:
//       calls EndDialog(*(HWND*)(Params + 0x00), 0).
//   - #7 ShowReconnectDialogUI(PARAMETERS *Params, WCHAR *pszResource) -> void
//       Forwards to mprext.dll!ShowReconnectDialogUIWorker:
//       calls PostMessageW(*(HWND*)(Params + 0x00), 0x4c8, (WPARAM)pszResource, 0).
//   - ShowReconnectDlgProc:
//       WM_INITDIALOG (0x110): stores hDlg at Params+0x00, calls SetEvent(Params+0x08).
//       WM_COMMAND (0x111): LOWORD(wParam) == IDCANCEL (2) -> EndDialog(hDlg, 1223);
//       other command IDs ignored (returns FALSE).
//       0x4c8 (SHOW_CONNECTION): calls SetDlgItemTextW(hDlg, 0x1b68, (LPCWSTR)wParam).
//
// Exercises:
//   - Ordinal #5/#6/#7 resolution in builtin mpr.dll (user32 + kernel32 only)
//   - Guard-page (0x4000 PAGE_NOACCESS), read-only, truncated, NULL, and headless (1459) checks
//   - Same-thread WH_CALLWNDPROC real guest modal observation with watchdog timer (no hangs):
//       * valid ready event (+0x08), published HWND (+0x00), posted 0x4c8 updating
//         control 0x1b68 (via #7 and direct PostMessageW), then #6 closure returning 0
//       * separate IDCANCEL (BM_CLICK and WM_COMMAND) writing 1223 to +0x28 and returning 1223
//       * caller PARAMETERS storage 0x48 bytes (exact-fit at guard page and odd +1 unaligned)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_SUCCESS                          0u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_INVALID_ADDRESS                  487u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_CANCELLED                        1223u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_WH_CALLWNDPROC                         4
#define G_GWL_STYLE                              (-16)
#define G_WM_DESTROY                             0x0002u
#define G_WM_SETTEXT                             0x000Cu
#define G_WM_WINDOWPOSCHANGED                    0x0047u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u
#define G_WM_SHOW_CONNECTION                     0x04C8u
#define G_IDC_NETPATH                            0x1B68

#define G_PARAMETERS_SIZE                        0x48u
#define G_OFF_HWND                               0x00u
#define G_OFF_READY_EVENT                        0x08u
#define G_OFF_FAIL_EVENT                         0x10u
#define G_OFF_STATUS                             0x28u

#define G_STATUS_SENTINEL                        0x13572468u
#define G_WATCHDOG_TIMER_ID                      0x6141u
#define G_WATCHDOG_RESULT                        0x7FFFu
#define G_ABORT_RESULT                           0x7FFEu

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

typedef struct {
    HWND   hDlg;
    HANDLE hEventReady;
    HANDLE hEventFail;
    BYTE   _mid[0x10];
    DWORD  dwStatus;
    BYTE   _tail[0x1c];
} G_PARAMETERS;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");
_Static_assert(sizeof(G_PARAMETERS) == G_PARAMETERS_SIZE, "PARAMETERS size");
_Static_assert(offsetof(G_PARAMETERS, hDlg) == G_OFF_HWND, "hDlg offset");
_Static_assert(offsetof(G_PARAMETERS, hEventReady) == G_OFF_READY_EVENT, "hEventReady offset");
_Static_assert(offsetof(G_PARAMETERS, hEventFail) == G_OFF_FAIL_EVENT, "hEventFail offset");
_Static_assert(offsetof(G_PARAMETERS, dwStatus) == G_OFF_STATUS, "dwStatus offset");

typedef DWORD (WINAPI *fn_ShowReconnectDialog)(HWND, void *);
typedef void  (WINAPI *fn_ShowReconnectDialogEnd)(void *);
typedef void  (WINAPI *fn_ShowReconnectDialogUI)(void *, WCHAR *);

typedef void    (CALLBACK *fn_TimerProc)(HWND, UINT, UINT_PTR, DWORD);
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef LONG    (WINAPI *fn_GetWindowLongW)(HWND, int);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL     (WINAPI *fn_DestroyWindow)(HWND);
typedef BOOL     (WINAPI *fn_EndDialog)(HWND, INT_PTR);
typedef UINT_PTR (WINAPI *fn_SetTimer)(HWND, UINT_PTR, UINT, fn_TimerProc);
typedef BOOL     (WINAPI *fn_KillTimer)(HWND, UINT_PTR);

static fn_ShowReconnectDialogEnd g_ShowReconnectDialogEnd = NULL;
static fn_ShowReconnectDialogUI  g_ShowReconnectDialogUI  = NULL;

static fn_CallNextHookEx         g_CallNextHookEx         = NULL;
static fn_GetDlgItem             g_GetDlgItem             = NULL;
static fn_GetWindowTextW         g_GetWindowTextW         = NULL;
static fn_GetWindowLongW         g_GetWindowLongW         = NULL;
static fn_PostMessageW           g_PostMessageW           = NULL;
static fn_IsWindowEnabled        g_IsWindowEnabled        = NULL;
static fn_IsWindowVisible        g_IsWindowVisible        = NULL;
static fn_EndDialog              g_EndDialog              = NULL;
static fn_SetTimer               g_SetTimer               = NULL;
static fn_KillTimer              g_KillTimer              = NULL;

enum {
    MODE_IDLE           = 0,
    MODE_UI_THEN_END    = 1,
    MODE_DIRECT_4C8_END = 2,
    MODE_CANCEL_CLICK   = 3,
    MODE_CANCEL_COMMAND = 4
};

enum {
    PHASE_WAIT_READY = 0,
    PHASE_WAIT_UI_1  = 1,
    PHASE_WAIT_UI_2  = 2,
    PHASE_DONE       = 3
};

static WCHAR g_text_alpha[]  = L"\\\\srv614\\share_alpha";
static WCHAR g_text_beta[]   = L"\\\\srv614\\share_beta";
static WCHAR g_text_direct[] = L"\\\\srv614\\direct_4c8";

static volatile int  g_mode                   = MODE_IDLE;
static volatile int  g_phase                  = PHASE_DONE;
static volatile BOOL g_watchdog_fired         = FALSE;
static int           g_fire_count             = 0;
static int           g_settext_count          = 0;
static int           g_unexpected_dialogs     = 0;
static HWND          g_last_unexpected_dlg    = NULL;

static HWND          g_owner_hwnd             = NULL;
static HWND          g_owner_check            = NULL;
static void         *g_active_params          = NULL;
static HANDLE        g_active_ready_event     = NULL;
static HANDLE        g_active_fail_event      = NULL;
static WCHAR        *g_active_text_1          = NULL;
static WCHAR        *g_active_text_2          = NULL;

static HWND          g_cap_hdlg               = NULL;
static HWND          g_cap_published_hwnd     = NULL;
static HWND          g_cap_ctrl               = NULL;
static HWND          g_cap_cancel             = NULL;
static BOOL          g_cap_missing_ctrl       = FALSE;
static BOOL          g_cap_ready_signaled     = FALSE;
static BOOL          g_cap_fail_signaled      = FALSE;
static BOOL          g_cap_owner_disabled     = FALSE;
static BOOL          g_cap_async_after_ui     = FALSE;
static WCHAR         g_cap_settext_1[256];
static WCHAR         g_cap_settext_2[256];
static WCHAR         g_cap_ctrl_after_1[256];

static HWND read_hwnd_at(const void *base, size_t off) {
    HWND v = NULL;
    memcpy(&v, (const BYTE *)base + off, sizeof(v));
    return v;
}

static DWORD read_dword_at(const void *base, size_t off) {
    DWORD v = 0;
    memcpy(&v, (const BYTE *)base + off, sizeof(v));
    return v;
}

static void write_hwnd_at(void *base, size_t off, HWND v) {
    memcpy((BYTE *)base + off, &v, sizeof(v));
}

static void write_handle_at(void *base, size_t off, HANDLE v) {
    memcpy((BYTE *)base + off, &v, sizeof(v));
}

static void write_dword_at(void *base, size_t off, DWORD v) {
    memcpy((BYTE *)base + off, &v, sizeof(v));
}

static int is_ptr_error(DWORD rc) {
    return rc == G_ERROR_INVALID_PARAMETER ||
           rc == G_ERROR_INVALID_ADDRESS ||
           rc == G_ERROR_NOACCESS;
}

static void init_params_buf(void *buf, HANDLE ready_ev, HANDLE fail_ev, DWORD status) {
    memset(buf, 0, G_PARAMETERS_SIZE);
    write_hwnd_at(buf, G_OFF_HWND, NULL);
    write_handle_at(buf, G_OFF_READY_EVENT, ready_ev);
    write_handle_at(buf, G_OFF_FAIL_EVENT, fail_ev);
    write_dword_at(buf, G_OFF_STATUS, status);
}

static void arm_idle(void) {
    g_mode                 = MODE_IDLE;
    g_phase                = PHASE_DONE;
    g_watchdog_fired       = FALSE;
    g_fire_count           = 0;
    g_settext_count        = 0;
    g_unexpected_dialogs   = 0;
    g_last_unexpected_dlg  = NULL;
    g_owner_check          = NULL;
    g_active_params        = NULL;
    g_active_ready_event   = NULL;
    g_active_fail_event    = NULL;
    g_active_text_1        = NULL;
    g_active_text_2        = NULL;
    g_cap_hdlg             = NULL;
    g_cap_published_hwnd   = NULL;
    g_cap_ctrl             = NULL;
    g_cap_cancel           = NULL;
    g_cap_missing_ctrl     = FALSE;
    g_cap_ready_signaled   = FALSE;
    g_cap_fail_signaled    = FALSE;
    g_cap_owner_disabled   = FALSE;
    g_cap_async_after_ui   = FALSE;
    g_cap_settext_1[0]     = 0;
    g_cap_settext_2[0]     = 0;
    g_cap_ctrl_after_1[0]  = 0;
}

static void arm_case(
    int mode,
    HWND owner_check,
    void *params,
    HANDLE ready_ev,
    HANDLE fail_ev,
    WCHAR *text_1,
    WCHAR *text_2
) {
    arm_idle();
    g_owner_check        = owner_check;
    g_active_params      = params;
    g_active_ready_event = ready_ev;
    g_active_fail_event  = fail_ev;
    g_active_text_1      = text_1;
    g_active_text_2      = text_2;
    g_phase              = PHASE_WAIT_READY;
    g_mode               = mode;
}

static void CALLBACK watchdog_timer_proc(HWND hwnd, UINT msg, UINT_PTR id, DWORD tick) {
    (void)msg;
    (void)tick;
    g_watchdog_fired = TRUE;
    g_KillTimer(hwnd, id);
    g_EndDialog(hwnd, G_WATCHDOG_RESULT);
}

static void copy_lparam_text(LPARAM lp, WCHAR dst[256]) {
    dst[0] = 0;
    const WCHAR *src = (const WCHAR *)(uintptr_t)lp;
    if (src != NULL) {
        wcsncpy(dst, src, 255);
        dst[255] = 0;
    }
}

static LRESULT CALLBACK guest_reconnect_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;

        if (cwp->message == G_WM_DESTROY && g_cap_hdlg != NULL && cwp->hwnd == g_cap_hdlg) {
            g_KillTimer(g_cap_hdlg, G_WATCHDOG_TIMER_ID);
        } else if (g_cap_ctrl != NULL && cwp->hwnd == g_cap_ctrl && cwp->message == G_WM_SETTEXT) {
            if (g_phase == PHASE_WAIT_UI_1) {
                copy_lparam_text(cwp->lParam, g_cap_settext_1);
                g_settext_count++;
                g_phase = PHASE_WAIT_UI_2;
            } else if (g_phase == PHASE_WAIT_UI_2) {
                /* Read control 0x1b68 text committed by the first posted 0x4c8. */
                g_cap_ctrl_after_1[0] = 0;
                g_GetWindowTextW(g_cap_ctrl, g_cap_ctrl_after_1, 255);
                copy_lparam_text(cwp->lParam, g_cap_settext_2);
                g_settext_count++;
                g_phase = PHASE_DONE;
                g_KillTimer(g_cap_hdlg, G_WATCHDOG_TIMER_ID);
                g_ShowReconnectDialogEnd(g_active_params);
            }
        } else if (cwp->message == G_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            if (hdlg != NULL && hdlg != g_owner_hwnd &&
                (g_GetWindowLongW(hdlg, G_GWL_STYLE) & (LONG)WS_CHILD) == 0) {
                if (g_mode != MODE_IDLE && g_phase == PHASE_WAIT_READY) {
                    g_fire_count++;
                    g_cap_hdlg = hdlg;
                    g_cap_ctrl = g_GetDlgItem(hdlg, G_IDC_NETPATH);
                    g_cap_cancel = g_GetDlgItem(hdlg, IDCANCEL);
                    g_cap_published_hwnd = read_hwnd_at(g_active_params, G_OFF_HWND);
                    g_cap_ready_signaled =
                        (WaitForSingleObject(g_active_ready_event, 0u) == WAIT_OBJECT_0);
                    g_cap_fail_signaled =
                        (WaitForSingleObject(g_active_fail_event, 0u) == WAIT_OBJECT_0);
                    if (g_owner_check != NULL) {
                        g_cap_owner_disabled = !g_IsWindowEnabled(g_owner_check);
                    }

                    if (g_cap_ctrl == NULL || g_cap_cancel == NULL || g_cap_published_hwnd != hdlg) {
                        g_cap_missing_ctrl = (g_cap_ctrl == NULL || g_cap_cancel == NULL);
                        g_phase = PHASE_DONE;
                        g_EndDialog(hdlg, G_ABORT_RESULT);
                    } else {
                        g_SetTimer(hdlg, G_WATCHDOG_TIMER_ID, 500u, watchdog_timer_proc);
                        if (g_mode == MODE_UI_THEN_END) {
                            g_phase = PHASE_WAIT_UI_1;
                            g_ShowReconnectDialogUI(g_active_params, g_active_text_1);
                            /* #7 must post 0x4c8 asynchronously rather than sending WM_SETTEXT synchronously. */
                            g_cap_async_after_ui = (g_settext_count == 0);
                            g_ShowReconnectDialogUI(g_active_params, g_active_text_2);
                        } else if (g_mode == MODE_DIRECT_4C8_END) {
                            g_phase = PHASE_WAIT_UI_1;
                            g_PostMessageW(hdlg, G_WM_SHOW_CONNECTION, (WPARAM)g_active_text_1, 0);
                            g_cap_async_after_ui = (g_settext_count == 0);
                            g_ShowReconnectDialogUI(g_active_params, g_active_text_2);
                        } else if (g_mode == MODE_CANCEL_CLICK) {
                            g_phase = PHASE_DONE;
                            g_PostMessageW(g_cap_cancel, G_BM_CLICK, 0u, 0);
                        } else if (g_mode == MODE_CANCEL_COMMAND) {
                            g_phase = PHASE_DONE;
                            /* Non-cancel command IDs must be ignored before IDCANCEL closes with 1223. */
                            g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, 0);
                            g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDCANCEL, (LPARAM)g_cap_cancel);
                        }
                    }
                } else if (g_mode == MODE_IDLE && hdlg != g_last_unexpected_dlg) {
                    /* Auto-dismiss any unexpected modal dialog so the test never hangs. */
                    g_last_unexpected_dlg = hdlg;
                    g_unexpected_dialogs++;
                    g_EndDialog(hdlg, G_ABORT_RESULT);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(k32 != NULL && u32 != NULL && mpr != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(mpr));

    /* Resolve mpr.dll ordinals #5, #6, #7 (ordinal-only in Wine 12 mpr.spec). */
    fn_ShowReconnectDialog pShowReconnectDialog =
        (fn_ShowReconnectDialog)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(5));
    fn_ShowReconnectDialogEnd pShowReconnectDialogEnd =
        (fn_ShowReconnectDialogEnd)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(6));
    fn_ShowReconnectDialogUI pShowReconnectDialogUI =
        (fn_ShowReconnectDialogUI)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(7));
    CHECK(pShowReconnectDialog != NULL);
    CHECK(pShowReconnectDialogEnd != NULL);
    CHECK(pShowReconnectDialogUI != NULL);
    CHECK((void *)pShowReconnectDialog != (void *)pShowReconnectDialogEnd);
    CHECK((void *)pShowReconnectDialog != (void *)pShowReconnectDialogUI);
    CHECK((void *)pShowReconnectDialogEnd != (void *)pShowReconnectDialogUI);

    void *named5 = (void *)GetProcAddress(mpr, "ShowReconnectDialog");
    void *named6 = (void *)GetProcAddress(mpr, "ShowReconnectDialogEnd");
    void *named7 = (void *)GetProcAddress(mpr, "ShowReconnectDialogUI");
    if (named5 != NULL) CHECK(named5 == (void *)pShowReconnectDialog);
    if (named6 != NULL) CHECK(named6 == (void *)pShowReconnectDialogEnd);
    if (named7 != NULL) CHECK(named7 == (void *)pShowReconnectDialogUI);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetWindowLongW, GetWindowLongW);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_IsWindowVisible, IsWindowVisible);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_EndDialog, EndDialog);
    GET(u32, fn_SetTimer, SetTimer);
    GET(u32, fn_KillTimer, KillTimer);

    g_ShowReconnectDialogEnd = pShowReconnectDialogEnd;
    g_ShowReconnectDialogUI  = pShowReconnectDialogUI;
    g_CallNextHookEx         = pCallNextHookEx;
    g_GetDlgItem             = pGetDlgItem;
    g_GetWindowTextW         = pGetWindowTextW;
    g_GetWindowLongW         = pGetWindowLongW;
    g_PostMessageW           = pPostMessageW;
    g_IsWindowEnabled        = pIsWindowEnabled;
    g_IsWindowVisible        = pIsWindowVisible;
    g_EndDialog              = pEndDialog;
    g_SetTimer               = pSetTimer;
    g_KillTimer              = pKillTimer;

    HANDLE ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE fail_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ready_ev != NULL && fail_ev != NULL);

    /* --------------------------------------------------------------------- */
    /* 1. Guard-page, negative ABI, and headless refusal without hook        */
    /* --------------------------------------------------------------------- */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    init_params_buf(ro_page, ready_ev, fail_ev, G_STATUS_SENTINEL);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    /* #5 NULL, guard-page, truncated, and read-only PARAMETERS must fail without faulting. */
    CHECK(is_ptr_error(pShowReconnectDialog(NULL, NULL)));
    CHECK(is_ptr_error(pShowReconnectDialog(NULL, guard)));
    CHECK(is_ptr_error(pShowReconnectDialog(NULL, guard - 4)));
    CHECK(is_ptr_error(pShowReconnectDialog(NULL, guard - G_OFF_STATUS)));
    CHECK(is_ptr_error(pShowReconnectDialog(NULL, ro_page)));
    CHECK(WaitForSingleObject(ready_ev, 0u) == WAIT_TIMEOUT);

    /* #6 and #7 guard, NULL, truncated, and stale/invalid HWND inputs must not fault. */
    G_PARAMETERS bad_params;
    init_params_buf(&bad_params, ready_ev, fail_ev, G_STATUS_SENTINEL);
    pShowReconnectDialogEnd(NULL);
    pShowReconnectDialogEnd(guard);
    pShowReconnectDialogEnd(guard - 4);
    pShowReconnectDialogEnd(&bad_params);
    bad_params.hDlg = (HWND)(uintptr_t)0xDEADBEEFu;
    pShowReconnectDialogEnd(&bad_params);

    pShowReconnectDialogUI(NULL, g_text_alpha);
    pShowReconnectDialogUI(guard, g_text_alpha);
    pShowReconnectDialogUI(guard - 4, g_text_alpha);
    bad_params.hDlg = NULL;
    pShowReconnectDialogUI(&bad_params, g_text_alpha);
    pShowReconnectDialogUI(&bad_params, (WCHAR *)(void *)guard);
    bad_params.hDlg = (HWND)(uintptr_t)0xDEADBEEFu;
    pShowReconnectDialogUI(&bad_params, g_text_alpha);

    /* Valid PARAMETERS in headless session without hook -> 1459. */
    CHECK(ResetEvent(fail_ev));
    G_PARAMETERS params;
    init_params_buf(&params, ready_ev, fail_ev, G_STATUS_SENTINEL);
    CHECK(pShowReconnectDialog(NULL, &params) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(params.hDlg == NULL);
    CHECK(WaitForSingleObject(fail_ev, 0u) == WAIT_OBJECT_0);
    CHECK(params.dwStatus == G_STATUS_SENTINEL);
    CHECK(WaitForSingleObject(ready_ev, 0u) == WAIT_TIMEOUT);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev));

    /* --------------------------------------------------------------------- */
    /* 2. Real same-thread WH_CALLWNDPROC modal dialog tests                 */
    /* --------------------------------------------------------------------- */
    HWND owner = pCreateWindowExW(
        0u, L"Static", L"Reconnect614Owner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);
    g_owner_hwnd = owner;

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_reconnect_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. Ownerless #5 -> ready event +8, published HWND +0, #7 posted 0x4c8 -> 0x1b68, then #6 -> 0. */
    init_params_buf(&params, ready_ev, fail_ev, G_STATUS_SENTINEL);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev));
    arm_case(MODE_UI_THEN_END, NULL, &params, ready_ev, fail_ev, g_text_alpha, g_text_beta);
    CHECK(pShowReconnectDialog(NULL, &params) == G_ERROR_SUCCESS);
    g_mode = MODE_IDLE;
    CHECK(!g_watchdog_fired && !g_cap_missing_ctrl && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_hdlg != NULL && g_cap_published_hwnd == g_cap_hdlg && params.hDlg == g_cap_hdlg);
    CHECK(g_cap_ready_signaled && !g_cap_fail_signaled);
    CHECK(g_cap_async_after_ui && g_settext_count == 2);
    CHECK(wcscmp(g_cap_settext_1, g_text_alpha) == 0);
    CHECK(wcscmp(g_cap_ctrl_after_1, g_text_alpha) == 0);
    CHECK(wcscmp(g_cap_settext_2, g_text_beta) == 0);
    CHECK(params.dwStatus == G_STATUS_SENTINEL);

    /* 2b. Owned #5 -> direct posted 0x4c8 updating control 0x1b68 + #7 -> #6 closure, owner re-enabled. */
    init_params_buf(&params, ready_ev, fail_ev, G_STATUS_SENTINEL);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev));
    arm_case(MODE_DIRECT_4C8_END, owner, &params, ready_ev, fail_ev, g_text_direct, g_text_beta);
    CHECK(pShowReconnectDialog(owner, &params) == G_ERROR_SUCCESS);
    g_mode = MODE_IDLE;
    CHECK(!g_watchdog_fired && !g_cap_missing_ctrl && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_hdlg != NULL && g_cap_published_hwnd == g_cap_hdlg && params.hDlg == g_cap_hdlg);
    CHECK(g_cap_ready_signaled && !g_cap_fail_signaled);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_cap_async_after_ui && g_settext_count == 2);
    CHECK(wcscmp(g_cap_settext_1, g_text_direct) == 0);
    CHECK(wcscmp(g_cap_ctrl_after_1, g_text_direct) == 0);
    CHECK(wcscmp(g_cap_settext_2, g_text_beta) == 0);
    CHECK(params.dwStatus == G_STATUS_SENTINEL);

    /* 2c. Separate IDCANCEL (BM_CLICK) writes 1223 to +0x28 and returns 1223. */
    init_params_buf(&params, ready_ev, fail_ev, 0u);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev));
    arm_case(MODE_CANCEL_CLICK, owner, &params, ready_ev, fail_ev, NULL, NULL);
    CHECK(pShowReconnectDialog(owner, &params) == G_ERROR_CANCELLED);
    g_mode = MODE_IDLE;
    CHECK(!g_watchdog_fired && !g_cap_missing_ctrl && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_hdlg != NULL && g_cap_published_hwnd == g_cap_hdlg && params.hDlg == g_cap_hdlg);
    CHECK(g_cap_ready_signaled && !g_cap_fail_signaled);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(params.dwStatus == G_ERROR_CANCELLED);

    /* 2d. Exact-fit 0x48-byte PARAMETERS ending at guard page + WM_COMMAND(IDOK ignored, IDCANCEL -> 1223). */
    G_PARAMETERS *exact_params = (G_PARAMETERS *)(void *)(guard - G_PARAMETERS_SIZE);
    init_params_buf(exact_params, ready_ev, fail_ev, 0u);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev));
    arm_case(MODE_CANCEL_COMMAND, NULL, exact_params, ready_ev, fail_ev, NULL, NULL);
    CHECK(pShowReconnectDialog(NULL, exact_params) == G_ERROR_CANCELLED);
    g_mode = MODE_IDLE;
    CHECK(!g_watchdog_fired && !g_cap_missing_ctrl && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_hdlg != NULL && g_cap_published_hwnd == g_cap_hdlg && exact_params->hDlg == g_cap_hdlg);
    CHECK(g_cap_ready_signaled && !g_cap_fail_signaled);
    CHECK(exact_params->dwStatus == G_ERROR_CANCELLED);

    /* 2e. Odd (+1) unaligned 0x48-byte PARAMETERS with untouched 0xCC sentinels (both #7->#6 and IDCANCEL). */
    BYTE odd_buf[G_PARAMETERS_SIZE + 8u];
    memset(odd_buf, 0xCC, sizeof(odd_buf));
    void *odd_params = odd_buf + 1;

    init_params_buf(odd_params, ready_ev, fail_ev, G_STATUS_SENTINEL);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev));
    arm_case(MODE_UI_THEN_END, NULL, odd_params, ready_ev, fail_ev, g_text_alpha, g_text_beta);
    CHECK(pShowReconnectDialog(NULL, odd_params) == G_ERROR_SUCCESS);
    g_mode = MODE_IDLE;
    CHECK(!g_watchdog_fired && !g_cap_missing_ctrl && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_hdlg != NULL && g_cap_published_hwnd == g_cap_hdlg);
    CHECK(read_hwnd_at(odd_params, G_OFF_HWND) == g_cap_hdlg);
    CHECK(g_cap_ready_signaled && !g_cap_fail_signaled);
    CHECK(g_cap_async_after_ui && g_settext_count == 2);
    CHECK(wcscmp(g_cap_ctrl_after_1, g_text_alpha) == 0);
    CHECK(read_dword_at(odd_params, G_OFF_STATUS) == G_STATUS_SENTINEL);
    CHECK(odd_buf[0] == 0xCC && odd_buf[G_PARAMETERS_SIZE + 1u] == 0xCC);

    init_params_buf(odd_params, ready_ev, fail_ev, 0u);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev));
    arm_case(MODE_CANCEL_CLICK, NULL, odd_params, ready_ev, fail_ev, NULL, NULL);
    CHECK(pShowReconnectDialog(NULL, odd_params) == G_ERROR_CANCELLED);
    g_mode = MODE_IDLE;
    CHECK(!g_watchdog_fired && !g_cap_missing_ctrl && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_hdlg != NULL && g_cap_published_hwnd == g_cap_hdlg);
    CHECK(read_hwnd_at(odd_params, G_OFF_HWND) == g_cap_hdlg);
    CHECK(g_cap_ready_signaled && !g_cap_fail_signaled);
    CHECK(read_dword_at(odd_params, G_OFF_STATUS) == G_ERROR_CANCELLED);
    CHECK(odd_buf[0] == 0xCC && odd_buf[G_PARAMETERS_SIZE + 1u] == 0xCC);

    /* 2f. Post-close stale HWND calls to #6 and #7 produce no fault or unexpected dialog. */
    arm_idle();
    pShowReconnectDialogUI(&params, g_text_alpha);
    pShowReconnectDialogUI(&params, (WCHAR *)(void *)guard);
    pShowReconnectDialogEnd(&params);
    CHECK(g_unexpected_dialogs == 0);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(CloseHandle(fail_ev));
    CHECK(CloseHandle(ready_ev));
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(mpr));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_reconnect614");
    return 0;
}
