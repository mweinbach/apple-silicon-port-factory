// Verified Win64 dynamic guest test for Shell Precision Touchpad listener
// registration and real guest HID 3-/4-finger PT_TOUCHPAD (5) delivery
// (win32u/container453.rs):
//   - win32u!NtUserRegisterShellPTPListener
//
// Retail Win64 evidence (`win32kfull.sys` 10.0.14393.1480 0x121cf0,
// 10.0.19041.329 0x125f80 / 0x126048 / 0x213d58 / 0x1f0fb4 / 0xac98f,
// 10.0.22000.194 0x1142d0 / 0x114394; `win32u.dll` 22000 SSN 0x14f1,
// 22621 SSN 0x14f2):
//   - ValidateHwnd precedes IsShellProcess (NULL/invalid -> 1400).
//   - !IsShellProcess -> ERROR_ACCESS_DENIED (5).
//   - System-owned DESKTOP_HWND -> ERROR_INVALID_PARAMETER (87).
//   - Single desktop slot (pDeskInfo->spwndShellPTPListener):
//     duplicate register (same or other HWND) -> FALSE preserving LastError;
//     unregister on matching HWND clears slot and returns TRUE preserving
//     LastError; unregister on unset/mismatched HWND leaves active slot
//     intact and returns TRUE preserving LastError.
//   - Real consumer: 3- and 4-finger guest HID (0x0D/0x05) contacts route
//     PT_TOUCHPAD (5) WM_POINTER* frames directly to the live shell listener
//     without NtUserRegisterPrecisionTouchpadWindow / NtUserRegisterTouchPadCapable.
//   - Revocation on unregister, listener DestroyWindow, and shell DestroyWindow.
//
// Note: win32u!NtUserGetInputContainerId / user32!#2650 are intentionally
// withheld (blocked on Hyper-V/VAIL win32kns!IVResolveContainerId + HBWND).
// user32!#2542 is NOT bound due to retail ordinal reuse (10240 vs 26100/28000).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif

#define C453_MAX_DRAIN        1024
#define C453_PT_TOUCHPAD      5u
#define C453_PI_SIZE          96u

#define C453_WM_POINTERUPDATE 0x0245u
#define C453_WM_POINTERDOWN   0x0246u
#define C453_WM_POINTERUP     0x0247u
#define C453_WM_POINTERENTER  0x0249u
#define C453_WM_POINTERLEAVE  0x024Au

#define C453_PAGE_GD          0x01u
#define C453_USAGE_X          0x30u
#define C453_USAGE_Y          0x31u
#define C453_PAGE_BTN         0x09u
#define C453_USAGE_BTN1       0x01u
#define C453_PAGE_DIG         0x0Du
#define C453_USAGE_TOUCHPAD   0x05u
#define C453_USAGE_TIP        0x42u
#define C453_USAGE_CONF       0x47u
#define C453_USAGE_CID        0x51u
#define C453_USAGE_CMAX       0x55u

typedef struct {
    USHORT level;
    USHORT page;
    USHORT usage;
    INT32  logicalMinimum;
    INT32  logicalMaximum;
    USHORT unit;
    USHORT exponent;
    BYTE   count;
    INT32  physicalMinimum;
    INT32  physicalMaximum;
} C453UsageProperties;

typedef struct {
    USHORT page;
    USHORT usage;
    INT32  value;
    USHORT index;
} C453InputValue;

typedef BOOL    (WINAPI *PFN_NtUserRegisterShellPTPListener)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserEnableTouchPad)(BOOL);
typedef BOOL    (WINAPI *PFN_InitInputDeviceInj)(USHORT, USHORT, const void *, UINT32, HMONITOR, UINT32, HANDLE *);
typedef BOOL    (WINAPI *PFN_InjectDeviceInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_RemoveInjDevice)(HANDLE);
typedef BOOL    (WINAPI *PFN_GetPointerType)(UINT32, UINT32 *);
typedef BOOL    (WINAPI *PFN_GetPointerInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_GetPointerFrameInfo)(UINT32, UINT32 *, void *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef BOOL    (WINAPI *PFN_SetShellWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetShellWindow)(void);
typedef BOOL    (WINAPI *PFN_SetCursorPos)(int, int);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_CreateWindowExW g_create_window  = NULL;
static PFN_DestroyWindow   g_destroy_window = NULL;

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0u;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0u;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void add_prop(
    C453UsageProperties *arr,
    int *n,
    USHORT page,
    USHORT usage,
    INT32 lo,
    INT32 hi
) {
    C453UsageProperties *p = &arr[(*n)++];
    memset(p, 0, sizeof(*p));
    p->level = 1;
    p->page = page;
    p->usage = usage;
    p->logicalMinimum = lo;
    p->logicalMaximum = hi;
    p->count = 1;
    p->physicalMinimum = lo;
    p->physicalMaximum = hi;
}

static void push_contact(
    C453InputValue *arr,
    int *n,
    USHORT idx,
    INT32 cid,
    INT32 x,
    INT32 y,
    INT32 tip
) {
    C453InputValue *v;
    v = &arr[(*n)++]; v->page = C453_PAGE_DIG; v->usage = C453_USAGE_CID;  v->value = cid; v->index = idx;
    v = &arr[(*n)++]; v->page = C453_PAGE_DIG; v->usage = C453_USAGE_TIP;  v->value = tip; v->index = idx;
    v = &arr[(*n)++]; v->page = C453_PAGE_DIG; v->usage = C453_USAGE_CONF; v->value = 1;   v->index = idx;
    v = &arr[(*n)++]; v->page = C453_PAGE_GD;  v->usage = C453_USAGE_X;    v->value = x;   v->index = idx;
    v = &arr[(*n)++]; v->page = C453_PAGE_GD;  v->usage = C453_USAGE_Y;    v->value = y;   v->index = idx;
}

static HANDLE create_ptp_device(PFN_InitInputDeviceInj init_fn) {
    C453UsageProperties props[7];
    int nprops = 0;
    add_prop(props, &nprops, C453_PAGE_GD,  C453_USAGE_X,    0, 1000);
    add_prop(props, &nprops, C453_PAGE_GD,  C453_USAGE_Y,    0, 1000);
    add_prop(props, &nprops, C453_PAGE_DIG, C453_USAGE_TIP,  0, 1);
    add_prop(props, &nprops, C453_PAGE_DIG, C453_USAGE_CONF, 0, 1);
    add_prop(props, &nprops, C453_PAGE_DIG, C453_USAGE_CID,  0, 5);
    add_prop(props, &nprops, C453_PAGE_DIG, C453_USAGE_CMAX, 1, 5);
    add_prop(props, &nprops, C453_PAGE_BTN, C453_USAGE_BTN1, 0, 1);
    HANDLE hdev = NULL;
    if (!init_fn(C453_PAGE_DIG, C453_USAGE_TOUCHPAD, props, (UINT32)nprops, NULL, 3u, &hdev)) {
        return NULL;
    }
    return hdev;
}

typedef struct {
    int total;
    int ptr_enter;
    int ptr_down;
    int ptr_update;
    int ptr_up;
    int ptr_leave;
    int bad_type;
    int bad_target;
    int bad_source;
    int bad_frame_count;
} DrainStats;

static int drain_pointer_window(
    PFN_PeekMessageW peek_fn,
    PFN_GetPointerType get_type_fn,
    PFN_GetPointerInfo get_info_fn,
    PFN_GetPointerFrameInfo get_frame_fn,
    HWND hwnd,
    HANDLE expected_dev,
    UINT32 expected_frame_contacts,
    DrainStats *out
) {
    DrainStats st;
    memset(&st, 0, sizeof(st));
    MSG msg;
    while (peek_fn(&msg, hwnd, C453_WM_POINTERUPDATE, C453_WM_POINTERLEAVE, PM_REMOVE)) {
        if (st.total >= C453_MAX_DRAIN) {
            return 0;
        }
        st.total++;
        UINT32 pid = (UINT32)(msg.wParam & 0xFFFFu);
        if (msg.message == C453_WM_POINTERENTER) {
            st.ptr_enter++;
        } else if (msg.message == C453_WM_POINTERDOWN) {
            st.ptr_down++;
            if (get_type_fn && get_info_fn) {
                UINT32 ptype = 0u;
                unsigned char pi[C453_PI_SIZE];
                memset(pi, 0, sizeof(pi));
                if (!get_type_fn(pid, &ptype) || ptype != C453_PT_TOUCHPAD) {
                    st.bad_type++;
                }
                if (!get_info_fn(pid, pi) || rd_u32(pi, 0) != C453_PT_TOUCHPAD) {
                    st.bad_type++;
                }
                if (expected_dev != NULL && rd_u64(pi, 16) != (uint64_t)(uintptr_t)expected_dev) {
                    st.bad_source++;
                }
                if (rd_u64(pi, 24) != (uint64_t)(uintptr_t)hwnd) {
                    st.bad_target++;
                }
            }
            if (get_frame_fn && expected_frame_contacts != 0u) {
                UINT32 cnt = 8u;
                unsigned char frames[8u * C453_PI_SIZE];
                memset(frames, 0, sizeof(frames));
                if (!get_frame_fn(pid, &cnt, frames) || cnt != expected_frame_contacts) {
                    st.bad_frame_count++;
                }
            }
        } else if (msg.message == C453_WM_POINTERUPDATE) {
            st.ptr_update++;
        } else if (msg.message == C453_WM_POINTERUP) {
            st.ptr_up++;
        } else if (msg.message == C453_WM_POINTERLEAVE) {
            st.ptr_leave++;
        }
    }
    if (out != NULL) {
        *out = st;
    }
    return 1;
}

typedef struct {
    LPCWSTR class_name;
    HANDLE  ready_ev;
    HANDLE  done_ev;
    HWND    hwnd;
} WorkerCtx;

static DWORD WINAPI worker_thread_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->hwnd = g_create_window(
        0u, ctx->class_name, L"", WS_POPUP | WS_VISIBLE,
        20, 20, 64, 64, NULL, NULL, NULL, NULL);
    SetEvent(ctx->ready_ev);
    WaitForSingleObject(ctx->done_ev, 5000u);
    if (ctx->hwnd != NULL) {
        g_destroy_window(ctx->hwnd);
    }
    return 0u;
}

int main(void) {
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    CHECK(u32 != NULL && w32u != NULL);

    BIND(w32u, NtUserRegisterShellPTPListener, PFN_NtUserRegisterShellPTPListener);
    BIND(w32u, NtUserEnableTouchPad, PFN_NtUserEnableTouchPad);
    BIND(w32u, NtUserInitializeInputDeviceInjection, PFN_InitInputDeviceInj);
    BIND(w32u, NtUserInjectDeviceInput, PFN_InjectDeviceInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);

    BIND(u32, GetPointerType, PFN_GetPointerType);
    BIND(u32, GetPointerInfo, PFN_GetPointerInfo);
    BIND(u32, GetPointerFrameInfo, PFN_GetPointerFrameInfo);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, SetShellWindow, PFN_SetShellWindow);
    BIND(u32, GetShellWindow, PFN_GetShellWindow);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);

    g_create_window  = pCreateWindowExW;
    g_destroy_window = pDestroyWindow;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    static const WCHAR kClass[] = L"ZeroContainer453Class";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = pDefWindowProcW;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND shell_w = pCreateWindowExW(
        0u, kClass, L"", WS_POPUP,
        0, 0, 40, 40, NULL, NULL, hinst, NULL);
    HWND listener_a = pCreateWindowExW(
        0u, kClass, L"", WS_POPUP | WS_VISIBLE,
        40, 40, 200, 200, NULL, NULL, hinst, NULL);
    HWND listener_b = pCreateWindowExW(
        0u, kClass, L"", WS_POPUP | WS_VISIBLE,
        260, 40, 120, 120, NULL, NULL, hinst, NULL);
    HWND listener_c = pCreateWindowExW(
        0u, kClass, L"", WS_POPUP | WS_VISIBLE,
        400, 40, 120, 120, NULL, NULL, hinst, NULL);
    HWND app_w = pCreateWindowExW(
        0u, kClass, L"", WS_POPUP | WS_VISIBLE,
        540, 40, 200, 200, NULL, NULL, hinst, NULL);
    HWND desk_w = pGetDesktopWindow();
    CHECK(shell_w && listener_a && listener_b && listener_c && app_w && desk_w);

    // 1. Negative validation & retail error precedence BEFORE shell registration.
    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener(NULL, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener((HWND)(uintptr_t)0x0000DEADu, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener(listener_a, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener(listener_a, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener(desk_w, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // 2. Establish guest shell window identity (IsShellProcess == TRUE).
    CHECK(pSetShellWindow(shell_w) == TRUE);
    CHECK(pGetShellWindow() == shell_w);

    // System-owned desktop window fails ownership check -> ERROR_INVALID_PARAMETER (87).
    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener(desk_w, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 3. Positive registration, duplicate FALSE (preserving LastError), mismatched unregister.
    SetLastError(0x45300001u);
    CHECK(pNtUserRegisterShellPTPListener(listener_a, TRUE) == TRUE);
    CHECK(GetLastError() == 0x45300001u);

    SetLastError(0x45300002u);
    CHECK(pNtUserRegisterShellPTPListener(listener_a, TRUE) == FALSE);
    CHECK(GetLastError() == 0x45300002u);

    SetLastError(0x45300003u);
    CHECK(pNtUserRegisterShellPTPListener(listener_b, TRUE) == FALSE);
    CHECK(GetLastError() == 0x45300003u);

    // Unregistering a non-matching window returns TRUE preserving LastError without clearing listener_a.
    SetLastError(0x45300004u);
    CHECK(pNtUserRegisterShellPTPListener(listener_b, FALSE) == TRUE);
    CHECK(GetLastError() == 0x45300004u);

    // 4. Real guest synthetic HID Precision Touchpad (0x0D/0x05) producer -> consumer verification.
    HANDLE hdev = create_ptp_device(pNtUserInitializeInputDeviceInjection);
    CHECK(hdev != NULL);
    CHECK(pSetCursorPos(600, 100) == TRUE);

    // 4a. 1-finger contact must NOT deliver WM_POINTER* to shell listener.
    C453InputValue one_down[5], one_up[5];
    int n1d = 0, n1u = 0;
    push_contact(one_down, &n1d, 0, 1, 200, 200, 1);
    push_contact(one_up,   &n1u, 0, 1, 200, 200, 0);
    CHECK(pNtUserInjectDeviceInput(hdev, one_down, (UINT32)n1d) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, one_up,   (UINT32)n1u) == TRUE);
    DrainStats ds;
    CHECK(drain_pointer_window(pPeekMessageW, NULL, NULL, NULL, listener_a, NULL, 0u, &ds));
    CHECK(ds.total == 0);

    // 4b. 3-finger down + move + up routes real PT_TOUCHPAD (5) WM_POINTER* to listener_a
    //     (without NtUserRegisterPrecisionTouchpadWindow or NtUserRegisterTouchPadCapable).
    C453InputValue f3_down[15], f3_move[15], f3_up[15];
    int n3d = 0, n3m = 0, n3u = 0;
    push_contact(f3_down, &n3d, 0, 1, 200, 400, 1);
    push_contact(f3_down, &n3d, 1, 2, 400, 400, 1);
    push_contact(f3_down, &n3d, 2, 3, 600, 400, 1);
    push_contact(f3_move, &n3m, 0, 1, 250, 350, 1);
    push_contact(f3_move, &n3m, 1, 2, 450, 350, 1);
    push_contact(f3_move, &n3m, 2, 3, 650, 350, 1);
    push_contact(f3_up,   &n3u, 0, 1, 250, 350, 0);
    push_contact(f3_up,   &n3u, 1, 2, 450, 350, 0);
    push_contact(f3_up,   &n3u, 2, 3, 650, 350, 0);

    CHECK(pNtUserInjectDeviceInput(hdev, f3_down, (UINT32)n3d) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f3_move, (UINT32)n3m) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f3_up,   (UINT32)n3u) == TRUE);

    CHECK(drain_pointer_window(
        pPeekMessageW, pGetPointerType, pGetPointerInfo, pGetPointerFrameInfo,
        listener_a, hdev, 3u, &ds));
    CHECK(ds.ptr_down == 3 && ds.ptr_update == 3 && ds.ptr_up == 3);
    CHECK(ds.ptr_enter == 3 && ds.ptr_leave == 3);
    CHECK(ds.bad_type == 0 && ds.bad_target == 0 && ds.bad_source == 0 && ds.bad_frame_count == 0);

    CHECK(drain_pointer_window(pPeekMessageW, NULL, NULL, NULL, app_w, NULL, 0u, &ds));
    CHECK(ds.total == 0);

    // 4c. 4-finger down + up routes real PT_TOUCHPAD (5) WM_POINTER* to listener_a.
    C453InputValue f4_down[20], f4_up[20];
    int n4d = 0, n4u = 0;
    push_contact(f4_down, &n4d, 0, 1, 150, 400, 1);
    push_contact(f4_down, &n4d, 1, 2, 350, 400, 1);
    push_contact(f4_down, &n4d, 2, 3, 550, 400, 1);
    push_contact(f4_down, &n4d, 3, 4, 750, 400, 1);
    push_contact(f4_up,   &n4u, 0, 1, 150, 400, 0);
    push_contact(f4_up,   &n4u, 1, 2, 350, 400, 0);
    push_contact(f4_up,   &n4u, 2, 3, 550, 400, 0);
    push_contact(f4_up,   &n4u, 3, 4, 750, 400, 0);

    CHECK(pNtUserInjectDeviceInput(hdev, f4_down, (UINT32)n4d) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f4_up,   (UINT32)n4u) == TRUE);
    CHECK(drain_pointer_window(
        pPeekMessageW, pGetPointerType, pGetPointerInfo, pGetPointerFrameInfo,
        listener_a, hdev, 4u, &ds));
    CHECK(ds.ptr_down == 4 && ds.ptr_up == 4);
    CHECK(ds.bad_type == 0 && ds.bad_target == 0 && ds.bad_source == 0 && ds.bad_frame_count == 0);

    // 4d. Touchpad disable suppresses shell gesture delivery; re-enable restores it.
    CHECK(pNtUserEnableTouchPad(FALSE) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f3_down, (UINT32)n3d) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f3_up,   (UINT32)n3u) == TRUE);
    CHECK(drain_pointer_window(pPeekMessageW, NULL, NULL, NULL, listener_a, NULL, 0u, &ds));
    CHECK(ds.total == 0);
    CHECK(pNtUserEnableTouchPad(TRUE) == TRUE);

    // 5. Revocation #1: Explicit unregister immediately stops 3-finger delivery & is idempotent.
    SetLastError(0x45300005u);
    CHECK(pNtUserRegisterShellPTPListener(listener_a, FALSE) == TRUE);
    CHECK(GetLastError() == 0x45300005u);

    SetLastError(0x45300006u);
    CHECK(pNtUserRegisterShellPTPListener(listener_a, FALSE) == TRUE);
    CHECK(GetLastError() == 0x45300006u);

    CHECK(pNtUserInjectDeviceInput(hdev, f3_down, (UINT32)n3d) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f3_up,   (UINT32)n3u) == TRUE);
    CHECK(drain_pointer_window(pPeekMessageW, NULL, NULL, NULL, listener_a, NULL, 0u, &ds));
    CHECK(ds.total == 0);

    // 6. Same-process cross-thread window registration succeeds (retail checks ppi, not pti).
    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.class_name = kClass;
    wctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.done_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(wctx.ready_ev != NULL && wctx.done_ev != NULL);
    HANDLE hthr = CreateThread(NULL, 0u, worker_thread_proc, &wctx, 0u, NULL);
    CHECK(hthr != NULL);
    CHECK(WaitForSingleObject(wctx.ready_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.hwnd != NULL);

    SetLastError(0x45300007u);
    CHECK(pNtUserRegisterShellPTPListener(wctx.hwnd, TRUE) == TRUE);
    CHECK(GetLastError() == 0x45300007u);
    CHECK(pNtUserRegisterShellPTPListener(wctx.hwnd, FALSE) == TRUE);

    SetEvent(wctx.done_ev);
    CHECK(WaitForSingleObject(hthr, 5000u) == WAIT_OBJECT_0);
    CloseHandle(hthr);
    CloseHandle(wctx.ready_ev);
    CloseHandle(wctx.done_ev);

    // 7. Revocation #2: Destroying the registered listener releases the slot automatically.
    CHECK(pNtUserRegisterShellPTPListener(listener_b, TRUE) == TRUE);
    HWND destroyed_b = listener_b;
    CHECK(pDestroyWindow(listener_b) == TRUE);
    listener_b = NULL;

    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener(destroyed_b, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // Slot is now free for listener_c; 3-finger delivery routes to listener_c.
    CHECK(pNtUserRegisterShellPTPListener(listener_c, TRUE) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f3_down, (UINT32)n3d) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f3_up,   (UINT32)n3u) == TRUE);
    CHECK(drain_pointer_window(
        pPeekMessageW, pGetPointerType, pGetPointerInfo, pGetPointerFrameInfo,
        listener_c, hdev, 3u, &ds));
    CHECK(ds.ptr_down == 3 && ds.ptr_up == 3);
    CHECK(ds.bad_type == 0 && ds.bad_target == 0 && ds.bad_source == 0 && ds.bad_frame_count == 0);

    // 8. Revocation #3: Destroying the shell window revokes active listener & shell privilege.
    CHECK(pDestroyWindow(shell_w) == TRUE);
    shell_w = NULL;

    CHECK(pNtUserInjectDeviceInput(hdev, f3_down, (UINT32)n3d) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, f3_up,   (UINT32)n3u) == TRUE);
    CHECK(drain_pointer_window(pPeekMessageW, NULL, NULL, NULL, listener_c, NULL, 0u, &ds));
    CHECK(ds.total == 0);

    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener(listener_c, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pNtUserRegisterShellPTPListener(listener_c, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // 9. Clean teardown.
    CHECK(pNtUserRemoveInjectionDevice(hdev) == TRUE);
    CHECK(pDestroyWindow(app_w) == TRUE);
    CHECK(pDestroyWindow(listener_c) == TRUE);
    CHECK(pDestroyWindow(listener_a) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_container453");
    return 0;
}
