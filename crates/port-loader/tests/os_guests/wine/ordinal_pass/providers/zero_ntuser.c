// Verified Win64 win32u.dll NtUser* guest-local window/menu/input/clipboard/IME/
// cursor/DPI/queue/DDE/thread-info providers (user_more, 48 syscalls).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#define SLOT(name, num) \
    __typeof__(name) slot_##name = (void *)GetProcAddress(u32, MAKEINTRESOURCEA(num)); \
    CHECK(slot_##name && !GetProcAddress(u32, #name + 6))

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS              ((NTSTATUS)0x00000000L)
#define NT_STATUS_INVALID_INFO_CLASS   ((NTSTATUS)0xC0000003L)
#define NT_STATUS_INFO_LENGTH_MISMATCH ((NTSTATUS)0xC0000004L)
#define NT_STATUS_INVALID_HANDLE       ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER    ((NTSTATUS)0xC000000DL)

typedef BOOL     (WINAPI *GetFeedbackFn)(HWND, UINT32, DWORD, UINT32 *, VOID *);
typedef BOOL     (WINAPI *SetFeedbackFn)(HWND, UINT32, DWORD, UINT32, const VOID *);
typedef BOOL     (WINAPI *SetDlgDpiFn)(HWND, DWORD, DWORD);
typedef BOOL     (WINAPI *SetDlgPtrFn)(HWND, ULONG_PTR);
typedef BOOL     (WINAPI *HwndBoolFn)(HWND);
typedef BOOL     (WINAPI *CheckWinDeskFn)(HWND, DWORD);
typedef NTSTATUS (WINAPI *MinMaxFn)(HWND, UINT, LONG);
typedef BOOL     (WINAPI *SetBandFn)(HWND, HWND, DWORD);
typedef BOOL     (WINAPI *ForceDpiFn)(HWND, ULONG);
typedef NTSTATUS (WINAPI *SetDpiFn)(HWND, ULONG);
typedef BOOL     (WINAPI *UlongBoolFn)(ULONG);
typedef BOOL     (WINAPI *GetOemSizeFn)(ULONG, SIZE *);
typedef BOOL     (WINAPI *BitBltSysBmpFn)(HDC, LONG, LONG, ULONG, LONG);
typedef BOOL     (WINAPI *VoidBoolFn)(void);
typedef BOOL     (WINAPI *BroadcastImeFn)(HWND, BOOL);
typedef BOOL     (WINAPI *NlsKbdImeFn)(ULONG, ULONG);
typedef BOOL     (WINAPI *SetLayoutHdlFn)(HKL, HKL);
typedef ULONG_PTR (WINAPI *ForceNumpadFn)(BOOL);
typedef ULONG_PTR (WINAPI *VoidUptrFn)(void);
typedef BOOL     (WINAPI *LockCursorFn)(const RECT *);
typedef BOOL     (WINAPI *LinkDpiCurFn)(HCURSOR, HCURSOR, ULONG);
typedef BOOL     (WINAPI *GetClipTokFn)(HANDLE *, DWORD);
typedef ULONG    (WINAPI *SetThStateFn)(LONG, LONG);
typedef BOOL     (WINAPI *ValidateHdlFn)(HANDLE);
typedef BOOL     (WINAPI *ValidateTmrFn)(LPARAM);
typedef BOOL     (WINAPI *SendEventFn)(HWND, UINT, WPARAM, LPARAM);
typedef ULONG    (WINAPI *DdeInitFn)(HANDLE *, HWND *, ULONG *, LONG, ULONG_PTR);
typedef ULONG    (WINAPI *DdeUpdateFn)(HANDLE, ULONG *, ULONG);
typedef BOOL     (WINAPI *CsDdeUninitFn)(HANDLE);
typedef BOOL     (WINAPI *BroadcastThemeFn)(WPARAM, LPARAM);
typedef BOOL     (WINAPI *RegBsdrFn)(HWND, ULONG);
typedef HWND     (WINAPI *QueryBsdrFn)(void);
typedef BOOL     (WINAPI *PaintMonFn)(HMONITOR, HDC, const RECT *);
typedef NTSTATUS (WINAPI *QueryThInfoFn)(HANDLE, ULONG, VOID *, ULONG);
typedef NTSTATUS (WINAPI *SetThInfoFn)(HANDLE, ULONG, const VOID *, ULONG);

typedef BOOL     (WINAPI *SetWinFnidFn)(HWND, USHORT);
typedef BOOL     (WINAPI *GetBandFn)(HWND, DWORD *);

typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT  (WINAPI *SendMsgWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *PeekMsgWFn)(MSG *, HWND, UINT, UINT, UINT);
typedef BOOL     (WINAPI *SetWinTextWFn)(HWND, LPCWSTR);
typedef BOOL     (WINAPI *GetWinRectFn)(HWND, RECT *);
typedef UINT     (WINAPI *GetDpiWinFn)(HWND);
typedef BOOL     (WINAPI *IsIconicFn)(HWND);
typedef BOOL     (WINAPI *IsZoomedFn)(HWND);
typedef HWND     (WINAPI *GetFgWinFn)(void);
typedef BOOL     (WINAPI *LockFgWinFn)(UINT);
typedef HCURSOR  (WINAPI *LoadCurWFn)(HINSTANCE, LPCWSTR);
typedef BOOL     (WINAPI *GetCurInfoFn)(CURSORINFO *);
typedef BOOL     (WINAPI *GetClipCurFn)(RECT *);
typedef HKL      (WINAPI *GetKbdLayoutFn)(DWORD);
typedef int      (WINAPI *ToUnicodeFn)(UINT, UINT, const BYTE *, LPWSTR, int, UINT);
typedef BOOL     (WINAPI *IsMipEnabledFn)(void);
typedef BOOL     (WINAPI *OpenClipFn)(HWND);
typedef BOOL     (WINAPI *CloseClipFn)(void);
typedef HANDLE   (WINAPI *GetClipDataFn)(UINT);
typedef HMENU    (WINAPI *CreateMenuFn)(void);
typedef HMENU    (WINAPI *CreatePopupMenuFn)(void);
typedef BOOL     (WINAPI *AppendMenuWFn)(HMENU, UINT, UINT_PTR, LPCWSTR);
typedef BOOL     (WINAPI *SetMenuFn)(HWND, HMENU);
typedef BOOL     (WINAPI *DestroyMenuFn)(HMENU);
typedef DWORD    (WINAPI *CalcMenuBarFn)(HWND, DWORD, DWORD, DWORD, RECT *);
typedef UINT_PTR (WINAPI *SetTimerFn)(HWND, UINT_PTR, UINT, TIMERPROC);
typedef BOOL     (WINAPI *KillTimerFn)(HWND, UINT_PTR);
typedef BOOL     (WINAPI *IsWindowFn)(HWND);
typedef BOOL     (WINAPI *GetAutoRotFn)(DWORD *);
typedef HMONITOR (WINAPI *MonFromPtFn)(POINT, DWORD);
typedef int      (WINAPI *GetSysMetFn)(int);
typedef BOOL     (WINAPI *AttachThInFn)(DWORD, DWORD, BOOL);
typedef HANDLE   (WINAPI *ImmGetCtxFn)(HWND);
typedef BOOL     (WINAPI *ImmRelCtxFn)(HWND, HANDLE);
typedef BOOL     (WINAPI *ImmGetOpenFn)(HANDLE);
typedef BOOL     (WINAPI *ImmGetConvFn)(HANDLE, DWORD *, DWORD *);

typedef HDC      (WINAPI *CreateCompatDcFn)(HDC);
typedef HBITMAP  (WINAPI *CreateCompatBmpFn)(HDC, int, int);
typedef HGDIOBJ  (WINAPI *SelectObjFn)(HDC, HGDIOBJ);
typedef BOOL     (WINAPI *DeleteObjFn)(HGDIOBJ);
typedef BOOL     (WINAPI *DeleteDcFn)(HDC);
typedef COLORREF (WINAPI *GetPixelFn)(HDC, int, int);
typedef BOOL     (WINAPI *GetTokInfoFn)(HANDLE, DWORD, VOID *, DWORD, DWORD *);

static DefWinProcWFn g_def_proc;
static volatile int g_ime_open_count;
static volatile int g_ime_close_count;
static volatile int g_event_seen;
static volatile WPARAM g_event_wp;
static volatile LPARAM g_event_lp;
static volatile int g_dpi_changed_count;

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == 0x0282 /* WM_IME_NOTIFY */) {
        if (wp == 0x0002 /* IMN_OPENSTATUSWINDOW */) {
            g_ime_open_count++;
        } else if (wp == 0x0001 /* IMN_CLOSESTATUSWINDOW */) {
            g_ime_close_count++;
        }
    } else if (msg == 0x0455 /* WM_USER + 0x55 */) {
        g_event_seen++;
        g_event_wp = wp;
        g_event_lp = lp;
        return 0x1234;
    } else if (msg == 0x02E0 /* WM_DPICHANGED */) {
        g_dpi_changed_count++;
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

static void CALLBACK dummy_timer_proc(HWND hwnd, UINT msg, UINT_PTR id, DWORD time) {
    (void)hwnd; (void)msg; (void)id; (void)time;
}

typedef struct {
    HANDLE ready_ev;
    HANDLE stop_ev;
    DWORD tid;
    PeekMsgWFn peek;
} WorkerArgs;

static DWORD WINAPI queue_worker(LPVOID param) {
    WorkerArgs *a = (WorkerArgs *)param;
    MSG m;
    a->tid = GetCurrentThreadId();
    a->peek(&m, NULL, 0, 0, PM_NOREMOVE);
    SetEvent(a->ready_ev);
    WaitForSingleObject(a->stop_ev, 5000);
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE g32  = LoadLibraryA("gdi32.dll");
    HMODULE imm  = LoadLibraryA("imm32.dll");
    HMODULE adv  = LoadLibraryA("advapi32.dll");
    CHECK(w32u && u32 && g32 && imm && adv);

    // Bind all 48 new NtUser* providers from win32u.dll
    BIND(w32u, NtUserGetWindowFeedbackSetting, GetFeedbackFn);
    BIND(w32u, NtUserSetWindowFeedbackSetting, SetFeedbackFn);
    BIND(w32u, NtUserSetDialogControlDpiChangeBehavior, SetDlgDpiFn);
    BIND(w32u, NtUserSetDialogPointer, SetDlgPtrFn);
    BIND(w32u, NtUserSetMsgBox, HwndBoolFn);
    BIND(w32u, NtUserCheckWindowThreadDesktop, CheckWinDeskFn);
    BIND(w32u, NtUserMinMaximize, MinMaxFn);
    BIND(w32u, NtUserSetWindowBand, SetBandFn);
    BIND(w32u, NtUserSetForegroundWindowForApplication, HwndBoolFn);
    BIND(w32u, NtUserForceWindowToDpiForTest, ForceDpiFn);
    BIND(w32u, NtUserSetDpiForWindow, SetDpiFn);
    BIND(w32u, NtUserDeferWindowDpiChanges, HwndBoolFn);
    BIND(w32u, NtUserRestoreWindowDpiChanges, HwndBoolFn);
    BIND(w32u, NtUserEnsureDpiDepSysMetCacheForPlateau, UlongBoolFn);
    BIND(w32u, NtUserGetOemBitmapSize, GetOemSizeFn);
    BIND(w32u, NtUserBitBltSysBmp, BitBltSysBmpFn);
    BIND(w32u, NtUserGetIMEShowStatus, VoidBoolFn);
    BIND(w32u, NtUserBroadcastImeShowStatusChange, BroadcastImeFn);
    BIND(w32u, NtUserCheckImeShowStatusInThread, HwndBoolFn);
    BIND(w32u, NtUserNlsKbdSendIMENotification, NlsKbdImeFn);
    BIND(w32u, NtUserSetThreadLayoutHandles, SetLayoutHdlFn);
    BIND(w32u, NtUserForceEnableNumpadTranslation, ForceNumpadFn);
    BIND(w32u, NtUserAutoPromoteMouseInPointer, UlongBoolFn);
    BIND(w32u, NtUserPromoteMouseInPointer, UlongBoolFn);
    BIND(w32u, NtUserShowSystemCursor, UlongBoolFn);
    BIND(w32u, NtUserHideCursorNoCapture, VoidUptrFn);
    BIND(w32u, NtUserLockCursor, LockCursorFn);
    BIND(w32u, NtUserLinkDpiCursor, LinkDpiCurFn);
    BIND(w32u, NtUserAllowForegroundActivation, VoidBoolFn);
    BIND(w32u, NtUserGetClipboardAccessToken, GetClipTokFn);
    BIND(w32u, NtUserEnablePerMonitorMenuScaling, VoidBoolFn);
    BIND(w32u, NtUserMNDragLeave, VoidBoolFn);
    BIND(w32u, NtUserIsQueueAttached, VoidBoolFn);
    BIND(w32u, NtUserDoInitMessagePumpHook, VoidBoolFn);
    BIND(w32u, NtUserDoUninitMessagePumpHook, VoidBoolFn);
    BIND(w32u, NtUserSetThreadState, SetThStateFn);
    BIND(w32u, NtUserValidateHandleSecure, ValidateHdlFn);
    BIND(w32u, NtUserValidateTimerCallback, ValidateTmrFn);
    BIND(w32u, NtUserSendEventMessage, SendEventFn);
    BIND(w32u, NtUserDdeInitialize, DdeInitFn);
    BIND(w32u, NtUserUpdateInstance, DdeUpdateFn);
    BIND(w32u, NtUserCsDdeUninitialize, CsDdeUninitFn);
    BIND(w32u, NtUserBroadcastThemeChangeEvent, BroadcastThemeFn);
    BIND(w32u, NtUserRegisterBSDRWindow, RegBsdrFn);
    BIND(w32u, NtUserQueryBSDRWindow, QueryBsdrFn);
    BIND(w32u, NtUserSetAutoRotation, UlongBoolFn);
    SLOT(NtUserSetAutoRotation, 2507);
    SLOT(NtUserSendEventMessage, 2537);
    SLOT(NtUserForceEnableNumpadTranslation, 2600);
    SLOT(NtUserForceWindowToDpiForTest, 2642);
    SLOT(NtUserRestoreWindowDpiChanges, 2643);
    SLOT(NtUserDeferWindowDpiChanges, 2644);
    SLOT(NtUserSetForegroundWindowForApplication, 2649);
    SLOT(NtUserSetDpiForWindow, 2661);
    SLOT(NtUserBroadcastThemeChangeEvent, 2708);
    BIND(w32u, NtUserPaintMonitor, PaintMonFn);
    BIND(w32u, NtUserQueryInformationThread, QueryThInfoFn);
    BIND(w32u, NtUserSetInformationThread, SetThInfoFn);

    // Existing win32u / user32 / gdi32 / imm32 / advapi32 helpers
    BIND(w32u, NtUserSetWindowFNID, SetWinFnidFn);
    BIND(w32u, NtUserGetWindowBand, GetBandFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    g_def_proc = DefWindowProcW;
    BIND(u32, SendMessageW, SendMsgWFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, SetWindowTextW, SetWinTextWFn);
    BIND(u32, GetWindowRect, GetWinRectFn);
    BIND(u32, GetDpiForWindow, GetDpiWinFn);
    BIND(u32, IsIconic, IsIconicFn);
    BIND(u32, IsZoomed, IsZoomedFn);
    BIND(u32, GetForegroundWindow, GetFgWinFn);
    BIND(u32, LockSetForegroundWindow, LockFgWinFn);
    BIND(u32, LoadCursorW, LoadCurWFn);
    BIND(u32, GetCursorInfo, GetCurInfoFn);
    BIND(u32, GetClipCursor, GetClipCurFn);
    BIND(u32, GetKeyboardLayout, GetKbdLayoutFn);
    BIND(u32, ToUnicode, ToUnicodeFn);
    BIND(u32, IsMouseInPointerEnabled, IsMipEnabledFn);
    BIND(u32, OpenClipboard, OpenClipFn);
    BIND(u32, CloseClipboard, CloseClipFn);
    BIND(u32, GetClipboardData, GetClipDataFn);
    BIND(u32, CreateMenu, CreateMenuFn);
    BIND(u32, CreatePopupMenu, CreatePopupMenuFn);
    BIND(u32, AppendMenuW, AppendMenuWFn);
    BIND(u32, SetMenu, SetMenuFn);
    BIND(u32, DestroyMenu, DestroyMenuFn);
    BIND(u32, CalcMenuBar, CalcMenuBarFn);
    BIND(u32, SetTimer, SetTimerFn);
    BIND(u32, KillTimer, KillTimerFn);
    BIND(u32, IsWindow, IsWindowFn);
    BIND(u32, GetAutoRotationState, GetAutoRotFn);
    BIND(u32, MonitorFromPoint, MonFromPtFn);
    BIND(u32, GetSystemMetrics, GetSysMetFn);
    BIND(u32, AttachThreadInput, AttachThInFn);

    BIND(imm, ImmGetContext, ImmGetCtxFn);
    BIND(imm, ImmReleaseContext, ImmRelCtxFn);
    BIND(imm, ImmGetOpenStatus, ImmGetOpenFn);
    BIND(imm, ImmGetConversionStatus, ImmGetConvFn);

    BIND(g32, CreateCompatibleDC, CreateCompatDcFn);
    BIND(g32, CreateCompatibleBitmap, CreateCompatBmpFn);
    BIND(g32, SelectObject, SelectObjFn);
    BIND(g32, DeleteObject, DeleteObjFn);
    BIND(g32, DeleteDC, DeleteDcFn);
    BIND(g32, GetPixel, GetPixelFn);

    BIND(adv, GetTokenInformation, GetTokInfoFn);

    // Register test window class with DLGWINDOWEXTRA (32 >= 30) bytes
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = hinst;
    wc.cbWndExtra = 32;
    wc.hCursor = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
    wc.lpszClassName = L"ZeroNtUserTestClass";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND parent = CreateWindowExW(
        0, wc.lpszClassName, L"ZeroNtUserParent", WS_OVERLAPPEDWINDOW,
        20, 20, 240, 160, NULL, NULL, hinst, NULL);
    HWND sibling = CreateWindowExW(
        0, wc.lpszClassName, L"ZeroNtUserSibling", WS_OVERLAPPEDWINDOW,
        40, 40, 200, 140, NULL, NULL, hinst, NULL);
    HWND child_scale = CreateWindowExW(
        0, L"STATIC", L"Scale", WS_CHILD | WS_VISIBLE,
        10, 10, 60, 24, parent, NULL, hinst, NULL);
    HWND child_fixed = CreateWindowExW(
        0, L"STATIC", L"Fixed", WS_CHILD | WS_VISIBLE,
        10, 40, 60, 24, parent, NULL, hinst, NULL);
    CHECK(parent && sibling && child_scale && child_fixed);

    // -----------------------------------------------------------------------
    // 1. Window feedback settings (positive, ancestor inheritance, unaligned, negative)
    // -----------------------------------------------------------------------
    {
        UINT32 sz = 4;
        BOOL val = FALSE;
        CHECK(!NtUserGetWindowFeedbackSetting(NULL, 1, 0, &sz, &val));
        CHECK(!NtUserGetWindowFeedbackSetting(parent, 0, 0, &sz, &val));
        CHECK(!NtUserGetWindowFeedbackSetting(parent, 12, 0, &sz, &val));
        CHECK(!NtUserSetWindowFeedbackSetting(parent, 1, 1, 4, &val));
        CHECK(!NtUserSetWindowFeedbackSetting(parent, 1, 0, 2, &val));
        CHECK(!NtUserGetWindowFeedbackSetting(parent, 1, 0, &sz, &val));

        BYTE raw_in[8];
        memset(raw_in, 0, sizeof(raw_in));
        BOOL on = TRUE;
        memcpy(raw_in + 1, &on, sizeof(on));
        CHECK(NtUserSetWindowFeedbackSetting(parent, 1, 0, 4, raw_in + 1));

        UINT32 qsz = 0;
        CHECK(NtUserGetWindowFeedbackSetting(parent, 1, 0, &qsz, NULL) && qsz == 4);
        UINT32 small_sz = 2;
        CHECK(!NtUserGetWindowFeedbackSetting(parent, 1, 0, &small_sz, &val)
              && GetLastError() == ERROR_INSUFFICIENT_BUFFER && small_sz == 4);

        BYTE raw_out[8];
        memset(raw_out, 0, sizeof(raw_out));
        sz = 4;
        CHECK(!NtUserGetWindowFeedbackSetting(child_scale, 1, 0, &sz, raw_out + 1));
        CHECK(NtUserGetWindowFeedbackSetting(child_scale, 1, 1 /* GWFS_INCLUDE_ANCESTORS */, &sz, raw_out + 1));
        BOOL got = FALSE;
        memcpy(&got, raw_out + 1, sizeof(got));
        CHECK(got == TRUE);

        CHECK(NtUserSetWindowFeedbackSetting(parent, 1, 0, 0, NULL));
        CHECK(!NtUserGetWindowFeedbackSetting(parent, 1, 0, &sz, &val));
    }

    // -----------------------------------------------------------------------
    // 2. Dialog pointer, dialog DPI change behavior, per-window DPI & plateau, MsgBox
    // -----------------------------------------------------------------------
    {
        CHECK(!NtUserSetDialogPointer(NULL, 0x1234));
        CHECK(!NtUserSetDialogPointer(child_scale, 0x1234)); // STATIC extra < 30
        CHECK(NtUserSetDialogPointer(parent, 0x5678));
        CHECK(NtUserSetWindowFNID(parent, 0x02A4 /* FNID_DIALOG */));
        CHECK(!NtUserSetWindowFNID(parent, 0x02A0 /* FNID_BUTTON */));

        CHECK(!NtUserSetDialogControlDpiChangeBehavior(NULL, 2, 2));
        CHECK(!NtUserSetDialogControlDpiChangeBehavior(child_fixed, 0x80, 0));
        CHECK(NtUserSetDialogControlDpiChangeBehavior(child_fixed, 2 /* DCDC_DISABLE_RELAYOUT */, 2));

        RECT rc_fixed_before, rc_scale_before;
        CHECK(GetWindowRect(child_fixed, &rc_fixed_before));
        CHECK(GetWindowRect(child_scale, &rc_scale_before));

        CHECK(!NtUserForceWindowToDpiForTest(NULL, 96));
        CHECK(!NtUserForceWindowToDpiForTest(parent, 10));
        CHECK(NtUserForceWindowToDpiForTest(parent, 96));
        CHECK(slot_NtUserForceWindowToDpiForTest(parent, 96));
        CHECK(GetDpiForWindow(parent) == 96);

        CHECK(NtUserSetDpiForWindow(NULL, 192) == NT_STATUS_INVALID_HANDLE);
        CHECK(NtUserSetDpiForWindow(parent, 12) == NT_STATUS_INVALID_PARAMETER);
        g_dpi_changed_count = 0;
        CHECK(NtUserSetDpiForWindow(parent, 192) == NT_STATUS_SUCCESS);
        CHECK(GetDpiForWindow(parent) == 192);
        CHECK(g_dpi_changed_count >= 1);

        RECT rc_fixed_after, rc_scale_after;
        CHECK(GetWindowRect(child_fixed, &rc_fixed_after));
        CHECK(GetWindowRect(child_scale, &rc_scale_after));
        CHECK((rc_fixed_after.right - rc_fixed_after.left) == (rc_fixed_before.right - rc_fixed_before.left));
        CHECK((rc_scale_after.right - rc_scale_after.left) == (rc_scale_before.right - rc_scale_before.left) * 2);

        CHECK(!NtUserDeferWindowDpiChanges(NULL));
        CHECK(!NtUserRestoreWindowDpiChanges(NULL));
        CHECK(slot_NtUserDeferWindowDpiChanges(parent));
        CHECK(slot_NtUserSetDpiForWindow(parent, 144) == NT_STATUS_SUCCESS);
        CHECK(GetDpiForWindow(parent) == 192); // deferred
        CHECK(slot_NtUserRestoreWindowDpiChanges(parent));
        CHECK(GetDpiForWindow(parent) == 144); // flushed

        CHECK(!NtUserEnsureDpiDepSysMetCacheForPlateau(0));
        CHECK(!NtUserEnsureDpiDepSysMetCacheForPlateau(100));
        CHECK(NtUserEnsureDpiDepSysMetCacheForPlateau(144));

        // NtUserSetMsgBox -> WM_COPY copies caption to clipboard
        CHECK(!NtUserSetMsgBox(NULL));
        CHECK(SetWindowTextW(parent, L"ZeroNtUserMsgBoxText"));
        CHECK(NtUserSetMsgBox(parent));
        SendMessageW(parent, 0x0301 /* WM_COPY */, 0, 0);
        CHECK(OpenClipboard(parent));
        HANDLE hclip = GetClipboardData(CF_UNICODETEXT);
        CHECK(hclip != NULL);
        LPCWSTR txt = (LPCWSTR)GlobalLock(hclip);
        CHECK(txt && wcscmp(txt, L"ZeroNtUserMsgBoxText") == 0);
        GlobalUnlock(hclip);
        CHECK(CloseClipboard());
    }

    // -----------------------------------------------------------------------
    // 3. Desktop affinity, MinMaximize, SetWindowBand, Foreground
    // -----------------------------------------------------------------------
    {
        DWORD self_tid = GetCurrentThreadId();
        CHECK(NtUserCheckWindowThreadDesktop(parent, self_tid));
        CHECK(!NtUserCheckWindowThreadDesktop(NULL, self_tid));
        CHECK(!NtUserCheckWindowThreadDesktop(parent, 0));
        CHECK(!NtUserCheckWindowThreadDesktop(parent, 0x0BADF00Du));

        CHECK(NtUserMinMaximize(NULL, SW_MINIMIZE, 0) != NT_STATUS_SUCCESS);
        CHECK(NtUserMinMaximize(parent, 99, 0) != NT_STATUS_SUCCESS);
        CHECK(NtUserMinMaximize(parent, SW_MINIMIZE, 0) == NT_STATUS_SUCCESS);
        CHECK(IsIconic(parent));
        CHECK(NtUserMinMaximize(parent, SW_MAXIMIZE, 0) == NT_STATUS_SUCCESS);
        CHECK(IsZoomed(parent));
        CHECK(NtUserMinMaximize(parent, SW_RESTORE, 0) == NT_STATUS_SUCCESS);
        CHECK(!IsZoomed(parent) && !IsIconic(parent));

        CHECK(!NtUserSetWindowBand(NULL, NULL, 1));
        CHECK(!NtUserSetWindowBand(child_scale, NULL, 1));
        CHECK(!NtUserSetWindowBand(parent, NULL, 0));
        CHECK(!NtUserSetWindowBand(parent, NULL, 2) && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(NtUserSetWindowBand(parent, sibling, 1 /* ZBID_DESKTOP */));
        DWORD band = 0;
        CHECK(NtUserGetWindowBand(parent, &band) && band == 1);

        CHECK(!NtUserSetForegroundWindowForApplication(NULL));
        CHECK(NtUserSetForegroundWindowForApplication(parent));
        CHECK(slot_NtUserSetForegroundWindowForApplication(parent));
        CHECK(GetForegroundWindow() == parent);
        CHECK(LockSetForegroundWindow(1 /* LSFW_LOCK */));
        CHECK(NtUserAllowForegroundActivation());
        CHECK(!LockSetForegroundWindow(2 /* LSFW_UNLOCK */)); // already unlocked
    }

    // -----------------------------------------------------------------------
    // 4. OEM bitmap size & BitBltSysBmp (5-arg Win10/11 ABI)
    // -----------------------------------------------------------------------
    {
        BYTE raw_sz[16];
        memset(raw_sz, 0, sizeof(raw_sz));
        CHECK(!NtUserGetOemBitmapSize(93, (SIZE *)(raw_sz + 1)) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserGetOemBitmapSize(0, NULL));
        CHECK(NtUserGetOemBitmapSize(0, (SIZE *)(raw_sz + 1)));
        SIZE sz;
        memcpy(&sz, raw_sz + 1, sizeof(sz));
        CHECK(sz.cx > 0 && sz.cy > 0);

        CHECK(!NtUserBitBltSysBmp(NULL, 0, 0, 0, SRCCOPY));
        HDC dc = CreateCompatibleDC(NULL);
        HBITMAP bmp = CreateCompatibleBitmap(dc, 64, 64);
        CHECK(dc && bmp);
        HGDIOBJ prev = SelectObject(dc, bmp);
        CHECK(!NtUserBitBltSysBmp(dc, 2, 2, 93, SRCCOPY) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(NtUserBitBltSysBmp(dc, 2, 2, 0, SRCCOPY));
        CHECK(GetPixel(dc, 2, 2) != CLR_INVALID);
        SelectObject(dc, prev);
        DeleteObject(bmp);
        DeleteDC(dc);
    }

    // -----------------------------------------------------------------------
    // 5. IME show status, NLS keyboard IME, thread layout, numpad, pointer, cursor
    // -----------------------------------------------------------------------
    {
        g_ime_open_count = 0;
        g_ime_close_count = 0;
        CHECK(!NtUserBroadcastImeShowStatusChange(NULL, FALSE));
        CHECK(NtUserBroadcastImeShowStatusChange(parent, FALSE));
        CHECK(!NtUserGetIMEShowStatus());
        CHECK(!NtUserCheckImeShowStatusInThread(NULL));
        CHECK(NtUserCheckImeShowStatusInThread(sibling));
        CHECK(NtUserBroadcastImeShowStatusChange(parent, TRUE));
        CHECK(NtUserGetIMEShowStatus());
        CHECK(g_ime_close_count >= 2 && g_ime_open_count >= 1);

        HANDLE himc = ImmGetContext(parent);
        CHECK(himc != NULL);
        CHECK(NtUserNlsKbdSendIMENotification(1, 0x0003));
        CHECK(ImmGetOpenStatus(himc));
        DWORD conv = 0, sent = 0;
        CHECK(ImmGetConversionStatus(himc, &conv, &sent) && conv == 0x0003);
        CHECK(NtUserNlsKbdSendIMENotification(0, 0));
        ImmReleaseContext(parent, himc);

        HKL cur_hkl = GetKeyboardLayout(0);
        CHECK(cur_hkl != NULL);
        CHECK(NtUserSetThreadLayoutHandles(cur_hkl, cur_hkl));
        CHECK(!NtUserSetThreadLayoutHandles((HKL)(ULONG_PTR)0x0BADF00Du, cur_hkl));

        BYTE ks[256];
        memset(ks, 0, sizeof(ks));
        WCHAR ubuf[4] = {0};
        ULONG_PTR prev_np = NtUserForceEnableNumpadTranslation(FALSE);
        CHECK(ToUnicode(VK_HOME, 0x47, ks, ubuf, 4, 0) == 0);
        CHECK(slot_NtUserForceEnableNumpadTranslation(TRUE) == 0);
        CHECK(ToUnicode(VK_HOME, 0x47, ks, ubuf, 4, 0) == 1 && ubuf[0] == L'7');
        NtUserForceEnableNumpadTranslation((BOOL)prev_np);

        CHECK(NtUserAutoPromoteMouseInPointer(1));
        CHECK(IsMouseInPointerEnabled());
        CHECK(NtUserPromoteMouseInPointer(0));
        CHECK(NtUserAutoPromoteMouseInPointer(0));

        CHECK(NtUserShowSystemCursor(1));
        CHECK(NtUserShowSystemCursor(0));
        CHECK(NtUserHideCursorNoCapture() == 1);
        CURSORINFO ci;
        memset(&ci, 0, sizeof(ci));
        ci.cbSize = sizeof(ci);
        CHECK(GetCursorInfo(&ci) && ci.flags == 0);
        CHECK(NtUserShowSystemCursor(1));
        CHECK(NtUserShowSystemCursor(0));

        RECT clip_in = { 12, 18, 112, 118 };
        RECT clip_out;
        memset(&clip_out, 0, sizeof(clip_out));
        CHECK(NtUserLockCursor(&clip_in));
        CHECK(GetClipCursor(&clip_out)
              && clip_out.left == 12 && clip_out.top == 18
              && clip_out.right == 112 && clip_out.bottom == 118);
        CHECK(NtUserLockCursor(NULL));

        HCURSOR arrow = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
        HCURSOR ibeam = LoadCursorW(NULL, MAKEINTRESOURCEW(32513));
        CHECK(arrow && ibeam);
        CHECK(NtUserLinkDpiCursor(arrow, ibeam, 144));
        CHECK(!NtUserLinkDpiCursor(NULL, ibeam, 144));
        CHECK(!NtUserLinkDpiCursor(arrow, ibeam, 0));
    }

    // -----------------------------------------------------------------------
    // 6. Clipboard token, menu scaling/drag, queue/pump/state, validation, DDE,
    //    theme broadcast, BSDR, auto-rotation, monitor paint, thread info
    // -----------------------------------------------------------------------
    {
        HANDLE tok = NULL;
        CHECK(!NtUserGetClipboardAccessToken(NULL, TOKEN_QUERY));
        CHECK(!NtUserGetClipboardAccessToken(&tok, 0));
        // Clipboard currently has text placed by WM_COPY above
        CHECK(NtUserGetClipboardAccessToken(&tok, TOKEN_QUERY) && tok != NULL);
        DWORD tok_type = 0, ret_len = 0;
        CHECK(GetTokenInformation(tok, TokenType, &tok_type, sizeof(tok_type), &ret_len));
        CHECK(CloseHandle(tok));

        // Per-monitor menu scaling & MNDragLeave
        HMENU mbar = CreateMenu();
        CHECK(mbar && AppendMenuW(mbar, MF_STRING, 101, L"File"));
        CHECK(SetMenu(parent, mbar));
        CHECK(NtUserForceWindowToDpiForTest(parent, 192));
        RECT mrc_before, mrc_after;
        DWORD h_before = CalcMenuBar(parent, 0, 200, 0, &mrc_before);
        CHECK(NtUserEnablePerMonitorMenuScaling());
        DWORD h_after = CalcMenuBar(parent, 0, 200, 0, &mrc_after);
        CHECK(h_before > 0 && h_after >= h_before);
        CHECK(SetMenu(parent, NULL));
        CHECK(DestroyMenu(mbar));
        CHECK(!NtUserMNDragLeave()); // no active popup drag session

        // Queue attachment via worker thread
        CHECK(!NtUserIsQueueAttached());
        WorkerArgs wa;
        wa.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        wa.stop_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
        wa.tid = 0;
        wa.peek = PeekMessageW;
        HANDLE th = CreateThread(NULL, 0, queue_worker, &wa, 0, NULL);
        CHECK(wa.ready_ev && wa.stop_ev && th);
        CHECK(WaitForSingleObject(wa.ready_ev, 5000) == WAIT_OBJECT_0 && wa.tid != 0);
        CHECK(AttachThreadInput(GetCurrentThreadId(), wa.tid, TRUE));
        CHECK(NtUserIsQueueAttached());
        CHECK(AttachThreadInput(GetCurrentThreadId(), wa.tid, FALSE));
        CHECK(!NtUserIsQueueAttached());
        SetEvent(wa.stop_ev);
        WaitForSingleObject(th, 5000);
        CloseHandle(th);
        CloseHandle(wa.ready_ev);
        CloseHandle(wa.stop_ev);

        // Message pump hooks & thread state
        CHECK(!NtUserDoUninitMessagePumpHook());
        CHECK(NtUserDoInitMessagePumpHook());
        CHECK(NtUserDoUninitMessagePumpHook());
        CHECK(!NtUserDoUninitMessagePumpHook());

        CHECK(NtUserSetThreadState(0x0010, 0x0010) == 0);
        CHECK(NtUserSetThreadState(0, 0x0010) == 0x0010);
        CHECK(NtUserSetThreadState(0xFFFF, 0xFFFF) == 0);

        // ValidateHandleSecure & ValidateTimerCallback
        CHECK(!NtUserValidateHandleSecure(NULL));
        CHECK(!NtUserValidateHandleSecure((HANDLE)(ULONG_PTR)0x12345678u));
        CHECK(NtUserValidateHandleSecure(parent));
        HMENU pop = CreatePopupMenu();
        CHECK(pop && NtUserValidateHandleSecure(pop));
        CHECK(DestroyMenu(pop));
        CHECK(!NtUserValidateHandleSecure(pop));

        CHECK(!NtUserValidateTimerCallback((LPARAM)dummy_timer_proc));
        CHECK(SetTimer(parent, 88, 1000, dummy_timer_proc) != 0);
        CHECK(NtUserValidateTimerCallback((LPARAM)dummy_timer_proc));
        CHECK(KillTimer(parent, 88));
        CHECK(!NtUserValidateTimerCallback((LPARAM)dummy_timer_proc));

        // SendEventMessage & BroadcastThemeChangeEvent
        g_event_seen = 0;
        CHECK(!NtUserSendEventMessage(NULL, 0x0455, 1, 2));
        CHECK(slot_NtUserSendEventMessage(parent, 0x0455, 0xAA, 0xBB));
        CHECK(g_event_seen == 1 && g_event_wp == 0xAA && g_event_lp == 0xBB);

        CHECK(slot_NtUserBroadcastThemeChangeEvent(0x11, 0x22));
        MSG tm;
        int saw_theme = 0;
        while (PeekMessageW(&tm, parent, 0x031A, 0x031A, PM_REMOVE)) {
            if (tm.wParam == 0x11 && tm.lParam == 0x22) saw_theme = 1;
        }
        CHECK(saw_theme);

        // DdeInitialize & CsDdeUninitialize
        HANDLE dde_inst = NULL;
        HWND dde_hwnd = NULL;
        ULONG mon_flags = 0xDEADu;
        CHECK(NtUserDdeInitialize(NULL, &dde_hwnd, &mon_flags, 0, 0) != 0);
        CHECK(NtUserDdeInitialize(&dde_inst, &dde_hwnd, &mon_flags, 0, 0x42) == 0);
        CHECK(dde_inst != NULL && dde_hwnd != NULL && IsWindow(dde_hwnd));
        CHECK(mon_flags == 0);
        ULONG change = 0xdeadbeef;
        CHECK(NtUserUpdateInstance(dde_hwnd, &change, 0x01000000) == 0x4006);
        CHECK(change == 0xdeadbeef);
        CHECK(!NtUserUpdateInstance(dde_inst, &change, 0xffffffff) && change == 0xff180000);
        CHECK(NtUserUpdateInstance(dde_inst, &change, 0x01000000) == 0);
        CHECK(change == 0x01000000);
        HANDLE second = NULL;
        HWND other = NULL;
        CHECK(!NtUserDdeInitialize(&second, &other, &mon_flags, 0x11000000, 0));
        CHECK(mon_flags == 0x11000000);
        CHECK(NtUserUpdateInstance(second, NULL, 0) == 0x4006);
        CHECK(!NtUserUpdateInstance(dde_inst, &change, 0));
        CHECK(change == 0x11000000);
        CHECK(!NtUserUpdateInstance(second, &change, 0x08000000));
        CHECK(change == 0x08000000);
        CHECK(NtUserCsDdeUninitialize(second));
        CHECK(NtUserUpdateInstance(second, &change, 0) == 0x4006);
        CHECK(!NtUserUpdateInstance(dde_inst, &change, 0) && !change);
        CHECK(NtUserCsDdeUninitialize(dde_inst));
        CHECK(!IsWindow(dde_hwnd));
        CHECK(!NtUserCsDdeUninitialize(dde_inst));

        // RegisterBSDRWindow & QueryBSDRWindow
        CHECK(!NtUserRegisterBSDRWindow((HWND)(ULONG_PTR)0xDEADu, 0));
        CHECK(NtUserRegisterBSDRWindow(parent, 0x55));
        CHECK(NtUserQueryBSDRWindow() == parent);

        // SetAutoRotation
        CHECK(NtUserSetAutoRotation(0));
        DWORD ar = 0;
        CHECK(GetAutoRotationState(&ar) && (ar & 0x01u) != 0);
        CHECK(slot_NtUserSetAutoRotation(1));
        CHECK(GetAutoRotationState(&ar) && (ar & 0x01u) == 0);

        // PaintMonitor
        POINT zero_pt = { 0, 0 };
        HMONITOR hmon = MonitorFromPoint(zero_pt, 1 /* MONITOR_DEFAULTTOPRIMARY */);
        CHECK(hmon != NULL);
        HDC mdc = CreateCompatibleDC(NULL);
        HBITMAP mbmp = CreateCompatibleBitmap(mdc, 32, 32);
        HGDIOBJ mprev = SelectObject(mdc, mbmp);
        RECT prc = { 0, 0, 16, 16 };
        CHECK(!NtUserPaintMonitor(NULL, mdc, &prc));
        CHECK(!NtUserPaintMonitor(hmon, NULL, &prc));
        CHECK(NtUserPaintMonitor(hmon, mdc, &prc));
        SelectObject(mdc, mprev);
        DeleteObject(mbmp);
        DeleteDC(mdc);

        // QueryInformationThread & SetInformationThread
        HANDLE cur_th = (HANDLE)(LONG_PTR)-2;
        ULONGLONG set_flg = 0x00020000ULL;
        CHECK(NtUserSetInformationThread(cur_th, 1, &set_flg, sizeof(set_flg)) == NT_STATUS_SUCCESS);
        ULONG q_flg = 0;
        CHECK(NtUserQueryInformationThread(cur_th, 1, &q_flg, sizeof(q_flg)) == NT_STATUS_SUCCESS);
        CHECK(q_flg == 0x00020000UL);
        ULONGLONG clr_flg = 0;
        CHECK(NtUserSetInformationThread(cur_th, 1, &clr_flg, sizeof(clr_flg)) == NT_STATUS_SUCCESS);

        WCHAR task_name[64];
        memset(task_name, 0, sizeof(task_name));
        CHECK(NtUserQueryInformationThread(cur_th, 2, task_name, sizeof(task_name)) == NT_STATUS_SUCCESS);
        CHECK(task_name[0] != 0);

        ULONG hung = 5000;
        CHECK(NtUserQueryInformationThread(cur_th, 4, &hung, sizeof(hung)) == NT_STATUS_SUCCESS);

        ULONG docked = 1;
        CHECK(NtUserSetInformationThread(cur_th, 16, &docked, sizeof(docked)) == NT_STATUS_SUCCESS);
        CHECK(GetSystemMetrics(0x2004) == 1);
        ULONG undocked = 0;
        CHECK(NtUserSetInformationThread(cur_th, 16, &undocked, sizeof(undocked)) == NT_STATUS_SUCCESS);
        CHECK(GetSystemMetrics(0x2004) == 0);

        // Negative thread info checks
        CHECK(NtUserQueryInformationThread(NULL, 1, &q_flg, sizeof(q_flg)) == NT_STATUS_INVALID_HANDLE);
        CHECK(NtUserQueryInformationThread(cur_th, 1, &q_flg, 2) == NT_STATUS_INFO_LENGTH_MISMATCH);
        CHECK(NtUserQueryInformationThread(cur_th, 99, &q_flg, sizeof(q_flg)) == NT_STATUS_INVALID_INFO_CLASS);
        CHECK(NtUserSetInformationThread(cur_th, 1, &set_flg, 4) == NT_STATUS_INFO_LENGTH_MISMATCH);
        CHECK(NtUserSetInformationThread(cur_th, 99, &docked, sizeof(docked)) == NT_STATUS_INVALID_INFO_CLASS);
    }

    CHECK(DestroyWindow(sibling));
    CHECK(DestroyWindow(parent));
    CHECK(NtUserQueryBSDRWindow() == NULL);
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_ntuser");
    return 0;
}
