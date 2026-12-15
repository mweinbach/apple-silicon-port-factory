// Verified Win64 dynamic guest test for win32u palm-rejection delay-zone
// syscalls, matching USER32 private ordinal-only wrappers, and real guest
// touch/pen/gesture effects (win32u/palm294.rs):
//   - win32u!NtUserCreatePalmRejectionDelayZone
//   - win32u!NtUserDestroyPalmRejectionDelayZone
//   - user32!#2640 (-noname CreatePalmRejectionDelayZone)
//   - user32!#2641 (-noname CreatePalmRejectionDelayZoneWithViewportClipping)
//   - user32!#2645 (-noname DestroyPalmRejectionDelayZone)
//
// Retail Win64 evidence:
// - Windows 11 10.0.26100.863 win32kbase.sys + win32kbase.pdb:
//   - NtUserCreatePalmRejectionDelayZone (0x1c01d2810), SEH probes -> 87
//   - NtUserDestroyPalmRejectionDelayZone (0x1c01d3620)
//   - DelayZonePalmRejection::{AddDelayZoneToList, RemoveDelayZoneFromList,
//     CleanUpDelayZonesOnThreadExit, ProcessInput, HitTestRejectionRegion,
//     PalmRejectTimerProc, DispatchBufferedInputFrames, SuppressDeadzoneContacts}
// - Windows 11 10.0.26100.712 & 10.0.28000.1516 user32.dll + user32.pdb:
//   - #2640 CreatePalmRejectionDelayZone, #2641 WithViewportClipping, #2645 Destroy
//   - AddInputSinkToVisual (IID_IVisual, IID_IVisualInternal, vtable +0x48/+0x50)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef DUPLICATE_SAME_ACCESS
#define DUPLICATE_SAME_ACCESS 0x00000002u
#endif
#ifndef WS_EX_NOACTIVATE
#define WS_EX_NOACTIVATE 0x08000000u
#endif
#ifndef SW_SHOW
#define SW_SHOW 5
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif

#define PALM_S_OK           ((HRESULT)0x00000000L)
#define PALM_E_NOTIMPL      ((HRESULT)0x80004001L)
#define PALM_E_NOINTERFACE  ((HRESULT)0x80004002L)
#define PALM_E_POINTER      ((HRESULT)0x80004003L)
#define PALM_E_FAIL         ((HRESULT)0x80004005L)
#define PALM_E_ACCESSDENIED ((HRESULT)0x80070005L)
#define PALM_E_INVALIDARG   ((HRESULT)0x80070057L)

#define PALM_WM_GESTURE       0x0119u
#define PALM_WM_POINTERUPDATE 0x0245u
#define PALM_WM_POINTERDOWN   0x0246u
#define PALM_WM_POINTERUP     0x0247u
#define PALM_WM_POINTERENTER  0x0249u
#define PALM_WM_POINTERLEAVE  0x024Au

#define PALM_PT_TOUCH         2u
#define PALM_PT_PEN           3u
#define PALM_FEEDBACK_NONE    3u
#define PALM_PTI_SIZE         152u
#define PALM_GI_SIZE          56u
#define PALM_GC_SIZE          12u
#define PALM_SINK_V1_SIZE     0xe8u

#define PALM_PF_INRANGE       0x00000002u
#define PALM_PF_INCONTACT     0x00000004u
#define PALM_PF_DOWN          0x00010000u
#define PALM_PF_UPDATE        0x00020000u
#define PALM_PF_UP            0x00040000u

#define PALM_GID_BEGIN        1u
#define PALM_GID_END          2u
#define PALM_GID_PAN          4u
#define PALM_GF_BEGIN         0x00000001u
#define PALM_GF_END           0x00000004u

typedef LONG NTSTATUS;

typedef struct {
    uint32_t d1;
    uint16_t d2;
    uint16_t d3;
    uint8_t  d4[8];
} PalmGuid;

typedef struct {
    uint32_t dwID;
    uint32_t dwWant;
    uint32_t dwBlock;
} PalmGestureConfig;

typedef struct {
    uint32_t cbSize;
    uint32_t dwFlags;
    uint32_t dwID;
    uint32_t dwReserved;
    uint64_t hwndTarget;
    int16_t  ptsLocationX;
    int16_t  ptsLocationY;
    uint32_t dwInstanceID;
    uint32_t dwSequenceID;
    uint32_t pad0;
    uint64_t ullArguments;
    uint32_t cbExtraArgs;
    uint32_t pad1;
} PalmGestureInfo;

_Static_assert(sizeof(PalmGuid) == 16, "GUID wire size");
_Static_assert(sizeof(RECT) == 16, "RECT wire size");
_Static_assert(sizeof(PalmGestureConfig) == PALM_GC_SIZE, "GESTURECONFIG wire size");
_Static_assert(sizeof(PalmGestureInfo) == PALM_GI_SIZE, "GESTUREINFO wire size");

static const PalmGuid kIID_IVisual = {
    0x117e202du, 0xa859u, 0x4c89u,
    { 0x87u, 0x3bu, 0xc2u, 0xaau, 0x56u, 0x67u, 0x88u, 0xe3u }
};

static const PalmGuid kIID_IVisualInternal = {
    0x92179cc0u, 0xae1fu, 0x48bcu,
    { 0xa3u, 0x54u, 0x8fu, 0x7au, 0x88u, 0x00u, 0xf2u, 0xfbu }
};

typedef uint32_t (WINAPI *PFN_NtUserCreatePalmRejectionDelayZone)(HANDLE, const RECT *, HANDLE, const RECT *, BOOL);
typedef BOOL     (WINAPI *PFN_NtUserDestroyPalmRejectionDelayZone)(uint32_t);
typedef NTSTATUS (WINAPI *PFN_NtCreateCompositionInputSink)(const void *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtCloseCompositionInputSink)(HANDLE);

typedef HRESULT  (WINAPI *PFN_CreatePalmRejectionDelayZone)(void *, const RECT *, BOOL, uint32_t *);
typedef HRESULT  (WINAPI *PFN_CreatePalmRejectionDelayZoneWithViewportClipping)(void *, const RECT *, void *, const RECT *, BOOL, uint32_t *);
typedef HRESULT  (WINAPI *PFN_DestroyPalmRejectionDelayZone)(uint32_t);

typedef ATOM     (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT  (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *PFN_ShowWindow)(HWND, int);
typedef BOOL     (WINAPI *PFN_SetForegroundWindow)(HWND);
typedef BOOL     (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef BOOL     (WINAPI *PFN_GetMessageW)(LPMSG, HWND, UINT, UINT);
typedef HANDLE   (WINAPI *PFN_CreateSyntheticPointerDevice)(UINT32, UINT32, DWORD);
typedef void     (WINAPI *PFN_DestroySyntheticPointerDevice)(HANDLE);
typedef BOOL     (WINAPI *PFN_InjectSyntheticPointerInput)(HANDLE, const void *, UINT32);
typedef BOOL     (WINAPI *PFN_SetGestureConfig)(HWND, DWORD, UINT, const void *, UINT);
typedef BOOL     (WINAPI *PFN_GetGestureInfo)(HANDLE, void *);
typedef BOOL     (WINAPI *PFN_CloseGestureInfoHandle)(HANDLE);

static PFN_DefWindowProcW g_def_wndproc = NULL;

static LRESULT CALLBACK palm_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void build_touch_pti(unsigned char out[PALM_PTI_SIZE], uint32_t id, int32_t x, int32_t y, uint32_t flags) {
    memset(out, 0, PALM_PTI_SIZE);
    wr_u32(out, 0, PALM_PT_TOUCH);
    wr_u32(out, 8, PALM_PT_TOUCH);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 7u);
    wr_i32(out, 112, x - 2);
    wr_i32(out, 116, y - 2);
    wr_i32(out, 120, x + 2);
    wr_i32(out, 124, y + 2);
    wr_u32(out, 144, 90u);
    wr_u32(out, 148, 512u);
}

static void build_pen_pti(unsigned char out[PALM_PTI_SIZE], uint32_t id, int32_t x, int32_t y, uint32_t flags, uint32_t pressure) {
    memset(out, 0, PALM_PTI_SIZE);
    wr_u32(out, 0, PALM_PT_PEN);
    wr_u32(out, 8, PALM_PT_PEN);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, pressure);
}

static HANDLE make_window_sink(PFN_NtCreateCompositionInputSink fn_create, HWND hwnd) {
    unsigned char params[PALM_SINK_V1_SIZE];
    memset(params, 0, sizeof(params));
    wr_u32(params, 0x00, PALM_SINK_V1_SIZE);
    wr_u32(params, 0x08, 2u); // CIQ_WINDOW
    wr_u64(params, 0x10, (uint64_t)(uintptr_t)hwnd);
    HANDLE h = NULL;
    NTSTATUS st = fn_create(params, &h);
    return (st == 0) ? h : NULL;
}

typedef struct MockVisual MockVisual;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(MockVisual *, const PalmGuid *, void **);
    ULONG   (WINAPI *AddRef)(MockVisual *);
    ULONG   (WINAPI *Release)(MockVisual *);
    void   *slot3;
    void   *slot4;
    void   *slot5;
    void   *slot6;
    void   *slot7;
    void   *slot8;
    HRESULT (WINAPI *GetInputSink)(MockVisual *, HANDLE *);
    HRESULT (WINAPI *SetInputSink)(MockVisual *, HANDLE);
} MockVisualVtbl;

struct MockVisual {
    const MockVisualVtbl *vtbl;
    LONG    refs;
    int     accept_visual;
    int     accept_internal;
    HRESULT fail_set_sink;
    void   *corrupt_get_slot;
    HANDLE  sink;
    uint32_t get_calls;
    uint32_t set_calls;
};

static HRESULT WINAPI mv_qi(MockVisual *self, const PalmGuid *riid, void **out) {
    if (!riid || !out) {
        return PALM_E_INVALIDARG;
    }
    if ((memcmp(riid, &kIID_IVisual, sizeof(PalmGuid)) == 0 && self->accept_visual) ||
        (memcmp(riid, &kIID_IVisualInternal, sizeof(PalmGuid)) == 0 && self->accept_internal)) {
        InterlockedIncrement(&self->refs);
        *out = self;
        return PALM_S_OK;
    }
    *out = NULL;
    return PALM_E_NOINTERFACE;
}

static ULONG WINAPI mv_addref(MockVisual *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI mv_release(MockVisual *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI mv_get_sink(MockVisual *self, HANDLE *out_sink) {
    self->get_calls++;
    *out_sink = self->sink;
    return PALM_S_OK;
}

static HRESULT WINAPI mv_set_sink(MockVisual *self, HANDLE sink) {
    self->set_calls++;
    if (self->fail_set_sink < 0) {
        return self->fail_set_sink;
    }
    if (self->sink) {
        CloseHandle(self->sink);
        self->sink = NULL;
    }
    if (sink) {
        HANDLE dup = NULL;
        if (!DuplicateHandle(GetCurrentProcess(), sink, GetCurrentProcess(), &dup, 0, FALSE, DUPLICATE_SAME_ACCESS)) {
            return PALM_E_FAIL;
        }
        self->sink = dup;
    }
    if (self->corrupt_get_slot) {
        uintptr_t bad = (uintptr_t)self | (uintptr_t)1u;
        memcpy(self->corrupt_get_slot, &bad, sizeof(bad));
    }
    return PALM_S_OK;
}

static const MockVisualVtbl kMockVisualVtbl = {
    mv_qi, mv_addref, mv_release,
    NULL, NULL, NULL, NULL, NULL, NULL,
    mv_get_sink, mv_set_sink
};

static void init_mock_visual(MockVisual *v, HANDLE sink) {
    memset(v, 0, sizeof(*v));
    v->vtbl = &kMockVisualVtbl;
    v->refs = 1;
    v->accept_visual = 1;
    v->accept_internal = 1;
    v->fail_set_sink = PALM_S_OK;
    v->sink = sink;
}

typedef struct {
    PFN_NtUserCreatePalmRejectionDelayZone  fn_create;
    PFN_NtUserDestroyPalmRejectionDelayZone fn_destroy;
    uint32_t                                foreign_id;
    uint32_t                                worker_id;
    BOOL                                    foreign_destroy_res;
    DWORD                                   foreign_destroy_err;
} WorkerCtx;

static DWORD WINAPI worker_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    SetLastError(0x29400001u);
    ctx->foreign_destroy_res = ctx->fn_destroy(ctx->foreign_id);
    ctx->foreign_destroy_err = GetLastError();
    RECT r = { 0, 0, 50, 50 };
    ctx->worker_id = ctx->fn_create(NULL, &r, NULL, NULL, FALSE);
    return 0;
}

typedef struct {
    PFN_CreateWindowExW                    fn_create_win;
    PFN_ShowWindow                         fn_show_win;
    PFN_DestroyWindow                      fn_destroy_win;
    PFN_SetGestureConfig                   fn_set_gc;
    PFN_PeekMessageW                       fn_peek;
    PFN_GetMessageW                        fn_get;
    PFN_CloseGestureInfoHandle             fn_close_gi;
    PFN_NtCreateCompositionInputSink       fn_create_sink;
    PFN_NtCloseCompositionInputSink        fn_close_sink;
    PFN_NtUserCreatePalmRejectionDelayZone fn_create_zone;
    PFN_NtUserDestroyPalmRejectionDelayZone fn_destroy_zone;
    HINSTANCE                              hinst;
    LPCWSTR                                class_name;
    HANDLE                                 ready_evt;
    int                                    ok;
    int                                    gesture_count;
    DWORD                                  t_recv;
} WakeWorkerCtx;

static DWORD WINAPI wake_worker_proc(LPVOID param) {
    WakeWorkerCtx *ctx = (WakeWorkerCtx *)param;
    HWND hwnd = ctx->fn_create_win(
        0, ctx->class_name, L"Palm294Wake", WS_POPUP | WS_VISIBLE,
        120, 120, 260, 260, NULL, NULL, ctx->hinst, NULL);
    if (!hwnd) {
        SetEvent(ctx->ready_evt);
        return 1;
    }
    ctx->fn_show_win(hwnd, SW_SHOW);
    PalmGestureConfig gc = { PALM_GID_PAN, 0x06u, 0u };
    if (!ctx->fn_set_gc(hwnd, 0u, 1u, &gc, PALM_GC_SIZE)) {
        ctx->fn_destroy_win(hwnd);
        SetEvent(ctx->ready_evt);
        return 1;
    }
    HANDLE sink = make_window_sink(ctx->fn_create_sink, hwnd);
    if (!sink) {
        ctx->fn_destroy_win(hwnd);
        SetEvent(ctx->ready_evt);
        return 1;
    }
    RECT zrect = { 0, 0, 140, 140 };
    uint32_t zid = ctx->fn_create_zone(sink, &zrect, NULL, NULL, FALSE);
    if (zid == 0u) {
        ctx->fn_close_sink(sink);
        ctx->fn_destroy_win(hwnd);
        SetEvent(ctx->ready_evt);
        return 1;
    }
    MSG msg;
    while (ctx->fn_peek(&msg, hwnd, PALM_WM_GESTURE, PALM_WM_GESTURE, PM_REMOVE)) {
        ctx->fn_close_gi((HANDLE)(uintptr_t)msg.lParam);
    }
    SetEvent(ctx->ready_evt);

    BOOL got = ctx->fn_get(&msg, hwnd, PALM_WM_GESTURE, PALM_WM_GESTURE);
    ctx->t_recv = GetTickCount();
    if (got == TRUE && msg.message == PALM_WM_GESTURE) {
        ctx->ok = 1;
        ctx->gesture_count = 1;
        ctx->fn_close_gi((HANDLE)(uintptr_t)msg.lParam);
        while (ctx->fn_peek(&msg, hwnd, PALM_WM_GESTURE, PALM_WM_GESTURE, PM_REMOVE)) {
            ctx->gesture_count++;
            ctx->fn_close_gi((HANDLE)(uintptr_t)msg.lParam);
        }
    }

    ctx->fn_destroy_zone(zid);
    ctx->fn_close_sink(sink);
    ctx->fn_destroy_win(hwnd);
    return 0;
}

static int drain_gestures(
    PFN_PeekMessageW fn_peek,
    PFN_GetGestureInfo fn_get_gi,
    PFN_CloseGestureInfoHandle fn_close_gi,
    HWND hwnd,
    uint32_t *out_ids,
    uint32_t *out_flags,
    int max_out
) {
    MSG msg;
    int count = 0;
    while (fn_peek(&msg, hwnd, PALM_WM_GESTURE, PALM_WM_GESTURE, PM_REMOVE)) {
        PalmGestureInfo gi;
        memset(&gi, 0, sizeof(gi));
        gi.cbSize = PALM_GI_SIZE;
        if (!fn_get_gi((HANDLE)(uintptr_t)msg.lParam, &gi)) {
            return -1;
        }
        if (count < max_out) {
            out_ids[count] = gi.dwID;
            out_flags[count] = gi.dwFlags;
        }
        if (!fn_close_gi((HANDLE)(uintptr_t)msg.lParam)) {
            return -1;
        }
        count++;
    }
    return count;
}

static int drain_pointers(PFN_PeekMessageW fn_peek, HWND hwnd) {
    MSG msg;
    int count = 0;
    while (fn_peek(&msg, hwnd, PALM_WM_POINTERUPDATE, PALM_WM_POINTERLEAVE, PM_REMOVE)) {
        count++;
    }
    return count;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    BIND(w32u, NtUserCreatePalmRejectionDelayZone,  PFN_NtUserCreatePalmRejectionDelayZone);
    BIND(w32u, NtUserDestroyPalmRejectionDelayZone, PFN_NtUserDestroyPalmRejectionDelayZone);
    BIND(w32u, NtCreateCompositionInputSink,        PFN_NtCreateCompositionInputSink);
    BIND(w32u, NtCloseCompositionInputSink,         PFN_NtCloseCompositionInputSink);

    BIND_ORD(u32, 2640, pCreateDelayZone,         PFN_CreatePalmRejectionDelayZone);
    BIND_ORD(u32, 2641, pCreateDelayZoneClipped,  PFN_CreatePalmRejectionDelayZoneWithViewportClipping);
    BIND_ORD(u32, 2645, pDestroyDelayZone,        PFN_DestroyPalmRejectionDelayZone);

    // Retail user32 exports #2640/#2641/#2645 strictly -noname.
    CHECK(GetProcAddress(u32, "CreatePalmRejectionDelayZone") == NULL);
    CHECK(GetProcAddress(u32, "CreatePalmRejectionDelayZoneWithViewportClipping") == NULL);
    CHECK(GetProcAddress(u32, "DestroyPalmRejectionDelayZone") == NULL);

    BIND(u32, RegisterClassExW,              PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW,              PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW,               PFN_CreateWindowExW);
    BIND(u32, DestroyWindow,                 PFN_DestroyWindow);
    BIND(u32, DefWindowProcW,                PFN_DefWindowProcW);
    BIND(u32, ShowWindow,                    PFN_ShowWindow);
    BIND(u32, SetForegroundWindow,           PFN_SetForegroundWindow);
    BIND(u32, PeekMessageW,                  PFN_PeekMessageW);
    BIND(u32, GetMessageW,                   PFN_GetMessageW);
    BIND(u32, CreateSyntheticPointerDevice,  PFN_CreateSyntheticPointerDevice);
    BIND(u32, DestroySyntheticPointerDevice, PFN_DestroySyntheticPointerDevice);
    BIND(u32, InjectSyntheticPointerInput,   PFN_InjectSyntheticPointerInput);
    BIND(u32, SetGestureConfig,              PFN_SetGestureConfig);
    BIND(u32, GetGestureInfo,                PFN_GetGestureInfo);
    BIND(u32, CloseGestureInfoHandle,        PFN_CloseGestureInfoHandle);
    g_def_wndproc = pDefWindowProcW;

    // 1. Syscall validation, unaligned RECT wire layout, thread ownership & exit cleanup.
    {
        RECT r = { 10, 10, 80, 80 };
        SetLastError(0x1111u);
        CHECK(pNtUserCreatePalmRejectionDelayZone(NULL, NULL, NULL, NULL, FALSE) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        unsigned char v1[PALM_SINK_V1_SIZE];
        memset(v1, 0, sizeof(v1));
        wr_u32(v1, 0, PALM_SINK_V1_SIZE);
        HANDLE sink = NULL;
        CHECK(pNtCreateCompositionInputSink(v1, &sink) == 0 && sink != NULL);

        SetLastError(0x2222u);
        CHECK(pNtUserCreatePalmRejectionDelayZone(sink, &r, sink, NULL, FALSE) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0x3333u);
        CHECK(pNtUserCreatePalmRejectionDelayZone((HANDLE)(uintptr_t)0xdeadbeefu, &r, NULL, NULL, FALSE) == 0u);
        CHECK(GetLastError() == 0x3333u);

        // Unaligned RECT + ignored viewport_rect when viewport_input_sink == NULL.
        unsigned char unaligned[20];
        memset(unaligned, 0, sizeof(unaligned));
        wr_i32(unaligned, 1, 20);
        wr_i32(unaligned, 5, 30);
        wr_i32(unaligned, 9, 90);
        wr_i32(unaligned, 13, 100);
        SetLastError(0x4444u);
        uint32_t id = pNtUserCreatePalmRejectionDelayZone(
            sink, (const RECT *)(unaligned + 1), NULL, (const RECT *)(uintptr_t)0x1234u, FALSE);
        CHECK(id != 0u);
        CHECK(GetLastError() == 0x4444u);

        WorkerCtx wctx;
        memset(&wctx, 0, sizeof(wctx));
        wctx.fn_create = pNtUserCreatePalmRejectionDelayZone;
        wctx.fn_destroy = pNtUserDestroyPalmRejectionDelayZone;
        wctx.foreign_id = id;
        HANDLE th = CreateThread(NULL, 0, worker_proc, &wctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(wctx.foreign_destroy_res == FALSE);
        CHECK(wctx.foreign_destroy_err == 0x29400001u);
        CHECK(wctx.worker_id != 0u && wctx.worker_id != id);
        // Worker thread exited -> CleanUpDelayZonesOnThreadExit removed worker_id.
        CHECK(pNtUserDestroyPalmRejectionDelayZone(wctx.worker_id) == FALSE);

        SetLastError(0x5555u);
        CHECK(pNtUserDestroyPalmRejectionDelayZone(id) == TRUE);
        CHECK(GetLastError() == 0x5555u);
        CHECK(pNtUserDestroyPalmRejectionDelayZone(id) == FALSE);
        CHECK(GetLastError() == 0x5555u);
        CHECK(pNtCloseCompositionInputSink(sink) == 0);
    }

    // 2. USER32 #2640/#2641/#2645 COM wrapper protocol, validation & callback revalidation.
    {
        RECT r = { 40, 40, 100, 100 };
        unsigned char unaligned_zid[8];
        memset(unaligned_zid, 0xAA, sizeof(unaligned_zid));
        uint32_t seed = 0xCAFEBABEu;
        memcpy(unaligned_zid + 1, &seed, sizeof(seed));
        CHECK(pCreateDelayZone(NULL, &r, FALSE, (uint32_t *)(unaligned_zid + 1)) == PALM_E_INVALIDARG);
        uint32_t zid = 99u;
        memcpy(&zid, unaligned_zid + 1, sizeof(zid));
        CHECK(zid == 0u && unaligned_zid[0] == 0xAAu && unaligned_zid[5] == 0xAAu);

        zid = 77u;
        CHECK(pCreateDelayZoneClipped(NULL, &r, NULL, &r, FALSE, &zid) == PALM_E_INVALIDARG);
        CHECK(zid == 0u);

        // Invalid COM object pointer -> E_POINTER.
        zid = 66u;
        CHECK(pCreateDelayZone((void *)(uintptr_t)0xdeadbeefu, &r, FALSE, &zid) == PALM_E_POINTER);
        CHECK(zid == 0u);

        // Non-executable GetInputSink vtable slot -> E_POINTER.
        uint64_t stack_dummy = 0x90909090ULL;
        MockVisualVtbl bad_exec_vtbl = kMockVisualVtbl;
        uintptr_t bad_fn_addr = (uintptr_t)&stack_dummy;
        memcpy(&bad_exec_vtbl.GetInputSink, &bad_fn_addr, sizeof(bad_fn_addr));
        MockVisual mv;
        init_mock_visual(&mv, NULL);
        mv.vtbl = &bad_exec_vtbl;
        CHECK(pCreateDelayZone(&mv, &r, FALSE, &zid) == PALM_E_POINTER);
        CHECK(zid == 0u && mv.refs == 1);

        // Null GetInputSink vtable slot -> E_NOTIMPL.
        MockVisualVtbl null_slot_vtbl = kMockVisualVtbl;
        null_slot_vtbl.GetInputSink = NULL;
        init_mock_visual(&mv, NULL);
        mv.vtbl = &null_slot_vtbl;
        CHECK(pCreateDelayZone(&mv, &r, FALSE, &zid) == PALM_E_NOTIMPL);
        CHECK(zid == 0u && mv.refs == 1);

        // Callback revalidation: SetInputSink corrupts GetInputSink slot -> E_POINTER.
        MockVisualVtbl mut_vtbl = kMockVisualVtbl;
        init_mock_visual(&mv, NULL);
        mv.vtbl = &mut_vtbl;
        mv.corrupt_get_slot = &mut_vtbl.GetInputSink;
        CHECK(pCreateDelayZone(&mv, &r, FALSE, &zid) == PALM_E_POINTER);
        CHECK(zid == 0u && mv.refs == 1 && mv.get_calls == 1u && mv.set_calls == 1u && mv.sink != NULL);
        CloseHandle(mv.sink);

        init_mock_visual(&mv, NULL);
        mv.accept_visual = 0;
        zid = 88u;
        CHECK(pCreateDelayZone(&mv, &r, FALSE, &zid) == PALM_E_NOINTERFACE);
        CHECK(zid == 0u && mv.refs == 1);

        init_mock_visual(&mv, NULL);
        mv.accept_internal = 0;
        CHECK(pCreateDelayZone(&mv, &r, FALSE, &zid) == PALM_E_NOINTERFACE);
        CHECK(zid == 0u && mv.refs == 1);

        init_mock_visual(&mv, NULL);
        mv.fail_set_sink = PALM_E_ACCESSDENIED;
        CHECK(pCreateDelayZone(&mv, &r, FALSE, &zid) == PALM_E_ACCESSDENIED);
        CHECK(zid == 0u && mv.refs == 1 && mv.set_calls == 1u);

        // Null initial sink + unaligned out_zone_id -> allocates V1 sink, sets & re-gets.
        init_mock_visual(&mv, NULL);
        CHECK(pCreateDelayZone(&mv, &r, FALSE, (uint32_t *)(unaligned_zid + 1)) == PALM_S_OK);
        memcpy(&zid, unaligned_zid + 1, sizeof(zid));
        CHECK(zid != 0u && unaligned_zid[0] == 0xAAu && unaligned_zid[5] == 0xAAu);
        CHECK(mv.refs == 1 && mv.set_calls == 1u && mv.get_calls == 2u && mv.sink != NULL);
        CHECK(pDestroyDelayZone(zid) == PALM_S_OK);
        CHECK(pDestroyDelayZone(zid) == PALM_E_FAIL);
        CloseHandle(mv.sink);
    }

    // 3. Real guest touch/pen gesture effects with injected contacts.
    const wchar_t kClass[] = L"ZeroPalm294Wnd";
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = palm_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd = pCreateWindowExW(
        0, kClass, L"Palm294", WS_POPUP | WS_VISIBLE,
        20, 20, 700, 480, NULL, NULL, hinst, NULL);
    CHECK(hwnd != NULL);
    pShowWindow(hwnd, SW_SHOW);
    CHECK(pSetForegroundWindow(hwnd) == TRUE);

    // Enable single-finger GID_PAN gestures so injected touch frames emit WM_GESTURE.
    PalmGestureConfig gc = { PALM_GID_PAN, 0x06u, 0u };
    CHECK(pSetGestureConfig(hwnd, 0u, 1u, &gc, PALM_GC_SIZE) == TRUE);

    HANDLE touch_dev = pCreateSyntheticPointerDevice(PALM_PT_TOUCH, 2u, PALM_FEEDBACK_NONE);
    HANDLE pen_dev   = pCreateSyntheticPointerDevice(PALM_PT_PEN,   1u, PALM_FEEDBACK_NONE);
    CHECK(touch_dev != NULL && pen_dev != NULL);

    unsigned char pti[2 * PALM_PTI_SIZE];
    uint32_t g_ids[8];
    uint32_t g_flags[8];

    // 3a. Before any pen activity -> touch pan gesture arrives immediately.
    build_touch_pti(pti, 1u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 1u, 95, 95, PALM_PF_UPDATE | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 1u, 95, 95, PALM_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);

    int ng = drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8);
    CHECK(ng == 5);
    CHECK(g_ids[0] == PALM_GID_BEGIN && g_flags[0] == PALM_GF_BEGIN);
    CHECK(g_ids[1] == PALM_GID_PAN   && g_flags[1] == PALM_GF_BEGIN);
    CHECK(g_ids[2] == PALM_GID_PAN   && g_flags[2] == 0u);
    CHECK(g_ids[3] == PALM_GID_PAN   && g_flags[3] == PALM_GF_END);
    CHECK(g_ids[4] == PALM_GID_END   && g_flags[4] == PALM_GF_END);

    // 3b. Prime pen presence (pen DOWN + UP) so delay-zone palm rejection engages.
    build_pen_pti(pti, 10u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT, 512u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u) == TRUE);
    build_pen_pti(pti, 10u, 90, 90, PALM_PF_UP, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u) == TRUE);
    CHECK(drain_pointers(pPeekMessageW, hwnd) > 0);

    // Create delay zone via #2640 backed by a window-bound CompositionInputSink:
    // window origin (20, 20) + local rect {40, 40, 100, 100} -> screen {60, 60, 120, 120}.
    HANDLE win_sink = make_window_sink(pNtCreateCompositionInputSink, hwnd);
    CHECK(win_sink != NULL);
    MockVisual win_vis;
    init_mock_visual(&win_vis, win_sink);
    RECT local_zone = { 40, 40, 100, 100 };
    uint32_t zone_id = 0u;
    CHECK(pCreateDelayZone(&win_vis, &local_zone, TRUE, &zone_id) == PALM_S_OK);
    CHECK(zone_id != 0u && win_vis.set_calls == 0u);

    // 3c. Palm touch inside zone -> delayed, then SUPPRESSED when pen arrives!
    build_touch_pti(pti, 2u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 2u, 92, 92, PALM_PF_UPDATE | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 0);

    // Pen arrives within 175 ms -> suppresses buffered palm gesture!
    build_pen_pti(pti, 11u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT, 600u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u) == TRUE);
    CHECK(drain_pointers(pPeekMessageW, hwnd) > 0);
    // Palm lifts + pen lifts -> still ZERO WM_GESTURE ever emitted for rejected palm.
    build_touch_pti(pti, 2u, 92, 92, PALM_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_pen_pti(pti, 11u, 90, 90, PALM_PF_UP, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u) == TRUE);
    CHECK(drain_pointers(pPeekMessageW, hwnd) > 0);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 0);

    // 3d. Extended palm margin (y = 220, below bottom=120 within 250-DIP extension) also suppresses on pen.
    build_touch_pti(pti, 3u, 90, 220, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 0);
    build_pen_pti(pti, 12u, 90, 100, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT, 500u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 3u, 90, 220, PALM_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_pen_pti(pti, 12u, 90, 100, PALM_PF_UP, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u) == TRUE);
    CHECK(drain_pointers(pPeekMessageW, hwnd) > 0);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 0);

    // 3e. Intentional touch inside zone (NO pen arrives) -> buffered then flushed after 175 ms!
    build_touch_pti(pti, 4u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 4u, 96, 96, PALM_PF_UPDATE | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 4u, 96, 96, PALM_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 0);

    Sleep(210u);
    ng = drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8);
    CHECK(ng == 5);
    CHECK(g_ids[0] == PALM_GID_BEGIN && g_ids[1] == PALM_GID_PAN && g_ids[4] == PALM_GID_END);

    // 3f. Second touch contact OUTSIDE zone (640, 90) immediately cancels delay and flushes!
    build_touch_pti(pti, 5u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 0);
    build_touch_pti(pti, 5u, 90, 90, PALM_PF_UPDATE | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    build_touch_pti(pti + PALM_PTI_SIZE, 6u, 640, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 2u) == TRUE);
    // Flushed Frame 1's single-finger GID_BEGIN+GID_PAN immediately without sleeping!
    ng = drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8);
    CHECK(ng == 2 && g_ids[0] == PALM_GID_BEGIN && g_ids[1] == PALM_GID_PAN);
    drain_pointers(pPeekMessageW, hwnd);
    build_touch_pti(pti, 5u, 90, 90, PALM_PF_UP);
    build_touch_pti(pti + PALM_PTI_SIZE, 6u, 640, 90, PALM_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 2u) == TRUE);
    drain_pointers(pPeekMessageW, hwnd);

    // 3g. Destroy zone via #2645 -> touch at (90, 90) delivers immediately again.
    CHECK(pDestroyDelayZone(zone_id) == PALM_S_OK);
    build_touch_pti(pti, 7u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 7u, 90, 90, PALM_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    ng = drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8);
    CHECK(ng == 4 && g_ids[0] == PALM_GID_BEGIN && g_ids[3] == PALM_GID_END);

    // 3h. Viewport clipping via #2641: disjoint viewport disables delay; overlapping re-enables.
    MockVisual vp_vis;
    init_mock_visual(&vp_vis, NULL);
    RECT disjoint_vp = { 420, 420, 520, 520 };
    uint32_t clip_id = 0u;
    CHECK(pCreateDelayZoneClipped(&win_vis, &local_zone, &vp_vis, &disjoint_vp, FALSE, &clip_id) == PALM_S_OK);
    CHECK(clip_id != 0u);
    build_touch_pti(pti, 8u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 8u, 90, 90, PALM_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 4);
    CHECK(pDestroyDelayZone(clip_id) == PALM_S_OK);

    RECT overlap_vp = { 80, 80, 160, 160 };
    CHECK(pCreateDelayZoneClipped(&win_vis, &local_zone, &vp_vis, &overlap_vp, FALSE, &clip_id) == PALM_S_OK);
    build_touch_pti(pti, 9u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 0);
    build_pen_pti(pti, 13u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT, 512u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u) == TRUE);
    build_touch_pti(pti, 9u, 90, 90, PALM_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
    build_pen_pti(pti, 13u, 90, 90, PALM_PF_UP, 0u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, pti, 1u) == TRUE);
    drain_pointers(pPeekMessageW, hwnd);
    CHECK(drain_gestures(pPeekMessageW, pGetGestureInfo, pCloseGestureInfoHandle, hwnd, g_ids, g_flags, 8) == 0);
    CHECK(pDestroyDelayZone(clip_id) == PALM_S_OK);

    // Tear down primary window before testing destroyed-HWND revalidation and
    // cross-thread blocked GetMessageW wakeup without overlapping windows.
    if (vp_vis.sink) {
        CloseHandle(vp_vis.sink);
    }
    CHECK(pNtCloseCompositionInputSink(win_sink) == 0);
    CHECK(pDestroyWindow(hwnd) == TRUE);

    // 3i. Delayed HWND destruction revalidation: buffer a touch gesture, destroy
    // the window before 175 ms elapses, sleep past expiry, and verify zero delivery.
    {
        HWND hwnd_tmp = pCreateWindowExW(
            0, kClass, L"Palm294Tmp", WS_POPUP | WS_VISIBLE,
            40, 40, 220, 220, NULL, NULL, hinst, NULL);
        CHECK(hwnd_tmp != NULL);
        pShowWindow(hwnd_tmp, SW_SHOW);
        CHECK(pSetGestureConfig(hwnd_tmp, 0u, 1u, &gc, PALM_GC_SIZE) == TRUE);
        HANDLE tmp_sink = make_window_sink(pNtCreateCompositionInputSink, hwnd_tmp);
        CHECK(tmp_sink != NULL);
        RECT tmp_rect = { 0, 0, 120, 120 };
        uint32_t tmp_zone = pNtUserCreatePalmRejectionDelayZone(tmp_sink, &tmp_rect, NULL, NULL, FALSE);
        CHECK(tmp_zone != 0u);

        build_touch_pti(pti, 20u, 90, 90, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
        CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
        build_touch_pti(pti, 20u, 90, 90, PALM_PF_UP);
        CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);

        CHECK(pDestroyWindow(hwnd_tmp) == TRUE);
        CHECK(pNtUserDestroyPalmRejectionDelayZone(tmp_zone) == TRUE);
        CHECK(pNtCloseCompositionInputSink(tmp_sink) == 0);

        Sleep(210u);
        MSG msg;
        CHECK(pPeekMessageW(&msg, NULL, PALM_WM_GESTURE, PALM_WM_GESTURE, PM_REMOVE) == FALSE);
    }

    // 3j. Cross-thread blocked GetMessageW consumer wakes when delay deadline becomes earlier.
    {
        HANDLE ready_evt = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ready_evt != NULL);
        WakeWorkerCtx wctx;
        memset(&wctx, 0, sizeof(wctx));
        wctx.fn_create_win = pCreateWindowExW;
        wctx.fn_show_win = pShowWindow;
        wctx.fn_destroy_win = pDestroyWindow;
        wctx.fn_set_gc = pSetGestureConfig;
        wctx.fn_peek = pPeekMessageW;
        wctx.fn_get = pGetMessageW;
        wctx.fn_close_gi = pCloseGestureInfoHandle;
        wctx.fn_create_sink = pNtCreateCompositionInputSink;
        wctx.fn_close_sink = pNtCloseCompositionInputSink;
        wctx.fn_create_zone = pNtUserCreatePalmRejectionDelayZone;
        wctx.fn_destroy_zone = pNtUserDestroyPalmRejectionDelayZone;
        wctx.hinst = hinst;
        wctx.class_name = kClass;
        wctx.ready_evt = ready_evt;

        HANDLE th = CreateThread(NULL, 0, wake_worker_proc, &wctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(ready_evt, 5000u) == WAIT_OBJECT_0);
        Sleep(30u);

        DWORD t0 = GetTickCount();
        build_touch_pti(pti, 21u, 160, 160, PALM_PF_DOWN | PALM_PF_INRANGE | PALM_PF_INCONTACT);
        CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);
        build_touch_pti(pti, 21u, 160, 160, PALM_PF_UP);
        CHECK(pInjectSyntheticPointerInput(touch_dev, pti, 1u) == TRUE);

        CHECK(WaitForSingleObject(th, 3000u) == WAIT_OBJECT_0);
        DWORD elapsed = wctx.t_recv - t0;
        CHECK(wctx.ok == 1);
        CHECK(wctx.gesture_count == 4);
        CHECK(elapsed >= 140u && elapsed < 2900u);
        CloseHandle(th);
        CloseHandle(ready_evt);
    }

    // Cleanup.
    pDestroySyntheticPointerDevice(pen_dev);
    pDestroySyntheticPointerDevice(touch_dev);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_palm294");
    return 0;
}
