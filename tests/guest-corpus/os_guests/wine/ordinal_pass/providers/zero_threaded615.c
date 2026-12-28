// Dynamic Win64 guest test for threaded mpr.dll ordinals #5, #6, #7 (threaded615).
//
// Verified against static AMD64 Windows mpr.dll and mprext.dll (+ mprext.pdb):
//   - #5 ShowReconnectDialog(HWND hWnd, PARAMETERS *Params) -> DWORD
//       Forwards to mprext.dll!ShowReconnectDialogWorker (0x180001e10):
//       runs modal DialogBoxParamW(hDLL, 0x1b67, hWnd, ShowReconnectDlgProc, Params).
//       WM_INITDIALOG (0x110) writes hDlg to *(HWND*)(Params + 0x00) and calls
//       SetEvent(*(HANDLE*)(Params + 0x08)).
//       0x4c8 (SHOW_CONNECTION) calls SetDlgItemTextW(hDlg, 0x1b68, (LPCWSTR)wParam).
//       WM_COMMAND (0x111) with LOWORD(wParam) == IDCANCEL (2) ends with 1223
//       (ERROR_CANCELLED), which writes 1223 to *(DWORD*)(Params + 0x28) and returns 1223.
//       Closure via #6 ends with 0, leaving *(DWORD*)(Params + 0x28) intact.
//   - #6 ShowReconnectDialogEnd(PARAMETERS *Params) -> void
//       Forwards to mprext.dll!ShowReconnectDialogEndWorker (0x180001dd0):
//       calls EndDialog(*(HWND*)(Params + 0x00), 0).
//   - #7 ShowReconnectDialogUI(PARAMETERS *Params, WCHAR *pszResource) -> void
//       Forwards to mprext.dll!ShowReconnectDialogUIWorker (0x180001df0):
//       calls PostMessageW(*(HWND*)(Params + 0x00), 0x4c8, (WPARAM)pszResource, 0).
//
// Exercises (bounded, with modal watchdog timers and bounded waits):
//   1. Owned #5 with same-thread WH_CALLWNDPROC driver and worker thread waiting on
//      ready event (+0x08), posting visible text updates via #7 to control 0x1b68,
//      closing via worker #6 (returns 0, +0x28 untouched, owner re-enabled), and
//      performing post-close #7/#6 calls from the worker thread without faulting.
//   2. Worker #7 queued text followed by VirtualFree(MEM_DECOMMIT) before delivery
//      (stale text skipped without faulting, #7 on decommitted page rejected), then
//      VirtualAlloc(MEM_COMMIT) reuse delivering fresh visible text before #6 closure.
//   3. Worker #7 queued text followed before delivery by:
//      (a) VirtualFree(MEM_DECOMMIT) + VirtualAlloc(MEM_COMMIT) (pre-decommit stale
//          text never displayed),
//      (b) VirtualFree(MEM_RELEASE) + same-VA VirtualAlloc(MEM_RESERVE | MEM_COMMIT)
//          (retired mapping generation rejected; neither old nor reused text shown),
//      (c) HeapFree + HeapAlloc reuse (retired heap watch rejected),
//      verified via FIFO barrier posts and #6 closure.
//   4. Worker #7 visible text followed by IDCANCEL closure (returns 1223, writes
//      1223 to +0x28, re-enables owner) and post-close #7/#6 calls from both worker
//      and UI threads (valid text and PAGE_NOACCESS guard pointer).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_SUCCESS                          0u
#define G_ERROR_INVALID_HANDLE                   6u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_INVALID_ADDRESS                  487u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_CANCELLED                        1223u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u

#define G_WH_CALLWNDPROC                         4
#define G_GWL_STYLE                              (-16)
#define G_WM_NULL                                0x0000u
#define G_WM_DESTROY                             0x0002u
#define G_WM_SETTEXT                             0x000Cu
#define G_WM_WINDOWPOSCHANGED                    0x0047u
#define G_WM_COMMAND                             0x0111u
#define G_WM_SHOW_CONNECTION                     0x04C8u
#define G_SMTO_NORMAL                            0x0000u
#define G_IDC_NETPATH                            0x1B68

#define G_PARAMETERS_SIZE                        0x80u
#define G_OFF_HWND                               0x00u
#define G_OFF_READY_EVENT                        0x08u
#define G_OFF_FAIL_EVENT                         0x10u
#define G_OFF_STATUS                             0x28u

#define G_STATUS_SENTINEL                        0x6150BEEFu
#define G_WATCHDOG_TIMER_ID                      0x6151u
#define G_WATCHDOG_MS                            2500u
#define G_WAIT_MS                                3000u
#define G_JOIN_MS                                4000u
#define G_WATCHDOG_RESULT                        0x7FFFu
#define G_ABORT_RESULT                           0x7FFEu

#define G_MAX_SETTEXT_LOG                        16
#define G_MAX_FORBIDDEN                          6
#define G_MAX_WATCHPOINTS                        3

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
    BYTE   _tail[0x54];
} G_PARAMETERS;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");
_Static_assert(sizeof(G_PARAMETERS) == G_PARAMETERS_SIZE, "PARAMETERS size >= 0x80");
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
typedef LRESULT (WINAPI *fn_SendMessageTimeoutW)(HWND, UINT, WPARAM, LPARAM, UINT, UINT, uintptr_t *);
typedef BOOL    (WINAPI *fn_IsWindow)(HWND);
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
static fn_SendMessageTimeoutW    g_SendMessageTimeoutW    = NULL;
static fn_IsWindow               g_IsWindow               = NULL;
static fn_IsWindowEnabled        g_IsWindowEnabled        = NULL;
static fn_IsWindowVisible        g_IsWindowVisible        = NULL;
static fn_EndDialog              g_EndDialog              = NULL;
static fn_SetTimer               g_SetTimer               = NULL;
static fn_KillTimer              g_KillTimer              = NULL;

enum {
    MODE_IDLE   = 0,
    MODE_DIRECT = 1,
    MODE_GATED  = 2
};

/* Static synthetic test strings (non-sensitive). */
static WCHAR g_text_w1[]                    = L"\\\\srv615\\worker_share_1";
static WCHAR g_text_w2[]                    = L"\\\\srv615\\worker_share_2";
static WCHAR g_text_post_close[]            = L"\\\\srv615\\post_close_ignored";
static WCHAR g_text_seed_decommit[]         = L"\\\\srv615\\seed_before_decommit";
static WCHAR g_text_stale_decommit[]        = L"\\\\srv615\\stale_decommit_only";
static WCHAR g_text_barrier_decommit[]      = L"\\\\srv615\\barrier_after_decommit";
static WCHAR g_text_fresh_recommit[]        = L"\\\\srv615\\fresh_after_recommit";
static WCHAR g_text_seed_recommit[]         = L"\\\\srv615\\seed_before_recommit";
static WCHAR g_text_stale_decommit_rec[]    = L"\\\\srv615\\stale_decommit_recommit";
static WCHAR g_text_barrier_recommit[]      = L"\\\\srv615\\barrier_after_recommit";
static WCHAR g_text_stale_release_rec[]     = L"\\\\srv615\\stale_release_recommit";
static WCHAR g_text_reused_same_va[]        = L"\\\\srv615\\reused_same_va_stale";
static WCHAR g_text_barrier_release[]       = L"\\\\srv615\\barrier_after_release";
static WCHAR g_text_stale_heap[]            = L"\\\\srv615\\stale_heap_freed";
static WCHAR g_text_reused_heap[]           = L"\\\\srv615\\reused_heap_stale";
static WCHAR g_text_barrier_heap[]          = L"\\\\srv615\\barrier_after_heap";
static WCHAR g_text_cancel_visible[]        = L"\\\\srv615\\before_worker_cancel";

/* Shared hook/UI state (written by UI hook before ev_visible or only read after #5 returns). */
static volatile int  g_mode                 = MODE_IDLE;
static volatile BOOL g_watchdog_fired       = FALSE;
static volatile BOOL g_gate_timed_out       = FALSE;
static int           g_fire_count           = 0;
static int           g_settext_count        = 0;
static int           g_unexpected_dialogs   = 0;
static HWND          g_last_unexpected_dlg  = NULL;
static BOOL          g_saw_forbidden        = FALSE;

static HWND          g_owner_hwnd           = NULL;
static HWND          g_owner_check          = NULL;
static void         *g_active_params        = NULL;
static HANDLE        g_active_ready_event   = NULL;
static HANDLE        g_active_fail_event    = NULL;
static HANDLE        g_ev_visible           = NULL;
static HANDLE        g_ev_gate_go           = NULL;

static const WCHAR  *g_forbidden[G_MAX_FORBIDDEN];
static const WCHAR  *g_watch_text[G_MAX_WATCHPOINTS];
static HANDLE        g_watch_event[G_MAX_WATCHPOINTS];
static WCHAR        *g_watch_prev_dst[G_MAX_WATCHPOINTS];

static HWND          g_cap_hdlg             = NULL;
static HWND          g_cap_published_hwnd   = NULL;
static HWND          g_cap_ctrl             = NULL;
static HWND          g_cap_cancel           = NULL;
static BOOL          g_cap_missing_ctrl     = FALSE;
static BOOL          g_cap_ctrl_visible     = FALSE;
static BOOL          g_cap_ready_signaled   = FALSE;
static BOOL          g_cap_fail_signaled    = FALSE;
static BOOL          g_cap_owner_disabled   = FALSE;

static WCHAR         g_seen_texts[G_MAX_SETTEXT_LOG][256];
static WCHAR         g_prev_texts[G_MAX_SETTEXT_LOG][256];
static WCHAR         g_cap_final_text[256];

static void copy_wstr(WCHAR *dst, size_t cap, const WCHAR *src) {
    if (cap == 0) return;
    dst[0] = 0;
    if (src == NULL) return;
    wcsncpy(dst, src, cap - 1u);
    dst[cap - 1u] = 0;
}

static HWND read_hwnd_at(const void *base, size_t off) {
    HWND v = NULL;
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

static void init_params_buf(void *buf, HANDLE ready_ev, HANDLE fail_ev, DWORD status) {
    memset(buf, 0, G_PARAMETERS_SIZE);
    write_hwnd_at(buf, G_OFF_HWND, NULL);
    write_handle_at(buf, G_OFF_READY_EVENT, ready_ev);
    write_handle_at(buf, G_OFF_FAIL_EVENT, fail_ev);
    write_dword_at(buf, G_OFF_STATUS, status);
}

static BOOL is_closed_err(DWORD gle) {
    return gle == G_ERROR_INVALID_HANDLE || gle == G_ERROR_INVALID_WINDOW_HANDLE;
}

static BOOL is_bad_ptr_err(DWORD gle) {
    return gle == G_ERROR_NOACCESS ||
           gle == G_ERROR_INVALID_ADDRESS ||
           gle == G_ERROR_INVALID_PARAMETER;
}

static void arm_idle(void) {
    g_mode                = MODE_IDLE;
    g_watchdog_fired      = FALSE;
    g_gate_timed_out      = FALSE;
    g_fire_count          = 0;
    g_settext_count       = 0;
    g_unexpected_dialogs  = 0;
    g_last_unexpected_dlg = NULL;
    g_saw_forbidden       = FALSE;
    g_owner_check         = NULL;
    g_active_params       = NULL;
    g_active_ready_event  = NULL;
    g_active_fail_event   = NULL;
    g_cap_hdlg            = NULL;
    g_cap_published_hwnd  = NULL;
    g_cap_ctrl            = NULL;
    g_cap_cancel          = NULL;
    g_cap_missing_ctrl    = FALSE;
    g_cap_ctrl_visible    = FALSE;
    g_cap_ready_signaled  = FALSE;
    g_cap_fail_signaled   = FALSE;
    g_cap_owner_disabled  = FALSE;
    g_cap_final_text[0]   = 0;
    for (int i = 0; i < G_MAX_FORBIDDEN; ++i) {
        g_forbidden[i] = NULL;
    }
    for (int i = 0; i < G_MAX_WATCHPOINTS; ++i) {
        g_watch_text[i]     = NULL;
        g_watch_event[i]    = NULL;
        g_watch_prev_dst[i] = NULL;
    }
    for (int i = 0; i < G_MAX_SETTEXT_LOG; ++i) {
        g_seen_texts[i][0] = 0;
        g_prev_texts[i][0] = 0;
    }
}

static void arm_case(int mode, HWND owner_check, void *params, HANDLE ready_ev, HANDLE fail_ev) {
    arm_idle();
    g_owner_check        = owner_check;
    g_active_params      = params;
    g_active_ready_event = ready_ev;
    g_active_fail_event  = fail_ev;
    g_mode               = mode;
}

static void CALLBACK watchdog_timer_proc(HWND hwnd, UINT msg, UINT_PTR id, DWORD tick) {
    (void)msg;
    (void)tick;
    g_watchdog_fired = TRUE;
    g_KillTimer(hwnd, id);
    g_EndDialog(hwnd, G_WATCHDOG_RESULT);
}

static LRESULT CALLBACK guest_threaded_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;

        if (cwp->message == G_WM_DESTROY && g_cap_hdlg != NULL && cwp->hwnd == g_cap_hdlg) {
            if (g_cap_ctrl != NULL) {
                g_cap_final_text[0] = 0;
                g_GetWindowTextW(g_cap_ctrl, g_cap_final_text, 255);
            }
            g_KillTimer(g_cap_hdlg, G_WATCHDOG_TIMER_ID);
        } else if (g_cap_ctrl != NULL && cwp->hwnd == g_cap_ctrl && cwp->message == G_WM_SETTEXT) {
            WCHAR incoming[256];
            WCHAR prev[256];
            copy_wstr(incoming, 256u, (const WCHAR *)(uintptr_t)cwp->lParam);
            prev[0] = 0;
            g_GetWindowTextW(g_cap_ctrl, prev, 255);

            for (int i = 0; i < G_MAX_FORBIDDEN; ++i) {
                if (g_forbidden[i] != NULL && wcscmp(incoming, g_forbidden[i]) == 0) {
                    g_saw_forbidden = TRUE;
                }
            }
            if (g_settext_count < G_MAX_SETTEXT_LOG) {
                copy_wstr(g_seen_texts[g_settext_count], 256u, incoming);
                copy_wstr(g_prev_texts[g_settext_count], 256u, prev);
            }
            g_settext_count++;

            for (int i = 0; i < G_MAX_WATCHPOINTS; ++i) {
                if (g_watch_text[i] != NULL && wcscmp(incoming, g_watch_text[i]) == 0) {
                    if (g_watch_prev_dst[i] != NULL) {
                        copy_wstr(g_watch_prev_dst[i], 256u, prev);
                    }
                    if (g_watch_event[i] != NULL) {
                        SetEvent(g_watch_event[i]);
                    }
                }
            }
        } else if (cwp->message == G_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            if (hdlg != NULL && hdlg != g_owner_hwnd &&
                (g_GetWindowLongW(hdlg, G_GWL_STYLE) & (LONG)WS_CHILD) == 0) {
                if (g_mode != MODE_IDLE && g_fire_count == 0) {
                    g_fire_count++;
                    g_cap_hdlg           = hdlg;
                    g_cap_ctrl           = g_GetDlgItem(hdlg, G_IDC_NETPATH);
                    g_cap_cancel         = g_GetDlgItem(hdlg, IDCANCEL);
                    g_cap_published_hwnd = read_hwnd_at(g_active_params, G_OFF_HWND);
                    g_cap_ready_signaled =
                        (WaitForSingleObject(g_active_ready_event, 0u) == WAIT_OBJECT_0);
                    g_cap_fail_signaled =
                        (WaitForSingleObject(g_active_fail_event, 0u) == WAIT_OBJECT_0);
                    if (g_cap_ctrl != NULL) {
                        g_cap_ctrl_visible = g_IsWindowVisible(g_cap_ctrl);
                    }
                    if (g_owner_check != NULL) {
                        g_cap_owner_disabled = !g_IsWindowEnabled(g_owner_check);
                    }

                    if (g_cap_ctrl == NULL || g_cap_cancel == NULL || g_cap_published_hwnd != hdlg) {
                        g_cap_missing_ctrl = (g_cap_ctrl == NULL || g_cap_cancel == NULL);
                        SetEvent(g_ev_visible);
                        g_EndDialog(hdlg, G_ABORT_RESULT);
                    } else {
                        g_SetTimer(hdlg, G_WATCHDOG_TIMER_ID, G_WATCHDOG_MS, watchdog_timer_proc);
                        SetEvent(g_ev_visible);
                        if (g_mode == MODE_GATED) {
                            /* Hold UI thread before modal_loop pumps posted 0x4c8 so worker
                             * can deterministically post #7 and decommit/recommit/release. */
                            if (WaitForSingleObject(g_ev_gate_go, G_WATCHDOG_MS) != WAIT_OBJECT_0) {
                                g_gate_timed_out = TRUE;
                                g_EndDialog(hdlg, G_ABORT_RESULT);
                            }
                        }
                    }
                } else if (g_mode == MODE_IDLE && hdlg != g_last_unexpected_dlg) {
                    g_last_unexpected_dlg = hdlg;
                    g_unexpected_dialogs++;
                    g_EndDialog(hdlg, G_ABORT_RESULT);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

/* Synchronize with the UI thread after WM_SETTEXT hook fired so Static::WM_SETTEXT
 * has committed the new visible text into the control before cross-thread readback. */
static BOOL sync_ui_thread(HWND hdlg) {
    uintptr_t sm_res = 0;
    return g_SendMessageTimeoutW(hdlg, G_WM_NULL, 0u, 0, G_SMTO_NORMAL, 2000u, &sm_res) != 0;
}

/* ------------------------------------------------------------------------- */
/* Worker 1: #7 visible text updates, #6 closure, post-close worker calls    */
/* ------------------------------------------------------------------------- */
typedef struct {
    void  *params;
    HANDLE ready_ev;
    HANDLE ev_visible;
    HANDLE ev_step_1;
    HANDLE ev_step_2;
    HANDLE ev_allow_post_close;
    WCHAR *guard_ptr;
    HWND   seen_hwnd_on_ready;
    BOOL   ctrl_visible_worker;
    WCHAR  ctrl_text_1[256];
    WCHAR  ctrl_text_2[256];
    BOOL   hwnd_still_window_post;
    DWORD  gle_post_ui_valid;
    DWORD  gle_post_ui_guard;
    DWORD  gle_post_end;
} WorkerBasicCtx;

static DWORD WINAPI worker_basic_proc(LPVOID arg) {
    WorkerBasicCtx *ctx = (WorkerBasicCtx *)arg;
    if (WaitForSingleObject(ctx->ready_ev, G_WAIT_MS) != WAIT_OBJECT_0) return 10u;
    ctx->seen_hwnd_on_ready = read_hwnd_at(ctx->params, G_OFF_HWND);
    if (ctx->seen_hwnd_on_ready == NULL) return 11u;

    if (WaitForSingleObject(ctx->ev_visible, G_WAIT_MS) != WAIT_OBJECT_0) return 12u;
    HWND hdlg = g_cap_hdlg;
    HWND ctrl = g_cap_ctrl;
    if (hdlg == NULL || ctrl == NULL || ctx->seen_hwnd_on_ready != hdlg) return 13u;
    ctx->ctrl_visible_worker = g_IsWindowVisible(hdlg) && g_IsWindowVisible(ctrl);

    g_ShowReconnectDialogUI(ctx->params, g_text_w1);
    if (WaitForSingleObject(ctx->ev_step_1, G_WAIT_MS) != WAIT_OBJECT_0) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 14u;
    }
    if (!sync_ui_thread(hdlg)) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 15u;
    }
    ctx->ctrl_text_1[0] = 0;
    g_GetWindowTextW(ctrl, ctx->ctrl_text_1, 255);

    g_ShowReconnectDialogUI(ctx->params, g_text_w2);
    if (WaitForSingleObject(ctx->ev_step_2, G_WAIT_MS) != WAIT_OBJECT_0) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 16u;
    }
    if (!sync_ui_thread(hdlg)) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 17u;
    }
    ctx->ctrl_text_2[0] = 0;
    g_GetWindowTextW(ctrl, ctx->ctrl_text_2, 255);

    /* Close modal dialog from worker thread via #6. */
    g_ShowReconnectDialogEnd(ctx->params);

    /* Wait until #5 returns on the UI thread, then exercise post-close #7 and #6 calls. */
    if (WaitForSingleObject(ctx->ev_allow_post_close, G_WAIT_MS) != WAIT_OBJECT_0) return 18u;
    ctx->hwnd_still_window_post = g_IsWindow(hdlg);

    SetLastError(0u);
    g_ShowReconnectDialogUI(ctx->params, g_text_post_close);
    ctx->gle_post_ui_valid = GetLastError();

    SetLastError(0u);
    g_ShowReconnectDialogUI(ctx->params, ctx->guard_ptr);
    ctx->gle_post_ui_guard = GetLastError();

    SetLastError(0u);
    g_ShowReconnectDialogEnd(ctx->params);
    ctx->gle_post_end = GetLastError();

    return 0u;
}

/* ------------------------------------------------------------------------- */
/* Worker 2: stale text after MEM_DECOMMIT before delivery + MEM_COMMIT reuse*/
/* ------------------------------------------------------------------------- */
typedef struct {
    void  *params;
    HANDLE ready_ev;
    HANDLE ev_visible;
    HANDLE ev_gate_go;
    HANDLE ev_step_1;
    HANDLE ev_step_2;
    WCHAR *vm_buf;
    DWORD  gle_ui_while_decommitted;
    BOOL   recommit_zeroed;
    WCHAR  ctrl_after_barrier[256];
    WCHAR  ctrl_after_fresh[256];
} WorkerDecommitCtx;

static DWORD WINAPI worker_decommit_proc(LPVOID arg) {
    WorkerDecommitCtx *ctx = (WorkerDecommitCtx *)arg;
    if (WaitForSingleObject(ctx->ready_ev, G_WAIT_MS) != WAIT_OBJECT_0) {
        SetEvent(ctx->ev_gate_go);
        return 20u;
    }
    if (WaitForSingleObject(ctx->ev_visible, G_WAIT_MS) != WAIT_OBJECT_0) {
        SetEvent(ctx->ev_gate_go);
        return 21u;
    }
    HWND hdlg = g_cap_hdlg;
    HWND ctrl = g_cap_ctrl;
    if (hdlg == NULL || ctrl == NULL) {
        SetEvent(ctx->ev_gate_go);
        return 22u;
    }

    /* UI thread is paused before modal_loop pumps posted 0x4c8 messages. */
    g_ShowReconnectDialogUI(ctx->params, g_text_seed_decommit);
    g_ShowReconnectDialogUI(ctx->params, ctx->vm_buf);

    if (!VirtualFree(ctx->vm_buf, PAGE_STRIDE, MEM_DECOMMIT)) {
        SetEvent(ctx->ev_gate_go);
        g_ShowReconnectDialogEnd(ctx->params);
        return 23u;
    }

    /* Calling #7 while the page is already decommitted must fail cleanly without faulting. */
    SetLastError(0u);
    g_ShowReconnectDialogUI(ctx->params, ctx->vm_buf);
    ctx->gle_ui_while_decommitted = GetLastError();

    g_ShowReconnectDialogUI(ctx->params, g_text_barrier_decommit);
    SetEvent(ctx->ev_gate_go);

    if (WaitForSingleObject(ctx->ev_step_1, G_WAIT_MS) != WAIT_OBJECT_0) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 24u;
    }
    if (!sync_ui_thread(hdlg)) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 25u;
    }
    ctx->ctrl_after_barrier[0] = 0;
    g_GetWindowTextW(ctrl, ctx->ctrl_after_barrier, 255);

    /* Recommit the page, verify zero-fill, then post fresh visible text from it. */
    void *rec = VirtualAlloc(ctx->vm_buf, PAGE_STRIDE, MEM_COMMIT, PAGE_READWRITE);
    if (rec != ctx->vm_buf) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 26u;
    }
    ctx->recommit_zeroed = (ctx->vm_buf[0] == 0);
    copy_wstr(ctx->vm_buf, 256u, g_text_fresh_recommit);
    g_ShowReconnectDialogUI(ctx->params, ctx->vm_buf);

    if (WaitForSingleObject(ctx->ev_step_2, G_WAIT_MS) != WAIT_OBJECT_0) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 27u;
    }
    if (!sync_ui_thread(hdlg)) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 28u;
    }
    ctx->ctrl_after_fresh[0] = 0;
    g_GetWindowTextW(ctrl, ctx->ctrl_after_fresh, 255);

    g_ShowReconnectDialogEnd(ctx->params);
    return 0u;
}

/* ------------------------------------------------------------------------- */
/* Worker 3: decommit+recommit, release+same-VA recommit, heap free+reuse    */
/*           all performed BEFORE 0x4c8 delivery                             */
/* ------------------------------------------------------------------------- */
typedef struct {
    void  *params;
    HANDLE ready_ev;
    HANDLE ev_visible;
    HANDLE ev_gate_go;
    HANDLE ev_step_3;
    WCHAR *vm_recommit;
    WCHAR *vm_release;
    WCHAR *reused_vm_out;
    WCHAR *heap_buf;
    WCHAR *reused_heap_out;
    BOOL   recommit_zeroed;
    BOOL   reused_same_va;
    WCHAR  ctrl_final[256];
} WorkerRecommitCtx;

static DWORD WINAPI worker_recommit_proc(LPVOID arg) {
    WorkerRecommitCtx *ctx = (WorkerRecommitCtx *)arg;
    if (WaitForSingleObject(ctx->ready_ev, G_WAIT_MS) != WAIT_OBJECT_0) {
        SetEvent(ctx->ev_gate_go);
        return 30u;
    }
    if (WaitForSingleObject(ctx->ev_visible, G_WAIT_MS) != WAIT_OBJECT_0) {
        SetEvent(ctx->ev_gate_go);
        return 31u;
    }
    HWND hdlg = g_cap_hdlg;
    HWND ctrl = g_cap_ctrl;
    if (hdlg == NULL || ctrl == NULL) {
        SetEvent(ctx->ev_gate_go);
        return 32u;
    }

    /* Seed visible text. */
    g_ShowReconnectDialogUI(ctx->params, g_text_seed_recommit);

    /* 3a. Post #7, then MEM_DECOMMIT + MEM_COMMIT before delivery (zeroed page). */
    g_ShowReconnectDialogUI(ctx->params, ctx->vm_recommit);
    if (!VirtualFree(ctx->vm_recommit, PAGE_STRIDE, MEM_DECOMMIT)) {
        SetEvent(ctx->ev_gate_go);
        g_ShowReconnectDialogEnd(ctx->params);
        return 33u;
    }
    if (VirtualAlloc(ctx->vm_recommit, PAGE_STRIDE, MEM_COMMIT, PAGE_READWRITE) != ctx->vm_recommit) {
        SetEvent(ctx->ev_gate_go);
        g_ShowReconnectDialogEnd(ctx->params);
        return 34u;
    }
    ctx->recommit_zeroed = (ctx->vm_recommit[0] == 0);
    g_ShowReconnectDialogUI(ctx->params, g_text_barrier_recommit);

    /* 3b. Post #7, then MEM_RELEASE + same-VA MEM_RESERVE|MEM_COMMIT before delivery. */
    g_ShowReconnectDialogUI(ctx->params, ctx->vm_release);
    if (!VirtualFree(ctx->vm_release, 0u, MEM_RELEASE)) {
        SetEvent(ctx->ev_gate_go);
        g_ShowReconnectDialogEnd(ctx->params);
        return 35u;
    }
    WCHAR *reused_vm = (WCHAR *)VirtualAlloc(
        ctx->vm_release, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    ctx->reused_vm_out = reused_vm;
    if (reused_vm == ctx->vm_release) {
        ctx->reused_same_va = TRUE;
        copy_wstr(reused_vm, 256u, g_text_reused_same_va);
    }
    g_ShowReconnectDialogUI(ctx->params, g_text_barrier_release);

    /* 3c. Post #7 on heap block, then HeapFree + HeapAlloc reuse before delivery. */
    g_ShowReconnectDialogUI(ctx->params, ctx->heap_buf);
    if (!HeapFree(GetProcessHeap(), 0u, ctx->heap_buf)) {
        SetEvent(ctx->ev_gate_go);
        g_ShowReconnectDialogEnd(ctx->params);
        return 36u;
    }
    ctx->heap_buf = NULL;
    WCHAR *reused_heap = (WCHAR *)HeapAlloc(GetProcessHeap(), 0u, 256u * sizeof(WCHAR));
    ctx->reused_heap_out = reused_heap;
    if (reused_heap != NULL) {
        copy_wstr(reused_heap, 256u, g_text_reused_heap);
    }
    g_ShowReconnectDialogUI(ctx->params, g_text_barrier_heap);

    /* Release UI thread to pump the queued 0x4c8 sequence in FIFO order. */
    SetEvent(ctx->ev_gate_go);

    if (WaitForSingleObject(ctx->ev_step_3, G_WAIT_MS) != WAIT_OBJECT_0) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 37u;
    }
    if (!sync_ui_thread(hdlg)) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 38u;
    }
    ctx->ctrl_final[0] = 0;
    g_GetWindowTextW(ctrl, ctx->ctrl_final, 255);

    g_ShowReconnectDialogEnd(ctx->params);
    return 0u;
}

/* ------------------------------------------------------------------------- */
/* Worker 4: visible text -> worker IDCANCEL -> post-close #7/#6 calls       */
/* ------------------------------------------------------------------------- */
typedef struct {
    void  *params;
    HANDLE ready_ev;
    HANDLE ev_visible;
    HANDLE ev_step_1;
    HANDLE ev_allow_post_close;
    WCHAR *guard_ptr;
    WCHAR  ctrl_before_cancel[256];
    DWORD  gle_post_ui_valid;
    DWORD  gle_post_ui_guard;
    DWORD  gle_post_end;
} WorkerCancelCtx;

static DWORD WINAPI worker_cancel_proc(LPVOID arg) {
    WorkerCancelCtx *ctx = (WorkerCancelCtx *)arg;
    if (WaitForSingleObject(ctx->ready_ev, G_WAIT_MS) != WAIT_OBJECT_0) return 40u;
    if (WaitForSingleObject(ctx->ev_visible, G_WAIT_MS) != WAIT_OBJECT_0) return 41u;
    HWND hdlg   = g_cap_hdlg;
    HWND ctrl   = g_cap_ctrl;
    HWND cancel = g_cap_cancel;
    if (hdlg == NULL || ctrl == NULL || cancel == NULL) return 42u;

    g_ShowReconnectDialogUI(ctx->params, g_text_cancel_visible);
    if (WaitForSingleObject(ctx->ev_step_1, G_WAIT_MS) != WAIT_OBJECT_0) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 43u;
    }
    if (!sync_ui_thread(hdlg)) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 44u;
    }
    ctx->ctrl_before_cancel[0] = 0;
    g_GetWindowTextW(ctrl, ctx->ctrl_before_cancel, 255);

    /* Trigger IDCANCEL from the worker thread; #5 must write 1223 to +0x28 and return 1223. */
    if (!g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDCANCEL, (LPARAM)cancel)) {
        g_ShowReconnectDialogEnd(ctx->params);
        return 45u;
    }

    if (WaitForSingleObject(ctx->ev_allow_post_close, G_WAIT_MS) != WAIT_OBJECT_0) return 46u;

    SetLastError(0u);
    g_ShowReconnectDialogUI(ctx->params, g_text_post_close);
    ctx->gle_post_ui_valid = GetLastError();

    SetLastError(0u);
    g_ShowReconnectDialogUI(ctx->params, ctx->guard_ptr);
    ctx->gle_post_ui_guard = GetLastError();

    SetLastError(0u);
    g_ShowReconnectDialogEnd(ctx->params);
    ctx->gle_post_end = GetLastError();

    return 0u;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(k32 != NULL && u32 != NULL && mpr != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(mpr));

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

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetWindowLongW, GetWindowLongW);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_SendMessageTimeoutW, SendMessageTimeoutW);
    GET(u32, fn_IsWindow, IsWindow);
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
    g_SendMessageTimeoutW    = pSendMessageTimeoutW;
    g_IsWindow               = pIsWindow;
    g_IsWindowEnabled        = pIsWindowEnabled;
    g_IsWindowVisible        = pIsWindowVisible;
    g_EndDialog              = pEndDialog;
    g_SetTimer               = pSetTimer;
    g_KillTimer              = pKillTimer;

    HANDLE ready_ev            = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE fail_ev             = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_visible          = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_gate_go          = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_step_1           = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_step_2           = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_step_3           = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE ev_allow_post_close = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ready_ev && fail_ev && ev_visible && ev_gate_go &&
          ev_step_1 && ev_step_2 && ev_step_3 && ev_allow_post_close);

    g_ev_visible = ev_visible;
    g_ev_gate_go = ev_gate_go;

    BYTE *guard_pair = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    WCHAR *guard_ptr = (WCHAR *)(void *)(guard_pair + PAGE_STRIDE);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_ptr, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    HWND owner = pCreateWindowExW(
        0u, L"Static", L"Threaded615Owner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);
    g_owner_hwnd = owner;

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_threaded_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    G_PARAMETERS params;

    /* --------------------------------------------------------------------- */
    /* 1. Worker #7 visible text updates -> worker #6 closure -> post-close  */
    /* --------------------------------------------------------------------- */
    init_params_buf(&params, ready_ev, fail_ev, G_STATUS_SENTINEL);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev) &&
          ResetEvent(ev_visible) && ResetEvent(ev_step_1) &&
          ResetEvent(ev_step_2) && ResetEvent(ev_allow_post_close));
    arm_case(MODE_DIRECT, owner, &params, ready_ev, fail_ev);
    g_watch_text[0]  = g_text_w1;
    g_watch_event[0] = ev_step_1;
    g_watch_text[1]  = g_text_w2;
    g_watch_event[1] = ev_step_2;

    WorkerBasicCtx w1;
    memset(&w1, 0, sizeof(w1));
    w1.params              = &params;
    w1.ready_ev            = ready_ev;
    w1.ev_visible          = ev_visible;
    w1.ev_step_1           = ev_step_1;
    w1.ev_step_2           = ev_step_2;
    w1.ev_allow_post_close = ev_allow_post_close;
    w1.guard_ptr           = guard_ptr;

    HANDLE th = CreateThread(NULL, 0u, worker_basic_proc, &w1, 0u, NULL);
    CHECK(th != NULL);

    DWORD rc = pShowReconnectDialog(owner, &params);
    g_mode = MODE_IDLE;
    CHECK(SetEvent(ev_allow_post_close));
    CHECK(WaitForSingleObject(th, G_JOIN_MS) == WAIT_OBJECT_0);
    DWORD wrc = 0xFFFFFFFFu;
    CHECK(GetExitCodeThread(th, &wrc) && wrc == 0u);
    CHECK(CloseHandle(th));

    CHECK(rc == G_ERROR_SUCCESS);
    CHECK(!g_watchdog_fired && !g_cap_missing_ctrl && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_hdlg != NULL && g_cap_published_hwnd == g_cap_hdlg && params.hDlg == g_cap_hdlg);
    CHECK(w1.seen_hwnd_on_ready == g_cap_hdlg);
    CHECK(g_cap_ready_signaled && !g_cap_fail_signaled);
    CHECK(g_cap_ctrl_visible && w1.ctrl_visible_worker);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_settext_count == 2);
    CHECK(wcscmp(g_seen_texts[0], g_text_w1) == 0);
    CHECK(wcscmp(g_prev_texts[1], g_text_w1) == 0);
    CHECK(wcscmp(g_seen_texts[1], g_text_w2) == 0);
    CHECK(wcscmp(g_cap_final_text, g_text_w2) == 0);
    CHECK(wcscmp(w1.ctrl_text_1, g_text_w1) == 0);
    CHECK(wcscmp(w1.ctrl_text_2, g_text_w2) == 0);
    CHECK(params.dwStatus == G_STATUS_SENTINEL);
    CHECK(!w1.hwnd_still_window_post);
    CHECK(is_closed_err(w1.gle_post_ui_valid));
    CHECK(is_closed_err(w1.gle_post_ui_guard));
    CHECK(is_closed_err(w1.gle_post_end));

    /* Post-close calls from UI thread as well. */
    SetLastError(0u);
    pShowReconnectDialogUI(&params, g_text_post_close);
    CHECK(is_closed_err(GetLastError()));
    SetLastError(0u);
    pShowReconnectDialogUI(&params, guard_ptr);
    CHECK(is_closed_err(GetLastError()));
    SetLastError(0u);
    pShowReconnectDialogEnd(&params);
    CHECK(is_closed_err(GetLastError()));
    CHECK(g_unexpected_dialogs == 0);

    /* --------------------------------------------------------------------- */
    /* 2. Stale text after MEM_DECOMMIT before delivery + MEM_COMMIT reuse   */
    /* --------------------------------------------------------------------- */
    WCHAR *vm_decommit = (WCHAR *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(vm_decommit != NULL);
    copy_wstr(vm_decommit, 256u, g_text_stale_decommit);

    WCHAR prev_at_barrier_decommit[256];
    prev_at_barrier_decommit[0] = 0;

    init_params_buf(&params, ready_ev, fail_ev, G_STATUS_SENTINEL);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev) &&
          ResetEvent(ev_visible) && ResetEvent(ev_gate_go) &&
          ResetEvent(ev_step_1) && ResetEvent(ev_step_2));
    arm_case(MODE_GATED, NULL, &params, ready_ev, fail_ev);
    g_forbidden[0]      = g_text_stale_decommit;
    g_watch_text[0]     = g_text_barrier_decommit;
    g_watch_event[0]    = ev_step_1;
    g_watch_prev_dst[0] = prev_at_barrier_decommit;
    g_watch_text[1]     = g_text_fresh_recommit;
    g_watch_event[1]    = ev_step_2;

    WorkerDecommitCtx w2;
    memset(&w2, 0, sizeof(w2));
    w2.params     = &params;
    w2.ready_ev   = ready_ev;
    w2.ev_visible = ev_visible;
    w2.ev_gate_go = ev_gate_go;
    w2.ev_step_1  = ev_step_1;
    w2.ev_step_2  = ev_step_2;
    w2.vm_buf     = vm_decommit;

    th = CreateThread(NULL, 0u, worker_decommit_proc, &w2, 0u, NULL);
    CHECK(th != NULL);

    rc = pShowReconnectDialog(NULL, &params);
    g_mode = MODE_IDLE;
    CHECK(SetEvent(ev_gate_go));
    CHECK(WaitForSingleObject(th, G_JOIN_MS) == WAIT_OBJECT_0);
    wrc = 0xFFFFFFFFu;
    CHECK(GetExitCodeThread(th, &wrc) && wrc == 0u);
    CHECK(CloseHandle(th));
    CHECK(VirtualFree(vm_decommit, 0u, MEM_RELEASE));

    CHECK(rc == G_ERROR_SUCCESS);
    CHECK(!g_watchdog_fired && !g_gate_timed_out && !g_cap_missing_ctrl &&
          g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(!g_saw_forbidden);
    CHECK(is_bad_ptr_err(w2.gle_ui_while_decommitted));
    CHECK(w2.recommit_zeroed);
    CHECK(g_settext_count == 3);
    CHECK(wcscmp(g_seen_texts[0], g_text_seed_decommit) == 0);
    CHECK(wcscmp(prev_at_barrier_decommit, g_text_seed_decommit) == 0);
    CHECK(wcscmp(g_seen_texts[1], g_text_barrier_decommit) == 0);
    CHECK(wcscmp(w2.ctrl_after_barrier, g_text_barrier_decommit) == 0);
    CHECK(wcscmp(g_seen_texts[2], g_text_fresh_recommit) == 0);
    CHECK(wcscmp(w2.ctrl_after_fresh, g_text_fresh_recommit) == 0);
    CHECK(wcscmp(g_cap_final_text, g_text_fresh_recommit) == 0);
    CHECK(params.dwStatus == G_STATUS_SENTINEL);

    /* --------------------------------------------------------------------- */
    /* 3. Decommit+recommit, release+same-VA recommit, heap free+reuse       */
    /*    all before 0x4c8 delivery                                          */
    /* --------------------------------------------------------------------- */
    WCHAR *vm_recommit = (WCHAR *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    WCHAR *vm_release  = (WCHAR *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    WCHAR *heap_buf    = (WCHAR *)HeapAlloc(GetProcessHeap(), 0u, 256u * sizeof(WCHAR));
    CHECK(vm_recommit != NULL && vm_release != NULL && heap_buf != NULL);
    copy_wstr(vm_recommit, 256u, g_text_stale_decommit_rec);
    copy_wstr(vm_release, 256u, g_text_stale_release_rec);
    copy_wstr(heap_buf, 256u, g_text_stale_heap);

    WCHAR prev_at_barrier_recommit[256];
    WCHAR prev_at_barrier_release[256];
    WCHAR prev_at_barrier_heap[256];
    prev_at_barrier_recommit[0] = 0;
    prev_at_barrier_release[0]  = 0;
    prev_at_barrier_heap[0]     = 0;

    init_params_buf(&params, ready_ev, fail_ev, G_STATUS_SENTINEL);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev) &&
          ResetEvent(ev_visible) && ResetEvent(ev_gate_go) &&
          ResetEvent(ev_step_1) && ResetEvent(ev_step_2) && ResetEvent(ev_step_3));
    arm_case(MODE_GATED, NULL, &params, ready_ev, fail_ev);
    g_forbidden[0]      = g_text_stale_decommit_rec;
    g_forbidden[1]      = g_text_stale_release_rec;
    g_forbidden[2]      = g_text_reused_same_va;
    g_forbidden[3]      = g_text_stale_heap;
    g_forbidden[4]      = g_text_reused_heap;
    g_watch_text[0]     = g_text_barrier_recommit;
    g_watch_event[0]    = ev_step_1;
    g_watch_prev_dst[0] = prev_at_barrier_recommit;
    g_watch_text[1]     = g_text_barrier_release;
    g_watch_event[1]    = ev_step_2;
    g_watch_prev_dst[1] = prev_at_barrier_release;
    g_watch_text[2]     = g_text_barrier_heap;
    g_watch_event[2]    = ev_step_3;
    g_watch_prev_dst[2] = prev_at_barrier_heap;

    WorkerRecommitCtx w3;
    memset(&w3, 0, sizeof(w3));
    w3.params      = &params;
    w3.ready_ev    = ready_ev;
    w3.ev_visible  = ev_visible;
    w3.ev_gate_go  = ev_gate_go;
    w3.ev_step_3   = ev_step_3;
    w3.vm_recommit = vm_recommit;
    w3.vm_release  = vm_release;
    w3.heap_buf    = heap_buf;

    th = CreateThread(NULL, 0u, worker_recommit_proc, &w3, 0u, NULL);
    CHECK(th != NULL);

    rc = pShowReconnectDialog(NULL, &params);
    g_mode = MODE_IDLE;
    CHECK(SetEvent(ev_gate_go));
    CHECK(WaitForSingleObject(th, G_JOIN_MS) == WAIT_OBJECT_0);
    wrc = 0xFFFFFFFFu;
    CHECK(GetExitCodeThread(th, &wrc) && wrc == 0u);
    CHECK(CloseHandle(th));

    CHECK(VirtualFree(vm_recommit, 0u, MEM_RELEASE));
    if (w3.reused_same_va) {
        CHECK(w3.reused_vm_out == vm_release);
    }
    if (w3.reused_vm_out != NULL) {
        CHECK(VirtualFree(w3.reused_vm_out, 0u, MEM_RELEASE));
    }
    if (w3.heap_buf != NULL) {
        CHECK(HeapFree(GetProcessHeap(), 0u, w3.heap_buf));
    }
    if (w3.reused_heap_out != NULL) {
        CHECK(HeapFree(GetProcessHeap(), 0u, w3.reused_heap_out));
    }

    CHECK(rc == G_ERROR_SUCCESS);
    CHECK(!g_watchdog_fired && !g_gate_timed_out && !g_cap_missing_ctrl &&
          g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(!g_saw_forbidden);
    CHECK(w3.recommit_zeroed);
    /* After decommit+recommit, pre-decommit text must never appear: control holds
     * either the zeroed recommitted page ("") or the prior seed text if rejected. */
    CHECK(prev_at_barrier_recommit[0] == 0 ||
          wcscmp(prev_at_barrier_recommit, g_text_seed_recommit) == 0);
    /* Retired MEM_RELEASE + same-VA recommit must be rejected without touching control. */
    CHECK(wcscmp(prev_at_barrier_release, g_text_barrier_recommit) == 0);
    /* Retired HeapFree + HeapAlloc reuse must be rejected without touching control. */
    CHECK(wcscmp(prev_at_barrier_heap, g_text_barrier_release) == 0);
    CHECK(wcscmp(w3.ctrl_final, g_text_barrier_heap) == 0);
    CHECK(wcscmp(g_cap_final_text, g_text_barrier_heap) == 0);
    CHECK(params.dwStatus == G_STATUS_SENTINEL);

    /* --------------------------------------------------------------------- */
    /* 4. Worker #7 visible text -> IDCANCEL (1223) -> post-close #7/#6      */
    /* --------------------------------------------------------------------- */
    init_params_buf(&params, ready_ev, fail_ev, 0u);
    CHECK(ResetEvent(ready_ev) && ResetEvent(fail_ev) &&
          ResetEvent(ev_visible) && ResetEvent(ev_step_1) &&
          ResetEvent(ev_allow_post_close));
    arm_case(MODE_DIRECT, owner, &params, ready_ev, fail_ev);
    g_watch_text[0]  = g_text_cancel_visible;
    g_watch_event[0] = ev_step_1;

    WorkerCancelCtx w4;
    memset(&w4, 0, sizeof(w4));
    w4.params              = &params;
    w4.ready_ev            = ready_ev;
    w4.ev_visible          = ev_visible;
    w4.ev_step_1           = ev_step_1;
    w4.ev_allow_post_close = ev_allow_post_close;
    w4.guard_ptr           = guard_ptr;

    th = CreateThread(NULL, 0u, worker_cancel_proc, &w4, 0u, NULL);
    CHECK(th != NULL);

    rc = pShowReconnectDialog(owner, &params);
    g_mode = MODE_IDLE;
    CHECK(SetEvent(ev_allow_post_close));
    CHECK(WaitForSingleObject(th, G_JOIN_MS) == WAIT_OBJECT_0);
    wrc = 0xFFFFFFFFu;
    CHECK(GetExitCodeThread(th, &wrc) && wrc == 0u);
    CHECK(CloseHandle(th));

    CHECK(rc == G_ERROR_CANCELLED);
    CHECK(!g_watchdog_fired && !g_cap_missing_ctrl && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_hdlg != NULL && g_cap_published_hwnd == g_cap_hdlg && params.hDlg == g_cap_hdlg);
    CHECK(g_cap_ready_signaled && !g_cap_fail_signaled);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_settext_count == 1);
    CHECK(wcscmp(w4.ctrl_before_cancel, g_text_cancel_visible) == 0);
    CHECK(wcscmp(g_cap_final_text, g_text_cancel_visible) == 0);
    CHECK(params.dwStatus == G_ERROR_CANCELLED);
    CHECK(is_closed_err(w4.gle_post_ui_valid));
    CHECK(is_closed_err(w4.gle_post_ui_guard));
    CHECK(is_closed_err(w4.gle_post_end));

    SetLastError(0u);
    pShowReconnectDialogUI(&params, g_text_post_close);
    CHECK(is_closed_err(GetLastError()));
    SetLastError(0u);
    pShowReconnectDialogEnd(&params);
    CHECK(is_closed_err(GetLastError()));
    CHECK(g_unexpected_dialogs == 0);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));
    CHECK(CloseHandle(ev_allow_post_close));
    CHECK(CloseHandle(ev_step_3));
    CHECK(CloseHandle(ev_step_2));
    CHECK(CloseHandle(ev_step_1));
    CHECK(CloseHandle(ev_gate_go));
    CHECK(CloseHandle(ev_visible));
    CHECK(CloseHandle(fail_ev));
    CHECK(CloseHandle(ready_ev));
    CHECK(FreeLibrary(mpr));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_threaded615");
    return 0;
}
