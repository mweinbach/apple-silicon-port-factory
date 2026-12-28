// Verified Win64 dynamic guest test for win32u.dll input delegation syscalls
// (win32u/delegate316.rs):
//   - win32u!NtUserDelegateInput
//   - win32u!NtUserHandleDelegatedInput
//   - win32u!NtUserUndelegateInput
//   - win32u!NtUserShellHandwritingDelegateInput
//   - win32u!NtUserShellHandwritingHandleDelegatedInput
//   - win32u!NtUserShellHandwritingUndelegateInput
// Still exception-backed:
//   - win32u!NtUserDelegateCapturePointers (requires CTouchProcessor capture
//     state transitions & WM_POINTERCAPTURECHANGED 0x024C).
//
// Exercises retail validation & error precedence, mouse-flag ERROR_NOT_SUPPORTED,
// AttachThreadInput, failed desktop switch, no delegation chains, 16 KiB
// (0x4000) guard-page probes, unaligned MSG reads, live guest-injected touch &
// pen WM_POINTER* routing, sent-only pumping with bounded waits, PM_NOREMOVE vs
// PM_REMOVE callback dispatch, actions 1 (Reassign) / 2 (Release) / 3 (Retain),
// FIFO prefix handling, NULL-callback delivery, reentrant mid-callback
// HandleDelegatedInput + UndelegateInput, layered ShellHandwriting -> regular
// delegation, window destruction, and receiver thread teardown.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_ALREADY_REGISTERED
#define ERROR_ALREADY_REGISTERED 1242u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

#ifndef PM_NOREMOVE
#define PM_NOREMOVE 0x0000u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef QS_SENDMESSAGE
#define QS_SENDMESSAGE 0x0040u
#endif
#ifndef PM_QS_SENDMESSAGE
#define PM_QS_SENDMESSAGE (QS_SENDMESSAGE << 16)
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif

#define D316_QS_MOUSEMOVE       0x0002u
#define D316_QS_MOUSEBUTTON     0x0004u
#define D316_QS_POINTER         0x1000u

#define D316_ACT_REASSIGN       1u
#define D316_ACT_RELEASE        2u
#define D316_ACT_RETAIN         3u

#define D316_PT_TOUCH           2u
#define D316_PT_PEN             3u
#define D316_FEEDBACK_NONE      3u

#define D316_PF_INRANGE         0x00000002u
#define D316_PF_INCONTACT       0x00000004u
#define D316_PF_DOWN            0x00010000u
#define D316_PF_UPDATE          0x00020000u
#define D316_PF_UP              0x00040000u

#define D316_WM_USER            0x0400u
#define D316_WM_POINTERUPDATE   0x0245u
#define D316_WM_POINTERDOWN     0x0246u
#define D316_WM_POINTERUP       0x0247u
#define D316_WM_POINTERENTER    0x0249u
#define D316_WM_POINTERLEAVE    0x024Au

#define D316_POINTER_INFO_SIZE  96u
#define D316_PEN_INFO_SIZE      120u
#define D316_TOUCH_INFO_SIZE    144u
#define D316_PTI_SIZE           152u
#define D316_PAGE_STRIDE        0x4000u
#define D316_WAIT_MS            5000u

typedef char check_msg_size[sizeof(MSG) == 48 ? 1 : -1];

typedef BOOL    (WINAPI *PFN_NtUserDelegateInput)(DWORD, ULONG_PTR, ULONG_PTR, HWND, DWORD);
typedef BOOL    (WINAPI *PFN_NtUserHandleDelegatedInput)(const MSG *, UINT);
typedef BOOL    (WINAPI *PFN_NtUserUndelegateInput)(HWND, UINT);
typedef BOOL    (WINAPI *PFN_NtUserShellHandwritingDelegateInput)(DWORD, ULONG_PTR, ULONG_PTR);
typedef BOOL    (WINAPI *PFN_NtUserShellHandwritingHandleDelegatedInput)(const MSG *, UINT);
typedef BOOL    (WINAPI *PFN_NtUserShellHandwritingUndelegateInput)(DWORD, UINT);

typedef BOOL    (WINAPI *PFN_InitializeTouchInjection)(UINT32, DWORD);
typedef BOOL    (WINAPI *PFN_InjectTouchInput)(UINT32, const void *);
typedef HANDLE  (WINAPI *PFN_CreateSyntheticPointerDevice)(UINT32, UINT32, DWORD);
typedef VOID    (WINAPI *PFN_DestroySyntheticPointerDevice)(HANDLE);
typedef BOOL    (WINAPI *PFN_InjectSyntheticPointerInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_GetPointerInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_GetPointerTouchInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_GetPointerPenInfo)(UINT32, void *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(MSG *, HWND, UINT, UINT, UINT);
typedef BOOL    (WINAPI *PFN_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PFN_AttachThreadInput)(DWORD, DWORD, BOOL);
typedef DWORD   (WINAPI *PFN_MsgWaitForMultipleObjectsEx)(DWORD, const HANDLE *, DWORD, DWORD, DWORD);
typedef HDESK   (WINAPI *PFN_CreateDesktopW)(LPCWSTR, LPCWSTR, void *, DWORD, ACCESS_MASK, void *);
typedef BOOL    (WINAPI *PFN_SetThreadDesktop)(HDESK);
typedef BOOL    (WINAPI *PFN_CloseDesktop)(HDESK);

static PFN_NtUserDelegateInput                         g_nt_delegate = NULL;
static PFN_NtUserHandleDelegatedInput                  g_nt_handle = NULL;
static PFN_NtUserUndelegateInput                       g_nt_undelegate = NULL;
static PFN_NtUserShellHandwritingDelegateInput         g_sh_delegate = NULL;
static PFN_NtUserShellHandwritingHandleDelegatedInput  g_sh_handle = NULL;
static PFN_NtUserShellHandwritingUndelegateInput       g_sh_undelegate = NULL;

static PFN_CreateWindowExW              g_create_window = NULL;
static PFN_DestroyWindow                g_destroy_window = NULL;
static PFN_RegisterClassExW             g_register_class = NULL;
static PFN_UnregisterClassW             g_unregister_class = NULL;
static PFN_PeekMessageW                 g_peek_message = NULL;
static PFN_DefWindowProcW               g_def_wndproc = NULL;
static PFN_MsgWaitForMultipleObjectsEx  g_msg_wait = NULL;
static PFN_CreateDesktopW               g_create_desktop = NULL;
static PFN_SetThreadDesktop             g_set_desktop = NULL;
static PFN_CloseDesktop                 g_close_desktop = NULL;

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void build_touch_info(
    unsigned char out[D316_TOUCH_INFO_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, D316_TOUCH_INFO_SIZE);
    wr_u32(out, 0, D316_PT_TOUCH);
    wr_u32(out, 4, id);
    wr_u32(out, 12, flags);
    wr_i32(out, 32, x);
    wr_i32(out, 36, y);
    wr_u32(out, 100, 1u);
    wr_i32(out, 104, x - 2);
    wr_i32(out, 108, y - 2);
    wr_i32(out, 112, x + 2);
    wr_i32(out, 116, y + 2);
}

static void build_pen_pti(
    unsigned char out[D316_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, D316_PTI_SIZE);
    wr_u32(out, 0, D316_PT_PEN);
    wr_u32(out, 8, D316_PT_PEN);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, 512u);
}

static int msg_equal(const MSG *a, const MSG *b) {
    return a->hwnd == b->hwnd
        && a->message == b->message
        && a->wParam == b->wParam
        && a->lParam == b->lParam
        && a->time == b->time
        && a->pt.x == b->pt.x
        && a->pt.y == b->pt.y;
}

static LRESULT CALLBACK simple_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

// Bounded sent-only wait: pumps incoming SendMessage (e.g. WM_NCHITTEST)
// without consuming posted or WM_POINTER* input messages.
static int wait_event_sent_pump(HANDLE ev, DWORD timeout_ms) {
    DWORD start = GetTickCount();
    MSG m;
    for (;;) {
        g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
        DWORD elapsed = GetTickCount() - start;
        if (elapsed >= timeout_ms) {
            return WaitForSingleObject(ev, 0) == WAIT_OBJECT_0 ? 1 : 0;
        }
        DWORD rem = timeout_ms - elapsed;
        DWORD r = g_msg_wait(1, &ev, rem, QS_SENDMESSAGE, 0);
        if (r == WAIT_OBJECT_0) {
            g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
            return 1;
        }
        if (r == WAIT_OBJECT_0 + 1) {
            continue;
        }
        return 0;
    }
}

// ---------------------------------------------------------------------------
// Shared receiver callback state
// ---------------------------------------------------------------------------

#define MAX_SAVED 64

static volatile LONG g_reg_action = D316_ACT_REASSIGN;
static volatile LONG g_reg_hits = 0;
static volatile LONG g_reg_last_tid = 0;
static volatile ULONG_PTR g_reg_last_ctx = 0;
static MSG g_reg_saved[MAX_SAVED];
static volatile LONG g_reg_saved_count = 0;
static PFN_GetPointerInfo g_pointer_info;
static BOOL (WINAPI *g_input_source)(DWORD *);
static volatile LONG g_frame_errors;

static UINT CALLBACK reg_delegate_cb(const MSG *msg, ULONG_PTR ctx) {
    LONG idx = InterlockedIncrement(&g_reg_hits) - 1;
    InterlockedExchange(&g_reg_last_tid, (LONG)GetCurrentThreadId());
    g_reg_last_ctx = ctx;
    if (msg != NULL && idx >= 0 && idx < MAX_SAVED) {
        unsigned char pi[D316_POINTER_INFO_SIZE];
        DWORD source[2];
        if (!g_pointer_info((UINT32)(msg->wParam & 0xffff), pi)
            || !g_input_source(source) || source[1] != 2
            || source[0] != (rd_u32(pi, 0) == D316_PT_PEN ? 8u : 4u)) {
            InterlockedIncrement(&g_frame_errors);
        }
        g_reg_saved[idx] = *msg;
        InterlockedExchange(&g_reg_saved_count, idx + 1);
    }
    return (UINT)InterlockedCompareExchange(&g_reg_action, 0, 0);
}

static volatile LONG g_sh_action = D316_ACT_REASSIGN;
static volatile LONG g_sh_hits = 0;
static volatile LONG g_sh_last_tid = 0;
static volatile ULONG_PTR g_sh_last_ctx = 0;
static MSG g_sh_saved[MAX_SAVED];
static volatile LONG g_sh_saved_count = 0;

static UINT CALLBACK sh_delegate_cb(const MSG *msg, ULONG_PTR ctx) {
    LONG idx = InterlockedIncrement(&g_sh_hits) - 1;
    InterlockedExchange(&g_sh_last_tid, (LONG)GetCurrentThreadId());
    g_sh_last_ctx = ctx;
    if (msg != NULL && idx >= 0 && idx < MAX_SAVED) {
        g_sh_saved[idx] = *msg;
        InterlockedExchange(&g_sh_saved_count, idx + 1);
    }
    return (UINT)InterlockedCompareExchange(&g_sh_action, 0, 0);
}

static HWND g_reentrant_hwnd = NULL;
static volatile LONG g_reentrant_handle_ok = 0;
static volatile LONG g_reentrant_undel_ok = 0;

static UINT CALLBACK reentrant_delegate_cb(const MSG *msg, ULONG_PTR ctx) {
    (void)ctx;
    if (msg != NULL && g_nt_handle(msg, D316_ACT_RELEASE)) {
        InterlockedExchange(&g_reentrant_handle_ok, 1);
    }
    if (g_reentrant_hwnd != NULL && g_nt_undelegate(g_reentrant_hwnd, D316_ACT_RELEASE)) {
        InterlockedExchange(&g_reentrant_undel_ok, 1);
    }
    return D316_ACT_RETAIN;
}

// ---------------------------------------------------------------------------
// Receiver worker thread protocol
// ---------------------------------------------------------------------------

enum {
    CMD_NONE = 0,
    CMD_STOP = 1,
    CMD_REGISTER_SELF = 2,
    CMD_PUMP_CHECK = 3,
    CMD_ACTION3_NULL = 4,
    CMD_HANDLE_GUARD_TESTS = 5,
    CMD_HANDLE_IDX = 6,
    CMD_NULL_CB_PUMP = 7,
    CMD_REGISTER_REENTRANT = 8,
    CMD_SH_PUMP = 9,
    CMD_SH_GUARD_AND_REASSIGN = 10,
    CMD_RELEASE_GUARD_TAIL = 11,
    CMD_DRAIN_NULL_CB = 12,
};

typedef struct WorkerState {
    HANDLE ev_ready;
    HANDLE ev_cmd;
    HANDLE ev_done;
    const WCHAR *cls_name;
    DWORD tid;
    HWND own_hwnd;
    int cmd;
    HWND arg_hwnd;
    ULONG_PTR arg_cb;
    ULONG_PTR arg_ctx;
    UINT arg_idx;
    UINT arg_act;
    unsigned char *guard_base;
    int result;
    DWORD result_err;
    MSG out_msg;
    int extra_ok;
} WorkerState;

static int send_worker_cmd(WorkerState *ws, int cmd) {
    ws->cmd = cmd;
    ws->result = 0;
    ws->result_err = 0;
    ws->extra_ok = 0;
    ResetEvent(ws->ev_done);
    SetEvent(ws->ev_cmd);
    return wait_event_sent_pump(ws->ev_done, D316_WAIT_MS);
}

static DWORD WINAPI receiver_thread(LPVOID param) {
    WorkerState *ws = (WorkerState *)param;
    MSG m;
    g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE);
    ws->tid = GetCurrentThreadId();

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = simple_wndproc;
    wc.lpszClassName = ws->cls_name;
    g_register_class(&wc);
    ws->own_hwnd = g_create_window(
        0, ws->cls_name, NULL, WS_POPUP | WS_VISIBLE,
        220, 20, 60, 60, NULL, NULL, NULL, NULL
    );

    SetEvent(ws->ev_ready);

    for (;;) {
        if (!wait_event_sent_pump(ws->ev_cmd, D316_WAIT_MS)) {
            break;
        }
        ResetEvent(ws->ev_cmd);
        int cmd = ws->cmd;
        if (cmd == CMD_STOP) {
            ws->result = 1;
            SetEvent(ws->ev_done);
            break;
        }
        if (cmd == CMD_REGISTER_SELF) {
            SetLastError(0x3161u);
            ws->result = g_nt_delegate(0, ws->arg_cb, ws->arg_ctx, ws->arg_hwnd, D316_QS_POINTER) ? 1 : 0;
            ws->result_err = GetLastError();
        } else if (cmd == CMD_PUMP_CHECK) {
            // 1. Sent-only pump must NOT fire callback.
            LONG before = InterlockedCompareExchange(&g_reg_hits, 0, 0);
            g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
            LONG after_sent = InterlockedCompareExchange(&g_reg_hits, 0, 0);
            // MWMO_INPUTAVAILABLE must still see already-peeked input. A
            // thread-message filter cannot remove a window pointer packet.
            BOOL available = g_msg_wait(0, NULL, 0, D316_QS_POINTER, 4) == WAIT_OBJECT_0;
            BOOL wrong_target = g_peek_message(&m, (HWND)(intptr_t)-1, 0x245, 0x24a, PM_REMOVE);
            // 2. PM_NOREMOVE peeks delegated message without firing callback.
            BOOL peek_ok = g_peek_message(&m, NULL, 0x245, 0x24a, PM_NOREMOVE);
            LONG after_noremove = InterlockedCompareExchange(&g_reg_hits, 0, 0);
            // 3. PM_REMOVE runs callback on this thread.
            while (g_peek_message(&m, NULL, 0x245, 0x24a, PM_REMOVE)) {}
            LONG after_remove = InterlockedCompareExchange(&g_reg_hits, 0, 0);
            ws->extra_ok = available && !wrong_target && after_sent == before
                && after_noremove == before && peek_ok
                && g_msg_wait(0, NULL, 0, D316_QS_POINTER, 4) == WAIT_TIMEOUT;
            ws->result = (int)after_remove;
        } else if (cmd == CMD_ACTION3_NULL) {
            SetLastError(0x7777u);
            BOOL ok3 = g_nt_handle(NULL, D316_ACT_RETAIN);
            DWORD err3 = GetLastError();
            SetLastError(0);
            BOOL bad_act = g_nt_handle(NULL, 0);
            DWORD err0 = GetLastError();
            SetLastError(0);
            BOOL bad_null = g_nt_handle(NULL, D316_ACT_RELEASE);
            DWORD err_null = GetLastError();
            ws->result = (ok3 && err3 == 0x7777u && !bad_act && err0 == ERROR_INVALID_PARAMETER
                && !bad_null && err_null == ERROR_INVALID_PARAMETER) ? 1 : 0;
        } else if (cmd == CMD_HANDLE_GUARD_TESTS) {
            unsigned char *base = ws->guard_base;
            unsigned char *guard = base + D316_PAGE_STRIDE;
            int ok = 1;
            // Guard page pointer -> 87, no crash.
            SetLastError(0);
            if (g_nt_handle((const MSG *)guard, D316_ACT_RELEASE) || GetLastError() != ERROR_INVALID_PARAMETER) {
                ok = 0;
            }
            // Straddling 1 byte into guard page -> 87, no crash.
            SetLastError(0);
            if (g_nt_handle((const MSG *)(guard - sizeof(MSG) + 1), D316_ACT_RELEASE)
                || GetLastError() != ERROR_INVALID_PARAMETER) {
                ok = 0;
            }
            // Unaligned RW copy (base + 1) -> handles FIFO prefix through idx 1 (Reassign).
            memcpy(base + 1, &g_reg_saved[1], sizeof(MSG));
            if (!g_nt_handle((const MSG *)(base + 1), D316_ACT_REASSIGN)) {
                ok = 0;
            }
            ws->result = ok;
        } else if (cmd == CMD_RELEASE_GUARD_TAIL) {
            unsigned char *guard = ws->guard_base + D316_PAGE_STRIDE;
            int ok = 1;
            // Exact guard-boundary RW copy (guard - sizeof(MSG)) -> discards remaining through last idx.
            LONG last = InterlockedCompareExchange(&g_reg_saved_count, 0, 0) - 1;
            if (last >= 2) {
                memcpy(guard - sizeof(MSG), &g_reg_saved[last], sizeof(MSG));
                if (!g_nt_handle((const MSG *)(guard - sizeof(MSG)), D316_ACT_RELEASE)) {
                    ok = 0;
                }
                // Repeating on already-handled message must fail with 87.
                SetLastError(0);
                if (g_nt_handle((const MSG *)(guard - sizeof(MSG)), D316_ACT_RELEASE)
                    || GetLastError() != ERROR_INVALID_PARAMETER) {
                    ok = 0;
                }
            } else {
                ok = 0;
            }
            ws->result = ok;
        } else if (cmd == CMD_HANDLE_IDX) {
            ws->result = g_nt_handle(&g_reg_saved[ws->arg_idx], ws->arg_act) ? 1 : 0;
            ws->result_err = GetLastError();
        } else if (cmd == CMD_NULL_CB_PUMP) {
            MSG peeked, removed;
            memset(&peeked, 0, sizeof(peeked));
            memset(&removed, 0, sizeof(removed));
            BOOL p1 = g_peek_message(&peeked, NULL, 0x245, 0x24a, PM_NOREMOVE);
            BOOL p2 = g_peek_message(&removed, NULL, 0x245, 0x24a, PM_REMOVE);
            int ok = (p1 && p2 && msg_equal(&peeked, &removed)) ? 1 : 0;
            if (ok && !g_nt_handle(&removed, D316_ACT_REASSIGN)) {
                ok = 0;
            }
            ws->out_msg = removed;
            ws->result = ok;
        } else if (cmd == CMD_DRAIN_NULL_CB) {
            int ok = 1;
            while (g_peek_message(&m, NULL, 0x245, 0x24a, PM_REMOVE)) {
                if (!g_nt_handle(&m, D316_ACT_RELEASE)) {
                    ok = 0;
                }
            }
            ws->result = ok;
        } else if (cmd == CMD_REGISTER_REENTRANT) {
            g_reentrant_hwnd = ws->arg_hwnd;
            InterlockedExchange(&g_reentrant_handle_ok, 0);
            InterlockedExchange(&g_reentrant_undel_ok, 0);
            ws->result = g_nt_delegate(
                0, (ULONG_PTR)(void *)reentrant_delegate_cb, 0x99u, ws->arg_hwnd, D316_QS_POINTER
            ) ? 1 : 0;
        } else if (cmd == CMD_SH_PUMP) {
            while (g_peek_message(&m, NULL, 0x245, 0x24a, PM_REMOVE)) {}
            ws->result = (int)InterlockedCompareExchange(&g_sh_hits, 0, 0);
        } else if (cmd == CMD_SH_GUARD_AND_REASSIGN) {
            unsigned char *base = ws->guard_base;
            unsigned char *guard = base + D316_PAGE_STRIDE;
            int ok = 1;
            // Action 3 with NULL succeeds preserving LastError.
            SetLastError(0x8888u);
            if (!g_sh_handle(NULL, D316_ACT_RETAIN) || GetLastError() != 0x8888u) {
                ok = 0;
            }
            // Guard-straddling MSG fails 87 without crashing.
            SetLastError(0);
            if (g_sh_handle((const MSG *)(guard - sizeof(MSG) + 1), D316_ACT_RELEASE)
                || GetLastError() != ERROR_INVALID_PARAMETER) {
                ok = 0;
            }
            // Reassign all saved ShellHandwriting messages using unaligned RW copy (base + 3).
            LONG last = InterlockedCompareExchange(&g_sh_saved_count, 0, 0) - 1;
            if (last >= 0) {
                memcpy(base + 3, &g_sh_saved[last], sizeof(MSG));
                if (!g_sh_handle((const MSG *)(base + 3), D316_ACT_REASSIGN)) {
                    ok = 0;
                }
            } else {
                ok = 0;
            }
            ws->result = ok;
        }
        SetEvent(ws->ev_done);
    }

    if (ws->own_hwnd != NULL) {
        g_destroy_window(ws->own_hwnd);
    }
    g_unregister_class(ws->cls_name, NULL);
    return 0;
}

typedef struct DeskWorker {
    HANDLE ev_ready;
    HANDLE ev_stop;
    DWORD tid;
    int ok;
} DeskWorker;

static DWORD WINAPI other_desktop_thread(LPVOID param) {
    DeskWorker *dw = (DeskWorker *)param;
    HDESK hdesk = g_create_desktop(L"del316_alt_desk", NULL, NULL, 0, 0x000F01FFu, NULL);
    if (hdesk != NULL && !g_set_desktop(hdesk) && GetLastError() == ERROR_NOT_SUPPORTED) {
        MSG m;
        g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE);
        dw->tid = GetCurrentThreadId();
        dw->ok = 1;
    }
    SetEvent(dw->ev_ready);
    wait_event_sent_pump(dw->ev_stop, D316_WAIT_MS);
    if (hdesk != NULL) {
        g_close_desktop(hdesk);
    }
    return 0;
}

static DWORD WINAPI short_lived_receiver(LPVOID param) {
    WorkerState *ws = (WorkerState *)param;
    MSG m;
    g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE);
    ws->tid = GetCurrentThreadId();
    SetEvent(ws->ev_ready);
    wait_event_sent_pump(ws->ev_cmd, D316_WAIT_MS);
    return 0;
}

static void init_worker_events(WorkerState *ws) {
    memset(ws, 0, sizeof(*ws));
    ws->ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    ws->ev_cmd = CreateEventW(NULL, TRUE, FALSE, NULL);
    ws->ev_done = CreateEventW(NULL, TRUE, FALSE, NULL);
}

static void close_worker_events(WorkerState *ws) {
    if (ws->ev_ready) CloseHandle(ws->ev_ready);
    if (ws->ev_cmd) CloseHandle(ws->ev_cmd);
    if (ws->ev_done) CloseHandle(ws->ev_done);
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(win32u != NULL);
    CHECK(user32 != NULL);

    BIND(win32u, NtUserDelegateInput, PFN_NtUserDelegateInput);
    BIND(win32u, NtUserHandleDelegatedInput, PFN_NtUserHandleDelegatedInput);
    BIND(win32u, NtUserUndelegateInput, PFN_NtUserUndelegateInput);
    BIND(win32u, NtUserShellHandwritingDelegateInput, PFN_NtUserShellHandwritingDelegateInput);
    BIND(win32u, NtUserShellHandwritingHandleDelegatedInput, PFN_NtUserShellHandwritingHandleDelegatedInput);
    BIND(win32u, NtUserShellHandwritingUndelegateInput, PFN_NtUserShellHandwritingUndelegateInput);

    CHECK(GetProcAddress(win32u, "NtUserDelegateCapturePointers") != NULL);

    BIND(user32, InitializeTouchInjection, PFN_InitializeTouchInjection);
    BIND(user32, InjectTouchInput, PFN_InjectTouchInput);
    BIND(user32, CreateSyntheticPointerDevice, PFN_CreateSyntheticPointerDevice);
    BIND(user32, DestroySyntheticPointerDevice, PFN_DestroySyntheticPointerDevice);
    BIND(user32, InjectSyntheticPointerInput, PFN_InjectSyntheticPointerInput);
    BIND(user32, GetPointerInfo, PFN_GetPointerInfo);
    BIND(user32, GetPointerTouchInfo, PFN_GetPointerTouchInfo);
    BIND(user32, GetPointerPenInfo, PFN_GetPointerPenInfo);
    BIND(user32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(user32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, PeekMessageW, PFN_PeekMessageW);
    BIND(user32, PostMessageW, PFN_PostMessageW);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(user32, AttachThreadInput, PFN_AttachThreadInput);
    BIND(user32, MsgWaitForMultipleObjectsEx, PFN_MsgWaitForMultipleObjectsEx);
    BIND(user32, CreateDesktopW, PFN_CreateDesktopW);
    BIND(user32, SetThreadDesktop, PFN_SetThreadDesktop);
    BIND(user32, CloseDesktop, PFN_CloseDesktop);

    CHECK(is_port_builtin(win32u) && is_port_builtin(user32));
    g_pointer_info = pGetPointerInfo;
    g_input_source = (void *)GetProcAddress(user32, "GetCurrentInputMessageSource");
    CHECK(g_input_source != NULL);
#define WRAPPER(dst, name, slot) do { \
    dst = (PFN_NtUser##name)(void *)GetProcAddress(user32, MAKEINTRESOURCEA(slot)); \
    CHECK(dst && (FARPROC)(void *)dst == GetProcAddress(user32, #name)); \
} while (0)
    WRAPPER(g_nt_delegate, DelegateInput, 2503);
    WRAPPER(g_nt_undelegate, UndelegateInput, 2504);
    WRAPPER(g_nt_handle, HandleDelegatedInput, 2505);
    WRAPPER(g_sh_delegate, ShellHandwritingDelegateInput, 2800);
    WRAPPER(g_sh_undelegate, ShellHandwritingUndelegateInput, 2801);
    WRAPPER(g_sh_handle, ShellHandwritingHandleDelegatedInput, 2802);
#undef WRAPPER
    CHECK(!pNtUserShellHandwritingHandleDelegatedInput(NULL, D316_ACT_RELEASE));
    g_create_window = pCreateWindowExW;
    g_destroy_window = pDestroyWindow;
    g_register_class = pRegisterClassExW;
    g_unregister_class = pUnregisterClassW;
    g_peek_message = pPeekMessageW;
    g_def_wndproc = pDefWindowProcW;
    g_msg_wait = pMsgWaitForMultipleObjectsEx;
    g_create_desktop = pCreateDesktopW;
    g_set_desktop = pSetThreadDesktop;
    g_close_desktop = pCloseDesktop;

    // 16 KiB (0x4000) RW + NOACCESS guard buffer.
    unsigned char *guard_base = (unsigned char *)VirtualAlloc(
        NULL, D316_PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(guard_base != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_base + D316_PAGE_STRIDE, D316_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // Create owner window H on main thread A.
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = simple_wndproc;
    wc.lpszClassName = L"del316_owner_cls";
    CHECK(pRegisterClassExW(&wc) != 0);
    HWND hwnd_a = pCreateWindowExW(
        0, L"del316_owner_cls", NULL, WS_POPUP | WS_VISIBLE,
        20, 20, 140, 140, NULL, NULL, NULL, NULL
    );
    CHECK(hwnd_a != NULL);
    CHECK(pInitializeTouchInjection(4, D316_FEEDBACK_NONE));

    // Start receiver thread B and ShellHandwriting receiver thread C.
    WorkerState wb, wc_st;
    init_worker_events(&wb);
    init_worker_events(&wc_st);
    CHECK(wb.ev_ready && wb.ev_cmd && wb.ev_done);
    CHECK(wc_st.ev_ready && wc_st.ev_cmd && wc_st.ev_done);
    wb.cls_name = L"del316_recv_b";
    wc_st.cls_name = L"del316_recv_c";
    wb.guard_base = guard_base;
    wc_st.guard_base = guard_base;

    HANDLE hb = CreateThread(NULL, 0, receiver_thread, &wb, 0, NULL);
    HANDLE hc = CreateThread(NULL, 0, receiver_thread, &wc_st, 0, NULL);
    CHECK(hb != NULL && hc != NULL);
    CHECK(wait_event_sent_pump(wb.ev_ready, D316_WAIT_MS));
    CHECK(wait_event_sent_pump(wc_st.ev_ready, D316_WAIT_MS));
    CHECK(wb.tid != 0 && wb.own_hwnd != NULL);
    CHECK(wc_st.tid != 0 && wc_st.own_hwnd != NULL);

    // -----------------------------------------------------------------------
    // 1. Validation & error precedence
    // -----------------------------------------------------------------------
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, NULL, D316_QS_POINTER));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(!pNtUserUndelegateInput(NULL, D316_ACT_RELEASE));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // Invalid flags -> 87.
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, 0x2000u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Unsupported mouse delegation flags -> ERROR_NOT_SUPPORTED (50).
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, D316_QS_MOUSEMOVE));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, D316_QS_MOUSEBUTTON | D316_QS_POINTER));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    // Same thread (0 or own tid) -> ERROR_ACCESS_DENIED (5).
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(0, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, D316_QS_POINTER));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Non-existent receiver TID -> 87.
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(0x7FFF9999u, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, D316_QS_POINTER));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Attached receiver queue -> 5 (regular) / 87 (ShellHandwriting).
    CHECK(pAttachThreadInput(wb.tid, wc_st.tid, TRUE));
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, D316_QS_POINTER));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(!pNtUserShellHandwritingDelegateInput(wb.tid, (ULONG_PTR)(void *)sh_delegate_cb, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pAttachThreadInput(wb.tid, wc_st.tid, FALSE));

    // A rejected switch to an inactive desktop leaves the worker on our desktop.
    DeskWorker dw;
    memset(&dw, 0, sizeof(dw));
    dw.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    dw.ev_stop = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(dw.ev_ready && dw.ev_stop);
    HANDLE hd = CreateThread(NULL, 0, other_desktop_thread, &dw, 0, NULL);
    CHECK(hd != NULL);
    CHECK(wait_event_sent_pump(dw.ev_ready, D316_WAIT_MS));
    CHECK(dw.ok && dw.tid != 0);
    SetLastError(0);
    CHECK(pNtUserDelegateInput(dw.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, D316_QS_POINTER));
    CHECK(pNtUserUndelegateInput(hwnd_a, D316_ACT_RELEASE));
    CHECK(pNtUserShellHandwritingDelegateInput(dw.tid, (ULONG_PTR)(void *)sh_delegate_cb, 0));
    CHECK(pNtUserShellHandwritingUndelegateInput(dw.tid, D316_ACT_RELEASE));
    SetEvent(dw.ev_stop);
    CHECK(wait_event_sent_pump(hd, D316_WAIT_MS));
    CloseHandle(hd);
    CloseHandle(dw.ev_ready);
    CloseHandle(dw.ev_stop);

    // Non-receiver HandleDelegatedInput -> 5; ShellHandwriting target 0 -> 87.
    SetLastError(0);
    CHECK(!pNtUserHandleDelegatedInput(NULL, D316_ACT_RETAIN));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(!pNtUserShellHandwritingDelegateInput(0, (ULONG_PTR)(void *)sh_delegate_cb, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Register via receiver B with target_tid==0 (preserves LastError).
    wb.arg_hwnd = hwnd_a;
    wb.arg_cb = (ULONG_PTR)(void *)reg_delegate_cb;
    wb.arg_ctx = 0;
    CHECK(send_worker_cmd(&wb, CMD_REGISTER_SELF));
    CHECK(wb.result == 1 && wb.result_err == 0x3161u);

    // Duplicate with ctx==0 -> ERROR_ALREADY_REGISTERED (1242); ctx!=0 -> 5.
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, D316_QS_POINTER));
    CHECK(GetLastError() == ERROR_ALREADY_REGISTERED);
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0x42u, hwnd_a, D316_QS_POINTER));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // No chains: B (receiver) cannot delegate its own window to C.
    SetLastError(0);
    CHECK(!pNtUserDelegateInput(wc_st.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, wb.own_hwnd, D316_QS_POINTER));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // ShellHandwriting cannot target existing regular receiver B -> 5.
    SetLastError(0);
    CHECK(!pNtUserShellHandwritingDelegateInput(wb.tid, (ULONG_PTR)(void *)sh_delegate_cb, 0));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Undelegate invalid action (3) -> 87, then valid undelegate -> TRUE, repeat -> 87.
    SetLastError(0);
    CHECK(!pNtUserUndelegateInput(hwnd_a, D316_ACT_RETAIN));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserUndelegateInput(hwnd_a, D316_ACT_RELEASE));
    SetLastError(0);
    CHECK(!pNtUserUndelegateInput(hwnd_a, D316_ACT_RELEASE));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 2. Live touch WM_POINTER* delegation: Action 1 (Reassign) + GetPointerInfo
    // -----------------------------------------------------------------------
    InterlockedExchange(&g_reg_hits, 0);
    InterlockedExchange(&g_reg_saved_count, 0);
    InterlockedExchange(&g_reg_action, D316_ACT_REASSIGN);
    CHECK(pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0xCAFE1234u, hwnd_a, D316_QS_POINTER));

    // Non-pointer PostMessageW must NOT be intercepted by delegation.
    CHECK(pPostMessageW(hwnd_a, D316_WM_USER + 7, 0x11, 0x22));
    MSG m;
    CHECK(pPeekMessageW(&m, hwnd_a, D316_WM_USER + 7, D316_WM_USER + 7, PM_REMOVE));
    CHECK(m.wParam == 0x11 && m.lParam == 0x22);

    unsigned char t_down[D316_TOUCH_INFO_SIZE];
    unsigned char t_up[D316_TOUCH_INFO_SIZE];
    build_touch_info(t_down, 1, 75, 75, D316_PF_DOWN | D316_PF_INRANGE | D316_PF_INCONTACT);
    build_touch_info(t_up, 1, 75, 75, D316_PF_UP);
    CHECK(pInjectTouchInput(1, t_down));
    CHECK(pInjectTouchInput(1, t_up));

    // Owner A must not see WM_POINTER* until receiver B pumps.
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE));

    CHECK(send_worker_cmd(&wb, CMD_ACTION3_NULL));
    CHECK(wb.result == 1);

    CHECK(send_worker_cmd(&wb, CMD_PUMP_CHECK));
    CHECK(wb.extra_ok == 1);
    CHECK(wb.result >= 4);
    CHECK((DWORD)InterlockedCompareExchange(&g_reg_last_tid, 0, 0) == wb.tid);
    CHECK(g_reg_last_ctx == 0xCAFE1234u);
    CHECK(g_frame_errors == 0);

    int saw_enter = 0, saw_down = 0, saw_up = 0, saw_leave = 0, saw_touch_info = 0;
    while (pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE)) {
        if (m.message == D316_WM_POINTERENTER) saw_enter = 1;
        if (m.message == D316_WM_POINTERDOWN) {
            saw_down = 1;
            unsigned char pi[D316_POINTER_INFO_SIZE];
            unsigned char ti[D316_TOUCH_INFO_SIZE];
            memset(pi, 0, sizeof(pi));
            memset(ti, 0, sizeof(ti));
            UINT32 pid = (UINT32)(m.wParam & 0xFFFFu);
            if (pGetPointerInfo(pid, pi) && rd_u32(pi, 0) == D316_PT_TOUCH
                && pGetPointerTouchInfo(pid, ti) && rd_u32(ti, 0) == D316_PT_TOUCH) {
                saw_touch_info = 1;
            }
        }
        if (m.message == D316_WM_POINTERUP) saw_up = 1;
        if (m.message == D316_WM_POINTERLEAVE) saw_leave = 1;
    }
    CHECK(saw_enter && saw_down && saw_up && saw_leave && saw_touch_info);

    // -----------------------------------------------------------------------
    // 3. Action 2 (Release / Discard)
    // -----------------------------------------------------------------------
    InterlockedExchange(&g_reg_hits, 0);
    InterlockedExchange(&g_reg_saved_count, 0);
    InterlockedExchange(&g_reg_action, D316_ACT_RELEASE);
    CHECK(pInjectTouchInput(1, t_down));
    CHECK(pInjectTouchInput(1, t_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_CHECK));
    CHECK(wb.result >= 4);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE));

    // -----------------------------------------------------------------------
    // 4. Pen WM_POINTER* + Action 3 (Retain) + 16 KiB guard & unaligned FIFO
    // -----------------------------------------------------------------------
    InterlockedExchange(&g_reg_hits, 0);
    InterlockedExchange(&g_reg_saved_count, 0);
    InterlockedExchange(&g_reg_action, D316_ACT_RETAIN);
    HANDLE pen_dev = pCreateSyntheticPointerDevice(D316_PT_PEN, 1, D316_FEEDBACK_NONE);
    CHECK(pen_dev != NULL);
    unsigned char p_down[D316_PTI_SIZE], p_upd[D316_PTI_SIZE], p_up[D316_PTI_SIZE];
    build_pen_pti(p_down, 1, 80, 80, D316_PF_DOWN | D316_PF_INRANGE | D316_PF_INCONTACT);
    build_pen_pti(p_upd, 1, 85, 85, D316_PF_UPDATE | D316_PF_INRANGE | D316_PF_INCONTACT);
    build_pen_pti(p_up, 1, 85, 85, D316_PF_UP);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_down, 1));
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_upd, 1));
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_up, 1));

    CHECK(send_worker_cmd(&wb, CMD_PUMP_CHECK));
    int retained = wb.result;
    CHECK(retained >= 5);
    // Second pump must NOT re-invoke callback on deferred events.
    CHECK(send_worker_cmd(&wb, CMD_PUMP_CHECK));
    CHECK(wb.result == retained);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE));

    // Guard-page probes + unaligned FIFO reassign (idx 0..1) + exact-boundary discard (rest).
    CHECK(send_worker_cmd(&wb, CMD_HANDLE_GUARD_TESTS));
    CHECK(wb.result == 1);

    int pen_got = 0, saw_pen_info = 0;
    while (pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE)) {
        pen_got++;
        if (m.message == D316_WM_POINTERDOWN) {
            unsigned char pen_info[D316_PEN_INFO_SIZE];
            memset(pen_info, 0, sizeof(pen_info));
            if (pGetPointerPenInfo((UINT32)(m.wParam & 0xFFFFu), pen_info)
                && rd_u32(pen_info, 0) == D316_PT_PEN) {
                saw_pen_info = 1;
            }
        }
    }
    CHECK(pen_got == 2 && saw_pen_info);
    // Releasing UP implicitly captures the contact and discards any
    // unretrieved reassigned prefix. Read the prefix before releasing it.
    CHECK(send_worker_cmd(&wb, CMD_RELEASE_GUARD_TAIL));
    CHECK(wb.result == 1);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE));

    // -----------------------------------------------------------------------
    // 5. Layered ShellHandwriting (A -> C) -> regular delegate (hwnd_a -> B) -> A
    // -----------------------------------------------------------------------
    InterlockedExchange(&g_sh_hits, 0);
    InterlockedExchange(&g_sh_saved_count, 0);
    InterlockedExchange(&g_sh_action, D316_ACT_RETAIN);
    InterlockedExchange(&g_reg_hits, 0);
    InterlockedExchange(&g_reg_saved_count, 0);
    InterlockedExchange(&g_reg_action, D316_ACT_REASSIGN);

    CHECK(g_sh_delegate(wc_st.tid, (ULONG_PTR)(void *)sh_delegate_cb, 0x55AAu));
    // Exact duplicate -> 1242.
    SetLastError(0);
    CHECK(!pNtUserShellHandwritingDelegateInput(wc_st.tid, (ULONG_PTR)(void *)sh_delegate_cb, 0x55AAu));
    CHECK(GetLastError() == ERROR_ALREADY_REGISTERED);

    CHECK(pInjectSyntheticPointerInput(pen_dev, p_down, 1));
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_up, 1));

    // C intercepts first and retains; B and A must not see events yet.
    CHECK(send_worker_cmd(&wc_st, CMD_SH_PUMP));
    CHECK(wc_st.result >= 4);
    CHECK((DWORD)InterlockedCompareExchange(&g_sh_last_tid, 0, 0) == wc_st.tid);
    CHECK(g_sh_last_ctx == 0x55AAu);
    CHECK(InterlockedCompareExchange(&g_reg_hits, 0, 0) == 0);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE));

    // C runs guard checks + ShellHandwritingHandleDelegatedInput(ACTION_REASSIGN) -> forwards to B!
    CHECK(send_worker_cmd(&wc_st, CMD_SH_GUARD_AND_REASSIGN));
    CHECK(wc_st.result == 1);

    // B pumps and reassigns to owner A!
    CHECK(send_worker_cmd(&wb, CMD_PUMP_CHECK));
    CHECK(wb.result >= 4);
    int layered_count = 0;
    while (pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE)) {
        layered_count++;
    }
    CHECK(layered_count >= 4);

    // Undelegate ShellHandwriting -> repeat fails 87.
    SetLastError(0);
    CHECK(!pNtUserShellHandwritingUndelegateInput(wc_st.tid, D316_ACT_RETAIN));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(g_sh_undelegate(wc_st.tid, D316_ACT_RELEASE));
    SetLastError(0);
    CHECK(!pNtUserShellHandwritingUndelegateInput(wc_st.tid, D316_ACT_RELEASE));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 6. NULL callback (0) + Reentrant mid-callback UndelegateInput
    // -----------------------------------------------------------------------
    CHECK(g_frame_errors == 0);
    CHECK(pNtUserUndelegateInput(hwnd_a, D316_ACT_RELEASE));
    CHECK(pNtUserDelegateInput(wb.tid, 0, 0, hwnd_a, D316_QS_POINTER));
    CHECK(pInjectTouchInput(1, t_down));
    CHECK(pInjectTouchInput(1, t_up));
    CHECK(send_worker_cmd(&wb, CMD_NULL_CB_PUMP));
    CHECK(wb.result == 1);
    CHECK(pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE));
    CHECK(m.message == D316_WM_POINTERENTER);
    CHECK(send_worker_cmd(&wb, CMD_DRAIN_NULL_CB));
    CHECK(wb.result == 1);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE));
    CHECK(pNtUserUndelegateInput(hwnd_a, D316_ACT_RELEASE));

    // Reentrant callback calls HandleDelegatedInput + UndelegateInput mid-callback.
    wb.arg_hwnd = hwnd_a;
    CHECK(send_worker_cmd(&wb, CMD_REGISTER_REENTRANT));
    CHECK(wb.result == 1);
    CHECK(pInjectTouchInput(1, t_down));
    CHECK(pInjectTouchInput(1, t_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_CHECK));
    CHECK(InterlockedCompareExchange(&g_reentrant_handle_ok, 0, 0) == 1);
    CHECK(InterlockedCompareExchange(&g_reentrant_undel_ok, 0, 0) == 1);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE));

    // -----------------------------------------------------------------------
    // 7. Receiver thread teardown & window destruction cleanup
    // -----------------------------------------------------------------------
    WorkerState wshort;
    init_worker_events(&wshort);
    CHECK(wshort.ev_ready && wshort.ev_cmd && wshort.ev_done);
    HANDLE hshort = CreateThread(NULL, 0, short_lived_receiver, &wshort, 0, NULL);
    CHECK(hshort != NULL);
    CHECK(wait_event_sent_pump(wshort.ev_ready, D316_WAIT_MS));
    CHECK(pNtUserDelegateInput(wshort.tid, 0, 0, hwnd_a, D316_QS_POINTER));
    SetEvent(wshort.ev_cmd);
    CHECK(wait_event_sent_pump(hshort, D316_WAIT_MS));
    CloseHandle(hshort);
    close_worker_events(&wshort);

    // After short-lived receiver exits, injection flows directly to owner A.
    CHECK(pInjectTouchInput(1, t_down));
    CHECK(pInjectTouchInput(1, t_up));
    int direct_got = 0;
    while (pPeekMessageW(&m, hwnd_a, 0x0245, 0x024A, PM_REMOVE)) {
        direct_got++;
    }
    CHECK(direct_got >= 4);

    // Destroying delegated window cleans up cleanly.
    CHECK(pNtUserDelegateInput(wb.tid, 0, 0, hwnd_a, D316_QS_POINTER));
    CHECK(pInjectTouchInput(1, t_down));
    CHECK(pInjectTouchInput(1, t_up));
    CHECK(pDestroyWindow(hwnd_a));
    SetLastError(0);
    CHECK(!pNtUserUndelegateInput(hwnd_a, D316_ACT_RELEASE));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // Clean shutdown of workers & synthetic device.
    pDestroySyntheticPointerDevice(pen_dev);
    CHECK(send_worker_cmd(&wb, CMD_STOP));
    CHECK(send_worker_cmd(&wc_st, CMD_STOP));
    CHECK(wait_event_sent_pump(hb, D316_WAIT_MS));
    CHECK(wait_event_sent_pump(hc, D316_WAIT_MS));
    CloseHandle(hb);
    CloseHandle(hc);
    close_worker_events(&wb);
    close_worker_events(&wc_st);
    pUnregisterClassW(L"del316_owner_cls", NULL);
    CHECK(VirtualFree(guard_base, 0, MEM_RELEASE));

    printf("PASS zero_delegate316\n");
    return 0;
}
