// Verified Win64 dynamic guest test for pointer input target redirection
// (win32u/target301.rs + user32 wrappers):
//   - win32u!NtUserRegisterPointerInputTarget
//   - user32!RegisterPointerInputTarget
//   - user32!UnregisterPointerInputTarget
//
// Retail Win64/x86 evidence:
// - Windows 10 10.0.19041 (x86 _NtUserRegisterPointerInputTarget@16 0x1581d5,
//   x64 0x200f20), Windows 11 10.0.22000 (0x1fde00) & 10.0.26100.863 (0x2a3c90,
//   _RegisterPointerInputTarget 0x29a01c, UpdatePointerRedirIsAlive 0x1f1f5c,
//   EditionIsPointerInputRedirected 0x1f1e40) win32kfull.sys + win32kfull.pdb:
//   - 4-arg (HWND, ULONG_PTR reserved, POINTER_INPUT_TYPE, BOOL fRegister) -> BOOL.
//   - Invalid/null/destroyed HWND -> FALSE + ERROR_INVALID_WINDOW_HANDLE (1400).
//   - Cross-thread HWND -> FALSE + ERROR_ACCESS_DENIED (5).
//   - Destroying HWND on fRegister != 0 -> FALSE + ERROR_INVALID_PARAMETER (87).
//   - pointerType not in {PT_TOUCH (2), PT_PEN (3)} -> FALSE + ERROR_INVALID_PARAMETER (87).
//   - Exclusive per-window-station slot per pointerType: second live HWND fails
//     with ERROR_ACCESS_DENIED (5); same HWND re-register is idempotent TRUE;
//     unregister clears only if owned by HWND and returns TRUE preserving LastError.
// - Retail user32.dll + user32.pdb (10.0.26100.712, 10.0.28000):
//   - RegisterPointerInputTarget forwards (hwnd, 0, pointerType, TRUE).
//   - UnregisterPointerInputTarget forwards (hwnd, 0, pointerType, FALSE).
//   - RegisterPointerInputTargetEx / UnregisterPointerInputTargetEx always fail
//     with ERROR_NOT_SUPPORTED (50) and are intentionally withheld.
// - Audited exclusions:
//   - NtUserGetExtendedPointerDeviceProperty / user32!GetExtendedPointerDeviceProperty:
//     retail ValidateProperty requires POINTER_DEVICE_TYPE_TOUCH_PAD (7), which
//     guest synthetic pointer device creation rejects with ERROR_NOT_SUPPORTED.
//   - NtUserGetInputContainerId / user32!#2650: requires Hyper-V/VAIL
//     win32kns!IVResolveContainerId and type-0x17 HBWND (NtUserCreateBaseWindow).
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

#define T301_PT_POINTER         1u
#define T301_PT_TOUCH           2u
#define T301_PT_PEN             3u
#define T301_PT_MOUSE           4u
#define T301_PT_TOUCHPAD        5u
#define T301_FEEDBACK_NONE      3u

#define T301_PF_INRANGE         0x00000002u
#define T301_PF_INCONTACT       0x00000004u
#define T301_PF_DOWN            0x00010000u
#define T301_PF_UP              0x00040000u

#define T301_WM_DESTROY         0x0002u
#define T301_WM_NCHITTEST       0x0084u
#define T301_WM_POINTERUPDATE   0x0245u
#define T301_WM_POINTERDOWN     0x0246u
#define T301_WM_POINTERUP       0x0247u
#define T301_WM_POINTERLEAVE    0x024Au

#define T301_POINTER_INFO_SIZE  96u
#define T301_PEN_INFO_SIZE      120u
#define T301_TOUCH_INFO_SIZE    144u
#define T301_PTI_SIZE           152u

typedef BOOL    (WINAPI *PFN_NtUserRegisterPointerInputTarget)(HWND, ULONG_PTR, UINT32, BOOL);
typedef BOOL    (WINAPI *PFN_RegisterPointerInputTarget)(HWND, UINT32);
typedef BOOL    (WINAPI *PFN_UnregisterPointerInputTarget)(HWND, UINT32);
typedef BOOL    (WINAPI *PFN_InitTouchInjection)(UINT32, DWORD);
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
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef int     (WINAPI *PFN_GetSystemMetrics)(int);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_NtUserRegisterPointerInputTarget g_nt_reg = NULL;
static HWND g_backup_hwnd = NULL;
static volatile LONG g_destroy_self_ok = -1;
static volatile LONG g_destroy_self_err = 0;
static volatile LONG g_destroy_takeover_ok = -1;
static volatile LONG g_other_nchittest_count = 0;

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int32_t rd_i32(const unsigned char *p, size_t off) {
    int32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void build_touch_info(
    unsigned char out[T301_TOUCH_INFO_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, T301_TOUCH_INFO_SIZE);
    wr_u32(out, 0, T301_PT_TOUCH);
    wr_u32(out, 4, id);
    wr_u32(out, 12, flags);
    wr_i32(out, 32, x);
    wr_i32(out, 36, y);
    wr_u32(out, 100, 1u); // TOUCH_MASK_CONTACTAREA
    wr_i32(out, 104, x - 2);
    wr_i32(out, 108, y - 2);
    wr_i32(out, 112, x + 2);
    wr_i32(out, 116, y + 2);
}

static void build_touch_pti(
    unsigned char out[T301_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, T301_PTI_SIZE);
    wr_u32(out, 0, T301_PT_TOUCH);
    build_touch_info(out + 8, id, x, y, flags);
}

static void build_pen_pti(
    unsigned char out[T301_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, T301_PTI_SIZE);
    wr_u32(out, 0, T301_PT_PEN);
    wr_u32(out, 8, T301_PT_PEN);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 1u); // PEN_MASK_PRESSURE
    wr_u32(out, 112, 512u);
}

static void drain_pointer_msgs(PFN_PeekMessageW pPeekMessageW, HWND hwnd) {
    MSG msg;
    while (pPeekMessageW(&msg, hwnd, T301_WM_POINTERUPDATE, T301_WM_POINTERLEAVE, PM_REMOVE)) {
    }
}

static LRESULT CALLBACK destroy_probe_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == T301_WM_DESTROY && g_nt_reg != NULL) {
        SetLastError(0);
        BOOL self_r = g_nt_reg(hwnd, 0, T301_PT_TOUCH, TRUE);
        g_destroy_self_ok = self_r ? 1 : 0;
        g_destroy_self_err = (LONG)GetLastError();
        if (g_backup_hwnd != NULL) {
            BOOL take_r = g_nt_reg(g_backup_hwnd, 0, T301_PT_TOUCH, TRUE);
            g_destroy_takeover_ok = take_r ? 1 : 0;
        }
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK other_hittest_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == T301_WM_NCHITTEST) {
        InterlockedIncrement(&g_other_nchittest_count);
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

typedef struct {
    PFN_NtUserRegisterPointerInputTarget nt_reg;
    HWND target_hwnd;
    BOOL reg_ok;
    DWORD reg_err;
    BOOL unreg_ok;
    DWORD unreg_err;
} CrossThreadArgs;

static DWORD WINAPI cross_thread_worker(LPVOID param) {
    CrossThreadArgs *a = (CrossThreadArgs *)param;
    SetLastError(0);
    a->reg_ok = a->nt_reg(a->target_hwnd, 0, T301_PT_TOUCH, TRUE);
    a->reg_err = GetLastError();
    SetLastError(0);
    a->unreg_ok = a->nt_reg(a->target_hwnd, 0, T301_PT_TOUCH, FALSE);
    a->unreg_err = GetLastError();
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    BIND(w32u, NtUserRegisterPointerInputTarget, PFN_NtUserRegisterPointerInputTarget);
    BIND(u32, RegisterPointerInputTarget, PFN_RegisterPointerInputTarget);
    BIND(u32, UnregisterPointerInputTarget, PFN_UnregisterPointerInputTarget);
    BIND(u32, InitializeTouchInjection, PFN_InitTouchInjection);
    BIND(u32, InjectTouchInput, PFN_InjectTouchInput);
    BIND(u32, CreateSyntheticPointerDevice, PFN_CreateSyntheticPointerDevice);
    BIND(u32, DestroySyntheticPointerDevice, PFN_DestroySyntheticPointerDevice);
    BIND(u32, InjectSyntheticPointerInput, PFN_InjectSyntheticPointerInput);
    BIND(u32, GetPointerInfo, PFN_GetPointerInfo);
    BIND(u32, GetPointerTouchInfo, PFN_GetPointerTouchInfo);
    BIND(u32, GetPointerPenInfo, PFN_GetPointerPenInfo);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, GetSystemMetrics, PFN_GetSystemMetrics);

    g_def_wndproc = pDefWindowProcW;
    g_nt_reg = pNtUserRegisterPointerInputTarget;

    // 1. Invalid / NULL HWNDs fail with ERROR_INVALID_WINDOW_HANDLE (1400).
    SetLastError(0);
    CHECK(!pNtUserRegisterPointerInputTarget(NULL, 0, T301_PT_TOUCH, TRUE));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!pRegisterPointerInputTarget((HWND)(uintptr_t)0xDEADBEEFu, T301_PT_TOUCH));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!pUnregisterPointerInputTarget(NULL, T301_PT_PEN));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    WNDCLASSEXW wc_target;
    memset(&wc_target, 0, sizeof(wc_target));
    wc_target.cbSize = sizeof(wc_target);
    wc_target.lpfnWndProc = destroy_probe_wndproc;
    wc_target.hInstance = GetModuleHandleW(NULL);
    wc_target.lpszClassName = L"ZeroTarget301TargetCls";
    CHECK(pRegisterClassExW(&wc_target) != 0);

    WNDCLASSEXW wc_other;
    memset(&wc_other, 0, sizeof(wc_other));
    wc_other.cbSize = sizeof(wc_other);
    wc_other.lpfnWndProc = other_hittest_wndproc;
    wc_other.hInstance = GetModuleHandleW(NULL);
    wc_other.lpszClassName = L"ZeroTarget301OtherCls";
    CHECK(pRegisterClassExW(&wc_other) != 0);

    HWND target_wnd = pCreateWindowExW(
        0, wc_target.lpszClassName, L"Target301",
        WS_POPUP | WS_VISIBLE, 20, 20, 100, 100,
        NULL, NULL, wc_target.hInstance, NULL);
    HWND other_wnd = pCreateWindowExW(
        0, wc_other.lpszClassName, L"Other301",
        WS_POPUP | WS_VISIBLE, 220, 20, 100, 100,
        NULL, NULL, wc_other.hInstance, NULL);
    CHECK(target_wnd != NULL && other_wnd != NULL);

    // 2. Invalid pointer types fail with ERROR_INVALID_PARAMETER (87).
    const UINT32 bad_types[] = { 0u, T301_PT_POINTER, T301_PT_MOUSE, T301_PT_TOUCHPAD, 0xFFFFFFFFu };
    for (size_t i = 0; i < sizeof(bad_types) / sizeof(bad_types[0]); ++i) {
        SetLastError(0);
        CHECK(!pNtUserRegisterPointerInputTarget(target_wnd, 0, bad_types[i], TRUE));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!pNtUserRegisterPointerInputTarget(target_wnd, 0, bad_types[i], FALSE));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // 3. Exclusive ownership, idempotent re-register / unregister, LastError preservation,
    //    and non-zero reserved arg2 handling.
    SetLastError(0x11110301u);
    CHECK(pUnregisterPointerInputTarget(target_wnd, T301_PT_TOUCH));
    CHECK(GetLastError() == 0x11110301u);

    SetLastError(0x22220301u);
    CHECK(pNtUserRegisterPointerInputTarget(target_wnd, (ULONG_PTR)0xCAFEBABEu, T301_PT_TOUCH, TRUE));
    CHECK(GetLastError() == 0x22220301u);

    // Same-window re-register is idempotent and preserves LastError.
    SetLastError(0x33330301u);
    CHECK(pRegisterPointerInputTarget(target_wnd, T301_PT_TOUCH));
    CHECK(GetLastError() == 0x33330301u);

    // Second window cannot steal the occupied PT_TOUCH slot.
    SetLastError(0);
    CHECK(!pRegisterPointerInputTarget(other_wnd, T301_PT_TOUCH));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Non-owner unregister succeeds preserving LastError without releasing target_wnd's slot.
    SetLastError(0x44440301u);
    CHECK(pUnregisterPointerInputTarget(other_wnd, T301_PT_TOUCH));
    CHECK(GetLastError() == 0x44440301u);
    SetLastError(0);
    CHECK(!pRegisterPointerInputTarget(other_wnd, T301_PT_TOUCH));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Cross-thread call on target_wnd fails with ERROR_ACCESS_DENIED (5).
    CrossThreadArgs xargs;
    memset(&xargs, 0, sizeof(xargs));
    xargs.nt_reg = pNtUserRegisterPointerInputTarget;
    xargs.target_hwnd = target_wnd;
    HANDLE th = CreateThread(NULL, 0, cross_thread_worker, &xargs, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th));
    CHECK(!xargs.reg_ok && xargs.reg_err == ERROR_ACCESS_DENIED);
    CHECK(!xargs.unreg_ok && xargs.unreg_err == ERROR_ACCESS_DENIED);

    // 4. End-to-end guest touch & pen redirection (using unaligned +1 buffers).
    CHECK(pInitializeTouchInjection(2u, T301_FEEDBACK_NONE));
    unsigned char raw_touch[T301_TOUCH_INFO_SIZE + 4u];
    unsigned char raw_pti[T301_PTI_SIZE + 4u];
    unsigned char raw_info[T301_POINTER_INFO_SIZE + 4u];
    unsigned char raw_touch_out[T301_TOUCH_INFO_SIZE + 4u];
    unsigned char raw_pen_out[T301_PEN_INFO_SIZE + 4u];
    MSG msg;

    // Touch at (260, 60) over other_wnd must redirect to target_wnd without WM_NCHITTEST on other_wnd.
    LONG hits_before_redir = InterlockedCompareExchange(&g_other_nchittest_count, 0, 0);
    build_touch_info(raw_touch + 1u, 0u, 260, 60,
                     T301_PF_INRANGE | T301_PF_INCONTACT | T301_PF_DOWN);
    CHECK(pInjectTouchInput(1u, raw_touch + 1u));
    CHECK(InterlockedCompareExchange(&g_other_nchittest_count, 0, 0) == hits_before_redir);
    CHECK(!pPeekMessageW(&msg, other_wnd, T301_WM_POINTERDOWN, T301_WM_POINTERDOWN, PM_REMOVE));
    CHECK(pPeekMessageW(&msg, target_wnd, T301_WM_POINTERDOWN, T301_WM_POINTERDOWN, PM_REMOVE));
    UINT32 tpid = (UINT32)(msg.wParam & 0xFFFFu);
    CHECK(tpid >= 2u);
    CHECK(pGetPointerTouchInfo(tpid, raw_touch_out + 1u));
    CHECK((HWND)(uintptr_t)rd_u64(raw_touch_out + 1u, 24u) == target_wnd);
    CHECK(rd_i32(raw_touch_out + 1u, 32u) == 260 && rd_i32(raw_touch_out + 1u, 36u) == 60);
    build_touch_info(raw_touch + 1u, 0u, 260, 60, T301_PF_UP);
    CHECK(pInjectTouchInput(1u, raw_touch + 1u));
    CHECK(pPeekMessageW(&msg, target_wnd, T301_WM_POINTERUP, T301_WM_POINTERUP, PM_REMOVE));
    drain_pointer_msgs(pPeekMessageW, target_wnd);

    // Synthetic PT_PEN at (260, 60) is NOT redirected while only PT_TOUCH is registered.
    int32_t syn_x = 260 - (int32_t)pGetSystemMetrics(76);
    int32_t syn_y = 60 - (int32_t)pGetSystemMetrics(77);
    HANDLE pen_dev = pCreateSyntheticPointerDevice(T301_PT_PEN, 1u, T301_FEEDBACK_NONE);
    CHECK(pen_dev != NULL);
    build_pen_pti(raw_pti + 1u, 0u, syn_x, syn_y,
                  T301_PF_INRANGE | T301_PF_INCONTACT | T301_PF_DOWN);
    CHECK(pInjectSyntheticPointerInput(pen_dev, raw_pti + 1u, 1u));
    CHECK(pPeekMessageW(&msg, other_wnd, T301_WM_POINTERDOWN, T301_WM_POINTERDOWN, PM_REMOVE));
    UINT32 ppid0 = (UINT32)(msg.wParam & 0xFFFFu);
    CHECK(pGetPointerPenInfo(ppid0, raw_pen_out + 1u));
    CHECK((HWND)(uintptr_t)rd_u64(raw_pen_out + 1u, 24u) == other_wnd);
    build_pen_pti(raw_pti + 1u, 0u, syn_x, syn_y, T301_PF_UP);
    CHECK(pInjectSyntheticPointerInput(pen_dev, raw_pti + 1u, 1u));
    drain_pointer_msgs(pPeekMessageW, other_wnd);

    // Register target_wnd for PT_PEN -> synthetic PT_PEN now redirects to target_wnd.
    CHECK(pRegisterPointerInputTarget(target_wnd, T301_PT_PEN));
    build_pen_pti(raw_pti + 1u, 0u, syn_x, syn_y,
                  T301_PF_INRANGE | T301_PF_INCONTACT | T301_PF_DOWN);
    CHECK(pInjectSyntheticPointerInput(pen_dev, raw_pti + 1u, 1u));
    CHECK(!pPeekMessageW(&msg, other_wnd, T301_WM_POINTERDOWN, T301_WM_POINTERDOWN, PM_REMOVE));
    CHECK(pPeekMessageW(&msg, target_wnd, T301_WM_POINTERDOWN, T301_WM_POINTERDOWN, PM_REMOVE));
    UINT32 ppid1 = (UINT32)(msg.wParam & 0xFFFFu);
    CHECK(pGetPointerPenInfo(ppid1, raw_pen_out + 1u));
    CHECK((HWND)(uintptr_t)rd_u64(raw_pen_out + 1u, 24u) == target_wnd);
    build_pen_pti(raw_pti + 1u, 0u, syn_x, syn_y, T301_PF_UP);
    CHECK(pInjectSyntheticPointerInput(pen_dev, raw_pti + 1u, 1u));
    pDestroySyntheticPointerDevice(pen_dev);
    drain_pointer_msgs(pPeekMessageW, target_wnd);

    // Synthetic PT_TOUCH device also redirects to target_wnd.
    HANDLE touch_dev = pCreateSyntheticPointerDevice(T301_PT_TOUCH, 2u, T301_FEEDBACK_NONE);
    CHECK(touch_dev != NULL);
    build_touch_pti(raw_pti + 1u, 0u, syn_x, syn_y,
                    T301_PF_INRANGE | T301_PF_INCONTACT | T301_PF_DOWN);
    CHECK(pInjectSyntheticPointerInput(touch_dev, raw_pti + 1u, 1u));
    CHECK(pPeekMessageW(&msg, target_wnd, T301_WM_POINTERDOWN, T301_WM_POINTERDOWN, PM_REMOVE));
    UINT32 spid = (UINT32)(msg.wParam & 0xFFFFu);
    CHECK(pGetPointerInfo(spid, raw_info + 1u));
    CHECK((HWND)(uintptr_t)rd_u64(raw_info + 1u, 24u) == target_wnd);
    build_touch_pti(raw_pti + 1u, 0u, syn_x, syn_y, T301_PF_UP);
    CHECK(pInjectSyntheticPointerInput(touch_dev, raw_pti + 1u, 1u));
    pDestroySyntheticPointerDevice(touch_dev);
    drain_pointer_msgs(pPeekMessageW, target_wnd);

    // 5. Unregister PT_TOUCH & PT_PEN -> routing returns to normal WindowFromPoint on other_wnd.
    CHECK(pUnregisterPointerInputTarget(target_wnd, T301_PT_TOUCH));
    CHECK(pUnregisterPointerInputTarget(target_wnd, T301_PT_PEN));
    LONG hits_after_unreg = InterlockedCompareExchange(&g_other_nchittest_count, 0, 0);
    build_touch_info(raw_touch + 1u, 0u, 260, 60,
                     T301_PF_INRANGE | T301_PF_INCONTACT | T301_PF_DOWN);
    CHECK(pInjectTouchInput(1u, raw_touch + 1u));
    CHECK(InterlockedCompareExchange(&g_other_nchittest_count, 0, 0) > hits_after_unreg);
    CHECK(pPeekMessageW(&msg, other_wnd, T301_WM_POINTERDOWN, T301_WM_POINTERDOWN, PM_REMOVE));
    UINT32 tpid_normal = (UINT32)(msg.wParam & 0xFFFFu);
    CHECK(pGetPointerInfo(tpid_normal, raw_info + 1u));
    CHECK((HWND)(uintptr_t)rd_u64(raw_info + 1u, 24u) == other_wnd);
    build_touch_info(raw_touch + 1u, 0u, 260, 60, T301_PF_UP);
    CHECK(pInjectTouchInput(1u, raw_touch + 1u));
    drain_pointer_msgs(pPeekMessageW, other_wnd);

    // 6. Callback-safe WM_DESTROY validation: re-registering self while destroying fails
    //    with ERROR_INVALID_PARAMETER (87), while other_wnd can immediately take over.
    CHECK(pRegisterPointerInputTarget(target_wnd, T301_PT_TOUCH));
    g_backup_hwnd = other_wnd;
    g_destroy_self_ok = -1;
    g_destroy_self_err = 0;
    g_destroy_takeover_ok = -1;
    CHECK(pDestroyWindow(target_wnd));
    g_backup_hwnd = NULL;
    CHECK(g_destroy_self_ok == 0 && (DWORD)g_destroy_self_err == ERROR_INVALID_PARAMETER);
    CHECK(g_destroy_takeover_ok == 1);

    // Destroyed target_wnd fails with ERROR_INVALID_WINDOW_HANDLE (1400).
    SetLastError(0);
    CHECK(!pRegisterPointerInputTarget(target_wnd, T301_PT_TOUCH));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // Clean up other_wnd and classes.
    CHECK(pUnregisterPointerInputTarget(other_wnd, T301_PT_TOUCH));
    CHECK(pDestroyWindow(other_wnd));
    CHECK(pUnregisterClassW(wc_target.lpszClassName, wc_target.hInstance));
    CHECK(pUnregisterClassW(wc_other.lpszClassName, wc_other.hInstance));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(w32u));

    puts("PASS zero_target301");
    return 0;
}
