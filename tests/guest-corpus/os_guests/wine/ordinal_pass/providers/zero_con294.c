// Verified Win64 dynamic guest test for win32u!NtUserConsoleControl
// (misc/win32u/con294.rs) and its real guest-only console consumers backed by
// the bitmap282 "ConsoleWindowClass" console window.
//
// Retail Win64 evidence:
// - Windows 10 10.0.19041.329, Windows 11 10.0.22000.194 & 10.0.26100.863
//   win32kfull.sys + win32kfull.pdb:
//   - NtUserConsoleControl (19041 0x62d50, 22000 0xabca0, 26100 0x12f190)
//   - xxxConsoleControl (19041 0x62e68, 22000 0xabdb8, 26100 0x12f2c0)
//   - xxxUserNotifyConsoleApplication (19041 0x631b8, 26100 0xf3718)
//   - xxxSetConsoleCaretInfo (19041 0x63874, 26100 0x23ddd4)
//   - _GetGUIThreadInfo (26100 0x1d28f8, W32PF_CONSOLEHOST check at 0x1d29e8)
//   - NtUserQueryWindow (26100 0x188f10: class 0 -> pWnd+0x14c, class 1 -> real PID,
//     class 2 -> pWnd+0x148)
//   - xxxScanSysQueue (26100 0x28d5a7..0x28d5d2: VK_SNAPSHOT vs pti+0x39c)
// - Retail user32.dll!GetWindowThreadProcessId (0x3b65c..0x3b665): reads
//   pWnd+0x14c (*lpdwProcessId) and pWnd+0x148 (returned TID).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#ifndef STATUS_SUCCESS
#define STATUS_SUCCESS ((LONG)0x00000000L)
#endif
#ifndef STATUS_UNSUCCESSFUL
#define STATUS_UNSUCCESSFUL ((LONG)0xC0000001L)
#endif
#ifndef STATUS_INVALID_HANDLE
#define STATUS_INVALID_HANDLE ((LONG)0xC0000008L)
#endif
#ifndef STATUS_INVALID_PARAMETER
#define STATUS_INVALID_PARAMETER ((LONG)0xC000000DL)
#endif
#ifndef STATUS_ACCESS_DENIED
#define STATUS_ACCESS_DENIED ((LONG)0xC0000022L)
#endif
#ifndef STATUS_OBJECT_TYPE_MISMATCH
#define STATUS_OBJECT_TYPE_MISMATCH ((LONG)0xC0000024L)
#endif
#ifndef STATUS_NOT_SUPPORTED
#define STATUS_NOT_SUPPORTED ((LONG)0xC00000BBL)
#endif

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

#ifndef WM_KEYDOWN
#define WM_KEYDOWN 0x0100u
#endif
#ifndef WM_SYSKEYDOWN
#define WM_SYSKEYDOWN 0x0104u
#endif
#ifndef WM_HOTKEY
#define WM_HOTKEY 0x0312u
#endif
#ifndef VK_MENU
#define VK_MENU 0x12u
#endif
#ifndef VK_SNAPSHOT
#define VK_SNAPSHOT 0x2Cu
#endif
#ifndef MOD_ALT
#define MOD_ALT 0x0001u
#endif
#ifndef KEYEVENTF_KEYUP
#define KEYEVENTF_KEYUP 0x0002u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef SW_SHOW
#define SW_SHOW 5
#endif
#ifndef LSFW_LOCK
#define LSFW_LOCK 1u
#endif
#ifndef PROCESS_SET_INFORMATION
#define PROCESS_SET_INFORMATION 0x0200u
#endif
#ifndef PROCESS_QUERY_LIMITED_INFORMATION
#define PROCESS_QUERY_LIMITED_INFORMATION 0x1000u
#endif

#define CON_CMD_NOTIFY_APP      1u
#define CON_CMD_FULLSCREEN      2u
#define CON_CMD_SET_CARET       3u
#define CON_CMD_RESERVE_KEYS    4u
#define CON_CMD_SET_FOREGROUND  5u
#define CON_CMD_SET_WND_OWNER   6u

#define CPI_NEWPROCESSWINDOW_LOCAL 0x00000001u
#define CONSOLE_ALTPRTSC_LOCAL     0x00000010u
#define CONSOLE_PRTSC_LOCAL        0x00000020u

#define EVENT_OBJECT_LOCATIONCHANGE_LOCAL 0x800Bu
#define OBJID_CARET_LOCAL                 ((LONG)-8)
#define CHILDID_SELF_LOCAL                ((LONG)0)
#define WINEVENT_OUTOFCONTEXT_LOCAL       0x0000u

typedef struct {
    DWORD dwProcessId;
    DWORD dwFlags;
} CONSOLE_PROCESS_INFO_LOCAL;

typedef struct {
    HWND hwnd;
    RECT rc;
} CONSOLE_CARET_INFO_LOCAL;

typedef struct {
    HWND  hwnd;
    DWORD dwReserveKeys;
    DWORD _pad;
} CONSOLE_RESERVE_KEYS_LOCAL;

typedef struct {
    HANDLE hProcess;
    BOOL   bForeground;
    DWORD  _pad;
} CONSOLE_SETFOREGROUND_LOCAL;

typedef struct {
    HWND  hwnd;
    DWORD dwProcessId;
    DWORD dwThreadId;
} CONSOLE_SETWINDOWOWNER_LOCAL;

typedef struct {
    DWORD cbSize;
    DWORD flags;
    HWND  hwndActive;
    HWND  hwndFocus;
    HWND  hwndCapture;
    HWND  hwndMenuOwner;
    HWND  hwndMoveSize;
    HWND  hwndCaret;
    RECT  rcCaret;
} GUITHREADINFO_LOCAL;

typedef struct {
    DWORD     type;
    DWORD     _pad0;
    WORD      wVk;
    WORD      wScan;
    DWORD     dwFlags;
    DWORD     time;
    DWORD     _pad1;
    ULONG_PTR extra;
    uint64_t  _tail;
} KBD_INPUT_LOCAL;

_Static_assert(sizeof(CONSOLE_PROCESS_INFO_LOCAL) == 8, "CONSOLE_PROCESS_INFO must be 8 bytes");
_Static_assert(sizeof(CONSOLE_CARET_INFO_LOCAL) == 24, "CONSOLE_CARET_INFO must be 24 bytes");
_Static_assert(offsetof(CONSOLE_CARET_INFO_LOCAL, rc) == 8, "CONSOLE_CARET_INFO.rc at +8");
_Static_assert(sizeof(CONSOLE_RESERVE_KEYS_LOCAL) == 16, "CONSOLE_RESERVE_KEYS must be 16 bytes");
_Static_assert(sizeof(CONSOLE_SETFOREGROUND_LOCAL) == 16, "CONSOLE_SETFOREGROUND must be 16 bytes");
_Static_assert(sizeof(CONSOLE_SETWINDOWOWNER_LOCAL) == 16, "CONSOLE_SETWINDOWOWNER must be 16 bytes");
_Static_assert(sizeof(GUITHREADINFO_LOCAL) == 72, "GUITHREADINFO must be 72 bytes");
_Static_assert(sizeof(KBD_INPUT_LOCAL) == 40, "Win64 INPUT must be 40 bytes");

typedef LONG   (WINAPI *PFN_NtUserConsoleControl)(DWORD, PVOID, DWORD);
typedef HANDLE (WINAPI *PFN_NtUserQueryWindow)(HWND, DWORD);

typedef HWND   (WINAPI *PFN_GetConsoleWindow)(void);
typedef BOOL   (WINAPI *PFN_AllocConsole)(void);
typedef BOOL   (WINAPI *PFN_FreeConsole)(void);

typedef VOID   (CALLBACK *PFN_WinEventProc)(HANDLE, DWORD, HWND, LONG, LONG, DWORD, DWORD);
typedef HANDLE (WINAPI *PFN_SetWinEventHook)(DWORD, DWORD, HMODULE, PFN_WinEventProc, DWORD, DWORD, DWORD);
typedef BOOL   (WINAPI *PFN_UnhookWinEvent)(HANDLE);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PFN_IsWindow)(HWND);
typedef int     (WINAPI *PFN_GetClassNameW)(HWND, LPWSTR, int);
typedef DWORD   (WINAPI *PFN_GetWindowThreadProcessId)(HWND, LPDWORD);
typedef BOOL    (WINAPI *PFN_GetGUIThreadInfo)(DWORD, GUITHREADINFO_LOCAL *);
typedef BOOL    (WINAPI *PFN_ShowWindow)(HWND, int);
typedef BOOL    (WINAPI *PFN_SetForegroundWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetForegroundWindow)(void);
typedef BOOL    (WINAPI *PFN_LockSetForegroundWindow)(UINT);
typedef HWND    (WINAPI *PFN_SetFocus)(HWND);
typedef BOOL    (WINAPI *PFN_CreateCaret)(HWND, HBITMAP, int, int);
typedef BOOL    (WINAPI *PFN_SetCaretPos)(int, int);
typedef BOOL    (WINAPI *PFN_DestroyCaret)(void);
typedef BOOL    (WINAPI *PFN_RegisterHotKey)(HWND, int, UINT, UINT);
typedef BOOL    (WINAPI *PFN_UnregisterHotKey)(HWND, int);
typedef UINT    (WINAPI *PFN_SendInput)(UINT, const void *, int);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DispatchMessageW)(const MSG *);

static PFN_DefWindowProcW g_DefWindowProcW = NULL;
static PFN_DestroyWindow  g_DestroyWindow  = NULL;
static volatile uint32_t  g_wevt_count = 0;
static volatile DWORD     g_wevt_event = 0;
static volatile HWND      g_wevt_hwnd  = NULL;
static volatile LONG      g_wevt_obj   = 0;
static volatile LONG      g_wevt_child = 0;
static volatile HWND      g_wevt_destroy_hwnd = NULL;
static void *volatile     g_wevt_protect_page = NULL;

static VOID CALLBACK caret_win_event_cb(
    HANDLE hook,
    DWORD event,
    HWND hwnd,
    LONG id_object,
    LONG id_child,
    DWORD thread_id,
    DWORD event_time)
{
    (void)hook;
    (void)thread_id;
    (void)event_time;
    if (event == EVENT_OBJECT_LOCATIONCHANGE_LOCAL && id_object == OBJID_CARET_LOCAL) {
        g_wevt_event = event;
        g_wevt_hwnd  = hwnd;
        g_wevt_obj   = id_object;
        g_wevt_child = id_child;
        g_wevt_count++;
        if (g_wevt_destroy_hwnd != NULL && g_wevt_destroy_hwnd == hwnd) {
            HWND doomed = g_wevt_destroy_hwnd;
            g_wevt_destroy_hwnd = NULL;
            g_DestroyWindow(doomed);
        }
        if (g_wevt_protect_page != NULL) {
            void *pg = g_wevt_protect_page;
            DWORD old_p = 0;
            g_wevt_protect_page = NULL;
            VirtualProtect(pg, 4096u, PAGE_READONLY, &old_p);
        }
    }
}

static LRESULT CALLBACK con294_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

typedef struct {
    HANDLE              ev_ready;
    HANDLE              ev_stop;
    PFN_CreateWindowExW pCreateWindowExW;
    PFN_DestroyWindow   pDestroyWindow;
    HINSTANCE           hinst;
    const WCHAR        *cls;
    HWND                hwnd;
    DWORD               tid;
} OwnerWorker;

static DWORD WINAPI owner_worker_proc(LPVOID param) {
    OwnerWorker *w = (OwnerWorker *)param;
    w->tid  = GetCurrentThreadId();
    w->hwnd = w->pCreateWindowExW(
        0, w->cls, L"worker", WS_POPUP, 0, 0, 32, 32, NULL, NULL, w->hinst, NULL);
    SetEvent(w->ev_ready);
    WaitForSingleObject(w->ev_stop, 10000u);
    if (w->hwnd != NULL) {
        w->pDestroyWindow(w->hwnd);
    }
    return 0;
}

static int send_vk_tap(PFN_SendInput fn, WORD vk) {
    KBD_INPUT_LOCAL inp[2];
    memset(inp, 0, sizeof(inp));
    inp[0].type = 1u; /* INPUT_KEYBOARD */
    inp[0].wVk  = vk;
    inp[1].type = 1u;
    inp[1].wVk  = vk;
    inp[1].dwFlags = KEYEVENTF_KEYUP;
    return fn(2u, inp, (int)sizeof(KBD_INPUT_LOCAL)) == 2u;
}

static int send_alt_vk_tap(PFN_SendInput fn, WORD vk) {
    KBD_INPUT_LOCAL inp[4];
    memset(inp, 0, sizeof(inp));
    inp[0].type = 1u; /* INPUT_KEYBOARD */
    inp[0].wVk  = VK_MENU;
    inp[1].type = 1u;
    inp[1].wVk  = vk;
    inp[2].type = 1u;
    inp[2].wVk  = vk;
    inp[2].dwFlags = KEYEVENTF_KEYUP;
    inp[3].type = 1u;
    inp[3].wVk  = VK_MENU;
    inp[3].dwFlags = KEYEVENTF_KEYUP;
    return fn(4u, inp, (int)sizeof(KBD_INPUT_LOCAL)) == 4u;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE k32  = LoadLibraryA("kernel32.dll");
    CHECK(w32u && u32 && k32);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32) && is_port_builtin(k32));

    BIND(w32u, NtUserConsoleControl, PFN_NtUserConsoleControl);
    BIND(w32u, NtUserQueryWindow, PFN_NtUserQueryWindow);

    BIND(k32, GetConsoleWindow, PFN_GetConsoleWindow);
    BIND(k32, AllocConsole, PFN_AllocConsole);
    BIND(k32, FreeConsole, PFN_FreeConsole);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, IsWindow, PFN_IsWindow);
    BIND(u32, GetClassNameW, PFN_GetClassNameW);
    BIND(u32, GetWindowThreadProcessId, PFN_GetWindowThreadProcessId);
    BIND(u32, GetGUIThreadInfo, PFN_GetGUIThreadInfo);
    BIND(u32, SetWinEventHook, PFN_SetWinEventHook);
    BIND(u32, UnhookWinEvent, PFN_UnhookWinEvent);
    BIND(u32, ShowWindow, PFN_ShowWindow);
    BIND(u32, SetForegroundWindow, PFN_SetForegroundWindow);
    BIND(u32, GetForegroundWindow, PFN_GetForegroundWindow);
    BIND(u32, LockSetForegroundWindow, PFN_LockSetForegroundWindow);
    BIND(u32, SetFocus, PFN_SetFocus);
    BIND(u32, CreateCaret, PFN_CreateCaret);
    BIND(u32, SetCaretPos, PFN_SetCaretPos);
    BIND(u32, DestroyCaret, PFN_DestroyCaret);
    BIND(u32, RegisterHotKey, PFN_RegisterHotKey);
    BIND(u32, UnregisterHotKey, PFN_UnregisterHotKey);
    BIND(u32, SendInput, PFN_SendInput);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DispatchMessageW, PFN_DispatchMessageW);
    g_DefWindowProcW = pDefWindowProcW;
    g_DestroyWindow  = pDestroyWindow;

    // 1. Obtain live bitmap282 "ConsoleWindowClass" console window.
    HWND con = pGetConsoleWindow();
    if (!con) {
        CHECK(pAllocConsole() == TRUE);
        con = pGetConsoleWindow();
    }
    CHECK(con != NULL);
    CHECK(pIsWindow(con) == TRUE);
    WCHAR con_cls[64];
    memset(con_cls, 0, sizeof(con_cls));
    CHECK(pGetClassNameW(con, con_cls, 64) > 0);
    CHECK(wcscmp(con_cls, L"ConsoleWindowClass") == 0);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    const WCHAR kCls[] = L"ZeroCon294TestWnd";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = con294_wndproc;
    wc.hInstance     = hinst;
    wc.lpszClassName = kCls;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND w1 = pCreateWindowExW(0, kCls, L"w1", WS_POPUP, 10, 10, 64, 64, NULL, NULL, hinst, NULL);
    HWND w2 = pCreateWindowExW(0, kCls, L"w2", WS_POPUP, 80, 10, 64, 64, NULL, NULL, hinst, NULL);
    CHECK(w1 != NULL && w2 != NULL);

    DWORD cur_pid = GetCurrentProcessId();
    DWORD cur_tid = GetCurrentThreadId();

    // 2. Outer NtUserConsoleControl ABI & probe validation.
    uint64_t aligned_buf[4] = { 0, 0, 0, 0 };
    SetLastError(0x29400001u);
    CHECK(pNtUserConsoleControl(7u, aligned_buf, 8u) == STATUS_UNSUCCESSFUL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0x29400002u);
    CHECK(pNtUserConsoleControl(0u, aligned_buf, 8u) == STATUS_INVALID_PARAMETER);
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, NULL, 8u) == STATUS_INVALID_PARAMETER);
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, aligned_buf, 0u) == STATUS_INVALID_PARAMETER);
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, aligned_buf, 25u) == STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x29400002u);

    // Odd-aligned and read-only / no-access pages fail ProbeForRead/Write with STATUS_UNSUCCESSFUL.
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, (BYTE *)aligned_buf + 1, 8u) == STATUS_UNSUCCESSFUL);
    void *ro_page = VirtualAlloc(NULL, 4096u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096u, PAGE_READONLY, &old_prot) == TRUE);
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, ro_page, 8u) == STATUS_UNSUCCESSFUL);
    CHECK(VirtualProtect(ro_page, 4096u, PAGE_NOACCESS, &old_prot) == TRUE);
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, ro_page, 8u) == STATUS_UNSUCCESSFUL);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) == TRUE);

    // 3. Command 2 (ConsoleFullscreenSwitch): exact Win11 26100 behavior.
    CHECK(pNtUserConsoleControl(CON_CMD_FULLSCREEN, aligned_buf, 16u) == STATUS_INVALID_PARAMETER);
    CHECK(pNtUserConsoleControl(CON_CMD_FULLSCREEN, aligned_buf, 24u) == STATUS_NOT_SUPPORTED);

    // 4. Command 1 (ConsoleNotifyConsoleApplication): foreground lock consumer.
    CONSOLE_PROCESS_INFO_LOCAL pi;
    pi.dwProcessId = 0x7FFF9999u;
    pi.dwFlags     = CPI_NEWPROCESSWINDOW_LOCAL;
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, &pi, 4u) == STATUS_INVALID_PARAMETER);
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, &pi, sizeof(pi)) == STATUS_INVALID_PARAMETER);

    pShowWindow(w1, SW_SHOW);
    pShowWindow(w2, SW_SHOW);
    CHECK(pSetForegroundWindow(w1) == TRUE);
    CHECK(pGetForegroundWindow() == w1);
    CHECK(pLockSetForegroundWindow(LSFW_LOCK) == TRUE);
    CHECK(pSetForegroundWindow(w2) == FALSE);

    // Unsupported flags fail honestly with STATUS_NOT_SUPPORTED; foreground remains locked.
    pi.dwProcessId = cur_pid;
    pi.dwFlags     = 0x2u;
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, &pi, sizeof(pi)) == STATUS_NOT_SUPPORTED);
    pi.dwFlags     = 0x3u;
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, &pi, sizeof(pi)) == STATUS_NOT_SUPPORTED);
    CHECK(pSetForegroundWindow(w2) == FALSE);

    // Without CPI_NEWPROCESSWINDOW, foreground remains locked.
    pi.dwProcessId = cur_pid;
    pi.dwFlags     = 0u;
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, &pi, sizeof(pi)) == STATUS_SUCCESS);
    CHECK(pSetForegroundWindow(w2) == FALSE);

    // With CPI_NEWPROCESSWINDOW in a 2-byte-aligned buffer, foreground activation is unlocked.
    pi.dwFlags = CPI_NEWPROCESSWINDOW_LOCAL;
    BYTE *unaligned_p2 = (BYTE *)aligned_buf + 2;
    memcpy(unaligned_p2, &pi, sizeof(pi));
    CHECK(pNtUserConsoleControl(CON_CMD_NOTIFY_APP, unaligned_p2, sizeof(pi)) == STATUS_SUCCESS);
    CHECK(pSetForegroundWindow(w2) == TRUE);
    CHECK(pGetForegroundWindow() == w2);

    // 5. Commands 3 (ConsoleSetCaretInfo) & 5 (ConsoleSetForeground):
    //    real SetWinEventHook + GetGUIThreadInfo consumers on bitmap282 console HWND.
    CONSOLE_SETFOREGROUND_LOCAL fg;
    memset(&fg, 0, sizeof(fg));
    fg.hProcess    = NULL;
    fg.bForeground = TRUE;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, 8u) == STATUS_INVALID_PARAMETER);
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_INVALID_HANDLE);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    fg.hProcess = ev;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_OBJECT_TYPE_MISMATCH);
    fg.hProcess = GetCurrentThread();
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_OBJECT_TYPE_MISMATCH);
    CloseHandle(ev);

    HANDLE h_ro = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, cur_pid);
    CHECK(h_ro != NULL);
    fg.hProcess = h_ro;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_ACCESS_DENIED);
    CloseHandle(h_ro);

    HANDLE h_set = OpenProcess(PROCESS_SET_INFORMATION, FALSE, cur_pid);
    CHECK(h_set != NULL);
    fg.hProcess    = h_set;
    fg.bForeground = FALSE;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_SUCCESS);

    HANDLE wevt_hook = pSetWinEventHook(
        EVENT_OBJECT_LOCATIONCHANGE_LOCAL,
        EVENT_OBJECT_LOCATIONCHANGE_LOCAL,
        NULL,
        caret_win_event_cb,
        cur_pid,
        cur_tid,
        WINEVENT_OUTOFCONTEXT_LOCAL
    );
    CHECK(wevt_hook != NULL);

    // Invalid HWND in ConsoleSetCaretInfo: sets LastError = 87, returns STATUS_SUCCESS, no event.
    CONSOLE_CARET_INFO_LOCAL ci;
    ci.hwnd      = (HWND)(uintptr_t)0xDEADBEEFu;
    ci.rc.left   = 1;
    ci.rc.top    = 2;
    ci.rc.right  = 3;
    ci.rc.bottom = 4;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_CARET, &ci, 16u) == STATUS_INVALID_PARAMETER);
    SetLastError(0);
    g_wevt_count = 0;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_CARET, &ci, sizeof(ci)) == STATUS_SUCCESS);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(g_wevt_count == 0u);

    // Valid 2-byte-aligned console caret on bitmap282 console HWND fires WinEvent immediately.
    ci.hwnd      = con;
    ci.rc.left   = 12;
    ci.rc.top    = 34;
    ci.rc.right  = 20;
    ci.rc.bottom = 50;
    memcpy(unaligned_p2, &ci, sizeof(ci));
    CHECK(pNtUserConsoleControl(CON_CMD_SET_CARET, unaligned_p2, sizeof(ci)) == STATUS_SUCCESS);
    CHECK(g_wevt_count == 1u);
    CHECK(g_wevt_event == EVENT_OBJECT_LOCATIONCHANGE_LOCAL);
    CHECK(g_wevt_hwnd == con);
    CHECK(g_wevt_obj == OBJID_CARET_LOCAL);
    CHECK(g_wevt_child == CHILDID_SELF_LOCAL);

    // While ConsoleSetForeground is FALSE, GetGUIThreadInfo does NOT expose console caret.
    GUITHREADINFO_LOCAL gti;
    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    CHECK(pGetGUIThreadInfo(cur_tid, &gti) == TRUE);
    CHECK(gti.hwndCaret == NULL);

    // Enable ConsoleSetForeground(TRUE) -> GetGUIThreadInfo exposes console caret & rect.
    fg.hProcess    = h_set;
    fg.bForeground = TRUE;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_SUCCESS);
    CloseHandle(h_set);

    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    CHECK(pGetGUIThreadInfo(cur_tid, &gti) == TRUE);
    CHECK(gti.hwndCaret == con);
    CHECK(gti.rcCaret.left == 12 && gti.rcCaret.top == 34 &&
          gti.rcCaret.right == 20 && gti.rcCaret.bottom == 50);
    CHECK((gti.flags & 1u) == 0u); /* GUI_CARETBLINKING not set for console caret */

    // Callback revalidation A: WinEvent callback destroying target HWND leaves no stale caret.
    HWND w_cb = pCreateWindowExW(0, kCls, L"cb", WS_POPUP, 10, 10, 32, 32, NULL, NULL, hinst, NULL);
    CHECK(w_cb != NULL);
    CONSOLE_CARET_INFO_LOCAL ci_cb;
    ci_cb.hwnd      = w_cb;
    ci_cb.rc.left   = 2;
    ci_cb.rc.top    = 4;
    ci_cb.rc.right  = 6;
    ci_cb.rc.bottom = 8;
    g_wevt_destroy_hwnd = w_cb;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_CARET, &ci_cb, sizeof(ci_cb)) == STATUS_SUCCESS);
    CHECK(g_wevt_count == 2u);
    CHECK(pIsWindow(w_cb) == FALSE);
    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    CHECK(pGetGUIThreadInfo(cur_tid, &gti) == TRUE);
    CHECK(gti.hwndCaret == NULL);

    // Callback revalidation B: WinEvent callback write-protecting caller `info` fails cleanly.
    void *cb_page = VirtualAlloc(NULL, 4096u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(cb_page != NULL);
    memcpy(cb_page, &ci, sizeof(ci));
    g_wevt_protect_page = cb_page;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_CARET, cb_page, sizeof(ci)) == STATUS_UNSUCCESSFUL);
    CHECK(g_wevt_count == 3u);
    CHECK(VirtualFree(cb_page, 0, MEM_RELEASE) == TRUE);

    // Console caret updated before callback write-back failure is still live on con.
    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    CHECK(pGetGUIThreadInfo(cur_tid, &gti) == TRUE);
    CHECK(gti.hwndCaret == con);

    // Regular Win32 caret takes precedence over console caret.
    CHECK(pCreateCaret(w1, NULL, 2, 14) == TRUE);
    CHECK(pSetCaretPos(5, 6) == TRUE);
    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    CHECK(pGetGUIThreadInfo(cur_tid, &gti) == TRUE);
    CHECK(gti.hwndCaret == w1);
    CHECK(pDestroyCaret() == TRUE);

    // After DestroyCaret, GetGUIThreadInfo falls back to console caret.
    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    CHECK(pGetGUIThreadInfo(cur_tid, &gti) == TRUE);
    CHECK(gti.hwndCaret == con);

    // Clearing ConsoleSetForeground hides console caret again.
    fg.hProcess    = GetCurrentProcess();
    fg.bForeground = FALSE;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_SUCCESS);
    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    CHECK(pGetGUIThreadInfo(cur_tid, &gti) == TRUE);
    CHECK(gti.hwndCaret == NULL);

    // 6. Command 4 (ConsoleReserveKeys): VK_SNAPSHOT RegisterHotKey bypass consumer.
    CONSOLE_RESERVE_KEYS_LOCAL rk;
    memset(&rk, 0, sizeof(rk));
    rk.hwnd          = (HWND)(uintptr_t)0xDEADu;
    rk.dwReserveKeys = CONSOLE_PRTSC_LOCAL;
    CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, 8u) == STATUS_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, sizeof(rk)) == STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    CHECK(pRegisterHotKey(w1, 2941, 0u, VK_SNAPSHOT) == TRUE);
    CHECK(pRegisterHotKey(w1, 2942, MOD_ALT, VK_SNAPSHOT) == TRUE);
    pShowWindow(con, SW_SHOW);
    pSetFocus(con);

    // Baseline (unreserved): VK_SNAPSHOT triggers WM_HOTKEY on w1.
    CHECK(send_vk_tap(pSendInput, VK_SNAPSHOT));
    int saw_hk = 0, saw_con_kd = 0, saw_alt_hk = 0, saw_con_syskd = 0;
    MSG m;
    while (pPeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        if (m.message == WM_HOTKEY && m.wParam == 2941u) saw_hk++;
        if (m.hwnd == con && m.message == WM_KEYDOWN && m.wParam == VK_SNAPSHOT) saw_con_kd++;
        pDispatchMessageW(&m);
    }
    CHECK(saw_hk == 1 && saw_con_kd == 0);

    // Reserve CONSOLE_PRTSC on con -> VK_SNAPSHOT bypasses WM_HOTKEY and reaches con.
    rk.hwnd          = con;
    rk.dwReserveKeys = CONSOLE_PRTSC_LOCAL;
    CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, sizeof(rk)) == STATUS_SUCCESS);

    // Unsupported reserve bits fail STATUS_NOT_SUPPORTED without disturbing CONSOLE_PRTSC.
    static const DWORD kUnsupBits[] = {
        0x01u, 0x02u, 0x04u, 0x08u, 0x40u, 0x80u, CONSOLE_PRTSC_LOCAL | 0x01u
    };
    for (size_t i = 0; i < sizeof(kUnsupBits) / sizeof(kUnsupBits[0]); i++) {
        rk.dwReserveKeys = kUnsupBits[i];
        CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, sizeof(rk)) == STATUS_NOT_SUPPORTED);
    }

    CHECK(send_vk_tap(pSendInput, VK_SNAPSHOT));
    saw_hk = 0;
    saw_con_kd = 0;
    while (pPeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        if (m.message == WM_HOTKEY && m.wParam == 2941u) saw_hk++;
        if (m.hwnd == con && m.message == WM_KEYDOWN && m.wParam == VK_SNAPSHOT) saw_con_kd++;
        pDispatchMessageW(&m);
    }
    CHECK(saw_hk == 0 && saw_con_kd == 1);

    // Baseline Alt+VK_SNAPSHOT (only CONSOLE_PRTSC reserved): triggers MOD_ALT WM_HOTKEY.
    CHECK(send_alt_vk_tap(pSendInput, VK_SNAPSHOT));
    saw_alt_hk = 0;
    saw_con_syskd = 0;
    while (pPeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        if (m.message == WM_HOTKEY && m.wParam == 2942u) saw_alt_hk++;
        if (m.hwnd == con && m.message == WM_SYSKEYDOWN && m.wParam == VK_SNAPSHOT) saw_con_syskd++;
        pDispatchMessageW(&m);
    }
    CHECK(saw_alt_hk == 1 && saw_con_syskd == 0);

    // Reserve CONSOLE_ALTPRTSC -> Alt+VK_SNAPSHOT bypasses MOD_ALT hotkey and reaches con.
    rk.dwReserveKeys = CONSOLE_ALTPRTSC_LOCAL;
    CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, sizeof(rk)) == STATUS_SUCCESS);
    CHECK(send_alt_vk_tap(pSendInput, VK_SNAPSHOT));
    saw_alt_hk = 0;
    saw_con_syskd = 0;
    while (pPeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        if (m.message == WM_HOTKEY && m.wParam == 2942u) saw_alt_hk++;
        if (m.hwnd == con && m.message == WM_SYSKEYDOWN && m.wParam == VK_SNAPSHOT) saw_con_syskd++;
        pDispatchMessageW(&m);
    }
    CHECK(saw_alt_hk == 0 && saw_con_syskd == 1);

    // Clearing reservation restores WM_HOTKEY interception.
    rk.dwReserveKeys = 0u;
    CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, sizeof(rk)) == STATUS_SUCCESS);
    CHECK(send_vk_tap(pSendInput, VK_SNAPSHOT));
    saw_hk = 0;
    saw_con_kd = 0;
    while (pPeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        if (m.message == WM_HOTKEY && m.wParam == 2941u) saw_hk++;
        if (m.hwnd == con && m.message == WM_KEYDOWN && m.wParam == VK_SNAPSHOT) saw_con_kd++;
        pDispatchMessageW(&m);
    }
    CHECK(saw_hk == 1 && saw_con_kd == 0);
    CHECK(pUnregisterHotKey(w1, 2942) == TRUE);
    CHECK(pUnregisterHotKey(w1, 2941) == TRUE);

    // 7. Command 6 (ConsoleSetWindowOwner): real GetWindowThreadProcessId & NtUserQueryWindow
    //    and automatic owner-override retirement on worker thread exit.
    CONSOLE_SETWINDOWOWNER_LOCAL own;
    own.hwnd        = (HWND)(uintptr_t)0xDEADu;
    own.dwProcessId = cur_pid;
    own.dwThreadId  = cur_tid;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_WND_OWNER, &own, 8u) == STATUS_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(pNtUserConsoleControl(CON_CMD_SET_WND_OWNER, &own, sizeof(own)) == STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    own.hwnd        = con;
    own.dwProcessId = 0x7FFF1234u;
    own.dwThreadId  = cur_tid;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_WND_OWNER, &own, sizeof(own)) == STATUS_ACCESS_DENIED);

    own.dwProcessId = cur_pid;
    own.dwThreadId  = 0xDEAD1234u;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_WND_OWNER, &own, sizeof(own)) == STATUS_ACCESS_DENIED);

    OwnerWorker worker;
    memset(&worker, 0, sizeof(worker));
    worker.ev_ready         = CreateEventW(NULL, TRUE, FALSE, NULL);
    worker.ev_stop          = CreateEventW(NULL, TRUE, FALSE, NULL);
    worker.pCreateWindowExW = pCreateWindowExW;
    worker.pDestroyWindow   = pDestroyWindow;
    worker.hinst            = hinst;
    worker.cls              = kCls;
    CHECK(worker.ev_ready != NULL && worker.ev_stop != NULL);
    HANDLE h_worker = CreateThread(NULL, 0, owner_worker_proc, &worker, 0, NULL);
    CHECK(h_worker != NULL);
    CHECK(WaitForSingleObject(worker.ev_ready, 5000u) == WAIT_OBJECT_0);
    CHECK(worker.tid != 0u && worker.tid != cur_tid);
    CHECK(worker.hwnd != NULL);

    DWORD qpid = 0;
    CHECK(pGetWindowThreadProcessId(con, &qpid) == cur_tid);
    CHECK(qpid == cur_pid);

    own.hwnd        = con;
    own.dwProcessId = cur_pid;
    own.dwThreadId  = worker.tid;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_WND_OWNER, &own, sizeof(own)) == STATUS_SUCCESS);

    rk.hwnd          = worker.hwnd;
    rk.dwReserveKeys = CONSOLE_PRTSC_LOCAL;
    CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, sizeof(rk)) == STATUS_SUCCESS);

    qpid = 0;
    CHECK(pGetWindowThreadProcessId(con, &qpid) == worker.tid);
    CHECK(qpid == cur_pid);
    CHECK((DWORD)(uintptr_t)pNtUserQueryWindow(con, 0u) == cur_pid);
    CHECK((DWORD)(uintptr_t)pNtUserQueryWindow(con, 1u) == cur_pid);
    CHECK((DWORD)(uintptr_t)pNtUserQueryWindow(con, 2u) == worker.tid);

    // Stop worker; thread exit retires owner override (reverting con to cur_tid) and rejects dead TID.
    SetEvent(worker.ev_stop);
    CHECK(WaitForSingleObject(h_worker, 5000u) == WAIT_OBJECT_0);
    CloseHandle(h_worker);
    CloseHandle(worker.ev_ready);
    CloseHandle(worker.ev_stop);

    qpid = 0;
    CHECK(pGetWindowThreadProcessId(con, &qpid) == cur_tid);
    CHECK(qpid == cur_pid);
    CHECK((DWORD)(uintptr_t)pNtUserQueryWindow(con, 2u) == cur_tid);
    CHECK(pNtUserConsoleControl(CON_CMD_SET_WND_OWNER, &own, sizeof(own)) == STATUS_ACCESS_DENIED);
    SetLastError(0);
    CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, sizeof(rk)) == STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // Restoring owner to cur_tid explicitly succeeds.
    own.dwThreadId = cur_tid;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_WND_OWNER, &own, sizeof(own)) == STATUS_SUCCESS);
    CHECK(pGetWindowThreadProcessId(con, &qpid) == cur_tid);

    // 8. Teardown via FreeConsole destroys bitmap282 console HWND and clears caret, reservation, & owner.
    fg.hProcess    = GetCurrentProcess();
    fg.bForeground = TRUE;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_SUCCESS);
    rk.hwnd          = con;
    rk.dwReserveKeys = CONSOLE_PRTSC_LOCAL;
    CHECK(pNtUserConsoleControl(CON_CMD_RESERVE_KEYS, &rk, sizeof(rk)) == STATUS_SUCCESS);
    CHECK(pRegisterHotKey(w1, 2941, 0u, VK_SNAPSHOT) == TRUE);

    CHECK(pFreeConsole() == TRUE);
    CHECK(pIsWindow(con) == FALSE);

    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    CHECK(pGetGUIThreadInfo(cur_tid, &gti) == TRUE);
    CHECK(gti.hwndCaret == NULL);

    // No stale reservation survives on cur_tid after con is destroyed: WM_HOTKEY must fire.
    pSetFocus(w1);
    CHECK(send_vk_tap(pSendInput, VK_SNAPSHOT));
    saw_hk = 0;
    while (pPeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        if (m.message == WM_HOTKEY && m.wParam == 2941u) saw_hk++;
        pDispatchMessageW(&m);
    }
    CHECK(saw_hk == 1);
    CHECK(pUnregisterHotKey(w1, 2941) == TRUE);
    CHECK(pNtUserConsoleControl(CON_CMD_SET_WND_OWNER, &own, sizeof(own)) == STATUS_ACCESS_DENIED);

    fg.bForeground = FALSE;
    CHECK(pNtUserConsoleControl(CON_CMD_SET_FOREGROUND, &fg, sizeof(fg)) == STATUS_SUCCESS);
    CHECK(pUnhookWinEvent(wevt_hook) == TRUE);
    CHECK(pDestroyWindow(w2) == TRUE);
    CHECK(pDestroyWindow(w1) == TRUE);
    CHECK(pUnregisterClassW(kCls, hinst) == TRUE);
    (void)pAllocConsole();

    puts("PASS zero_con294");
    return 0;
}
