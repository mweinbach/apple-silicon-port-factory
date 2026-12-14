#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_VIOLATION  ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_CID       ((NTSTATUS)0xC000000BL)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

#define WFWIN40COMPAT_W 0x0502u
#define WFNOANIMATE_W   0x0710u
#define WEFWINDOWEDGE_W 0x0901u
#define WEFCLIENTEDGE_W 0x0902u
#define WEFSTATICEDGE_W 0x0A02u
#define WFSYSMENU_W     0x0E08u
#define WFHSCROLL_W     0x0E10u
#define WFVSCROLL_W     0x0E20u
#define WFCLIPCHILDREN_W 0x0F02u

#define SFI_INITTHREADCOREMESSAGINGIOCP_W  90u
#define SFI_SCHEDULEDISPATCHNOTIFICATION_W 91u
#define SFI_SETPROGMANWINDOW_W             92u
#define SFI_SETTASKMANWINDOW_W             93u

#define SFI_DRAWMENUBAR_W                  106u
#define SFI_CHECKIMESHOWSTATUSINTHREAD_W   107u
#define SFI_GETSYSMENUOFFSET_W             108u
#define SFI_REDRAWFRAME_W                  109u
#define SFI_REDRAWFRAMEANDHOOK_W           110u
#define SFI_SETDIALOGSYSTEMMENU_W          111u
#define SFI_SETSYSMENU_W                   113u
#define SFI_UPDATECLIENTRECT_W             114u
#define SFI_UPDATEWINDOW_W                 115u

#define SFI_BROADCASTIMESHOWSTATUSCHANGE_W 118u
#define SFI_SETMODERNAPPWINDOW_W           119u
#define SFI_REDRAWTITLE_W                  120u
#define SFI_SHOWOWNEDPOPUPS_W              121u
#define SFI_UPDATEWINDOWS_W                123u
#define SFI_VALIDATERGN_W                  124u
#define SFI_ENABLEWINDOW_W                 125u

#define WM_IME_NOTIFY_MSG    0x0282u

typedef BOOL      (WINAPI *WinStateFn)(HWND, ULONG);
typedef HWND      (WINAPI *GetModernFn)(HWND);
typedef BOOL      (WINAPI *HwndPairFn)(HWND, HWND);
typedef NTSTATUS  (WINAPI *CheckIntegrityFn)(ULONG, ULONG, BOOLEAN *);
typedef ULONG_PTR (WINAPI *CallHwndFn)(HWND, ULONG);
typedef ULONG_PTR (WINAPI *CallHwndParamFn)(HWND, ULONG_PTR, ULONG);
typedef HWND      (WINAPI *HwndQueryFn)(HWND);
typedef BOOL      (WINAPI *VoidBoolFn)(void);

typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef LONG     (WINAPI *GetWinLongWFn)(HWND, int);
typedef BOOL     (WINAPI *IsWinEnabledFn)(HWND);
typedef HWND     (WINAPI *GetShellSlotFn)(void);

static DefWinProcWFn g_def_proc = NULL;
static volatile int g_ime_notifies = 0;

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_IME_NOTIFY_MSG) {
        g_ime_notifies++;
        return 0;
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserSetWindowState, WinStateFn);
    BIND(w32u, NtUserClearWindowState, WinStateFn);
    BIND(w32u, NtUserGetModernAppWindow, GetModernFn);
    BIND(w32u, NtUserSetModernAppWindow, HwndPairFn);
    BIND(w32u, NtUserRegisterSiblingFrostWindow, HwndPairFn);
    BIND(w32u, NtUserCheckAccessForIntegrityLevel, CheckIntegrityFn);
    typedef NTSTATUS (WINAPI *InteractiveFn)(const void *);
    typedef BOOL (WINAPI *StationInfoFn)(void *);
    typedef BOOL (WINAPI *ValidateFn)(HWND, LONG);
    typedef BOOL (WINAPI *TokenInfoFn)(HANDLE, DWORD, void *, DWORD, DWORD *);
    BIND(w32u, NtUserTestForInteractiveUser, InteractiveFn);
    BIND(w32u, NtUserGetWinStationInfo, StationInfoFn);
    BIND(w32u, NtUserDwmValidateWindow, ValidateFn);
    BIND(w32u, NtUserCallHwndOpt, CallHwndFn);
    BIND(w32u, NtUserCallHwndSafe, CallHwndFn);
    BIND(w32u, NtUserCallHwndLock, CallHwndFn);
    BIND(w32u, NtUserCallHwndLockSafe, CallHwndFn);
    BIND(w32u, NtUserCallHwndParamLock, CallHwndParamFn);
    BIND(w32u, NtUserCallHwndParamLockSafe, CallHwndParamFn);

    // Existing companion win32u / user32 / advapi32 helpers.
    BIND(w32u, NtUserHungWindowFromGhostWindow, HwndQueryFn);
    BIND(w32u, NtUserGhostWindowFromHungWindow, HwndQueryFn);
    BIND(w32u, NtUserDisableProcessWindowsGhosting, VoidBoolFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetWindowLongW, GetWinLongWFn);
    BIND(u32, IsWindowEnabled, IsWinEnabledFn);
    BIND(u32, GetProgmanWindow, GetShellSlotFn);
    BIND(u32, GetTaskmanWindow, GetShellSlotFn);
    g_def_proc = DefWindowProcW;


    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroWndMoreCls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND w1 = CreateWindowExW(
        0, wc.lpszClassName, L"Wnd1", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        10, 10, 180, 120, NULL, NULL, hinst, NULL
    );
    HWND w2 = CreateWindowExW(
        0, wc.lpszClassName, L"Wnd2", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        210, 10, 180, 120, NULL, NULL, hinst, NULL
    );
    CHECK(w1 != NULL && w2 != NULL);

    // 1. NtUserSetWindowState / NtUserClearWindowState
    SetLastError(0);
    CHECK(!NtUserSetWindowState(NULL, WFVSCROLL_W));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserClearWindowState((HWND)(ULONG_PTR)0xDEADu, WFVSCROLL_W));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserSetWindowState(w1, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!NtUserClearWindowState(w1, 0x0001u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!NtUserSetWindowState(w1, 0x10E20u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!NtUserSetWindowState(w1, WFWIN40COMPAT_W));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    SetLastError(0);
    CHECK(!NtUserClearWindowState(w1, WFNOANIMATE_W));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    CHECK(NtUserSetWindowState(w1, WEFCLIENTEDGE_W));
    CHECK(NtUserSetWindowState(w1, WEFSTATICEDGE_W));
    CHECK(NtUserSetWindowState(w1, WEFWINDOWEDGE_W));
    DWORD ex = (DWORD)GetWindowLongW(w1, GWL_EXSTYLE);
    CHECK((ex & WS_EX_CLIENTEDGE) != 0);
    CHECK((ex & WS_EX_STATICEDGE) != 0);
    CHECK((ex & WS_EX_WINDOWEDGE) != 0);

    CHECK(NtUserClearWindowState(w1, WEFCLIENTEDGE_W));
    CHECK(NtUserClearWindowState(w1, WEFSTATICEDGE_W));
    DWORD ex2 = (DWORD)GetWindowLongW(w1, GWL_EXSTYLE);
    CHECK((ex2 & WS_EX_CLIENTEDGE) == 0);
    CHECK((ex2 & WS_EX_STATICEDGE) == 0);
    CHECK((ex2 & WS_EX_WINDOWEDGE) != 0);

    CHECK(NtUserSetWindowState(w1, WFVSCROLL_W));
    CHECK(NtUserSetWindowState(w1, WFHSCROLL_W));
    CHECK(NtUserSetWindowState(w1, WFCLIPCHILDREN_W));
    DWORD st = (DWORD)GetWindowLongW(w1, GWL_STYLE);
    CHECK((st & WS_VSCROLL) != 0);
    CHECK((st & WS_HSCROLL) != 0);
    CHECK((st & WS_CLIPCHILDREN) != 0);

    CHECK(NtUserClearWindowState(w1, WFVSCROLL_W));
    CHECK(NtUserClearWindowState(w1, WFSYSMENU_W));
    DWORD st2 = (DWORD)GetWindowLongW(w1, GWL_STYLE);
    CHECK((st2 & WS_VSCROLL) == 0);
    CHECK((st2 & WS_SYSMENU) == 0);
    CHECK((st2 & WS_HSCROLL) != 0);
    CHECK(NtUserSetWindowState(w1, WFSYSMENU_W));

    // 2. NtUserGetModernAppWindow / NtUserSetModernAppWindow
    SetLastError(0);
    CHECK(NtUserGetModernAppWindow(NULL) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserSetModernAppWindow(NULL, w2));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserSetModernAppWindow(w1, (HWND)(ULONG_PTR)0xDEADu));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserSetModernAppWindow(w1, w1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(NtUserGetModernAppWindow(w1) == NULL);
    CHECK(NtUserSetModernAppWindow(w1, w2));
    GetModernFn get_app = (GetModernFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2569));
    HwndPairFn set_app = (HwndPairFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2568));
    CHECK(get_app && set_app && get_app(w1) == w2);
    CHECK(!GetProcAddress(u32, "GetModernAppWindow") && !GetProcAddress(u32, "SetModernAppWindow"));
    CHECK(set_app(w1, NULL));
    CHECK(NtUserGetModernAppWindow(w1) == NULL);

    // 3. NtUserCheckAccessForIntegrityLevel
    DWORD pid = GetCurrentProcessId();
    CHECK(NtUserDwmValidateWindow(w1, pid) && !NtUserDwmValidateWindow(w1, pid + 1));
    CHECK(!NtUserDwmValidateWindow(NULL, pid));
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(adv && is_port_builtin(adv));
    BIND(adv, GetTokenInformation, TokenInfoFn);
    BYTE stats[57];
    DWORD used;
    CHECK(GetTokenInformation((HANDLE)(LONG_PTR)-4, 10, stats + 1, 56, &used) && used == 56);
    CHECK(NtUserTestForInteractiveUser(stats + 9) == NT_STATUS_SUCCESS);
    stats[9] ^= 1;
    CHECK(NtUserTestForInteractiveUser(stats + 9) < 0);
    CHECK(NtUserTestForInteractiveUser(NULL) == NT_STATUS_ACCESS_VIOLATION);
    BYTE info[42];
    memset(info, 0xcc, sizeof(info));
    CHECK(!NtUserGetWinStationInfo(NULL) && NtUserGetWinStationInfo(info + 1));
    CHECK(!memcmp(info + 1, L"Console", 16) && info[0] == 0xcc && info[41] == 0xcc);
    for (unsigned i = 17; i < 41; i++) CHECK(!info[i]);
    BOOLEAN granted = 0xAAu;
    CHECK(NtUserCheckAccessForIntegrityLevel(pid, pid, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtUserCheckAccessForIntegrityLevel(pid, pid, (BOOLEAN *)(ULONG_PTR)0x10u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(NtUserCheckAccessForIntegrityLevel(0, pid, &granted) == NT_STATUS_INVALID_CID);
    CHECK(NtUserCheckAccessForIntegrityLevel(pid, pid + 1u, &granted) == NT_STATUS_INVALID_CID);
    CHECK(granted == 0xAAu);
    CHECK(NtUserCheckAccessForIntegrityLevel(pid, pid, &granted) == NT_STATUS_SUCCESS);
    CHECK(granted == 1u);

    // 5. Win10 NtUserCallHwnd* dispatchers (6 syscalls)
    CHECK(NtUserCallHwndOpt(NULL, SFI_SETPROGMANWINDOW_W) == 0);
    CHECK(NtUserCallHwndOpt(w1, SFI_SETPROGMANWINDOW_W) == (ULONG_PTR)w1);
    CHECK(GetProgmanWindow() == w1);
    CHECK(NtUserCallHwndOpt(NULL, SFI_SETPROGMANWINDOW_W) == 0);
    CHECK(GetProgmanWindow() == NULL);

    CHECK(NtUserCallHwndOpt(NULL, SFI_SETTASKMANWINDOW_W) == 0);
    CHECK(NtUserCallHwndOpt(w2, SFI_SETTASKMANWINDOW_W) == (ULONG_PTR)w2);
    CHECK(GetTaskmanWindow() == w2);
    CHECK(NtUserCallHwndOpt(NULL, SFI_SETTASKMANWINDOW_W) == 0);
    CHECK(GetTaskmanWindow() == NULL);

    SetLastError(0);
    CHECK(NtUserCallHwndOpt(w1, 999u) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(NtUserCallHwndSafe(NULL, SFI_SCHEDULEDISPATCHNOTIFICATION_W) == 0);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(NtUserCallHwndSafe(w1, SFI_SCHEDULEDISPATCHNOTIFICATION_W) == 2u);
    SetLastError(0);
    HANDLE queue_port = (HANDLE)NtUserCallHwndSafe(w1, SFI_INITTHREADCOREMESSAGINGIOCP_W);
    CHECK(queue_port && CloseHandle(queue_port));
    SetLastError(0);
    CHECK(NtUserCallHwndSafe(w1, SFI_SETPROGMANWINDOW_W) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(NtUserCallHwndLock(NULL, SFI_REDRAWFRAME_W) == 0);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(NtUserCallHwndLock(w1, SFI_REDRAWFRAME_W) == 1u);
    CHECK(NtUserCallHwndLock(w1, SFI_REDRAWFRAMEANDHOOK_W) == 1u);
    CHECK(NtUserCallHwndLock(w1, SFI_SETSYSMENU_W) == 1u);
    CHECK(NtUserCallHwndLock(w1, SFI_SETDIALOGSYSTEMMENU_W) == 1u);
    CHECK(NtUserCallHwndLock(w1, SFI_UPDATECLIENTRECT_W) == 1u);
    CHECK(NtUserCallHwndLock(w1, SFI_UPDATEWINDOW_W) == 1u);
    CHECK(NtUserCallHwndLock(w1, SFI_DRAWMENUBAR_W) == 1u);
    SetLastError(0);
    CHECK(NtUserCallHwndLock(w1, SFI_GETSYSMENUOFFSET_W) == 0);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    SetLastError(0);
    CHECK(NtUserCallHwndLock(w1, 999u) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(NtUserCallHwndLockSafe(NULL, SFI_CHECKIMESHOWSTATUSINTHREAD_W) == 0);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(NtUserCallHwndLockSafe(w1, SFI_CHECKIMESHOWSTATUSINTHREAD_W) == 1u);
    SetLastError(0);
    CHECK(NtUserCallHwndLockSafe(w1, SFI_REDRAWFRAME_W) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(NtUserCallHwndParamLock(NULL, 0, SFI_ENABLEWINDOW_W) == 0);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(NtUserCallHwndParamLock(w1, (ULONG_PTR)w2, SFI_SETMODERNAPPWINDOW_W) == 1u);
    CHECK(NtUserGetModernAppWindow(w1) == w2);

    int prev_ime = g_ime_notifies;
    CHECK(NtUserCallHwndParamLock(w1, 1u, SFI_BROADCASTIMESHOWSTATUSCHANGE_W) == 1u);
    CHECK(g_ime_notifies > prev_ime);
    CHECK(NtUserCallHwndParamLock(w1, 0, SFI_REDRAWTITLE_W) == 1u);
    CHECK(NtUserCallHwndParamLock(w1, 1u, SFI_SHOWOWNEDPOPUPS_W) == 1u);
    CHECK(NtUserCallHwndParamLock(w1, 0, SFI_VALIDATERGN_W) == 1u);
    CHECK(NtUserCallHwndParamLock(w1, 0, SFI_UPDATEWINDOWS_W) == 1u);
    SetLastError(0);
    CHECK(NtUserCallHwndParamLock(w1, 0, 999u) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(IsWindowEnabled(w1));
    CHECK(NtUserCallHwndParamLockSafe(w1, 0, SFI_ENABLEWINDOW_W) == 0);
    CHECK(!IsWindowEnabled(w1));
    CHECK(NtUserCallHwndParamLockSafe(w1, 1u, SFI_ENABLEWINDOW_W) == 1u);
    CHECK(IsWindowEnabled(w1));
    SetLastError(0);
    CHECK(NtUserCallHwndParamLockSafe(NULL, 1u, SFI_ENABLEWINDOW_W) == 0);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(NtUserCallHwndParamLockSafe(w1, 0, SFI_REDRAWTITLE_W) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 6. NtUserRegisterSiblingFrostWindow (paired with ghost/hung table & policy)
    SetLastError(0);
    CHECK(!NtUserRegisterSiblingFrostWindow(NULL, w2));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserRegisterSiblingFrostWindow(w1, w1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(NtUserRegisterSiblingFrostWindow(w1, w2));
    CHECK(NtUserHungWindowFromGhostWindow(w1) == w2);
    CHECK(NtUserGhostWindowFromHungWindow(w2) == w1);

    // Destroying w2 prunes both ModernAppWindow and sibling frost/ghost entries.
    CHECK(DestroyWindow(w2));
    CHECK(NtUserGetModernAppWindow(w1) == NULL);
    CHECK(NtUserHungWindowFromGhostWindow(w1) == NULL);

    HWND w3 = CreateWindowExW(
        0, wc.lpszClassName, L"Wnd3", WS_OVERLAPPEDWINDOW,
        30, 30, 120, 90, NULL, NULL, hinst, NULL
    );
    CHECK(w3 != NULL);
    CHECK(NtUserDisableProcessWindowsGhosting());
    SetLastError(0);
    CHECK(!NtUserRegisterSiblingFrostWindow(w1, w3));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(DestroyWindow(w3));
    CHECK(DestroyWindow(w1));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_wndmore");
    return 0;
}
