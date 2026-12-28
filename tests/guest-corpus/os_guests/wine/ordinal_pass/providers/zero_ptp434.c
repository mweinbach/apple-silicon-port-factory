// Verified Win64 dynamic guest test for win32u!NtUserDownlevelTouchpad,
// user32.dll ordinal-only #2651 (-noname), and genuine guest HID PT_TOUCHPAD
// (5) contact routing for registered Precision Touchpad windows
// (win32u/ptp298/downlevel.rs + user32/input/touch/touchpad.rs):
//   - win32u!NtUserDownlevelTouchpad
//   - user32!#2651 (-noname ordinal-only alias, no named export)
//   - Real guest synthetic HID Precision Touchpad (0x0D/0x05) routing via
//     NtUserRegisterPrecisionTouchpadWindow + NtUserInitializeInputDeviceInjection
//     + NtUserInjectDeviceInput + NtUserSetFeatureReportResponse
//   - GetPointerType, GetPointerInfo, GetPointerFrameInfo, GetPointerTouchInfo,
//     GetPointerPenInfo, and NtUserGetPointerInfoList (PT_POINTER & PT_TOUCHPAD)
//   - Downlevel vertical/horizontal wheel + VK_LCONTROL effects & MK_CONTROL
//   - Unaligned / PAGE_READONLY / 0x4000 PAGE_NOACCESS + PAGE_GUARD checks
//   - Cross-thread denial, device teardown revocation, and WH_MOUSE_LL
//     reentrant teardown without lock-across-callback or cache resurrection.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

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
#ifndef ERROR_NO_DATA
#define ERROR_NO_DATA 232u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef SM_XVIRTUALSCREEN
#define SM_XVIRTUALSCREEN 76
#endif
#ifndef SM_YVIRTUALSCREEN
#define SM_YVIRTUALSCREEN 77
#endif
#ifndef WH_MOUSE_LL
#define WH_MOUSE_LL 14
#endif
#ifndef VK_CONTROL
#define VK_CONTROL 0x11
#endif
#ifndef VK_LCONTROL
#define VK_LCONTROL 0xA2
#endif
#ifndef VK_RCONTROL
#define VK_RCONTROL 0xA3
#endif

#define PTP434_PAGE_STRIDE       0x4000u
#define PTP434_MAX_DRAIN         4096

#define PTP434_PT_POINTER        1u
#define PTP434_PT_TOUCH          2u
#define PTP434_PT_PEN            3u
#define PTP434_PT_TOUCHPAD       5u

#define PTP434_PI_SIZE           96u
#define PTP434_PEN_INFO_SIZE     120u
#define PTP434_TOUCH_INFO_SIZE   144u
#define PTP434_PTI_SIZE          152u

#define PTP434_IMDT_TOUCHPAD     16u
#define PTP434_IMO_INJECTED      2u
#define PTP434_TOUCH_MASK_PRESS  0x0004u
#define PTP434_MK_CONTROL        0x0008u

#define PTP434_WM_KEYDOWN        0x0100u
#define PTP434_WM_KEYUP          0x0101u
#define PTP434_WM_MOUSEMOVE      0x0200u
#define PTP434_WM_LBUTTONDOWN    0x0201u
#define PTP434_WM_RBUTTONDOWN    0x0204u
#define PTP434_WM_MOUSEWHEEL     0x020Au
#define PTP434_WM_MOUSEHWHEEL    0x020Eu
#define PTP434_WM_POINTERUPDATE  0x0245u
#define PTP434_WM_POINTERDOWN    0x0246u
#define PTP434_WM_POINTERUP      0x0247u
#define PTP434_WM_POINTERENTER   0x0249u
#define PTP434_WM_POINTERLEAVE   0x024Au
#define PTP434_WM_USER           0x0400u

#define PTP434_PAGE_GD           0x01u
#define PTP434_USAGE_X           0x30u
#define PTP434_USAGE_Y           0x31u
#define PTP434_PAGE_BTN          0x09u
#define PTP434_USAGE_BTN1        0x01u
#define PTP434_PAGE_DIG          0x0Du
#define PTP434_USAGE_TOUCHPAD    0x05u
#define PTP434_USAGE_PRESSURE    0x30u
#define PTP434_USAGE_TIP         0x42u
#define PTP434_USAGE_CONF        0x47u
#define PTP434_USAGE_CID         0x51u
#define PTP434_USAGE_CMAX        0x55u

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
} PtpUsageProperties;

typedef struct {
    USHORT page;
    USHORT usage;
    INT32  value;
    USHORT index;
} PtpInputValue;

typedef BOOL    (WINAPI *PFN_DownlevelTouchpad)(UINT32, const void *);
typedef BOOL    (WINAPI *PFN_RegisterPrecisionTouchpadWindow)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_RegisterTouchPadCapable)(BOOL);
typedef BOOL    (WINAPI *PFN_InitInputDeviceInj)(USHORT, USHORT, const void *, UINT32, HMONITOR, UINT32, HANDLE *);
typedef BOOL    (WINAPI *PFN_InjectDeviceInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_RemoveInjDevice)(HANDLE);
typedef BOOL    (WINAPI *PFN_SetFeatureReportResponse)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_GetPointerInfoList)(UINT32, UINT32, UINT_PTR, UINT_PTR, SIZE_T, UINT32 *, UINT32 *, void *);

typedef BOOL    (WINAPI *PFN_GetPointerType)(UINT32, UINT32 *);
typedef BOOL    (WINAPI *PFN_GetPointerInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_GetPointerFrameInfo)(UINT32, UINT32 *, void *);
typedef BOOL    (WINAPI *PFN_GetPointerTouchInfo)(UINT32, void *);
typedef BOOL    (WINAPI *PFN_GetPointerPenInfo)(UINT32, void *);
typedef HANDLE  (WINAPI *PFN_CreateSyntheticPointerDevice)(UINT32, UINT32, UINT32);
typedef BOOL    (WINAPI *PFN_InjectSyntheticPointerInput)(HANDLE, const void *, UINT32);
typedef void    (WINAPI *PFN_DestroySyntheticPointerDevice)(HANDLE);
typedef BOOL    (WINAPI *PFN_GetCurrentInputMessageSource)(UINT32 *);
typedef SHORT   (WINAPI *PFN_GetAsyncKeyState)(int);
typedef BOOL    (WINAPI *PFN_SetCursorPos)(int, int);
typedef HWND    (WINAPI *PFN_SetFocus)(HWND);
typedef int     (WINAPI *PFN_GetSystemMetrics)(int);
typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef BOOL    (WINAPI *PFN_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *PFN_DispatchMessageW)(const MSG *);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HHOOK   (WINAPI *PFN_SetWindowsHookExW)(int, HOOKPROC, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *PFN_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *PFN_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);

static PFN_DefWindowProcW    g_def_wndproc    = NULL;
static PFN_RemoveInjDevice   g_remove_inj_dev = NULL;
static PFN_DownlevelTouchpad g_w32u_downlevel = NULL;
static PFN_CallNextHookEx    g_call_next_hook = NULL;

static HANDLE  g_hook_dev        = NULL;
static UINT32  g_hook_pid        = 0u;
static int     g_hook_fired      = 0;
static BOOL    g_hook_remove_ok  = FALSE;
static BOOL    g_hook_reent_ok   = TRUE;
static DWORD   g_hook_reent_err  = 0u;
static int     g_seen_wheel_cnt  = 0;
static int16_t g_seen_wheel_val  = 0;

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0u;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int32_t rd_i32(const unsigned char *p, size_t off) {
    int32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0u;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void encode_downlevel(unsigned char dst[8], uint32_t action, int32_t value) {
    wr_u32(dst, 0, action);
    wr_i32(dst, 4, value);
}

static LRESULT CALLBACK ptp434_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == PTP434_WM_MOUSEWHEEL) {
        g_seen_wheel_cnt++;
        g_seen_wheel_val = (int16_t)(uint16_t)(wp >> 16);
        return 0;
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK teardown_mouse_ll_hook(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && wp == PTP434_WM_MOUSEWHEEL && g_hook_dev != NULL) {
        HANDLE h = g_hook_dev;
        UINT32 pid = g_hook_pid;
        g_hook_dev = NULL;
        g_hook_fired = 1;
        // Executes synchronously inside NtUserDownlevelTouchpad: must not deadlock
        // and must revoke live identity immediately even mid-callback.
        g_hook_remove_ok = g_remove_inj_dev(h);
        if (pid != 0u && g_w32u_downlevel != NULL) {
            unsigned char req[8];
            encode_downlevel(req, 0u, 120);
            SetLastError(0u);
            g_hook_reent_ok = g_w32u_downlevel(pid, req);
            g_hook_reent_err = GetLastError();
        }
    }
    return g_call_next_hook(NULL, code, wp, lp);
}

static void add_prop(PtpUsageProperties *arr, int *n, USHORT page, USHORT usage, INT32 lo, INT32 hi) {
    PtpUsageProperties *p = &arr[(*n)++];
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

static PtpInputValue mk_val(USHORT page, USHORT usage, INT32 val, USHORT idx) {
    PtpInputValue v;
    v.page = page;
    v.usage = usage;
    v.value = val;
    v.index = idx;
    return v;
}

static HANDLE create_ptp_device(PFN_InitInputDeviceInj init_fn) {
    PtpUsageProperties props[8];
    int nprops = 0;
    add_prop(props, &nprops, PTP434_PAGE_GD,  PTP434_USAGE_X,        0, 1000);
    add_prop(props, &nprops, PTP434_PAGE_GD,  PTP434_USAGE_Y,        0, 1000);
    add_prop(props, &nprops, PTP434_PAGE_DIG, PTP434_USAGE_TIP,      0, 1);
    add_prop(props, &nprops, PTP434_PAGE_DIG, PTP434_USAGE_CONF,     0, 1);
    add_prop(props, &nprops, PTP434_PAGE_DIG, PTP434_USAGE_CID,      0, 5);
    add_prop(props, &nprops, PTP434_PAGE_DIG, PTP434_USAGE_CMAX,     1, 5);
    add_prop(props, &nprops, PTP434_PAGE_BTN, PTP434_USAGE_BTN1,     0, 1);
    add_prop(props, &nprops, PTP434_PAGE_DIG, PTP434_USAGE_PRESSURE, 0, 1024);
    HANDLE hdev = NULL;
    if (!init_fn(PTP434_PAGE_DIG, PTP434_USAGE_TOUCHPAD, props, (UINT32)nprops, NULL, 3u, &hdev)) {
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
    int wheel;
    int hwheel;
    int legacy_other;
    UINT32 down_pids[4];
    int down_pid_count;
} DrainStats;

static int drain_window(
    PFN_PeekMessageW peek_fn,
    PFN_DispatchMessageW dispatch_fn,
    HWND hwnd,
    int do_dispatch,
    DrainStats *st
) {
    DrainStats local;
    memset(&local, 0, sizeof(local));
    MSG msg;
    // Only drain input. PM_REMOVE does not validate a pending WM_PAINT.
    while (peek_fn(&msg, hwnd, PTP434_WM_KEYDOWN, PTP434_WM_POINTERLEAVE, PM_REMOVE)) {
        if (local.total >= PTP434_MAX_DRAIN) {
            return 0;
        }
        local.total++;
        switch (msg.message) {
            case PTP434_WM_POINTERENTER:
                local.ptr_enter++;
                break;
            case PTP434_WM_POINTERDOWN:
                if (local.down_pid_count < 4) {
                    local.down_pids[local.down_pid_count++] = (UINT32)(msg.wParam & 0xFFFFu);
                }
                local.ptr_down++;
                break;
            case PTP434_WM_POINTERUPDATE:
                local.ptr_update++;
                break;
            case PTP434_WM_POINTERUP:
                local.ptr_up++;
                break;
            case PTP434_WM_POINTERLEAVE:
                local.ptr_leave++;
                break;
            case PTP434_WM_MOUSEWHEEL:
                local.wheel++;
                break;
            case PTP434_WM_MOUSEHWHEEL:
                local.hwheel++;
                break;
            case PTP434_WM_MOUSEMOVE:
            case PTP434_WM_LBUTTONDOWN:
            case PTP434_WM_RBUTTONDOWN:
            case PTP434_WM_KEYDOWN:
                local.legacy_other++;
                break;
            default:
                break;
        }
        if (do_dispatch && dispatch_fn != NULL) {
            dispatch_fn(&msg);
        }
    }
    if (st != NULL) {
        *st = local;
    }
    return 1;
}

static int clear_current_frame(PFN_PostMessageW post_fn, PFN_PeekMessageW peek_fn, HWND hwnd) {
    if (!post_fn(hwnd, PTP434_WM_USER, 0, 0)) {
        return 0;
    }
    MSG msg;
    return peek_fn(&msg, hwnd, PTP434_WM_USER, PTP434_WM_USER, PM_REMOVE) != FALSE;
}

typedef struct {
    PFN_DownlevelTouchpad fn_w32u;
    PFN_DownlevelTouchpad fn_u32;
    UINT32 pointer_id;
    BOOL   w32u_ret;
    DWORD  w32u_err;
    BOOL   u32_ret;
    DWORD  u32_err;
} ForeignThreadCtx;

static DWORD WINAPI foreign_downlevel_thread(LPVOID param) {
    ForeignThreadCtx *ctx = (ForeignThreadCtx *)param;
    unsigned char req[8];
    encode_downlevel(req, 0u, 120);

    SetLastError(0u);
    ctx->w32u_ret = ctx->fn_w32u(ctx->pointer_id, req);
    ctx->w32u_err = GetLastError();

    SetLastError(0u);
    ctx->u32_ret = ctx->fn_u32(ctx->pointer_id, req);
    ctx->u32_err = GetLastError();
    return 0u;
}

static int verify_foreign_thread_denied(
    PFN_DownlevelTouchpad fn_w32u,
    PFN_DownlevelTouchpad fn_u32,
    UINT32 pid
) {
    ForeignThreadCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.fn_w32u = fn_w32u;
    ctx.fn_u32 = fn_u32;
    ctx.pointer_id = pid;
    ctx.w32u_ret = TRUE;
    ctx.u32_ret = TRUE;

    HANDLE hth = CreateThread(NULL, 0, foreign_downlevel_thread, &ctx, 0, NULL);
    if (hth == NULL) {
        return 0;
    }
    DWORD wait_rc = WaitForSingleObject(hth, 5000u);
    DWORD exit_code = 1u;
    BOOL got_code = GetExitCodeThread(hth, &exit_code);
    CloseHandle(hth);
    if (wait_rc != WAIT_OBJECT_0 || !got_code || exit_code != 0u) {
        return 0;
    }
    return ctx.w32u_ret == FALSE && ctx.w32u_err == ERROR_ACCESS_DENIED
        && ctx.u32_ret == FALSE && ctx.u32_err == ERROR_ACCESS_DENIED;
}

int main(void) {
    CHECK(sizeof(PtpUsageProperties) == 32u);
    CHECK(sizeof(PtpInputValue) == 12u);

    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    BIND(w32u, NtUserDownlevelTouchpad, PFN_DownlevelTouchpad);
    BIND(w32u, NtUserRegisterPrecisionTouchpadWindow, PFN_RegisterPrecisionTouchpadWindow);
    BIND(w32u, NtUserRegisterTouchPadCapable, PFN_RegisterTouchPadCapable);
    BIND(w32u, NtUserInitializeInputDeviceInjection, PFN_InitInputDeviceInj);
    BIND(w32u, NtUserInjectDeviceInput, PFN_InjectDeviceInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);
    BIND(w32u, NtUserSetFeatureReportResponse, PFN_SetFeatureReportResponse);
    BIND(w32u, NtUserGetPointerInfoList, PFN_GetPointerInfoList);

    BIND_ORD(u32, 2651, pU32DownlevelTouchpad, PFN_DownlevelTouchpad);

    BIND(u32, GetPointerType, PFN_GetPointerType);
    BIND(u32, GetPointerInfo, PFN_GetPointerInfo);
    BIND(u32, GetPointerFrameInfo, PFN_GetPointerFrameInfo);
    BIND(u32, GetPointerTouchInfo, PFN_GetPointerTouchInfo);
    BIND(u32, GetPointerPenInfo, PFN_GetPointerPenInfo);
    BIND(u32, CreateSyntheticPointerDevice, PFN_CreateSyntheticPointerDevice);
    BIND(u32, InjectSyntheticPointerInput, PFN_InjectSyntheticPointerInput);
    BIND(u32, DestroySyntheticPointerDevice, PFN_DestroySyntheticPointerDevice);
    BIND(u32, GetCurrentInputMessageSource, PFN_GetCurrentInputMessageSource);
    BIND(u32, GetAsyncKeyState, PFN_GetAsyncKeyState);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    BIND(u32, SetFocus, PFN_SetFocus);
    BIND(u32, GetSystemMetrics, PFN_GetSystemMetrics);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, PostMessageW, PFN_PostMessageW);
    BIND(u32, DispatchMessageW, PFN_DispatchMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SetWindowsHookExW, PFN_SetWindowsHookExW);
    BIND(u32, UnhookWindowsHookEx, PFN_UnhookWindowsHookEx);
    BIND(u32, CallNextHookEx, PFN_CallNextHookEx);

    g_def_wndproc    = pDefWindowProcW;
    g_remove_inj_dev = pNtUserRemoveInjectionDevice;
    g_w32u_downlevel = pNtUserDownlevelTouchpad;
    g_call_next_hook = pCallNextHookEx;

    // 1. Verify USER32 #2651 is strictly ordinal-only (no named export on user32.dll).
    CHECK(GetProcAddress(u32, "DownlevelTouchpad") == NULL);
    CHECK(GetProcAddress(u32, "NtUserDownlevelTouchpad") == NULL);
    CHECK(GetProcAddress(u32, "#2651") == NULL);

    // 2. Create registered and unregistered guest windows + 0x4000-stride guard pages.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    LPCWSTR kClass = L"ZeroPtp434Wnd";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = ptp434_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND reg_w = pCreateWindowExW(0, kClass, L"reg", WS_POPUP | WS_VISIBLE, 40, 40, 220, 200, NULL, NULL, hinst, NULL);
    HWND unreg_w = pCreateWindowExW(0, kClass, L"unreg", WS_POPUP | WS_VISIBLE, 300, 40, 220, 200, NULL, NULL, hinst, NULL);
    CHECK(reg_w != NULL && unreg_w != NULL);
    CHECK(pNtUserRegisterPrecisionTouchpadWindow(reg_w, TRUE) == TRUE);
    CHECK(pNtUserRegisterTouchPadCapable(TRUE) == TRUE);
    CHECK(pSetCursorPos(120, 120) == TRUE);
    pSetFocus(reg_w);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));
    CHECK(drain_window(pPeekMessageW, NULL, unreg_w, 0, NULL));
    CHECK(clear_current_frame(pPostMessageW, pPeekMessageW, reg_w));

    unsigned char *guard_region = (unsigned char *)VirtualAlloc(
        NULL, PTP434_PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_region != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard_region + PTP434_PAGE_STRIDE, PTP434_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // 3. Parameter range, probe order, checked memory, and PAGE_NOACCESS / PAGE_GUARD boundaries.
    static const UINT32 bad_ids[4] = { 0u, 1u, 0x10000u, 0xFFFFFFFFu };
    for (size_t i = 0; i < 4; i++) {
        CHECK(pNtUserDownlevelTouchpad(bad_ids[i], NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(pU32DownlevelTouchpad(bad_ids[i], NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    }

    static const UINT32 edge_ok_ids[2] = { 2u, 65535u };
    for (size_t i = 0; i < 2; i++) {
        CHECK(pNtUserDownlevelTouchpad(edge_ok_ids[i], NULL) == FALSE && GetLastError() == ERROR_NOACCESS);
        CHECK(pU32DownlevelTouchpad(edge_ok_ids[i], NULL) == FALSE && GetLastError() == ERROR_NOACCESS);
        CHECK(pNtUserDownlevelTouchpad(edge_ok_ids[i], (const void *)(uintptr_t)0x1000u) == FALSE && GetLastError() == ERROR_NOACCESS);
        CHECK(pU32DownlevelTouchpad(edge_ok_ids[i], (const void *)(uintptr_t)0x1000u) == FALSE && GetLastError() == ERROR_NOACCESS);
    }

    unsigned char *straddle = guard_region + PTP434_PAGE_STRIDE - 4u;
    wr_u32(straddle, 0, 0u);
    CHECK(pNtUserDownlevelTouchpad(2u, straddle) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32DownlevelTouchpad(2u, straddle) == FALSE && GetLastError() == ERROR_NOACCESS);

    CHECK(VirtualProtect(guard_region + PTP434_PAGE_STRIDE, PTP434_PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot) == TRUE);
    CHECK(pNtUserDownlevelTouchpad(2u, straddle) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(pU32DownlevelTouchpad(2u, straddle) == FALSE && GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualProtect(guard_region + PTP434_PAGE_STRIDE, PTP434_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // Exact 8-byte tail flush before PAGE_NOACCESS passes memory probe (fails on auth / action, not NOACCESS).
    unsigned char *flush_tail = guard_region + PTP434_PAGE_STRIDE - 8u;
    encode_downlevel(flush_tail, 0u, 120);
    CHECK(pNtUserDownlevelTouchpad(65535u, flush_tail) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pU32DownlevelTouchpad(65535u, flush_tail) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);

    static const UINT32 bad_actions[3] = { 3u, 4u, 0xFFFFFFFFu };
    for (size_t i = 0; i < 3; i++) {
        encode_downlevel(flush_tail, bad_actions[i], 120);
        CHECK(pNtUserDownlevelTouchpad(2u, flush_tail) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(pU32DownlevelTouchpad(2u, flush_tail) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // 4. Genuine guest HID PT_TOUCHPAD (5) routing on registered vs unregistered windows,
    //    GetPointerType / GetPointerInfo / GetPointerFrameInfo / NtUserGetPointerInfoList,
    //    and feature-report contact clamping.
    HANDLE hdev = create_ptp_device(pNtUserInitializeInputDeviceInjection);
    CHECK(hdev != NULL);

    PtpInputValue two_down[9] = {
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_TIP,      1,   0),
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_CID,      0,   0),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_X,        300, 0),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_Y,        300, 0),
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_PRESSURE, 320, 0),
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_TIP,      1,   1),
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_CID,      1,   1),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_X,        400, 1),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_Y,        300, 1),
    };
    PtpInputValue two_pan[8] = {
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_TIP, 1,   0),
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_CID, 0,   0),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_X,   300, 0),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_Y,   350, 0),
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_TIP, 1,   1),
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_CID, 1,   1),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_X,   400, 1),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_Y,   350, 1),
    };
    PtpInputValue lift_all[1] = {
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_TIP, 0, 0),
    };

    CHECK(pNtUserInjectDeviceInput(hdev, two_down, 9u) == TRUE);
    DrainStats ds_down, ds_unreg;
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, &ds_down));
    CHECK(drain_window(pPeekMessageW, NULL, unreg_w, 0, &ds_unreg));
    CHECK(ds_unreg.total == 0);
    CHECK(ds_down.ptr_enter == 2 && ds_down.ptr_down == 2 && ds_down.down_pid_count == 2);
    CHECK(ds_down.wheel == 0 && ds_down.hwheel == 0 && ds_down.legacy_other == 0);

    UINT32 pid0 = ds_down.down_pids[0];
    UINT32 pid1 = ds_down.down_pids[1];
    CHECK(pid0 >= 2u && pid0 <= 65535u && pid1 >= 2u && pid1 <= 65535u && pid0 != pid1);

    // Current frame is the 2-contact PT_TOUCHPAD DOWN frame: verify message source & pointer info APIs.
    UINT32 msg_src[2] = { 0u, 0u };
    CHECK(pGetCurrentInputMessageSource(msg_src) == TRUE);
    CHECK(msg_src[0] == PTP434_IMDT_TOUCHPAD && msg_src[1] == PTP434_IMO_INJECTED);

    UINT32 ptr_kind = 0u;
    CHECK(pGetPointerType(pid0, &ptr_kind) == TRUE && ptr_kind == PTP434_PT_TOUCHPAD);
    ptr_kind = 0u;
    CHECK(pGetPointerType(pid1, &ptr_kind) == TRUE && ptr_kind == PTP434_PT_TOUCHPAD);

    // Unaligned GetPointerInfo (96B) verifies PT_TOUCHPAD kind, device handle, target HWND, and raw coords.
    unsigned char pi_raw[PTP434_PI_SIZE + 4u];
    memset(pi_raw, 0, sizeof(pi_raw));
    unsigned char *pi_unaligned = pi_raw + 1u;
    CHECK(pGetPointerInfo(pid0, pi_unaligned) == TRUE);
    CHECK(rd_u32(pi_unaligned, 0) == PTP434_PT_TOUCHPAD);
    CHECK(rd_u32(pi_unaligned, 4) == pid0);
    CHECK(rd_u64(pi_unaligned, 16) == (uint64_t)(uintptr_t)hdev);
    CHECK(rd_u64(pi_unaligned, 24) == (uint64_t)(uintptr_t)reg_w);
    CHECK(rd_i32(pi_unaligned, 48) == 300 && rd_i32(pi_unaligned, 52) == 300);

    // Unaligned GetPointerFrameInfo returns both 96B contacts.
    unsigned char frame_raw[PTP434_PI_SIZE * 2u + 4u];
    memset(frame_raw, 0, sizeof(frame_raw));
    unsigned char *frame_unaligned = frame_raw + 1u;
    UINT32 frame_cnt = 2u;
    CHECK(pGetPointerFrameInfo(pid0, &frame_cnt, frame_unaligned) == TRUE && frame_cnt == 2u);
    CHECK(rd_u32(frame_unaligned, 0) == PTP434_PT_TOUCHPAD && rd_u32(frame_unaligned, 4) == pid0);
    CHECK(rd_u64(frame_unaligned, 16) == (uint64_t)(uintptr_t)hdev);
    CHECK(rd_u32(frame_unaligned + PTP434_PI_SIZE, 0) == PTP434_PT_TOUCHPAD);
    CHECK(rd_u32(frame_unaligned + PTP434_PI_SIZE, 4) == pid1);

    // Unaligned NtUserGetPointerInfoList(PT_TOUCHPAD = 5, 144B) returns both contacts including pressure.
    unsigned char list_raw[PTP434_TOUCH_INFO_SIZE * 2u + 4u];
    memset(list_raw, 0, sizeof(list_raw));
    unsigned char *list_unaligned = list_raw + 1u;
    UINT32 entries = 1u, pointers = 2u;
    CHECK(pNtUserGetPointerInfoList(pid0, PTP434_PT_TOUCHPAD, 0, 0, PTP434_TOUCH_INFO_SIZE, &entries, &pointers, list_unaligned) == TRUE);
    CHECK(entries == 1u && pointers == 2u);
    CHECK(rd_u32(list_unaligned, 0) == PTP434_PT_TOUCHPAD && rd_u32(list_unaligned, 4) == pid0);
    CHECK(rd_u32(list_unaligned, 100) == PTP434_TOUCH_MASK_PRESS && rd_u32(list_unaligned, 140) == 320u);
    CHECK(rd_u32(list_unaligned + PTP434_TOUCH_INFO_SIZE, 0) == PTP434_PT_TOUCHPAD);
    CHECK(rd_u32(list_unaligned + PTP434_TOUCH_INFO_SIZE, 4) == pid1);
    CHECK(rd_i32(list_unaligned + PTP434_TOUCH_INFO_SIZE, 48) == 400);
    CHECK(rd_u32(list_unaligned + PTP434_TOUCH_INFO_SIZE, 140) == 0u);

    // Aliased single-contact NtUserGetPointerInfoList selects second contact (pid1) directly.
    unsigned char single_raw[PTP434_TOUCH_INFO_SIZE + 4u];
    memset(single_raw, 0, sizeof(single_raw));
    UINT32 single_cnt = 1u;
    CHECK(pNtUserGetPointerInfoList(pid1, PTP434_PT_TOUCHPAD, 0, 0, PTP434_TOUCH_INFO_SIZE, &single_cnt, &single_cnt, single_raw + 1u) == TRUE);
    CHECK(single_cnt == 1u && rd_u32(single_raw + 1u, 4) == pid1 && rd_i32(single_raw + 1u, 48) == 400);

    // NtUserGetPointerInfoList(PT_POINTER = 1, 96B) + invalid stride + guard straddle checks.
    entries = 1u;
    pointers = 2u;
    memset(frame_raw, 0, sizeof(frame_raw));
    CHECK(pNtUserGetPointerInfoList(pid0, PTP434_PT_POINTER, 0, 0, PTP434_PI_SIZE, &entries, &pointers, frame_unaligned) == TRUE);
    CHECK(entries == 1u && pointers == 2u && rd_u32(frame_unaligned, 0) == PTP434_PT_TOUCHPAD);

    entries = 1u;
    pointers = 1u;
    CHECK(pNtUserGetPointerInfoList(pid0, PTP434_PT_TOUCHPAD, 0, 0, PTP434_PI_SIZE, &entries, &pointers, pi_unaligned) == FALSE
          && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pGetPointerInfo(pid0, straddle) == FALSE && GetLastError() == ERROR_NOACCESS);
    entries = 1u;
    pointers = 1u;
    CHECK(pNtUserGetPointerInfoList(pid0, PTP434_PT_TOUCHPAD, 0, 0, PTP434_TOUCH_INFO_SIZE, &entries, &pointers, straddle) == FALSE
          && GetLastError() == ERROR_NOACCESS);

    // PT_TOUCH and PT_PEN queries on a PT_TOUCHPAD contact fail with ERROR_NO_DATA (232).
    unsigned char touch_out[PTP434_TOUCH_INFO_SIZE];
    unsigned char pen_out[PTP434_PEN_INFO_SIZE];
    memset(touch_out, 0, sizeof(touch_out));
    memset(pen_out, 0, sizeof(pen_out));
    CHECK(pGetPointerTouchInfo(pid0, touch_out) == FALSE && GetLastError() == ERROR_NO_DATA);
    CHECK(pGetPointerPenInfo(pid0, pen_out) == FALSE && GetLastError() == ERROR_NO_DATA);

    // Cross-thread denial while PT_TOUCHPAD frame is current on main thread.
    CHECK(verify_foreign_thread_denied(pNtUserDownlevelTouchpad, pU32DownlevelTouchpad, pid0));

    // Finish 2-finger pan + lift on registered target: 2 UPDATE, 2 UP, 2 LEAVE, ZERO legacy translation.
    CHECK(pNtUserInjectDeviceInput(hdev, two_pan, 8u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, lift_all, 1u) == TRUE);
    DrainStats ds_rest;
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, &ds_rest));
    CHECK(drain_window(pPeekMessageW, NULL, unreg_w, 0, &ds_unreg));
    CHECK(ds_unreg.total == 0);
    CHECK(ds_rest.ptr_update == 2 && ds_rest.ptr_up == 2 && ds_rest.ptr_leave == 2);
    CHECK(ds_rest.wheel == 0 && ds_rest.hwheel == 0 && ds_rest.legacy_other == 0);

    // Cursor over unregistered window: legacy 2-finger pan emits WM_MOUSEWHEEL and zero WM_POINTER*.
    CHECK(pSetCursorPos(360, 120) == TRUE);
    pSetFocus(unreg_w);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));
    CHECK(drain_window(pPeekMessageW, NULL, unreg_w, 0, NULL));
    CHECK(pNtUserInjectDeviceInput(hdev, two_down, 9u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, two_pan, 8u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, lift_all, 1u) == TRUE);
    DrainStats ds_r2, ds_u2;
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, &ds_r2));
    CHECK(drain_window(pPeekMessageW, NULL, unreg_w, 0, &ds_u2));
    CHECK(ds_r2.total == 0);
    CHECK(ds_u2.wheel >= 1 && ds_u2.ptr_down == 0 && ds_u2.ptr_update == 0 && ds_u2.ptr_up == 0);

    // Unregistering reg_w returns it cleanly to legacy wheel translation.
    CHECK(pNtUserRegisterPrecisionTouchpadWindow(reg_w, FALSE) == TRUE);
    CHECK(pSetCursorPos(120, 120) == TRUE);
    pSetFocus(reg_w);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));
    CHECK(pNtUserInjectDeviceInput(hdev, two_down, 9u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, two_pan, 8u) == TRUE);
    CHECK(pNtUserInjectDeviceInput(hdev, lift_all, 1u) == TRUE);
    DrainStats ds_unreg_back;
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, &ds_unreg_back));
    CHECK(ds_unreg_back.wheel >= 1 && ds_unreg_back.ptr_down == 0 && ds_unreg_back.ptr_update == 0 && ds_unreg_back.ptr_up == 0);

    // Feature-report contact clamping (max_contacts = 1) bounds PT_TOUCHPAD contacts.
    HANDLE hdev_clamp = create_ptp_device(pNtUserInitializeInputDeviceInjection);
    CHECK(hdev_clamp != NULL);
    PtpInputValue clamp_one[1] = { mk_val(PTP434_PAGE_DIG, PTP434_USAGE_CMAX, 1, 0) };
    CHECK(pNtUserSetFeatureReportResponse(hdev_clamp, clamp_one, 1u) == TRUE);
    CHECK(pNtUserRegisterPrecisionTouchpadWindow(reg_w, TRUE) == TRUE);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));
    CHECK(pNtUserInjectDeviceInput(hdev_clamp, two_down, 9u) == TRUE);
    DrainStats ds_clamp;
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, &ds_clamp));
    CHECK(ds_clamp.ptr_down == 1);
    CHECK(pNtUserInjectDeviceInput(hdev_clamp, lift_all, 1u) == TRUE);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));
    CHECK(pNtUserRemoveInjectionDevice(hdev_clamp) == TRUE);
    CHECK(pNtUserRemoveInjectionDevice(hdev) == TRUE);
    CHECK(clear_current_frame(pPostMessageW, pPeekMessageW, reg_w));

    // 5. Wrong pointer kind (PT_TOUCH and PT_PEN) -> ERROR_INVALID_PARAMETER (87).
    int rel_x = 120 - pGetSystemMetrics(SM_XVIRTUALSCREEN);
    int rel_y = 120 - pGetSystemMetrics(SM_YVIRTUALSCREEN);
    unsigned char vwheel_pos[8];
    encode_downlevel(vwheel_pos, 0u, 120);

    HANDLE touch_dev = pCreateSyntheticPointerDevice(PTP434_PT_TOUCH, 1u, 3u);
    CHECK(touch_dev != NULL);
    unsigned char synth_pkt[PTP434_PTI_SIZE];
    memset(synth_pkt, 0, sizeof(synth_pkt));
    wr_u32(synth_pkt, 0, PTP434_PT_TOUCH);
    wr_u32(synth_pkt, 8, PTP434_PT_TOUCH);
    wr_u32(synth_pkt, 12, 1u);
    wr_u32(synth_pkt, 20, 0x00010006u); // DOWN | IN_RANGE | IN_CONTACT
    wr_i32(synth_pkt, 40, rel_x);
    wr_i32(synth_pkt, 44, rel_y);
    CHECK(pInjectSyntheticPointerInput(touch_dev, synth_pkt, 1u) == TRUE);
    MSG pmsg;
    CHECK(pPeekMessageW(&pmsg, reg_w, PTP434_WM_POINTERDOWN, PTP434_WM_POINTERDOWN, PM_REMOVE) == TRUE);
    UINT32 touch_pid = (UINT32)(pmsg.wParam & 0xFFFFu);
    CHECK(pNtUserDownlevelTouchpad(touch_pid, vwheel_pos) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pU32DownlevelTouchpad(touch_pid, vwheel_pos) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserDownlevelTouchpad(touch_pid + 1u, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    pDestroySyntheticPointerDevice(touch_dev);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));

    HANDLE pen_dev = pCreateSyntheticPointerDevice(PTP434_PT_PEN, 1u, 3u);
    CHECK(pen_dev != NULL);
    memset(synth_pkt, 0, sizeof(synth_pkt));
    wr_u32(synth_pkt, 0, PTP434_PT_PEN);
    wr_u32(synth_pkt, 8, PTP434_PT_PEN);
    wr_u32(synth_pkt, 12, 1u);
    wr_u32(synth_pkt, 20, 0x00010006u);
    wr_i32(synth_pkt, 40, rel_x);
    wr_i32(synth_pkt, 44, rel_y);
    CHECK(pInjectSyntheticPointerInput(pen_dev, synth_pkt, 1u) == TRUE);
    CHECK(pPeekMessageW(&pmsg, reg_w, PTP434_WM_POINTERDOWN, PTP434_WM_POINTERDOWN, PM_REMOVE) == TRUE);
    UINT32 pen_pid = (UINT32)(pmsg.wParam & 0xFFFFu);
    CHECK(pNtUserDownlevelTouchpad(pen_pid, vwheel_pos) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pU32DownlevelTouchpad(pen_pid, vwheel_pos) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    pDestroySyntheticPointerDevice(pen_dev);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));
    CHECK(clear_current_frame(pPostMessageW, pPeekMessageW, reg_w));

    // 6. Authorized downlevel actions (vwheel, hwheel, VK_LCONTROL), unaligned PAGE_READONLY,
    //    LastError preservation, shared cache between win32u and user32!#2651, and cross-thread denial.
    HANDLE dev1 = create_ptp_device(pNtUserInitializeInputDeviceInjection);
    HANDLE dev2 = create_ptp_device(pNtUserInitializeInputDeviceInjection);
    CHECK(dev1 != NULL && dev2 != NULL);

    PtpInputValue one_down[4] = {
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_TIP, 1,   0),
        mk_val(PTP434_PAGE_DIG, PTP434_USAGE_CID, 0,   0),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_X,   300, 0),
        mk_val(PTP434_PAGE_GD,  PTP434_USAGE_Y,   300, 0),
    };
    CHECK(pNtUserInjectDeviceInput(dev1, one_down, 4u) == TRUE);
    CHECK(pPeekMessageW(&pmsg, reg_w, PTP434_WM_POINTERDOWN, PTP434_WM_POINTERDOWN, PM_REMOVE) == TRUE);
    UINT32 ptp_pid = (UINT32)(pmsg.wParam & 0xFFFFu);

    // Wrong pointer_id while PT_TOUCHPAD frame is current -> ERROR_ACCESS_DENIED (5).
    CHECK(pNtUserDownlevelTouchpad(ptp_pid + 1u, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pU32DownlevelTouchpad(ptp_pid + 1u, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);

    // Invalid action with valid current PT_TOUCHPAD frame -> ERROR_INVALID_PARAMETER (87).
    unsigned char bad_act[8];
    encode_downlevel(bad_act, 99u, 0);
    CHECK(pNtUserDownlevelTouchpad(ptp_pid, bad_act) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pU32DownlevelTouchpad(ptp_pid, bad_act) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

    // Unaligned PAGE_READONLY input: action 0 vertical wheel truncates value as u16 (0x123400F0 -> +240).
    encode_downlevel(guard_region + 1u, 0u, (int32_t)0x123400F0u);
    CHECK(VirtualProtect(guard_region, PTP434_PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
    SetLastError(0x43400001u);
    CHECK(pNtUserDownlevelTouchpad(ptp_pid, guard_region + 1u) == TRUE);
    CHECK(GetLastError() == 0x43400001u);

    MSG wmsg;
    CHECK(pPeekMessageW(&wmsg, reg_w, PTP434_WM_MOUSEWHEEL, PTP434_WM_MOUSEWHEEL, PM_REMOVE) == TRUE);
    CHECK((int16_t)(uint16_t)(wmsg.wParam >> 16) == 240);
    msg_src[0] = 0u;
    msg_src[1] = 0u;
    CHECK(pGetCurrentInputMessageSource(msg_src) == TRUE);
    CHECK(msg_src[0] == PTP434_IMDT_TOUCHPAD && msg_src[1] == PTP434_IMO_INJECTED);

    // Retrieving WM_MOUSEWHEEL cleared CURRENT to NoFrame, yet USER32 #2651 shares the cached
    // (ptp_pid, dev1) authority on this thread! Action 1 horizontal wheel truncates 0xABCDFF88 -> -120.
    unsigned char hwheel_neg[8];
    encode_downlevel(hwheel_neg, 1u, (int32_t)0xABCDFF88u);
    SetLastError(0x43400002u);
    CHECK(pU32DownlevelTouchpad(ptp_pid, hwheel_neg) == TRUE);
    CHECK(GetLastError() == 0x43400002u);
    CHECK(pPeekMessageW(&wmsg, reg_w, PTP434_WM_MOUSEHWHEEL, PTP434_WM_MOUSEHWHEEL, PM_REMOVE) == TRUE);
    CHECK((int16_t)(uint16_t)(wmsg.wParam >> 16) == -120);
    msg_src[0] = 0u;
    msg_src[1] = 0u;
    CHECK(pGetCurrentInputMessageSource(msg_src) == TRUE);
    CHECK(msg_src[0] == PTP434_IMDT_TOUCHPAD && msg_src[1] == PTP434_IMO_INJECTED);

    // Foreign thread MUST be denied on the cached path too (both win32u and #2651).
    CHECK(verify_foreign_thread_denied(pNtUserDownlevelTouchpad, pU32DownlevelTouchpad, ptp_pid));

    // Wrong pointer_id on cached path -> ERROR_ACCESS_DENIED (5).
    CHECK(pNtUserDownlevelTouchpad(ptp_pid + 1u, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pU32DownlevelTouchpad(ptp_pid + 1u, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);

    // Action 2: VK_LCONTROL down (nonzero 0x00010000 with zero low-16) and up (0),
    // verifying VK_LCONTROL vs VK_RCONTROL, WM_KEYDOWN scan code 0x1D non-extended, and MK_CONTROL on wheel.
    unsigned char lctrl_down[8];
    unsigned char lctrl_up[8];
    encode_downlevel(lctrl_down, 2u, 0x00010000);
    encode_downlevel(lctrl_up, 2u, 0);

    SetLastError(0x43400003u);
    CHECK(pU32DownlevelTouchpad(ptp_pid, lctrl_down) == TRUE && GetLastError() == 0x43400003u);
    CHECK(((uint16_t)pGetAsyncKeyState(VK_LCONTROL) & 0x8000u) != 0u);
    CHECK(((uint16_t)pGetAsyncKeyState(VK_CONTROL) & 0x8000u) != 0u);
    CHECK(((uint16_t)pGetAsyncKeyState(VK_RCONTROL) & 0x8000u) == 0u);

    MSG kmsg;
    CHECK(pPeekMessageW(&kmsg, reg_w, PTP434_WM_KEYDOWN, PTP434_WM_KEYDOWN, PM_REMOVE) == TRUE);
    CHECK(kmsg.wParam == (WPARAM)VK_CONTROL);
    CHECK((((uint32_t)kmsg.lParam >> 16) & 0xFFu) == 0x1Du);
    CHECK(((uint32_t)kmsg.lParam & (1u << 24)) == 0u);

    CHECK(pNtUserDownlevelTouchpad(ptp_pid, vwheel_pos) == TRUE);
    CHECK(pPeekMessageW(&wmsg, reg_w, PTP434_WM_MOUSEWHEEL, PTP434_WM_MOUSEWHEEL, PM_REMOVE) == TRUE);
    CHECK((wmsg.wParam & PTP434_MK_CONTROL) != 0u);
    CHECK((int16_t)(uint16_t)(wmsg.wParam >> 16) == 120);

    SetLastError(0x43400004u);
    CHECK(pNtUserDownlevelTouchpad(ptp_pid, lctrl_up) == TRUE && GetLastError() == 0x43400004u);
    CHECK(((uint16_t)pGetAsyncKeyState(VK_LCONTROL) & 0x8000u) == 0u);
    CHECK(((uint16_t)pGetAsyncKeyState(VK_CONTROL) & 0x8000u) == 0u);
    CHECK(pPeekMessageW(&kmsg, reg_w, PTP434_WM_KEYUP, PTP434_WM_KEYUP, PM_REMOVE) == TRUE);
    CHECK(kmsg.wParam == (WPARAM)VK_CONTROL);

    // 7. Device revocation: removing unrelated dev2 preserves dev1; removing dev1 revokes immediately.
    CHECK(pNtUserRemoveInjectionDevice(dev2) == TRUE);
    CHECK(pU32DownlevelTouchpad(ptp_pid, vwheel_pos) == TRUE);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));
    CHECK(clear_current_frame(pPostMessageW, pPeekMessageW, reg_w));

    CHECK(pNtUserRemoveInjectionDevice(dev1) == TRUE);
    CHECK(pNtUserDownlevelTouchpad(ptp_pid, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pU32DownlevelTouchpad(ptp_pid, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);

    // Removing a device while its PT_TOUCHPAD frame is still CURRENT revokes immediately.
    HANDLE dev3 = create_ptp_device(pNtUserInitializeInputDeviceInjection);
    CHECK(dev3 != NULL);
    CHECK(pNtUserInjectDeviceInput(dev3, one_down, 4u) == TRUE);
    CHECK(pPeekMessageW(&pmsg, reg_w, PTP434_WM_POINTERDOWN, PTP434_WM_POINTERDOWN, PM_REMOVE) == TRUE);
    UINT32 ptp_pid3 = (UINT32)(pmsg.wParam & 0xFFFFu);
    CHECK(pNtUserRemoveInjectionDevice(dev3) == TRUE);
    CHECK(pNtUserDownlevelTouchpad(ptp_pid3, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pU32DownlevelTouchpad(ptp_pid3, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(drain_window(pPeekMessageW, NULL, reg_w, 0, NULL));
    CHECK(clear_current_frame(pPostMessageW, pPeekMessageW, reg_w));

    // 8. Reentrant WH_MOUSE_LL teardown inside #2651: no lock held across callback,
    //    immediate mid-callback revocation, wheel still delivered, cache NOT resurrected.
    HHOOK hhook = pSetWindowsHookExW(WH_MOUSE_LL, teardown_mouse_ll_hook, NULL, 0u);
    CHECK(hhook != NULL);
    HANDLE dev4 = create_ptp_device(pNtUserInitializeInputDeviceInjection);
    CHECK(dev4 != NULL);
    CHECK(pNtUserInjectDeviceInput(dev4, one_down, 4u) == TRUE);
    CHECK(pPeekMessageW(&pmsg, reg_w, PTP434_WM_POINTERDOWN, PTP434_WM_POINTERDOWN, PM_REMOVE) == TRUE);
    UINT32 ptp_pid4 = (UINT32)(pmsg.wParam & 0xFFFFu);

    g_hook_dev = dev4;
    g_hook_pid = ptp_pid4;
    g_hook_fired = 0;
    g_hook_remove_ok = FALSE;
    g_hook_reent_ok = TRUE;
    g_hook_reent_err = 0u;
    g_seen_wheel_cnt = 0;
    g_seen_wheel_val = 0;

    SetLastError(0x43400005u);
    CHECK(pU32DownlevelTouchpad(ptp_pid4, vwheel_pos) == TRUE);
    CHECK(GetLastError() == 0x43400005u);
    CHECK(g_hook_fired == 1 && g_hook_remove_ok == TRUE);
    CHECK(g_hook_reent_ok == FALSE && g_hook_reent_err == ERROR_ACCESS_DENIED);

    CHECK(drain_window(pPeekMessageW, pDispatchMessageW, reg_w, 1, NULL));
    CHECK(g_seen_wheel_cnt == 1 && g_seen_wheel_val == 120);
    CHECK(clear_current_frame(pPostMessageW, pPeekMessageW, reg_w));

    // Cache must NOT have been resurrected after teardown inside WH_MOUSE_LL.
    CHECK(pNtUserDownlevelTouchpad(ptp_pid4, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pU32DownlevelTouchpad(ptp_pid4, vwheel_pos) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pUnhookWindowsHookEx(hhook) == TRUE);

    // 9. Clean teardown.
    CHECK(VirtualFree(guard_region, 0u, MEM_RELEASE) == TRUE);
    CHECK(pNtUserRegisterTouchPadCapable(FALSE) == TRUE);
    CHECK(pNtUserRegisterPrecisionTouchpadWindow(reg_w, FALSE) == TRUE);
    CHECK(pDestroyWindow(unreg_w) == TRUE);
    CHECK(pDestroyWindow(reg_w) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_ptp434");
    return 0;
}
