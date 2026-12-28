// Win64 guest exercising NtDCompositionEnableMMCSS in win32u.dll and its
// shared guest scheduling opt-in with DwmEnableMMCSS, DwmFlush, and
// NtDCompositionWaitForCompositorClock.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_TIMEOUT           ((NTSTATUS)0x00000102L)
#define NT_STATUS_INVALID_HANDLE    ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)

typedef NTSTATUS (WINAPI *PFN_NtDCompositionEnableMMCSS)(LONG enable);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionWaitForCompositorClock)(
    UINT count, const HANDLE *objects, DWORD timeout_ms);
typedef HRESULT (WINAPI *PFN_DwmEnableMMCSS)(BOOL enable);
typedef HRESULT (WINAPI *PFN_DwmFlush)(void);

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE dwmapi = LoadLibraryW(L"dwmapi.dll");
    HMODULE dcomp  = LoadLibraryW(L"dcomp.dll");
    CHECK(win32u && dwmapi && dcomp);

    BIND(win32u, NtDCompositionEnableMMCSS, PFN_NtDCompositionEnableMMCSS);
    BIND(win32u, NtDCompositionWaitForCompositorClock, PFN_NtDCompositionWaitForCompositorClock);
    BIND(dwmapi, DwmEnableMMCSS, PFN_DwmEnableMMCSS);
    BIND(dwmapi, DwmFlush, PFN_DwmFlush);

    PFN_DwmEnableMMCSS pDcompEnableMMCSS =
        (PFN_DwmEnableMMCSS)(void *)GetProcAddress(dcomp, "DwmEnableMMCSS");
    CHECK(pDcompEnableMMCSS != NULL);

    // NtDCompositionEnableMMCSS must preserve Win32 LastError across toggles.
    SetLastError(0x13572468);
    CHECK(pNtDCompositionEnableMMCSS(FALSE) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x13572468);
    CHECK(pDwmFlush() == S_OK);
    CHECK(pNtDCompositionWaitForCompositorClock(0, NULL, 0) == NT_STATUS_TIMEOUT);

    // Enable via win32u syscall and exercise pacing waits while active.
    CHECK(pNtDCompositionEnableMMCSS(TRUE) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x13572468);
    CHECK(pDwmFlush() == S_OK);
    CHECK(pNtDCompositionWaitForCompositorClock(0, NULL, INFINITE) == NT_STATUS_SUCCESS);

    // Non-1 nonzero LONG values (including negative) are treated as TRUE.
    CHECK(pNtDCompositionEnableMMCSS(2) == NT_STATUS_SUCCESS);
    CHECK(pNtDCompositionEnableMMCSS(-1) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x13572468);

    // Exercise unaligned handle array + signaled/auto-reset + negative checks
    // while MMCSS scheduling is enabled via NtDCompositionEnableMMCSS.
    HANDLE ev = CreateEventW(NULL, FALSE, TRUE, NULL);
    CHECK(ev != NULL);
    BYTE guard[sizeof(HANDLE) + 2];
    memset(guard, 0xA5, sizeof(guard));
    memcpy(guard + 1, &ev, sizeof(HANDLE));

    CHECK(pNtDCompositionWaitForCompositorClock(1, (const HANDLE *)(guard + 1), 0) == 0);
    CHECK(pNtDCompositionWaitForCompositorClock(1, (const HANDLE *)(guard + 1), 0) == NT_STATUS_TIMEOUT);
    CHECK(pNtDCompositionWaitForCompositorClock(64, (const HANDLE *)(guard + 1), 0) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtDCompositionWaitForCompositorClock(1, NULL, 0) == NT_STATUS_INVALID_PARAMETER);

    HANDLE bad = NULL;
    memcpy(guard + 1, &bad, sizeof(HANDLE));
    CHECK(pNtDCompositionWaitForCompositorClock(1, (const HANDLE *)(guard + 1), 0) == NT_STATUS_INVALID_HANDLE);
    CHECK(guard[0] == 0xA5 && guard[sizeof(guard) - 1] == 0xA5);
    CHECK(CloseHandle(ev));

    // Cross-provider interop: disable via dwmapi, re-enable via dcomp, disable via win32u.
    CHECK(pDwmEnableMMCSS(FALSE) == S_OK);
    CHECK(pDcompEnableMMCSS(TRUE) == S_OK);
    CHECK(pDwmFlush() == S_OK);
    SetLastError(0x76543210);
    CHECK(pNtDCompositionEnableMMCSS(FALSE) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x76543210);

    puts("PASS composition_local");
    return 0;
}
