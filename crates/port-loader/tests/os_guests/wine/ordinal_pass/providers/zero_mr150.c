/* Dynamic Win64 guest probe for verified retail Windows x64 mpr.dll ordinal #12:
 *   - #12 -> MultinetGetConnectionPerformanceW (winnetwk.h, 2-arg Win64 ABI)
 *
 * Probes candidate #12 first, verifies checked unaligned guest memory, guard/RO
 * page rejection, guest-local drive/UNC/subdir resolution, executable-only
 * NPSNotifyRegisterA(2, ...) callbacks, lock-free callback reentrancy, output
 * page revalidation across PRE callbacks, and preserved withheld Wine stubs.
 */
#undef _WIN32_WINNT
#include "check.h"
#include <winnetwk.h>

#ifndef ERROR_BAD_NET_NAME
#define ERROR_BAD_NET_NAME 67u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_ADDRESS
#define ERROR_INVALID_ADDRESS 487u
#endif
#ifndef ERROR_BAD_PROVIDER
#define ERROR_BAD_PROVIDER 1204u
#endif
#ifndef ERROR_NOT_CONNECTED
#define ERROR_NOT_CONNECTED 2250u
#endif
#ifndef WNCON_FORNETCARD
#define WNCON_FORNETCARD 1u
#endif

typedef struct {
    DWORD  cbStructure;
    DWORD  dwNotifyStatus;
    DWORD  dwOperationStatus;
    DWORD  dwPadding;
    LPVOID lpContext;
} TEST_NOTIFYINFO;

typedef struct {
    DWORD                  cbStructure;
    DWORD                  dwPadding;
    LPSTR                  lpRemoteName;
    LPSTR                  lpProviderName;
    LPNETCONNECTINFOSTRUCT lpNetConnectInfo;
} TEST_NOTIFYPERF;

_Static_assert(sizeof(NETRESOURCEW) == 48, "NETRESOURCEW Win64 size");
_Static_assert(sizeof(NETCONNECTINFOSTRUCT) == 20, "NETCONNECTINFOSTRUCT size");
_Static_assert(sizeof(TEST_NOTIFYINFO) == 24, "NOTIFYINFO Win64 size");
_Static_assert(sizeof(TEST_NOTIFYPERF) == 32, "NOTIFYPERFORMANCE Win64 size");

typedef DWORD  (WINAPI *perf_w_fn)(LPNETRESOURCEW, LPNETCONNECTINFOSTRUCT);
typedef DWORD  (WINAPI *add_conn2_w_fn)(LPNETRESOURCEW, LPCWSTR, LPCWSTR, DWORD);
typedef DWORD  (WINAPI *cancel_conn_w_fn)(LPCWSTR, BOOL);
typedef DWORD  (WINAPI *cancel_conn2_w_fn)(LPCWSTR, DWORD, BOOL);
typedef DWORD  (WINAPI *restore_conn_w_fn)(HWND, LPCWSTR);
typedef DWORD  (WINAPI *get_conn_w_fn)(LPCWSTR, LPWSTR, LPDWORD);
typedef DWORD  (WINAPI *nps_notify_reg_a_fn)(DWORD, uintptr_t);
typedef LPVOID (WINAPI *nps_notify_ctx_a_fn)(uintptr_t);

static perf_w_fn          g_ord12 = NULL;
static get_conn_w_fn      g_get_conn_w = NULL;
static nps_notify_ctx_a_fn g_get_ctx_a = NULL;

static int   g_pre_count = 0;
static int   g_post_count = 0;
static int   g_reentrant_ok = 0;
static int   g_ctx_ok = 0;
static int   g_protect_output_in_pre = 0;
static DWORD g_post_status = 0xFFFFFFFFu;
static void *g_protect_page = NULL;

static DWORD WINAPI perf_notify_cb(TEST_NOTIFYINFO *info, TEST_NOTIFYPERF *perf) {
    uintptr_t self = (uintptr_t)(void *)perf_notify_cb;
    void *tag = (void *)(uintptr_t)0x150CAFE0u;
    if (!info || !perf || info->cbStructure != sizeof(TEST_NOTIFYINFO) ||
        perf->cbStructure != sizeof(TEST_NOTIFYPERF)) {
        return ERROR_INVALID_PARAMETER;
    }
    if (info->dwNotifyStatus == 0u) {
        g_pre_count++;
        info->lpContext = tag;
        if (g_get_ctx_a && g_get_ctx_a(self) == tag) {
            g_ctx_ok |= 1;
        }
        if (g_protect_output_in_pre && g_protect_page != NULL) {
            DWORD old_prot = 0;
            if (VirtualProtect(g_protect_page, 4096, PAGE_READONLY, &old_prot)) {
                g_reentrant_ok |= 4;
            }
        } else if (g_get_conn_w && g_ord12) {
            /* Reentrant MPR queries prove no lock is held across callback and
             * active-callback filtering prevents infinite recursion. */
            WCHAR remote_out[64];
            DWORD remote_cap = 64u;
            if (g_get_conn_w(L"M:", remote_out, &remote_cap) == NO_ERROR &&
                wcscmp(remote_out, L"\\\\mr150srv\\share1") == 0) {
                g_reentrant_ok |= 1;
            }
            WCHAR drv_m[] = L"M:";
            NETRESOURCEW re_nr;
            memset(&re_nr, 0, sizeof(re_nr));
            re_nr.dwType = RESOURCETYPE_DISK;
            re_nr.lpLocalName = drv_m;
            NETCONNECTINFOSTRUCT re_info;
            memset(&re_info, 0, sizeof(re_info));
            re_info.cbStructure = sizeof(re_info);
            if (g_ord12(&re_nr, &re_info) == NO_ERROR &&
                re_info.dwFlags == WNCON_FORNETCARD && re_info.dwOptDataSize != 0) {
                g_reentrant_ok |= 2;
            }
        }
    } else if (info->dwNotifyStatus == 1u) {
        g_post_count++;
        g_post_status = info->dwOperationStatus;
        if (g_get_ctx_a && g_get_ctx_a(self) == tag && info->lpContext == tag) {
            g_ctx_ok |= 2;
        }
    }
    SetLastError(0x150Du);
    return NO_ERROR;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(k32 != NULL && mpr != NULL && is_port_builtin(k32) && is_port_builtin(mpr));

    /* 1. Probe candidate ordinal #12 immediately before any other operation. */
    FARPROC by_ord12 = GetProcAddress(mpr, MAKEINTRESOURCEA(12));
    FARPROC by_name = GetProcAddress(mpr, "MultinetGetConnectionPerformanceW");
    CHECK(by_ord12 != NULL && by_name != NULL);
    perf_w_fn p_ord12 = (perf_w_fn)(void *)by_ord12;
    CHECK(p_ord12(NULL, NULL) == ERROR_INVALID_ADDRESS);
    CHECK(by_ord12 == by_name);
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);

    /* 2. Withheld ordinals and named exports remain distinct exception thunks. */
    for (WORD ord = 1u; ord <= 9u; ++ord) {
        FARPROC fp = GetProcAddress(mpr, MAKEINTRESOURCEA(ord));
        CHECK(fp != NULL && fp != by_ord12);
    }
    for (WORD ord = 19u; ord <= 21u; ++ord) {
        FARPROC fp = GetProcAddress(mpr, MAKEINTRESOURCEA(ord));
        CHECK(fp != NULL && fp != by_ord12);
    }
    static const char *const kWithheldNames[] = {
        "WNetFMXEditPerm",
        "WNetFMXGetPermHelp",
        "WNetGetHomeDirectoryA",
        "WNetLogonNotify",
        "WNetPasswordChangeNotify",
        "WNetPropertyDialogA",
    };
    for (size_t i = 0; i < sizeof(kWithheldNames) / sizeof(kWithheldNames[0]); ++i) {
        FARPROC fp = GetProcAddress(mpr, kWithheldNames[i]);
        CHECK(fp != NULL && fp != by_ord12);
    }

    add_conn2_w_fn p_add2_w = (add_conn2_w_fn)(void *)GetProcAddress(mpr, "WNetAddConnection2W");
    cancel_conn_w_fn p_cancel_w =
        (cancel_conn_w_fn)(void *)GetProcAddress(mpr, "WNetCancelConnectionW");
    cancel_conn2_w_fn p_cancel2_w =
        (cancel_conn2_w_fn)(void *)GetProcAddress(mpr, "WNetCancelConnection2W");
    restore_conn_w_fn p_restore_w =
        (restore_conn_w_fn)(void *)GetProcAddress(mpr, "WNetRestoreConnectionW");
    get_conn_w_fn p_get_conn_w =
        (get_conn_w_fn)(void *)GetProcAddress(mpr, "WNetGetConnectionW");
    nps_notify_reg_a_fn p_notify_reg =
        (nps_notify_reg_a_fn)(void *)GetProcAddress(mpr, "NPSNotifyRegisterA");
    nps_notify_ctx_a_fn p_notify_ctx =
        (nps_notify_ctx_a_fn)(void *)GetProcAddress(mpr, "NPSNotifyGetContextA");
    CHECK(p_add2_w && p_cancel_w && p_cancel2_w && p_restore_w && p_get_conn_w &&
          p_notify_reg && p_notify_ctx);

    /* 3. Negative pointer, guard-page, RO-page, cbStructure, and string validation. */
    NETRESOURCEW nr;
    memset(&nr, 0, sizeof(nr));
    nr.dwType = RESOURCETYPE_DISK;
    NETCONNECTINFOSTRUCT info;
    memset(&info, 0, sizeof(info));
    info.cbStructure = sizeof(info);

    CHECK(p_ord12(&nr, NULL) == ERROR_INVALID_ADDRESS);
    CHECK(p_ord12(NULL, &info) == ERROR_INVALID_ADDRESS);
    CHECK(p_ord12((LPNETRESOURCEW)(uintptr_t)0x1234u, &info) == ERROR_INVALID_ADDRESS);
    CHECK(p_ord12(&nr, (LPNETCONNECTINFOSTRUCT)(uintptr_t)0x1234u) == ERROR_INVALID_ADDRESS);

    void *guard_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_page != NULL);
    memcpy(guard_page, &info, sizeof(info));
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_page, 4096, PAGE_READONLY, &old_prot));
    CHECK(p_ord12(&nr, (LPNETCONNECTINFOSTRUCT)guard_page) == ERROR_INVALID_ADDRESS);
    CHECK(VirtualProtect(guard_page, 4096, PAGE_NOACCESS, &old_prot));
    CHECK(p_ord12(&nr, (LPNETCONNECTINFOSTRUCT)guard_page) == ERROR_INVALID_ADDRESS);
    CHECK(p_ord12((LPNETRESOURCEW)guard_page, &info) == ERROR_INVALID_ADDRESS);
    CHECK(VirtualFree(guard_page, 0, MEM_RELEASE));

    BYTE raw_info[24];
    memset(raw_info, 0x5A, sizeof(raw_info));
    DWORD short_cb = 19u;
    memcpy(raw_info + 1, &short_cb, sizeof(DWORD));
    LPNETCONNECTINFOSTRUCT odd_info = (LPNETCONNECTINFOSTRUCT)(void *)(raw_info + 1);
    CHECK(p_ord12(&nr, odd_info) == ERROR_INVALID_PARAMETER);
    CHECK(raw_info[0] == 0x5A && raw_info[5] == 0x5A && raw_info[21] == 0x5A);

    DWORD good_cb = sizeof(NETCONNECTINFOSTRUCT);
    memcpy(raw_info + 1, &good_cb, sizeof(DWORD));
    BYTE raw_nr[56];
    memset(raw_nr, 0x5A, sizeof(raw_nr));
    LPNETRESOURCEW odd_nr = (LPNETRESOURCEW)(void *)(raw_nr + 1);

    nr.lpLocalName = (LPWSTR)(uintptr_t)0x1234u;
    memcpy(raw_nr + 1, &nr, sizeof(nr));
    CHECK(p_ord12(odd_nr, odd_info) == ERROR_INVALID_ADDRESS);

    nr.lpLocalName = NULL;
    nr.lpRemoteName = (LPWSTR)(uintptr_t)0x1234u;
    memcpy(raw_nr + 1, &nr, sizeof(nr));
    CHECK(p_ord12(odd_nr, odd_info) == ERROR_INVALID_ADDRESS);

    nr.lpRemoteName = NULL;
    nr.lpProvider = (LPWSTR)(uintptr_t)0x1234u;
    memcpy(raw_nr + 1, &nr, sizeof(nr));
    CHECK(p_ord12(odd_nr, odd_info) == ERROR_INVALID_ADDRESS);

    WCHAR bad_prov[] = L"UnknownProvider";
    nr.lpProvider = bad_prov;
    memcpy(raw_nr + 1, &nr, sizeof(nr));
    CHECK(p_ord12(odd_nr, odd_info) == ERROR_BAD_PROVIDER);

    nr.lpProvider = NULL;
    memcpy(raw_nr + 1, &nr, sizeof(nr));
    CHECK(p_ord12(odd_nr, odd_info) == ERROR_BAD_NET_NAME);

    /* 4. Positive guest-local resolution on mapped drive, remote share, subdir, deviceless UNC. */
    WCHAR drv_m[] = L"M:";
    WCHAR share1[] = L"\\\\mr150srv\\share1";
    WCHAR share1_sub[] = L"\\\\MR150SRV\\SHARE1\\docs";
    WCHAR deviceless[] = L"\\\\mr150srv\\deviceless";
    WCHAR known_prov[] = L"Microsoft Windows Network";
    WCHAR drv_q[] = L"Q:";

    NETRESOURCEW add_m;
    memset(&add_m, 0, sizeof(add_m));
    add_m.dwType = RESOURCETYPE_DISK;
    add_m.lpLocalName = drv_m;
    add_m.lpRemoteName = share1;
    CHECK(p_add2_w(&add_m, NULL, NULL, CONNECT_UPDATE_PROFILE) == NO_ERROR);

    NETRESOURCEW add_unc;
    memset(&add_unc, 0, sizeof(add_unc));
    add_unc.dwType = RESOURCETYPE_DISK;
    add_unc.lpRemoteName = deviceless;
    CHECK(p_add2_w(&add_unc, NULL, NULL, 0) == NO_ERROR);

    /* Odd-aligned UTF-16 "m:" + odd-aligned structs with sentinel guards. */
    BYTE raw_local[16];
    memset(raw_local, 0x5A, sizeof(raw_local));
    WCHAR m_lower[] = L"m:";
    memcpy(raw_local + 1, m_lower, sizeof(m_lower));

    memset(&nr, 0, sizeof(nr));
    nr.dwType = RESOURCETYPE_DISK;
    nr.lpLocalName = (LPWSTR)(void *)(raw_local + 1);
    memcpy(raw_nr + 1, &nr, sizeof(nr));
    memset(raw_info, 0x5A, sizeof(raw_info));
    memcpy(raw_info + 1, &good_cb, sizeof(DWORD));
    CHECK(p_ord12(odd_nr, odd_info) == NO_ERROR);
    CHECK(raw_info[0] == 0x5A && raw_info[21] == 0x5A);
    NETCONNECTINFOSTRUCT out_info;
    memcpy(&out_info, raw_info + 1, sizeof(out_info));
    CHECK(out_info.cbStructure == sizeof(NETCONNECTINFOSTRUCT));
    CHECK(out_info.dwFlags == WNCON_FORNETCARD);
    CHECK(out_info.dwDelay == 0u);
    CHECK(out_info.dwOptDataSize > 0);
    DWORD link_speed = out_info.dwSpeed, link_mtu = out_info.dwOptDataSize;

    /* Query by remote share, subdirectory under active share, and deviceless UNC. */
    WCHAR *remote_cases[3] = { share1, share1_sub, deviceless };
    for (size_t i = 0; i < 3; ++i) {
        memset(&nr, 0, sizeof(nr));
        nr.dwType = RESOURCETYPE_DISK;
        nr.lpRemoteName = remote_cases[i];
        nr.lpProvider = known_prov;
        memcpy(raw_nr + 1, &nr, sizeof(nr));
        memset(raw_info, 0x5A, sizeof(raw_info));
        memcpy(raw_info + 1, &good_cb, sizeof(DWORD));
        CHECK(p_ord12(odd_nr, odd_info) == NO_ERROR);
        memcpy(&out_info, raw_info + 1, sizeof(out_info));
        CHECK(out_info.dwFlags == WNCON_FORNETCARD && out_info.dwSpeed == link_speed);
        CHECK(out_info.dwOptDataSize == link_mtu);
    }

    /* lpLocalName takes precedence over lpRemoteName when specified. */
    memset(&nr, 0, sizeof(nr));
    nr.dwType = RESOURCETYPE_DISK;
    nr.lpLocalName = drv_q;
    nr.lpRemoteName = share1;
    memcpy(raw_nr + 1, &nr, sizeof(nr));
    memset(raw_info, 0x5A, sizeof(raw_info));
    memcpy(raw_info + 1, &good_cb, sizeof(DWORD));
    CHECK(p_ord12(odd_nr, odd_info) == ERROR_NOT_CONNECTED);
    CHECK(raw_info[5] == 0x5A);

    /* Disconnected remembered drive is not active; restoring reactivates it. */
    CHECK(p_cancel_w(drv_m, TRUE) == NO_ERROR);
    memset(&nr, 0, sizeof(nr));
    nr.dwType = RESOURCETYPE_DISK;
    nr.lpLocalName = drv_m;
    CHECK(p_ord12(&nr, odd_info) == ERROR_NOT_CONNECTED);
    CHECK(p_restore_w(NULL, drv_m) == NO_ERROR);
    memset(raw_info, 0x5A, sizeof(raw_info));
    memcpy(raw_info + 1, &good_cb, sizeof(DWORD));
    CHECK(p_ord12(&nr, odd_info) == NO_ERROR);

    /* 5. Executable-only callback registration, lock-free reentrancy, and output revalidation. */
    DWORD non_exec_data = 0x12345678u;
    CHECK(p_notify_reg(2u, (uintptr_t)&non_exec_data) == ERROR_INVALID_ADDRESS);

    g_ord12 = p_ord12;
    g_get_conn_w = p_get_conn_w;
    g_get_ctx_a = p_notify_ctx;
    CHECK(p_notify_reg(2u, (uintptr_t)(void *)perf_notify_cb) == NO_ERROR);

    memset(&info, 0, sizeof(info));
    info.cbStructure = sizeof(info);
    CHECK(p_ord12(&nr, &info) == NO_ERROR);
    CHECK(g_pre_count == 1 && g_post_count == 1);
    CHECK(g_ctx_ok == 3);
    CHECK((g_reentrant_ok & 3) == 3);
    CHECK(g_post_status == NO_ERROR);
    CHECK(p_notify_ctx((uintptr_t)(void *)perf_notify_cb) == NULL);

    /* Output revalidation: PRE flips output page to PAGE_READONLY -> clean ERROR_INVALID_ADDRESS. */
    void *reval_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(reval_page != NULL);
    memset(reval_page, 0, sizeof(NETCONNECTINFOSTRUCT));
    ((LPNETCONNECTINFOSTRUCT)reval_page)->cbStructure = sizeof(NETCONNECTINFOSTRUCT);
    g_protect_page = reval_page;
    g_protect_output_in_pre = 1;
    g_post_status = 0xFFFFFFFFu;
    CHECK(p_ord12(&nr, (LPNETCONNECTINFOSTRUCT)reval_page) == ERROR_INVALID_ADDRESS);
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);
    CHECK((g_reentrant_ok & 4) == 4);
    CHECK(g_pre_count == 2 && g_post_count == 2);
    CHECK(g_post_status == ERROR_INVALID_ADDRESS);
    g_protect_output_in_pre = 0;
    g_protect_page = NULL;
    CHECK(VirtualProtect(reval_page, 4096, PAGE_READWRITE, &old_prot));
    CHECK(VirtualFree(reval_page, 0, MEM_RELEASE));

    /* Clean up guest-local connections. */
    CHECK(p_cancel2_w(drv_m, CONNECT_UPDATE_PROFILE, TRUE) == NO_ERROR);
    CHECK(p_cancel2_w(deviceless, CONNECT_UPDATE_PROFILE, TRUE) == NO_ERROR);
    CHECK(FreeLibrary(mpr));
    puts("PASS zero_mr150");
    return 0;
}
