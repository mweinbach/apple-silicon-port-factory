// Verified Win64 dynamic guest test for StartGlass AppStarting feedback cursor
// (win32u/glass297.rs + user32!ShowStartGlass):
//   - win32u!NtUserShowStartGlass
//   - user32!ShowStartGlass (named forwarder, Wine 12 user32.spec line 1134)
//
// Retail Win64/x86 evidence:
// - Windows 11 10.0.26100.863 win32kfull.sys + win32kfull.pdb:
//   - NtUserShowStartGlass (0x2a8b40) -> zzzShowStartGlass (0x297aa8) ->
//     zzzCalcStartCursorHide (0x1bb7e0) -> zzzUpdateCursorImage (0x6f990):
//     1 x DWORD dwTimeout arg, always returns TRUE (1) preserving LastError.
//   - 1..=0x80000000 activates W32PF_APPSTARTING until now + dwTimeout (same-
//     process calls overwrite deadline); 0 and >= 0x80000001 clear immediately.
//   - _GetCursorInfo (0x76114) returns gpcurLogCurrent (IDC_APPSTARTING = 32650
//     when queue cursor is IDC_ARROW = 32512 and ShowCursor >= 0), even while
//     CURSOR_SUPPRESSED (0x2) is set; NtUserGetCursor (0x20b8e0) keeps raw
//     IDC_ARROW.
//   - xxxRealInternalGetMessage (0x74f1f) clears W32PF_APPSTARTING on message
//     pump entry (PeekMessageW / NtUserRealInternalGetMessage).
//   - zzzUpdateCursorImage (0x6fbf2) dispatches EVENT_OBJECT_NAMECHANGE (0x800C),
//     EVENT_OBJECT_SHOW (0x8002), and EVENT_OBJECT_HIDE (0x8003) with
//     hwnd = NULL, idObject = OBJID_CURSOR (-9), idChild = CHILDID_SELF (0).
// - Windows 11 10.0.22000 (0x201e80), Windows 10 10.0.19041 x86
//   _zzzShowStartGlass@4 (0x13285f) & x64 (0x1d35a0), retail user32.dll
//   ShowStartGlass direct jump forwarder to win32u!NtUserShowStartGlass.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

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
#ifndef PM_NOREMOVE
#define PM_NOREMOVE 0x0000u
#endif

#define GLASS_IDC_ARROW             32512u
#define GLASS_IDC_IBEAM             32513u
#define GLASS_IDC_APPSTARTING       32650u
#define GLASS_PT_TOUCH              2u
#define GLASS_FEEDBACK_NONE         3u
#define GLASS_TOUCH_INFO_SIZE       144u
#define GLASS_INPUT_SIZE            40u

#define EVENT_OBJECT_SHOW_LOCAL       0x8002u
#define EVENT_OBJECT_HIDE_LOCAL       0x8003u
#define EVENT_OBJECT_NAMECHANGE_LOCAL 0x800Cu
#define OBJID_CURSOR_LOCAL            (-9L)
#define CHILDID_SELF_LOCAL            (0L)
#define WINEVENT_OUTOFCONTEXT_LOCAL   0x0000u

typedef struct {
    DWORD   cbSize;
    DWORD   flags;
    HCURSOR hCursor;
    POINT   ptScreenPos;
} GlassCursorInfo;

_Static_assert(sizeof(GlassCursorInfo) == 24, "Win64 CURSORINFO must be 24 bytes");

typedef BOOL      (WINAPI *PFN_ShowStartGlass)(DWORD);
typedef BOOL      (WINAPI *PFN_EnableMouseSuppression)(BOOL);
typedef BOOL      (WINAPI *PFN_IsMouseInputEnabled)(void);
typedef BOOL      (WINAPI *PFN_GetCursorInfo)(GlassCursorInfo *);
typedef HCURSOR   (WINAPI *PFN_GetCursor)(void);
typedef HCURSOR   (WINAPI *PFN_SetCursor)(HCURSOR);
typedef int       (WINAPI *PFN_ShowCursor)(BOOL);
typedef ULONG_PTR (WINAPI *PFN_NtUserHideCursorNoCapture)(void);
typedef HCURSOR   (WINAPI *PFN_NtUserGetCursorFrameInfo)(HCURSOR, DWORD, DWORD *, DWORD *);
typedef HCURSOR   (WINAPI *PFN_LoadCursorW)(HINSTANCE, LPCWSTR);
typedef UINT      (WINAPI *PFN_SendInput)(UINT, const void *, int);
typedef BOOL      (WINAPI *PFN_InitTouchInjection)(UINT32, DWORD);
typedef BOOL      (WINAPI *PFN_InjectTouchInput)(UINT32, const void *);
typedef BOOL      (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef BOOL      (WINAPI *PFN_NtUserRealInternalGetMessage)(LPMSG, HWND, UINT, UINT, UINT, BOOL);

typedef VOID      (CALLBACK *PFN_WinEventProc)(HANDLE, DWORD, HWND, LONG, LONG, DWORD, DWORD);
typedef HANDLE    (WINAPI *PFN_SetWinEventHook)(DWORD, DWORD, HMODULE, PFN_WinEventProc, DWORD, DWORD, DWORD);
typedef BOOL      (WINAPI *PFN_UnhookWinEvent)(HANDLE);

typedef ATOM      (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL      (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND      (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL      (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT   (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_ShowStartGlass g_nt_show_start_glass = NULL;
static PFN_GetCursorInfo  g_get_cursor_info = NULL;
static PFN_SetCursor      g_set_cursor = NULL;
static PFN_UnhookWinEvent g_unhook_win_event = NULL;

static volatile uint32_t g_wevt_count = 0;
static volatile DWORD    g_wevt_last_event = 0;
static volatile HWND     g_wevt_last_hwnd = (HWND)(uintptr_t)0xDEADu;
static volatile LONG     g_wevt_last_obj = 0;
static volatile LONG     g_wevt_last_child = -1;
static volatile HCURSOR  g_wevt_observed_cursor = NULL;
static volatile uint32_t g_wevt_mode = 0; // 0=record, 1=cancel, 2=set_ibeam, 3=self_unhook
static HCURSOR           g_ibeam_cursor = NULL;

static LRESULT CALLBACK glass_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static volatile BOOL callback_failed;
static VOID CALLBACK cursor_win_event_cb(
    HANDLE hook,
    DWORD event,
    HWND hwnd,
    LONG id_object,
    LONG id_child,
    DWORD thread_id,
    DWORD event_time)
{
    (void)thread_id;
    (void)event_time;
    if (id_object != OBJID_CURSOR_LOCAL) {
        return;
    }
    g_wevt_count++;
    g_wevt_last_event = event;
    g_wevt_last_hwnd = hwnd;
    g_wevt_last_obj = id_object;
    g_wevt_last_child = id_child;

    GlassCursorInfo ci;
    memset(&ci, 0, sizeof(ci));
    ci.cbSize = (DWORD)sizeof(ci);
    if (g_get_cursor_info && g_get_cursor_info(&ci)) {
        g_wevt_observed_cursor = ci.hCursor;
    }

    uint32_t mode = g_wevt_mode;
    if (mode == 1u) {
        g_wevt_mode = 0u;
        if (g_nt_show_start_glass(0u) != TRUE) callback_failed = TRUE;
    } else if (mode == 2u) {
        g_wevt_mode = 0u;
        (void)g_set_cursor(g_ibeam_cursor);
    } else if (mode == 3u) {
        g_wevt_mode = 0u;
        if (g_unhook_win_event(hook) != TRUE) callback_failed = TRUE;
    }
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void build_touch_info(unsigned char out[GLASS_TOUCH_INFO_SIZE], uint32_t id, int32_t x, int32_t y, uint32_t flags) {
    memset(out, 0, GLASS_TOUCH_INFO_SIZE);
    wr_u32(out, 0, GLASS_PT_TOUCH);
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

static UINT send_mouse_move(PFN_SendInput fn, int32_t dx, int32_t dy) {
    unsigned char rec[GLASS_INPUT_SIZE];
    memset(rec, 0, sizeof(rec));
    wr_u32(rec, 0, 0u); // INPUT_MOUSE
    wr_i32(rec, 8, dx);
    wr_i32(rec, 12, dy);
    wr_u32(rec, 20, MOUSEEVENTF_MOVE);
    return fn(1u, rec, (int)sizeof(rec));
}

typedef struct {
    PFN_ShowStartGlass fn;
    DWORD              timeout_ms;
    DWORD              sentinel;
    BOOL               ok;
    DWORD              err;
} WorkerArgs;

static DWORD WINAPI glass_worker_proc(LPVOID param) {
    WorkerArgs *a = (WorkerArgs *)param;
    SetLastError(a->sentinel);
    a->ok = a->fn(a->timeout_ms);
    a->err = GetLastError();
    return 0u;
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(k32 && w32u && u32);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32));

    // 1. Export resolution: win32u!NtUserShowStartGlass + named user32!ShowStartGlass.
    BIND(w32u, NtUserShowStartGlass, PFN_ShowStartGlass);
    BIND(u32, ShowStartGlass, PFN_ShowStartGlass);
    BIND(w32u, NtUserEnableMouseInputForCursorSuppression, PFN_EnableMouseSuppression);
    BIND(w32u, NtUserIsMouseInputEnabled, PFN_IsMouseInputEnabled);
    BIND(w32u, NtUserGetCursorInfo, PFN_GetCursorInfo);
    BIND(w32u, NtUserGetCursor, PFN_GetCursor);
    BIND(w32u, NtUserSetCursor, PFN_SetCursor);
    BIND(w32u, NtUserShowCursor, PFN_ShowCursor);
    BIND(w32u, NtUserHideCursorNoCapture, PFN_NtUserHideCursorNoCapture);
    BIND(w32u, NtUserGetCursorFrameInfo, PFN_NtUserGetCursorFrameInfo);
    BIND(w32u, NtUserInjectTouchInput, PFN_InjectTouchInput);
    BIND(w32u, NtUserRealInternalGetMessage, PFN_NtUserRealInternalGetMessage);

    BIND(u32, GetCursorInfo, PFN_GetCursorInfo);
    BIND(u32, GetCursor, PFN_GetCursor);
    BIND(u32, SetCursor, PFN_SetCursor);
    BIND(u32, ShowCursor, PFN_ShowCursor);
    BIND(u32, LoadCursorW, PFN_LoadCursorW);
    BIND(u32, SendInput, PFN_SendInput);
    BIND(u32, InitializeTouchInjection, PFN_InitTouchInjection);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, SetWinEventHook, PFN_SetWinEventHook);
    BIND(u32, UnhookWinEvent, PFN_UnhookWinEvent);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);

    g_def_wndproc = pDefWindowProcW;
    g_nt_show_start_glass = pNtUserShowStartGlass;
    g_get_cursor_info = pGetCursorInfo;
    g_set_cursor = pSetCursor;
    g_unhook_win_event = pUnhookWinEvent;

    HCURSOR arrow    = pLoadCursorW(NULL, (LPCWSTR)(uintptr_t)GLASS_IDC_ARROW);
    HCURSOR ibeam    = pLoadCursorW(NULL, (LPCWSTR)(uintptr_t)GLASS_IDC_IBEAM);
    HCURSOR appstart = pLoadCursorW(NULL, (LPCWSTR)(uintptr_t)GLASS_IDC_APPSTARTING);
    CHECK(arrow != NULL && ibeam != NULL && appstart != NULL);
    CHECK(arrow != appstart && ibeam != appstart);
    g_ibeam_cursor = ibeam;

    pSetCursor(arrow);
    while (pShowCursor(TRUE) < 0) {}
    if (pShowCursor(FALSE) < 0) {
        pShowCursor(TRUE);
    }

    // Baseline: IDC_ARROW visible in both GetCursor and GetCursorInfo.
    GlassCursorInfo ci;
    memset(&ci, 0, sizeof(ci));
    ci.cbSize = (DWORD)sizeof(ci);
    CHECK(pGetCursor() == arrow);
    CHECK(pNtUserGetCursor() == arrow);
    CHECK(pGetCursorInfo(&ci) == TRUE);
    CHECK(ci.flags == CURSOR_SHOWING);
    CHECK(ci.hCursor == arrow);

    // 2. Positive activation via win32u!NtUserShowStartGlass: preserves LastError,
    //    overrides GetCursorInfo/NtUserGetCursorInfo to IDC_APPSTARTING while
    //    GetCursor/NtUserGetCursor remain raw IDC_ARROW.
    SetLastError(0x29700001u);
    CHECK(pNtUserShowStartGlass(5000u) == TRUE);
    CHECK(GetLastError() == 0x29700001u);
    CHECK(pGetCursor() == arrow);
    CHECK(pNtUserGetCursor() == arrow);

    memset(&ci, 0, sizeof(ci));
    ci.cbSize = (DWORD)sizeof(ci);
    CHECK(pGetCursorInfo(&ci) == TRUE);
    CHECK(ci.flags == CURSOR_SHOWING);
    CHECK(ci.hCursor == appstart);

    memset(&ci, 0, sizeof(ci));
    ci.cbSize = (DWORD)sizeof(ci);
    CHECK(pNtUserGetCursorInfo(&ci) == TRUE);
    CHECK(ci.flags == CURSOR_SHOWING);
    CHECK(ci.hCursor == appstart);

    // 3. Unaligned & checked memory tests on GetCursorInfo / NtUserGetCursorFrameInfo
    //    while StartGlass is active.
    {
        unsigned char raw[32];
        memset(raw, 0xA5, sizeof(raw));
        DWORD cb = (DWORD)sizeof(GlassCursorInfo);
        memcpy(raw + 1, &cb, sizeof(cb));
        CHECK(pNtUserGetCursorInfo((GlassCursorInfo *)(void *)(raw + 1)) == TRUE);
        GlassCursorInfo out_ci;
        memcpy(&out_ci, raw + 1, sizeof(out_ci));
        CHECK(out_ci.cbSize == (DWORD)sizeof(GlassCursorInfo));
        CHECK(out_ci.flags == CURSOR_SHOWING);
        CHECK(out_ci.hCursor == appstart);
        CHECK(raw[0] == 0xA5u && raw[1 + sizeof(GlassCursorInfo)] == 0xA5u);

        unsigned char fbuf[12];
        memset(fbuf, 0x5A, sizeof(fbuf));
        DWORD *rate_p  = (DWORD *)(void *)(fbuf + 1);
        DWORD *steps_p = (DWORD *)(void *)(fbuf + 5);
        CHECK(pNtUserGetCursorFrameInfo(out_ci.hCursor, 0u, rate_p, steps_p) == appstart);
        DWORD rate = 0xFFFFFFFFu, steps = 0u;
        memcpy(&rate, rate_p, sizeof(rate));
        memcpy(&steps, steps_p, sizeof(steps));
        CHECK(rate == 0u && steps == 1u);
        CHECK(fbuf[0] == 0x5Au && fbuf[9] == 0x5Au);

        SetLastError(0u);
        CHECK(pNtUserGetCursorInfo(NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        GlassCursorInfo bad_cb;
        memset(&bad_cb, 0, sizeof(bad_cb));
        bad_cb.cbSize = 12u;
        SetLastError(0u);
        CHECK(pGetCursorInfo(&bad_cb) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0u);
        CHECK(pNtUserGetCursorInfo((GlassCursorInfo *)(uintptr_t)0x1000u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        void *ro = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro != NULL);
        memcpy(ro, &cb, sizeof(cb));
        DWORD old_prot = 0;
        CHECK(VirtualProtect(ro, 4096, PAGE_READONLY, &old_prot) == TRUE);
        SetLastError(0u);
        CHECK(pNtUserGetCursorInfo((GlassCursorInfo *)ro) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(VirtualFree(ro, 0, MEM_RELEASE) == TRUE);

        // Failed queries must not disturb active StartGlass state.
        memset(&ci, 0, sizeof(ci));
        ci.cbSize = (DWORD)sizeof(ci);
        CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart);
    }

    // 4. Non-arrow, NULL, and hidden cursors (ShowCursor < 0, HideCursorNoCapture)
    //    must not be overridden by StartGlass.
    CHECK(pNtUserSetCursor(ibeam) == arrow);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == ibeam && ci.flags == CURSOR_SHOWING);
    CHECK(pNtUserSetCursor(NULL) == ibeam);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == NULL && ci.flags == 0u);
    CHECK(pNtUserSetCursor(arrow) == NULL);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart && ci.flags == CURSOR_SHOWING);

    CHECK(pNtUserShowCursor(FALSE) == -1);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == 0u && ci.hCursor == arrow);
    CHECK(pNtUserShowCursor(TRUE) == 0);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING && ci.hCursor == appstart);

    CHECK(pNtUserHideCursorNoCapture() == 1u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == 0u && ci.hCursor == arrow);
    (void)pNtUserShowCursor(TRUE);
    (void)pNtUserShowCursor(FALSE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING && ci.hCursor == appstart);

    // 5. Cancellation via user32!ShowStartGlass(0) + retail timeout boundary
    //    semantics (0x80000000 active, 0x80000001 / 0xFFFFFFFF expire immediately,
    //    deadline overwrite & natural timeout expiry).
    SetLastError(0x29700002u);
    CHECK(pShowStartGlass(0u) == TRUE);
    CHECK(GetLastError() == 0x29700002u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);

    SetLastError(0x29700003u);
    CHECK(pShowStartGlass(0x80000000u) == TRUE);
    CHECK(GetLastError() == 0x29700003u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart);
    CHECK(pNtUserShowStartGlass(0xFFFFFFFFu) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);

    CHECK(pShowStartGlass(5000u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart);
    CHECK(pNtUserShowStartGlass(0x80000001u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);

    // Same-process overwrite shortens long deadline and naturally expires.
    CHECK(pNtUserShowStartGlass(5000u) == TRUE);
    CHECK(pShowStartGlass(35u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart);
    Sleep(75u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);

    // 6. Cursor suppression integration (suppress293 + touch injection):
    //    StartGlass never unsuppresses, and GetCursorInfo reports CURSOR_SUPPRESSED
    //    alongside effective IDC_APPSTARTING while suppressed.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *kClass = L"ZeroGlass297Window";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = (UINT)sizeof(wc);
    wc.lpfnWndProc = glass_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd = pCreateWindowExW(
        0u, kClass, L"glass297", WS_POPUP | WS_VISIBLE,
        24, 24, 260, 200, NULL, NULL, hinst, NULL);
    CHECK(hwnd != NULL);
    CHECK(pInitializeTouchInjection(4u, GLASS_FEEDBACK_NONE) == TRUE);

    CHECK(pNtUserEnableMouseInputForCursorSuppression(FALSE) == TRUE);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED && ci.hCursor == arrow);

    CHECK(pNtUserShowStartGlass(5000u) == TRUE);
    CHECK(pNtUserIsMouseInputEnabled() == FALSE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED && ci.hCursor == appstart);

    CHECK(pNtUserEnableMouseInputForCursorSuppression(TRUE) == TRUE);
    CHECK(pNtUserIsMouseInputEnabled() == TRUE);
    CHECK(pNtUserGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED && ci.hCursor == appstart);

    CHECK(send_mouse_move(pSendInput, 6, 4) == 1u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING && ci.hCursor == appstart);

    unsigned char t_down[GLASS_TOUCH_INFO_SIZE];
    unsigned char t_up[GLASS_TOUCH_INFO_SIZE];
    build_touch_info(t_down, 1u, 80, 80, 0x10006u);
    build_touch_info(t_up, 1u, 80, 80, 0x40000u);
    CHECK(pNtUserInjectTouchInput(1u, t_down) == TRUE);
    CHECK(pNtUserInjectTouchInput(1u, t_up) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED && ci.hCursor == appstart);

    CHECK(pShowStartGlass(0u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SUPPRESSED && ci.hCursor == arrow);
    CHECK(send_mouse_move(pSendInput, 4, 2) == 1u);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.flags == CURSOR_SHOWING && ci.hCursor == arrow);

    // 7. Message pump clears W32PF_APPSTARTING (PeekMessageW & NtUserRealInternalGetMessage).
    MSG msg;
    memset(&msg, 0, sizeof(msg));
    CHECK(pNtUserShowStartGlass(5000u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart);
    (void)pPeekMessageW(&msg, NULL, 0u, 0u, PM_NOREMOVE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);

    CHECK(pShowStartGlass(5000u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart);
    (void)pNtUserRealInternalGetMessage(&msg, NULL, 0u, 0u, PM_NOREMOVE, FALSE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);

    // 8. SetWinEventHook cursor notifications + re-entrant callback revalidation.
    DWORD pid = GetCurrentProcessId();
    DWORD tid = GetCurrentThreadId();
    HANDLE hook = pSetWinEventHook(
        EVENT_OBJECT_SHOW_LOCAL,
        EVENT_OBJECT_NAMECHANGE_LOCAL,
        NULL,
        cursor_win_event_cb,
        pid,
        tid,
        WINEVENT_OUTOFCONTEXT_LOCAL);
    CHECK(hook != NULL);

    g_wevt_count = 0u;
    g_wevt_mode = 0u;
    CHECK(pNtUserShowStartGlass(5000u) == TRUE);
    CHECK(g_wevt_count == 1u);
    CHECK(g_wevt_last_event == EVENT_OBJECT_NAMECHANGE_LOCAL);
    CHECK(g_wevt_last_hwnd == NULL);
    CHECK(g_wevt_last_obj == OBJID_CURSOR_LOCAL);
    CHECK(g_wevt_last_child == CHILDID_SELF_LOCAL);
    CHECK(g_wevt_observed_cursor == appstart);

    // Repeat call while already IDC_APPSTARTING must not emit a duplicate WinEvent.
    CHECK(pShowStartGlass(5000u) == TRUE);
    CHECK(g_wevt_count == 1u);

    // ShowCursor hide/show emits EVENT_OBJECT_HIDE / EVENT_OBJECT_SHOW.
    CHECK(pShowCursor(FALSE) == -1);
    CHECK(g_wevt_count == 2u && g_wevt_last_event == EVENT_OBJECT_HIDE_LOCAL);
    CHECK(pShowCursor(TRUE) == 0);
    CHECK(g_wevt_count == 3u && g_wevt_last_event == EVENT_OBJECT_SHOW_LOCAL);
    CHECK(g_wevt_observed_cursor == appstart);

    // Cancel emits EVENT_OBJECT_NAMECHANGE back to arrow.
    CHECK(pShowStartGlass(0u) == TRUE);
    CHECK(g_wevt_count == 4u && g_wevt_last_event == EVENT_OBJECT_NAMECHANGE_LOCAL);
    CHECK(g_wevt_observed_cursor == arrow);

    // Callback revalidation: re-entrant NtUserShowStartGlass(0) inside activation
    // callback must stick and not be clobbered when the outer call returns.
    g_wevt_count = 0u;
    g_wevt_mode = 1u;
    CHECK(pNtUserShowStartGlass(5000u) == TRUE);
    CHECK(g_wevt_count == 2u);
    CHECK(g_wevt_observed_cursor == arrow);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);

    // Callback revalidation: re-entrant SetCursor(IDC_IBEAM) inside callback sticks
    // while StartGlass stays active for a later SetCursor(IDC_ARROW).
    g_wevt_count = 0u;
    g_wevt_mode = 2u;
    CHECK(pNtUserShowStartGlass(5000u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == ibeam);
    CHECK(pSetCursor(arrow) == ibeam);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart);
    CHECK(pShowStartGlass(0u) == TRUE);
    CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);

    // Callback revalidation: self-unhook inside callback suppresses later events.
    g_wevt_count = 0u;
    g_wevt_mode = 3u;
    CHECK(pNtUserShowStartGlass(5000u) == TRUE);
    CHECK(g_wevt_count == 1u);
    CHECK(!callback_failed);
    CHECK(pShowStartGlass(0u) == TRUE);
    CHECK(g_wevt_count == 1u);

    // 9. Cross-thread visibility of process-wide StartGlass state.
    {
        WorkerArgs a = { pNtUserShowStartGlass, 5000u, 0x2970000Au, FALSE, 0u };
        HANDLE th = CreateThread(NULL, 0, glass_worker_proc, &a, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(a.ok == TRUE && a.err == 0x2970000Au);
        CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == appstart);

        WorkerArgs b = { pShowStartGlass, 0u, 0x2970000Bu, FALSE, 0u };
        th = CreateThread(NULL, 0, glass_worker_proc, &b, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(b.ok == TRUE && b.err == 0x2970000Bu);
        CHECK(pGetCursorInfo(&ci) == TRUE && ci.hCursor == arrow);
    }

    CHECK(pDestroyWindow(hwnd) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_glass297");
    return 0;
}
