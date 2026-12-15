// Verified Win64 dynamic guest test for ink feedback cursor-hide control
// (win32u/ink323.rs + user32 #2608):
//   - win32u!NtUserProcessInkFeedbackCommand
//   - user32!#2608 (-noname ProcessInkFeedbackCommand)
//
// Retail Win64 evidence:
// - Windows 11 10.0.26100.863 win32kfull.sys + win32kfull.pdb (AD4A432B...):
//   - NtUserProcessInkFeedbackCommand (0x227380): (u32 cmd, const void *buf,
//     u32 size) -> BOOL. size == 0 -> FALSE + ERROR_INVALID_PARAMETER (87);
//     unreadable/null/guard-page buf -> FALSE + ERROR_NOACCESS (998);
//     cmd >= 5 / 0 / 1 -> FALSE preserving LastError.
//   - HideInkCursorProvider (0x2552c0, 0x2363a0, 0x277d6c, 0x236794, 0x2de1f4,
//     0x2ab420): cmd 3 (Start) requires size == 4 with active PT_PEN pointer ID
//     owned by the calling thread, rejects duplicates, refcounts
//     ForceHidePenCursor; cmd 4 (Stop) decrements/clears active hide and is
//     idempotent TRUE via RunForAllProviders (0x2275e7); cmd 2 is no-op TRUE
//     (0x227604).
//   - ForceHidePenCursor keeps GetCursorInfo / NtUserGetCursorInfo reporting
//     CURSOR_SUPPRESSED (0x2) even after actual mouse movement unsuppresses
//     normal pen suppression, while NtUserIsMouseInputEnabled remains TRUE.
//   - Automatic teardown on UP, CANCEL, device removal, window destroy,
//     display change, and owner thread exit.
// - Retail user32.dll (0x73f40 / 0x751f0): ordinal #2608 is strictly -noname
//   and jumps directly to win32u!NtUserProcessInkFeedbackCommand.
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
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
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
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef DISP_CHANGE_SUCCESSFUL
#define DISP_CHANGE_SUCCESSFUL 0
#endif

#define INK_PAGE_STRIDE         0x4000u
#define INK_PT_TOUCH            2u
#define INK_PT_PEN              3u
#define INK_FEEDBACK_NONE       3u
#define INK_TOUCH_INFO_SIZE     144u
#define INK_PTI_SIZE            152u
#define INK_INPUT_SIZE          40u
#define INK_MOUSEINPUT_SIZE     32u
#define INK_WM_POINTERDOWN      0x0246u

#define INK_CMD_SUPERWET_STOP   2u
#define INK_CMD_HIDE_START      3u
#define INK_CMD_HIDE_STOP       4u

typedef struct {
    DWORD   cbSize;
    DWORD   flags;
    HCURSOR hCursor;
    POINT   ptScreenPos;
} InkCursorInfo;

typedef BOOL    (WINAPI *PFN_ProcessInkFeedbackCommand)(UINT32, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_IsMouseInputEnabled)(void);
typedef BOOL    (WINAPI *PFN_GetCursorInfo)(InkCursorInfo *);
typedef HCURSOR (WINAPI *PFN_LoadCursorW)(HINSTANCE, LPCWSTR);
typedef HCURSOR (WINAPI *PFN_SetCursor)(HCURSOR);
typedef int     (WINAPI *PFN_ShowCursor)(BOOL);
typedef UINT    (WINAPI *PFN_SendInput)(UINT, const void *, int);
typedef BOOL    (WINAPI *PFN_NtUserInjectMouseInput)(const void *, UINT32);
typedef BOOL    (WINAPI *PFN_InitTouchInjection)(UINT32, DWORD);
typedef BOOL    (WINAPI *PFN_InjectTouchInput)(UINT32, const void *);
typedef HANDLE  (WINAPI *PFN_CreateSyntheticPointerDevice)(UINT32, UINT32, DWORD);
typedef BOOL    (WINAPI *PFN_NtUserInjectPointerInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_NtUserRemoveInjectionDevice)(HANDLE);
typedef LONG    (WINAPI *PFN_ChangeDisplaySettingsExW)(LPCWSTR, const void *, HWND, DWORD, LPVOID);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(MSG *, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_DefWindowProcW g_def_wndproc = NULL;

static LRESULT CALLBACK ink_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void build_touch_info(unsigned char out[INK_TOUCH_INFO_SIZE], uint32_t id, int32_t x, int32_t y, uint32_t flags) {
    memset(out, 0, INK_TOUCH_INFO_SIZE);
    wr_u32(out, 0, INK_PT_TOUCH);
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

static void build_pen_pti(unsigned char out[INK_PTI_SIZE], int32_t x, int32_t y, uint32_t flags, uint32_t pressure) {
    memset(out, 0, INK_PTI_SIZE);
    wr_u32(out, 0, INK_PT_PEN);
    wr_u32(out, 8, INK_PT_PEN);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, pressure);
}

static UINT send_mouse_move(PFN_SendInput fn, int32_t dx, int32_t dy) {
    unsigned char rec[INK_INPUT_SIZE];
    memset(rec, 0, sizeof(rec));
    wr_u32(rec, 0, 0u); // INPUT_MOUSE
    wr_i32(rec, 8, dx);
    wr_i32(rec, 12, dy);
    wr_u32(rec, 20, MOUSEEVENTF_MOVE);
    return fn(1u, rec, (int)sizeof(rec));
}

static BOOL inject_nt_mouse_move(PFN_NtUserInjectMouseInput fn, int32_t dx, int32_t dy) {
    unsigned char mi[INK_MOUSEINPUT_SIZE];
    memset(mi, 0, sizeof(mi));
    wr_i32(mi, 0, dx);
    wr_i32(mi, 4, dy);
    wr_u32(mi, 12, MOUSEEVENTF_MOVE);
    return fn(mi, 1u);
}

static DWORD query_cursor_flags(PFN_GetCursorInfo p_u32, PFN_GetCursorInfo p_nt, BOOL *ok_out) {
    InkCursorInfo ci, nt_ci;
    memset(&ci, 0, sizeof(ci));
    memset(&nt_ci, 0, sizeof(nt_ci));
    ci.cbSize = (DWORD)sizeof(ci);
    nt_ci.cbSize = (DWORD)sizeof(nt_ci);
    if (!p_u32(&ci) || !p_nt(&nt_ci) || ci.flags != nt_ci.flags) {
        *ok_out = FALSE;
        return 0u;
    }
    *ok_out = TRUE;
    return ci.flags;
}

static uint32_t pump_pointer_down_id(PFN_PeekMessageW p_peek, HWND hwnd) {
    MSG msg;
    uint32_t found = 0u;
    while (p_peek(&msg, hwnd, 0x0245u, 0x024Au, PM_REMOVE)) {
        if (msg.message == INK_WM_POINTERDOWN) {
            found = (uint32_t)(msg.wParam & 0xFFFFu);
        }
    }
    return found;
}

typedef struct {
    PFN_ProcessInkFeedbackCommand fn;
    uint32_t                      pointer_id;
    DWORD                         sentinel;
    BOOL                          ok;
    DWORD                         err;
} CrossThreadArgs;

static DWORD WINAPI cross_thread_start_proc(LPVOID param) {
    CrossThreadArgs *a = (CrossThreadArgs *)param;
    SetLastError(a->sentinel);
    a->ok = a->fn(INK_CMD_HIDE_START, &a->pointer_id, 4u);
    a->err = GetLastError();
    return 0u;
}

typedef struct {
    PFN_RegisterClassExW             pRegisterClassExW;
    PFN_CreateWindowExW              pCreateWindowExW;
    PFN_CreateSyntheticPointerDevice pCreateSyntheticPointerDevice;
    PFN_NtUserInjectPointerInput     pNtUserInjectPointerInput;
    PFN_PeekMessageW                 pPeekMessageW;
    PFN_ProcessInkFeedbackCommand    pInkCmd;
    HANDLE                           ready_ev;
    HANDLE                           go_ev;
    HANDLE                           pen_dev;
    BOOL                             started;
} ExitWorkerArgs;

static DWORD WINAPI exit_worker_proc(LPVOID param) {
    ExitWorkerArgs *a = (ExitWorkerArgs *)param;
    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *kCls = L"ZeroInk323WorkerWnd";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = ink_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kCls;
    if (a->pRegisterClassExW(&wc) == 0) {
        SetEvent(a->ready_ev);
        return 1u;
    }
    HWND hwnd = a->pCreateWindowExW(
        0u, kCls, L"ink323_worker", WS_POPUP | WS_VISIBLE,
        320, 20, 180, 140, NULL, NULL, hinst, NULL);
    if (!hwnd) {
        SetEvent(a->ready_ev);
        return 2u;
    }
    HANDLE dev = a->pCreateSyntheticPointerDevice(INK_PT_PEN, 1u, INK_FEEDBACK_NONE);
    if (!dev) {
        SetEvent(a->ready_ev);
        return 3u;
    }
    a->pen_dev = dev;
    unsigned char down[INK_PTI_SIZE];
    build_pen_pti(down, 360, 60, 0x10006u, 512u);
    if (!a->pNtUserInjectPointerInput(dev, down, 1u)) {
        SetEvent(a->ready_ev);
        return 4u;
    }
    uint32_t pid = pump_pointer_down_id(a->pPeekMessageW, hwnd);
    if (pid < 2u) {
        SetEvent(a->ready_ev);
        return 5u;
    }
    a->started = a->pInkCmd(INK_CMD_HIDE_START, &pid, 4u);
    SetEvent(a->ready_ev);
    WaitForSingleObject(a->go_ev, 5000u);
    // Intentionally exit without cmd 4 (Stop) or DestroyWindow to exercise
    // thread-exit teardown (`on_thread_exit`).
    return 0u;
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(k32 && w32u && u32);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32));
    CHECK(sizeof(InkCursorInfo) == 24u);

    // 1. Export resolution: win32u named syscall + user32 -noname #2608 (strictly non-named).
    BIND(w32u, NtUserProcessInkFeedbackCommand, PFN_ProcessInkFeedbackCommand);
    BIND_ORD(u32, 2608, pUser32ProcessInkFeedbackCommand, PFN_ProcessInkFeedbackCommand);
    CHECK(GetProcAddress(u32, "ProcessInkFeedbackCommand") == NULL);

    BIND(w32u, NtUserIsMouseInputEnabled, PFN_IsMouseInputEnabled);
    BIND(w32u, NtUserGetCursorInfo, PFN_GetCursorInfo);
    BIND(w32u, NtUserInjectMouseInput, PFN_NtUserInjectMouseInput);
    BIND(w32u, NtUserInjectPointerInput, PFN_NtUserInjectPointerInput);
    BIND(w32u, NtUserRemoveInjectionDevice, PFN_NtUserRemoveInjectionDevice);

    BIND(u32, GetCursorInfo, PFN_GetCursorInfo);
    BIND(u32, LoadCursorW, PFN_LoadCursorW);
    BIND(u32, SetCursor, PFN_SetCursor);
    BIND(u32, ShowCursor, PFN_ShowCursor);
    BIND(u32, SendInput, PFN_SendInput);
    BIND(u32, InitializeTouchInjection, PFN_InitTouchInjection);
    BIND(u32, InjectTouchInput, PFN_InjectTouchInput);
    BIND(u32, CreateSyntheticPointerDevice, PFN_CreateSyntheticPointerDevice);
    BIND(u32, ChangeDisplaySettingsExW, PFN_ChangeDisplaySettingsExW);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    g_def_wndproc = pDefWindowProcW;

    HCURSOR arrow = pLoadCursorW(NULL, (LPCWSTR)(uintptr_t)32512u);
    CHECK(arrow != NULL);
    pSetCursor(arrow);
    while (pShowCursor(TRUE) < 0) {}
    if (pShowCursor(FALSE) < 0) {
        pShowCursor(TRUE);
    }

    BOOL ci_ok = FALSE;
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);
    CHECK(pNtUserIsMouseInputEnabled() == TRUE);

    // 2. ABI negative checks & 16 KiB (0x4000) guard-page probes on both win32u and user32 #2608.
    {
        uint32_t dummy_id = 2u;
        const UINT32 cmds[] = { 0u, 1u, 2u, 3u, 4u, 5u, 99u };
        for (size_t i = 0; i < sizeof(cmds) / sizeof(cmds[0]); ++i) {
            SetLastError(0u);
            CHECK(pNtUserProcessInkFeedbackCommand(cmds[i], NULL, 0u) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

            SetLastError(0u);
            CHECK(pUser32ProcessInkFeedbackCommand(cmds[i], &dummy_id, 0u) == FALSE);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        }

        // NULL / low pointer with non-zero size -> ERROR_NOACCESS (998).
        SetLastError(0u);
        CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, NULL, 4u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        SetLastError(0u);
        CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_STOP, (const void *)(uintptr_t)0x1000u, 4u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        // 16 KiB RW + PAGE_NOACCESS guard page.
        unsigned char *region = (unsigned char *)VirtualAlloc(
            NULL, (SIZE_T)(INK_PAGE_STRIDE * 2u), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(region != NULL);
        unsigned char *second = region + INK_PAGE_STRIDE;
        DWORD old_prot = 0u;
        CHECK(VirtualProtect(second, (SIZE_T)INK_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

        // Inside NOACCESS page.
        SetLastError(0u);
        CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, second, 4u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        // Straddling 16 KiB boundary (2B RW + 2B NOACCESS).
        SetLastError(0u);
        CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_START, second - 2, 4u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        // Straddling 16 KiB boundary (4B RW + 4B NOACCESS) on Stop.
        SetLastError(0u);
        CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_STOP, second - 4, 8u) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        // Flush at boundary (second - 4) and unaligned (second - 5) pass probe; absent ID -> FALSE preserving LastError.
        uint32_t absent_id = 4321u;
        memcpy(second - 4, &absent_id, 4u);
        SetLastError(0x32300001u);
        CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, second - 4, 4u) == FALSE);
        CHECK(GetLastError() == 0x32300001u);

        memcpy(second - 5, &absent_id, 4u);
        SetLastError(0x32300002u);
        CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_START, second - 5, 4u) == FALSE);
        CHECK(GetLastError() == 0x32300002u);

        // PAGE_READONLY input page is readable and passes probe.
        memcpy(second - 4, &absent_id, 4u);
        CHECK(VirtualProtect(region, (SIZE_T)INK_PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
        SetLastError(0x32300003u);
        CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, second - 4, 4u) == FALSE);
        CHECK(GetLastError() == 0x32300003u);

        // Unsupported commands (0, 1, 5, 0xFFFFFFFF) & bad cmd-3 sizes -> FALSE preserving LastError.
        const UINT32 bad_cmds[] = { 0u, 1u, 5u, 0xFFFFFFFFu };
        for (size_t i = 0; i < sizeof(bad_cmds) / sizeof(bad_cmds[0]); ++i) {
            SetLastError(0x32300010u + (DWORD)i);
            CHECK(pNtUserProcessInkFeedbackCommand(bad_cmds[i], second - 4, 4u) == FALSE);
            CHECK(GetLastError() == 0x32300010u + (DWORD)i);
        }
        unsigned char eight[8] = { 0 };
        SetLastError(0x32300020u);
        CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, eight, 2u) == FALSE);
        CHECK(GetLastError() == 0x32300020u);
        SetLastError(0x32300021u);
        CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_START, eight, 8u) == FALSE);
        CHECK(GetLastError() == 0x32300021u);

        // Invalid pointer IDs (0, 1, 0x10002).
        const uint32_t bad_ids[] = { 0u, 1u, 0x00010002u };
        for (size_t i = 0; i < sizeof(bad_ids) / sizeof(bad_ids[0]); ++i) {
            SetLastError(0x32300030u + (DWORD)i);
            CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &bad_ids[i], 4u) == FALSE);
            CHECK(GetLastError() == 0x32300030u + (DWORD)i);
        }

        // Idempotent cmd 4 (absent ID / non-4 size) and cmd 2 no-op -> TRUE preserving LastError.
        SetLastError(0x32300040u);
        CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_STOP, &absent_id, 4u) == TRUE);
        CHECK(GetLastError() == 0x32300040u);

        SetLastError(0x32300041u);
        CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_STOP, eight, 8u) == TRUE);
        CHECK(GetLastError() == 0x32300041u);

        SetLastError(0x32300042u);
        CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_SUPERWET_STOP, &absent_id, 4u) == TRUE);
        CHECK(GetLastError() == 0x32300042u);

        CHECK(VirtualFree(region, 0u, MEM_RELEASE) == TRUE);
    }

    // 3. Window & PT_TOUCH negative test.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *kClass = L"ZeroInk323MainWnd";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = ink_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd = pCreateWindowExW(
        0u, kClass, L"ink323", WS_POPUP | WS_VISIBLE,
        20, 20, 260, 200, NULL, NULL, hinst, NULL);
    CHECK(hwnd != NULL);

    CHECK(pInitializeTouchInjection(4u, INK_FEEDBACK_NONE) == TRUE);
    unsigned char t_down[INK_TOUCH_INFO_SIZE];
    unsigned char t_up[INK_TOUCH_INFO_SIZE];
    build_touch_info(t_down, 1u, 80, 80, 0x10006u);
    build_touch_info(t_up, 1u, 80, 80, 0x40000u);
    CHECK(pInjectTouchInput(1u, t_down) == TRUE);
    uint32_t touch_id = pump_pointer_down_id(pPeekMessageW, hwnd);
    CHECK(touch_id >= 2u);

    SetLastError(0x32300100u);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &touch_id, 4u) == FALSE);
    CHECK(GetLastError() == 0x32300100u);
    CHECK(pInjectTouchInput(1u, t_up) == TRUE);
    CHECK(send_mouse_move(pSendInput, 5, 5) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);

    // 4. Real PT_PEN Start/Stop, actual mouse-move distinction, duplicate rejection,
    //    cross-thread rejection, and 2-pen nested refcount.
    HANDLE pen_dev1 = pCreateSyntheticPointerDevice(INK_PT_PEN, 1u, INK_FEEDBACK_NONE);
    CHECK(pen_dev1 != NULL);
    unsigned char pen_down1[INK_PTI_SIZE];
    unsigned char pen_upd1[INK_PTI_SIZE];
    unsigned char pen_up1[INK_PTI_SIZE];
    unsigned char pen_cancel1[INK_PTI_SIZE];
    build_pen_pti(pen_down1, 100, 100, 0x10006u, 512u);
    build_pen_pti(pen_upd1, 104, 102, 0x20006u, 512u);
    build_pen_pti(pen_up1, 100, 100, 0x40000u, 0u);
    build_pen_pti(pen_cancel1, 100, 100, 0x28000u, 0u);

    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_down1, 1u) == TRUE);
    uint32_t pen_id1 = pump_pointer_down_id(pPeekMessageW, hwnd);
    CHECK(pen_id1 >= 2u);

    // Normal pen suppression clears on actual mouse move.
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);
    CHECK(send_mouse_move(pSendInput, 6, 4) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);

    // Start via unaligned buffer inside PAGE_READONLY 16 KiB page.
    unsigned char *ro_page = (unsigned char *)VirtualAlloc(
        NULL, (SIZE_T)INK_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memcpy(ro_page + 3, &pen_id1, 4u);
    DWORD ro_old = 0u;
    CHECK(VirtualProtect(ro_page, (SIZE_T)INK_PAGE_STRIDE, PAGE_READONLY, &ro_old) == TRUE);

    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_upd1, 1u) == TRUE);
    SetLastError(0x32300101u);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, ro_page + 3, 4u) == TRUE);
    CHECK(GetLastError() == 0x32300101u);

    // Duplicate Start fails without double-counting.
    SetLastError(0x32300102u);
    CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_START, ro_page + 3, 4u) == FALSE);
    CHECK(GetLastError() == 0x32300102u);

    // Actual mouse moves unsuppress normal suppression, yet ForceHidePenCursor keeps CURSOR_SUPPRESSED
    // while NtUserIsMouseInputEnabled remains TRUE.
    CHECK(send_mouse_move(pSendInput, 7, 3) == 1u);
    CHECK(inject_nt_mouse_move(pNtUserInjectMouseInput, 2, 2) == TRUE);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);
    CHECK(pNtUserIsMouseInputEnabled() == TRUE);

    // Cross-thread Start fails preserving LastError and state.
    {
        CrossThreadArgs a = { pNtUserProcessInkFeedbackCommand, pen_id1, 0x32300103u, TRUE, 0u };
        HANDLE th = CreateThread(NULL, 0, cross_thread_start_proc, &a, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(a.ok == FALSE && a.err == 0x32300103u);
        CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);
    }

    // Nested 2-pen refcount via user32 #2608.
    HANDLE pen_dev2 = pCreateSyntheticPointerDevice(INK_PT_PEN, 1u, INK_FEEDBACK_NONE);
    CHECK(pen_dev2 != NULL);
    unsigned char pen_down2[INK_PTI_SIZE];
    build_pen_pti(pen_down2, 140, 120, 0x10006u, 600u);
    CHECK(pNtUserInjectPointerInput(pen_dev2, pen_down2, 1u) == TRUE);
    uint32_t pen_id2 = pump_pointer_down_id(pPeekMessageW, hwnd);
    CHECK(pen_id2 >= 2u && pen_id2 != pen_id1);

    SetLastError(0x32300104u);
    CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_START, &pen_id2, 4u) == TRUE);
    CHECK(GetLastError() == 0x32300104u);
    CHECK(send_mouse_move(pSendInput, 4, 4) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);

    // Stop pen 1 -> still suppressed (refcount 2 -> 1); duplicate Stop pen 1 -> still suppressed.
    SetLastError(0x32300105u);
    CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_STOP, &pen_id1, 4u) == TRUE);
    CHECK(GetLastError() == 0x32300105u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);

    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_STOP, &pen_id1, 4u) == TRUE);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);

    // Stop pen 2 -> refcount 1 -> 0 -> immediately CURSOR_SHOWING.
    SetLastError(0x32300106u);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_STOP, &pen_id2, 4u) == TRUE);
    CHECK(GetLastError() == 0x32300106u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);

    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE) == TRUE);
    CHECK(pNtUserRemoveInjectionDevice(pen_dev2) == TRUE);
    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_up1, 1u) == TRUE);
    CHECK(send_mouse_move(pSendInput, 3, 3) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);

    // 5. Automatic teardown paths: UP, CANCEL, display change, device removal, window destroy, thread exit.
    // 5a. UP teardown.
    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_down1, 1u) == TRUE);
    uint32_t id_up = pump_pointer_down_id(pPeekMessageW, hwnd);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_up, 4u) == TRUE);
    CHECK(send_mouse_move(pSendInput, 5, 5) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);
    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_up1, 1u) == TRUE);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_up, 4u) == FALSE);
    CHECK(send_mouse_move(pSendInput, 5, 5) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);

    // 5b. CANCEL teardown -> immediate CURSOR_SHOWING.
    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_down1, 1u) == TRUE);
    uint32_t id_cancel = pump_pointer_down_id(pPeekMessageW, hwnd);
    CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_cancel, 4u) == TRUE);
    CHECK(send_mouse_move(pSendInput, 4, 4) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);
    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_cancel1, 1u) == TRUE);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_cancel, 4u) == FALSE);

    // 5c. Display change teardown -> immediate CURSOR_SHOWING.
    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_down1, 1u) == TRUE);
    uint32_t id_disp = pump_pointer_down_id(pPeekMessageW, hwnd);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_disp, 4u) == TRUE);
    CHECK(send_mouse_move(pSendInput, 4, 4) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);
    CHECK(pChangeDisplaySettingsExW(NULL, NULL, NULL, 0u, NULL) == DISP_CHANGE_SUCCESSFUL);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_disp, 4u) == FALSE);

    // 5d. Device removal teardown -> immediate CURSOR_SHOWING.
    CHECK(pNtUserInjectPointerInput(pen_dev1, pen_down1, 1u) == TRUE);
    uint32_t id_dev = pump_pointer_down_id(pPeekMessageW, hwnd);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_dev, 4u) == TRUE);
    CHECK(send_mouse_move(pSendInput, 4, 4) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);
    CHECK(pNtUserRemoveInjectionDevice(pen_dev1) == TRUE);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_dev, 4u) == FALSE);

    // 5e. Window destroy teardown -> immediate CURSOR_SHOWING.
    HANDLE pen_dev3 = pCreateSyntheticPointerDevice(INK_PT_PEN, 1u, INK_FEEDBACK_NONE);
    CHECK(pen_dev3 != NULL);
    CHECK(pNtUserInjectPointerInput(pen_dev3, pen_down1, 1u) == TRUE);
    uint32_t id_wnd = pump_pointer_down_id(pPeekMessageW, hwnd);
    CHECK(pUser32ProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_wnd, 4u) == TRUE);
    CHECK(send_mouse_move(pSendInput, 4, 4) == 1u);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);
    CHECK(pDestroyWindow(hwnd) == TRUE);
    CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);
    CHECK(pNtUserProcessInkFeedbackCommand(INK_CMD_HIDE_START, &id_wnd, 4u) == FALSE);
    CHECK(pNtUserRemoveInjectionDevice(pen_dev3) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    // 5f. Owner thread exit teardown -> immediate CURSOR_SHOWING.
    {
        ExitWorkerArgs w;
        memset(&w, 0, sizeof(w));
        w.pRegisterClassExW = pRegisterClassExW;
        w.pCreateWindowExW = pCreateWindowExW;
        w.pCreateSyntheticPointerDevice = pCreateSyntheticPointerDevice;
        w.pNtUserInjectPointerInput = pNtUserInjectPointerInput;
        w.pPeekMessageW = pPeekMessageW;
        w.pInkCmd = pUser32ProcessInkFeedbackCommand;
        w.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        w.go_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(w.ready_ev != NULL && w.go_ev != NULL);

        HANDLE th = CreateThread(NULL, 0, exit_worker_proc, &w, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(w.ready_ev, 5000u) == WAIT_OBJECT_0);
        CHECK(w.started == TRUE);

        CHECK(send_mouse_move(pSendInput, 5, 5) == 1u);
        CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SUPPRESSED && ci_ok);

        SetEvent(w.go_ev);
        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CloseHandle(th);
        CloseHandle(w.ready_ev);
        CloseHandle(w.go_ev);

        CHECK(query_cursor_flags(pGetCursorInfo, pNtUserGetCursorInfo, &ci_ok) == CURSOR_SHOWING && ci_ok);
        if (w.pen_dev != NULL) {
            CHECK(pNtUserRemoveInjectionDevice(w.pen_dev) == TRUE);
        }
    }

    puts("PASS zero_ink323");
    return 0;
}
