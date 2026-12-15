// Dynamic Win64 guest test for mpr.dll ordinal #1 (broadcast615).
//
// Verified against retail AMD64 mpr.dll (ordinal #1, RVA 0x12760) and
// mprext.dll (ordinal #1 worker, RVA 0x1590, PDB mangled signature
// ?DoBroadcastSystemMessageWorker@@YAXPEBGHU_LUID@@@Z ->
// void WINAPI(PCWSTR drive, int remove, LUID luid)):
//   - Reads the drive letter from drive[0], uppercases it (RtlUpcaseUnicodeChar),
//     and builds a 20-byte DEV_BROADCAST_VOLUME payload:
//       * dbcv_size       = 0x14 (20)
//       * dbcv_devicetype = DBT_DEVTYP_VOLUME (2)
//       * dbcv_reserved   = 0
//       * dbcv_unitmask   = 1u << (toupper(drive[0]) - 'A')
//       * dbcv_flags      = DBTF_NET (0x0002)
//       * trailing pad    = 0x0000
//   - Broadcasts WM_DEVICECHANGE (0x0219) synchronously via BroadcastSystemMessageExW
//     with flags 0x468 (BSF_LUID | BSF_NOHANG | BSF_FORCEIFHUNG | BSF_NOTIMEOUTIFNOTHUNG),
//     recipients = BSM_APPLICATIONS (0x8), BSMINFO { cbSize = 0x20, luid = byValue },
//     and wParam = DBT_DEVICEARRIVAL (0x8000) when remove == 0 or
//     DBT_DEVICEREMOVECOMPLETE (0x8004) when remove != 0.
//
// Exercises:
//   - Builtin kernel32, user32, advapi32, mpr resolution and mpr.dll ordinal #1
//   - Current process logon LUID query via OpenProcessToken + GetTokenInformation(TokenStatistics)
//   - Real top-level guest windows (WS_OVERLAPPEDWINDOW and WS_POPUP) receiving synchronous
//     WM_DEVICECHANGE with genuine 20-byte DBT_DEVTYP_VOLUME / DBTF_NET payload
//   - Child window (WS_CHILD) and message-only window (HWND_MESSAGE) exclusion
//   - Uppercase and lowercase drive letters for arrival (remove == 0) and removal (remove != 0)
//   - Foreign LUIDs (LowPart mismatch, HighPart mismatch, and zero LUID) dispatching nothing
//   - Odd (+1) unaligned pointers with untouched sentinels, exact-fit guard-boundary strings,
//     and bad/guard-page pointers (NULL, PAGE_NOACCESS, 1-byte straddle, low unmapped)
//   - Destroyed top-level window exclusion
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                 0x4000u
#define GET(lib, type, name)        type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_INVALID_PARAMETER   87u
#define G_ERROR_INVALID_ADDRESS     487u
#define G_ERROR_NOACCESS            998u

#define G_WM_DEVICECHANGE           0x0219u
#define G_DBT_DEVICEARRIVAL         0x8000u
#define G_DBT_DEVICEREMOVECOMPLETE  0x8004u
#define G_DBT_DEVTYP_VOLUME         0x00000002u
#define G_DBTF_NET                  0x0002u
#define G_PM_NOREMOVE               0x0000u
#define G_HWND_MESSAGE              ((HWND)(intptr_t)-3)

#define G_MAX_EVENTS                8

typedef struct {
    DWORD dbcv_size;
    DWORD dbcv_devicetype;
    DWORD dbcv_reserved;
    DWORD dbcv_unitmask;
    WORD  dbcv_flags;
    WORD  dbcv_pad;
} G_DEV_BROADCAST_VOLUME;

_Static_assert(sizeof(LUID) == 8, "LUID Win64 size");
_Static_assert(offsetof(LUID, LowPart) == 0, "LUID.LowPart offset");
_Static_assert(offsetof(LUID, HighPart) == 4, "LUID.HighPart offset");
_Static_assert(sizeof(TOKEN_STATISTICS) == 56, "TOKEN_STATISTICS Win64 size");
_Static_assert(offsetof(TOKEN_STATISTICS, AuthenticationId) == 8, "TOKEN_STATISTICS.AuthenticationId offset");
_Static_assert(sizeof(G_DEV_BROADCAST_VOLUME) == 20, "DEV_BROADCAST_VOLUME size");
_Static_assert(offsetof(G_DEV_BROADCAST_VOLUME, dbcv_size) == 0, "dbcv_size offset");
_Static_assert(offsetof(G_DEV_BROADCAST_VOLUME, dbcv_devicetype) == 4, "dbcv_devicetype offset");
_Static_assert(offsetof(G_DEV_BROADCAST_VOLUME, dbcv_reserved) == 8, "dbcv_reserved offset");
_Static_assert(offsetof(G_DEV_BROADCAST_VOLUME, dbcv_unitmask) == 12, "dbcv_unitmask offset");
_Static_assert(offsetof(G_DEV_BROADCAST_VOLUME, dbcv_flags) == 16, "dbcv_flags offset");
_Static_assert(offsetof(G_DEV_BROADCAST_VOLUME, dbcv_pad) == 18, "dbcv_pad offset");

typedef void    (WINAPI *fn_mpr_ord1)(PCWSTR, int, LUID);

typedef BOOL    (WINAPI *fn_OpenProcessToken)(HANDLE, DWORD, PHANDLE);
typedef BOOL    (WINAPI *fn_GetTokenInformation)(HANDLE, DWORD, LPVOID, DWORD, PDWORD);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef HWND    (WINAPI *fn_GetParent)(HWND);
typedef BOOL    (WINAPI *fn_IsChild)(HWND, HWND);

typedef struct {
    HWND                   hwnd;
    WPARAM                 wParam;
    LPARAM                 lParam;
    BOOL                   sync_in_call;
    G_DEV_BROADCAST_VOLUME vol;
} G_DEV_EVENT;

static fn_DefWindowProcW g_DefWindowProcW = NULL;
static fn_PeekMessageW   g_PeekMessageW   = NULL;

static HWND              g_hwnd_top1      = NULL;
static HWND              g_hwnd_top2      = NULL;
static HWND              g_hwnd_child     = NULL;
static HWND              g_hwnd_msgonly   = NULL;

static volatile BOOL     g_in_call        = FALSE;
static int               g_total_hits     = 0;
static int               g_top1_hits      = 0;
static int               g_top2_hits      = 0;
static int               g_child_hits     = 0;
static int               g_msgonly_hits   = 0;
static int               g_other_hits     = 0;
static G_DEV_EVENT       g_events[G_MAX_EVENTS];

static BOOL is_bad_ptr_err(DWORD gle) {
    return gle == G_ERROR_NOACCESS ||
           gle == G_ERROR_INVALID_ADDRESS ||
           gle == G_ERROR_INVALID_PARAMETER;
}

static void reset_capture(void) {
    g_in_call      = FALSE;
    g_total_hits   = 0;
    g_top1_hits    = 0;
    g_top2_hits    = 0;
    g_child_hits   = 0;
    g_msgonly_hits = 0;
    g_other_hits   = 0;
    memset(g_events, 0, sizeof(g_events));
}

static LRESULT CALLBACK broadcast615_wndproc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    if (msg == G_WM_DEVICECHANGE) {
        if (hwnd == g_hwnd_top1) {
            g_top1_hits++;
        } else if (hwnd == g_hwnd_top2) {
            g_top2_hits++;
        } else if (hwnd == g_hwnd_child) {
            g_child_hits++;
        } else if (hwnd == g_hwnd_msgonly) {
            g_msgonly_hits++;
        } else {
            g_other_hits++;
        }

        if (g_total_hits < G_MAX_EVENTS) {
            G_DEV_EVENT *ev = &g_events[g_total_hits];
            ev->hwnd         = hwnd;
            ev->wParam       = wParam;
            ev->lParam       = lParam;
            ev->sync_in_call = g_in_call;
            /* Prefill with non-zero pattern so zero reserved/pad fields are genuinely verified. */
            memset(&ev->vol, 0xA5, sizeof(ev->vol));
            if (lParam != 0) {
                memcpy(&ev->vol, (const void *)(uintptr_t)lParam, sizeof(ev->vol));
            }
        }
        g_total_hits++;
        return (LRESULT)TRUE;
    }
    return g_DefWindowProcW(hwnd, msg, wParam, lParam);
}

static void invoke_ord1(fn_mpr_ord1 fn, PCWSTR drive, int remove, LUID luid) {
    reset_capture();
    g_in_call = TRUE;
    fn(drive, remove, luid);
    g_in_call = FALSE;
}

static BOOL check_no_queued_devicechange(void) {
    MSG msg;
    memset(&msg, 0, sizeof(msg));
    return !g_PeekMessageW(&msg, NULL, G_WM_DEVICECHANGE, G_WM_DEVICECHANGE, G_PM_NOREMOVE);
}

static BOOL verify_delivery(WPARAM expected_wp, DWORD expected_mask, BOOL expect_top2) {
    int expected_total = expect_top2 ? 2 : 1;
    if (g_total_hits != expected_total) {
        return FALSE;
    }
    if (g_top1_hits != 1 || g_top2_hits != (expect_top2 ? 1 : 0)) {
        return FALSE;
    }
    if (g_child_hits != 0 || g_msgonly_hits != 0 || g_other_hits != 0) {
        return FALSE;
    }
    for (int i = 0; i < expected_total; ++i) {
        const G_DEV_EVENT *ev = &g_events[i];
        if (!ev->sync_in_call) {
            return FALSE;
        }
        if (ev->hwnd != g_hwnd_top1 && !(expect_top2 && ev->hwnd == g_hwnd_top2)) {
            return FALSE;
        }
        if (ev->wParam != expected_wp || ev->lParam == 0) {
            return FALSE;
        }
        if (ev->vol.dbcv_size != (DWORD)sizeof(G_DEV_BROADCAST_VOLUME)) {
            return FALSE;
        }
        if (ev->vol.dbcv_devicetype != G_DBT_DEVTYP_VOLUME) {
            return FALSE;
        }
        if (ev->vol.dbcv_reserved != 0u) {
            return FALSE;
        }
        if (ev->vol.dbcv_unitmask != expected_mask) {
            return FALSE;
        }
        if (ev->vol.dbcv_flags != G_DBTF_NET) {
            return FALSE;
        }
        if (ev->vol.dbcv_pad != 0u) {
            return FALSE;
        }
    }
    if (expect_top2 && g_events[0].hwnd == g_events[1].hwnd) {
        return FALSE;
    }
    return check_no_queued_devicechange();
}

static BOOL verify_no_delivery(void) {
    return g_total_hits == 0 &&
           g_top1_hits == 0 &&
           g_top2_hits == 0 &&
           g_child_hits == 0 &&
           g_msgonly_hits == 0 &&
           g_other_hits == 0 &&
           check_no_queued_devicechange();
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(k32 != NULL && u32 != NULL && adv != NULL && mpr != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) &&
          is_port_builtin(adv) && is_port_builtin(mpr));

    /* Resolve mpr.dll ordinal #1; verify no literal "#1" export or alias to #4. */
    fn_mpr_ord1 p_ord1 = (fn_mpr_ord1)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(1));
    CHECK(p_ord1 != NULL);
    CHECK(GetProcAddress(mpr, "#1") == NULL);
    FARPROC by_name = GetProcAddress(mpr, "DoBroadcastSystemMessage");
    CHECK(by_name == NULL || by_name == (FARPROC)(void *)p_ord1);
    FARPROC p_ord4 = GetProcAddress(mpr, MAKEINTRESOURCEA(4));
    CHECK(p_ord4 != NULL && (void *)p_ord1 != (void *)p_ord4);

    GET(adv, fn_OpenProcessToken, OpenProcessToken);
    GET(adv, fn_GetTokenInformation, GetTokenInformation);

    GET(u32, fn_RegisterClassExW, RegisterClassExW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_PeekMessageW, PeekMessageW);
    GET(u32, fn_GetParent, GetParent);
    GET(u32, fn_IsChild, IsChild);

    g_DefWindowProcW = pDefWindowProcW;
    g_PeekMessageW   = pPeekMessageW;

    /* --------------------------------------------------------------------- */
    /* 1. Query current process logon LUID via TokenStatistics               */
    /* --------------------------------------------------------------------- */
    HANDLE h_tok = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &h_tok));
    CHECK(h_tok != NULL);

    TOKEN_STATISTICS stats;
    memset(&stats, 0, sizeof(stats));
    DWORD ret_len = 0u;
    CHECK(pGetTokenInformation(
        h_tok, (DWORD)TokenStatistics, &stats, (DWORD)sizeof(stats), &ret_len
    ));
    CHECK(ret_len == (DWORD)sizeof(stats));
    CHECK(CloseHandle(h_tok));

    LUID proc_luid = stats.AuthenticationId;
    CHECK(proc_luid.LowPart != 0u || proc_luid.HighPart != 0);

    LUID foreign_low = proc_luid;
    foreign_low.LowPart ^= 0x1055u;

    LUID foreign_high = proc_luid;
    foreign_high.HighPart = (LONG)((DWORD)proc_luid.HighPart ^ 1u);

    LUID zero_luid;
    zero_luid.LowPart  = 0u;
    zero_luid.HighPart = 0;

    /* --------------------------------------------------------------------- */
    /* 2. Create real top-level, child, and message-only guest windows       */
    /* --------------------------------------------------------------------- */
    HINSTANCE hinst = GetModuleHandleW(NULL);
    static const WCHAR kClsName[] = L"ZeroBroadcast615Class";

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = (UINT)sizeof(wc);
    wc.lpfnWndProc   = broadcast615_wndproc;
    wc.hInstance     = hinst;
    wc.lpszClassName = kClsName;
    CHECK(pRegisterClassExW(&wc) != 0);

    g_hwnd_top1 = pCreateWindowExW(
        0u, kClsName, L"Broadcast615Top1", WS_OVERLAPPEDWINDOW,
        0, 0, 160, 120, NULL, NULL, hinst, NULL
    );
    CHECK(g_hwnd_top1 != NULL);

    g_hwnd_top2 = pCreateWindowExW(
        0u, kClsName, L"Broadcast615Top2", WS_POPUP,
        0, 0, 120, 80, NULL, NULL, hinst, NULL
    );
    CHECK(g_hwnd_top2 != NULL);

    g_hwnd_child = pCreateWindowExW(
        0u, kClsName, L"Broadcast615Child", WS_CHILD,
        4, 4, 64, 32, g_hwnd_top1, NULL, hinst, NULL
    );
    CHECK(g_hwnd_child != NULL);
    CHECK(pGetParent(g_hwnd_child) == g_hwnd_top1);
    CHECK(pIsChild(g_hwnd_top1, g_hwnd_child));

    g_hwnd_msgonly = pCreateWindowExW(
        0u, kClsName, L"Broadcast615MsgOnly", 0u,
        0, 0, 0, 0, G_HWND_MESSAGE, NULL, hinst, NULL
    );
    CHECK(g_hwnd_msgonly != NULL);

    /* --------------------------------------------------------------------- */
    /* 3. Synchronous WM_DEVICECHANGE arrival & removal (upper & lowercase)  */
    /* --------------------------------------------------------------------- */
    /* 3a. Uppercase arrival: Z: -> bit 25 (0x02000000), DBT_DEVICEARRIVAL. */
    invoke_ord1(p_ord1, L"Z:", 0, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEARRIVAL, 1u << 25, TRUE));

    /* 3b. Uppercase removal: Z: -> bit 25, DBT_DEVICEREMOVECOMPLETE. */
    invoke_ord1(p_ord1, L"Z:", 1, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEREMOVECOMPLETE, 1u << 25, TRUE));

    /* 3c. Lowercase arrival: a: -> bit 0 (0x00000001), DBT_DEVICEARRIVAL. */
    invoke_ord1(p_ord1, L"a:", 0, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEARRIVAL, 1u << 0, TRUE));

    /* 3d. Lowercase removal: m: -> bit 12 (0x00001000), DBT_DEVICEREMOVECOMPLETE. */
    invoke_ord1(p_ord1, L"m:", 1, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEREMOVECOMPLETE, 1u << 12, TRUE));

    /* 3e. Non-1 nonzero remove values (positive and negative) -> removal. */
    invoke_ord1(p_ord1, L"d:", 7, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEREMOVECOMPLETE, 1u << 3, TRUE));

    invoke_ord1(p_ord1, L"H:", -1, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEREMOVECOMPLETE, 1u << 7, TRUE));

    /* --------------------------------------------------------------------- */
    /* 4. Foreign LUIDs must not dispatch to current-process windows         */
    /* --------------------------------------------------------------------- */
    invoke_ord1(p_ord1, L"Z:", 0, foreign_low);
    CHECK(verify_no_delivery());

    invoke_ord1(p_ord1, L"z:", 1, foreign_low);
    CHECK(verify_no_delivery());

    invoke_ord1(p_ord1, L"E:", 0, foreign_high);
    CHECK(verify_no_delivery());

    invoke_ord1(p_ord1, L"e:", 1, foreign_high);
    CHECK(verify_no_delivery());

    invoke_ord1(p_ord1, L"F:", 0, zero_luid);
    CHECK(verify_no_delivery());

    /* Confirm matching LUID still dispatches normally after foreign rejections. */
    invoke_ord1(p_ord1, L"E:", 0, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEARRIVAL, 1u << 4, TRUE));

    /* --------------------------------------------------------------------- */
    /* 5. Guard-page bad pointers, odd (+1) unaligned, and guard-edge inputs */
    /* --------------------------------------------------------------------- */
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* 5a. NULL, PAGE_NOACCESS guard, 1-byte straddle into guard, low unmapped. */
    DWORD gle = 0u;

    SetLastError(0u);
    invoke_ord1(p_ord1, NULL, 0, proc_luid);
    gle = GetLastError();
    CHECK(verify_no_delivery());
    CHECK(is_bad_ptr_err(gle));

    SetLastError(0u);
    invoke_ord1(p_ord1, NULL, 1, proc_luid);
    gle = GetLastError();
    CHECK(verify_no_delivery());
    CHECK(is_bad_ptr_err(gle));

    SetLastError(0u);
    invoke_ord1(p_ord1, (PCWSTR)(const void *)guard, 0, proc_luid);
    gle = GetLastError();
    CHECK(verify_no_delivery());
    CHECK(is_bad_ptr_err(gle));

    SetLastError(0u);
    invoke_ord1(p_ord1, (PCWSTR)(const void *)guard, 1, proc_luid);
    gle = GetLastError();
    CHECK(verify_no_delivery());
    CHECK(is_bad_ptr_err(gle));

    /* 1-byte readable straddle: first WCHAR crosses into PAGE_NOACCESS. */
    *(guard - 1) = (BYTE)'G';
    SetLastError(0u);
    invoke_ord1(p_ord1, (PCWSTR)(const void *)(guard - 1), 0, proc_luid);
    gle = GetLastError();
    CHECK(verify_no_delivery());
    CHECK(is_bad_ptr_err(gle));

    SetLastError(0u);
    invoke_ord1(p_ord1, (PCWSTR)(uintptr_t)0x1234u, 0, proc_luid);
    gle = GetLastError();
    CHECK(verify_no_delivery());
    CHECK(is_bad_ptr_err(gle));

    /* 5b. Odd (+1) unaligned drive strings with 0xCC sentinels untouched. */
    static const WCHAR kOddUpper[] = L"K:";
    static const WCHAR kOddLower[] = L"r:";
    BYTE raw_upper[sizeof(kOddUpper) + 4];
    BYTE raw_lower[sizeof(kOddLower) + 4];
    memset(raw_upper, 0xCC, sizeof(raw_upper));
    memset(raw_lower, 0xCC, sizeof(raw_lower));
    memcpy(raw_upper + 1, kOddUpper, sizeof(kOddUpper));
    memcpy(raw_lower + 1, kOddLower, sizeof(kOddLower));

    invoke_ord1(p_ord1, (PCWSTR)(const void *)(raw_upper + 1), 0, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEARRIVAL, 1u << 10, TRUE));
    CHECK(raw_upper[0] == 0xCC && raw_upper[1 + sizeof(kOddUpper)] == 0xCC);

    invoke_ord1(p_ord1, (PCWSTR)(const void *)(raw_lower + 1), 1, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEREMOVECOMPLETE, 1u << 17, TRUE));
    CHECK(raw_lower[0] == 0xCC && raw_lower[1 + sizeof(kOddLower)] == 0xCC);

    /* 5c. Exact-fit drive string ending directly at the PAGE_NOACCESS boundary. */
    static const WCHAR kEdgeLower[] = L"g:";
    BYTE *edge_drive = guard - sizeof(kEdgeLower);
    memcpy(edge_drive, kEdgeLower, sizeof(kEdgeLower));

    invoke_ord1(p_ord1, (PCWSTR)(const void *)edge_drive, 0, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEARRIVAL, 1u << 6, TRUE));

    invoke_ord1(p_ord1, (PCWSTR)(const void *)edge_drive, 1, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEREMOVECOMPLETE, 1u << 6, TRUE));

    /* 5d. Odd-aligned drive string immediately before the guard page with sentinels. */
    static const WCHAR kOddEdge[] = L"t:";
    BYTE *odd_edge = guard - sizeof(kOddEdge) - 1;
    *(odd_edge - 1) = 0xCC;
    *(guard - 1)    = 0xCC;
    memcpy(odd_edge, kOddEdge, sizeof(kOddEdge));

    invoke_ord1(p_ord1, (PCWSTR)(const void *)odd_edge, 0, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEARRIVAL, 1u << 19, TRUE));
    CHECK(*(odd_edge - 1) == 0xCC && *(guard - 1) == 0xCC);

    /* --------------------------------------------------------------------- */
    /* 6. Destroyed top-level window is excluded from subsequent broadcasts  */
    /* --------------------------------------------------------------------- */
    CHECK(pDestroyWindow(g_hwnd_top2));
    invoke_ord1(p_ord1, L"c:", 0, proc_luid);
    CHECK(verify_delivery(G_DBT_DEVICEARRIVAL, 1u << 2, FALSE));

    CHECK(pDestroyWindow(g_hwnd_child));
    CHECK(pDestroyWindow(g_hwnd_msgonly));
    CHECK(pDestroyWindow(g_hwnd_top1));
    CHECK(pUnregisterClassW(kClsName, hinst));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(mpr));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_broadcast615");
    return 0;
}
