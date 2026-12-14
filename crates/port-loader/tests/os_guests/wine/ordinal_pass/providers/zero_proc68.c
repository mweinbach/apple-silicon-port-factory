// Verified Win64 dynamic guest test for win32u!NtUserCheckProcessForClipboardAccess
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef SW_HIDE
#define SW_HIDE 0
#endif
#ifndef SW_SHOW
#define SW_SHOW 5
#endif

typedef BOOL    (WINAPI *CheckClipAccessFn)(DWORD, BOOL *);
typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *ShowWinFn)(HWND, int);
typedef HWND    (WINAPI *GetFgWinFn)(void);
typedef BOOL    (WINAPI *SetFgWinFn)(HWND);

typedef struct {
    CheckClipAccessFn fn;
    DWORD pid;
    BOOL  ok;
    BOOL  allowed;
    DWORD last_error;
} WorkerCtx;

static DWORD WINAPI proc68_worker(LPVOID arg) {
    WorkerCtx *ctx = (WorkerCtx *)arg;
    ctx->allowed = FALSE;
    SetLastError(0xBEEF0068u);
    ctx->ok = ctx->fn(ctx->pid, &ctx->allowed);
    ctx->last_error = GetLastError();
    return 0;
}

static DefWinProcWFn g_def_proc = NULL;

static LRESULT CALLBACK proc68_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_proc(hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(k32 && w32u && u32);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32));
    BIND(w32u, NtUserCheckProcessForClipboardAccess, CheckClipAccessFn);
    BIND(u32,  RegisterClassExW, RegClassExWFn);
    BIND(u32,  UnregisterClassW, UnregClassWFn);
    BIND(u32,  CreateWindowExW, CreateWinExWFn);
    BIND(u32,  DestroyWindow, DestroyWinFn);
    BIND(u32,  DefWindowProcW, DefWinProcWFn);
    BIND(u32,  ShowWindow, ShowWinFn);
    BIND(u32,  GetForegroundWindow, GetFgWinFn);
    BIND(u32,  SetForegroundWindow, SetFgWinFn);
    g_def_proc = DefWindowProcW;

    DWORD pid = GetCurrentProcessId();
    CHECK(pid != 0u);

    // 1. Invalid PIDs return FALSE, set ERROR_INVALID_PARAMETER (87), and leave
    //    *allowed untouched (PID lookup precedes output pointer probing).
    DWORD bad_pids[4] = { 0u, pid + 1u, 0x7FFFFFFFu, 0xFFFFFFFFu };
    for (int i = 0; i < 4; i++) {
        BOOL sentinel = (BOOL)0x5A5A1234;
        SetLastError(0x1111u);
        CHECK(NtUserCheckProcessForClipboardAccess(bad_pids[i], &sentinel) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(sentinel == (BOOL)0x5A5A1234);

        SetLastError(0x2222u);
        CHECK(NtUserCheckProcessForClipboardAccess(bad_pids[i], NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // 2. Valid PID with invalid/read-only/straddling output pointers returns
    //    FALSE while preserving LastError (SEH filter 0x1c0335207 -> 0x1c0236e07).
    SetLastError(0xCAFE0001u);
    CHECK(NtUserCheckProcessForClipboardAccess(pid, NULL) == FALSE);
    CHECK(GetLastError() == 0xCAFE0001u);

    SetLastError(0xCAFE0002u);
    CHECK(NtUserCheckProcessForClipboardAccess(pid, (BOOL *)(uintptr_t)0x1000u) == FALSE);
    CHECK(GetLastError() == 0xCAFE0002u);

    unsigned char *pages = (unsigned char *)VirtualAlloc(
        NULL, 32768, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + 16384, 16384, PAGE_READONLY, &old_prot));

    SetLastError(0xCAFE0003u);
    CHECK(NtUserCheckProcessForClipboardAccess(pid, (BOOL *)(void *)(pages + 16384)) == FALSE);
    CHECK(GetLastError() == 0xCAFE0003u);

    SetLastError(0xCAFE0004u);
    CHECK(NtUserCheckProcessForClipboardAccess(pid, (BOOL *)(void *)(pages + 16382)) == FALSE);
    CHECK(GetLastError() == 0xCAFE0004u);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // 3. Initial state with no foreground window -> TRUE with *allowed == FALSE.
    CHECK(GetForegroundWindow() == NULL);
    BOOL allowed = TRUE;
    SetLastError(0x13572468u);
    CHECK(NtUserCheckProcessForClipboardAccess(pid, &allowed) == TRUE);
    CHECK(allowed == FALSE);
    CHECK(GetLastError() == 0x13572468u);

    // 4. Hidden top-level window does not grant foreground clipboard access.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = proc68_wndproc;
    wc.hInstance     = hinst;
    wc.lpszClassName = L"ZeroProc68ClipCls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"Proc68Window", WS_OVERLAPPEDWINDOW,
        24, 24, 200, 120, NULL, NULL, hinst, NULL
    );
    CHECK(hwnd != NULL);
    CHECK(GetForegroundWindow() == NULL);

    allowed = TRUE;
    SetLastError(0x24680001u);
    CHECK(NtUserCheckProcessForClipboardAccess(pid, &allowed) == TRUE);
    CHECK(allowed == FALSE);
    CHECK(GetLastError() == 0x24680001u);

    // 5. Showing & activating top-level window grants clipboard access; test
    //    unaligned output buffer and cross-thread query.
    ShowWindow(hwnd, SW_SHOW);
    CHECK(GetForegroundWindow() == hwnd);

    allowed = FALSE;
    SetLastError(0x24681357u);
    CHECK(NtUserCheckProcessForClipboardAccess(pid, &allowed) == TRUE);
    CHECK(allowed == TRUE);
    CHECK(GetLastError() == 0x24681357u);

    unsigned char raw[8];
    memset(raw, 0xA5, sizeof(raw));
    SetLastError(0x55AA33CCu);
    CHECK(NtUserCheckProcessForClipboardAccess(pid, (BOOL *)(void *)(raw + 1)) == TRUE);
    CHECK(GetLastError() == 0x55AA33CCu);
    CHECK(raw[0] == 0xA5 && raw[5] == 0xA5);
    BOOL unaligned_val = FALSE;
    memcpy(&unaligned_val, raw + 1, sizeof(unaligned_val));
    CHECK(unaligned_val == TRUE);

    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn  = NtUserCheckProcessForClipboardAccess;
    wctx.pid = pid;
    HANDLE th = CreateThread(NULL, 0, proc68_worker, &wctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th));
    CHECK(wctx.ok == TRUE && wctx.allowed == TRUE && wctx.last_error == 0xBEEF0068u);

    // 6. Hiding revokes access; SetForegroundWindow restores it; DestroyWindow
    //    revokes it again.
    ShowWindow(hwnd, SW_HIDE);
    CHECK(GetForegroundWindow() == NULL);
    allowed = TRUE;
    CHECK(NtUserCheckProcessForClipboardAccess(pid, &allowed) == TRUE);
    CHECK(allowed == FALSE);

    CHECK(SetForegroundWindow(hwnd) == TRUE);
    CHECK(GetForegroundWindow() == hwnd);
    allowed = FALSE;
    CHECK(NtUserCheckProcessForClipboardAccess(pid, &allowed) == TRUE);
    CHECK(allowed == TRUE);

    CHECK(DestroyWindow(hwnd));
    CHECK(GetForegroundWindow() == NULL);
    allowed = TRUE;
    CHECK(NtUserCheckProcessForClipboardAccess(pid, &allowed) == TRUE);
    CHECK(allowed == FALSE);
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_proc68");
    return 0;
}
