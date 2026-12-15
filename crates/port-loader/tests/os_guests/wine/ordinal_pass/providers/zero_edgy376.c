// Verified Win64 dynamic guest test for edge-gesture (`Edgy`) registration and
// real buffered synthetic-touch retargeting (win32u/edgy376.rs):
//   - win32u!NtUserRegisterEdgy
//   - user32!#2514 (-noname RegisterEdgy)
//   - user32!#2515 (-noname UnregisterEdgy)
//
// Retail Win64 evidence (`win32kfull.sys` 10.0.26100.863 + PDB, `user32.dll`
// 10.0.26100.712):
//   - NtUserRegisterEdgy (0x15e2f0): (UINT32 count, const EDGY_ITEM *items,
//     BOOL fRegister) -> BOOL; 32-byte items (+0x00 hDevice, +0x08 hwnd,
//     +0x10 location). count==0 -> 87; !IsShellProcess -> 5; probe fault -> 998;
//     register validates hDevice (0x13) & non-NULL live non-destroying
//     non-delegated hwnd (pwnd+0x104 == 0) -> 87; unregister skips validation
//     and is idempotent preserving LastError.
//   - user32!#2514 (0x76c60): forwards (count, items, TRUE).
//   - user32!#2515 (0x69900): forwards (count, items, FALSE).
//   - Touch geometry (0x349150, 0x2abf70, 0x2abde8): 529 HIMETRIC edge band,
//     450 HIMETRIC disambiguation distance, 450 ms window, directional cone
//     82*inward >= 57*abs(ortho), 350 ms / 4000 HIMETRIC recent-up suppression,
//     0x023D post on non-Edgy Top lift.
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

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif

#define E376_PT_TOUCH           2u
#define E376_PT_PEN             3u
#define E376_FEEDBACK_DEFAULT   1u
#define E376_FEEDBACK_NONE      3u

#define E376_PF_INRANGE         0x00000002u
#define E376_PF_INCONTACT       0x00000004u
#define E376_PF_DOWN            0x00010000u
#define E376_PF_UPDATE          0x00020000u
#define E376_PF_UP              0x00040000u

#define E376_EDGY_LEFT          0u
#define E376_EDGY_TOP           1u
#define E376_EDGY_RIGHT         2u
#define E376_EDGY_BOTTOM        3u

#define E376_WM_EDGY_INERTIA    0x023Du
#define E376_WM_TOUCH           0x0240u
#define E376_WM_POINTERUPDATE   0x0245u
#define E376_WM_POINTERDOWN     0x0246u
#define E376_WM_POINTERUP       0x0247u
#define E376_WM_POINTERENTER    0x0249u
#define E376_WM_POINTERLEAVE    0x024Au

#define E376_QS_POINTER         0x1000u
#define E376_ITEM_SIZE          32u
#define E376_PTI_SIZE           152u
#define E376_POINTER_INFO_SIZE  96u
#define E376_TOUCH_INPUT_SIZE   48u
#define E376_PAGE_STRIDE        0x4000u

typedef BOOL    (WINAPI *PFN_NtUserRegisterEdgy)(UINT32, const void *, BOOL);
typedef BOOL    (WINAPI *PFN_User32Edgy)(UINT32, const void *);
typedef BOOL    (WINAPI *PFN_NtUserDelegateInput)(DWORD, ULONG_PTR, ULONG_PTR, HWND, DWORD);
typedef BOOL    (WINAPI *PFN_NtUserUndelegateInput)(HWND, UINT);
typedef UINT32  (WINAPI *PFN_NtUserCreatePalmDelayZone)(HANDLE, const RECT *, HANDLE, const RECT *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserDestroyPalmDelayZone)(UINT32);
typedef BOOL    (WINAPI *PFN_NtUserHidePointerVis)(UINT32);

typedef HANDLE  (WINAPI *PFN_CreateSyntheticPointerDevice)(UINT32, UINT32, DWORD);
typedef VOID    (WINAPI *PFN_DestroySyntheticPointerDevice)(HANDLE);
typedef BOOL    (WINAPI *PFN_InjectSyntheticPointerInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_GetPointerDeviceRects)(HANDLE, RECT *, RECT *);
typedef BOOL    (WINAPI *PFN_GetPointerInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_RegisterTouchWindow)(HWND, ULONG);
typedef BOOL    (WINAPI *PFN_UnregisterTouchWindow)(HWND);
typedef BOOL    (WINAPI *PFN_GetTouchInputInfo)(HANDLE, UINT, void *, int);
typedef BOOL    (WINAPI *PFN_CloseTouchInputHandle)(HANDLE);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_SetShellWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetShellWindow)(void);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(MSG *, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_PeekMessageW g_peek_message = NULL;

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int max_i32(int a, int b) {
    return a > b ? a : b;
}

static void build_edgy_item(
    unsigned char out[E376_ITEM_SIZE],
    HANDLE dev,
    HWND hwnd,
    uint32_t location
) {
    memset(out, 0, E376_ITEM_SIZE);
    wr_u64(out, 0, (uint64_t)(uintptr_t)dev);
    wr_u64(out, 8, (uint64_t)(uintptr_t)hwnd);
    wr_u32(out, 16, location);
}

static void build_touch_pti(
    unsigned char out[E376_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags,
    uint32_t time_ms
) {
    memset(out, 0, E376_PTI_SIZE);
    wr_u32(out, 0, E376_PT_TOUCH);
    wr_u32(out, 8, E376_PT_TOUCH);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 72, time_ms);
    wr_u32(out, 108, 7u);
    wr_i32(out, 112, x - 2);
    wr_i32(out, 116, y - 2);
    wr_i32(out, 120, x + 2);
    wr_i32(out, 124, y + 2);
    wr_u32(out, 144, 90u);
    wr_u32(out, 148, 512u);
}

static void build_pen_pti(
    unsigned char out[E376_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags,
    uint32_t time_ms
) {
    memset(out, 0, E376_PTI_SIZE);
    wr_u32(out, 0, E376_PT_PEN);
    wr_u32(out, 8, E376_PT_PEN);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 72, time_ms);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, 512u);
}

static int drain_range(HWND hwnd, UINT min_msg, UINT max_msg, MSG *out, int cap) {
    MSG m;
    int n = 0;
    while (g_peek_message(&m, hwnd, min_msg, max_msg, PM_REMOVE)) {
        if (out && n < cap) {
            out[n] = m;
        }
        n++;
    }
    return n;
}

typedef struct {
    HANDLE ev_ready;
    HANDLE ev_drain;
    HANDLE ev_drained;
    HANDLE ev_stop;
    DWORD tid;
    int drained_count;
} RecvWorker;

static DWORD WINAPI recv_worker_proc(LPVOID param) {
    RecvWorker *w = (RecvWorker *)param;
    MSG m;
    g_peek_message(&m, NULL, 0, 0, 0);
    w->tid = GetCurrentThreadId();
    SetEvent(w->ev_ready);
    if (WaitForSingleObject(w->ev_drain, 5000u) == WAIT_OBJECT_0) {
        w->drained_count = drain_range(NULL, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0);
        SetEvent(w->ev_drained);
    }
    WaitForSingleObject(w->ev_stop, 5000u);
    return 0;
}

int main(void) {
    HMODULE u32 = LoadLibraryA("user32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    CHECK(u32 != NULL && w32u != NULL);

    BIND(w32u, NtUserRegisterEdgy, PFN_NtUserRegisterEdgy);
    BIND_ORD(u32, 2514, pRegisterEdgy2514, PFN_User32Edgy);
    BIND_ORD(u32, 2515, pUnregisterEdgy2515, PFN_User32Edgy);

    BIND(w32u, NtUserDelegateInput, PFN_NtUserDelegateInput);
    BIND(w32u, NtUserUndelegateInput, PFN_NtUserUndelegateInput);
    BIND(w32u, NtUserCreatePalmRejectionDelayZone, PFN_NtUserCreatePalmDelayZone);
    BIND(w32u, NtUserDestroyPalmRejectionDelayZone, PFN_NtUserDestroyPalmDelayZone);
    BIND(w32u, NtUserHidePointerContactVisualization, PFN_NtUserHidePointerVis);

    BIND(u32, CreateSyntheticPointerDevice, PFN_CreateSyntheticPointerDevice);
    BIND(u32, DestroySyntheticPointerDevice, PFN_DestroySyntheticPointerDevice);
    BIND(u32, InjectSyntheticPointerInput, PFN_InjectSyntheticPointerInput);
    BIND(u32, GetPointerDeviceRects, PFN_GetPointerDeviceRects);
    BIND(u32, GetPointerInfo, PFN_GetPointerInfo);
    BIND(u32, RegisterTouchWindow, PFN_RegisterTouchWindow);
    BIND(u32, UnregisterTouchWindow, PFN_UnregisterTouchWindow);
    BIND(u32, GetTouchInputInfo, PFN_GetTouchInputInfo);
    BIND(u32, CloseTouchInputHandle, PFN_CloseTouchInputHandle);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, SetShellWindow, PFN_SetShellWindow);
    BIND(u32, GetShellWindow, PFN_GetShellWindow);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    g_peek_message = pPeekMessageW;

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = pDefWindowProcW;
    wc.lpszClassName = L"zero_edgy376_cls";
    CHECK(pRegisterClassExW(&wc) != 0);

    HANDLE dev = pCreateSyntheticPointerDevice(E376_PT_TOUCH, 2u, E376_FEEDBACK_DEFAULT);
    CHECK(dev != NULL);
    HANDLE pen_dev = pCreateSyntheticPointerDevice(E376_PT_PEN, 1u, E376_FEEDBACK_NONE);
    CHECK(pen_dev != NULL);

    RECT dev_rect, disp_rect;
    memset(&dev_rect, 0, sizeof(dev_rect));
    memset(&disp_rect, 0, sizeof(disp_rect));
    CHECK(pGetPointerDeviceRects(dev, &dev_rect, &disp_rect));
    int64_t disp_w = (int64_t)(disp_rect.right - disp_rect.left);
    int64_t disp_h = (int64_t)(disp_rect.bottom - disp_rect.top);
    int64_t dev_w = (int64_t)(dev_rect.right - dev_rect.left);
    int64_t dev_h = (int64_t)(dev_rect.bottom - dev_rect.top);
    CHECK(disp_w > 0 && disp_h > 0 && dev_w > 0 && dev_h > 0);

    int x_edge = max_i32(1, (int)((100 * disp_w + dev_w - 1) / dev_w));
    int x_buf = max_i32(x_edge + 2, (int)((300 * disp_w + dev_w - 1) / dev_w));
    int x_trig = max_i32(x_buf + 4, (int)((750 * disp_w + dev_w - 1) / dev_w));
    int y_top_edge = max_i32(1, (int)((100 * disp_h + dev_h - 1) / dev_h));
    int y_mid = max_i32(80, (int)((1600 * disp_h + dev_h - 1) / dev_h));
    int y_ortho = y_mid + max_i32(20, (int)((850 * disp_h + dev_h - 1) / dev_h));

    int app_w = max_i32(320, x_trig + 120);
    int app_h = max_i32(260, y_ortho + 80);

    HWND shell_wnd = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP,
        0, 0, 40, 40, NULL, NULL, NULL, NULL);
    HWND app_wnd = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        disp_rect.left, disp_rect.top, app_w, app_h, NULL, NULL, NULL, NULL);
    HWND edge_wnd = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        disp_rect.left + app_w + 16, disp_rect.top, 120, 120, NULL, NULL, NULL, NULL);
    HWND edge2_wnd = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        disp_rect.left + app_w + 16, disp_rect.top + 130, 120, 120, NULL, NULL, NULL, NULL);
    CHECK(shell_wnd && app_wnd && edge_wnd && edge2_wnd);

    // 1. Validation & error precedence before shell window registration.
    unsigned char item[E376_ITEM_SIZE];
    build_edgy_item(item, dev, edge_wnd, E376_EDGY_LEFT);

    SetLastError(0);
    CHECK(!pNtUserRegisterEdgy(0u, item, TRUE));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pGetShellWindow() == NULL);
    SetLastError(0);
    CHECK(!pRegisterEdgy2514(1u, item));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(!pUnregisterEdgy2515(1u, item));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(pSetShellWindow(shell_wnd));

    // 2. Checked unaligned reads & 16 KiB PAGE_NOACCESS guard-page probe -> 998.
    unsigned char *guard_base = (unsigned char *)VirtualAlloc(
        NULL, E376_PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_base != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_base + E376_PAGE_STRIDE, E376_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    SetLastError(0);
    CHECK(!pRegisterEdgy2514(1u, NULL));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(!pRegisterEdgy2514(1u, guard_base + E376_PAGE_STRIDE - 16u));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Invalid device / invalid HWND -> ERROR_INVALID_PARAMETER (87).
    unsigned char bad_item[E376_ITEM_SIZE];
    build_edgy_item(bad_item, (HANDLE)(uintptr_t)0xDEADBEEFu, edge_wnd, E376_EDGY_LEFT);
    SetLastError(0);
    CHECK(!pRegisterEdgy2514(1u, bad_item));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    build_edgy_item(bad_item, dev, (HWND)(uintptr_t)0x00FF1234u, E376_EDGY_LEFT);
    SetLastError(0);
    CHECK(!pRegisterEdgy2514(1u, bad_item));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 3. Delegated window rejected by NtUserRegisterEdgy (pwnd+0x104 != 0 -> 87).
    RecvWorker rw;
    memset(&rw, 0, sizeof(rw));
    rw.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    rw.ev_drain = CreateEventW(NULL, TRUE, FALSE, NULL);
    rw.ev_drained = CreateEventW(NULL, TRUE, FALSE, NULL);
    rw.ev_stop = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(rw.ev_ready && rw.ev_drain && rw.ev_drained && rw.ev_stop);
    HANDLE h_worker = CreateThread(NULL, 0, recv_worker_proc, &rw, 0, NULL);
    CHECK(h_worker != NULL);
    CHECK(WaitForSingleObject(rw.ev_ready, 5000u) == WAIT_OBJECT_0);
    CHECK(rw.tid != 0);

    CHECK(pNtUserDelegateInput(rw.tid, 0, 0, edge_wnd, E376_QS_POINTER));
    SetLastError(0);
    CHECK(!pRegisterEdgy2514(1u, item));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserUndelegateInput(edge_wnd, 2u));

    // Unaligned registration via #2514 preserves LastError; NULL HWND accepted,
    // then updated in-place to edge_wnd.
    unsigned char *unaligned = guard_base + 1u;
    build_edgy_item(unaligned, dev, NULL, E376_EDGY_LEFT);
    SetLastError(0x13572468u);
    CHECK(pRegisterEdgy2514(1u, unaligned));
    CHECK(GetLastError() == 0x13572468u);

    build_edgy_item(unaligned, dev, edge_wnd, E376_EDGY_LEFT);
    CHECK(pRegisterEdgy2514(1u, unaligned));

    // Idempotent unregister of absent entry via #2515 preserves LastError.
    unsigned char absent_item[E376_ITEM_SIZE];
    build_edgy_item(absent_item, (HANDLE)(uintptr_t)0x9999u, NULL, E376_EDGY_BOTTOM);
    SetLastError(0xCAFE0376u);
    CHECK(pUnregisterEdgy2515(1u, absent_item));
    CHECK(GetLastError() == 0xCAFE0376u);

    // 4. Buffered retargeting on inward left-edge swipe + capture + visualization.
    uint32_t t0 = GetTickCount() - 12000u;
    unsigned char f1[E376_PTI_SIZE], f2[E376_PTI_SIZE], f3[E376_PTI_SIZE], f4[E376_PTI_SIZE];
    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t0);
    build_touch_pti(f2, 1u, x_buf, y_mid, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t0 + 50u);
    build_touch_pti(f3, 1u, x_trig, y_mid, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t0 + 100u);
    build_touch_pti(f4, 1u, x_trig, y_mid, E376_PF_UP, t0 + 150u);

    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);

    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);

    CHECK(pInjectSyntheticPointerInput(dev, f3, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    MSG msgs[16];
    int n = drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, msgs, 16);
    CHECK(n == 4);
    CHECK(msgs[0].message == E376_WM_POINTERENTER);
    CHECK(msgs[1].message == E376_WM_POINTERDOWN);
    CHECK(msgs[2].message == E376_WM_POINTERUPDATE);
    CHECK(msgs[3].message == E376_WM_POINTERUPDATE);

    UINT32 pid = (UINT32)(msgs[1].wParam & 0xFFFFu);
    unsigned char pi[E376_POINTER_INFO_SIZE];
    memset(pi, 0, sizeof(pi));
    CHECK(pGetPointerInfo(pid, pi));
    CHECK((HWND)(uintptr_t)rd_u64(pi, 24u) == edge_wnd);
    CHECK(pNtUserHidePointerContactVisualization(pid));

    CHECK(pInjectSyntheticPointerInput(dev, f4, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    n = drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, msgs, 16);
    CHECK(n == 2 && msgs[0].message == E376_WM_POINTERUP && msgs[1].message == E376_WM_POINTERLEAVE);

    // 5. Cone rejection (orthogonal swipe) flushes FIFO to app_wnd.
    uint32_t t1 = t0 + 1000u;
    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t1);
    build_touch_pti(f2, 1u, x_edge + 1, y_ortho, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t1 + 50u);
    build_touch_pti(f3, 1u, x_edge + 1, y_ortho, E376_PF_UP, t1 + 100u);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    n = drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, msgs, 16);
    CHECK(n == 3 && msgs[0].message == E376_WM_POINTERENTER && msgs[1].message == E376_WM_POINTERDOWN);
    CHECK(pInjectSyntheticPointerInput(dev, f3, 1u));
    drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0);

    // 6. Timeout (> 450 ms) flushes FIFO to app_wnd.
    uint32_t t2 = t1 + 1000u;
    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t2);
    build_touch_pti(f2, 1u, x_trig, y_mid, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t2 + 451u);
    build_touch_pti(f3, 1u, x_trig, y_mid, E376_PF_UP, t2 + 480u);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 3);
    CHECK(pInjectSyntheticPointerInput(dev, f3, 1u));
    drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0);

    // 7. Top-edge tap lift posts WM_EDGY_INERTIA (0x023D) and activates 350 ms
    //    recent-up block preventing immediate edge re-trigger.
    unsigned char top_item[E376_ITEM_SIZE];
    build_edgy_item(top_item, dev, edge_wnd, E376_EDGY_TOP);
    CHECK(pRegisterEdgy2514(1u, top_item));

    uint32_t t3 = t2 + 1000u;
    build_touch_pti(f1, 1u, x_trig, y_top_edge, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t3);
    build_touch_pti(f2, 1u, x_trig, y_top_edge, E376_PF_UP, t3 + 40u);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 4);
    n = drain_range(edge_wnd, E376_WM_EDGY_INERTIA, E376_WM_EDGY_INERTIA, msgs, 16);
    CHECK(n == 1 && msgs[0].wParam == 0u && msgs[0].lParam == (LPARAM)((E376_EDGY_TOP << 16) | 350u));

    // Immediate swipe 100 ms later (< 350 ms) at same spot is blocked -> goes straight to app_wnd.
    build_touch_pti(f1, 1u, x_trig, y_top_edge, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t3 + 140u);
    build_touch_pti(f2, 1u, x_trig, y_mid, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t3 + 180u);
    build_touch_pti(f3, 1u, x_trig, y_mid, E376_PF_UP, t3 + 220u);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 2);
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(pInjectSyntheticPointerInput(dev, f3, 1u));
    drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0);
    CHECK(drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(pUnregisterEdgy2515(1u, top_item));

    // 8. Legacy WM_TOUCH packets preserved when retargeting to RegisterTouchWindow listener.
    CHECK(pRegisterTouchWindow(edge_wnd, 0u));
    uint32_t t4 = t3 + 1000u;
    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t4);
    build_touch_pti(f2, 1u, x_trig, y_mid, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t4 + 40u);
    build_touch_pti(f3, 1u, x_trig, y_mid, E376_PF_UP, t4 + 80u);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(drain_range(edge_wnd, E376_WM_TOUCH, E376_WM_TOUCH, NULL, 0) == 0);
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(pInjectSyntheticPointerInput(dev, f3, 1u));
    CHECK(drain_range(app_wnd, E376_WM_TOUCH, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    n = drain_range(edge_wnd, E376_WM_TOUCH, E376_WM_TOUCH, msgs, 16);
    CHECK(n == 3);
    for (int i = 0; i < n; i++) {
        unsigned char ti[E376_TOUCH_INPUT_SIZE];
        memset(ti, 0, sizeof(ti));
        CHECK(pGetTouchInputInfo((HANDLE)(uintptr_t)msgs[i].lParam, 1u, ti, (int)E376_TOUCH_INPUT_SIZE));
        CHECK(pCloseTouchInputHandle((HANDLE)(uintptr_t)msgs[i].lParam));
    }
    CHECK(pUnregisterTouchWindow(edge_wnd));

    // 9. Delegation order: delegate app_wnd -> recognized swipe goes to edge_wnd,
    //    rejected tap flushes to app_wnd and is intercepted by worker.
    CHECK(pNtUserDelegateInput(rw.tid, 0, 0, app_wnd, E376_QS_POINTER));
    uint32_t t5 = t4 + 1000u;
    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t5);
    build_touch_pti(f2, 1u, x_trig, y_mid, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t5 + 40u);
    build_touch_pti(f3, 1u, x_trig, y_mid, E376_PF_UP, t5 + 80u);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(pInjectSyntheticPointerInput(dev, f3, 1u));
    CHECK(drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 5);

    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t5 + 200u);
    build_touch_pti(f2, 1u, x_edge, y_mid, E376_PF_UP, t5 + 240u);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);

    SetEvent(rw.ev_drain);
    CHECK(WaitForSingleObject(rw.ev_drained, 5000u) == WAIT_OBJECT_0);
    CHECK(rw.drained_count == 4);
    CHECK(pNtUserUndelegateInput(app_wnd, 2u));
    SetEvent(rw.ev_stop);
    CHECK(WaitForSingleObject(h_worker, 5000u) == WAIT_OBJECT_0);
    CloseHandle(h_worker);
    CloseHandle(rw.ev_ready);
    CloseHandle(rw.ev_drain);
    CloseHandle(rw.ev_drained);
    CloseHandle(rw.ev_stop);

    // 10. Palm rejection runs BEFORE Edgy: pen-suppressed touch never reaches edge_wnd.
    uint32_t t6 = t5 + 1200u;
    unsigned char p1[E376_PTI_SIZE], p2[E376_PTI_SIZE];
    build_pen_pti(p1, 1u, x_trig, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t6);
    build_pen_pti(p2, 1u, x_trig, y_mid, E376_PF_UP, t6 + 20u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p1, 1u));
    CHECK(pInjectSyntheticPointerInput(pen_dev, p2, 1u));
    drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0);

    RECT zone = { disp_rect.left, disp_rect.top, disp_rect.left + x_trig, disp_rect.top + app_h };
    UINT32 zone_id = pNtUserCreatePalmRejectionDelayZone(NULL, &zone, NULL, NULL, FALSE);
    CHECK(zone_id != 0u);

    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t6 + 50u);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    build_pen_pti(p1, 1u, x_trig, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t6 + 70u);
    build_pen_pti(p2, 1u, x_trig, y_mid, E376_PF_UP, t6 + 90u);
    CHECK(pInjectSyntheticPointerInput(pen_dev, p1, 1u));
    CHECK(pInjectSyntheticPointerInput(pen_dev, p2, 1u));
    build_touch_pti(f2, 1u, x_trig, y_mid, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t6 + 110u);
    build_touch_pti(f3, 1u, x_trig, y_mid, E376_PF_UP, t6 + 130u);
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(pInjectSyntheticPointerInput(dev, f3, 1u));
    CHECK(drain_range(edge_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0);
    CHECK(pNtUserDestroyPalmRejectionDelayZone(zone_id));

    // 11. Listener destroyed mid-disambiguation -> next frame flushes to app_wnd.
    unsigned char edge2_item[E376_ITEM_SIZE];
    build_edgy_item(edge2_item, dev, edge2_wnd, E376_EDGY_LEFT);
    CHECK(pRegisterEdgy2514(1u, edge2_item));
    uint32_t t7 = t6 + 1000u;
    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t7);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(pDestroyWindow(edge2_wnd));
    edge2_wnd = NULL;
    build_touch_pti(f2, 1u, x_trig, y_mid, E376_PF_UPDATE | E376_PF_INRANGE | E376_PF_INCONTACT, t7 + 40u);
    build_touch_pti(f3, 1u, x_trig, y_mid, E376_PF_UP, t7 + 80u);
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 3);
    CHECK(pInjectSyntheticPointerInput(dev, f3, 1u));
    drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0);

    // 12. Shell teardown clears registrations, flushes buffered frame, and re-gates #2514.
    CHECK(pRegisterEdgy2514(1u, item));
    uint32_t t8 = t7 + 1000u;
    build_touch_pti(f1, 1u, x_edge, y_mid, E376_PF_DOWN | E376_PF_INRANGE | E376_PF_INCONTACT, t8);
    CHECK(pInjectSyntheticPointerInput(dev, f1, 1u));
    CHECK(drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0) == 0);
    CHECK(pDestroyWindow(shell_wnd));
    shell_wnd = NULL;
    n = drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, msgs, 16);
    CHECK(n == 2 && msgs[0].message == E376_WM_POINTERENTER && msgs[1].message == E376_WM_POINTERDOWN);
    build_touch_pti(f2, 1u, x_edge, y_mid, E376_PF_UP, t8 + 40u);
    CHECK(pInjectSyntheticPointerInput(dev, f2, 1u));
    drain_range(app_wnd, E376_WM_POINTERUPDATE, E376_WM_POINTERLEAVE, NULL, 0);

    SetLastError(0);
    CHECK(!pRegisterEdgy2514(1u, item));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    pDestroySyntheticPointerDevice(pen_dev);
    pDestroySyntheticPointerDevice(dev);
    CHECK(pDestroyWindow(edge_wnd));
    CHECK(pDestroyWindow(app_wnd));
    CHECK(pUnregisterClassW(wc.lpszClassName, NULL));
    CHECK(VirtualFree(guard_base, 0, MEM_RELEASE));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(w32u));

    puts("PASS zero_edgy376");
    return 0;
}
