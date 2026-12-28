#undef _WIN32_WINNT
#include "check.h"
#include <winnetwk.h>

#define TEST_WNTYPE_DRIVE 1u
#define TEST_WNTYPE_FILE  2u
#define TEST_WNPS_FILE    0u
#define TEST_WNPS_DIR     1u
#define TEST_WNPS_MULT    2u

#define BIND(symbol, ...)                                                          \
    DWORD(WINAPI *p_##symbol)(__VA_ARGS__) = (void *)GetProcAddress(mpr, #symbol); \
    CHECK(p_##symbol != NULL)

static BOOL map_remembered(
    DWORD(WINAPI *add_conn)(LPNETRESOURCEW, LPCWSTR, LPCWSTR, DWORD),
    WCHAR *local,
    WCHAR *remote
) {
    NETRESOURCEW nr;
    memset(&nr, 0, sizeof(nr));
    nr.dwType = RESOURCETYPE_DISK;
    nr.lpLocalName = local;
    nr.lpRemoteName = remote;
    return add_conn(&nr, NULL, NULL, CONNECT_UPDATE_PROFILE) == NO_ERROR;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(mpr && is_port_builtin(mpr));

    BIND(WNetRestoreConnection, HWND, LPCWSTR);
    BIND(WNetRestoreConnectionA, HWND, LPCSTR);
    BIND(WNetRestoreConnectionW, HWND, LPCWSTR);
    BIND(WNetGetPropertyTextA, DWORD, DWORD, LPSTR, LPSTR, DWORD, DWORD);
    BIND(WNetFMXGetPermCaps, LPWSTR);
    BIND(WNetAddConnection2W, LPNETRESOURCEW, LPCWSTR, LPCWSTR, DWORD);
    BIND(WNetCancelConnectionW, LPCWSTR, BOOL);
    BIND(WNetCancelConnection2W, LPCWSTR, DWORD, BOOL);
    BIND(WNetGetConnectionW, LPCWSTR, LPWSTR, LPDWORD);

    WCHAR drv_v[] = L"V:";
    WCHAR drv_u[] = L"U:";
    WCHAR share_a[] = L"\\\\filesrv\\alpha";
    WCHAR share_b[] = L"\\\\filesrv\\beta";
    CHECK(map_remembered(p_WNetAddConnection2W, drv_v, share_a));
    CHECK(map_remembered(p_WNetAddConnection2W, drv_u, share_b));

    /* Disconnect active mappings while retaining remembered entries. */
    CHECK(p_WNetCancelConnectionW(drv_v, TRUE) == NO_ERROR);
    CHECK(p_WNetCancelConnectionW(drv_u, TRUE) == NO_ERROR);

    WCHAR remote_buf[64];
    DWORD remote_cap = 64;
    CHECK(p_WNetGetConnectionW(drv_v, remote_buf, &remote_cap) == ERROR_CONNECTION_UNAVAIL);
    remote_cap = 64;
    CHECK(p_WNetGetConnectionW(drv_u, remote_buf, &remote_cap) == ERROR_CONNECTION_UNAVAIL);

    /* WNetRestoreConnection error cases. */
    CHECK(p_WNetRestoreConnection(NULL, L"") == ERROR_BAD_DEVICE);
    CHECK(GetLastError() == ERROR_BAD_DEVICE);
    CHECK(p_WNetRestoreConnection(NULL, L"Q:") == ERROR_NOT_CONNECTED);
    CHECK(GetLastError() == ERROR_NOT_CONNECTED);

    /* Restore single drive via unaligned UTF-16 lowercase string "v:". */
    BYTE unaligned_v[1 + sizeof(L"v:") + 1];
    memset(unaligned_v, 0x5A, sizeof(unaligned_v));
    memcpy(unaligned_v + 1, L"v:", sizeof(L"v:"));
    CHECK(p_WNetRestoreConnection(NULL, (LPCWSTR)(unaligned_v + 1)) == NO_ERROR);

    remote_cap = 64;
    CHECK(p_WNetGetConnectionW(drv_v, remote_buf, &remote_cap) == NO_ERROR);
    CHECK(wcscmp(remote_buf, share_a) == 0);
    remote_cap = 64;
    CHECK(p_WNetGetConnectionW(drv_u, remote_buf, &remote_cap) == ERROR_CONNECTION_UNAVAIL);

    /* NULL device restores all remaining remembered drives. */
    CHECK(p_WNetRestoreConnection(NULL, NULL) == NO_ERROR);
    remote_cap = 64;
    CHECK(p_WNetGetConnectionW(drv_u, remote_buf, &remote_cap) == NO_ERROR);
    CHECK(wcscmp(remote_buf, share_b) == 0);

    /* Verify WNetRestoreConnectionA also supports NULL restore-all. */
    CHECK(p_WNetCancelConnectionW(drv_u, TRUE) == NO_ERROR);
    CHECK(p_WNetRestoreConnectionA(NULL, NULL) == NO_ERROR);
    remote_cap = 64;
    CHECK(p_WNetGetConnectionW(drv_u, remote_buf, &remote_cap) == NO_ERROR);

    /* WNetGetPropertyTextA: error validation preserves unaligned caller buffer. */
    BYTE raw[24];
    memset(raw, 0x5A, sizeof(raw));
    LPSTR btn = (LPSTR)(raw + 1);
    char path_v[] = "V:\\docs\\notes.txt";
    char path_unc[] = "\\\\filesrv\\alpha\\sub";
    char path_mult[] = "\"V:\\my doc.txt\" \\\\filesrv\\beta\\other.txt";
    char path_mult_bad[] = "V:\\a.txt Q:\\local.txt";
    char path_q[] = "Q:\\local.txt";
    char path_rel[] = "relative\\file.txt";

    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_FILE, path_v, btn, 16, TEST_WNTYPE_DRIVE) ==
          ERROR_NOT_SUPPORTED);
    CHECK(p_WNetGetPropertyTextA(0, TEST_WNPS_FILE, path_v, btn, 16, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(p_WNetGetPropertyTextA(1, 9, path_v, btn, 16, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_FILE, NULL, btn, 16, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_ADDRESS);
    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_FILE, path_v, NULL, 16, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_ADDRESS);
    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_FILE, path_rel, btn, 16, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_FILE, path_q, btn, 16, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    CHECK(p_WNetGetPropertyTextA(11, TEST_WNPS_MULT, path_mult_bad, btn, 16, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_FILE, path_v, btn, 0, TEST_WNTYPE_FILE) ==
          ERROR_MORE_DATA);
    for (size_t i = 0; i < sizeof(raw); ++i) {
        CHECK(raw[i] == 0x5A);
    }

    /* One read-only properties button per selection. */
    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_FILE, path_v, btn, 16, TEST_WNTYPE_FILE) == NO_ERROR);
    CHECK(raw[0] == 0x5A && !strcmp(btn, "Network...") && raw[12] == 0x5A);
    CHECK(p_WNetGetPropertyTextA(2, TEST_WNPS_FILE, path_v, btn, 16, TEST_WNTYPE_FILE) == NO_ERROR);
    CHECK(!btn[0]);

    raw[1] = 0x5A;
    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_DIR, path_unc, btn, 16, TEST_WNTYPE_FILE) == NO_ERROR);
    CHECK(!strcmp(btn, "Network..."));

    raw[1] = 0x5A;
    CHECK(p_WNetGetPropertyTextA(11, TEST_WNPS_MULT, path_mult, btn, 16, TEST_WNTYPE_FILE) ==
          NO_ERROR);
    CHECK(!strcmp(btn, "Network..."));
    CHECK(p_WNetGetPropertyTextA(12, TEST_WNPS_MULT, path_mult, btn, 16, TEST_WNTYPE_FILE) ==
          NO_ERROR);
    CHECK(raw[1] == 0);

    /* WNetFMXGetPermCaps: active mapped drive (unaligned) and UNC share -> 0 with NO_ERROR. */
    WCHAR drv_v_root[] = L"V:\\";
    WCHAR drv_q[] = L"Q:";
    WCHAR drv_bad[] = L"not-a-drive";

    SetLastError(999);
    CHECK(p_WNetFMXGetPermCaps(drv_v_root) == 0 && GetLastError() == NO_ERROR);

    SetLastError(999);
    CHECK(p_WNetFMXGetPermCaps((LPWSTR)(unaligned_v + 1)) == 0 && GetLastError() == NO_ERROR);

    SetLastError(999);
    CHECK(p_WNetFMXGetPermCaps(share_a) == 0 && GetLastError() == NO_ERROR);

    CHECK(p_WNetFMXGetPermCaps(NULL) == 0 && GetLastError() == ERROR_INVALID_ADDRESS);
    CHECK(p_WNetFMXGetPermCaps(drv_bad) == 0 && GetLastError() == ERROR_BAD_DEVICE);
    CHECK(p_WNetFMXGetPermCaps(drv_q) == 0 && GetLastError() == ERROR_NOT_CONNECTED);

    /* Disconnected remembered drive reports ERROR_CONNECTION_UNAVAIL in both metadata APIs. */
    CHECK(p_WNetCancelConnectionW(drv_v, TRUE) == NO_ERROR);
    raw[1] = 0x5A;
    CHECK(p_WNetGetPropertyTextA(1, TEST_WNPS_FILE, path_v, btn, 16, TEST_WNTYPE_FILE) ==
          ERROR_CONNECTION_UNAVAIL);
    CHECK(raw[1] == 0x5A);
    CHECK(p_WNetFMXGetPermCaps(drv_v_root) == 0 && GetLastError() == ERROR_CONNECTION_UNAVAIL);

    /* Restore via WNetRestoreConnectionW and clean up profile entries. */
    CHECK(p_WNetRestoreConnectionW(NULL, drv_v) == NO_ERROR);
    CHECK(p_WNetCancelConnection2W(drv_v, CONNECT_UPDATE_PROFILE, TRUE) == NO_ERROR);
    CHECK(p_WNetCancelConnection2W(drv_u, CONNECT_UPDATE_PROFILE, TRUE) == NO_ERROR);
    CHECK(FreeLibrary(mpr));
    puts("PASS zero_mprmore");
    return 0;
}
