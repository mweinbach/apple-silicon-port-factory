// Win64 guest verification for dwmapi.dll verified shared-surface redirection
// exports: DwmpDxGetWindowSharedSurface (#100) and
// DwmpDxUpdateWindowSharedSurface (#101).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE    ((HRESULT)0x80263003L)
#define DWM_E_ADAPTER_NOT_FOUND                   ((HRESULT)0x80263005L)
#define DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI ((HRESULT)0x00263008L)
#define DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE 0x00000010u

#define DXGI_FORMAT_UNKNOWN         0u
#define DXGI_FORMAT_B8G8R8A8_UNORM  87u
#define DXGI_FORMAT_B8G8R8X8_UNORM  88u

#define QDC_ONLY_ACTIVE_PATHS_LOCAL 0x00000002u

_Static_assert(sizeof(LUID) == 8, "LUID must be 8 bytes");
_Static_assert(sizeof(RECT) == 16, "RECT must be 16 bytes");

typedef HRESULT (WINAPI *GetWindowSharedSurfaceFn)(
    HWND hwnd,
    LUID luid_adapter,
    HMONITOR hmonitor_association,
    DWORD flags,
    UINT32 *fmt_window,
    HANDLE *dx_surface,
    UINT64 *update_id);

typedef HRESULT (WINAPI *UpdateWindowSharedSurfaceFn)(
    HWND hwnd,
    UINT64 update_id,
    DWORD flags,
    HMONITOR hmonitor_association,
    const RECT *prc);

typedef LONG (WINAPI *GetDisplayConfigBufferSizesFn)(UINT32, UINT32 *, UINT32 *);
typedef LONG (WINAPI *QueryDisplayConfigFn)(
    UINT32, UINT32 *, void *, UINT32 *, void *, void *);
typedef HWND (WINAPI *CreateWindowExWFn)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int,
    HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *DestroyWindowFn)(HWND);
typedef BOOL (WINAPI *ValidateRectFn)(HWND, const RECT *);
typedef BOOL (WINAPI *GetUpdateRectFn)(HWND, RECT *, BOOL);
typedef HMONITOR (WINAPI *MonitorFromWindowFn)(HWND, DWORD);

static int query_guest_adapter_luid(HMODULE user32, LUID *out_luid) {
    GetDisplayConfigBufferSizesFn get_sizes =
        (GetDisplayConfigBufferSizesFn)(void *)GetProcAddress(user32, "GetDisplayConfigBufferSizes");
    QueryDisplayConfigFn query_cfg =
        (QueryDisplayConfigFn)(void *)GetProcAddress(user32, "QueryDisplayConfig");
    if (!get_sizes || !query_cfg) return 0;

    UINT32 path_count = 0, mode_count = 0;
    if (get_sizes(QDC_ONLY_ACTIVE_PATHS_LOCAL, &path_count, &mode_count) != ERROR_SUCCESS) {
        return 0;
    }
    if (path_count == 0 || path_count > 64 || mode_count > 256) return 0;

    // DISPLAYCONFIG_PATH_INFO is 72 bytes; sourceInfo.adapterId sits at offset 0.
    BYTE paths[64 * 72];
    BYTE modes[256 * 64];
    memset(paths, 0, sizeof(paths));
    memset(modes, 0, sizeof(modes));
    if (query_cfg(QDC_ONLY_ACTIVE_PATHS_LOCAL, &path_count, paths, &mode_count, modes, NULL)
        != ERROR_SUCCESS || path_count == 0) {
        return 0;
    }
    memcpy(out_luid, paths, sizeof(LUID));
    return (out_luid->LowPart != 0 || out_luid->HighPart != 0);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    CHECK(dwm && u32 && is_port_builtin(dwm));

    GetWindowSharedSurfaceFn get_by_name =
        (GetWindowSharedSurfaceFn)(void *)GetProcAddress(dwm, "DwmpDxGetWindowSharedSurface");
    GetWindowSharedSurfaceFn get_by_ord =
        (GetWindowSharedSurfaceFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(100));
    UpdateWindowSharedSurfaceFn upd_by_name =
        (UpdateWindowSharedSurfaceFn)(void *)GetProcAddress(dwm, "DwmpDxUpdateWindowSharedSurface");
    UpdateWindowSharedSurfaceFn upd_by_ord =
        (UpdateWindowSharedSurfaceFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(101));
    CHECK(get_by_name && get_by_name == get_by_ord);
    CHECK(upd_by_name && upd_by_name == upd_by_ord);

    CreateWindowExWFn create_win =
        (CreateWindowExWFn)(void *)GetProcAddress(u32, "CreateWindowExW");
    DestroyWindowFn destroy_win =
        (DestroyWindowFn)(void *)GetProcAddress(u32, "DestroyWindow");
    ValidateRectFn validate_rect =
        (ValidateRectFn)(void *)GetProcAddress(u32, "ValidateRect");
    GetUpdateRectFn get_update_rect =
        (GetUpdateRectFn)(void *)GetProcAddress(u32, "GetUpdateRect");
    MonitorFromWindowFn monitor_from_win =
        (MonitorFromWindowFn)(void *)GetProcAddress(u32, "MonitorFromWindow");
    CHECK(create_win && destroy_win && validate_rect && get_update_rect && monitor_from_win);

    LUID luid = {0, 0};
    CHECK(query_guest_adapter_luid(u32, &luid));
    LUID wrong_luid = { luid.LowPart ^ 1u, luid.HighPart };
    LUID zero_luid = { 0, 0 };

    HWND win_a = create_win(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE,
                            20, 30, 100, 80, NULL, NULL, NULL, NULL);
    HWND win_b = create_win(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE,
                            140, 30, 60, 50, NULL, NULL, NULL, NULL);
    HWND hidden = create_win(0, L"STATIC", NULL, WS_POPUP,
                             0, 0, 40, 40, NULL, NULL, NULL, NULL);
    HWND child = create_win(0, L"STATIC", NULL, WS_CHILD | WS_VISIBLE,
                            4, 4, 20, 20, win_a, NULL, NULL, NULL);
    CHECK(win_a && win_b && hidden && child);

    HMONITOR hmon = monitor_from_win(win_a, MONITOR_DEFAULTTONEAREST);
    CHECK(hmon != NULL);
    CHECK(validate_rect(win_a, NULL));

    // Unaligned output buffer with sentinel guard bytes.
    BYTE out_buf[32];
    memset(out_buf, 0x5a, sizeof(out_buf));
    UINT32 *p_fmt = (UINT32 *)(void *)(out_buf + 1);
    HANDLE *p_surf = (HANDLE *)(void *)(out_buf + 7);
    UINT64 *p_uid = (UINT64 *)(void *)(out_buf + 17);

    UINT32 init_fmt = DXGI_FORMAT_UNKNOWN;
    HANDLE init_surf = (HANDLE)(uintptr_t)0x1234;
    UINT64 init_uid = 0xfeedfaceULL;
    memcpy(p_fmt, &init_fmt, sizeof(init_fmt));
    memcpy(p_surf, &init_surf, sizeof(init_surf));
    memcpy(p_uid, &init_uid, sizeof(init_uid));

    BYTE snapshot[sizeof(out_buf)];
    memcpy(snapshot, out_buf, sizeof(out_buf));

    SetLastError(0x13572468u);

    // Negative parameter, pointer, overlap, flag, monitor, format, HWND, and LUID checks.
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      NULL, p_surf, p_uid) == E_INVALIDARG);
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, NULL, p_uid) == E_INVALIDARG);
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, NULL) == E_INVALIDARG);
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, (HANDLE *)(void *)(out_buf + 3), p_uid) == E_INVALIDARG);
    CHECK(get_by_name(win_a, luid, NULL, 0x20u, p_fmt, p_surf, p_uid) == E_INVALIDARG);
    CHECK(get_by_name(win_a, luid, (HMONITOR)(uintptr_t)0xdead,
                      DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == E_INVALIDARG);
    CHECK(get_by_name(NULL, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == E_HANDLE);
    CHECK(get_by_name(child, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == E_HANDLE);
    CHECK(get_by_name(win_a, wrong_luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == DWM_E_ADAPTER_NOT_FOUND);
    CHECK(get_by_name(win_a, zero_luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == DWM_E_ADAPTER_NOT_FOUND);
    CHECK(get_by_name(win_a, luid, NULL, 0u, p_fmt, p_surf, p_uid)
          == DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE);
    CHECK(get_by_name(hidden, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == DWM_E_NO_REDIRECTION_SURFACE_AVAILABLE);
    CHECK(memcmp(out_buf, snapshot, sizeof(out_buf)) == 0);

    UINT32 bad_fmt = 999u;
    memcpy(p_fmt, &bad_fmt, sizeof(bad_fmt));
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == E_INVALIDARG);
    memcpy(p_fmt, &init_fmt, sizeof(init_fmt));

    // Positive acquisition: returns GDI redirection surface success, BGRA8 format, NULL DX handle,
    // and non-zero monotonic update ID.
    SetLastError(0x13572468u);
    CHECK(get_by_ord(win_a, luid, hmon, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                     p_fmt, p_surf, p_uid) == DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI);
    CHECK(GetLastError() == 0x13572468u);
    CHECK(out_buf[0] == 0x5a && out_buf[5] == 0x5a && out_buf[6] == 0x5a &&
          out_buf[15] == 0x5a && out_buf[16] == 0x5a && out_buf[25] == 0x5a);

    UINT32 got_fmt = 0;
    HANDLE got_surf = (HANDLE)(uintptr_t)1;
    UINT64 id1 = 0;
    memcpy(&got_fmt, p_fmt, sizeof(got_fmt));
    memcpy(&got_surf, p_surf, sizeof(got_surf));
    memcpy(&id1, p_uid, sizeof(id1));
    CHECK(got_fmt == DXGI_FORMAT_B8G8R8A8_UNORM);
    CHECK(got_surf == NULL);
    CHECK(id1 != 0);

    // Negative update checks before consuming id1.
    RECT inverted = { 20, 20, 10, 30 };
    CHECK(upd_by_name(win_a, id1, 1u, NULL, NULL) == E_INVALIDARG);
    CHECK(upd_by_name(win_a, id1, 0u, (HMONITOR)(uintptr_t)0xdead, NULL) == E_INVALIDARG);
    CHECK(upd_by_name(win_a, 0ULL, 0u, NULL, NULL) == E_INVALIDARG);
    CHECK(upd_by_name(win_a, id1 + 77ULL, 0u, NULL, NULL) == E_INVALIDARG);
    CHECK(upd_by_name(win_b, id1, 0u, NULL, NULL) == E_INVALIDARG);
    CHECK(upd_by_name(child, id1, 0u, NULL, NULL) == E_HANDLE);
    CHECK(upd_by_name(NULL, id1, 0u, NULL, NULL) == E_HANDLE);
    CHECK(upd_by_name(win_a, id1, 0u, NULL, &inverted) == E_INVALIDARG);

    // Positive update with unaligned dirty RECT invalidates the guest window's update region.
    RECT dirty = {0, 0, 0, 0};
    CHECK(!get_update_rect(win_a, &dirty, FALSE));

    BYTE rc_buf[20];
    memset(rc_buf, 0x3c, sizeof(rc_buf));
    RECT req_dirty = { 5, 7, 35, 29 };
    memcpy(rc_buf + 1, &req_dirty, sizeof(req_dirty));
    SetLastError(0x13572468u);
    CHECK(upd_by_ord(win_a, id1, 0u, hmon, (const RECT *)(void *)(rc_buf + 1)) == S_OK);
    CHECK(GetLastError() == 0x13572468u);
    CHECK(rc_buf[0] == 0x3c && rc_buf[17] == 0x3c);

    CHECK(get_update_rect(win_a, &dirty, FALSE));
    CHECK(dirty.left == 5 && dirty.top == 7 && dirty.right == 35 && dirty.bottom == 29);

    // Replaying consumed id1 fails.
    CHECK(upd_by_name(win_a, id1, 0u, hmon, NULL) == E_INVALIDARG);

    // Clear dirty rect, request B8G8R8X8_UNORM, and commit NULL rect (no region invalidated).
    CHECK(validate_rect(win_a, NULL));
    CHECK(!get_update_rect(win_a, &dirty, FALSE));

    UINT32 req_x8 = DXGI_FORMAT_B8G8R8X8_UNORM;
    memcpy(p_fmt, &req_x8, sizeof(req_x8));
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI);
    UINT64 id2 = 0;
    memcpy(&got_fmt, p_fmt, sizeof(got_fmt));
    memcpy(&id2, p_uid, sizeof(id2));
    CHECK(got_fmt == DXGI_FORMAT_B8G8R8X8_UNORM && id2 > id1);
    CHECK(upd_by_name(win_a, id2, 0u, NULL, NULL) == S_OK);
    CHECK(!get_update_rect(win_a, &dirty, FALSE));

    // Re-acquiring supersedes the prior pending token.
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI);
    UINT64 stale_id = 0;
    memcpy(&stale_id, p_uid, sizeof(stale_id));
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI);
    UINT64 fresh_id = 0;
    memcpy(&fresh_id, p_uid, sizeof(fresh_id));
    CHECK(fresh_id > stale_id);
    CHECK(upd_by_name(win_a, stale_id, 0u, NULL, NULL) == E_INVALIDARG);
    CHECK(upd_by_name(win_a, fresh_id, 0u, NULL, NULL) == S_OK);

    // Teardown clears tracked surface state and preserves LastError across DWM calls.
    SetLastError(0x13572468u);
    CHECK(get_by_name(win_a, luid, NULL, DWM_REDIRECTION_FLAG_SUPPORT_PRESENT_TO_GDI_SURFACE,
                      p_fmt, p_surf, p_uid) == DWM_S_GDI_REDIRECTION_SURFACE_BLT_VIA_GDI);
    UINT64 torn_id = 0;
    memcpy(&torn_id, p_uid, sizeof(torn_id));
    CHECK(GetLastError() == 0x13572468u);

    CHECK(destroy_win(child));
    CHECK(destroy_win(hidden));
    CHECK(destroy_win(win_b));
    CHECK(destroy_win(win_a));
    CHECK(upd_by_name(win_a, torn_id, 0u, NULL, NULL) == E_HANDLE);

    puts("PASS zero_dwmextra");
    return 0;
}
