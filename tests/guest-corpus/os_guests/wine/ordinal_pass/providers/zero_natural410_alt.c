// Alternate Win64 test DLL for zero_natural410.c:
//   - Exports DefaultInputHandler returning a distinct 64-bit sentinel LRESULT
//     (0x410A1700DEADBEEFLL) to verify:
//       1) Cached registration ignores later HKLM NaturalInputHandler repoints
//          (this DLL is never loaded after primary registration succeeds).
//       2) Lazy initialization via DefWindowProcW(WM_GESTURE) loads this DLL
//          when #2518 has not been called yet (RVA 0x12209 -> 0x4cdb4 -> 0x4ce84).
#define _WIN32_WINNT 0x0A00
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>

#define N410_ALT_RET ((LRESULT)0x410A1700DEADBEEFLL)

static volatile LONG g_attach_count = 0;
static volatile LONG g_detach_count = 0;
static volatile LONG g_call_count = 0;
static HWND g_last_hwnd = NULL;
static UINT g_last_msg = 0;
static WPARAM g_last_wparam = 0;
static LPARAM g_last_lparam = 0;

BOOL WINAPI DllMain(HINSTANCE hinst, DWORD reason, LPVOID reserved) {
    (void)hinst;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        InterlockedIncrement(&g_attach_count);
    } else if (reason == DLL_PROCESS_DETACH) {
        InterlockedIncrement(&g_detach_count);
    }
    return TRUE;
}

__declspec(dllexport) LRESULT WINAPI DefaultInputHandler(
    HWND hwnd,
    UINT msg,
    WPARAM wparam,
    LPARAM lparam
) {
    InterlockedIncrement(&g_call_count);
    g_last_hwnd = hwnd;
    g_last_msg = msg;
    g_last_wparam = wparam;
    g_last_lparam = lparam;
    return N410_ALT_RET;
}

__declspec(dllexport) LONG WINAPI Natural410AltAttachCount(void) {
    return InterlockedCompareExchange(&g_attach_count, 0, 0);
}

__declspec(dllexport) LONG WINAPI Natural410AltCallCount(void) {
    return InterlockedCompareExchange(&g_call_count, 0, 0);
}

__declspec(dllexport) HWND WINAPI Natural410AltLastHwnd(void) {
    return g_last_hwnd;
}

__declspec(dllexport) UINT WINAPI Natural410AltLastMsg(void) {
    return g_last_msg;
}

__declspec(dllexport) WPARAM WINAPI Natural410AltLastWParam(void) {
    return g_last_wparam;
}

__declspec(dllexport) LPARAM WINAPI Natural410AltLastLParam(void) {
    return g_last_lparam;
}
