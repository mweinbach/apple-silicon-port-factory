// Verified Win64 dynamic guest test for cursor-suppression mouse-input control
// (win32u/suppress293.rs + user32 #2519):
//   - win32u!NtUserEnableMouseInputForCursorSuppression
//   - user32!#2519 (-noname EnableMouseInputForCursorSuppression)
//
// Retail Win64/x86 evidence:
// - Windows 10 10.0.19041 (x86 0x9f402 / x64 0x4dac0), Windows 11 10.0.22000
//   (0xf09f0) & 10.0.26100.863 (0x236020) win32kfull.sys + win32kfull.pdb:
//   - Strict BOOL check (`((enable != 0) as u32) == enable`): rejects values
//     other than 0/1 with ERROR_INVALID_PARAMETER (87) without altering state.
//   - Transitions guest CURSOR_SUPPRESSION_STATE:
//       FALSE (0): Visible (8) / HiddenWaitingForMouse (2) -> HiddenIgnoreMouse (1)
//       TRUE  (1): HiddenIgnoreMouse (1) -> HiddenWaitingForMouse (2)
//     preserving LastError on success.
//   - Consumers:
//     - NtUserIsMouseInputEnabled / user32!#2520: FALSE in HiddenIgnoreMouse,
//       TRUE in HiddenWaitingForMouse / Visible.
//     - GetCursorInfo / NtUserGetCursorInfo: CURSOR_SUPPRESSED (0x2) without
//       CURSOR_SHOWING (0x1) while suppressed (preserving hCursor & ptScreenPos).
//     - Guest touch & synthetic pointer injection (InjectTouchInput,
//       NtUserInjectTouchInput, NtUserInjectPointerInput): Visible ->
//       HiddenWaitingForMouse without clobbering HiddenIgnoreMouse.
//     - Guest mouse movement (SendInput, mouse_event, NtUserInjectMouseInput):
//       HiddenWaitingForMouse -> Visible, ignored while in HiddenIgnoreMouse.
//       SetCursorPos and bare button clicks without movement do not unsuppress.
// - Retail user32.dll + user32.pdb: ordinal #2519 is strictly -noname and
//   forwards directly to win32u!NtUserEnableMouseInputForCursorSuppression.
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
#ifndef CURSOR_SHOWING
#define CURSOR_SHOWING 0x00000001u
#endif
#ifndef CURSOR_SUPPRESSED
#define CURSOR_SUPPRESSED 0x00000002u
#endif
#ifndef MOUSEEVENTF_MOVE
#define MOUSEEVENTF_MOVE 0x0001u
#endif
#ifndef MOUSEEVENTF_LEFTDOWN
#define MOUSEEVENTF_LEFTDOWN 0x0002u
#endif
#ifndef MOUSEEVENTF_LEFTUP
#define MOUSEEVENTF_LEFTUP 0x0004u
#endif

#define SUP_PT_TOUCH        2u
#define SUP_PT_PEN          3u
#define SUP_FEEDBACK_NONE   3u
#define SUP_TOUCH_INFO_SIZE 144u
#define SUP_PTI_SIZE        152u
#define SUP_INPUT_SIZE      40u
#define SUP_MOUSEINPUT_SIZE 32u

typedef struct {
    DWORD   cbSize;
    DWORD   flags;
    HCURSOR hCursor;
    POINT   ptScreenPos;
} SuppressCursorInfo;

typedef BOOL    (WINAPI *PFN_EnableMouseSuppression)(BOOL);
typedef BOOL    (WINAPI *PFN_IsMouseInputEnabled)(void);
typedef BOOL    (WINAPI *PFN_GetCursorInfo)(SuppressCursorInfo *);
typedef HCURSOR (WINAPI *PFN_LoadCursorW)(HINSTANCE, LPCWSTR);
typedef HCURSOR (WINAPI *PFN_SetCursor)(HCURSOR);
typedef BOOL    (WINAPI *PFN_SetCursorPos)(int, int);
typedef int     (WINAPI *PFN_ShowCursor)(BOOL);
typedef UINT    (WINAPI *PFN_SendInput)(UINT, const void *, int);
typedef void    (WINAPI *PFN_MouseEvent)(DWORD, DWORD, DWORD, DWORD, ULONG_PTR);
typedef BOOL    (WINAPI *PFN_NtUserInjectMouseInput)(const void *, UINT32);
typedef BOOL    (WINAPI *PFN_InitTouchInjection)(UINT32, DWORD);
typedef BOOL    (WINAPI *PFN_InjectTouchInput)(UINT32, const void *);
typedef HANDLE  (WINAPI *PFN_CreateSyntheticPointerDevice)(UINT32, UINT32, DWORD);
typedef BOOL    (WINAPI *PFN_NtUserInjectPointerInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_NtUserRemoveInjectionDevice)(HANDLE);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_DefWindowProcW g_def_wndproc = NULL;

static LRESULT CALLBACK suppress_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void build_touch_info(unsigned char out[SUP_TOUCH_INFO_SIZE], uint32_t id, int32_t x, int32_t y, uint32_t flags) {
    memset(out, 0, SUP_TOUCH_INFO_SIZE);
    wr_u32(out, 0, SUP_PT_TOUCH);
    wr_u32(out, 4, id);
    wr_u32(out, 12, flags);
    wr_i32(out, 32, x);
    wr_i32(out, 36, y);
    wr_u32(out, 100, 7u);
    wr_i32(out, 104, x - 2);
    wr_i32(out, 108, y - 2);
    wr_i32(out, 112, x + 2);
    wr_i32(out, 116, y + 2);
    wr_u32(out, 136, 90u);
    wr_u32(out, 140, 512u);
}

static void build_touch_pti(unsigned char out[SUP_PTI_SIZE], uint32_t id, int32_t x, int32_t y, uint32_t flags) {
    memset(out, 0, SUP_PTI_SIZE);
    wr_u32(out, 0, SUP_PT_TOUCH);
    build_touch_info(out + 8, id, x, y, flags);
}

static void build_pen_pti(unsigned char out[SUP_PTI_SIZE], int32_t x, int32_t y, uint32_t flags, uint32_t pressure) {
    memset(out, 0, SUP_PTI_SIZE);
    wr_u32(out, 0, SUP_PT_PEN);
    wr_u32(out, 8, SUP_PT_PEN);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, pressure);
}

static UINT send_mouse_input(PFN_SendInput fn, int32_t dx, int32_t dy, uint32_t flags) {
    unsigned char rec[SUP_INPUT_SIZE];
    memset(rec, 0, sizeof(rec));
    wr_u32(rec, 0, 0u); // INPUT_MOUSE
    wr_i32(rec, 8, dx);
    wr_i32(rec, 12, dy);
    wr_u32(rec, 20, flags);
    return fn(1u, rec, (int)sizeof(rec));
}

static BOOL inject_nt_mouse_move(PFN_NtUserInjectMouseInput fn, int32_t dx, int32_t dy) {
    unsigned char mi[SUP_MOUSEINPUT_SIZE];
    memset(mi, 0, sizeof(mi));
    wr_i32(mi, 0, dx);
    wr_i32(mi, 4, dy);
    wr_u32(mi, 12, MOUSEEVENTF_MOVE);
    return fn(mi, 1u);
}

typedef struct {
    PFN_EnableMouseSuppression fn;
    BOOL                       enable;
    DWORD                      sentinel;
    BOOL                       ok;
    DWORD                      err;
} WorkerArgs;

static DWORD WINAPI toggle_worker_proc(LPVOID param) {
    WorkerArgs *a = (WorkerArgs *)param;
    SetLastError(a->sentinel);
    a->ok = a->fn(a->enable);
    a->err = GetLastError();
    return 0u;
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(k32 && w32u && u32);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32));
    CHECK(sizeof(SuppressCursorInfo) == 24u);

    // 1. Export resolution: win32u named syscall + user32 -noname #2519 (not named).
    BIND(w32u, NtUserEnableMouseInputForCursorSuppression, PFN_EnableMouseSuppression);
    BIND_ORD(u32, 2519, pUser32EnableMouseSuppression, PFN_EnableMouseSuppression);
    CHECK(GetProcAddress(u32, "EnableMouseInputForCursorSuppression") == NULL);

    BIND(w32u, NtUserIsMouseInputEnabled, PFN_IsMouseInputEnabled);
    BIND_ORD(u32, 2520, pUser32IsMouseInputEnabled, PFN_IsMouseInputEnabled);
    BIND(w32u, NtUserGetCursorInfo, PFN_GetCursorInfo);
    BIND(w32u, NtUserInjectMouseInput, PFN_NtUserInjectMouseInput);
    BIND(w32u, NtUserInjectTouchInput, PFN_InjectTouchInput);
    BIND(w32u, NtUserInjectPointerInput, PFN_NtUserInjectPointerInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_NtUserRemoveInjectionDevice);

    BIND(u32, GetCursorInfo, PFN_GetCursorInfo);
    BIND(u32, LoadCursorW, PFN_LoadCursorW);
    BIND(u32, SetCursor, PFN_SetCursor);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    BIND(u32, ShowCursor, PFN_ShowCursor);
    BIND(u32, SendInput, PFN_SendInput);
    BIND(u32, mouse_event, PFN_MouseEvent);
    BIND(u32, InitializeTouchInjection, PFN_InitTouchInjection);
    BIND(u32, InjectTouchInput, PFN_InjectTouchInput);
    BIND(u32, CreateSyntheticPointerDevice, PFN_CreateSyntheticPointerDevice);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    g_def_wndproc = pDefWindowProcW;

    HCURSOR arrow = pLoadCursorW(NULL, (LPCWSTR)(uintptr_t)32512u);
    CHECK(arrow != NULL);
    pSetCursor(arrow);
    while (pShowCursor(TRUE) < 0) {}
    if (pShowCursor(FALSE) < 0) {
        pShowCursor(TRUE);
    }

    // Baseline Visible state.
    SuppressCursorInfo ci;
    memset(&ci, 0, sizeof(ci));
    ci.cbSize = (DWORD)sizeof(ci);
    CHECK(pNtUserIsMouseInputEnabled() == TRUE);
    CHECK(pUser32IsMouseInputEnabled() == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE);
    CHECK(ci.flags == CURSOR_SHOWING);
    CHECK(ci.hCursor == arrow);

    // 2. Strict BOOL validation on both win32u and user32 #2519: only 0 and 1 are valid.
    {
        const BOOL bad_vals[] = { 2, 3, 0x100, 0x7FFFFFFF, -1 };
        for (size_t i = 0; i < sizeof(bad_vals) / sizeof(bad_vals[0]); ++i) {
            SetLastError(0u);
            CHECK(pNtUserEnableMouseInputForCursorSuppression(bad_vals[i]) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

            SetLastError(0u);
            CHECK(pUser32EnableMouseSuppression(bad_vals[i]) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

            CHECK(pNtUserIsMouseInputEnabled() == TRUE);
            CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING);
        }
    }

    // 3. No-op TRUE from Visible preserves LastError and CURSOR_SHOWING.
    SetLastError(0x29300001u);
    CHECK(pNtUserEnableMouseInputForCursorSuppression(TRUE) == TRUE);
    CHECK(GetLastError() == 0x29300001u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING);

    // 4. Disable from Visible via win32u: Visible -> HiddenIgnoreMouse.
    SetLastError(0x29300002u);
    CHECK(pNtUserEnableMouseInputForCursorSuppression(FALSE) == TRUE);
    CHECK(GetLastError() == 0x29300002u);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);
    CHECK(pUser32IsMouseInputEnabled() == FALSE);

    memset(&ci, 0, sizeof(ci));
    ci.cbSize = (DWORD)sizeof(ci);
    CHECK(pGetCursorInfo(&ci) == TRUE);
    CHECK(ci.flags == CURSOR_SUPPRESSED);
    CHECK(ci.hCursor == arrow);

    memset(&ci, 0, sizeof(ci));
    ci.cbSize = (DWORD)sizeof(ci);
    CHECK(pNtUserGetCursorInfo(&ci) == TRUE);
    CHECK(ci.flags == CURSOR_SUPPRESSED);
    CHECK(ci.hCursor == arrow);

    // Idempotent FALSE + invalid args while suppressed must not re-enable mouse input.
    SetLastError(0x29300003u);
    CHECK(pUser32EnableMouseSuppression(FALSE) == TRUE);
    CHECK(GetLastError() == 0x29300003u);
    SetLastError(0u);
    CHECK(pUser32EnableMouseSuppression(2) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);

    // Mouse movement and SetCursorPos must NOT unsuppress while in HiddenIgnoreMouse.
    CHECK(send_mouse_input(pSendInput, 7, 5, MOUSEEVENTF_MOVE) == 1u);
    pmouse_event(MOUSEEVENTF_MOVE, 4u, 3u, 0u, 0u);
    CHECK(inject_nt_mouse_move(pNtUserInjectMouseInput, 3, 2) == TRUE);
    CHECK(pSetCursorPos(120, 120) == TRUE);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);

    // 5. Re-enable via user32 #2519: HiddenIgnoreMouse -> HiddenWaitingForMouse.
    SetLastError(0x29300004u);
    CHECK(pUser32EnableMouseSuppression(TRUE) == TRUE);
    CHECK(GetLastError() == 0x29300004u);
    CHECK(pNtUserIsMouseInputEnabled() == TRUE);
    CHECK(pUser32IsMouseInputEnabled() == TRUE);
    // Still suppressed until actual mouse movement arrives.
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);

    // SetCursorPos and bare button clicks without movement do not unsuppress.
    CHECK(pSetCursorPos(140, 140) == TRUE);
    CHECK(send_mouse_input(pSendInput, 0, 0, MOUSEEVENTF_LEFTDOWN) == 1u);
    CHECK(send_mouse_input(pSendInput, 0, 0, MOUSEEVENTF_LEFTUP) == 1u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);

    // Mouse movement unsuppresses HiddenWaitingForMouse -> Visible.
    CHECK(send_mouse_input(pSendInput, 6, 4, MOUSEEVENTF_MOVE) == 1u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING);
    CHECK(ci.hCursor == arrow);

    // 6. Guest touch injection & synthetic pointer integration.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *kClass = L"ZeroSuppress293Window";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = suppress_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd = pCreateWindowExW(
        0u, kClass, L"suppress293", WS_POPUP | WS_VISIBLE,
        24, 24, 280, 220, NULL, NULL, hinst, NULL);
    CHECK(hwnd != NULL);
    CHECK(pInitializeTouchInjection(4u, SUP_FEEDBACK_NONE) == TRUE);

    unsigned char t_down[SUP_TOUCH_INFO_SIZE];
    unsigned char t_up[SUP_TOUCH_INFO_SIZE];
    build_touch_info(t_down, 1u, 90, 90, 0x10006u);
    build_touch_info(t_up, 1u, 90, 90, 0x40000u);

    // Touch injection transitions Visible -> HiddenWaitingForMouse.
    CHECK(pNtUserInjectTouchInput(1u, t_down) == TRUE);
    CHECK(pNtUserInjectTouchInput(1u, t_up) == TRUE);
    CHECK(pNtUserIsMouseInputEnabled() == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);

    // Disabling from HiddenWaitingForMouse via #2519 -> HiddenIgnoreMouse.
    SetLastError(0x29300005u);
    CHECK(pUser32EnableMouseSuppression(FALSE) == TRUE);
    CHECK(GetLastError() == 0x29300005u);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);

    // Further touch injection must NOT overwrite HiddenIgnoreMouse back to
    // HiddenWaitingForMouse.
    CHECK(pInjectTouchInput(1u, t_down) == TRUE);
    CHECK(pInjectTouchInput(1u, t_up) == TRUE);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);
    CHECK(send_mouse_input(pSendInput, 8, 2, MOUSEEVENTF_MOVE) == 1u);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);

    // Re-enable -> HiddenWaitingForMouse -> NtUserInjectMouseInput restores Visible.
    CHECK(pNtUserEnableMouseInputForCursorSuppression(TRUE) == TRUE);
    CHECK(pNtUserIsMouseInputEnabled() == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);
    CHECK(inject_nt_mouse_move(pNtUserInjectMouseInput, 5, 5) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING);

    // Synthetic PT_TOUCH & PT_PEN devices suppress cursor; mouse_event restores.
    HANDLE touch_dev = pCreateSyntheticPointerDevice(SUP_PT_TOUCH, 2u, SUP_FEEDBACK_NONE);
    CHECK(touch_dev != NULL);
    unsigned char pti_down[SUP_PTI_SIZE];
    unsigned char pti_up[SUP_PTI_SIZE];
    build_touch_pti(pti_down, 2u, 110, 100, 0x10006u);
    build_touch_pti(pti_up, 2u, 110, 100, 0x40000u);
    CHECK(pNtUserInjectPointerInput(touch_dev, pti_down, 1u) == TRUE);
    CHECK(pNtUserInjectPointerInput(touch_dev, pti_up, 1u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);
    CHECK(pNtUserIsMouseInputEnabled() == TRUE);
    pmouse_event(MOUSEEVENTF_MOVE, 3u, 3u, 0u, 0u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING);
    CHECK(pNtUserRemoveInjectionDevice(touch_dev) == TRUE);

    HANDLE pen_dev = pCreateSyntheticPointerDevice(SUP_PT_PEN, 1u, SUP_FEEDBACK_NONE);
    CHECK(pen_dev != NULL);
    unsigned char pen_down[SUP_PTI_SIZE];
    unsigned char pen_up[SUP_PTI_SIZE];
    build_pen_pti(pen_down, 120, 110, 0x10006u, 512u);
    build_pen_pti(pen_up, 120, 110, 0x40000u, 0u);
    CHECK(pNtUserInjectPointerInput(pen_dev, pen_down, 1u) == TRUE);
    CHECK(pNtUserInjectPointerInput(pen_dev, pen_up, 1u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);
    CHECK(pUser32EnableMouseSuppression(FALSE) == TRUE);
    CHECK(pNtUserInjectPointerInput(pen_dev, pen_down, 1u) == TRUE);
    CHECK(pNtUserInjectPointerInput(pen_dev, pen_up, 1u) == TRUE);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);
    CHECK(pUser32EnableMouseSuppression(TRUE) == TRUE);
    CHECK(send_mouse_input(pSendInput, 2, 2, MOUSEEVENTF_MOVE) == 1u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING);
    CHECK(pNtUserRemoveInjectionDevice(pen_dev) == TRUE);

    // 7. Cross-thread visibility of session-wide suppression state.
    {
        WorkerArgs a = { pUser32EnableMouseSuppression, FALSE, 0x29300006u, FALSE, 0u };
        HANDLE th = CreateThread(NULL, 0, toggle_worker_proc, &a, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(a.ok == TRUE && a.err == 0x29300006u);
        CHECK(pNtUserIsMouseInputEnabled() == FALSE);
        CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);

        WorkerArgs b = { pNtUserEnableMouseInputForCursorSuppression, TRUE, 0x29300007u, FALSE, 0u };
        th = CreateThread(NULL, 0, toggle_worker_proc, &b, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(b.ok == TRUE && b.err == 0x29300007u);
        CHECK(pNtUserIsMouseInputEnabled() == TRUE);
        CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED);

        CHECK(send_mouse_input(pSendInput, 4, 0, MOUSEEVENTF_MOVE) == 1u);
        CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING);
    }

    CHECK(pDestroyWindow(hwnd) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_suppress293");
    return 0;
}
