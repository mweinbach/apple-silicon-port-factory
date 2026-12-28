// Dynamic Win64 guest test for combase.dll!InternalSetAptCallCtrlOnTlsIfRequired
// and its integration with InternalTlsAllocData, InternalCMLSendReceive, and
// InternalOleModalLoopBlockFn.
//
// Retail AMD64 PE evidence:
// - Windows 11 22H2 combase.dll 10.0.22621.317 (ord #519, RVA 0x1d6de0):
//   HRESULT WINAPI InternalSetAptCallCtrlOnTlsIfRequired(void) checks
//   TEB->ReservedForOle (+0x1758) -> pCallCtrl (+0xb0). When NULL, allocates
//   a 0x30-byte CAptCallCtrl and runs its constructor (RVA 0x6299c):
//     +0x00: 0 (DWORD/QWORD zero)
//     +0x08: 0 (pTopCML = NULL)
//     +0x10: (HWND)-1 (0xFFFFFFFFFFFFFFFF)
//     +0x20: (HWND)0  (NULL)
//     +0x28: DWORD 0x03e0 (WM_DDE_FIRST)
//     +0x2c: DWORD 0x03e8 (WM_DDE_LAST)
//   then stores the pointer at SOleTlsData+0xb0 and returns S_OK (idempotent).
// - Windows 11 24H2 ole32.dll 10.0.26100 (RVAs 0x6fa39..0x6fc29):
//   CDdeChannel calls InternalSetAptCallCtrlOnTlsIfRequired() on a classic STA
//   before remoting, invokes InternalCMLSendReceive/InternalCMLSendReceive2,
//   and inside channel slot 16 (SendReceive2) pumps DDE replies by calling
//   InternalOleModalLoopBlockFn() against the active modal loop frame.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define G_S_OK                         ((HRESULT)0x00000000L)
#define G_S_FALSE                      ((HRESULT)0x00000001L)
#define G_E_NOINTERFACE                ((HRESULT)0x80004002L)
#define G_E_FAIL                       ((HRESULT)0x80004005L)
#define G_CO_E_NOT_SUPPORTED           ((HRESULT)0x80004021L)
#define G_E_UNEXPECTED                 ((HRESULT)0x8000FFFFL)
#define G_CO_E_NOTINITIALIZED          ((HRESULT)0x800401F0L)
#define G_RPC_E_CALL_CANCELED          ((HRESULT)0x80010002L)
#define G_RPC_E_SERVERCALL_RETRYLATER  ((HRESULT)0x8001010AL)
#define G_RPC_S_CALLPENDING            ((HRESULT)0x80010115L)
#define G_RPC_S_WAITONTIMER            ((HRESULT)0x80010116L)

#define G_COINIT_MULTITHREADED         0x0u
#define G_COINIT_APARTMENTTHREADED     0x2u

#define G_TEB_OFF_RESERVED_FOR_OLE     0x1758u
#define G_OLETLS_OFF_CALL_CTRL         0xb0u

#define G_WM_DDE_FIRST                 0x03e0u
#define G_WM_DDE_ACK                   0x03e4u
#define G_WM_DDE_DATA                  0x03e5u
#define G_WM_DDE_POKE                  0x03e7u
#define G_WM_DDE_LAST                  0x03e8u

#define G_TAG_BASIC_WAKE               ((WPARAM)0x5131u)
#define G_TAG_ASYNC_WAKE               ((WPARAM)0x5132u)
#define G_TAG_CANCEL_SKIP              ((WPARAM)0x5133u)
#define G_TAG_RETRY_ATTEMPT1           ((WPARAM)0x5134u)
#define G_TAG_RETRY_ATTEMPT2           ((WPARAM)0x5135u)
#define G_TAG_NESTED_OUTER             ((WPARAM)0x5136u)
#define G_TAG_NESTED_INNER             ((WPARAM)0x5137u)
#define G_TAG_NESTED_AFTER_INNER       ((WPARAM)0x5138u)
#define G_TAG_REENTER_OUTER            ((WPARAM)0x5139u)
#define G_TAG_REENTER_INNER            ((WPARAM)0x513Au)
#define G_TAG_RECURSE                  ((WPARAM)0x513Bu)
#define G_TAG_UNINIT_IN_LOOP           ((WPARAM)0x513Cu)

#define G_QUIT_CODE                    0x513

typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoRegisterMessageFilter)(void *, void **);
typedef HRESULT (WINAPI *fn_InternalTlsAllocData)(BYTE **);
typedef void    (WINAPI *fn_CleanupTlsOleState)(BYTE *);
typedef HRESULT (WINAPI *fn_InternalSetAptCallCtrlOnTlsIfRequired)(void);
typedef HRESULT (WINAPI *fn_InternalCMLSendReceive)(DWORD, void *, ULONG *, void *);
typedef HRESULT (WINAPI *fn_InternalOleModalLoopBlockFn)(void);

typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *fn_AddRef)(void *);
typedef ULONG   (WINAPI *fn_Release)(void *);

static const GUID G_IID_IUNKNOWN = {
    0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};

static fn_CoInitializeEx                        g_pCoInitializeEx = NULL;
static fn_CoUninitialize                        g_pCoUninitialize = NULL;
static fn_InternalTlsAllocData                  g_pInternalTlsAllocData = NULL;
static fn_CleanupTlsOleState                    g_pCleanupTlsOleState = NULL;
static fn_InternalSetAptCallCtrlOnTlsIfRequired g_pSetAptCallCtrl = NULL;
static fn_InternalCMLSendReceive                g_pInternalCMLSendReceive = NULL;
static fn_InternalOleModalLoopBlockFn           g_pBlockFn = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static uint32_t read_u32(const BYTE *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint64_t read_u64(const BYTE *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static BYTE *read_ptr(const BYTE *p) {
    BYTE *v = NULL;
    memcpy(&v, p, sizeof(v));
    return v;
}

static BYTE *read_teb_ole_tls(void) {
    return read_ptr((const BYTE *)NtCurrentTeb() + G_TEB_OFF_RESERVED_FOR_OLE);
}

static int is_modal_pending(HRESULT hr) {
    return hr == G_RPC_S_CALLPENDING || hr == G_RPC_S_WAITONTIMER;
}

static int verify_ctrl_state(const BYTE *ctrl, int check_top_cml_zero, unsigned in_filter) {
    if (ctrl == NULL) {
        return 0;
    }
    if (read_u64(ctrl + 0x00) != in_filter) {
        return 0;
    }
    if (check_top_cml_zero && read_u64(ctrl + 0x08) != 0ULL) {
        return 0;
    }
    if (read_u64(ctrl + 0x10) != (uint64_t)(uintptr_t)(HWND)(INT_PTR)-1) {
        return 0;
    }
    if (read_u64(ctrl + 0x20) != (uint64_t)(uintptr_t)(HWND)0) {
        return 0;
    }
    if (read_u32(ctrl + 0x28) != G_WM_DDE_FIRST) {
        return 0;
    }
    if (read_u32(ctrl + 0x2c) != G_WM_DDE_LAST) {
        return 0;
    }
    return 1;
}

static int verify_call_ctrl_layout(const BYTE *ctrl, int check_top_cml_zero) {
    return verify_ctrl_state(ctrl, check_top_cml_zero, 0);
}

// ===========================================================================
// Channel (IInternalChannelBuffer slot 16) and IMessageFilter test doubles
// ===========================================================================

typedef struct CtrlChannelVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    void      *slots[13]; // slots 3..15
    HRESULT (WINAPI *SendReceive2)(void *, void *, ULONG *); // slot 16 (+0x80)
} CtrlChannelVtbl;

enum ChannelMode {
    MODE_BASIC_DDE_WAKE = 1,
    MODE_ASYNC_DDE_WAKE = 2,
    MODE_CANCEL_IN_FILTER = 3,
    MODE_RETRY_ACROSS_ATTEMPTS = 4,
    MODE_NESTED_OUTER = 5,
    MODE_NESTED_INNER = 6,
    MODE_REENTER_BLOCK = 7,
    MODE_RECURSE_CAP = 8,
    MODE_UNINIT_IN_WNDPROC = 9
};

typedef struct CtrlChannel {
    const CtrlChannelVtbl *vtbl;
    LONG     refs;
    LONG     calls;
    int      mode;
    HWND     hwnd;
    BYTE    *expected_tls;
    BYTE    *expected_ctrl;
    HRESULT  block_hr1;
    HRESULT  block_hr2;
    HRESULT  recheck_ctrl_hr;
    int      recheck_ctrl_same;
    int      saw_wake_immediately;
    int      quit_hidden_in_loop;
    int      async_join_ok;
} CtrlChannel;

typedef struct CtrlFilterVtbl {
    fn_QI      QueryInterface;
    fn_AddRef  AddRef;
    fn_Release Release;
    DWORD (WINAPI *HandleInComingCall)(void *, DWORD, HANDLE, DWORD, void *);
    DWORD (WINAPI *RetryRejectedCall)(void *, HANDLE, DWORD, DWORD);
    DWORD (WINAPI *MessagePending)(void *, HANDLE, DWORD, DWORD);
} CtrlFilterVtbl;

typedef struct CtrlFilter {
    const CtrlFilterVtbl *vtbl;
    LONG     refs;
    LONG     retry_calls;
    LONG     pending_calls;
    DWORD    retry_action;
    DWORD    pending_action;
    BYTE    *expected_tls;
    BYTE    *expected_ctrl;
    HRESULT  retry_set_ctrl_hr;
    int      retry_ctrl_same;
} CtrlFilter;

// Main STA WndProc observation state
static HWND    g_main_hwnd = NULL;
static BYTE   *g_main_tls = NULL;
static BYTE   *g_main_ctrl = NULL;

static volatile LONG   g_basic_dde_seen = 0;
static volatile LPARAM g_basic_dde_lp = 0;
static volatile HRESULT g_basic_wnd_set_hr = G_E_FAIL;
static volatile int    g_basic_wnd_ctrl_same = 0;

static volatile LONG   g_async_dde_seen = 0;
static volatile LPARAM g_async_dde_lp = 0;

static volatile LONG   g_cancel_dde_seen = 0;
static volatile LONG   g_retry1_dde_seen = 0;
static volatile LONG   g_retry2_dde_seen = 0;

static volatile LONG    g_nested_outer_seen = 0;
static volatile LONG    g_nested_inner_seen = 0;
static volatile LONG    g_nested_after_seen = 0;
static volatile HRESULT g_nested_inner_cml_hr = G_E_FAIL;
static volatile ULONG   g_nested_inner_status = 0;
static volatile HRESULT g_nested_wnd_set_hr = G_E_FAIL;
static volatile int     g_nested_wnd_ctrl_same = 0;
static CtrlChannel     *g_nested_inner_chnl = NULL;

static volatile LONG    g_reenter_outer_seen = 0;
static volatile LONG    g_reenter_inner_seen = 0;
static volatile HRESULT g_reenter_inner_block_hr = G_E_FAIL;

static volatile LONG    g_recurse_depth = 0;
static volatile HRESULT g_recurse_limit_hr = G_S_OK;

// Dedicated uninit-in-loop worker observation state
typedef struct UninitLoopCtx {
    HWND     hwnd;
    BYTE    *tls;
    BYTE    *ctrl;
    HRESULT  wnd_set_hr;
    HRESULT  wnd_block_hr;
    int      wnd_tls_cleared;
    HRESULT  sr2_block_hr;
    HRESULT  sr2_set_hr;
    HRESULT  cml_hr;
    HRESULT  post_block_hr;
    HRESULT  post_set_hr;
    int      ok;
} UninitLoopCtx;

static UninitLoopCtx *g_uninit_ctx = NULL;

static HRESULT WINAPI ctrl_chnl_qi(void *self, const GUID *riid, void **ppv) {
    CtrlChannel *c = (CtrlChannel *)self;
    if (guid_eq(riid, &G_IID_IUNKNOWN)) {
        InterlockedIncrement(&c->refs);
        *ppv = c;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}

static ULONG WINAPI ctrl_chnl_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((CtrlChannel *)self)->refs);
}

static ULONG WINAPI ctrl_chnl_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CtrlChannel *)self)->refs);
}

typedef struct AsyncDdeArg {
    HWND   hwnd;
    UINT   msg;
    WPARAM wp;
    LPARAM lp;
} AsyncDdeArg;

static AsyncDdeArg g_async_arg;

static DWORD WINAPI async_dde_poster_proc(LPVOID param) {
    AsyncDdeArg *arg = (AsyncDdeArg *)param;
    Sleep(15);
    if (!PostMessageW(arg->hwnd, arg->msg, arg->wp, arg->lp)) {
        return 1u;
    }
    return 0u;
}

static HRESULT WINAPI ctrl_chnl_sr2(void *self, void *pMsg, ULONG *pulStatus) {
    CtrlChannel *c = (CtrlChannel *)self;
    LONG call_idx = InterlockedIncrement(&c->calls) - 1;
    (void)pMsg;

    if (c->expected_tls != NULL && c->expected_ctrl != NULL) {
        c->recheck_ctrl_hr = g_pSetAptCallCtrl();
        BYTE *cur = read_ptr(c->expected_tls + G_OLETLS_OFF_CALL_CTRL);
        c->recheck_ctrl_same =
            (cur == c->expected_ctrl) && verify_call_ctrl_layout(cur, 0);
    }

    switch (c->mode) {
    case MODE_BASIC_DDE_WAKE: {
        if (!PostMessageW(c->hwnd, G_WM_DDE_ACK, G_TAG_BASIC_WAKE, (LPARAM)0x51301u)) {
            return G_E_FAIL;
        }
        c->block_hr1 = g_pBlockFn();
        c->saw_wake_immediately = (g_basic_dde_seen == 1);
        MSG qmsg;
        memset(&qmsg, 0, sizeof(qmsg));
        c->quit_hidden_in_loop =
            (PeekMessageW(&qmsg, NULL, WM_QUIT, WM_QUIT, PM_NOREMOVE) == FALSE);
        *pulStatus = 0x5131u;
        return G_S_OK;
    }
    case MODE_ASYNC_DDE_WAKE: {
        g_async_arg.hwnd = c->hwnd;
        g_async_arg.msg = G_WM_DDE_DATA;
        g_async_arg.wp = G_TAG_ASYNC_WAKE;
        g_async_arg.lp = (LPARAM)0x51302u;
        HANDLE th = CreateThread(NULL, 0, async_dde_poster_proc, &g_async_arg, 0, NULL);
        if (th == NULL) {
            return G_E_FAIL;
        }
        c->block_hr1 = g_pBlockFn();
        c->saw_wake_immediately = (g_async_dde_seen == 1);
        DWORD wr = WaitForSingleObject(th, 5000u);
        DWORD ec = 99u;
        c->async_join_ok = (wr == WAIT_OBJECT_0 && GetExitCodeThread(th, &ec) && ec == 0u);
        CloseHandle(th);
        *pulStatus = 0x5132u;
        return G_S_OK;
    }
    case MODE_CANCEL_IN_FILTER: {
        if (!PostMessageW(c->hwnd, G_WM_DDE_POKE, G_TAG_CANCEL_SKIP, 0)) {
            return G_E_FAIL;
        }
        c->block_hr1 = g_pBlockFn();
        // Second call on an already-canceled frame must return immediately without blocking.
        c->block_hr2 = g_pBlockFn();
        *pulStatus = 0x5133u;
        return c->block_hr1;
    }
    case MODE_RETRY_ACROSS_ATTEMPTS: {
        if (call_idx == 0) {
            if (!PostMessageW(c->hwnd, G_WM_DDE_ACK, G_TAG_RETRY_ATTEMPT1, 0)) {
                return G_E_FAIL;
            }
            c->block_hr1 = g_pBlockFn();
            *pulStatus = 0xBEEFu;
            return G_RPC_E_SERVERCALL_RETRYLATER;
        }
        if (!PostMessageW(c->hwnd, G_WM_DDE_LAST, G_TAG_RETRY_ATTEMPT2, 0)) {
            return G_E_FAIL;
        }
        c->block_hr2 = g_pBlockFn();
        *pulStatus = 0x5135u;
        return G_S_OK;
    }
    case MODE_NESTED_OUTER: {
        if (!PostMessageW(c->hwnd, G_WM_DDE_ACK, G_TAG_NESTED_OUTER, 0)) {
            return G_E_FAIL;
        }
        c->block_hr1 = g_pBlockFn();
        // After the inner InternalCMLSendReceive frame popped inside WndProc,
        // posting a fresh DDE wake and calling BlockFn again proves the outer
        // modal frame is still active.
        if (!PostMessageW(c->hwnd, G_WM_DDE_POKE, G_TAG_NESTED_AFTER_INNER, 0)) {
            return G_E_FAIL;
        }
        c->block_hr2 = g_pBlockFn();
        *pulStatus = 0x5136u;
        return G_S_OK;
    }
    case MODE_NESTED_INNER: {
        if (!PostMessageW(c->hwnd, G_WM_DDE_DATA, G_TAG_NESTED_INNER, 0)) {
            return G_E_FAIL;
        }
        c->block_hr1 = g_pBlockFn();
        c->saw_wake_immediately = (g_nested_inner_seen == 1);
        *pulStatus = 0x5137u;
        return G_S_OK;
    }
    case MODE_REENTER_BLOCK: {
        if (!PostMessageW(c->hwnd, G_WM_DDE_ACK, G_TAG_REENTER_OUTER, 0)) {
            return G_E_FAIL;
        }
        c->block_hr1 = g_pBlockFn();
        c->saw_wake_immediately = (g_reenter_outer_seen == 1 && g_reenter_inner_seen == 1);
        *pulStatus = 0x5139u;
        return G_S_OK;
    }
    case MODE_RECURSE_CAP: {
        if (!PostMessageW(c->hwnd, G_WM_DDE_FIRST, G_TAG_RECURSE, 0)) {
            return G_E_FAIL;
        }
        c->block_hr1 = g_pBlockFn();
        *pulStatus = 0x513Bu;
        return G_S_OK;
    }
    case MODE_UNINIT_IN_WNDPROC: {
        if (!PostMessageW(c->hwnd, G_WM_DDE_ACK, G_TAG_UNINIT_IN_LOOP, 0)) {
            return G_E_FAIL;
        }
        c->block_hr1 = g_pBlockFn();
        if (g_uninit_ctx != NULL) {
            // Apartment was uninitialized inside WndProc; both APIs must now reject defensively.
            g_uninit_ctx->sr2_block_hr = g_pBlockFn();
            g_uninit_ctx->sr2_set_hr = g_pSetAptCallCtrl();
        }
        *pulStatus = 0x513Cu;
        return G_S_OK;
    }
    default:
        return G_E_FAIL;
    }
}

static const CtrlChannelVtbl g_ctrl_chnl_vtbl = {
    ctrl_chnl_qi,
    ctrl_chnl_addref,
    ctrl_chnl_release,
    { NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL },
    ctrl_chnl_sr2
};

static HRESULT WINAPI ctrl_flt_qi(void *self, const GUID *riid, void **ppv) {
    CtrlFilter *f = (CtrlFilter *)self;
    if (guid_eq(riid, &G_IID_IUNKNOWN)) {
        InterlockedIncrement(&f->refs);
        *ppv = f;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}

static ULONG WINAPI ctrl_flt_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((CtrlFilter *)self)->refs);
}

static ULONG WINAPI ctrl_flt_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CtrlFilter *)self)->refs);
}

static DWORD WINAPI ctrl_flt_incoming(void *s, DWORD a, HANDLE b, DWORD c, void *d) {
    (void)s; (void)a; (void)b; (void)c; (void)d;
    return 0u;
}

static DWORD WINAPI ctrl_flt_retry(void *self, HANDLE htask, DWORD tick, DWORD reject_type) {
    CtrlFilter *f = (CtrlFilter *)self;
    (void)htask; (void)tick; (void)reject_type;
    InterlockedIncrement(&f->retry_calls);
    if (f->expected_tls != NULL && f->expected_ctrl != NULL) {
        f->retry_set_ctrl_hr = g_pSetAptCallCtrl();
        BYTE *cur = read_ptr(f->expected_tls + G_OLETLS_OFF_CALL_CTRL);
        // CAptCallCtrl::GetMsgFilter (22621.317, RVA 21fad) sets +0 while in the filter.
        f->retry_ctrl_same = (cur == f->expected_ctrl) && verify_ctrl_state(cur, 0, 1);
    }
    return f->retry_action;
}

static DWORD WINAPI ctrl_flt_pending(void *self, HANDLE htask, DWORD tick, DWORD pending_type) {
    CtrlFilter *f = (CtrlFilter *)self;
    (void)htask; (void)tick; (void)pending_type;
    InterlockedIncrement(&f->pending_calls);
    return f->pending_action;
}

static const CtrlFilterVtbl g_ctrl_flt_vtbl = {
    ctrl_flt_qi,
    ctrl_flt_addref,
    ctrl_flt_release,
    ctrl_flt_incoming,
    ctrl_flt_retry,
    ctrl_flt_pending
};

static void init_channel(CtrlChannel *c, int mode, HWND hwnd, BYTE *tls, BYTE *ctrl) {
    memset(c, 0, sizeof(*c));
    c->vtbl = &g_ctrl_chnl_vtbl;
    c->refs = 1;
    c->mode = mode;
    c->hwnd = hwnd;
    c->expected_tls = tls;
    c->expected_ctrl = ctrl;
    c->block_hr1 = G_E_FAIL;
    c->block_hr2 = G_E_FAIL;
    c->recheck_ctrl_hr = G_E_FAIL;
}

// ===========================================================================
// Window procedure for Classic STA DDE wakes
// ===========================================================================

static LRESULT CALLBACK ctrl_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == G_WM_DDE_ACK && wp == G_TAG_BASIC_WAKE) {
        InterlockedIncrement(&g_basic_dde_seen);
        g_basic_dde_lp = lp;
        g_basic_wnd_set_hr = g_pSetAptCallCtrl();
        if (g_main_tls != NULL) {
            BYTE *cur = read_ptr(g_main_tls + G_OLETLS_OFF_CALL_CTRL);
            g_basic_wnd_ctrl_same = (cur == g_main_ctrl) && verify_call_ctrl_layout(cur, 0);
        }
        PostQuitMessage(G_QUIT_CODE);
        return 0;
    }
    if (msg == G_WM_DDE_DATA && wp == G_TAG_ASYNC_WAKE) {
        InterlockedIncrement(&g_async_dde_seen);
        g_async_dde_lp = lp;
        return 0;
    }
    if (msg == G_WM_DDE_POKE && wp == G_TAG_CANCEL_SKIP) {
        InterlockedIncrement(&g_cancel_dde_seen);
        return 0;
    }
    if (msg == G_WM_DDE_ACK && wp == G_TAG_RETRY_ATTEMPT1) {
        InterlockedIncrement(&g_retry1_dde_seen);
        return 0;
    }
    if (msg == G_WM_DDE_LAST && wp == G_TAG_RETRY_ATTEMPT2) {
        InterlockedIncrement(&g_retry2_dde_seen);
        return 0;
    }
    if (msg == G_WM_DDE_ACK && wp == G_TAG_NESTED_OUTER) {
        InterlockedIncrement(&g_nested_outer_seen);
        g_nested_wnd_set_hr = g_pSetAptCallCtrl();
        if (g_main_tls != NULL) {
            BYTE *cur = read_ptr(g_main_tls + G_OLETLS_OFF_CALL_CTRL);
            g_nested_wnd_ctrl_same = (cur == g_main_ctrl) && verify_call_ctrl_layout(cur, 0);
        }
        if (g_nested_inner_chnl != NULL) {
            uint8_t inner_msg[80];
            ULONG inner_status = 0;
            memset(inner_msg, 0, sizeof(inner_msg));
            g_nested_inner_cml_hr = g_pInternalCMLSendReceive(
                QS_ALLINPUT, inner_msg, &inner_status, g_nested_inner_chnl
            );
            g_nested_inner_status = inner_status;
        }
        return 0;
    }
    if (msg == G_WM_DDE_DATA && wp == G_TAG_NESTED_INNER) {
        InterlockedIncrement(&g_nested_inner_seen);
        return 0;
    }
    if (msg == G_WM_DDE_POKE && wp == G_TAG_NESTED_AFTER_INNER) {
        InterlockedIncrement(&g_nested_after_seen);
        return 0;
    }
    if (msg == G_WM_DDE_ACK && wp == G_TAG_REENTER_OUTER) {
        InterlockedIncrement(&g_reenter_outer_seen);
        if (PostMessageW(hwnd, G_WM_DDE_DATA, G_TAG_REENTER_INNER, 0)) {
            g_reenter_inner_block_hr = g_pBlockFn();
        }
        return 0;
    }
    if (msg == G_WM_DDE_DATA && wp == G_TAG_REENTER_INNER) {
        InterlockedIncrement(&g_reenter_inner_seen);
        return 0;
    }
    if (msg == G_WM_DDE_FIRST && wp == G_TAG_RECURSE) {
        if (g_recurse_limit_hr != G_S_OK) {
            return 0;
        }
        InterlockedIncrement(&g_recurse_depth);
        if (PostMessageW(hwnd, G_WM_DDE_FIRST, G_TAG_RECURSE, 0)) {
            HRESULT hr = g_pBlockFn();
            if (hr == G_E_UNEXPECTED) {
                g_recurse_limit_hr = hr;
            }
        }
        return 0;
    }
    if (msg == G_WM_DDE_ACK && wp == G_TAG_UNINIT_IN_LOOP) {
        if (g_uninit_ctx != NULL) {
            g_pCoUninitialize();
            g_uninit_ctx->wnd_set_hr = g_pSetAptCallCtrl();
            g_uninit_ctx->wnd_block_hr = g_pBlockFn();
            BYTE *cur_tls = read_teb_ole_tls();
            g_uninit_ctx->wnd_tls_cleared =
                (cur_tls == NULL) || (read_ptr(cur_tls + G_OLETLS_OFF_CALL_CTRL) == NULL);
        }
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

// ===========================================================================
// Worker thread routines (MTA, isolated STA, unbalanced STA, uninit-in-loop)
// ===========================================================================

static DWORD WINAPI mta_worker_proc(LPVOID param) {
    (void)param;

    // Pre-COM without TLS mirror -> E_UNEXPECTED.
    if (g_pSetAptCallCtrl() != G_E_UNEXPECTED) return 1u;
    if (g_pBlockFn() != G_E_UNEXPECTED) return 2u;

    // Pre-COM with allocated TLS mirror -> still E_UNEXPECTED and +0xb0 stays NULL.
    BYTE *tls = NULL;
    if (g_pInternalTlsAllocData(&tls) != G_S_OK || tls == NULL) return 3u;
    if (read_teb_ole_tls() != tls) return 4u;
    if (read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) != NULL) return 5u;
    if (g_pSetAptCallCtrl() != G_E_UNEXPECTED) return 6u;
    if (read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) != NULL) return 7u;

    // MTA -> CO_E_NOT_SUPPORTED and +0xb0 stays NULL.
    if (g_pCoInitializeEx(NULL, G_COINIT_MULTITHREADED) != G_S_OK) return 8u;
    if (g_pSetAptCallCtrl() != G_CO_E_NOT_SUPPORTED) {
        g_pCoUninitialize();
        return 9u;
    }
    if (read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) != NULL) {
        g_pCoUninitialize();
        return 10u;
    }
    if (g_pBlockFn() != G_E_UNEXPECTED) {
        g_pCoUninitialize();
        return 11u;
    }

    // Cleanup MTA -> back to E_UNEXPECTED.
    g_pCoUninitialize();
    if (g_pSetAptCallCtrl() != G_E_UNEXPECTED) return 12u;
    g_pCleanupTlsOleState(tls);
    if (read_teb_ole_tls() != NULL) return 13u;
    return 0u;
}

typedef struct StaPeerCtx {
    BYTE *main_ctrl;
    BYTE *peer_ctrl;
} StaPeerCtx;

static DWORD WINAPI sta_peer_worker_proc(LPVOID param) {
    StaPeerCtx *ctx = (StaPeerCtx *)param;

    if (g_pSetAptCallCtrl() != G_E_UNEXPECTED) return 1u;
    if (g_pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) != G_S_OK) return 2u;

    // Reverse order: allocate TLS mirror first, confirm +0xb0 starts NULL,
    // then invoke InternalSetAptCallCtrlOnTlsIfRequired and verify +0xb0.
    BYTE *tls = NULL;
    if (g_pInternalTlsAllocData(&tls) != G_S_OK || tls == NULL) {
        g_pCoUninitialize();
        return 3u;
    }
    if (read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) != NULL) {
        g_pCoUninitialize();
        return 4u;
    }
    if (g_pSetAptCallCtrl() != G_S_OK) {
        g_pCoUninitialize();
        return 5u;
    }
    BYTE *ctrl = read_ptr(tls + G_OLETLS_OFF_CALL_CTRL);
    if (!verify_call_ctrl_layout(ctrl, 1) || ctrl == ctx->main_ctrl) {
        g_pCoUninitialize();
        return 6u;
    }
    ctx->peer_ctrl = ctrl;

    // Idempotent second call preserves exact pointer.
    if (g_pSetAptCallCtrl() != G_S_OK || read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) != ctrl) {
        g_pCoUninitialize();
        return 7u;
    }

    g_pCoUninitialize();
    if (g_pSetAptCallCtrl() != G_E_UNEXPECTED) return 8u;
    BYTE *tls_post = read_teb_ole_tls();
    if (tls_post != NULL && read_ptr(tls_post + G_OLETLS_OFF_CALL_CTRL) != NULL) return 9u;
    g_pCleanupTlsOleState(tls);
    if (read_teb_ole_tls() != NULL) return 10u;
    return 0u;
}

static DWORD WINAPI sta_unbalanced_worker_proc(LPVOID param) {
    BYTE *main_ctrl = (BYTE *)param;
    if (g_pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) != G_S_OK) return 1u;
    if (g_pSetAptCallCtrl() != G_S_OK) return 2u;
    BYTE *tls = NULL;
    if (g_pInternalTlsAllocData(&tls) != G_S_OK || tls == NULL) return 3u;
    BYTE *ctrl = read_ptr(tls + G_OLETLS_OFF_CALL_CTRL);
    if (!verify_call_ctrl_layout(ctrl, 1) || ctrl == main_ctrl) return 4u;
    // Deliberately exit without CoUninitialize/CleanupTlsOleState to exercise
    // thread-exit teardown safety.
    return 0u;
}

static DWORD WINAPI sta_uninit_in_loop_worker_proc(LPVOID param) {
    UninitLoopCtx *ctx = (UninitLoopCtx *)param;
    memset(ctx, 0, sizeof(*ctx));
    ctx->wnd_set_hr = G_E_FAIL;
    ctx->wnd_block_hr = G_E_FAIL;
    ctx->sr2_block_hr = G_E_FAIL;
    ctx->sr2_set_hr = G_E_FAIL;
    ctx->cml_hr = G_E_FAIL;
    ctx->post_block_hr = G_E_FAIL;
    ctx->post_set_hr = G_E_FAIL;

    if (g_pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) != G_S_OK) return 1u;
    if (g_pSetAptCallCtrl() != G_S_OK) {
        g_pCoUninitialize();
        return 2u;
    }
    if (g_pInternalTlsAllocData(&ctx->tls) != G_S_OK || ctx->tls == NULL) {
        g_pCoUninitialize();
        return 3u;
    }
    ctx->ctrl = read_ptr(ctx->tls + G_OLETLS_OFF_CALL_CTRL);
    if (!verify_call_ctrl_layout(ctx->ctrl, 1)) {
        g_pCoUninitialize();
        return 4u;
    }

    ctx->hwnd = CreateWindowExW(
        0, L"ZeroCtrl513WndClass", L"", WS_POPUP, 0, 0, 16, 16,
        NULL, NULL, GetModuleHandleW(NULL), NULL
    );
    if (ctx->hwnd == NULL) {
        g_pCoUninitialize();
        return 5u;
    }

    g_uninit_ctx = ctx;
    CtrlChannel chnl;
    init_channel(&chnl, MODE_UNINIT_IN_WNDPROC, ctx->hwnd, ctx->tls, ctx->ctrl);
    uint8_t rpc_msg[80];
    ULONG rpc_status = 0;
    memset(rpc_msg, 0, sizeof(rpc_msg));

    ctx->cml_hr = g_pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl);
    g_uninit_ctx = NULL;

    ctx->post_block_hr = g_pBlockFn();
    ctx->post_set_hr = g_pSetAptCallCtrl();

    DestroyWindow(ctx->hwnd);
    ctx->hwnd = NULL;
    g_pCleanupTlsOleState(ctx->tls);

    if (chnl.recheck_ctrl_hr != G_S_OK || !chnl.recheck_ctrl_same) return 6u;
    if (!is_modal_pending(chnl.block_hr1)) return 7u;
    if (ctx->wnd_set_hr != G_E_UNEXPECTED || ctx->wnd_block_hr != G_E_UNEXPECTED) return 8u;
    if (!ctx->wnd_tls_cleared) return 9u;
    if (ctx->sr2_block_hr != G_E_UNEXPECTED || ctx->sr2_set_hr != G_E_UNEXPECTED) return 10u;
    if (ctx->cml_hr != G_CO_E_NOTINITIALIZED) return 11u;
    if (ctx->post_block_hr != G_E_UNEXPECTED || ctx->post_set_hr != G_E_UNEXPECTED) return 12u;
    if (read_teb_ole_tls() != NULL) return 13u;

    ctx->ok = 1;
    return 0u;
}

static void run_worker_expect_zero(LPTHREAD_START_ROUTINE proc, LPVOID arg, DWORD *out_exit) {
    HANDLE th = CreateThread(NULL, 0, proc, arg, 0, NULL);
    if (th == NULL) {
        *out_exit = 0xFFFFFFFEu;
        return;
    }
    DWORD wr = WaitForSingleObject(th, 10000u);
    DWORD ec = 0xFFFFFFFFu;
    if (wr == WAIT_OBJECT_0) {
        GetExitCodeThread(th, &ec);
    }
    CloseHandle(th);
    *out_exit = ec;
}

int main(void) {
    HMODULE combase = LoadLibraryA("combase.dll");
    CHECK(combase != NULL && is_port_builtin(combase));

    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoRegisterMessageFilter, CoRegisterMessageFilter);
    GET(combase, fn_InternalTlsAllocData, InternalTlsAllocData);
    GET(combase, fn_CleanupTlsOleState, CleanupTlsOleState);
    GET(combase, fn_InternalSetAptCallCtrlOnTlsIfRequired, InternalSetAptCallCtrlOnTlsIfRequired);
    GET(combase, fn_InternalCMLSendReceive, InternalCMLSendReceive);
    GET(combase, fn_InternalOleModalLoopBlockFn, InternalOleModalLoopBlockFn);

    g_pCoInitializeEx = pCoInitializeEx;
    g_pCoUninitialize = pCoUninitialize;
    g_pInternalTlsAllocData = pInternalTlsAllocData;
    g_pCleanupTlsOleState = pCleanupTlsOleState;
    g_pSetAptCallCtrl = pInternalSetAptCallCtrlOnTlsIfRequired;
    g_pInternalCMLSendReceive = pInternalCMLSendReceive;
    g_pBlockFn = pInternalOleModalLoopBlockFn;

    // -----------------------------------------------------------------------
    // 1. Pre-COM on main thread (without touching InternalTlsAllocData yet)
    //    and pre-COM + MTA on a dedicated worker thread.
    // -----------------------------------------------------------------------
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_E_UNEXPECTED);
    CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);

    DWORD worker_exit = 99u;
    run_worker_expect_zero(mta_worker_proc, NULL, &worker_exit);
    CHECK(worker_exit == 0u);

    // -----------------------------------------------------------------------
    // 2. Classic STA: FIRST call immediately after CoInitializeEx(STA) before
    //    any InternalTlsAllocData or remoting, then inspect TLS mirror +0xb0
    //    and 0x30 CAptCallCtrl ctor layout.
    // -----------------------------------------------------------------------
    CHECK(pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) == G_S_OK);
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_S_OK);
    // Idempotent repeat call before inspecting TLS.
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_S_OK);

    BYTE *tls = NULL;
    CHECK(pInternalTlsAllocData(&tls) == G_S_OK && tls != NULL);
    CHECK(read_teb_ole_tls() == tls);

    BYTE *ctrl = read_ptr(tls + G_OLETLS_OFF_CALL_CTRL);
    CHECK(verify_call_ctrl_layout(ctrl, 1));

    // Idempotent repeat call preserves the exact pointer and 0x30 layout.
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_S_OK);
    CHECK(read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) == ctrl);
    CHECK(verify_call_ctrl_layout(ctrl, 1));

    // Outside any modal loop, InternalOleModalLoopBlockFn returns E_UNEXPECTED.
    CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);

    g_main_tls = tls;
    g_main_ctrl = ctrl;

    // Hidden STA window for queued DDE wakes (WM_DDE_FIRST..WM_DDE_LAST).
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = ctrl_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroCtrl513WndClass";
    CHECK(RegisterClassExW(&wc) != 0);

    g_main_hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"", WS_POPUP, 0, 0, 16, 16,
        NULL, NULL, wc.hInstance, NULL
    );
    CHECK(g_main_hwnd != NULL);

    uint8_t rpc_msg[80];
    ULONG rpc_status = 0;

    // -----------------------------------------------------------------------
    // 3. InternalCMLSendReceive channel slot 16 -> InternalOleModalLoopBlockFn
    //    with queued DDE wake + WM_QUIT preservation + outside E_UNEXPECTED.
    // -----------------------------------------------------------------------
    {
        CtrlChannel chnl;
        init_channel(&chnl, MODE_BASIC_DDE_WAKE, g_main_hwnd, tls, ctrl);
        memset(rpc_msg, 0, sizeof(rpc_msg));
        rpc_status = 0;
        g_basic_dde_seen = 0;
        g_basic_dde_lp = 0;
        g_basic_wnd_set_hr = G_E_FAIL;
        g_basic_wnd_ctrl_same = 0;

        CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
        CHECK(rpc_status == 0x5131u && chnl.calls == 1);
        CHECK(chnl.recheck_ctrl_hr == G_S_OK && chnl.recheck_ctrl_same);
        CHECK(is_modal_pending(chnl.block_hr1));
        CHECK(chnl.saw_wake_immediately && g_basic_dde_seen == 1 && g_basic_dde_lp == (LPARAM)0x51301u);
        CHECK(g_basic_wnd_set_hr == G_S_OK && g_basic_wnd_ctrl_same);
        CHECK(chnl.quit_hidden_in_loop);

        MSG qmsg;
        memset(&qmsg, 0, sizeof(qmsg));
        CHECK(PeekMessageW(&qmsg, NULL, WM_QUIT, WM_QUIT, PM_REMOVE) != FALSE);
        CHECK(qmsg.message == WM_QUIT && qmsg.wParam == (WPARAM)G_QUIT_CODE);
        CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);
        CHECK(read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) == ctrl);
        CHECK(verify_call_ctrl_layout(ctrl, 1));
    }

    // -----------------------------------------------------------------------
    // 4. Cross-thread async DDE wake unblocks InternalOleModalLoopBlockFn
    //    inside InternalCMLSendReceive slot 16.
    // -----------------------------------------------------------------------
    {
        CtrlChannel chnl;
        init_channel(&chnl, MODE_ASYNC_DDE_WAKE, g_main_hwnd, tls, ctrl);
        memset(rpc_msg, 0, sizeof(rpc_msg));
        rpc_status = 0;
        g_async_dde_seen = 0;
        g_async_dde_lp = 0;

        CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
        CHECK(rpc_status == 0x5132u && chnl.calls == 1);
        CHECK(is_modal_pending(chnl.block_hr1));
        CHECK(chnl.saw_wake_immediately && chnl.async_join_ok);
        CHECK(g_async_dde_seen == 1 && g_async_dde_lp == (LPARAM)0x51302u);
        CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);
    }

    // -----------------------------------------------------------------------
    // 5. IMessageFilter::MessagePending cancellation inside slot 16 -> BlockFn
    //    settles the active frame so repeat BlockFn does not hang.
    // -----------------------------------------------------------------------
    {
        CtrlFilter flt;
        memset(&flt, 0, sizeof(flt));
        flt.vtbl = &g_ctrl_flt_vtbl;
        flt.refs = 1;
        flt.pending_action = 0u; // PENDINGMSG_CANCELCALL
        flt.retry_action = (DWORD)-1;

        CHECK(pCoRegisterMessageFilter(&flt, NULL) == G_S_OK && flt.refs == 2);

        CtrlChannel chnl;
        init_channel(&chnl, MODE_CANCEL_IN_FILTER, g_main_hwnd, tls, ctrl);
        memset(rpc_msg, 0, sizeof(rpc_msg));
        rpc_status = 0;
        g_cancel_dde_seen = 0;

        CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_RPC_E_CALL_CANCELED);
        CHECK(chnl.calls == 1 && flt.pending_calls == 1);
        CHECK(chnl.block_hr1 == G_RPC_E_CALL_CANCELED && chnl.block_hr2 == G_RPC_E_CALL_CANCELED);
        CHECK(g_cancel_dde_seen == 0);

        MSG leftover;
        memset(&leftover, 0, sizeof(leftover));
        CHECK(PeekMessageW(&leftover, g_main_hwnd, G_WM_DDE_POKE, G_WM_DDE_POKE, PM_REMOVE) != FALSE);
        CHECK(leftover.wParam == G_TAG_CANCEL_SKIP);

        // 5b. Retry loop across attempts with IMessageFilter::RetryRejectedCall.
        flt.retry_calls = 0;
        flt.pending_calls = 0;
        flt.retry_action = 0u;   // immediate retry
        flt.pending_action = 2u; // PENDINGMSG_WAITDEFPROCESS
        flt.expected_tls = tls;
        flt.expected_ctrl = ctrl;
        flt.retry_set_ctrl_hr = G_E_FAIL;
        flt.retry_ctrl_same = 0;

        init_channel(&chnl, MODE_RETRY_ACROSS_ATTEMPTS, g_main_hwnd, tls, ctrl);
        memset(rpc_msg, 0, sizeof(rpc_msg));
        rpc_status = 0;
        g_retry1_dde_seen = 0;
        g_retry2_dde_seen = 0;

        CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
        CHECK(rpc_status == 0x5135u && chnl.calls == 2 && flt.retry_calls == 1 && flt.pending_calls == 2);
        CHECK(flt.retry_set_ctrl_hr == G_S_OK && flt.retry_ctrl_same);
        CHECK(verify_call_ctrl_layout(ctrl, 1));
        CHECK(is_modal_pending(chnl.block_hr1) && is_modal_pending(chnl.block_hr2));
        CHECK(g_retry1_dde_seen == 1 && g_retry2_dde_seen == 1);

        CHECK(pCoRegisterMessageFilter(NULL, NULL) == G_S_OK && flt.refs == 1);
        CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);
    }

    // -----------------------------------------------------------------------
    // 6. Reentrancy:
    //    6a. Nested InternalCMLSendReceive inside pumped DDE WndProc (LIFO
    //        modal frame stack restores outer frame cleanly).
    //    6b. Reentrant InternalOleModalLoopBlockFn inside pumped DDE WndProc.
    //    6c. Bounded recursion cap prevents recursive hang / stack overflow.
    // -----------------------------------------------------------------------
    {
        CtrlChannel inner_chnl, outer_chnl;
        init_channel(&inner_chnl, MODE_NESTED_INNER, g_main_hwnd, tls, ctrl);
        init_channel(&outer_chnl, MODE_NESTED_OUTER, g_main_hwnd, tls, ctrl);
        g_nested_inner_chnl = &inner_chnl;
        g_nested_outer_seen = 0;
        g_nested_inner_seen = 0;
        g_nested_after_seen = 0;
        g_nested_inner_cml_hr = G_E_FAIL;
        g_nested_inner_status = 0;
        g_nested_wnd_set_hr = G_E_FAIL;
        g_nested_wnd_ctrl_same = 0;

        memset(rpc_msg, 0, sizeof(rpc_msg));
        rpc_status = 0;
        CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &outer_chnl) == G_S_OK);
        g_nested_inner_chnl = NULL;

        CHECK(rpc_status == 0x5136u && outer_chnl.calls == 1 && inner_chnl.calls == 1);
        CHECK(g_nested_outer_seen == 1 && g_nested_inner_seen == 1 && g_nested_after_seen == 1);
        CHECK(g_nested_wnd_set_hr == G_S_OK && g_nested_wnd_ctrl_same);
        CHECK(g_nested_inner_cml_hr == G_S_OK && g_nested_inner_status == 0x5137u);
        CHECK(is_modal_pending(inner_chnl.block_hr1) && inner_chnl.saw_wake_immediately);
        CHECK(is_modal_pending(outer_chnl.block_hr1) && is_modal_pending(outer_chnl.block_hr2));
        CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);
    }

    {
        CtrlChannel chnl;
        init_channel(&chnl, MODE_REENTER_BLOCK, g_main_hwnd, tls, ctrl);
        g_reenter_outer_seen = 0;
        g_reenter_inner_seen = 0;
        g_reenter_inner_block_hr = G_E_FAIL;
        memset(rpc_msg, 0, sizeof(rpc_msg));
        rpc_status = 0;

        CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
        CHECK(rpc_status == 0x5139u && chnl.calls == 1);
        CHECK(is_modal_pending(chnl.block_hr1) && is_modal_pending(g_reenter_inner_block_hr));
        CHECK(chnl.saw_wake_immediately && g_reenter_outer_seen == 1 && g_reenter_inner_seen == 1);
        CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);
    }

    {
        CtrlChannel chnl;
        init_channel(&chnl, MODE_RECURSE_CAP, g_main_hwnd, tls, ctrl);
        g_recurse_depth = 0;
        g_recurse_limit_hr = G_S_OK;
        memset(rpc_msg, 0, sizeof(rpc_msg));
        rpc_status = 0;

        CHECK(pInternalCMLSendReceive(QS_ALLINPUT, rpc_msg, &rpc_status, &chnl) == G_S_OK);
        CHECK(rpc_status == 0x513Bu && chnl.calls == 1 && is_modal_pending(chnl.block_hr1));
        CHECK(g_recurse_limit_hr == G_E_UNEXPECTED && g_recurse_depth == 16);
        MSG drain;
        while (PeekMessageW(&drain, g_main_hwnd, G_WM_DDE_FIRST, G_WM_DDE_FIRST, PM_REMOVE)) {}
        CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);
    }

    // -----------------------------------------------------------------------
    // 7. Per-thread isolation, unbalanced STA thread exit, and reentrant
    //    CoUninitialize inside an active InternalCMLSendReceive loop.
    // -----------------------------------------------------------------------
    {
        StaPeerCtx peer;
        peer.main_ctrl = ctrl;
        peer.peer_ctrl = NULL;
        run_worker_expect_zero(sta_peer_worker_proc, &peer, &worker_exit);
        CHECK(worker_exit == 0u && peer.peer_ctrl != NULL && peer.peer_ctrl != ctrl);

        run_worker_expect_zero(sta_unbalanced_worker_proc, ctrl, &worker_exit);
        CHECK(worker_exit == 0u);

        UninitLoopCtx uctx;
        run_worker_expect_zero(sta_uninit_in_loop_worker_proc, &uctx, &worker_exit);
        CHECK(worker_exit == 0u && uctx.ok);

        // Main thread's STA call controller is completely untouched.
        CHECK(read_teb_ole_tls() == tls);
        CHECK(read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) == ctrl);
        CHECK(verify_call_ctrl_layout(ctrl, 1));
    }

    // -----------------------------------------------------------------------
    // 8. Cleanup and apartment re-initialization lifecycle on main thread.
    // -----------------------------------------------------------------------
    // Nested CoInitializeEx(STA) -> refcount 2 -> 1 preserves ctrl.
    CHECK(pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) == G_S_FALSE);
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_S_OK);
    CHECK(read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) == ctrl);
    pCoUninitialize();
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_S_OK);
    CHECK(read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) == ctrl);
    CHECK(verify_call_ctrl_layout(ctrl, 1));

    // Wrong-address CleanupTlsOleState is a no-op.
    pCleanupTlsOleState(tls + 1);
    CHECK(read_teb_ole_tls() == tls);
    CHECK(read_ptr(tls + G_OLETLS_OFF_CALL_CTRL) == ctrl);

    // CleanupTlsOleState(tls) while STA is still live clears ReservedForOle;
    // re-calling InternalSetAptCallCtrlOnTlsIfRequired succeeds and restores +0xb0.
    pCleanupTlsOleState(tls);
    CHECK(read_teb_ole_tls() == NULL);
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_S_OK);
    BYTE *tls2 = NULL;
    CHECK(pInternalTlsAllocData(&tls2) == G_S_OK && tls2 != NULL);
    BYTE *ctrl2 = read_ptr(tls2 + G_OLETLS_OFF_CALL_CTRL);
    CHECK(verify_call_ctrl_layout(ctrl2, 1));

    // Destroy window and perform final CoUninitialize -> clears +0xb0 and rejects.
    CHECK(DestroyWindow(g_main_hwnd));
    g_main_hwnd = NULL;
    g_main_tls = NULL;
    g_main_ctrl = NULL;

    pCoUninitialize();
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_E_UNEXPECTED);
    CHECK(pInternalOleModalLoopBlockFn() == G_E_UNEXPECTED);
    BYTE *tls_post = read_teb_ole_tls();
    if (tls_post != NULL) {
        CHECK(read_ptr(tls_post + G_OLETLS_OFF_CALL_CTRL) == NULL);
    }

    BYTE *tls3 = NULL;
    CHECK(pInternalTlsAllocData(&tls3) == G_S_OK && tls3 != NULL);
    CHECK(read_ptr(tls3 + G_OLETLS_OFF_CALL_CTRL) == NULL);
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_E_UNEXPECTED);
    CHECK(read_ptr(tls3 + G_OLETLS_OFF_CALL_CTRL) == NULL);

    // Re-enter as MTA -> CO_E_NOT_SUPPORTED with +0xb0 remaining NULL.
    CHECK(pCoInitializeEx(NULL, G_COINIT_MULTITHREADED) == G_S_OK);
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_CO_E_NOT_SUPPORTED);
    CHECK(read_ptr(tls3 + G_OLETLS_OFF_CALL_CTRL) == NULL);
    pCoUninitialize();
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_E_UNEXPECTED);

    // Re-enter as Classic STA -> +0xb0 starts NULL, then populates cleanly.
    CHECK(pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) == G_S_OK);
    CHECK(read_ptr(tls3 + G_OLETLS_OFF_CALL_CTRL) == NULL);
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_S_OK);
    BYTE *ctrl3 = read_ptr(tls3 + G_OLETLS_OFF_CALL_CTRL);
    CHECK(verify_call_ctrl_layout(ctrl3, 1));
    pCoUninitialize();
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_E_UNEXPECTED);
    tls_post = read_teb_ole_tls();
    if (tls_post != NULL) {
        CHECK(read_ptr(tls_post + G_OLETLS_OFF_CALL_CTRL) == NULL);
    }

    pCleanupTlsOleState(NULL);
    CHECK(read_teb_ole_tls() == NULL);
    CHECK(pInternalSetAptCallCtrlOnTlsIfRequired() == G_E_UNEXPECTED);
    CHECK(FreeLibrary(combase));

    puts("PASS zero_ctrl513");
    return 0;
}
