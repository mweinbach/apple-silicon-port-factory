// Verified Win64 dynamic guest test for pointer-capture delegation:
//   - win32u!NtUserDelegateCapturePointers (named export, ordinal #863)
//   - user32!#2516 (unnamed ordinal forwarding to win32u!NtUserDelegateCapturePointers)
//
// Retail Win64 evidence (`win32kfull.sys` 0x13a4a0 / 0x13a7a4 / 0x13aa38 /
// 0x13ad78 / 0x13b32c / 0x13b3f8 / 0x13b610 / 0x16de30 / 0x18bcb0 / 0x18bd40,
// `win32kbase.sys` 0x20a3f0 / 0x20ce00 / 0x20cf84 / 0x20d0a4 / 0x214c20 /
// 0x218798):
//   - Caller gate: requires TIF2_INPUTDELEGATIONRECEIVER (bit 13, regular
//     per-window delegation receiver ONLY; NOT ShellHandwriting bit 37) before
//     parameter validation -> ERROR_ACCESS_DENIED (5).
//   - Parameter validation: cPointers == 0, NULL array pointers, aliased
//     pPointerIds == pDownFrameIds, or (u64)cPointers << 7 > UINT_MAX ->
//     ERROR_INVALID_PARAMETER (87); (u64)cPointers << 7 >= 0x2710000
//     (cPointers >= 320000) -> ERROR_NOT_ENOUGH_MEMORY (8).
//   - Probing & element validation: Win64 4-byte alignment probe, faulting /
//     guard-page reads -> FALSE / 87, pid == 0 or (pid >> 16) != 0 or
//     downFrameId == 0 -> ERROR_INVALID_PARAMETER (87). Unknown, already-
//     captured, hover-only, destroyed, or same-thread entries are skipped as
//     no-ops and the syscall still returns TRUE.
//   - Positive Scenario A: owner already retrieved WM_POINTERDOWN -> deferred
//     synchronous WM_POINTERCAPTURECHANGED (0x024C, wParam = (WORD)pointerId,
//     lParam = hwnd) on owner's normal message pump (not send-only or
//     paint-only), QS_POINTER wake, GetPointerInfo*/POINTER_FLAG_CAPTURECHANGED
//     (0x00200000) grant during WndProc, selective discard of queued reassigned
//     (0x40) in-contact messages, one-shot idempotency, multi-contact batching,
//     and same-thread target rejection.
//   - Positive Scenario B: owner has NOT yet retrieved WM_POINTERDOWN -> no
//     WM_POINTERCAPTURECHANGED, queued reassigned messages discarded, non-
//     pointer messages preserved; hover-only contact without DOWN is a no-op.
//   - Positive Scenario C: implicit delegate capture when releasing
//     WM_POINTERUP (action 2 via callback return or NtUserHandleDelegatedInput)
//     after WM_POINTERDOWN was reassigned & retrieved by owner.
//   - Reentrancy: NtUserDelegateCapturePointers mid-callback on receiver;
//     reentrant PeekMessageW & NtUserDelegateCapturePointers inside owner's
//     WM_POINTERCAPTURECHANGED WndProc.
//   - Stale & teardown: DestroyWindow before/after capture,
//     DestroySyntheticPointerDevice, completed contact after UP retrieval,
//     owner thread exit with pending capture notification, and undelegation.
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
#ifndef ERROR_NOT_ENOUGH_MEMORY
#define ERROR_NOT_ENOUGH_MEMORY 8u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif

#ifndef PM_NOREMOVE
#define PM_NOREMOVE 0x0000u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef QS_PAINT
#define QS_PAINT 0x0020u
#endif
#ifndef QS_SENDMESSAGE
#define QS_SENDMESSAGE 0x0040u
#endif
#ifndef PM_QS_PAINT
#define PM_QS_PAINT (QS_PAINT << 16)
#endif
#ifndef PM_QS_SENDMESSAGE
#define PM_QS_SENDMESSAGE (QS_SENDMESSAGE << 16)
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef WAIT_TIMEOUT
#define WAIT_TIMEOUT 258u
#endif

#define C426_QS_POINTER              0x1000u
#define C426_MWMO_INPUTAVAILABLE     0x0004u

#define C426_ACT_REASSIGN            1u
#define C426_ACT_RELEASE             2u
#define C426_ACT_RETAIN              3u

#define C426_PT_TOUCH                2u
#define C426_PT_PEN                  3u
#define C426_FEEDBACK_NONE           3u

#define C426_PF_INRANGE              0x00000002u
#define C426_PF_INCONTACT            0x00000004u
#define C426_PF_DOWN                 0x00010000u
#define C426_PF_UPDATE               0x00020000u
#define C426_PF_UP                   0x00040000u
#define C426_PF_CAPTURECHANGED       0x00200000u

#define C426_WM_USER                 0x0400u
#define C426_WM_POINTERUPDATE        0x0245u
#define C426_WM_POINTERDOWN          0x0246u
#define C426_WM_POINTERUP            0x0247u
#define C426_WM_POINTERENTER         0x0249u
#define C426_WM_POINTERLEAVE         0x024Au
#define C426_WM_POINTERCAPTURECHANGED 0x024Cu

#define C426_POINTER_INFO_SIZE       96u
#define C426_PEN_INFO_SIZE           120u
#define C426_TOUCH_INFO_SIZE         144u
#define C426_PTI_SIZE                152u
#define C426_PAGE_STRIDE             0x4000u
#define C426_WAIT_MS                 5000u
#define C426_CAP_LIMIT_COUNT         320000u
#define C426_BIG_BUF_BYTES           0x140000u

typedef char check_msg_size[sizeof(MSG) == 48 ? 1 : -1];

typedef BOOL    (WINAPI *PFN_NtUserDelegateInput)(DWORD, ULONG_PTR, ULONG_PTR, HWND, DWORD);
typedef BOOL    (WINAPI *PFN_NtUserHandleDelegatedInput)(const MSG *, UINT);
typedef BOOL    (WINAPI *PFN_NtUserUndelegateInput)(HWND, UINT);
typedef BOOL    (WINAPI *PFN_NtUserDelegateCapturePointers)(UINT, const UINT *, const UINT *);
typedef BOOL    (WINAPI *PFN_NtUserShellHandwritingDelegateInput)(DWORD, ULONG_PTR, ULONG_PTR);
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
typedef DWORD   (WINAPI *PFN_MsgWaitForMultipleObjectsEx)(DWORD, const HANDLE *, DWORD, DWORD, DWORD);

static PFN_NtUserDelegateInput                     g_nt_delegate = NULL;
static PFN_NtUserHandleDelegatedInput              g_nt_handle = NULL;
static PFN_NtUserUndelegateInput                   g_nt_undelegate = NULL;
static PFN_NtUserDelegateCapturePointers           g_nt_capture = NULL;
static PFN_NtUserDelegateCapturePointers           g_u32_capture_2516 = NULL;
static PFN_NtUserShellHandwritingDelegateInput     g_sh_delegate = NULL;
static PFN_NtUserShellHandwritingUndelegateInput   g_sh_undelegate = NULL;

static PFN_GetPointerInfo                          g_get_pointer_info = NULL;
static PFN_GetPointerTouchInfo                     g_get_touch_info = NULL;
static PFN_GetPointerPenInfo                       g_get_pen_info = NULL;
static PFN_CreateWindowExW                         g_create_window = NULL;
static PFN_DestroyWindow                           g_destroy_window = NULL;
static PFN_RegisterClassExW                        g_register_class = NULL;
static PFN_UnregisterClassW                        g_unregister_class = NULL;
static PFN_PeekMessageW                            g_peek_message = NULL;
static PFN_DefWindowProcW                          g_def_wndproc = NULL;
static PFN_MsgWaitForMultipleObjectsEx             g_msg_wait = NULL;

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

static HWND rd_hwnd(const unsigned char *p, size_t off) {
    HWND h = NULL;
    memcpy(&h, p + off, sizeof(h));
    return h;
}

static void build_touch_info(
    unsigned char out[C426_TOUCH_INFO_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, C426_TOUCH_INFO_SIZE);
    wr_u32(out, 0, C426_PT_TOUCH);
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
    unsigned char out[C426_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, C426_PTI_SIZE);
    wr_u32(out, 0, C426_PT_PEN);
    wr_u32(out, 8, C426_PT_PEN);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, 512u);
}

// Bounded sent-only wait: pumps incoming SendMessage (e.g. WM_NCHITTEST)
// without consuming posted/WM_POINTER* input or triggering deferred
// WM_POINTERCAPTURECHANGED (PM_QS_SENDMESSAGE lacks QS_INPUT 0x1C07).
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
// Owner WndProc capture-changed log & reentrancy probe
// ---------------------------------------------------------------------------

#define MAX_CC_LOG 32

typedef struct CaptureChangedRec {
    HWND hwnd;
    WPARAM wparam;
    LPARAM lparam;
    DWORD tid;
    int info_ok;
    int type_info_ok;
    UINT32 pointer_type;
    UINT32 pointer_id;
    UINT32 frame_id;
    UINT32 pointer_flags;
    HWND hwnd_target;
    int reentrant_capture_ok;
    DWORD reentrant_capture_err;
} CaptureChangedRec;

static CaptureChangedRec g_cc[MAX_CC_LOG];
static volatile LONG g_cc_count = 0;
static volatile LONG g_cc_do_reentrant_probe = 0;
static volatile LONG g_cc_reentrant_depth = 0;
static volatile LONG g_cc_max_depth = 0;
static volatile LONG g_worker_own_cc_count = 0;

static void reset_cc_log(void) {
    InterlockedExchange(&g_cc_count, 0);
    InterlockedExchange(&g_cc_max_depth, 0);
    memset(g_cc, 0, sizeof(g_cc));
}

static LRESULT CALLBACK owner_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == C426_WM_POINTERCAPTURECHANGED) {
        LONG depth = InterlockedIncrement(&g_cc_reentrant_depth);
        LONG prev_max = InterlockedCompareExchange(&g_cc_max_depth, 0, 0);
        if (depth > prev_max) {
            InterlockedExchange(&g_cc_max_depth, depth);
        }

        LONG idx = InterlockedIncrement(&g_cc_count) - 1;
        if (idx >= 0 && idx < MAX_CC_LOG) {
            CaptureChangedRec *r = &g_cc[idx];
            memset(r, 0, sizeof(*r));
            r->hwnd = hwnd;
            r->wparam = wp;
            r->lparam = lp;
            r->tid = GetCurrentThreadId();

            UINT32 pid = (UINT32)(wp & 0xFFFFu);
            unsigned char pi[C426_POINTER_INFO_SIZE];
            memset(pi, 0, sizeof(pi));
            if (g_get_pointer_info(pid, pi)) {
                r->info_ok = 1;
                r->pointer_type = rd_u32(pi, 0);
                r->pointer_id = rd_u32(pi, 4);
                r->frame_id = rd_u32(pi, 8);
                r->pointer_flags = rd_u32(pi, 12);
                r->hwnd_target = rd_hwnd(pi, 24);

                if (r->pointer_type == C426_PT_TOUCH) {
                    unsigned char ti[C426_TOUCH_INFO_SIZE];
                    memset(ti, 0, sizeof(ti));
                    if (g_get_touch_info(pid, ti)
                        && rd_u32(ti, 0) == C426_PT_TOUCH
                        && (rd_u32(ti, 12) & C426_PF_CAPTURECHANGED) != 0) {
                        r->type_info_ok = 1;
                    }
                } else if (r->pointer_type == C426_PT_PEN) {
                    unsigned char pen[C426_PEN_INFO_SIZE];
                    memset(pen, 0, sizeof(pen));
                    if (g_get_pen_info(pid, pen)
                        && rd_u32(pen, 0) == C426_PT_PEN
                        && (rd_u32(pen, 12) & C426_PF_CAPTURECHANGED) != 0) {
                        r->type_info_ok = 1;
                    }
                }
            }

            if (InterlockedCompareExchange(&g_cc_do_reentrant_probe, 0, 0) != 0 && depth == 1) {
                // 1. Owner thread is NOT a regular receiver -> ERROR_ACCESS_DENIED (5), no deadlock.
                UINT dummy_p = pid ? pid : 2u;
                UINT dummy_f = r->frame_id ? r->frame_id : 1u;
                SetLastError(0);
                BOOL cap_ok = g_nt_capture(1, &dummy_p, &dummy_f);
                r->reentrant_capture_ok = cap_ok ? 1 : 0;
                r->reentrant_capture_err = GetLastError();

                // 2. Reentrant unrestricted PeekMessageW must NOT recurse or re-deliver
                //    WM_POINTERCAPTURECHANGED (retail clears pending flag before dispatch).
                MSG rm;
                g_peek_message(&rm, NULL, 0, 0, PM_NOREMOVE);
            }
        }
        InterlockedDecrement(&g_cc_reentrant_depth);
        return 0;
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK worker_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == C426_WM_POINTERCAPTURECHANGED) {
        InterlockedIncrement(&g_worker_own_cc_count);
        return 0;
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

// ---------------------------------------------------------------------------
// Receiver delegation callbacks
// ---------------------------------------------------------------------------

#define MAX_SAVED 64

typedef struct RecordedContact {
    UINT32 pid;
    UINT32 frame_id;
    UINT32 msg;
    UINT32 pointer_type;
} RecordedContact;

static volatile LONG g_reg_action = C426_ACT_REASSIGN;
static volatile LONG g_reg_hits = 0;
static volatile LONG g_reg_saved_count = 0;
static MSG g_reg_saved[MAX_SAVED];
static RecordedContact g_reg_contacts[MAX_SAVED];
static volatile LONG g_reg_contact_count = 0;

static void reset_reg_log(void) {
    InterlockedExchange(&g_reg_hits, 0);
    InterlockedExchange(&g_reg_saved_count, 0);
    InterlockedExchange(&g_reg_contact_count, 0);
}

static UINT CALLBACK reg_delegate_cb(const MSG *msg, ULONG_PTR ctx) {
    (void)ctx;
    LONG idx = InterlockedIncrement(&g_reg_hits) - 1;
    if (msg != NULL && idx >= 0 && idx < MAX_SAVED) {
        g_reg_saved[idx] = *msg;
        InterlockedExchange(&g_reg_saved_count, idx + 1);

        unsigned char pi[C426_POINTER_INFO_SIZE];
        memset(pi, 0, sizeof(pi));
        UINT32 pid = (UINT32)(msg->wParam & 0xFFFFu);
        if (g_get_pointer_info(pid, pi)) {
            LONG cidx = InterlockedIncrement(&g_reg_contact_count) - 1;
            if (cidx >= 0 && cidx < MAX_SAVED) {
                g_reg_contacts[cidx].pid = rd_u32(pi, 4);
                g_reg_contacts[cidx].frame_id = rd_u32(pi, 8);
                g_reg_contacts[cidx].msg = msg->message;
                g_reg_contacts[cidx].pointer_type = rd_u32(pi, 0);
            }
        }
    }
    return (UINT)InterlockedCompareExchange(&g_reg_action, 0, 0);
}

static UINT CALLBACK sh_delegate_cb(const MSG *msg, ULONG_PTR ctx) {
    (void)msg;
    (void)ctx;
    return C426_ACT_REASSIGN;
}

// Reentrant mid-callback capture state
static volatile LONG g_reent_arm_capture = 0;
static UINT g_reent_pid = 0;
static UINT g_reent_fdown = 0;
static volatile LONG g_reent_cap1_ok = 0;
static volatile LONG g_reent_cap2_ok = 0;

static UINT CALLBACK reentrant_capture_cb(const MSG *msg, ULONG_PTR ctx) {
    (void)ctx;
    if (msg != NULL) {
        unsigned char pi[C426_POINTER_INFO_SIZE];
        memset(pi, 0, sizeof(pi));
        UINT32 pid = (UINT32)(msg->wParam & 0xFFFFu);
        if (msg->message == C426_WM_POINTERDOWN && g_get_pointer_info(pid, pi)) {
            g_reent_pid = rd_u32(pi, 4);
            g_reent_fdown = rd_u32(pi, 8);
            return C426_ACT_REASSIGN;
        }
        if (msg->message == C426_WM_POINTERUPDATE
            && InterlockedCompareExchange(&g_reent_arm_capture, 0, 0) != 0) {
            InterlockedExchange(&g_reent_arm_capture, 0);
            UINT p = g_reent_pid;
            UINT f = g_reent_fdown;
            if (g_nt_capture(1, &p, &f)) {
                InterlockedExchange(&g_reent_cap1_ok, 1);
            }
            // Immediate second call mid-callback must also return TRUE as one-shot no-op.
            if (g_u32_capture_2516(1, &p, &f)) {
                InterlockedExchange(&g_reent_cap2_ok, 1);
            }
            return C426_ACT_RELEASE;
        }
        if (msg->message == C426_WM_POINTERENTER) {
            return C426_ACT_REASSIGN;
        }
    }
    return C426_ACT_RELEASE;
}

// ---------------------------------------------------------------------------
// Receiver worker thread protocol
// ---------------------------------------------------------------------------

enum {
    CMD_NONE = 0,
    CMD_STOP = 1,
    CMD_CHECK_ACCESS_DENIED = 2,
    CMD_VALIDATION_SUITE = 3,
    CMD_PUMP_DELEGATED = 4,
    CMD_CAPTURE_ARRAY = 5,
    CMD_CAPTURE_OWN_WINDOW = 6,
    CMD_RELEASE_SAVED_UP = 7,
};

typedef struct WorkerState {
    HANDLE ev_ready;
    HANDLE ev_cmd;
    HANDLE ev_done;
    const WCHAR *cls_name;
    int win_x;
    int win_y;
    DWORD tid;
    HWND own_hwnd;
    int cmd;
    unsigned char *guard_base;
    UINT *big_pids;
    UINT *big_fids;
    int use_ord2516;
    UINT cap_count;
    UINT cap_pids[4];
    UINT cap_fids[4];
    int result;
    DWORD result_err;
} WorkerState;

static int send_worker_cmd(WorkerState *ws, int cmd) {
    ws->cmd = cmd;
    ws->result = 0;
    ws->result_err = 0;
    ResetEvent(ws->ev_done);
    SetEvent(ws->ev_cmd);
    return wait_event_sent_pump(ws->ev_done, C426_WAIT_MS);
}

static int check_access_denied_both(void) {
    UINT pid = 2u;
    UINT fid = 1u;

    // Caller gate runs before parameter validation -> ERROR_ACCESS_DENIED (5).
    SetLastError(0);
    if (g_nt_capture(0, NULL, NULL) || GetLastError() != ERROR_ACCESS_DENIED) return 0;
    SetLastError(0);
    if (g_u32_capture_2516(0, NULL, NULL) || GetLastError() != ERROR_ACCESS_DENIED) return 0;
    SetLastError(0);
    if (g_nt_capture(1, &pid, &fid) || GetLastError() != ERROR_ACCESS_DENIED) return 0;
    SetLastError(0);
    if (g_u32_capture_2516(1, &pid, &fid) || GetLastError() != ERROR_ACCESS_DENIED) return 0;
    return 1;
}

static int run_validation_suite_on_receiver(WorkerState *ws) {
    unsigned char *base = ws->guard_base;
    unsigned char *guard = base + C426_PAGE_STRIDE;
    UINT ok_pids[2] = { 0x1234u, 0x1235u };
    UINT ok_fids[2] = { 0x5678u, 0x5679u };

    // 1. cPointers == 0, NULL pointers, and aliased pPointerIds == pDownFrameIds -> 87.
    SetLastError(0);
    if (g_nt_capture(0, ok_pids, ok_fids) || GetLastError() != ERROR_INVALID_PARAMETER) return 101;
    SetLastError(0);
    if (g_u32_capture_2516(0, ok_pids, ok_fids) || GetLastError() != ERROR_INVALID_PARAMETER) return 102;
    SetLastError(0);
    if (g_nt_capture(1, NULL, ok_fids) || GetLastError() != ERROR_INVALID_PARAMETER) return 103;
    SetLastError(0);
    if (g_nt_capture(1, ok_pids, NULL) || GetLastError() != ERROR_INVALID_PARAMETER) return 104;
    SetLastError(0);
    if (g_nt_capture(1, ok_pids, ok_pids) || GetLastError() != ERROR_INVALID_PARAMETER) return 105;
    SetLastError(0);
    if (g_u32_capture_2516(1, ok_pids, ok_pids) || GetLastError() != ERROR_INVALID_PARAMETER) return 106;

    // 2. Size caps:
    //    (cPointers << 7) >= 0x2710000 (320000 entries) with real committed RW buffers -> 8.
    SetLastError(0);
    if (g_nt_capture(C426_CAP_LIMIT_COUNT, ws->big_pids, ws->big_fids)
        || GetLastError() != ERROR_NOT_ENOUGH_MEMORY) {
        return 107;
    }
    SetLastError(0);
    if (g_u32_capture_2516(C426_CAP_LIMIT_COUNT, ws->big_pids, ws->big_fids)
        || GetLastError() != ERROR_NOT_ENOUGH_MEMORY) {
        return 108;
    }
    //    (u64)cPointers << 7 > UINT_MAX (0x02000000 << 7 == 0x100000000) -> 87.
    SetLastError(0);
    if (g_nt_capture(0x02000000u, ws->big_pids, ws->big_fids)
        || GetLastError() != ERROR_INVALID_PARAMETER) {
        return 109;
    }

    // 3. 16 KiB guard-page probes (4-byte aligned pointers hitting PAGE_NOACCESS -> FALSE / 87).
    SetLastError(0);
    if (g_nt_capture(1, (const UINT *)(const void *)guard, ok_fids)
        || GetLastError() != ERROR_INVALID_PARAMETER) {
        return 110;
    }
    SetLastError(0);
    if (g_nt_capture(1, ok_pids, (const UINT *)(const void *)guard)
        || GetLastError() != ERROR_INVALID_PARAMETER) {
        return 111;
    }
    // Straddling 1 UINT into PAGE_NOACCESS (aligned to 4 bytes).
    wr_u32(guard - 4, 0, 0x1234u);
    SetLastError(0);
    if (g_nt_capture(2, (const UINT *)(const void *)(guard - 4), ok_fids)
        || GetLastError() != ERROR_INVALID_PARAMETER) {
        return 112;
    }
    SetLastError(0);
    if (g_nt_capture(2, ok_pids, (const UINT *)(const void *)(guard - 4))
        || GetLastError() != ERROR_INVALID_PARAMETER) {
        return 113;
    }
    // Exact guard boundary (2 valid UINTs immediately before PAGE_NOACCESS -> TRUE no-op).
    wr_u32(guard - 8, 0, 0x1234u);
    wr_u32(guard - 4, 0, 0x1235u);
    if (!g_nt_capture(2, (const UINT *)(const void *)(guard - 8), ok_fids)) return 114;
    if (!g_nt_capture(2, ok_pids, (const UINT *)(const void *)(guard - 8))) return 115;

    // 4. Win64 ProbeForRead alignment (align == 4): misaligned RW pointers -> FALSE, no crash.
    wr_u32(base + 1, 0, 0x1234u);
    wr_u32(base + 2, 0, 0x5678u);
    if (g_nt_capture(1, (const UINT *)(const void *)(base + 1), ok_fids)) return 116;
    if (g_nt_capture(1, ok_pids, (const UINT *)(const void *)(base + 2))) return 117;

    // 5. Element syntax checks (ValidateDelegatePointerList):
    //    pid == 0, (pid >> 16) != 0, or downFrameId == 0 -> ERROR_INVALID_PARAMETER (87).
    {
        UINT p0 = 0u, p_hi1 = 0x00010000u, p_hi2 = 0xFFFF0002u, f0 = 0u;
        SetLastError(0);
        if (g_nt_capture(1, &p0, ok_fids) || GetLastError() != ERROR_INVALID_PARAMETER) return 118;
        SetLastError(0);
        if (g_nt_capture(1, &p_hi1, ok_fids) || GetLastError() != ERROR_INVALID_PARAMETER) return 119;
        SetLastError(0);
        if (g_nt_capture(1, &p_hi2, ok_fids) || GetLastError() != ERROR_INVALID_PARAMETER) return 120;
        SetLastError(0);
        if (g_nt_capture(1, ok_pids, &f0) || GetLastError() != ERROR_INVALID_PARAMETER) return 121;
    }
    // Second element invalid (element 0 is non-live so no partial capture mutation).
    {
        UINT p_bad2[2] = { 0x1234u, 0u };
        UINT p_bad2_hi[2] = { 0x1234u, 0x00020003u };
        UINT f_bad2[2] = { 0x5678u, 0u };
        SetLastError(0);
        if (g_nt_capture(2, p_bad2, ok_fids) || GetLastError() != ERROR_INVALID_PARAMETER) return 122;
        SetLastError(0);
        if (g_nt_capture(2, p_bad2_hi, ok_fids) || GetLastError() != ERROR_INVALID_PARAMETER) return 123;
        SetLastError(0);
        if (g_nt_capture(2, ok_pids, f_bad2) || GetLastError() != ERROR_INVALID_PARAMETER) return 124;
    }

    // 6. Unknown (pid, downFrameId) -> skipped as no-op, returns TRUE on both entry points.
    if (!g_nt_capture(1, ok_pids, ok_fids)) return 125;
    if (!g_u32_capture_2516(1, ok_pids, ok_fids)) return 126;

    return 1;
}

static DWORD WINAPI receiver_thread(LPVOID param) {
    WorkerState *ws = (WorkerState *)param;
    MSG m;
    g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE);
    ws->tid = GetCurrentThreadId();

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = worker_wndproc;
    wc.lpszClassName = ws->cls_name;
    g_register_class(&wc);
    ws->own_hwnd = g_create_window(
        0, ws->cls_name, NULL, WS_POPUP | WS_VISIBLE,
        ws->win_x, ws->win_y, 80, 80, NULL, NULL, NULL, NULL
    );

    SetEvent(ws->ev_ready);

    for (;;) {
        if (!wait_event_sent_pump(ws->ev_cmd, C426_WAIT_MS)) {
            break;
        }
        ResetEvent(ws->ev_cmd);
        int cmd = ws->cmd;
        if (cmd == CMD_STOP) {
            ws->result = 1;
            SetEvent(ws->ev_done);
            break;
        }
        if (cmd == CMD_CHECK_ACCESS_DENIED) {
            ws->result = check_access_denied_both();
        } else if (cmd == CMD_VALIDATION_SUITE) {
            ws->result = run_validation_suite_on_receiver(ws);
        } else if (cmd == CMD_PUMP_DELEGATED) {
            int pumped = 0;
            while (g_peek_message(&m, NULL, 0x0245u, 0x024Au, PM_REMOVE)) {
                pumped++;
            }
            ws->result = (int)InterlockedCompareExchange(&g_reg_hits, 0, 0);
            ws->result_err = (DWORD)pumped;
        } else if (cmd == CMD_CAPTURE_ARRAY) {
            PFN_NtUserDelegateCapturePointers fn =
                ws->use_ord2516 ? g_u32_capture_2516 : g_nt_capture;
            SetLastError(0);
            ws->result = fn(ws->cap_count, ws->cap_pids, ws->cap_fids) ? 1 : 0;
            ws->result_err = GetLastError();
        } else if (cmd == CMD_CAPTURE_OWN_WINDOW) {
            // Retrieve WM_POINTERDOWN on worker's own window, then attempt
            // NtUserDelegateCapturePointers targeting own thread -> must be no-op.
            UINT own_pid = 0;
            UINT own_fdown = 0;
            while (g_peek_message(&m, ws->own_hwnd, 0x0245u, 0x024Au, PM_REMOVE)) {
                if (m.message == C426_WM_POINTERDOWN) {
                    unsigned char pi[C426_POINTER_INFO_SIZE];
                    memset(pi, 0, sizeof(pi));
                    UINT32 pid = (UINT32)(m.wParam & 0xFFFFu);
                    if (g_get_pointer_info(pid, pi)) {
                        own_pid = rd_u32(pi, 4);
                        own_fdown = rd_u32(pi, 8);
                    }
                }
            }
            int ok = 0;
            if (own_pid != 0 && own_fdown != 0) {
                InterlockedExchange(&g_worker_own_cc_count, 0);
                BOOL cap_ok = g_nt_capture(1, &own_pid, &own_fdown);
                // Pump normally on worker thread to verify no WM_POINTERCAPTURECHANGED.
                g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE);
                if (cap_ok && InterlockedCompareExchange(&g_worker_own_cc_count, 0, 0) == 0) {
                    ok = 1;
                }
            }
            ws->result = ok;
        } else if (cmd == CMD_RELEASE_SAVED_UP) {
            // Find retained WM_POINTERUP in g_reg_saved and release it via
            // NtUserHandleDelegatedInput(ACTION_RELEASE), then release tail.
            LONG count = InterlockedCompareExchange(&g_reg_saved_count, 0, 0);
            int up_idx = -1;
            for (LONG i = 0; i < count; ++i) {
                if (g_reg_saved[i].message == C426_WM_POINTERUP) {
                    up_idx = (int)i;
                    break;
                }
            }
            int ok = 0;
            if (up_idx >= 0 && g_nt_handle(&g_reg_saved[up_idx], C426_ACT_RELEASE)) {
                ok = 1;
                if (count - 1 > up_idx) {
                    if (!g_nt_handle(&g_reg_saved[count - 1], C426_ACT_RELEASE)) {
                        ok = 0;
                    }
                }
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

// ---------------------------------------------------------------------------
// Short-lived owner thread for owner-thread teardown test (T5)
// ---------------------------------------------------------------------------

typedef struct ShortOwnerState {
    HANDLE ev_ready;
    HANDLE ev_reassigned;
    HANDLE ev_retrieved;
    HANDLE ev_exit;
    DWORD receiver_tid;
    HWND hwnd;
    UINT32 pid;
    UINT32 fdown;
    int ok;
} ShortOwnerState;

static DWORD WINAPI short_owner_thread(LPVOID param) {
    ShortOwnerState *so = (ShortOwnerState *)param;
    MSG m;
    g_peek_message(&m, NULL, 0, 0, PM_NOREMOVE);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = owner_wndproc;
    wc.lpszClassName = L"cap426_short_owner_cls";
    g_register_class(&wc);
    so->hwnd = g_create_window(
        0, L"cap426_short_owner_cls", NULL, WS_POPUP | WS_VISIBLE,
        20, 200, 120, 120, NULL, NULL, NULL, NULL
    );
    if (so->hwnd != NULL
        && g_nt_delegate(so->receiver_tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, so->hwnd, C426_QS_POINTER)) {
        so->ok = 1;
    }
    SetEvent(so->ev_ready);

    if (!so->ok || !wait_event_sent_pump(so->ev_reassigned, C426_WAIT_MS)) {
        return 0;
    }

    // Retrieve WM_POINTERDOWN on short-lived owner thread.
    so->ok = 0;
    while (g_peek_message(&m, so->hwnd, 0x0245u, 0x024Au, PM_REMOVE)) {
        if (m.message == C426_WM_POINTERDOWN) {
            unsigned char pi[C426_POINTER_INFO_SIZE];
            memset(pi, 0, sizeof(pi));
            UINT32 pid = (UINT32)(m.wParam & 0xFFFFu);
            if (g_get_pointer_info(pid, pi)) {
                so->pid = rd_u32(pi, 4);
                so->fdown = rd_u32(pi, 8);
                so->ok = (so->pid != 0 && so->fdown != 0) ? 1 : 0;
            }
        }
    }
    SetEvent(so->ev_retrieved);

    // Wait for receiver to call NtUserDelegateCapturePointers, then exit
    // WITHOUT pumping normal messages (pending notification must be retired).
    WaitForSingleObject(so->ev_exit, C426_WAIT_MS);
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

static int find_recorded_contact(UINT32 msg_id, UINT32 *out_pid, UINT32 *out_fdown) {
    LONG n = InterlockedCompareExchange(&g_reg_contact_count, 0, 0);
    for (LONG i = 0; i < n; ++i) {
        if (g_reg_contacts[i].msg == msg_id && g_reg_contacts[i].pid != 0 && g_reg_contacts[i].frame_id != 0) {
            *out_pid = g_reg_contacts[i].pid;
            *out_fdown = g_reg_contacts[i].frame_id;
            return 1;
        }
    }
    return 0;
}

static int drain_owner_down(HWND hwnd, UINT32 *out_pid, UINT32 *out_fdown, UINT32 *out_flags) {
    MSG m;
    int got_down = 0;
    while (g_peek_message(&m, hwnd, 0x0245u, 0x024Au, PM_REMOVE)) {
        if (m.message == C426_WM_POINTERDOWN) {
            unsigned char pi[C426_POINTER_INFO_SIZE];
            memset(pi, 0, sizeof(pi));
            UINT32 pid = (UINT32)(m.wParam & 0xFFFFu);
            if (g_get_pointer_info(pid, pi)) {
                *out_pid = rd_u32(pi, 4);
                *out_fdown = rd_u32(pi, 8);
                *out_flags = rd_u32(pi, 12);
                got_down = 1;
            }
        }
    }
    return got_down;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(win32u != NULL && user32 != NULL);
    CHECK(is_port_builtin(win32u) && is_port_builtin(user32));

    // -----------------------------------------------------------------------
    // 0. Export resolution: win32u named + user32 unnamed ordinal #2516
    // -----------------------------------------------------------------------
    BIND(win32u, NtUserDelegateInput, PFN_NtUserDelegateInput);
    BIND(win32u, NtUserHandleDelegatedInput, PFN_NtUserHandleDelegatedInput);
    BIND(win32u, NtUserUndelegateInput, PFN_NtUserUndelegateInput);
    BIND(win32u, NtUserDelegateCapturePointers, PFN_NtUserDelegateCapturePointers);
    BIND(win32u, NtUserShellHandwritingDelegateInput, PFN_NtUserShellHandwritingDelegateInput);
    BIND(win32u, NtUserShellHandwritingUndelegateInput, PFN_NtUserShellHandwritingUndelegateInput);

    PFN_NtUserDelegateCapturePointers pUser32Capture2516 =
        (PFN_NtUserDelegateCapturePointers)(void *)GetProcAddress(user32, MAKEINTRESOURCEA(2516));
    CHECK(pUser32Capture2516 != NULL);
    // Retail user32.dll exports #2516 as unnamed only.
    CHECK(GetProcAddress(user32, "DelegateCapturePointers") == NULL);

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
    BIND(user32, MsgWaitForMultipleObjectsEx, PFN_MsgWaitForMultipleObjectsEx);

    g_nt_delegate = pNtUserDelegateInput;
    g_nt_handle = pNtUserHandleDelegatedInput;
    g_nt_undelegate = pNtUserUndelegateInput;
    g_nt_capture = pNtUserDelegateCapturePointers;
    g_u32_capture_2516 = pUser32Capture2516;
    g_sh_delegate = pNtUserShellHandwritingDelegateInput;
    g_sh_undelegate = pNtUserShellHandwritingUndelegateInput;

    g_get_pointer_info = pGetPointerInfo;
    g_get_touch_info = pGetPointerTouchInfo;
    g_get_pen_info = pGetPointerPenInfo;
    g_create_window = pCreateWindowExW;
    g_destroy_window = pDestroyWindow;
    g_register_class = pRegisterClassExW;
    g_unregister_class = pUnregisterClassW;
    g_peek_message = pPeekMessageW;
    g_def_wndproc = pDefWindowProcW;
    g_msg_wait = pMsgWaitForMultipleObjectsEx;

    // 16 KiB (0x4000) RW + PAGE_NOACCESS guard buffer.
    unsigned char *guard_base = (unsigned char *)VirtualAlloc(
        NULL, C426_PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(guard_base != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_base + C426_PAGE_STRIDE, C426_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // Two distinct committed RW buffers (>= 320000 * 4 bytes) for the 0x2710000 cap test.
    UINT *big_pids = (UINT *)VirtualAlloc(
        NULL, C426_BIG_BUF_BYTES, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    UINT *big_fids = (UINT *)VirtualAlloc(
        NULL, C426_BIG_BUF_BYTES, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(big_pids != NULL && big_fids != NULL);
    big_pids[0] = 2u;
    big_fids[0] = 1u;

    // Owner window on main thread A.
    DWORD owner_tid = GetCurrentThreadId();
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = owner_wndproc;
    wc.lpszClassName = L"cap426_owner_cls";
    CHECK(pRegisterClassExW(&wc) != 0);
    HWND hwnd_a = pCreateWindowExW(
        0, L"cap426_owner_cls", NULL, WS_POPUP | WS_VISIBLE,
        20, 20, 140, 140, NULL, NULL, NULL, NULL
    );
    CHECK(hwnd_a != NULL);
    CHECK(pInitializeTouchInjection(8, C426_FEEDBACK_NONE));

    HANDLE pen_dev = pCreateSyntheticPointerDevice(C426_PT_PEN, 1, C426_FEEDBACK_NONE);
    CHECK(pen_dev != NULL);

    // Start worker thread B (regular receiver) and C (ShellHandwriting receiver).
    WorkerState wb, wc_st;
    init_worker_events(&wb);
    init_worker_events(&wc_st);
    CHECK(wb.ev_ready && wb.ev_cmd && wb.ev_done);
    CHECK(wc_st.ev_ready && wc_st.ev_cmd && wc_st.ev_done);
    wb.cls_name = L"cap426_recv_b";
    wb.win_x = 220;
    wb.win_y = 20;
    wb.guard_base = guard_base;
    wb.big_pids = big_pids;
    wb.big_fids = big_fids;
    wc_st.cls_name = L"cap426_recv_c";
    wc_st.win_x = 340;
    wc_st.win_y = 20;
    wc_st.guard_base = guard_base;
    wc_st.big_pids = big_pids;
    wc_st.big_fids = big_fids;

    HANDLE hb = CreateThread(NULL, 0, receiver_thread, &wb, 0, NULL);
    HANDLE hc = CreateThread(NULL, 0, receiver_thread, &wc_st, 0, NULL);
    CHECK(hb != NULL && hc != NULL);
    CHECK(wait_event_sent_pump(wb.ev_ready, C426_WAIT_MS));
    CHECK(wait_event_sent_pump(wc_st.ev_ready, C426_WAIT_MS));
    CHECK(wb.tid != 0 && wb.own_hwnd != NULL);
    CHECK(wc_st.tid != 0 && wc_st.own_hwnd != NULL);

    // -----------------------------------------------------------------------
    // 1. Privilege / caller gate checks (TIF2_INPUTDELEGATIONRECEIVER bit 13)
    // -----------------------------------------------------------------------
    // Unregistered owner thread A -> ERROR_ACCESS_DENIED (5) before param checks.
    CHECK(check_access_denied_both());

    // Unregistered worker thread B -> ERROR_ACCESS_DENIED (5).
    CHECK(send_worker_cmd(&wb, CMD_CHECK_ACCESS_DENIED));
    CHECK(wb.result == 1);

    // ShellHandwriting-only receiver thread C (bit 37, NOT bit 13) -> ERROR_ACCESS_DENIED (5).
    CHECK(pNtUserShellHandwritingDelegateInput(wc_st.tid, (ULONG_PTR)(void *)sh_delegate_cb, 0));
    CHECK(send_worker_cmd(&wc_st, CMD_CHECK_ACCESS_DENIED));
    CHECK(wc_st.result == 1);
    CHECK(pNtUserShellHandwritingUndelegateInput(wc_st.tid, C426_ACT_RELEASE));

    // Register regular delegation hwnd_a -> B, then undelegate -> B loses bit 13.
    CHECK(pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, C426_QS_POINTER));
    CHECK(pNtUserUndelegateInput(hwnd_a, C426_ACT_RELEASE));
    CHECK(send_worker_cmd(&wb, CMD_CHECK_ACCESS_DENIED));
    CHECK(wb.result == 1);

    // -----------------------------------------------------------------------
    // 2. Parameter, aliasing, size caps, guard-page, alignment, element checks
    // -----------------------------------------------------------------------
    CHECK(pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, C426_QS_POINTER));
    CHECK(send_worker_cmd(&wb, CMD_VALIDATION_SUITE));
    CHECK(wb.result == 1);

    // -----------------------------------------------------------------------
    // 3. Scenario A1: Touch DOWN retrieved by owner -> explicit capture via
    //    win32u!NtUserDelegateCapturePointers, wake/filter rules, WndProc
    //    POINTER_FLAG_CAPTURECHANGED grant, reentrancy, discard, one-shot
    // -----------------------------------------------------------------------
    reset_cc_log();
    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);

    unsigned char t_down[C426_TOUCH_INFO_SIZE];
    unsigned char t_upd[C426_TOUCH_INFO_SIZE];
    unsigned char t_up[C426_TOUCH_INFO_SIZE];
    build_touch_info(t_down, 1, 75, 75, C426_PF_DOWN | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_touch_info(t_upd, 1, 80, 80, C426_PF_UPDATE | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_touch_info(t_up, 1, 80, 80, C426_PF_UP);

    CHECK(pInjectTouchInput(1, t_down));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    CHECK(wb.result >= 2);

    UINT32 pid_a1 = 0, fdown_a1 = 0, flags_a1 = 0;
    CHECK(drain_owner_down(hwnd_a, &pid_a1, &fdown_a1, &flags_a1));
    CHECK(pid_a1 != 0 && (pid_a1 >> 16) == 0 && fdown_a1 != 0);
    CHECK((flags_a1 & C426_PF_CAPTURECHANGED) == 0);

    // Queue a reassigned WM_POINTERUPDATE on owner A (unretrieved) plus a non-pointer WM_USER.
    reset_reg_log();
    CHECK(pInjectTouchInput(1, t_upd));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    CHECK(wb.result >= 1);
    CHECK(pPostMessageW(hwnd_a, C426_WM_USER + 11, 0xA1, 0xB2));

    // Wrong downFrameId -> TRUE no-op (must NOT capture, discard UPDATE, or notify).
    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_a1;
    wb.cap_fids[0] = fdown_a1 + 999999u;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    MSG m;
    CHECK(pPeekMessageW(&m, hwnd_a, C426_WM_POINTERUPDATE, C426_WM_POINTERUPDATE, PM_NOREMOVE));
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);

    // Capture the live contact (pid_a1, fdown_a1) via win32u!NtUserDelegateCapturePointers.
    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_a1;
    wb.cap_fids[0] = fdown_a1;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);

    // Send-only and paint-only peeks must NOT deliver deferred WM_POINTERCAPTURECHANGED.
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE | PM_QS_PAINT);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);

    // Owner A must observe QS_POINTER wake via MWMO_INPUTAVAILABLE.
    CHECK(pMsgWaitForMultipleObjectsEx(0, NULL, 0, C426_QS_POINTER, C426_MWMO_INPUTAVAILABLE) == WAIT_OBJECT_0);

    // Normal unrestricted PeekMessageW synchronously delivers WM_POINTERCAPTURECHANGED.
    // Arm reentrant probe inside owner_wndproc (NtUserDelegateCapturePointers + PeekMessageW).
    InterlockedExchange(&g_cc_do_reentrant_probe, 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    InterlockedExchange(&g_cc_do_reentrant_probe, 0);

    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);
    CHECK(InterlockedCompareExchange(&g_cc_max_depth, 0, 0) == 1);
    CHECK(g_cc[0].hwnd == hwnd_a);
    CHECK(g_cc[0].wparam == (WPARAM)(WORD)pid_a1);
    CHECK(g_cc[0].lparam == (LPARAM)hwnd_a);
    CHECK(g_cc[0].tid == owner_tid);
    CHECK(g_cc[0].info_ok == 1);
    CHECK(g_cc[0].type_info_ok == 1);
    CHECK(g_cc[0].pointer_type == C426_PT_TOUCH);
    CHECK(g_cc[0].pointer_id == pid_a1);
    CHECK((g_cc[0].pointer_flags & C426_PF_CAPTURECHANGED) != 0);
    CHECK(g_cc[0].hwnd_target == hwnd_a);
    CHECK(g_cc[0].reentrant_capture_ok == 0);
    CHECK(g_cc[0].reentrant_capture_err == ERROR_ACCESS_DENIED);

    // Reassigned WM_POINTERUPDATE must have been discarded; WM_USER+11 must survive.
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE));
    CHECK(pPeekMessageW(&m, hwnd_a, C426_WM_USER + 11, C426_WM_USER + 11, PM_REMOVE));
    CHECK(m.wParam == 0xA1 && m.lParam == 0xB2);
    CHECK(pMsgWaitForMultipleObjectsEx(0, NULL, 0, C426_QS_POINTER, C426_MWMO_INPUTAVAILABLE) == WAIT_TIMEOUT);

    // One-shot idempotency: second call returns TRUE and sends NO duplicate notification.
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);

    // Finish touch contact via UP + Release -> must NOT emit duplicate implicit capture.
    InterlockedExchange(&g_reg_action, C426_ACT_RELEASE);
    reset_reg_log();
    CHECK(pInjectTouchInput(1, t_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE));

    // -----------------------------------------------------------------------
    // 4. Scenario A2: Pen contact captured via user32!#2516 in mixed batch
    //    [unknown, live_pen] + GetPointerPenInfo grant check
    // -----------------------------------------------------------------------
    reset_cc_log();
    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);

    unsigned char p_down[C426_PTI_SIZE], p_upd[C426_PTI_SIZE], p_up[C426_PTI_SIZE];
    build_pen_pti(p_down, 1, 80, 80, C426_PF_DOWN | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_pen_pti(p_upd, 1, 85, 85, C426_PF_UPDATE | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_pen_pti(p_up, 1, 85, 85, C426_PF_UP);

    CHECK(pInjectSyntheticPointerInput(pen_dev, p_down, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_pen = 0, fdown_pen = 0, flags_pen = 0;
    CHECK(drain_owner_down(hwnd_a, &pid_pen, &fdown_pen, &flags_pen));
    CHECK(pid_pen != 0 && fdown_pen != 0);

    reset_reg_log();
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_upd, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    wb.use_ord2516 = 1;
    wb.cap_count = 2;
    wb.cap_pids[0] = 0x7777u;
    wb.cap_fids[0] = 0x9999u;
    wb.cap_pids[1] = pid_pen;
    wb.cap_fids[1] = fdown_pen;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);

    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);
    CHECK(g_cc[0].hwnd == hwnd_a);
    CHECK(g_cc[0].wparam == (WPARAM)(WORD)pid_pen);
    CHECK(g_cc[0].lparam == (LPARAM)hwnd_a);
    CHECK(g_cc[0].info_ok == 1);
    CHECK(g_cc[0].type_info_ok == 1);
    CHECK(g_cc[0].pointer_type == C426_PT_PEN);
    CHECK((g_cc[0].pointer_flags & C426_PF_CAPTURECHANGED) != 0);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE));

    InterlockedExchange(&g_reg_action, C426_ACT_RELEASE);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_up, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);

    // A pen can remain in range and go down again with the same pointer
    // ID. A message filter can remove the newer DOWN before the older UP.
    reset_cc_log();
    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);
    unsigned char lift[C426_PTI_SIZE], info[C426_POINTER_INFO_SIZE];
    build_pen_pti(lift, 1, 80, 80, C426_PF_UP | C426_PF_INRANGE);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_down, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    CHECK(drain_owner_down(hwnd_a, &pid_pen, &fdown_pen, &flags_pen));
    CHECK(pInjectSyntheticPointerInput(pen_dev, lift, 1));
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_down, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    CHECK(pPeekMessageW(&m, hwnd_a, C426_WM_POINTERDOWN, C426_WM_POINTERDOWN, PM_REMOVE));
    CHECK(LOWORD(m.wParam) == pid_pen && pGetPointerInfo(pid_pen, info));
    UINT32 second_down = rd_u32(info, 8);
    CHECK(second_down != fdown_pen);
    CHECK(pPeekMessageW(&m, hwnd_a, C426_WM_POINTERUP, C426_WM_POINTERUP, PM_REMOVE));
    CHECK(LOWORD(m.wParam) == pid_pen);
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_pen;
    wb.cap_fids[0] = fdown_pen;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY) && wb.result == 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(g_cc_count == 0);
    wb.cap_fids[0] = second_down;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY) && wb.result == 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(g_cc_count == 1 && g_cc[0].wparam == pid_pen && g_cc[0].type_info_ok);
    InterlockedExchange(&g_reg_action, C426_ACT_RELEASE);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_up, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    // -----------------------------------------------------------------------
    // 5. Scenario A3: Multi-contact 2-finger touch batch capture
    // -----------------------------------------------------------------------
    reset_cc_log();
    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);

    unsigned char t2_down[2 * C426_TOUCH_INFO_SIZE];
    unsigned char t2_upd[2 * C426_TOUCH_INFO_SIZE];
    unsigned char t2_up[2 * C426_TOUCH_INFO_SIZE];
    build_touch_info(t2_down, 1, 60, 60, C426_PF_DOWN | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_touch_info(t2_down + C426_TOUCH_INFO_SIZE, 2, 110, 110, C426_PF_DOWN | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_touch_info(t2_upd, 1, 62, 62, C426_PF_UPDATE | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_touch_info(t2_upd + C426_TOUCH_INFO_SIZE, 2, 112, 112, C426_PF_UPDATE | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_touch_info(t2_up, 1, 62, 62, C426_PF_UP);
    build_touch_info(t2_up + C426_TOUCH_INFO_SIZE, 2, 112, 112, C426_PF_UP);

    CHECK(pInjectTouchInput(2, t2_down));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    UINT32 batch_pids[2] = { 0, 0 };
    UINT32 batch_fids[2] = { 0, 0 };
    int batch_got = 0;
    while (pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE)) {
        if (m.message == C426_WM_POINTERDOWN && batch_got < 2) {
            unsigned char pi[C426_POINTER_INFO_SIZE];
            memset(pi, 0, sizeof(pi));
            UINT32 pid = (UINT32)(m.wParam & 0xFFFFu);
            if (pGetPointerInfo(pid, pi)) {
                batch_pids[batch_got] = rd_u32(pi, 4);
                batch_fids[batch_got] = rd_u32(pi, 8);
                batch_got++;
            }
        }
    }
    CHECK(batch_got == 2 && batch_pids[0] != batch_pids[1]);
    CHECK(batch_fids[0] != 0 && batch_fids[1] != 0);

    CHECK(pInjectTouchInput(2, t2_upd));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    wb.use_ord2516 = 0;
    wb.cap_count = 2;
    wb.cap_pids[0] = batch_pids[0];
    wb.cap_pids[1] = batch_pids[1];
    wb.cap_fids[0] = batch_fids[0];
    wb.cap_fids[1] = batch_fids[1];
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);

    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 2);
    int saw_b0 = 0, saw_b1 = 0;
    for (int i = 0; i < 2; ++i) {
        CHECK(g_cc[i].hwnd == hwnd_a && g_cc[i].lparam == (LPARAM)hwnd_a);
        CHECK(g_cc[i].info_ok == 1 && (g_cc[i].pointer_flags & C426_PF_CAPTURECHANGED) != 0);
        if (g_cc[i].wparam == (WPARAM)(WORD)batch_pids[0]) saw_b0 = 1;
        if (g_cc[i].wparam == (WPARAM)(WORD)batch_pids[1]) saw_b1 = 1;
    }
    CHECK(saw_b0 && saw_b1);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE));

    InterlockedExchange(&g_reg_action, C426_ACT_RELEASE);
    CHECK(pInjectTouchInput(2, t2_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 2);

    // -----------------------------------------------------------------------
    // 6. Scenario A4: Same-thread target rejection (dest.pwnd->pti == PtiCurrent)
    // -----------------------------------------------------------------------
    unsigned char own_down[C426_TOUCH_INFO_SIZE], own_up[C426_TOUCH_INFO_SIZE];
    build_touch_info(own_down, 1, 250, 50, C426_PF_DOWN | C426_PF_INRANGE | C426_PF_INCONTACT);
    build_touch_info(own_up, 1, 250, 50, C426_PF_UP);
    CHECK(pInjectTouchInput(1, own_down));
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_OWN_WINDOW));
    CHECK(wb.result == 1);
    CHECK(pInjectTouchInput(1, own_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    // -----------------------------------------------------------------------
    // 7. Scenario B: Owner has NOT retrieved WM_POINTERDOWN yet -> discard
    //    queued reassigned messages, NO WM_POINTERCAPTURECHANGED; plus
    //    hover-only contact (no DOWN) is a no-op
    // -----------------------------------------------------------------------
    reset_cc_log();
    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);
    CHECK(pPostMessageW(hwnd_a, C426_WM_USER + 22, 0xC3, 0xD4));

    CHECK(pInjectTouchInput(1, t_down));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_b = 0, fdown_b = 0;
    CHECK(find_recorded_contact(C426_WM_POINTERDOWN, &pid_b, &fdown_b));

    CHECK(pInjectTouchInput(1, t_upd));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    // Owner A has NOT retrieved WM_POINTERDOWN yet. Capture now!
    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_b;
    wb.cap_fids[0] = fdown_b;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);

    // Owner A pumps normally: NO WM_POINTERCAPTURECHANGED, reassigned pointer
    // messages discarded, posted WM_USER+22 preserved.
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE));
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);
    CHECK(pPeekMessageW(&m, hwnd_a, C426_WM_USER + 22, C426_WM_USER + 22, PM_REMOVE));
    CHECK(m.wParam == 0xC3 && m.lParam == 0xD4);

    InterlockedExchange(&g_reg_action, C426_ACT_RELEASE);
    CHECK(pInjectTouchInput(1, t_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);

    // Scenario B2: Hover-only pen contact (IN_RANGE without DOWN) has no capture.
    reset_cc_log();
    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);
    unsigned char p_hov[C426_PTI_SIZE], p_hov_end[C426_PTI_SIZE];
    build_pen_pti(p_hov, 1, 80, 80, C426_PF_UPDATE | C426_PF_INRANGE);
    build_pen_pti(p_hov_end, 1, 80, 80, C426_PF_UPDATE);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_hov, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_hov = 0, fid_hov = 0;
    while (pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE)) {
        if (m.message == C426_WM_POINTERUPDATE) {
            unsigned char pi[C426_POINTER_INFO_SIZE];
            memset(pi, 0, sizeof(pi));
            UINT32 pid = (UINT32)(m.wParam & 0xFFFFu);
            if (pGetPointerInfo(pid, pi)) {
                pid_hov = rd_u32(pi, 4);
                fid_hov = rd_u32(pi, 8);
            }
        }
    }
    CHECK(pid_hov != 0 && fid_hov != 0);
    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_hov;
    wb.cap_fids[0] = fid_hov;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);

    InterlockedExchange(&g_reg_action, C426_ACT_RELEASE);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_hov_end, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    // -----------------------------------------------------------------------
    // 8. Scenario C1: Implicit delegate capture on WM_POINTERUP Release via
    //    callback return ACTION_RELEASE (2)
    // -----------------------------------------------------------------------
    reset_cc_log();
    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);

    CHECK(pInjectTouchInput(1, t_down));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_c1 = 0, fdown_c1 = 0, flags_c1 = 0;
    CHECK(drain_owner_down(hwnd_a, &pid_c1, &fdown_c1, &flags_c1));
    CHECK(pid_c1 != 0 && fdown_c1 != 0);

    // Queue a reassigned UPDATE on owner A (unretrieved).
    CHECK(pInjectTouchInput(1, t_upd));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    // Release WM_POINTERUP via callback returning ACTION_RELEASE without explicit capture.
    InterlockedExchange(&g_reg_action, C426_ACT_RELEASE);
    CHECK(pInjectTouchInput(1, t_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));

    // Owner A pumps -> implicit capture delivers WM_POINTERCAPTURECHANGED & discards UPDATE.
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);
    CHECK(g_cc[0].hwnd == hwnd_a);
    CHECK(g_cc[0].wparam == (WPARAM)(WORD)pid_c1);
    CHECK(g_cc[0].lparam == (LPARAM)hwnd_a);
    CHECK(g_cc[0].info_ok == 1);
    CHECK((g_cc[0].pointer_flags & C426_PF_CAPTURECHANGED) != 0);
    CHECK(!pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE));

    // Subsequent explicit capture for the already-implicitly-captured contact is a no-op.
    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_c1;
    wb.cap_fids[0] = fdown_c1;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);

    // -----------------------------------------------------------------------
    // 9. Scenario C2: Implicit delegate capture on retained pen WM_POINTERUP
    //    released via NtUserHandleDelegatedInput(ACTION_RELEASE)
    // -----------------------------------------------------------------------
    reset_cc_log();
    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_down, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_c2 = 0, fdown_c2 = 0, flags_c2 = 0;
    CHECK(drain_owner_down(hwnd_a, &pid_c2, &fdown_c2, &flags_c2));
    CHECK(pid_c2 != 0 && fdown_c2 != 0);

    reset_reg_log();
    InterlockedExchange(&g_reg_action, C426_ACT_RETAIN);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p_up, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    CHECK(send_worker_cmd(&wb, CMD_RELEASE_SAVED_UP));
    CHECK(wb.result == 1);

    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);
    CHECK(g_cc[0].hwnd == hwnd_a);
    CHECK(g_cc[0].wparam == (WPARAM)(WORD)pid_c2);
    CHECK(g_cc[0].lparam == (LPARAM)hwnd_a);
    CHECK(g_cc[0].info_ok == 1 && g_cc[0].type_info_ok == 1);
    CHECK(g_cc[0].pointer_type == C426_PT_PEN);
    CHECK((g_cc[0].pointer_flags & C426_PF_CAPTURECHANGED) != 0);

    // -----------------------------------------------------------------------
    // 10. Reentrant NtUserDelegateCapturePointers inside receiver callback
    // -----------------------------------------------------------------------
    CHECK(pNtUserUndelegateInput(hwnd_a, C426_ACT_RELEASE));
    CHECK(pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reentrant_capture_cb, 0, hwnd_a, C426_QS_POINTER));
    reset_cc_log();
    g_reent_pid = 0;
    g_reent_fdown = 0;
    InterlockedExchange(&g_reent_arm_capture, 0);
    InterlockedExchange(&g_reent_cap1_ok, 0);
    InterlockedExchange(&g_reent_cap2_ok, 0);

    CHECK(pInjectTouchInput(1, t_down));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_r = 0, fdown_r = 0, flags_r = 0;
    CHECK(drain_owner_down(hwnd_a, &pid_r, &fdown_r, &flags_r));
    CHECK(pid_r != 0 && pid_r == g_reent_pid && fdown_r == g_reent_fdown);

    InterlockedExchange(&g_reent_arm_capture, 1);
    CHECK(pInjectTouchInput(1, t_upd));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    CHECK(InterlockedCompareExchange(&g_reent_cap1_ok, 0, 0) == 1);
    CHECK(InterlockedCompareExchange(&g_reent_cap2_ok, 0, 0) == 1);

    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);
    CHECK(g_cc[0].hwnd == hwnd_a && g_cc[0].wparam == (WPARAM)(WORD)pid_r);
    CHECK(g_cc[0].info_ok == 1 && (g_cc[0].pointer_flags & C426_PF_CAPTURECHANGED) != 0);

    CHECK(pInjectTouchInput(1, t_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 1);

    // Restore standard callback on hwnd_a -> B.
    CHECK(pNtUserUndelegateInput(hwnd_a, C426_ACT_RELEASE));
    CHECK(pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_a, C426_QS_POINTER));

    // -----------------------------------------------------------------------
    // 11. Stale & teardown tests (T1..T6)
    // -----------------------------------------------------------------------
    unsigned char tmp_down[C426_TOUCH_INFO_SIZE];
    build_touch_info(tmp_down, 1, 75, 250, C426_PF_DOWN | C426_PF_INRANGE | C426_PF_INCONTACT);

    // T1: DestroyWindow BEFORE NtUserDelegateCapturePointers -> TRUE no-op, 0 notifications.
    reset_cc_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);
    HWND hwnd_tmp = pCreateWindowExW(
        0, L"cap426_owner_cls", NULL, WS_POPUP | WS_VISIBLE,
        20, 200, 120, 120, NULL, NULL, NULL, NULL
    );
    CHECK(hwnd_tmp != NULL);
    CHECK(pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_tmp, C426_QS_POINTER));
    CHECK(pInjectTouchInput(1, tmp_down));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_t1 = 0, fdown_t1 = 0, flags_t1 = 0;
    CHECK(drain_owner_down(hwnd_tmp, &pid_t1, &fdown_t1, &flags_t1));
    CHECK(pDestroyWindow(hwnd_tmp));

    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_t1;
    wb.cap_fids[0] = fdown_t1;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);

    // T2: DestroyWindow AFTER NtUserDelegateCapturePointers (while deferred
    //     notification is pending) -> cancelled before pump, 0 notifications.
    reset_cc_log();
    HWND hwnd_tmp2 = pCreateWindowExW(
        0, L"cap426_owner_cls", NULL, WS_POPUP | WS_VISIBLE,
        20, 200, 120, 120, NULL, NULL, NULL, NULL
    );
    CHECK(hwnd_tmp2 != NULL);
    CHECK(pNtUserDelegateInput(wb.tid, (ULONG_PTR)(void *)reg_delegate_cb, 0, hwnd_tmp2, C426_QS_POINTER));
    CHECK(pInjectTouchInput(1, tmp_down));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_t2 = 0, fdown_t2 = 0, flags_t2 = 0;
    CHECK(drain_owner_down(hwnd_tmp2, &pid_t2, &fdown_t2, &flags_t2));

    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_t2;
    wb.cap_fids[0] = fdown_t2;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    // Destroy hwnd_tmp2 BEFORE pumping normal messages on thread A.
    CHECK(pDestroyWindow(hwnd_tmp2));
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);

    // T3: DestroySyntheticPointerDevice while contact is down -> capture is no-op.
    reset_cc_log();
    HANDLE pen_tmp = pCreateSyntheticPointerDevice(C426_PT_PEN, 1, C426_FEEDBACK_NONE);
    CHECK(pen_tmp != NULL);
    CHECK(pInjectSyntheticPointerInput(pen_tmp, p_down, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_t3 = 0, fdown_t3 = 0, flags_t3 = 0;
    CHECK(drain_owner_down(hwnd_a, &pid_t3, &fdown_t3, &flags_t3));
    pDestroySyntheticPointerDevice(pen_tmp);

    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_t3;
    wb.cap_fids[0] = fdown_t3;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);

    // T4: Stale (pid, fdown) after owner already retrieved WM_POINTERUP -> no-op.
    reset_cc_log();
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);
    CHECK(pInjectTouchInput(1, t_down));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    UINT32 pid_t4 = 0, fdown_t4 = 0, flags_t4 = 0;
    CHECK(drain_owner_down(hwnd_a, &pid_t4, &fdown_t4, &flags_t4));
    unsigned char t4_up[C426_TOUCH_INFO_SIZE];
    build_touch_info(t4_up, 1, 75, 75, C426_PF_UP);
    CHECK(pInjectTouchInput(1, t4_up));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    int saw_t4_up = 0;
    while (pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE)) {
        if (m.message == C426_WM_POINTERUP) saw_t4_up = 1;
    }
    CHECK(saw_t4_up);

    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = pid_t4;
    wb.cap_fids[0] = fdown_t4;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    pPeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    CHECK(InterlockedCompareExchange(&g_cc_count, 0, 0) == 0);

    // T5: Short-lived owner thread exits while deferred WM_POINTERCAPTURECHANGED
    //     is pending -> clean teardown without crash/hang, repeat capture is no-op.
    reset_cc_log();
    ShortOwnerState so;
    memset(&so, 0, sizeof(so));
    so.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    so.ev_reassigned = CreateEventW(NULL, TRUE, FALSE, NULL);
    so.ev_retrieved = CreateEventW(NULL, TRUE, FALSE, NULL);
    so.ev_exit = CreateEventW(NULL, TRUE, FALSE, NULL);
    so.receiver_tid = wb.tid;
    CHECK(so.ev_ready && so.ev_reassigned && so.ev_retrieved && so.ev_exit);

    HANDLE h_so = CreateThread(NULL, 0, short_owner_thread, &so, 0, NULL);
    CHECK(h_so != NULL);
    CHECK(wait_event_sent_pump(so.ev_ready, C426_WAIT_MS));
    CHECK(so.ok == 1 && so.hwnd != NULL);

    HANDLE pen_short = pCreateSyntheticPointerDevice(C426_PT_PEN, 1, C426_FEEDBACK_NONE);
    CHECK(pen_short != NULL);
    unsigned char ps_down[C426_PTI_SIZE];
    build_pen_pti(ps_down, 1, 75, 250, C426_PF_DOWN | C426_PF_INRANGE | C426_PF_INCONTACT);
    InterlockedExchange(&g_reg_action, C426_ACT_REASSIGN);
    CHECK(pInjectSyntheticPointerInput(pen_short, ps_down, 1));
    CHECK(send_worker_cmd(&wb, CMD_PUMP_DELEGATED));
    SetEvent(so.ev_reassigned);
    CHECK(wait_event_sent_pump(so.ev_retrieved, C426_WAIT_MS));
    CHECK(so.ok == 1 && so.pid != 0 && so.fdown != 0);

    // Schedule deferred WM_POINTERCAPTURECHANGED on short_owner_thread, then let it exit unpumped.
    wb.use_ord2516 = 0;
    wb.cap_count = 1;
    wb.cap_pids[0] = so.pid;
    wb.cap_fids[0] = so.fdown;
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);
    SetEvent(so.ev_exit);
    CHECK(wait_event_sent_pump(h_so, C426_WAIT_MS));
    CloseHandle(h_so);
    CloseHandle(so.ev_ready);
    CloseHandle(so.ev_reassigned);
    CloseHandle(so.ev_retrieved);
    CloseHandle(so.ev_exit);
    pUnregisterClassW(L"cap426_short_owner_cls", NULL);
    pDestroySyntheticPointerDevice(pen_short);

    // Stale capture call after owner thread teardown -> TRUE no-op, no crash.
    CHECK(send_worker_cmd(&wb, CMD_CAPTURE_ARRAY));
    CHECK(wb.result == 1);

    // T6: Undelegate hwnd_a -> receiver B loses TIF2_INPUTDELEGATIONRECEIVER -> 5;
    //     direct touch injection flows straight to hwnd_a.
    CHECK(pNtUserUndelegateInput(hwnd_a, C426_ACT_RELEASE));
    CHECK(send_worker_cmd(&wb, CMD_CHECK_ACCESS_DENIED));
    CHECK(wb.result == 1);

    CHECK(pInjectTouchInput(1, t_down));
    CHECK(pInjectTouchInput(1, t4_up));
    int direct_got = 0;
    while (pPeekMessageW(&m, hwnd_a, 0x0245u, 0x024Au, PM_REMOVE)) {
        direct_got++;
    }
    CHECK(direct_got >= 4);

    // Clean shutdown.
    pDestroySyntheticPointerDevice(pen_dev);
    CHECK(send_worker_cmd(&wb, CMD_STOP));
    CHECK(send_worker_cmd(&wc_st, CMD_STOP));
    CHECK(wait_event_sent_pump(hb, C426_WAIT_MS));
    CHECK(wait_event_sent_pump(hc, C426_WAIT_MS));
    CloseHandle(hb);
    CloseHandle(hc);
    close_worker_events(&wb);
    close_worker_events(&wc_st);
    CHECK(pDestroyWindow(hwnd_a));
    pUnregisterClassW(L"cap426_owner_cls", NULL);
    CHECK(VirtualFree(guard_base, 0, MEM_RELEASE));
    CHECK(VirtualFree(big_pids, 0, MEM_RELEASE));
    CHECK(VirtualFree(big_fids, 0, MEM_RELEASE));

    printf("PASS zero_capture426\n");
    return 0;
}
