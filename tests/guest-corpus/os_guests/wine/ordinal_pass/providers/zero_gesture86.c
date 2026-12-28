// Verified Win64 dynamic guest test for win32u gesture injection and inertia
// reporting syscalls backed by win32u/gesture86.rs and
// user32/input/touch/legacy.rs:
// - NtUserInjectGesture
// - NtUserReportInertia
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef ERROR_INVALID_ADDRESS
#define ERROR_INVALID_ADDRESS 487u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

#define G86_WM_GESTURE          0x0119u
#define G86_GESTUREINFO_SIZE    0x38u
#define G86_INERTIA_INFO_SIZE   0x0Cu
#define G86_INERTIA_MOD_SIZE    0x28u
#define G86_GID_ZOOM            3u
#define G86_GID_PAN             4u
#define G86_GF_BEGIN            1u

#define G86_INERTIA_START       1u
#define G86_INERTIA_END         2u
#define G86_INERTIA_DWM_GLOBAL  4u

typedef BOOL    (WINAPI *InjectGestureFn)(HWND, UINT32, uintptr_t, const void *, const void *);
typedef BOOL    (WINAPI *ReportInertiaFn)(uint64_t, UINT32, HWND, const void *, const void *, const void *);
typedef BOOL    (WINAPI *GetGestureInfoFn)(uintptr_t, void *);
typedef BOOL    (WINAPI *GetGestureExtArgsFn)(uintptr_t, UINT32, void *);
typedef BOOL    (WINAPI *CloseGestureInfoHandleFn)(uintptr_t);

typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PeekMsgWFn)(LPMSG, HWND, UINT, UINT, UINT);
typedef HWND    (WINAPI *GetDesktopWinFn)(void);
typedef UINT    (WINAPI *SendInputFn)(UINT, const void *, int);

static DefWinProcWFn g_def_proc = NULL;

static LRESULT CALLBACK gesture86_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_proc(hwnd, msg, wp, lp);
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_i16(unsigned char *p, size_t off, int16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_f32(unsigned char *p, size_t off, float v) {
    memcpy(p + off, &v, sizeof(v));
}

static void build_gi(
    unsigned char out[G86_GESTUREINFO_SIZE],
    uint32_t cb_size,
    uint32_t flags,
    uint32_t id,
    HWND target,
    int16_t x,
    int16_t y,
    uint32_t instance_id,
    uint32_t sequence_id,
    uint64_t args,
    uint32_t cb_extra
) {
    memset(out, 0, G86_GESTUREINFO_SIZE);
    wr_u32(out, 0x00, cb_size);
    wr_u32(out, 0x04, flags);
    wr_u32(out, 0x08, id);
    wr_u64(out, 0x10, (uint64_t)(uintptr_t)target);
    wr_i16(out, 0x18, x);
    wr_i16(out, 0x1A, y);
    wr_u32(out, 0x1C, instance_id);
    wr_u32(out, 0x20, sequence_id);
    wr_u64(out, 0x28, args);
    wr_u32(out, 0x30, cb_extra);
}

static void build_inertia_info(
    unsigned char out[G86_INERTIA_INFO_SIZE],
    float vx,
    float vy,
    uint32_t source
) {
    memset(out, 0, G86_INERTIA_INFO_SIZE);
    wr_f32(out, 0x00, vx);
    wr_f32(out, 0x04, vy);
    wr_u32(out, 0x08, source);
}

static void build_modifier(
    unsigned char out[G86_INERTIA_MOD_SIZE],
    float m00,
    float m01,
    float m10,
    float m11,
    float dx,
    float dy
) {
    memset(out, 0, G86_INERTIA_MOD_SIZE);
    wr_i32(out, 0x00, 10);
    wr_i32(out, 0x04, 20);
    wr_i32(out, 0x08, 300);
    wr_i32(out, 0x0C, 200);
    wr_f32(out, 0x10, m00);
    wr_f32(out, 0x14, m01);
    wr_f32(out, 0x18, m10);
    wr_f32(out, 0x1C, m11);
    wr_f32(out, 0x20, dx);
    wr_f32(out, 0x24, dy);
}

typedef struct WorkerCtx {
    RegClassExWFn reg_cls;
    UnregClassWFn unreg_cls;
    CreateWinExWFn create_win;
    DestroyWinFn destroy_win;
    PeekMsgWFn peek_msg;
    GetGestureExtArgsFn get_ext;
    CloseGestureInfoHandleFn close_gesture;
    HANDLE ev_ready;
    HANDLE ev_injected;
    HANDLE ev_checked;
    HANDLE ev_finish;
    HWND hwnd;
    uintptr_t hgesture;
    int ok;
} WorkerCtx;

static DWORD WINAPI worker_thread(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = gesture86_wndproc;
    wc.lpszClassName = L"ZeroGesture86Worker";
    ctx->reg_cls(&wc);
    ctx->hwnd = ctx->create_win(
        0, wc.lpszClassName, L"w", WS_POPUP,
        40, 40, 120, 90, NULL, NULL, NULL, NULL
    );
    if (!ctx->hwnd) {
        SetEvent(ctx->ev_ready);
        return 1;
    }
    SetEvent(ctx->ev_ready);

    if (WaitForSingleObject(ctx->ev_injected, 5000) != WAIT_OBJECT_0) {
        ctx->destroy_win(ctx->hwnd);
        ctx->unreg_cls(wc.lpszClassName, NULL);
        return 2;
    }

    MSG msg;
    memset(&msg, 0, sizeof(msg));
    if (!ctx->peek_msg(&msg, ctx->hwnd, G86_WM_GESTURE, G86_WM_GESTURE, PM_REMOVE) ||
        msg.wParam != (WPARAM)G86_GID_ZOOM || msg.lParam == 0) {
        SetEvent(ctx->ev_checked);
        ctx->destroy_win(ctx->hwnd);
        ctx->unreg_cls(wc.lpszClassName, NULL);
        return 3;
    }
    ctx->hgesture = (uintptr_t)msg.lParam;
    SetEvent(ctx->ev_checked);

    if (WaitForSingleObject(ctx->ev_finish, 5000) != WAIT_OBJECT_0) {
        ctx->destroy_win(ctx->hwnd);
        ctx->unreg_cls(wc.lpszClassName, NULL);
        return 4;
    }

    unsigned char extra[4] = {0, 0, 0, 0};
    if (ctx->get_ext(ctx->hgesture, 4u, extra) &&
        extra[0] == 0xDEu && extra[1] == 0xADu && extra[2] == 0xBEu && extra[3] == 0xEFu &&
        ctx->close_gesture(ctx->hgesture)) {
        ctx->ok = 1;
    }

    ctx->destroy_win(ctx->hwnd);
    ctx->unreg_cls(wc.lpszClassName, NULL);
    return ctx->ok ? 0 : 5;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(w32u && u32);

    BIND(w32u, NtUserInjectGesture, InjectGestureFn);
    BIND(w32u, NtUserReportInertia, ReportInertiaFn);
    BIND(w32u, NtUserGetGestureInfo, GetGestureInfoFn);
    BIND(w32u, NtUserGetGestureExtArgs, GetGestureExtArgsFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, GetGestureInfo, GetGestureInfoFn);
    BIND(u32, CloseGestureInfoHandle, CloseGestureInfoHandleFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);
    BIND(u32, SendInput, SendInputFn);
    g_def_proc = DefWindowProcW;

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = gesture86_wndproc;
    wc.lpszClassName = L"ZeroGesture86Main";
    RegisterClassExW(&wc);
    HWND hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"main", WS_POPUP | WS_VISIBLE,
        20, 20, 160, 120, NULL, NULL, NULL, NULL
    );
    CHECK(hwnd != NULL);
    HWND desktop = GetDesktopWindow();

    void *noacc = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    void *ro = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noacc && ro);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro, 4096, PAGE_READONLY, &old_prot));

    // ---- NtUserInjectGesture negative checks ----
    unsigned char gi_ok[G86_GESTUREINFO_SIZE];
    build_gi(gi_ok, G86_GESTUREINFO_SIZE, G86_GF_BEGIN, G86_GID_PAN, hwnd, 123, -45, 77u, 9u, 0x1122334455667788ULL, 0u);

    CHECK(!NtUserInjectGesture(NULL, 0u, 0u, gi_ok, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!NtUserInjectGesture(desktop, 0u, 0u, gi_ok, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!NtUserInjectGesture((HWND)(uintptr_t)0xDEADu, 0u, 0u, gi_ok, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    CHECK(!NtUserInjectGesture(hwnd, 1u, 0u, gi_ok, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserInjectGesture(hwnd, 0u, 1u, gi_ok, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, noacc, NULL));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);

    unsigned char gi_bad_sz[G86_GESTUREINFO_SIZE];
    build_gi(gi_bad_sz, 52u, G86_GF_BEGIN, G86_GID_PAN, hwnd, 1, 2, 1u, 1u, 0ULL, 0u);
    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, gi_bad_sz, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    unsigned char gi_zero_inst[G86_GESTUREINFO_SIZE];
    build_gi(gi_zero_inst, G86_GESTUREINFO_SIZE, G86_GF_BEGIN, G86_GID_PAN, hwnd, 1, 2, 0u, 1u, 0ULL, 0u);
    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, gi_zero_inst, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    uint32_t aligned_extra[3] = {0x11223344u, 0x55667788u, 0x99AABBCCu};
    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, gi_ok, aligned_extra));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    unsigned char gi_extra[G86_GESTUREINFO_SIZE];
    build_gi(gi_extra, G86_GESTUREINFO_SIZE, G86_GF_BEGIN, G86_GID_ZOOM, hwnd, -10, 25, 91u, 14u, 0xAABBCCDDEEFF0011ULL, 12u);
    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, gi_extra, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    unsigned char unaligned_extra[16];
    memset(unaligned_extra, 0x22, sizeof(unaligned_extra));
    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, gi_extra, unaligned_extra + 1));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);
    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, gi_extra, noacc));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);

    uint32_t big_buf[260];
    memset(big_buf, 0, sizeof(big_buf));
    unsigned char gi_big[G86_GESTUREINFO_SIZE];
    build_gi(gi_big, G86_GESTUREINFO_SIZE, G86_GF_BEGIN, G86_GID_PAN, hwnd, 0, 0, 5u, 1u, 0ULL, 1028u);
    CHECK(!NtUserInjectGesture(hwnd, 0u, 0u, gi_big, big_buf));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // ---- NtUserInjectGesture live delivery (unaligned GESTUREINFO, cbExtraArgs == 0) ----
    unsigned char unaligned_gi[G86_GESTUREINFO_SIZE + 2];
    memset(unaligned_gi, 0x55, sizeof(unaligned_gi));
    memcpy(unaligned_gi + 1, gi_ok, G86_GESTUREINFO_SIZE);
    SetLastError(0x1357u);
    CHECK(NtUserInjectGesture(hwnd, 0u, 0u, unaligned_gi + 1, NULL));
    CHECK(GetLastError() == 0x1357u);

    MSG msg;
    memset(&msg, 0, sizeof(msg));
    CHECK(PeekMessageW(&msg, hwnd, G86_WM_GESTURE, G86_WM_GESTURE, PM_REMOVE));
    CHECK(msg.wParam == (WPARAM)G86_GID_PAN);
    CHECK(msg.lParam != 0);
    uintptr_t hgest = (uintptr_t)msg.lParam;

    unsigned char out_gi[G86_GESTUREINFO_SIZE];
    memset(out_gi, 0, sizeof(out_gi));
    wr_u32(out_gi, 0, G86_GESTUREINFO_SIZE);
    CHECK(NtUserGetGestureInfo(hgest, out_gi));
    CHECK(memcmp(out_gi, gi_ok, G86_GESTUREINFO_SIZE) == 0);
    CHECK(NtUserGetGestureExtArgs(hgest, 0u, NULL));
    CHECK(DefWindowProcW(hwnd, G86_WM_GESTURE, msg.wParam, msg.lParam) == 0);
    CHECK(!CloseGestureInfoHandle(hgest));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // ---- NtUserInjectGesture live delivery with 12-byte extra args ----
    uint32_t mut_extra[3] = {0x11223344u, 0x55667788u, 0x99AABBCCu};
    CHECK(NtUserInjectGesture(hwnd, 0u, 0u, gi_extra, mut_extra));
    memset(mut_extra, 0, sizeof(mut_extra));

    memset(&msg, 0, sizeof(msg));
    CHECK(PeekMessageW(&msg, hwnd, G86_WM_GESTURE, G86_WM_GESTURE, PM_REMOVE));
    CHECK(msg.wParam == (WPARAM)G86_GID_ZOOM);
    uintptr_t hgest2 = (uintptr_t)msg.lParam;

    memset(out_gi, 0, sizeof(out_gi));
    wr_u32(out_gi, 0, G86_GESTUREINFO_SIZE);
    CHECK(GetGestureInfo(hgest2, out_gi));
    CHECK(memcmp(out_gi, gi_extra, G86_GESTUREINFO_SIZE) == 0);

    unsigned char short_buf[8];
    CHECK(!NtUserGetGestureExtArgs(hgest2, 12u, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserGetGestureExtArgs(hgest2, 8u, short_buf));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(!NtUserGetGestureExtArgs(hgest2, 12u, ro));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);

    unsigned char out_extra[12];
    memset(out_extra, 0, sizeof(out_extra));
    CHECK(NtUserGetGestureExtArgs(hgest2, 12u, out_extra));
    CHECK(rd_u32(out_extra, 0) == 0x11223344u);
    CHECK(rd_u32(out_extra, 4) == 0x55667788u);
    CHECK(rd_u32(out_extra, 8) == 0x99AABBCCu);
    CHECK(CloseGestureInfoHandle(hgest2));

    // ---- Cross-thread NtUserInjectGesture + NtUserReportInertia ownership check ----
    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.reg_cls = RegisterClassExW;
    wctx.unreg_cls = UnregisterClassW;
    wctx.create_win = CreateWindowExW;
    wctx.destroy_win = DestroyWindow;
    wctx.peek_msg = PeekMessageW;
    wctx.get_ext = NtUserGetGestureExtArgs;
    wctx.close_gesture = CloseGestureInfoHandle;
    wctx.ev_ready = CreateEventA(NULL, TRUE, FALSE, NULL);
    wctx.ev_injected = CreateEventA(NULL, TRUE, FALSE, NULL);
    wctx.ev_checked = CreateEventA(NULL, TRUE, FALSE, NULL);
    wctx.ev_finish = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(wctx.ev_ready && wctx.ev_injected && wctx.ev_checked && wctx.ev_finish);

    HANDLE th = CreateThread(NULL, 0, worker_thread, &wctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(wctx.ev_ready, 5000) == WAIT_OBJECT_0);
    CHECK(wctx.hwnd != NULL);

    // Refresh input tick before inertia checks.
    unsigned char mouse_inp[40];
    memset(mouse_inp, 0, sizeof(mouse_inp));
    wr_u32(mouse_inp, 20, 1u); // INPUT_MOUSE (0), MOUSEEVENTF_MOVE (1)
    CHECK(SendInput(1u, mouse_inp, 40) == 1u);

    // Cross-thread NtUserReportInertia must fail ERROR_INVALID_PARAMETER.
    unsigned char ok_inertia[G86_INERTIA_INFO_SIZE];
    build_inertia_info(ok_inertia, 3.0f, 4.0f, 1u); // speed = 5.0, touch
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, wctx.hwnd, NULL, ok_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Cross-thread NtUserInjectGesture transfers handle ownership to worker thread.
    uint32_t x_payload = 0xEFBEADDEu;
    unsigned char gi_x[G86_GESTUREINFO_SIZE];
    build_gi(gi_x, G86_GESTUREINFO_SIZE, G86_GF_BEGIN, G86_GID_ZOOM, wctx.hwnd, 5, 6, 42u, 7u, 99ULL, 4u);
    CHECK(NtUserInjectGesture(wctx.hwnd, 0u, 0u, gi_x, &x_payload));
    SetEvent(wctx.ev_injected);
    CHECK(WaitForSingleObject(wctx.ev_checked, 5000) == WAIT_OBJECT_0);
    CHECK(wctx.hgesture != 0);

    memset(out_gi, 0, sizeof(out_gi));
    wr_u32(out_gi, 0, G86_GESTUREINFO_SIZE);
    CHECK(!GetGestureInfo(wctx.hgesture, out_gi));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetEvent(wctx.ev_finish);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CHECK(wctx.ok == 1);
    CloseHandle(th);
    CloseHandle(wctx.ev_ready);
    CloseHandle(wctx.ev_injected);
    CloseHandle(wctx.ev_checked);
    CloseHandle(wctx.ev_finish);

    // ---- NtUserReportInertia negative checks ----
    unsigned char ok_mod[G86_INERTIA_MOD_SIZE];
    build_modifier(ok_mod, 1.0f, 0.0f, 0.0f, 1.0f, 10.0f, -5.0f);

    CHECK(!NtUserReportInertia(0ULL, G86_INERTIA_START, hwnd, NULL, ok_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserReportInertia(1ULL, 0u, hwnd, NULL, ok_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserReportInertia(1ULL, 3u, hwnd, NULL, ok_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserReportInertia(1ULL, 8u, hwnd, NULL, ok_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START | G86_INERTIA_DWM_GLOBAL, hwnd, NULL, ok_inertia, ok_mod));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START | G86_INERTIA_DWM_GLOBAL, NULL, NULL, ok_inertia, ok_mod));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, NULL, NULL, ok_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, desktop, NULL, ok_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    unsigned char dummy_sink[48];
    memset(dummy_sink, 0, sizeof(dummy_sink));
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, dummy_sink, ok_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, noacc, NULL));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, ok_inertia, noacc));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Invalid source, zero/NaN/Inf velocity, singular/NaN modifier matrix.
    unsigned char bad_inertia[G86_INERTIA_INFO_SIZE];
    build_inertia_info(bad_inertia, 1.0f, 0.0f, 3u);
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, bad_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    build_inertia_info(bad_inertia, 0.0f, 0.0f, 1u);
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, bad_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    memset(bad_inertia, 0, sizeof(bad_inertia));
    wr_u32(bad_inertia, 0x00, 0x7FC00000u); // qNaN
    wr_f32(bad_inertia, 0x04, 1.0f);
    wr_u32(bad_inertia, 0x08, 1u);
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, bad_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    wr_u32(bad_inertia, 0x00, 0x7F800000u); // +Inf
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, bad_inertia, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    unsigned char bad_mod[G86_INERTIA_MOD_SIZE];
    build_modifier(bad_mod, 1.0f, 2.0f, 2.0f, 4.0f, 0.0f, 0.0f); // det == 0
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, ok_inertia, bad_mod));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    build_modifier(bad_mod, 1.0f, 0.0f, 0.0f, 1.0f, 0.0f, 0.0f);
    wr_u32(bad_mod, 0x20, 0x7FC00000u); // NaN translation
    CHECK(!NtUserReportInertia(1ULL, G86_INERTIA_START, hwnd, NULL, ok_inertia, bad_mod));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // ---- NtUserReportInertia live state arbitration & END lifecycle ----
    CHECK(SendInput(1u, mouse_inp, 40) == 1u);
    SetLastError(0x4242u);
    CHECK(NtUserReportInertia(101ULL, G86_INERTIA_START, hwnd, NULL, ok_inertia, ok_mod));
    CHECK(GetLastError() == 0x4242u);

    unsigned char slower[G86_INERTIA_INFO_SIZE];
    build_inertia_info(slower, 2.0f, 2.0f, 2u); // pen, speed ~ 2.83
    CHECK(!NtUserReportInertia(102ULL, G86_INERTIA_START, hwnd, NULL, slower, ok_mod));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    unsigned char faster[G86_INERTIA_INFO_SIZE];
    build_inertia_info(faster, 6.0f, 8.0f, 4u); // touchpad, speed = 10.0
    CHECK(NtUserReportInertia(103ULL, G86_INERTIA_START, hwnd, NULL, faster, ok_mod));

    // Mismatched END leaves id=103 active.
    CHECK(NtUserReportInertia(999ULL, G86_INERTIA_END, NULL, NULL, NULL, NULL));
    CHECK(!NtUserReportInertia(104ULL, G86_INERTIA_START, hwnd, NULL, ok_inertia, ok_mod));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Matching END clears active inertia and preserves LastError.
    SetLastError(0x5151u);
    CHECK(NtUserReportInertia(103ULL, G86_INERTIA_END, NULL, NULL, NULL, NULL));
    CHECK(GetLastError() == 0x5151u);

    unsigned char wheel[G86_INERTIA_INFO_SIZE];
    build_inertia_info(wheel, 0.0f, -3.0f, 8u); // wheel, no modifier
    CHECK(NtUserReportInertia(105ULL, G86_INERTIA_START, hwnd, NULL, wheel, NULL));
    CHECK(!NtUserReportInertia(106ULL, G86_INERTIA_START, hwnd, NULL, wheel, NULL));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(NtUserReportInertia(105ULL, G86_INERTIA_END, NULL, NULL, NULL, NULL));

    CHECK(VirtualFree(noacc, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(DestroyWindow(hwnd));
    CHECK(UnregisterClassW(wc.lpszClassName, NULL));
    puts("PASS zero_gesture86");
    return 0;
}
