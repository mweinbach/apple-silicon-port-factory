// Verified Win64 dynamic guest test for win32u cursor, display device-name,
// pointer HIMETRIC scale, and WOW desktop-resolution syscalls backed by
// win32u/cursor66.rs:
// - win32u!NtUserGetRequiredCursorSizes
// - win32u!NtUserGetHDevName
// - win32u!NtUserGetHimetricScaleFactorFromPixelLocation
// - win32u!NtUserResolveDesktopForWOW
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS               ((NTSTATUS)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL          ((NTSTATUS)0xC0000001L)
#define NT_STATUS_ACCESS_DENIED         ((NTSTATUS)0xC0000022L)
#define NT_STATUS_OBJECT_NAME_INVALID   ((NTSTATUS)0xC0000033L)
#define NT_STATUS_OBJECT_NAME_NOT_FOUND ((NTSTATUS)0xC0000034L)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_CURSOR_HANDLE
#define ERROR_INVALID_CURSOR_HANDLE 1402u
#endif
#ifndef ERROR_INVALID_MONITOR_HANDLE
#define ERROR_INVALID_MONITOR_HANDLE 1461u
#endif
#ifndef MONITOR_DEFAULTTOPRIMARY
#define MONITOR_DEFAULTTOPRIMARY 1u
#endif
#ifndef MAXIMUM_ALLOWED
#define MAXIMUM_ALLOWED 0x02000000u
#endif

#define DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE ((UINT)-4)

typedef struct {
    UINT32 required;
    UINT32 size;
} REQUIRED_CURSOR_SIZE;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    UINT32 _pad;
    WCHAR *Buffer;
} GUEST_UNICODE_STRING;

typedef struct {
    DWORD cbSize;
    RECT rcMonitor;
    RECT rcWork;
    DWORD dwFlags;
    WCHAR szDevice[32];
} GUEST_MONITORINFOEXW;

typedef BOOL     (WINAPI *GetReqCursorSizesFn)(HCURSOR, void *);
typedef BOOL     (WINAPI *GetHDevNameFn)(HMONITOR, WCHAR *);
typedef BOOL     (WINAPI *GetHimetricScaleFn)(HANDLE, POINT, UINT32 *, UINT32 *);
typedef NTSTATUS (WINAPI *ResolveDesktopWowFn)(GUEST_UNICODE_STRING *);

typedef HCURSOR  (WINAPI *LoadCursorWFn)(HINSTANCE, LPCWSTR);
typedef HMONITOR (WINAPI *MonFromPointFn)(POINT, DWORD);
typedef BOOL     (WINAPI *GetMonInfoWFn)(HMONITOR, void *);
typedef BOOL     (WINAPI *NtGetDpiForMonFn)(HMONITOR, ULONG, UINT *, UINT *);
typedef LONG     (WINAPI *DisplayConfigSetFn)(const void *);
typedef HANDLE   (WINAPI *SetThreadDpiCtxFn)(HANDLE);
typedef HDESK    (WINAPI *CreateDesktopWFn)(LPCWSTR, LPCWSTR, void *, DWORD, ACCESS_MASK, void *);
typedef BOOL     (WINAPI *CloseDesktopFn)(HDESK);

static size_t dpi_to_bucket(UINT dpi) {
    if (dpi < 144u) return 0u;
    if (dpi < 192u) return 1u;
    if (dpi < 288u) return 2u;
    if (dpi < 384u) return 3u;
    return 4u;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserGetRequiredCursorSizes, GetReqCursorSizesFn);
    BIND(w32u, NtUserGetHDevName, GetHDevNameFn);
    BIND(w32u, NtUserGetHimetricScaleFactorFromPixelLocation, GetHimetricScaleFn);
    BIND(w32u, NtUserResolveDesktopForWOW, ResolveDesktopWowFn);

    BIND(u32, LoadCursorW, LoadCursorWFn);
    BIND(u32, MonitorFromPoint, MonFromPointFn);
    BIND(u32, GetMonitorInfoW, GetMonInfoWFn);
    BIND(w32u, NtUserGetDpiForMonitor, NtGetDpiForMonFn);
    BIND(u32, DisplayConfigSetDeviceInfo, DisplayConfigSetFn);
    BIND(u32, SetThreadDpiAwarenessContext, SetThreadDpiCtxFn);
    BIND(u32, CreateDesktopW, CreateDesktopWFn);
    BIND(u32, CloseDesktop, CloseDesktopFn);

    // Read-only guard page for access-violation checks.
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

    POINT origin = { 0, 0 };
    HMONITOR hmon = MonitorFromPoint(origin, MONITOR_DEFAULTTOPRIMARY);
    CHECK(hmon != NULL);

    UINT mon_dx = 96u, mon_dy = 96u;
    CHECK(NtUserGetDpiForMonitor(hmon, 0u, &mon_dx, &mon_dy));
    CHECK(mon_dx >= 96u && mon_dy >= 96u);

    // ------------------------------------------------------------------
    // 1. NtUserGetRequiredCursorSizes
    // ------------------------------------------------------------------
    HCURSOR hcur = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
    CHECK(hcur != NULL);

    REQUIRED_CURSOR_SIZE sizes[5];
    memset(sizes, 0x5A, sizeof(sizes));

    // Invalid handles set ERROR_INVALID_CURSOR_HANDLE (1402).
    SetLastError(0);
    CHECK(!NtUserGetRequiredCursorSizes(NULL, sizes));
    CHECK(GetLastError() == ERROR_INVALID_CURSOR_HANDLE);
    SetLastError(0);
    CHECK(!NtUserGetRequiredCursorSizes((HCURSOR)(uintptr_t)0x00099990u, sizes));
    CHECK(GetLastError() == ERROR_INVALID_CURSOR_HANDLE);

    // Valid call fills 5 { required, size } entries for [32, 48, 64, 96, 128].
    static const UINT32 expected_px[5] = { 32u, 48u, 64u, 96u, 128u };
    SetLastError(0x1357u);
    CHECK(NtUserGetRequiredCursorSizes(hcur, sizes));
    CHECK(GetLastError() == 0x1357u);
    for (size_t i = 0; i < 5; i++) {
        CHECK(sizes[i].required == 0u || sizes[i].required == 1u);
        CHECK(sizes[i].size == expected_px[i]);
    }
    CHECK(sizes[dpi_to_bucket(mon_dx)].required == 1u);

    // Live CCD DPI override updates required cursor-size bucket dynamically.
    {
        uint32_t pkt[6];
        memset(pkt, 0, sizeof(pkt));
        pkt[0] = DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE;
        pkt[1] = (uint32_t)sizeof(pkt);
        pkt[4] = 0u;
        pkt[5] = 2u; // +2 steps
        if (DisplayConfigSetDeviceInfo(pkt) == 0) {
            UINT new_dx = 0u, new_dy = 0u;
            CHECK(NtUserGetDpiForMonitor(hmon, 0u, &new_dx, &new_dy));
            REQUIRED_CURSOR_SIZE over_sizes[5];
            memset(over_sizes, 0xA5, sizeof(over_sizes));
            CHECK(NtUserGetRequiredCursorSizes(hcur, over_sizes));
            CHECK(over_sizes[dpi_to_bucket(new_dx)].required == 1u);
            pkt[5] = 0u;
            CHECK(DisplayConfigSetDeviceInfo(pkt) == 0);
        }
    }

    // NULL, misaligned, and read-only buffers fail without clobbering LastError.
    SetLastError(0x2468u);
    CHECK(!NtUserGetRequiredCursorSizes(hcur, NULL));
    CHECK(GetLastError() == 0x2468u);

    unsigned char unaligned_cur[sizeof(sizes) + 4];
    unsigned char *mis_cur = (((uintptr_t)unaligned_cur & 3u) == 0u)
        ? (unaligned_cur + 2)
        : unaligned_cur;
    SetLastError(0x2468u);
    CHECK(!NtUserGetRequiredCursorSizes(hcur, mis_cur));
    CHECK(GetLastError() == 0x2468u);

    SetLastError(0x2468u);
    CHECK(!NtUserGetRequiredCursorSizes(hcur, ro_page));
    CHECK(GetLastError() == 0x2468u);

    // ------------------------------------------------------------------
    // 2. NtUserGetHDevName
    // ------------------------------------------------------------------
    GUEST_MONITORINFOEXW mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = (DWORD)sizeof(mi);
    CHECK(GetMonitorInfoW(hmon, &mi));
    CHECK(wcsncmp(mi.szDevice, L"\\\\.\\DISPLAY", 11) == 0);

    uint32_t dev_aligned[16];
    for (size_t i = 0; i < 16; i++) dev_aligned[i] = 0xBEEFBEEFu;
    WCHAR *dev_out = (WCHAR *)(void *)dev_aligned;
    CHECK(NtUserGetHDevName(hmon, dev_out));
    CHECK(wcscmp(dev_out, mi.szDevice) == 0);
    size_t dev_len = wcslen(dev_out);
    CHECK(dev_len > 0u && dev_len < 31u);
    CHECK(dev_out[dev_len] == 0);
    CHECK(dev_out[dev_len + 1] == 0xBEEFu);

    // Invalid HMONITOR sets ERROR_INVALID_MONITOR_HANDLE (1461).
    SetLastError(0);
    CHECK(!NtUserGetHDevName(NULL, dev_out));
    CHECK(GetLastError() == ERROR_INVALID_MONITOR_HANDLE);
    SetLastError(0);
    CHECK(!NtUserGetHDevName((HMONITOR)(uintptr_t)0x10009990u, dev_out));
    CHECK(GetLastError() == ERROR_INVALID_MONITOR_HANDLE);

    // NULL, 2-byte-only aligned (misaligned for 4-byte check), and read-only
    // buffer set ERROR_NOACCESS (998).
    SetLastError(0);
    CHECK(!NtUserGetHDevName(hmon, NULL));
    CHECK(GetLastError() == ERROR_NOACCESS);

    WCHAR wide_pad[34];
    WCHAR *mis_dev = (((uintptr_t)wide_pad & 3u) == 0u) ? (wide_pad + 1) : wide_pad;
    SetLastError(0);
    CHECK(!NtUserGetHDevName(hmon, mis_dev));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(!NtUserGetHDevName(hmon, (WCHAR *)ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // ------------------------------------------------------------------
    // 3. NtUserGetHimetricScaleFactorFromPixelLocation
    // ------------------------------------------------------------------
    HANDLE saved_ctx = SetThreadDpiAwarenessContext((HANDLE)(intptr_t)-4);
    CHECK(saved_ctx != NULL);

    UINT32 sx = 0u, sy = 0u;
    CHECK(NtUserGetHimetricScaleFactorFromPixelLocation(INVALID_HANDLE_VALUE, origin, &sx, &sy));
    CHECK(sx == 1u && sy == 1u);

    // Invalid parameters set ERROR_INVALID_PARAMETER (87).
    SetLastError(0);
    CHECK(!NtUserGetHimetricScaleFactorFromPixelLocation(NULL, origin, &sx, &sy));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!NtUserGetHimetricScaleFactorFromPixelLocation((HANDLE)(uintptr_t)0x1234u, origin, &sx, &sy));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!NtUserGetHimetricScaleFactorFromPixelLocation(INVALID_HANDLE_VALUE, origin, NULL, &sy));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!NtUserGetHimetricScaleFactorFromPixelLocation(INVALID_HANDLE_VALUE, origin, &sx, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Read-only output pointer sets ERROR_NOACCESS (998).
    SetLastError(0);
    CHECK(!NtUserGetHimetricScaleFactorFromPixelLocation(
        INVALID_HANDLE_VALUE, origin, (UINT32 *)ro_page, &sy));
    CHECK(GetLastError() == ERROR_NOACCESS);

    CHECK(SetThreadDpiAwarenessContext(saved_ctx) != NULL);

    // ------------------------------------------------------------------
    // 4. NtUserResolveDesktopForWOW
    // ------------------------------------------------------------------
    WCHAR desk_buf[64];
    GUEST_UNICODE_STRING us;

    // Empty string -> "WinSta0\\Default" while preserving LastError.
    for (size_t i = 0; i < 64; i++) desk_buf[i] = 0x5A5Au;
    us.Length = 0;
    us.MaximumLength = (USHORT)sizeof(desk_buf);
    us._pad = 0;
    us.Buffer = desk_buf;
    SetLastError(0x369Cu);
    CHECK(NtUserResolveDesktopForWOW(&us) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x369Cu);
    CHECK(us.Length == 30u);
    CHECK(us.MaximumLength == (USHORT)sizeof(desk_buf));
    CHECK(us.Buffer == desk_buf);
    CHECK(wcsncmp(desk_buf, L"WinSta0\\Default", 15) == 0);
    CHECK(desk_buf[15] == 0);

    // Desktop-only input resolves under WinSta0.
    memcpy(desk_buf, L"Default", 7 * sizeof(WCHAR));
    us.Length = 14u;
    CHECK(NtUserResolveDesktopForWOW(&us) == NT_STATUS_SUCCESS);
    CHECK(us.Length == 30u);
    CHECK(wcsncmp(desk_buf, L"WinSta0\\Default", 15) == 0);

    // Case-insensitive explicit station\desktop preserves caller spelling.
    memcpy(desk_buf, L"winsta0\\default", 15 * sizeof(WCHAR));
    us.Length = 30u;
    CHECK(NtUserResolveDesktopForWOW(&us) == NT_STATUS_SUCCESS);
    CHECK(us.Length == 30u);
    CHECK(wcsncmp(desk_buf, L"winsta0\\default", 15) == 0);

    // Live custom desktop resolves while open and fails once closed.
    HDESK custom = CreateDesktopW(L"ZeroCursor66Desk", NULL, NULL, 0, MAXIMUM_ALLOWED, NULL);
    CHECK(custom != NULL);
    memcpy(desk_buf, L"ZeroCursor66Desk", 16 * sizeof(WCHAR));
    us.Length = 32u;
    CHECK(NtUserResolveDesktopForWOW(&us) == NT_STATUS_SUCCESS);
    CHECK(us.Length == 48u);
    CHECK(wcsncmp(desk_buf, L"WinSta0\\ZeroCursor66Desk", 24) == 0);
    CHECK(CloseDesktop(custom));

    memcpy(desk_buf, L"ZeroCursor66Desk", 16 * sizeof(WCHAR));
    us.Length = 32u;
    CHECK(NtUserResolveDesktopForWOW(&us) == NT_STATUS_OBJECT_NAME_NOT_FOUND);

    // Missing station -> STATUS_ACCESS_DENIED; empty desktop -> STATUS_OBJECT_NAME_INVALID.
    memcpy(desk_buf, L"NoSuchSta66\\Default", 19 * sizeof(WCHAR));
    us.Length = 38u;
    CHECK(NtUserResolveDesktopForWOW(&us) == NT_STATUS_ACCESS_DENIED);

    memcpy(desk_buf, L"WinSta0\\", 8 * sizeof(WCHAR));
    us.Length = 16u;
    CHECK(NtUserResolveDesktopForWOW(&us) == NT_STATUS_OBJECT_NAME_INVALID);

    // Truncated MaximumLength copies prefix without overflowing guard words.
    WCHAR small_buf[12];
    for (size_t i = 0; i < 12; i++) small_buf[i] = 0x7777u;
    GUEST_UNICODE_STRING short_us = { 0, 16, 0, small_buf };
    CHECK(NtUserResolveDesktopForWOW(&short_us) == NT_STATUS_SUCCESS);
    CHECK(short_us.Length == 16u);
    CHECK(wcsncmp(small_buf, L"WinSta0\\", 8) == 0);
    CHECK(small_buf[8] == 0x7777u);

    // Bad descriptors and read-only/misaligned buffers return STATUS_UNSUCCESSFUL.
    CHECK(NtUserResolveDesktopForWOW(NULL) == NT_STATUS_UNSUCCESSFUL);
    GUEST_UNICODE_STRING bad_zero = { 0, 0, 0, desk_buf };
    CHECK(NtUserResolveDesktopForWOW(&bad_zero) == NT_STATUS_UNSUCCESSFUL);
    GUEST_UNICODE_STRING bad_odd = { 3, 64, 0, desk_buf };
    CHECK(NtUserResolveDesktopForWOW(&bad_odd) == NT_STATUS_UNSUCCESSFUL);
    GUEST_UNICODE_STRING bad_len = { 40, 32, 0, desk_buf };
    CHECK(NtUserResolveDesktopForWOW(&bad_len) == NT_STATUS_UNSUCCESSFUL);
    unsigned char odd_raw[64];
    GUEST_UNICODE_STRING bad_align = { 0, 32, 0, (WCHAR *)((uintptr_t)odd_raw | 1u) };
    CHECK(NtUserResolveDesktopForWOW(&bad_align) == NT_STATUS_UNSUCCESSFUL);
    GUEST_UNICODE_STRING bad_ro = { 0, 64, 0, (WCHAR *)ro_page };
    CHECK(NtUserResolveDesktopForWOW(&bad_ro) == NT_STATUS_UNSUCCESSFUL);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    puts("PASS zero_cursor66");
    return 0;
}
