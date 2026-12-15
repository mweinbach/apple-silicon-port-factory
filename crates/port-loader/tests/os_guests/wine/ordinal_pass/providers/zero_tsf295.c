// Verified Win64 dynamic guest test for TSF event state and end-to-end
// current-thread focus consumption (win32u/tsf295.rs):
//   - win32u!NtUserSetTSFEventState
//   - user32!#2634 (-noname SetTSFEventState)
//   - imm32!CtfImmNotify (internal TF_Notify consumer; not Wine-exported)
//
// Retail Win64 evidence:
// - Windows 10 10.0.19041.329 (_SetTSFEventState 0x12a5c0, TSFRangeFromEvent
//   0x658c/0x160ec8, xxxDoLocalTSFWork 0x6328, fnHkINLPNOTIFYSTRUCT 0x6660),
//   Windows 11 10.0.22000.194 (NtUserSetTSFEventState 0x200590, syscall 0x1562),
//   Windows 11 10.0.26100.863 (NtUserSetTSFEventState 0x2a68d0, syscall 0x156e,
//   zzzInputFocusReceivedWindowEvent 0xcfe88 -> 0x80000002,
//   zzzInputFocusLostWindowEvent 0xf70c4 -> 0x80000003).
// - Retail user32.dll (10.0.26100.712 / 10.0.28000.1516):
//   - #2634 (-noname SetTSFEventState) tail-jumps to win32u!NtUserSetTSFEventState.
//   - IsThreadTSFEventAware (0x94110): valid mask 0x1703, invalid mask 0xFFFFE8FC.
// - Retail imm32.dll (10.0.26100.1150) CtfImmNotify (0x9390) -> msctf!TF_Notify
//   (10.0.26100.863 0x29d00, WinEvent path 0x2ac70..0x2acc0 -> CThreadInputMgr
//   focus received 0x5cef3 / focus lost 0x5cf5f).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress((mod), MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#define TSF_RANGE_GLOBAL_0       0x0001u
#define TSF_RANGE_GLOBAL_1       0x0002u
#define TSF_RANGE_LOCAL_0        0x0100u
#define TSF_RANGE_LOCAL_FOCUS    0x0200u
#define TSF_RANGE_LOCAL_2        0x0400u
#define TSF_RANGE_LOCAL_MODAL    0x1000u
#define TSF_VALID_MASK           0x1703u

#define EVENT_TSF_FOCUS_RECEIVED 0x80000002u
#define EVENT_TSF_FOCUS_LOST     0x80000003u

#ifndef WM_SETFOCUS
#define WM_SETFOCUS 0x0007u
#endif

typedef BOOL    (WINAPI *PFN_SetTSFEventState)(DWORD);
typedef BOOL    (WINAPI *PFN_CtfImmNotify)(DWORD, WPARAM, LPARAM);
typedef HRESULT (WINAPI *PFN_TF_CreateThreadMgr)(void **);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_SetFocus)(HWND);
typedef HWND    (WINAPI *PFN_GetFocus)(void);

typedef struct {
    uint32_t d1;
    uint16_t d2;
    uint16_t d3;
    uint8_t  d4[8];
} TestGuid;

static const TestGuid GUID_IUNKNOWN = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const TestGuid GUID_ITFSOURCE = {
    0x4EA48A35u, 0x60AEu, 0x446Fu, {0x8F, 0xD6, 0xE6, 0xA8, 0xD8, 0x24, 0x59, 0xF7}
};
static const TestGuid GUID_ITFTHREADMGREVENTSINK = {
    0xAA80E80Eu, 0x2021u, 0x11D2u, {0x93, 0xE0, 0x00, 0x60, 0xB0, 0x67, 0xB8, 0x6E}
};

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Activate)(void *, DWORD *);
    HRESULT (WINAPI *Deactivate)(void *);
    HRESULT (WINAPI *CreateDocumentMgr)(void *, void **);
    HRESULT (WINAPI *EnumDocumentMgrs)(void *, void **);
    HRESULT (WINAPI *GetFocus)(void *, void **);
    HRESULT (WINAPI *SetFocus)(void *, void *);
    HRESULT (WINAPI *AssociateFocus)(void *, HWND, void *, void **);
    HRESULT (WINAPI *IsThreadFocus)(void *, BOOL *);
    HRESULT (WINAPI *GetFunctionProvider)(void *, const void *, void **);
    HRESULT (WINAPI *EnumFunctionProviders)(void *, void **);
    HRESULT (WINAPI *GetGlobalCompartment)(void *, void **);
    HRESULT (WINAPI *ActivateEx)(void *, DWORD *, DWORD);
    HRESULT (WINAPI *GetActiveFlags)(void *, DWORD *);
} TfThreadMgrExVtbl;
_Static_assert(sizeof(TfThreadMgrExVtbl) == 16 * sizeof(void *), "ITfThreadMgrEx vtable size");

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *AdviseSink)(void *, const void *, void *, DWORD *);
    HRESULT (WINAPI *UnadviseSink)(void *, DWORD);
} TfSourceVtbl;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
} UnknownVtbl;

typedef struct FocusSink FocusSink;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(FocusSink *, const void *, void **);
    ULONG   (WINAPI *AddRef)(FocusSink *);
    ULONG   (WINAPI *Release)(FocusSink *);
    HRESULT (WINAPI *OnInitDocumentMgr)(FocusSink *, void *);
    HRESULT (WINAPI *OnUninitDocumentMgr)(FocusSink *, void *);
    HRESULT (WINAPI *OnSetFocus)(FocusSink *, void *, void *);
    HRESULT (WINAPI *OnPushContext)(FocusSink *, void *);
    HRESULT (WINAPI *OnPopContext)(FocusSink *, void *);
} FocusSinkVtbl;

struct FocusSink {
    const FocusSinkVtbl *vtbl;
    volatile LONG        refs;
    volatile LONG        focus_calls;
    void                *last_focus;
    void                *last_prev;
    int                  clear_tsf_in_sink;
    PFN_SetTSFEventState fn_set_tsf;
};

static int guid_eq(const void *a, const TestGuid *b) {
    return a != NULL && memcmp(a, b, sizeof(TestGuid)) == 0;
}

static HRESULT WINAPI sink_qi(FocusSink *self, const void *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_INVALIDARG;
    if (guid_eq(riid, &GUID_IUNKNOWN) || guid_eq(riid, &GUID_ITFTHREADMGREVENTSINK)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI sink_add_ref(FocusSink *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI sink_release(FocusSink *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI sink_noop(FocusSink *self, void *arg) {
    (void)self;
    (void)arg;
    return S_OK;
}

static HRESULT WINAPI sink_on_set_focus(FocusSink *self, void *pdim_focus, void *pdim_prev) {
    InterlockedIncrement(&self->focus_calls);
    self->last_focus = pdim_focus;
    self->last_prev = pdim_prev;
    if (self->clear_tsf_in_sink && self->fn_set_tsf) {
        self->clear_tsf_in_sink = 0;
        self->fn_set_tsf(0u);
    }
    return S_OK;
}

static const FocusSinkVtbl g_sink_vtbl = {
    sink_qi,
    sink_add_ref,
    sink_release,
    sink_noop,
    sink_noop,
    sink_on_set_focus,
    sink_noop,
    sink_noop,
};

static PFN_DefWindowProcW   g_def_wndproc = NULL;
static PFN_SetTSFEventState g_set_tsf = NULL;
static PFN_SetFocus         g_set_focus = NULL;
static HWND                 g_reent_trigger = NULL;
static HWND                 g_reent_redirect = NULL;
static int                  g_reent_mode = 0;

static LRESULT CALLBACK tsf_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SETFOCUS && hwnd == g_reent_trigger && g_reent_mode != 0) {
        int mode = g_reent_mode;
        g_reent_mode = 0;
        if (mode == 1 && g_set_tsf) {
            g_set_tsf(0u);
        } else if (mode == 2 && g_set_focus && g_reent_redirect) {
            g_set_focus(g_reent_redirect);
        }
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static void release_com(void *obj) {
    if (obj) {
        const UnknownVtbl *vt = *(const UnknownVtbl *const *)obj;
        vt->Release(obj);
    }
}

static void *get_tm_focus(void *tm, const TfThreadMgrExVtbl *vt) {
    void *f = (void *)(uintptr_t)0x1u;
    if (vt->GetFocus(tm, &f) != S_OK) {
        return (void *)(uintptr_t)0x2u;
    }
    if (f) {
        release_com(f);
    }
    return f;
}

static void write_notify_bytes(unsigned char *dst, HWND hwnd, DWORD tid, int64_t id_obj, int64_t id_child, DWORD ts) {
    uint64_t h = (uint64_t)(uintptr_t)hwnd;
    uint32_t zero = 0u;
    memcpy(dst + 0x00, &h, 8);
    memcpy(dst + 0x08, &tid, 4);
    memcpy(dst + 0x0c, &zero, 4);
    memcpy(dst + 0x10, &id_obj, 8);
    memcpy(dst + 0x18, &id_child, 8);
    memcpy(dst + 0x20, &ts, 4);
}

typedef struct {
    PFN_CreateWindowExW  fn_create;
    PFN_DestroyWindow    fn_destroy;
    PFN_SetTSFEventState fn_set_tsf;
    HINSTANCE            hinst;
    const wchar_t       *cls;
    HANDLE               ev_ready;
    HANDLE               ev_finish;
    HWND                 worker_hwnd;
    DWORD                worker_tid;
    int                  failed;
} WorkerCtx;

static DWORD WINAPI worker_thread_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->failed = 0;
    ctx->worker_tid = GetCurrentThreadId();
    HWND w = ctx->fn_create(0, ctx->cls, NULL, WS_POPUP, 0, 0, 32, 32, NULL, NULL, ctx->hinst, NULL);
    if (!w) {
        ctx->failed = 1;
        SetEvent(ctx->ev_ready);
        return 1u;
    }
    ctx->worker_hwnd = w;
    // Mutate worker TSF state (including invalid bits and zero); must not leak to main thread.
    SetLastError(0x24681357u);
    if (ctx->fn_set_tsf(0xFFFFFFFFu) != TRUE || GetLastError() != 0x24681357u) {
        ctx->failed = 2;
    }
    if (ctx->fn_set_tsf(0u) != TRUE || GetLastError() != 0x24681357u) {
        ctx->failed = 3;
    }
    SetEvent(ctx->ev_ready);
    WaitForSingleObject(ctx->ev_finish, 5000u);
    ctx->fn_destroy(w);
    return 0u;
}

int main(void) {
    HMODULE k32   = GetModuleHandleA("kernel32.dll");
    HMODULE w32u  = LoadLibraryA("win32u.dll");
    HMODULE u32   = LoadLibraryA("user32.dll");
    HMODULE imm32 = LoadLibraryA("imm32.dll");
    HMODULE msctf = LoadLibraryA("msctf.dll");
    CHECK(k32 && w32u && u32 && imm32 && msctf);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32)
          && is_port_builtin(imm32) && is_port_builtin(msctf));

    // 1. Export resolution: win32u named syscall, user32 -noname #2634, imm32 bridge.
    //    TF_Notify is not Wine-declared and stays internal (not exported from msctf.dll).
    BIND(w32u, NtUserSetTSFEventState, PFN_SetTSFEventState);
    BIND_ORD(u32, 2634, pUser32SetTSFEventState, PFN_SetTSFEventState);
    CHECK(GetProcAddress(u32, "SetTSFEventState") == NULL);
    BIND(imm32, CtfImmNotify, PFN_CtfImmNotify);
    CHECK(GetProcAddress(msctf, "TF_Notify") == NULL);
    BIND(msctf, TF_CreateThreadMgr, PFN_TF_CreateThreadMgr);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SetFocus, PFN_SetFocus);
    BIND(u32, GetFocus, PFN_GetFocus);

    g_def_wndproc = pDefWindowProcW;
    g_set_tsf = pNtUserSetTSFEventState;
    g_set_focus = pSetFocus;

    // 2. LastError preservation across valid, zero, and invalid mask values.
    const DWORD sentinel = 0x13572468u;
    SetLastError(sentinel);
    CHECK(pNtUserSetTSFEventState(0u) == TRUE);
    CHECK(GetLastError() == sentinel);
    CHECK(pUser32SetTSFEventState(TSF_RANGE_LOCAL_FOCUS) == TRUE);
    CHECK(GetLastError() == sentinel);
    CHECK(pNtUserSetTSFEventState(TSF_VALID_MASK) == TRUE);
    CHECK(GetLastError() == sentinel);
    CHECK(pUser32SetTSFEventState(0xFFFFFFFFu) == TRUE);
    CHECK(GetLastError() == sentinel);
    CHECK(pNtUserSetTSFEventState(0u) == TRUE);
    CHECK(GetLastError() == sentinel);

    // 3. Register window class and create two focusable windows + TSF ThreadMgr & DocumentMgrs.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *cls = L"zero_tsf295_focus_cls";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = tsf_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = cls;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND w1 = pCreateWindowExW(0, cls, L"w1", WS_POPUP | WS_VISIBLE, 10, 10, 64, 64, NULL, NULL, hinst, NULL);
    HWND w2 = pCreateWindowExW(0, cls, L"w2", WS_POPUP | WS_VISIBLE, 90, 10, 64, 64, NULL, NULL, hinst, NULL);
    HWND w_unassoc = pCreateWindowExW(0, cls, L"w3", WS_POPUP | WS_VISIBLE, 170, 10, 64, 64, NULL, NULL, hinst, NULL);
    CHECK(w1 != NULL && w2 != NULL && w_unassoc != NULL);
    pSetFocus(NULL);

    void *tm = NULL;
    CHECK(pTF_CreateThreadMgr(&tm) == S_OK && tm != NULL);
    const TfThreadMgrExVtbl *tm_vt = *(const TfThreadMgrExVtbl *const *)tm;

    DWORD cid = 0u;
    CHECK(tm_vt->Activate(tm, &cid) == S_OK && cid != 0u);

    void *src = NULL;
    CHECK(tm_vt->QueryInterface(tm, &GUID_ITFSOURCE, &src) == S_OK && src != NULL);
    const TfSourceVtbl *src_vt = *(const TfSourceVtbl *const *)src;

    FocusSink sink;
    memset(&sink, 0, sizeof(sink));
    sink.vtbl = &g_sink_vtbl;
    sink.refs = 1;
    sink.fn_set_tsf = pNtUserSetTSFEventState;

    DWORD cookie = 0u;
    CHECK(src_vt->AdviseSink(src, &GUID_ITFTHREADMGREVENTSINK, &sink, &cookie) == S_OK);
    CHECK(cookie != 0u);

    void *dm1 = NULL;
    void *dm2 = NULL;
    CHECK(tm_vt->CreateDocumentMgr(tm, &dm1) == S_OK && dm1 != NULL);
    CHECK(tm_vt->CreateDocumentMgr(tm, &dm2) == S_OK && dm2 != NULL);

    void *prev_assoc = (void *)(uintptr_t)0x1u;
    CHECK(tm_vt->AssociateFocus(tm, w1, dm1, &prev_assoc) == S_OK && prev_assoc == NULL);
    prev_assoc = (void *)(uintptr_t)0x1u;
    CHECK(tm_vt->AssociateFocus(tm, w2, dm2, &prev_assoc) == S_OK && prev_assoc == NULL);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 0);

    // 4. Positive end-to-end: Activate enabled TSF focus awareness (0x1200), so
    //    SetFocus(w1) -> SetFocus(w2) drives ThreadMgr focus and OnSetFocus.
    pSetFocus(w1);
    CHECK(pGetFocus() == w1);
    CHECK(get_tm_focus(tm, tm_vt) == dm1);
    CHECK(sink.focus_calls == 1 && sink.last_focus == dm1 && sink.last_prev == NULL);

    pSetFocus(w2);
    CHECK(pGetFocus() == w2);
    CHECK(get_tm_focus(tm, tm_vt) == dm2);
    CHECK(sink.focus_calls == 2 && sink.last_focus == dm2 && sink.last_prev == dm1);

    // 5. Negative mask gating: 0, wrong valid bits, and invalid bits in 0xFFFFE8FC suppress delivery.
    CHECK(pNtUserSetTSFEventState(0u) == TRUE);
    pSetFocus(w1);
    CHECK(pGetFocus() == w1);
    CHECK(get_tm_focus(tm, tm_vt) == dm2);
    CHECK(sink.focus_calls == 2);

    const DWORD wrong_masks[] = {
        TSF_RANGE_LOCAL_0,
        TSF_RANGE_LOCAL_2,
        TSF_RANGE_LOCAL_MODAL,
        TSF_RANGE_GLOBAL_0,
        TSF_RANGE_GLOBAL_1,
        TSF_RANGE_LOCAL_FOCUS | 0x0004u,
        TSF_RANGE_LOCAL_FOCUS | 0x80000000u,
    };
    for (size_t i = 0; i < sizeof(wrong_masks) / sizeof(wrong_masks[0]); ++i) {
        CHECK(pNtUserSetTSFEventState(wrong_masks[i]) == TRUE);
        pSetFocus((i & 1u) == 0u ? w2 : w1);
        CHECK(get_tm_focus(tm, tm_vt) == dm2);
        CHECK(sink.focus_calls == 2);
    }

    // 6. Re-enable via USER32 #2634 (0x0200): SetFocus restores end-to-end delivery.
    pSetFocus(w2);
    CHECK(pUser32SetTSFEventState(TSF_RANGE_LOCAL_FOCUS) == TRUE);
    pSetFocus(w1);
    CHECK(get_tm_focus(tm, tm_vt) == dm1);
    CHECK(sink.focus_calls == 3 && sink.last_focus == dm1 && sink.last_prev == dm2);

    // Focusing an unassociated window clears ThreadMgr focus to NULL.
    pSetFocus(w_unassoc);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 4 && sink.last_focus == NULL && sink.last_prev == dm1);

    // Focus back to w1, then SetFocus(NULL) emits EVENT_TSF_FOCUS_LOST (0x80000003).
    pSetFocus(w1);
    CHECK(get_tm_focus(tm, tm_vt) == dm1);
    CHECK(sink.focus_calls == 5 && sink.last_focus == dm1 && sink.last_prev == NULL);

    pSetFocus(NULL);
    CHECK(pGetFocus() == NULL);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 6 && sink.last_focus == NULL && sink.last_prev == dm1);

    // 7. Checked unaligned guest memory via direct CtfImmNotify at exact page boundary.
    unsigned char *pages = (unsigned char *)VirtualAlloc(NULL, 0x8000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + 0x4000u, 0x4000u, PAGE_NOACCESS, &old_prot) == TRUE);

    // 7a. Truncated buffer (only 32 bytes readable < 0x24 = 36): must reject cleanly without crash.
    unsigned char *trunc_ptr = pages + 0x4000u - 32u;
    uint64_t h_w2 = (uint64_t)(uintptr_t)w2;
    DWORD cur_tid = GetCurrentThreadId();
    memcpy(trunc_ptr + 0x00, &h_w2, 8);
    memcpy(trunc_ptr + 0x08, &cur_tid, 4);
    CHECK(pCtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0u, (LPARAM)(uintptr_t)trunc_ptr) == FALSE);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 6);

    // 7b. Unaligned (+3 / odd) valid buffer at page boundary (37 bytes readable >= 0x24):
    //     direct CtfImmNotify(0x80000002) drives focus to dm2; CtfImmNotify(0x80000003) clears it.
    unsigned char *unaligned_ptr = pages + 0x4000u - 37u;
    CHECK(((uintptr_t)unaligned_ptr & 1u) == 1u);
    write_notify_bytes(unaligned_ptr, w2, cur_tid, 0, 0, 42u);
    CHECK(pCtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0u, (LPARAM)(uintptr_t)unaligned_ptr) == FALSE);
    CHECK(get_tm_focus(tm, tm_vt) == dm2);
    CHECK(sink.focus_calls == 7 && sink.last_focus == dm2 && sink.last_prev == NULL);

    CHECK(pCtfImmNotify(EVENT_TSF_FOCUS_LOST, 0u, (LPARAM)(uintptr_t)unaligned_ptr) == FALSE);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 8 && sink.last_focus == NULL && sink.last_prev == dm2);

    // 7c. NULL, bogus address, hook HIWORD, and foreign idThread are rejected safely.
    CHECK(pCtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0u, 0) == FALSE);
    CHECK(pCtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0u, (LPARAM)0x1000) == FALSE);
    CHECK(pCtfImmNotify(0x00030000u, 0u, (LPARAM)(uintptr_t)unaligned_ptr) == FALSE);
    write_notify_bytes(unaligned_ptr, w1, cur_tid + 777u, 0, 0, 43u);
    CHECK(pCtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0u, (LPARAM)(uintptr_t)unaligned_ptr) == FALSE);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 8);

    // 8. Callback revalidation inside WM_SETFOCUS and inside OnSetFocus sink.
    // 8a. WM_SETFOCUS clears TSF state to 0 -> focus transition must NOT be delivered.
    g_reent_trigger = w1;
    g_reent_mode = 1;
    pSetFocus(w1);
    CHECK(pGetFocus() == w1);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 8);

    // 8b. Re-enable via #2634; WM_SETFOCUS redirects w1 -> w2 -> ThreadMgr settles on dm2 without stale dm1.
    pSetFocus(NULL);
    CHECK(pUser32SetTSFEventState(TSF_RANGE_LOCAL_FOCUS) == TRUE);
    g_reent_trigger = w1;
    g_reent_redirect = w2;
    g_reent_mode = 2;
    pSetFocus(w1);
    CHECK(pGetFocus() == w2);
    CHECK(get_tm_focus(tm, tm_vt) == dm2);
    CHECK(sink.focus_calls == 9 && sink.last_focus == dm2 && sink.last_prev == NULL);

    // 8c. Reentrant OnSetFocus sink clears TSF state -> subsequent SetFocus(w2) is suppressed.
    sink.clear_tsf_in_sink = 1;
    pSetFocus(w1);
    CHECK(get_tm_focus(tm, tm_vt) == dm1);
    CHECK(sink.focus_calls == 10 && sink.last_focus == dm1 && sink.last_prev == dm2);
    pSetFocus(w2);
    CHECK(get_tm_focus(tm, tm_vt) == dm1);
    CHECK(sink.focus_calls == 10);

    // 9. Thread isolation & foreign-thread HWND rejection.
    CHECK(pNtUserSetTSFEventState(TSF_RANGE_LOCAL_FOCUS) == TRUE);
    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn_create = pCreateWindowExW;
    wctx.fn_destroy = pDestroyWindow;
    wctx.fn_set_tsf = pNtUserSetTSFEventState;
    wctx.hinst = hinst;
    wctx.cls = cls;
    wctx.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_finish = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(wctx.ev_ready && wctx.ev_finish);

    HANDLE th = CreateThread(NULL, 0u, worker_thread_proc, &wctx, 0u, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(wctx.ev_ready, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.worker_hwnd != NULL);

    // Foreign-thread HWND must be ignored by main thread's CtfImmNotify.
    write_notify_bytes(unaligned_ptr, wctx.worker_hwnd, cur_tid, 0, 0, 44u);
    CHECK(pCtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0u, (LPARAM)(uintptr_t)unaligned_ptr) == FALSE);
    CHECK(get_tm_focus(tm, tm_vt) == dm1);
    CHECK(sink.focus_calls == 10);

    SetEvent(wctx.ev_finish);
    CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
    CloseHandle(th);
    CloseHandle(wctx.ev_finish);
    CloseHandle(wctx.ev_ready);

    // Main thread's TSF state survived worker mutations and teardown.
    pSetFocus(w1);
    pSetFocus(w2);
    CHECK(get_tm_focus(tm, tm_vt) == dm2);
    CHECK(sink.focus_calls == 11 && sink.last_focus == dm2 && sink.last_prev == dm1);

    // 10. Deactivated ThreadMgr ignores direct CtfImmNotify even if 0x0200 is re-armed.
    CHECK(tm_vt->Deactivate(tm) == S_OK);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 12 && sink.last_focus == NULL && sink.last_prev == dm2);

    CHECK(pNtUserSetTSFEventState(TSF_RANGE_LOCAL_FOCUS) == TRUE);
    write_notify_bytes(unaligned_ptr, w1, cur_tid, 0, 0, 45u);
    CHECK(pCtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0u, (LPARAM)(uintptr_t)unaligned_ptr) == FALSE);
    CHECK(get_tm_focus(tm, tm_vt) == NULL);
    CHECK(sink.focus_calls == 12);

    // Cleanup.
    CHECK(pNtUserSetTSFEventState(0u) == TRUE);
    CHECK(src_vt->UnadviseSink(src, cookie) == S_OK);
    CHECK(sink.refs == 1);
    release_com(dm2);
    release_com(dm1);
    release_com(src);
    release_com(tm);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE) == TRUE);
    CHECK(pDestroyWindow(w_unassoc) == TRUE);
    CHECK(pDestroyWindow(w2) == TRUE);
    CHECK(pDestroyWindow(w1) == TRUE);
    CHECK(pUnregisterClassW(cls, hinst) == TRUE);

    puts("PASS zero_tsf295");
    return 0;
}
