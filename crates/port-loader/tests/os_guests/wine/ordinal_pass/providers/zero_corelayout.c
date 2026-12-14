// Win64 guest verification for win32u.dll resize/layout synchronization syscalls
// (win32u/corelayout.rs, 6 verified syscalls):
// - NtUserEnableResizeLayoutSynchronization (#2615)
// - NtUserIsResizeLayoutSynchronizationEnabled (#2617)
// - NtUserBeginLayoutUpdate (#2616)
// - NtUserLayoutCompleted (#2538)
// - NtUserConfirmResizeCommit (#2621)
// - NtUserGetResizeDCompositionSynchronizationObject (#2614)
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
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef ERROR_INVALID_STATE
#define ERROR_INVALID_STATE 5023u
#endif

typedef BOOL (WINAPI *EnableResizeSyncFn)(HWND, LONG);
typedef BOOL (WINAPI *HwndBoolFn)(HWND);
typedef BOOL (WINAPI *GetResizeSyncObjFn)(HWND, HANDLE *);

typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *GetDesktopWinFn)(void);

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserEnableResizeLayoutSynchronization, EnableResizeSyncFn);
    BIND(w32u, NtUserIsResizeLayoutSynchronizationEnabled, HwndBoolFn);
    BIND(w32u, NtUserBeginLayoutUpdate, HwndBoolFn);
    BIND(w32u, NtUserLayoutCompleted, HwndBoolFn);
    BIND(w32u, NtUserConfirmResizeCommit, HwndBoolFn);
    BIND(w32u, NtUserGetResizeDCompositionSynchronizationObject, GetResizeSyncObjFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);

    // -----------------------------------------------------------------------
    // 1. Negative HWND validation (NULL, desktop, bogus handle)
    // -----------------------------------------------------------------------
    HWND bad_hwnds[3] = {
        NULL,
        GetDesktopWindow(),
        (HWND)(ULONG_PTR)0xDEADBEEFu
    };
    HANDLE sentinel = (HANDLE)(ULONG_PTR)0x55u;
    for (int i = 0; i < 3; ++i) {
        HWND bad = bad_hwnds[i];
        SetLastError(0);
        CHECK(!NtUserEnableResizeLayoutSynchronization(bad, 1));
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        SetLastError(0);
        CHECK(!NtUserIsResizeLayoutSynchronizationEnabled(bad));
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        SetLastError(0);
        CHECK(!NtUserBeginLayoutUpdate(bad));
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        SetLastError(0);
        CHECK(!NtUserLayoutCompleted(bad));
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        SetLastError(0);
        CHECK(!NtUserConfirmResizeCommit(bad));
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        SetLastError(0);
        CHECK(!NtUserGetResizeDCompositionSynchronizationObject(bad, &sentinel));
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    }
    CHECK(sentinel == (HANDLE)(ULONG_PTR)0x55u);

    // -----------------------------------------------------------------------
    // 2. Create two live guest windows for lifecycle + isolation checks
    // -----------------------------------------------------------------------
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroCoreLayoutCls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND w1 = CreateWindowExW(
        0, wc.lpszClassName, L"CoreLayout1", WS_OVERLAPPEDWINDOW,
        20, 20, 240, 160, NULL, NULL, hinst, NULL
    );
    HWND w2 = CreateWindowExW(
        0, wc.lpszClassName, L"CoreLayout2", WS_OVERLAPPEDWINDOW,
        280, 20, 240, 160, NULL, NULL, hinst, NULL
    );
    CHECK(w1 != NULL && w2 != NULL);

    // Default disabled state.
    CHECK(!NtUserIsResizeLayoutSynchronizationEnabled(w1));
    CHECK(!NtUserIsResizeLayoutSynchronizationEnabled(w2));

    HANDLE h_sync = NULL;
    SetLastError(0);
    CHECK(!NtUserBeginLayoutUpdate(w1));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    SetLastError(0);
    CHECK(!NtUserLayoutCompleted(w1));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    SetLastError(0);
    CHECK(!NtUserConfirmResizeCommit(w1));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    SetLastError(0);
    CHECK(!NtUserGetResizeDCompositionSynchronizationObject(w1, &h_sync));
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    CHECK(h_sync == NULL);

    // -----------------------------------------------------------------------
    // 3. Enable synchronization + invalid output buffer checks
    // -----------------------------------------------------------------------
    CHECK(NtUserEnableResizeLayoutSynchronization(w1, 1));
    CHECK(NtUserIsResizeLayoutSynchronizationEnabled(w1));
    CHECK(!NtUserIsResizeLayoutSynchronizationEnabled(w2));

    // Null output pointer -> ERROR_INVALID_PARAMETER.
    SetLastError(0);
    CHECK(!NtUserGetResizeDCompositionSynchronizationObject(w1, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Unmapped low output pointer -> ERROR_NOACCESS.
    SetLastError(0);
    CHECK(!NtUserGetResizeDCompositionSynchronizationObject(w1, (HANDLE *)(ULONG_PTR)0x10u));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Read-only page output pointer -> ERROR_NOACCESS.
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    SetLastError(0);
    CHECK(!NtUserGetResizeDCompositionSynchronizationObject(w1, (HANDLE *)ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // While enabled but idle, LayoutCompleted and ConfirmResizeCommit fail.
    SetLastError(0);
    CHECK(!NtUserLayoutCompleted(w1));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    SetLastError(0);
    CHECK(!NtUserConfirmResizeCommit(w1));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // -----------------------------------------------------------------------
    // 4. Full transaction: BeginLayoutUpdate -> GetResizeSync (aligned &
    //    unaligned) -> LayoutCompleted -> ConfirmResizeCommit
    // -----------------------------------------------------------------------
    CHECK(NtUserBeginLayoutUpdate(w1));

    CHECK(NtUserGetResizeDCompositionSynchronizationObject(w1, &h_sync));
    CHECK(h_sync != NULL);

    // Unaligned (+1 byte) output buffer write with surrounding sentinels.
    unsigned char raw[sizeof(HANDLE) + 2];
    memset(raw, 0xA5, sizeof(raw));
    CHECK(NtUserGetResizeDCompositionSynchronizationObject(w1, (HANDLE *)(void *)(raw + 1)));
    HANDLE h_sync2 = NULL;
    memcpy(&h_sync2, raw + 1, sizeof(h_sync2));
    CHECK(h_sync2 != NULL && h_sync2 != h_sync);
    CHECK(raw[0] == 0xA5 && raw[sizeof(raw) - 1] == 0xA5);

    // Validate real kernel handle operations on the returned sync handles.
    DWORD hflags = 0xFFFFu;
    CHECK(GetHandleInformation(h_sync, &hflags));
    HANDLE h_dup = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), h_sync,
        GetCurrentProcess(), &h_dup,
        0, FALSE, DUPLICATE_SAME_ACCESS
    ));
    CHECK(h_dup != NULL && h_dup != h_sync);
    CHECK(WaitForSingleObject(h_dup, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(h_dup));
    CHECK(CloseHandle(h_sync2));

    // Re-enabling idempotently preserves the in-flight layout transaction.
    CHECK(NtUserEnableResizeLayoutSynchronization(w1, -1));

    // LayoutCompleted succeeds once, then rejects duplicate completion.
    CHECK(NtUserLayoutCompleted(w1));
    SetLastError(0);
    CHECK(!NtUserLayoutCompleted(w1));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // ConfirmResizeCommit succeeds once, then rejects duplicate commit.
    CHECK(NtUserConfirmResizeCommit(w1));
    CHECK(WaitForSingleObject(h_sync, 0) == WAIT_OBJECT_0);
    SetLastError(0);
    CHECK(!NtUserConfirmResizeCommit(w1));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    CHECK(CloseHandle(h_sync));
    CHECK(!CloseHandle(h_sync));

    // -----------------------------------------------------------------------
    // 5. Direct sync-object retrieval while enabled -> ConfirmResizeCommit
    // -----------------------------------------------------------------------
    HANDLE h_lazy = NULL;
    CHECK(NtUserGetResizeDCompositionSynchronizationObject(w1, &h_lazy));
    CHECK(h_lazy != NULL);
    CHECK(NtUserConfirmResizeCommit(w1));
    CHECK(CloseHandle(h_lazy));

    // -----------------------------------------------------------------------
    // 6. Disable clears pending transaction; DestroyWindow prunes state
    // -----------------------------------------------------------------------
    CHECK(NtUserBeginLayoutUpdate(w1));
    CHECK(NtUserEnableResizeLayoutSynchronization(w1, 0));
    CHECK(!NtUserIsResizeLayoutSynchronizationEnabled(w1));
    SetLastError(0);
    CHECK(!NtUserLayoutCompleted(w1));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    CHECK(NtUserEnableResizeLayoutSynchronization(w1, 1));
    CHECK(NtUserBeginLayoutUpdate(w1));
    CHECK(DestroyWindow(w1));

    SetLastError(0);
    CHECK(!NtUserIsResizeLayoutSynchronizationEnabled(w1));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserConfirmResizeCommit(w1));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    EnableResizeSyncFn enable = (EnableResizeSyncFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2615));
    HwndBoolFn enabled = (HwndBoolFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2617));
    HwndBoolFn begin = (HwndBoolFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2616));
    HwndBoolFn complete = (HwndBoolFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2538));
    HwndBoolFn commit = (HwndBoolFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2621));
    GetResizeSyncObjFn get_sync = (GetResizeSyncObjFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2614));
    CHECK(enable && enabled && begin && complete && commit && get_sync);
    CHECK(enable(w2, 1) && enabled(w2) && begin(w2));
    CHECK(get_sync(w2, &h_sync) && complete(w2) && commit(w2));
    CHECK(CloseHandle(h_sync) && !NtUserConfirmResizeCommit(w2));
    CHECK(enable(w2, 0) && !NtUserIsResizeLayoutSynchronizationEnabled(w2));
    CHECK(DestroyWindow(w2));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_corelayout");
    return 0;
}
