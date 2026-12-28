// Verified Win64 dynamic guest test for win32u!NtUserSetProcessUIAccessZorder
// (retail Windows 11 26100.863 win32kfull.sys RVA 0x2a66e0) and window Z-order
// bands observed via win32u!NtUserGetWindowBand (RVA 0x2a07a0):
// - Guest runs UAC-off (SharedDataFlags.DbgElevationEnabled clear,
//   TokenElevationTypeDefault); NtUserSetProcessUIAccessZorder(void) sets the
//   sticky process-wide UIAccess Z-order bit, preserves LastError, and returns
//   TRUE without mutating TokenUIAccess or token privileges.
// - Before the call, new WS_EX_TOPMOST popups, ordinary windows, owned popups,
//   and child windows all land in ZBID_DESKTOP (1).
// - After the call, existing windows stay in ZBID_DESKTOP (1), new unowned
//   WS_EX_TOPMOST popups (and desktop-parented WS_EX_TOPMOST popups) enter
//   ZBID_UIACCESS (2), ordinary non-topmost windows and HWND_MESSAGE windows
//   stay in ZBID_DESKTOP (1), owner band takes priority for owned popups in
//   both directions, child windows inherit their parent's band, and the
//   process-wide setting applies across threads.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(INT_PTR)-3)
#endif
#ifndef WS_EX_TOPMOST
#define WS_EX_TOPMOST 0x00000008u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef TOKEN_QUERY
#define TOKEN_QUERY 0x0008u
#endif

#define ZBID_DESKTOP              1u
#define ZBID_UIACCESS             2u

#define TOK_INFO_PRIVILEGES       3u
#define TOK_INFO_ELEVATION_TYPE   18u
#define TOK_INFO_ELEVATION        20u
#define TOK_INFO_UIACCESS         26u
#define TOK_ELEVATION_TYPE_DEF    1u

typedef BOOL    (WINAPI *SetProcUIAccessZorderFn)(void);
typedef BOOL    (WINAPI *GetWindowBandFn)(HWND, DWORD *);
typedef BOOL    (WINAPI *SetWindowBandFn)(HWND, HWND, DWORD);
typedef BOOL    (WINAPI *SetShellFn)(HWND, HWND);
typedef BOOL    (WINAPI *AcquireKeyFn)(uint64_t *);
typedef BOOL    (WINAPI *EnableIamFn)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *OpenProcTokenFn)(HANDLE, DWORD, PHANDLE);
typedef BOOL    (WINAPI *GetTokenInfoFn)(HANDLE, DWORD, LPVOID, DWORD, PDWORD);

typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *GetDesktopWinFn)(void);

static DefWinProcWFn g_def_proc = NULL;
static EnableIamFn revoke_iam;
static GetWindowBandFn read_band;
static const uint64_t *iam_key;
static HWND revoke_target;
static DWORD observed_band;
static BOOL revoked;

static LRESULT CALLBACK band401_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (hwnd == revoke_target && msg == WM_WINDOWPOSCHANGING) {
        revoke_target = NULL;
        revoked = read_band(hwnd, &observed_band) && revoke_iam(iam_key, FALSE);
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static int query_band_unaligned(GetWindowBandFn get_band, HWND hwnd, DWORD *out_band, DWORD sentinel_err) {
    unsigned char guard[6];
    memset(guard, 0xA5, sizeof(guard));
    wr_u32(guard, 1, 0xDEADBEEFu);
    SetLastError(sentinel_err);
    if (!get_band(hwnd, (DWORD *)(guard + 1))) {
        return 0;
    }
    if (guard[0] != 0xA5 || guard[5] != 0xA5) {
        return 0;
    }
    if (GetLastError() != sentinel_err) {
        return 0;
    }
    *out_band = rd_u32(guard, 1);
    return 1;
}

typedef struct {
    DWORD ui_access;
    DWORD elev_type;
    DWORD elevation;
    DWORD priv_len;
    unsigned char priv_bytes[4096];
} TokenSnapshot;

static int snapshot_process_token(OpenProcTokenFn open_tok, GetTokenInfoFn get_info, TokenSnapshot *snap) {
    memset(snap, 0, sizeof(*snap));
    HANDLE tok = NULL;
    if (!open_tok(GetCurrentProcess(), TOKEN_QUERY, &tok) || !tok) {
        return 0;
    }

    DWORD ret_len = 0;
    DWORD ui = 0xDEADBEEFu;
    if (!get_info(tok, TOK_INFO_UIACCESS, &ui, sizeof(ui), &ret_len) || ret_len != sizeof(ui)) {
        CloseHandle(tok);
        return 0;
    }
    snap->ui_access = ui;

    DWORD et = 0;
    ret_len = 0;
    if (!get_info(tok, TOK_INFO_ELEVATION_TYPE, &et, sizeof(et), &ret_len) || ret_len != sizeof(et)) {
        CloseHandle(tok);
        return 0;
    }
    snap->elev_type = et;

    DWORD ev = 0xDEADBEEFu;
    ret_len = 0;
    if (!get_info(tok, TOK_INFO_ELEVATION, &ev, sizeof(ev), &ret_len) || ret_len != sizeof(ev)) {
        CloseHandle(tok);
        return 0;
    }
    snap->elevation = ev;

    DWORD need = 0;
    SetLastError(0);
    if (get_info(tok, TOK_INFO_PRIVILEGES, NULL, 0, &need) ||
        GetLastError() != ERROR_INSUFFICIENT_BUFFER ||
        need == 0 || need > sizeof(snap->priv_bytes)) {
        CloseHandle(tok);
        return 0;
    }
    ret_len = 0;
    if (!get_info(tok, TOK_INFO_PRIVILEGES, snap->priv_bytes, need, &ret_len) || ret_len != need) {
        CloseHandle(tok);
        return 0;
    }
    snap->priv_len = ret_len;

    if (!CloseHandle(tok)) {
        return 0;
    }
    return 1;
}

typedef struct {
    CreateWinExWFn  create_win;
    DestroyWinFn    destroy_win;
    GetWindowBandFn get_band;
    OpenProcTokenFn open_tok;
    GetTokenInfoFn  get_tok_info;
    HINSTANCE       hinst;
    LPCWSTR         cls_name;
    HWND            main_pre_topmost;
    HWND            main_desk_owner;
    HWND            main_uia_owner;
    int             after_enable;
    int             ok;
} WorkerArgs;

static DWORD WINAPI band_worker(LPVOID param) {
    WorkerArgs *w = (WorkerArgs *)param;
    w->ok = 0;

    DWORD band = 0;
    if (!w->after_enable) {
        // Before NtUserSetProcessUIAccessZorder: topmost popup & ordinary both ZBID_DESKTOP.
        HWND wt_top = w->create_win(WS_EX_TOPMOST, w->cls_name, L"WPreTop", WS_POPUP,
                                    10, 10, 80, 60, NULL, NULL, w->hinst, NULL);
        HWND wt_ord = w->create_win(0, w->cls_name, L"WPreOrd", WS_OVERLAPPEDWINDOW,
                                    20, 20, 100, 80, NULL, NULL, w->hinst, NULL);
        if (!wt_top || !wt_ord) {
            if (wt_top) w->destroy_win(wt_top);
            if (wt_ord) w->destroy_win(wt_ord);
            return 1;
        }
        int good = 1;
        if (!query_band_unaligned(w->get_band, wt_top, &band, 0x40110001u) || band != ZBID_DESKTOP) good = 0;
        if (!query_band_unaligned(w->get_band, wt_ord, &band, 0x40110002u) || band != ZBID_DESKTOP) good = 0;
        if (!query_band_unaligned(w->get_band, w->main_pre_topmost, &band, 0x40110003u) || band != ZBID_DESKTOP) good = 0;
        if (!w->destroy_win(wt_top)) good = 0;
        if (!w->destroy_win(wt_ord)) good = 0;
        if (!good) return 2;
        w->ok = 1;
        return 0;
    }

    // After NtUserSetProcessUIAccessZorder on main thread: worker inherits process flag.
    HWND wt_top = w->create_win(WS_EX_TOPMOST, w->cls_name, L"WPostTop", WS_POPUP,
                                10, 10, 80, 60, NULL, NULL, w->hinst, NULL);
    HWND wt_ord = w->create_win(0, w->cls_name, L"WPostOrd", WS_OVERLAPPEDWINDOW,
                                20, 20, 100, 80, NULL, NULL, w->hinst, NULL);
    HWND wt_pop = w->create_win(0, w->cls_name, L"WPostPop", WS_POPUP,
                                25, 25, 80, 60, NULL, NULL, w->hinst, NULL);
    // Cross-thread owned popups: owner's band takes priority over WS_EX_TOPMOST / lack of it.
    HWND wt_own_desk = w->create_win(WS_EX_TOPMOST, w->cls_name, L"WOwnDesk", WS_POPUP,
                                     30, 30, 70, 50, w->main_desk_owner, NULL, w->hinst, NULL);
    HWND wt_own_uia = w->create_win(0, w->cls_name, L"WOwnUia", WS_POPUP,
                                    35, 35, 70, 50, w->main_uia_owner, NULL, w->hinst, NULL);
    // Worker-local child windows inherit parent's band.
    HWND wt_ch_desk = w->create_win(WS_EX_TOPMOST, w->cls_name, L"WChDesk", WS_CHILD,
                                    0, 0, 24, 24, wt_ord, NULL, w->hinst, NULL);
    HWND wt_ch_uia = w->create_win(0, w->cls_name, L"WChUia", WS_CHILD,
                                   0, 0, 24, 24, wt_top, NULL, w->hinst, NULL);
    if (!wt_top || !wt_ord || !wt_pop || !wt_own_desk || !wt_own_uia || !wt_ch_desk || !wt_ch_uia) {
        if (wt_ch_uia) w->destroy_win(wt_ch_uia);
        if (wt_ch_desk) w->destroy_win(wt_ch_desk);
        if (wt_own_uia) w->destroy_win(wt_own_uia);
        if (wt_own_desk) w->destroy_win(wt_own_desk);
        if (wt_pop) w->destroy_win(wt_pop);
        if (wt_ord) w->destroy_win(wt_ord);
        if (wt_top) w->destroy_win(wt_top);
        return 3;
    }

    int good = 1;
    if (!query_band_unaligned(w->get_band, wt_top, &band, 0x40120001u) || band != ZBID_UIACCESS) good = 0;
    if (!query_band_unaligned(w->get_band, wt_ord, &band, 0x40120002u) || band != ZBID_DESKTOP) good = 0;
    if (!query_band_unaligned(w->get_band, wt_pop, &band, 0x40120003u) || band != ZBID_DESKTOP) good = 0;
    if (!query_band_unaligned(w->get_band, wt_own_desk, &band, 0x40120004u) || band != ZBID_DESKTOP) good = 0;
    if (!query_band_unaligned(w->get_band, wt_own_uia, &band, 0x40120005u) || band != ZBID_UIACCESS) good = 0;
    if (!query_band_unaligned(w->get_band, wt_ch_desk, &band, 0x40120006u) || band != ZBID_DESKTOP) good = 0;
    if (!query_band_unaligned(w->get_band, wt_ch_uia, &band, 0x40120007u) || band != ZBID_UIACCESS) good = 0;

    // Cross-thread observation of main thread's pre-existing vs post-call windows.
    if (!query_band_unaligned(w->get_band, w->main_pre_topmost, &band, 0x40120008u) || band != ZBID_DESKTOP) good = 0;
    if (!query_band_unaligned(w->get_band, w->main_uia_owner, &band, 0x40120009u) || band != ZBID_UIACCESS) good = 0;

    // TokenUIAccess remains 0 on the worker thread too.
    TokenSnapshot wsnap;
    if (!snapshot_process_token(w->open_tok, w->get_tok_info, &wsnap) || wsnap.ui_access != 0u) good = 0;

    if (!w->destroy_win(wt_ch_uia)) good = 0;
    if (!w->destroy_win(wt_ch_desk)) good = 0;
    if (!w->destroy_win(wt_own_uia)) good = 0;
    if (!w->destroy_win(wt_own_desk)) good = 0;
    if (!w->destroy_win(wt_pop)) good = 0;
    if (!w->destroy_win(wt_ord)) good = 0;
    if (!w->destroy_win(wt_top)) good = 0;
    if (!good) return 4;

    w->ok = 1;
    return 0;
}

int main(void) {
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE adv  = LoadLibraryA("advapi32.dll");
    CHECK(u32 && w32u && adv);
    CHECK(is_port_builtin(u32) && is_port_builtin(w32u) && is_port_builtin(adv));

    BIND(w32u, NtUserSetProcessUIAccessZorder, SetProcUIAccessZorderFn);
    BIND(w32u, NtUserGetWindowBand, GetWindowBandFn);
    BIND(w32u, NtUserSetWindowBand, SetWindowBandFn);
    BIND(w32u, NtUserSetShellWindowEx, SetShellFn);
    BIND(w32u, NtUserAcquireIAMKey, AcquireKeyFn);
    BIND(w32u, NtUserEnableIAMAccess, EnableIamFn);
    BIND(adv,  OpenProcessToken, OpenProcTokenFn);
    BIND(adv,  GetTokenInformation, GetTokenInfoFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);
    g_def_proc = pDefWindowProcW;

    // ------------------------------------------------------------------
    // 1. Baseline token snapshot (guest UAC-off, TokenUIAccess == 0)
    // ------------------------------------------------------------------
    TokenSnapshot tok_before;
    CHECK(snapshot_process_token(pOpenProcessToken, pGetTokenInformation, &tok_before));
    CHECK(tok_before.ui_access == 0u);
    CHECK(tok_before.elev_type == TOK_ELEVATION_TYPE_DEF);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = band401_wndproc;
    wc.hInstance     = hinst;
    wc.lpszClassName = L"ZeroBand401Cls";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND w_desk = pGetDesktopWindow();
    CHECK(w_desk != NULL);

    // ------------------------------------------------------------------
    // 2. Pre-call windows (all must land in ZBID_DESKTOP = 1)
    // ------------------------------------------------------------------
    HWND w_pre_ord     = pCreateWindowExW(0, wc.lpszClassName, L"PreOrd", WS_OVERLAPPEDWINDOW,
                                          0, 0, 140, 100, NULL, NULL, hinst, NULL);
    HWND w_pre_topmost = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"PreTop", WS_POPUP,
                                          10, 10, 100, 80, NULL, NULL, hinst, NULL);
    HWND w_pre_owned   = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"PreOwn", WS_POPUP,
                                          20, 20, 80, 60, w_pre_ord, NULL, hinst, NULL);
    HWND w_pre_child   = pCreateWindowExW(0, wc.lpszClassName, L"PreCh", WS_CHILD,
                                          0, 0, 40, 30, w_pre_ord, NULL, hinst, NULL);
    CHECK(w_pre_ord && w_pre_topmost && w_pre_owned && w_pre_child);

    DWORD band = 0;
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_desk, &band, 0x40100001u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_pre_ord, &band, 0x40100002u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_pre_topmost, &band, 0x40100003u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_pre_owned, &band, 0x40100004u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_pre_child, &band, 0x40100005u) && band == ZBID_DESKTOP);

    // Pre-call worker thread confirms ZBID_DESKTOP before enabling UIAccess Z-order.
    WorkerArgs pre_w = {
        pCreateWindowExW, pDestroyWindow, pNtUserGetWindowBand,
        pOpenProcessToken, pGetTokenInformation,
        hinst, wc.lpszClassName, w_pre_topmost, w_pre_ord, NULL, 0, 0
    };
    HANDLE th_pre = CreateThread(NULL, 0, band_worker, &pre_w, 0, NULL);
    CHECK(th_pre != NULL);
    CHECK(WaitForSingleObject(th_pre, 5000) == WAIT_OBJECT_0);
    DWORD exit_code = 0xFFFFFFFFu;
    CHECK(GetExitCodeThread(th_pre, &exit_code) && exit_code == 0u && pre_w.ok == 1);
    CHECK(CloseHandle(th_pre));

    // ------------------------------------------------------------------
    // 3. Enable process UIAccess Z-order (returns TRUE, preserves LastError)
    // ------------------------------------------------------------------
    SetLastError(0x4010BEEFu);
    CHECK(pNtUserSetProcessUIAccessZorder() == TRUE);
    CHECK(GetLastError() == 0x4010BEEFu);

    // Sticky & idempotent repeat call.
    SetLastError(0x4010CAFEu);
    CHECK(pNtUserSetProcessUIAccessZorder() == TRUE);
    CHECK(GetLastError() == 0x4010CAFEu);

    // ------------------------------------------------------------------
    // 4. Existing windows are NOT retroactively promoted
    // ------------------------------------------------------------------
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_desk, &band, 0x40100010u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_pre_ord, &band, 0x40100011u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_pre_topmost, &band, 0x40100012u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_pre_owned, &band, 0x40100013u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_pre_child, &band, 0x40100014u) && band == ZBID_DESKTOP);

    // ------------------------------------------------------------------
    // 5. Post-call window creation matrix
    // ------------------------------------------------------------------
    // New unowned WS_EX_TOPMOST popup and desktop-parented WS_EX_TOPMOST popup -> ZBID_UIACCESS (2).
    HWND w_post_topmost   = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"PostTop", WS_POPUP,
                                             15, 15, 110, 90, NULL, NULL, hinst, NULL);
    HWND w_post_desk_top  = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"PostDeskTop", WS_POPUP,
                                             20, 20, 90, 70, w_desk, NULL, hinst, NULL);
    // New ordinary non-topmost top-level windows & HWND_MESSAGE window -> ZBID_DESKTOP (1).
    HWND w_post_ord       = pCreateWindowExW(0, wc.lpszClassName, L"PostOrd", WS_OVERLAPPEDWINDOW,
                                             30, 30, 140, 100, NULL, NULL, hinst, NULL);
    HWND w_post_pop_plain = pCreateWindowExW(0, wc.lpszClassName, L"PostPop", WS_POPUP,
                                             35, 35, 90, 70, NULL, NULL, hinst, NULL);
    HWND w_post_msg_top   = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"PostMsg", 0,
                                             0, 0, 16, 16, HWND_MESSAGE, NULL, hinst, NULL);
    CHECK(w_post_topmost && w_post_desk_top && w_post_ord && w_post_pop_plain && w_post_msg_top);

    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_post_topmost, &band, 0x40100020u) && band == ZBID_UIACCESS);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_post_desk_top, &band, 0x40100021u) && band == ZBID_UIACCESS);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_post_ord, &band, 0x40100022u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_post_pop_plain, &band, 0x40100023u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_post_msg_top, &band, 0x40100024u) && band == ZBID_DESKTOP);

    // Owned popups: owner's band takes priority over WS_EX_TOPMOST (both directions).
    HWND w_own_by_desk_tm  = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"OwnDeskTm", WS_POPUP,
                                              40, 40, 80, 60, w_post_ord, NULL, hinst, NULL);
    HWND w_own_by_pre_tm   = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"OwnPreTm", WS_POPUP,
                                              42, 42, 80, 60, w_pre_topmost, NULL, hinst, NULL);
    HWND w_own_by_uia_ord  = pCreateWindowExW(0, wc.lpszClassName, L"OwnUiaOrd", WS_POPUP,
                                              45, 45, 80, 60, w_post_topmost, NULL, hinst, NULL);
    HWND w_own_by_uia_tm   = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"OwnUiaTm", WS_POPUP,
                                              50, 50, 80, 60, w_post_topmost, NULL, hinst, NULL);
    CHECK(w_own_by_desk_tm && w_own_by_pre_tm && w_own_by_uia_ord && w_own_by_uia_tm);

    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_own_by_desk_tm, &band, 0x40100030u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_own_by_pre_tm, &band, 0x40100031u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_own_by_uia_ord, &band, 0x40100032u) && band == ZBID_UIACCESS);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_own_by_uia_tm, &band, 0x40100033u) && band == ZBID_UIACCESS);

    // Child windows: inherit parent band; WS_EX_TOPMOST on a child never promotes out of desktop band.
    HWND w_ch_desk    = pCreateWindowExW(0, wc.lpszClassName, L"ChDesk", WS_CHILD,
                                         0, 0, 32, 24, w_post_ord, NULL, hinst, NULL);
    HWND w_ch_desk_tm = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"ChDeskTm", WS_CHILD,
                                         4, 4, 32, 24, w_post_ord, NULL, hinst, NULL);
    HWND w_ch_uia     = pCreateWindowExW(0, wc.lpszClassName, L"ChUia", WS_CHILD,
                                         0, 0, 32, 24, w_post_topmost, NULL, hinst, NULL);
    HWND w_ch_uia_tm  = pCreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"ChUiaTm", WS_CHILD,
                                         4, 4, 32, 24, w_post_topmost, NULL, hinst, NULL);
    CHECK(w_ch_desk && w_ch_desk_tm && w_ch_uia && w_ch_uia_tm);

    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_ch_desk, &band, 0x40100040u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_ch_desk_tm, &band, 0x40100041u) && band == ZBID_DESKTOP);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_ch_uia, &band, 0x40100042u) && band == ZBID_UIACCESS);
    CHECK(query_band_unaligned(pNtUserGetWindowBand, w_ch_uia_tm, &band, 0x40100043u) && band == ZBID_UIACCESS);

    // ------------------------------------------------------------------
    // 6. Cross-thread process-wide behavior
    // ------------------------------------------------------------------
    WorkerArgs post_w = {
        pCreateWindowExW, pDestroyWindow, pNtUserGetWindowBand,
        pOpenProcessToken, pGetTokenInformation,
        hinst, wc.lpszClassName, w_pre_topmost, w_post_ord, w_post_topmost, 1, 0
    };
    HANDLE th_post = CreateThread(NULL, 0, band_worker, &post_w, 0, NULL);
    CHECK(th_post != NULL);
    CHECK(WaitForSingleObject(th_post, 5000) == WAIT_OBJECT_0);
    exit_code = 0xFFFFFFFFu;
    CHECK(GetExitCodeThread(th_post, &exit_code) && exit_code == 0u && post_w.ok == 1);
    CHECK(CloseHandle(th_post));

    // UIAccess at creation is distinct from IAM permission to move bands.
    CHECK(!pNtUserSetWindowBand(w_post_pop_plain, NULL, ZBID_UIACCESS));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    uint64_t key = 0;
    CHECK(pNtUserSetShellWindowEx(w_pre_ord, w_pre_ord));
    CHECK(pNtUserAcquireIAMKey(&key) && key);
    CHECK(pNtUserEnableIAMAccess(&key, TRUE));
    revoke_iam = pNtUserEnableIAMAccess;
    read_band = pNtUserGetWindowBand;
    iam_key = &key;
    revoke_target = w_post_pop_plain;
    CHECK(!pNtUserSetWindowBand(w_post_pop_plain, HWND_BOTTOM, ZBID_UIACCESS));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(revoked && observed_band == ZBID_DESKTOP);
    CHECK(pNtUserGetWindowBand(w_post_pop_plain, &band) && band == ZBID_DESKTOP);
    CHECK(pNtUserEnableIAMAccess(&key, TRUE));
    CHECK(pNtUserSetWindowBand(w_post_pop_plain, NULL, ZBID_UIACCESS));
    CHECK(pNtUserGetWindowBand(w_post_pop_plain, &band) && band == ZBID_UIACCESS);
    CHECK(pNtUserEnableIAMAccess(&key, FALSE));
    CHECK(!pNtUserSetWindowBand(w_post_pop_plain, NULL, ZBID_DESKTOP));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pNtUserGetWindowBand(w_post_pop_plain, &band) && band == ZBID_UIACCESS);
    CHECK(pNtUserEnableIAMAccess(&key, TRUE));
    CHECK(pNtUserSetWindowBand(w_post_pop_plain, NULL, ZBID_DESKTOP));
    CHECK(pNtUserEnableIAMAccess(&key, FALSE));

    // ------------------------------------------------------------------
    // 7. Token UIAccess & privileges strictly unchanged (zero mutations)
    // ------------------------------------------------------------------
    TokenSnapshot tok_after;
    CHECK(snapshot_process_token(pOpenProcessToken, pGetTokenInformation, &tok_after));
    CHECK(tok_after.ui_access == 0u);
    CHECK(tok_after.elev_type == tok_before.elev_type);
    CHECK(tok_after.elevation == tok_before.elevation);
    CHECK(tok_after.priv_len == tok_before.priv_len);
    CHECK(memcmp(tok_before.priv_bytes, tok_after.priv_bytes, tok_before.priv_len) == 0);

    // ------------------------------------------------------------------
    // 8. Negative & bounded checked guest memory on NtUserGetWindowBand
    // ------------------------------------------------------------------
    SetLastError(0);
    CHECK(!pNtUserGetWindowBand(NULL, &band));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    HWND bogus = (HWND)(uintptr_t)0xDEADBEEFULL;
    SetLastError(0);
    CHECK(!pNtUserGetWindowBand(bogus, &band));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(!pNtUserGetWindowBand(w_post_topmost, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    unsigned char *pages = (unsigned char *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    unsigned char *ro_page = pages + 0x4000;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_READONLY, &old_prot));

    wr_u32(ro_page - 4, 0, 0xCAFEBABEu);
    SetLastError(0);
    CHECK(!pNtUserGetWindowBand(w_post_topmost, (DWORD *)ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(!pNtUserGetWindowBand(w_post_topmost, (DWORD *)(ro_page - 2)));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);

    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_NOACCESS, &old_prot));
    SetLastError(0);
    CHECK(!pNtUserGetWindowBand(w_post_topmost, (DWORD *)ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // ------------------------------------------------------------------
    // 9. Teardown & destroyed-HWND rejection
    // ------------------------------------------------------------------
    CHECK(pDestroyWindow(w_ch_uia_tm));
    CHECK(pDestroyWindow(w_ch_uia));
    CHECK(pDestroyWindow(w_ch_desk_tm));
    CHECK(pDestroyWindow(w_ch_desk));
    CHECK(pDestroyWindow(w_own_by_uia_tm));
    CHECK(pDestroyWindow(w_own_by_uia_ord));
    CHECK(pDestroyWindow(w_own_by_pre_tm));
    CHECK(pDestroyWindow(w_own_by_desk_tm));
    CHECK(pDestroyWindow(w_post_msg_top));
    CHECK(pDestroyWindow(w_post_pop_plain));
    CHECK(pDestroyWindow(w_post_ord));
    CHECK(pDestroyWindow(w_post_desk_top));
    CHECK(pDestroyWindow(w_post_topmost));
    CHECK(pDestroyWindow(w_pre_child));
    CHECK(pDestroyWindow(w_pre_owned));
    CHECK(pDestroyWindow(w_pre_topmost));
    CHECK(pDestroyWindow(w_pre_ord));

    SetLastError(0);
    CHECK(!pNtUserGetWindowBand(w_post_topmost, &band));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    CHECK(pUnregisterClassW(wc.lpszClassName, hinst));
    puts("PASS zero_band401");
    return 0;
}
