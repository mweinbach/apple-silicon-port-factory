// Verified Win64 dynamic guest test for shell foreground process boost:
//   - win32u!NtUserShellForegroundBoostProcess(HANDLE, BOOL) -> BOOL
//   - user32!ShellForegroundBoostProcess (named export + ordinal #2674)
//
// Verifies:
//   - Export resolution across win32u, user32 named, and user32 ordinal #2674
//     (named and ordinal #2674 resolve to the same entry point).
//   - Direct volatile 64-bit observation of KUSER_SHARED_DATA+0x338
//     (ConsoleSessionForegroundProcessId at 0x7FFE0338): initially 0.
//   - Pre-SetShellWindow calls fail with ERROR_INVALID_PARAMETER (87) and
//     leave 0x7FFE0338 untouched.
//   - Live hidden shell window established via SetShellWindow (no other
//     foreground/activation actions) leaves 0x7FFE0338 == 0.
//   - Invalid handles (NULL, bogus, closed, non-process) fail with
//     ERROR_INVALID_HANDLE (6); OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION
//     = 0x1000) fails with ERROR_ACCESS_DENIED (5).
//   - Inactive console session (guest PEB.SessionId at +0x2C0 set to 0):
//     boost succeeds preserving LastError without setting 0x7FFE0338; after
//     restoring PEB.SessionId to 1 and deboosting before boosting again,
//     boost with OpenProcess(PROCESS_SET_INFORMATION = 0x0200) sets 0x7FFE0338
//     to GetCurrentProcessId() while preserving LastError.
//   - Deboost succeeds preserving LastError and never clears 0x7FFE0338.
//   - Current process pseudo-handle (GetCurrentProcess()) succeeds for boost
//     and deboost while preserving LastError.
//   - Destroying the shell window revokes shell identity so subsequent calls
//     fail with ERROR_INVALID_PARAMETER (87).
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
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif

#define G_TEB_OFF_PEB            0x60u
#define G_PEB_OFF_SESSION_ID     0x2C0u
#define G_KUSER_CONSOLE_FG_PID   ((uintptr_t)0x7FFE0338u)
#define G_PROC_SET_INFO          0x0200u
#define G_PROC_QUERY_LIMITED     0x1000u
#define G_ORD_SHELL_FG_BOOST     2674u

typedef BOOL    (WINAPI *PFN_ShellForegroundBoostProcess)(HANDLE, BOOL);
typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_SetShellWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetShellWindow)(void);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static uint64_t read_console_fg_pid(void) {
    const volatile uint64_t *slot = (const volatile uint64_t *)G_KUSER_CONSOLE_FG_PID;
    return *slot;
}

static BYTE *guest_peb(void) {
    BYTE *peb = NULL;
    memcpy(&peb, (const BYTE *)NtCurrentTeb() + G_TEB_OFF_PEB, sizeof(peb));
    return peb;
}

static uint32_t read_peb_session_id(void) {
    uint32_t sid = 0u;
    memcpy(&sid, guest_peb() + G_PEB_OFF_SESSION_ID, sizeof(sid));
    return sid;
}

static void write_peb_session_id(uint32_t sid) {
    memcpy(guest_peb() + G_PEB_OFF_SESSION_ID, &sid, sizeof(sid));
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    BIND(w32u, NtUserShellForegroundBoostProcess, PFN_ShellForegroundBoostProcess);
    BIND(u32, ShellForegroundBoostProcess, PFN_ShellForegroundBoostProcess);
    PFN_ShellForegroundBoostProcess pUserBoostOrd =
        (PFN_ShellForegroundBoostProcess)(void *)GetProcAddress(
            u32, MAKEINTRESOURCEA(G_ORD_SHELL_FG_BOOST));
    CHECK(pUserBoostOrd != NULL);
    CHECK((void *)pUserBoostOrd == (void *)pShellForegroundBoostProcess);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, SetShellWindow, PFN_SetShellWindow);
    BIND(u32, GetShellWindow, PFN_GetShellWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);

    // 1. Initial observation: KUSER_SHARED_DATA+0x338 is 0, interactive session 1.
    CHECK(guest_peb() != NULL);
    uint32_t orig_sid = read_peb_session_id();
    CHECK(orig_sid == 1u);
    CHECK(read_console_fg_pid() == 0u);

    DWORD pid = GetCurrentProcessId();
    CHECK(pid != 0u);

    HANDLE h_cur = GetCurrentProcess();
    HANDLE h_set_info = OpenProcess(G_PROC_SET_INFO, FALSE, pid);
    HANDLE h_query_lim = OpenProcess(G_PROC_QUERY_LIMITED, FALSE, pid);
    HANDLE h_closed = OpenProcess(G_PROC_SET_INFO, FALSE, pid);
    HANDLE h_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(h_set_info != NULL && h_query_lim != NULL && h_closed != NULL && h_event != NULL);
    CHECK(CloseHandle(h_closed) != FALSE);

    // 2. Without a registered shell window, all entry points fail with ERROR_INVALID_PARAMETER.
    CHECK(pGetShellWindow() == NULL);

    SetLastError(0u);
    CHECK(pNtUserShellForegroundBoostProcess(h_cur, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pShellForegroundBoostProcess(h_set_info, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pUserBoostOrd(h_cur, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(read_console_fg_pid() == 0u);

    // 3. Register a live hidden shell window via SetShellWindow (no foreground actions).
    HINSTANCE hinst = GetModuleHandleW(NULL);
    static const WCHAR kClass[] = L"ZeroBoost489ShellClass";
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
    CHECK(shell_w != NULL);
    CHECK(pSetShellWindow(shell_w) == TRUE);
    CHECK(pGetShellWindow() == shell_w);
    CHECK(read_console_fg_pid() == 0u);

    // 4. Invalid handles -> ERROR_INVALID_HANDLE; 0x1000 (no PROCESS_SET_INFORMATION) -> ERROR_ACCESS_DENIED.
    SetLastError(0u);
    CHECK(pNtUserShellForegroundBoostProcess(NULL, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    SetLastError(0u);
    CHECK(pShellForegroundBoostProcess(NULL, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    SetLastError(0u);
    CHECK(pNtUserShellForegroundBoostProcess((HANDLE)(uintptr_t)0x0000DEADu, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    SetLastError(0u);
    CHECK(pUserBoostOrd(h_closed, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    SetLastError(0u);
    CHECK(pNtUserShellForegroundBoostProcess(h_event, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    SetLastError(0u);
    CHECK(pNtUserShellForegroundBoostProcess(h_query_lim, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pShellForegroundBoostProcess(h_query_lim, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pUserBoostOrd(h_query_lim, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(read_console_fg_pid() == 0u);

    // 5. Inactive console session (PEB.SessionId = 0): boost succeeds, preserves
    //    LastError, and does NOT set KUSER_SHARED_DATA+0x338.
    write_peb_session_id(0u);
    CHECK(read_peb_session_id() == 0u);

    SetLastError(0x48900001u);
    CHECK(pNtUserShellForegroundBoostProcess(h_set_info, TRUE) == TRUE);
    CHECK(GetLastError() == 0x48900001u);
    CHECK(read_console_fg_pid() == 0u);

    // Restore interactive console session (1), then deboost before boosting again.
    write_peb_session_id(1u);
    CHECK(read_peb_session_id() == 1u);

    SetLastError(0x48900002u);
    CHECK(pUserBoostOrd(h_set_info, FALSE) == TRUE);
    CHECK(GetLastError() == 0x48900002u);
    CHECK(read_console_fg_pid() == 0u);

    // 6. Active console session: boost with OpenProcess(0x200 PROCESS_SET_INFORMATION)
    //    sets KUSER_SHARED_DATA+0x338 to current PID and preserves LastError.
    SetLastError(0x48900003u);
    CHECK(pNtUserShellForegroundBoostProcess(h_set_info, TRUE) == TRUE);
    CHECK(GetLastError() == 0x48900003u);
    CHECK(read_console_fg_pid() == (uint64_t)pid);

    // 7. Deboost succeeds, preserves LastError, and never clears KUSER_SHARED_DATA+0x338.
    SetLastError(0x48900004u);
    CHECK(pShellForegroundBoostProcess(h_set_info, FALSE) == TRUE);
    CHECK(GetLastError() == 0x48900004u);
    CHECK(read_console_fg_pid() == (uint64_t)pid);

    // 8. Current process pseudo-handle succeeds for boost and deboost, preserving LastError.
    SetLastError(0x48900005u);
    CHECK(pUserBoostOrd(h_cur, TRUE) == TRUE);
    CHECK(GetLastError() == 0x48900005u);
    CHECK(read_console_fg_pid() == (uint64_t)pid);

    SetLastError(0x48900006u);
    CHECK(pNtUserShellForegroundBoostProcess(h_cur, FALSE) == TRUE);
    CHECK(GetLastError() == 0x48900006u);
    CHECK(read_console_fg_pid() == (uint64_t)pid);

    // 9. Destroy shell window -> subsequent boost/deboost calls fail with ERROR_INVALID_PARAMETER.
    CHECK(pDestroyWindow(shell_w) == TRUE);
    CHECK(pGetShellWindow() == NULL);

    SetLastError(0u);
    CHECK(pNtUserShellForegroundBoostProcess(h_cur, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pShellForegroundBoostProcess(h_set_info, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pUserBoostOrd(h_cur, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(read_console_fg_pid() == (uint64_t)pid);

    CHECK(CloseHandle(h_event) != FALSE);
    CHECK(CloseHandle(h_query_lim) != FALSE);
    CHECK(CloseHandle(h_set_info) != FALSE);
    CHECK(pUnregisterClassW(kClass, hinst) != FALSE);

    puts("PASS zero_boost489");
    return 0;
}
