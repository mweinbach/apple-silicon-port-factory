// Dynamic Win64 guest regression for shdocvw.dll private ordinal #115
// (CreateFromDesktop) implemented in crates/win32-rt/src/misc/shdocvw/folder438.rs.
//
// Verified Windows Server 2003 SP2 x64 PE/PDB evidence:
// - shdocvw.dll (SHA-256 17ea7a0abaf1417babaeee46f72ab0cd174a4f4f44e0502e3730ae5def786ede,
//   shdocvw.pdb GUID F9D86C68FE0C4F86A53FCE957B1E68F62):
//   - #115 CreateFromDesktop (RVA 0x12f7c0 / +2 0x12f7c2), ILRootedCreateIDList (0x152130),
//     CLSID_ShellDesktop (0x1f5f0), Str_SetPtrA thunk (0x158eb0 -> comctl32!#234),
//     SHCreateFromDesktop delay thunk (0x15a300 -> browseui!#106).
// - browseui.dll (SHA-256 b769d7478599017f87689deee5f52807bd9610f2e76c64d216082b196c25362a,
//   browseui.pdb GUID 4D8A92881F474DB3A8224BCD559E504F2):
//   - #106 SHCreateFromDesktop (RVA 0x76580), FindRootedDesktop (0x759e0),
//     FindRootEnumProc (0x75940), ConvertNFItoHNFBLOCK (0x75b40),
//     ConvertHNFBLOCKtoNFI (0x75da0), CProxyDesktop::ProxyWndProc (0x76300).
// - shell32.dll (SHA-256 706654d933e6882e6fe3b9ff23bbb124e7b57ac84ba1cc62dc2cade7fef2073f,
//   shell32.pdb GUID F94FE95108674A2B836DBDE4FCD92EB82):
//   - #68 SHGetSetSettings, #100 SHRestricted, #152 ILGetSize, #155 ILFree,
//     #189 ILCreateFromPathA.
//
// Strictly guest-local; restores all temporary windows, classes, registry values,
// shared blocks, and virtual allocations before exit.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

#define PAGE_STRIDE                 0x4000u
#define NFI_SIZE                    0x50u
#define HNF_HEADER_SIZE             0x44u
#define CWM_COMMANDLINE             0x040Bu
#define CWM_COMPAREROOT             0x040Du

#define COF_CREATENEWWINDOW         0x00000001u
#define COF_EXPLORE                 0x00000008u
#define COF_NEWROOT                 0x00000010u
#define COF_ROOTCLASS               0x00000020u
#define COF_INPROC                  0x00000400u
#define COF_HASHMONITOR             0x00008000u
#define COF_SEPARATEPROCESS         0x00020000u
#define COF_PARSEPATHW              0x02000000u

#ifndef ERROR_INVALID_DATA
#define ERROR_INVALID_DATA          13u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED         50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER     87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS              998u
#endif

typedef struct {
    void     *psz;
    void     *pidl;
    DWORD     uFlags;
    int       nShow;
    BYTE      reserved[0x20];
    void     *pidlRoot;
    BYTE      clsid[16];
} TEST_NEWFOLDERINFO;

_Static_assert(sizeof(TEST_NEWFOLDERINFO) == 0x50, "NEWFOLDERINFO x64 size");
_Static_assert(offsetof(TEST_NEWFOLDERINFO, psz) == 0x00, "psz offset");
_Static_assert(offsetof(TEST_NEWFOLDERINFO, pidl) == 0x08, "pidl offset");
_Static_assert(offsetof(TEST_NEWFOLDERINFO, uFlags) == 0x10, "uFlags offset");
_Static_assert(offsetof(TEST_NEWFOLDERINFO, nShow) == 0x14, "nShow offset");
_Static_assert(offsetof(TEST_NEWFOLDERINFO, pidlRoot) == 0x38, "pidlRoot offset");
_Static_assert(offsetof(TEST_NEWFOLDERINFO, clsid) == 0x40, "clsid offset");

typedef BOOL    (WINAPI *fn_CreateFromDesktop)(void *);
typedef void   *(WINAPI *fn_SHLockShared)(HANDLE, DWORD);
typedef BOOL    (WINAPI *fn_SHUnlockShared)(void *);
typedef BOOL    (WINAPI *fn_SHFreeShared)(HANDLE, DWORD);
typedef DWORD   (WINAPI *fn_SHGetValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD *, void *, DWORD *);
typedef DWORD   (WINAPI *fn_SHSetValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, const void *, DWORD);
typedef DWORD   (WINAPI *fn_SHDeleteValueW)(HKEY, LPCWSTR, LPCWSTR);
typedef UINT    (WINAPI *fn_ILGetSize)(const void *);
typedef void    (WINAPI *fn_ILFree)(void *);
typedef BOOL    (WINAPI *fn_Str_SetPtrA)(LPSTR *, LPCSTR);
typedef void   *(WINAPI *fn_CoTaskMemAlloc)(SIZE_T);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindow)(HWND);
typedef HWND    (WINAPI *fn_GetShellWindow)(void);
typedef BOOL    (WINAPI *fn_SetShellWindow)(HWND);
typedef BOOL    (WINAPI *fn_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef BOOL    (WINAPI *fn_TranslateMessage)(const MSG *);
typedef LRESULT (WINAPI *fn_DispatchMessageW)(const MSG *);

static fn_SHLockShared   g_lock_shared = NULL;
static fn_SHUnlockShared g_unlock_shared = NULL;
static fn_SHFreeShared   g_free_shared = NULL;
static fn_ILGetSize      g_il_get_size = NULL;
static fn_DefWindowProcW g_def_wnd_proc = NULL;
static fn_DestroyWindow  g_destroy_window = NULL;

static int    g_cmd_count = 0;
static HWND   g_cmd_hwnd = NULL;
static WPARAM g_cmd_wparam = 0;
static HANDLE g_cmd_handle = NULL;
static BYTE   g_cmd_bytes[4096];
static DWORD  g_cmd_len = 0;

static int    g_cmp_count = 0;
static DWORD  g_cmp_pid = 0;
static HANDLE g_cmp_handle = NULL;
static BYTE   g_cmp_pidl[256];
static UINT   g_cmp_pidl_len = 0;
static HWND   g_proxy_accept_hwnd = NULL;
static BOOL   g_proxy_self_destroy = FALSE;
static TEST_NEWFOLDERINFO *g_change_request = NULL;

static void reset_obs(void) {
    g_cmd_count = 0;
    g_cmd_hwnd = NULL;
    g_cmd_wparam = 0;
    g_cmd_handle = NULL;
    g_cmd_len = 0;
    memset(g_cmd_bytes, 0, sizeof(g_cmd_bytes));

    g_cmp_count = 0;
    g_cmp_pid = 0;
    g_cmp_handle = NULL;
    g_cmp_pidl_len = 0;
    memset(g_cmp_pidl, 0, sizeof(g_cmp_pidl));
}

static DWORD rd_u32(const BYTE *buf, size_t off) {
    DWORD v = 0;
    memcpy(&v, buf + off, sizeof(v));
    return v;
}

static LRESULT CALLBACK desktop_consumer_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    if (msg == CWM_COMMANDLINE) {
        DWORD pid = GetCurrentProcessId();
        HANDLE hnf = (HANDLE)(uintptr_t)lParam;
        g_cmd_count++;
        g_cmd_hwnd = hwnd;
        g_cmd_wparam = wParam;
        g_cmd_handle = hnf;
        g_cmd_len = 0;

        BYTE *p = (BYTE *)g_lock_shared(hnf, pid);
        if (p != NULL) {
            DWORD cb = rd_u32(p, 0x00);
            if (cb >= HNF_HEADER_SIZE && cb <= sizeof(g_cmd_bytes)) {
                memcpy(g_cmd_bytes, p, cb);
                g_cmd_len = cb;
            }
            g_unlock_shared(p);
        }
        g_free_shared(hnf, pid);
        return 1;
    }

    if (msg == CWM_COMPAREROOT) {
        DWORD pid = (DWORD)wParam;
        HANDLE h_pidl = (HANDLE)(uintptr_t)lParam;
        g_cmp_count++;
        g_cmp_pid = pid;
        g_cmp_handle = h_pidl;
        g_cmp_pidl_len = 0;

        BYTE *p = (BYTE *)g_lock_shared(h_pidl, pid);
        if (p != NULL) {
            UINT sz = g_il_get_size(p);
            if (sz > 0 && sz <= sizeof(g_cmp_pidl)) {
                memcpy(g_cmp_pidl, p, sz);
                g_cmp_pidl_len = sz;
            }
            g_unlock_shared(p);
        }
        if (g_change_request && hwnd == g_proxy_accept_hwnd) {
            g_change_request->nShow = 3;
            g_change_request = NULL;
        }
        if (g_proxy_self_destroy) {
            g_destroy_window(hwnd);
            return 1;
        }
        return (hwnd == g_proxy_accept_hwnd) ? 1 : 0;
    }

    return g_def_wnd_proc(hwnd, msg, wParam, lParam);
}

static void drain_msgs(
    fn_PeekMessageW pPeek,
    fn_TranslateMessage pTranslate,
    fn_DispatchMessageW pDispatch
) {
    MSG msg;
    for (int i = 0; i < 64; i++) {
        if (!pPeek(&msg, NULL, 0, 0, PM_REMOVE)) {
            break;
        }
        pTranslate(&msg);
        pDispatch(&msg);
    }
}

static DWORD read_startup_hotkey(void) {
    STARTUPINFOW si;
    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    GetStartupInfoW(&si);
    DWORD hk = 0;
    memcpy(&hk, ((const BYTE *)&si) + 0x50, sizeof(hk));
    return hk;
}

int main(void) {
    HMODULE shdocvw = LoadLibraryA("shdocvw.dll");
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE shell32 = LoadLibraryA("shell32.dll");
    HMODULE user32 = LoadLibraryA("user32.dll");
    HMODULE comctl32 = LoadLibraryA("comctl32.dll");
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    CHECK(shdocvw != NULL && shlwapi != NULL && shell32 != NULL);
    CHECK(user32 != NULL && comctl32 != NULL && ole32 != NULL);

    // #115 must be private ordinal-only (-noname).
    fn_CreateFromDesktop pCreateFromDesktop =
        (fn_CreateFromDesktop)(void *)GetProcAddress(shdocvw, (LPCSTR)(uintptr_t)115);
    CHECK(pCreateFromDesktop != NULL);
    CHECK(GetProcAddress(shdocvw, "CreateFromDesktop") == NULL);

    BIND(shlwapi, fn_SHLockShared, SHLockShared);
    BIND(shlwapi, fn_SHUnlockShared, SHUnlockShared);
    BIND(shlwapi, fn_SHFreeShared, SHFreeShared);
    BIND(shlwapi, fn_SHGetValueW, SHGetValueW);
    BIND(shlwapi, fn_SHSetValueW, SHSetValueW);
    BIND(shlwapi, fn_SHDeleteValueW, SHDeleteValueW);
    BIND(shell32, fn_ILGetSize, ILGetSize);
    BIND(shell32, fn_ILFree, ILFree);
    BIND(comctl32, fn_Str_SetPtrA, Str_SetPtrA);
    BIND(ole32, fn_CoTaskMemAlloc, CoTaskMemAlloc);

    BIND(user32, fn_RegisterClassExW, RegisterClassExW);
    BIND(user32, fn_UnregisterClassW, UnregisterClassW);
    BIND(user32, fn_CreateWindowExW, CreateWindowExW);
    BIND(user32, fn_DestroyWindow, DestroyWindow);
    BIND(user32, fn_DefWindowProcW, DefWindowProcW);
    BIND(user32, fn_IsWindow, IsWindow);
    BIND(user32, fn_GetShellWindow, GetShellWindow);
    BIND(user32, fn_SetShellWindow, SetShellWindow);
    BIND(user32, fn_PeekMessageW, PeekMessageW);
    BIND(user32, fn_TranslateMessage, TranslateMessage);
    BIND(user32, fn_DispatchMessageW, DispatchMessageW);

    g_lock_shared = p_SHLockShared;
    g_unlock_shared = p_SHUnlockShared;
    g_free_shared = p_SHFreeShared;
    g_il_get_size = p_ILGetSize;
    g_def_wnd_proc = p_DefWindowProcW;
    g_destroy_window = p_DestroyWindow;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    DWORD pid = GetCurrentProcessId();

    static const BYTE sample_pidl[8] = { 0x06, 0x00, 0x31, 0x5A, 0x42, 0x00, 0x00, 0x00 };
    static const BYTE shell_desktop_clsid[16] = {
        0x00, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
        0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46
    };
    static const BYTE custom_clsid[16] = {
        0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80,
        0x90, 0xA0, 0xB0, 0xC0, 0xD0, 0xE0, 0xF0, 0x01
    };

    // 1. NULL and missing-desktop rejections (no spawning, no mutation).
    SetLastError(0);
    CHECK(pCreateFromDesktop(NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    TEST_NEWFOLDERINFO nfi;
    memset(&nfi, 0, sizeof(nfi));
    nfi.pidl = (void *)sample_pidl;
    nfi.uFlags = COF_CREATENEWWINDOW | COF_EXPLORE;
    nfi.nShow = 1;
    SetLastError(0);
    CHECK(pCreateFromDesktop(&nfi) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(p_GetShellWindow() == NULL);

    // 2. Register real guest shell desktop window via SetShellWindow.
    static const WCHAR kShellClass[] = L"ZeroFolder438Shell";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = desktop_consumer_proc;
    wc.hInstance = hinst;
    wc.lpszClassName = kShellClass;
    CHECK(p_RegisterClassExW(&wc) != 0);

    HWND shell_hwnd = p_CreateWindowExW(
        0, kShellClass, L"Folder438Desktop", WS_POPUP,
        0, 0, 64, 64, NULL, NULL, hinst, NULL
    );
    CHECK(shell_hwnd != NULL);
    CHECK(p_SetShellWindow(shell_hwnd) == TRUE);
    CHECK(p_GetShellWindow() == shell_hwnd);

    // 3. Reject unsupported flags (COF_SEPARATEPROCESS, COF_INPROC) & malformed PIDL.
    nfi.uFlags = COF_SEPARATEPROCESS;
    SetLastError(0);
    CHECK(pCreateFromDesktop(&nfi) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    nfi.uFlags = COF_INPROC;
    SetLastError(0);
    CHECK(pCreateFromDesktop(&nfi) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    BYTE bad_pidl[4] = { 0x01, 0x00, 0x00, 0x00 };
    nfi.pidl = bad_pidl;
    nfi.uFlags = COF_CREATENEWWINDOW;
    SetLastError(0);
    CHECK(pCreateFromDesktop(&nfi) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_DATA);

    // 4. Guard-page boundary & unaligned NFI + exact 0x44 HNFBLOCK serialization.
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // Truncated NFI straddling guard page -> ERROR_NOACCESS.
    SetLastError(0);
    CHECK(pCreateFromDesktop(pages + PAGE_STRIDE - (NFI_SIZE - 1u)) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Exact 0x50 NFI flush against guard page succeeds.
    reset_obs();
    static const WCHAR kWidePath[] = L"C:\\Folder438\\Target";
    DWORD exact_flags = COF_CREATENEWWINDOW | COF_EXPLORE | COF_HASHMONITOR | COF_PARSEPATHW;
    memset(&nfi, 0, sizeof(nfi));
    nfi.psz = (void *)kWidePath;
    nfi.pidl = (void *)sample_pidl;
    nfi.uFlags = exact_flags;
    nfi.nShow = 3;

    BYTE *boundary_pfi = pages + PAGE_STRIDE - NFI_SIZE;
    memcpy(boundary_pfi, &nfi, NFI_SIZE);
    CHECK(pCreateFromDesktop(boundary_pfi) == TRUE);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);

    CHECK(g_cmd_count == 1);
    CHECK(g_cmd_hwnd == shell_hwnd);
    CHECK(g_cmd_wparam == 0);
    DWORD expected_w_bytes = (DWORD)((wcslen(kWidePath) + 1u) * sizeof(WCHAR));
    DWORD expected_total = HNF_HEADER_SIZE + sizeof(sample_pidl) + 8u + expected_w_bytes;
    CHECK(g_cmd_len == expected_total);
    CHECK(rd_u32(g_cmd_bytes, 0x00) == expected_total);
    CHECK(rd_u32(g_cmd_bytes, 0x04) == exact_flags);
    CHECK(rd_u32(g_cmd_bytes, 0x08) == 3u);
    CHECK(rd_u32(g_cmd_bytes, 0x0C) == 0u);
    CHECK(rd_u32(g_cmd_bytes, 0x10) == read_startup_hotkey());
    for (size_t off = 0x14; off < 0x34; off += 4) {
        CHECK(rd_u32(g_cmd_bytes, off) == 0u);
    }
    DWORD off_pidl = rd_u32(g_cmd_bytes, 0x34);
    DWORD off_sel = rd_u32(g_cmd_bytes, 0x38);
    DWORD off_root = rd_u32(g_cmd_bytes, 0x3C);
    DWORD off_psz = rd_u32(g_cmd_bytes, 0x40);
    CHECK(off_pidl == HNF_HEADER_SIZE);
    CHECK(off_sel == 0u);
    CHECK(off_root == HNF_HEADER_SIZE + sizeof(sample_pidl));
    CHECK(off_psz == HNF_HEADER_SIZE + sizeof(sample_pidl) + 8u);
    CHECK(memcmp(g_cmd_bytes + off_pidl, sample_pidl, sizeof(sample_pidl)) == 0);
    BYTE zeros8[8] = { 0 };
    CHECK(memcmp(g_cmd_bytes + off_root, zeros8, 8) == 0);
    CHECK(memcmp(g_cmd_bytes + off_psz, kWidePath, expected_w_bytes) == 0);
    // Consumer freed the HNFBLOCK; re-locking must fail.
    CHECK(p_SHLockShared(g_cmd_handle, pid) == NULL);

    // Odd-aligned NFI succeeds as well.
    reset_obs();
    BYTE *odd_pfi = pages + 1;
    memcpy(odd_pfi, &nfi, NFI_SIZE);
    CHECK(pCreateFromDesktop(odd_pfi) == TRUE);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);
    CHECK(g_cmd_count == 1 && g_cmd_len == expected_total);

    // 5. Read-only NFI on rooted mutation -> ERROR_NOACCESS before mutating.
    memset(&nfi, 0, sizeof(nfi));
    nfi.uFlags = COF_NEWROOT;
    nfi.pidlRoot = (void *)sample_pidl;
    memcpy(pages, &nfi, NFI_SIZE);
    CHECK(VirtualProtect(pages, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);
    SetLastError(0);
    CHECK(pCreateFromDesktop(pages) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualProtect(pages, PAGE_STRIDE, PAGE_READWRITE, &old_prot) == TRUE);

    // 6. Rooted pidlRoot normalization: custom CLSID (COF_NEWROOT | COF_ROOTCLASS)
    //    and default CLSID_ShellDesktop (COF_NEWROOT only).
    reset_obs();
    BYTE *root_copy = (BYTE *)p_CoTaskMemAlloc(sizeof(sample_pidl));
    CHECK(root_copy != NULL);
    memcpy(root_copy, sample_pidl, sizeof(sample_pidl));
    memset(&nfi, 0, sizeof(nfi));
    nfi.uFlags = COF_NEWROOT | COF_ROOTCLASS | COF_EXPLORE;
    nfi.nShow = 1;
    nfi.pidlRoot = root_copy;
    memcpy(nfi.clsid, custom_clsid, 16);

    CHECK(pCreateFromDesktop(&nfi) == TRUE);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);
    CHECK(nfi.pidl != NULL);
    CHECK(nfi.uFlags == COF_EXPLORE);
    CHECK(nfi.pidlRoot == NULL);
    BYTE zeros16[16] = { 0 };
    CHECK(memcmp(nfi.clsid, zeros16, 16) == 0);

    const BYTE *rp = (const BYTE *)nfi.pidl;
    WORD expected_item_cb = (WORD)(0x14u + sizeof(sample_pidl));
    WORD got_item_cb = 0;
    memcpy(&got_item_cb, rp, 2);
    CHECK(got_item_cb == expected_item_cb);
    CHECK(rp[2] == 0x1Eu && rp[3] == 0x00u);
    CHECK(memcmp(rp + 4, custom_clsid, 16) == 0);
    CHECK(memcmp(rp + 0x14, sample_pidl, sizeof(sample_pidl)) == 0);
    CHECK(rp[expected_item_cb] == 0 && rp[expected_item_cb + 1] == 0);
    CHECK(g_cmd_count == 1);
    CHECK(rd_u32(g_cmd_bytes, 0x04) == COF_EXPLORE);
    CHECK(memcmp(g_cmd_bytes + rd_u32(g_cmd_bytes, 0x34), rp, expected_item_cb + 2u) == 0);
    p_ILFree(nfi.pidl);

    reset_obs();
    BYTE *root_copy2 = (BYTE *)p_CoTaskMemAlloc(sizeof(sample_pidl));
    CHECK(root_copy2 != NULL);
    memcpy(root_copy2, sample_pidl, sizeof(sample_pidl));
    memset(&nfi, 0, sizeof(nfi));
    nfi.uFlags = COF_NEWROOT;
    nfi.nShow = 1;
    nfi.pidlRoot = root_copy2;
    memcpy(nfi.clsid, custom_clsid, 16);
    CHECK(pCreateFromDesktop(&nfi) == TRUE);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);
    CHECK(nfi.pidl != NULL && nfi.uFlags == 0u && nfi.pidlRoot == NULL);
    CHECK(memcmp(((const BYTE *)nfi.pidl) + 4, shell_desktop_clsid, 16) == 0);
    p_ILFree(nfi.pidl);

    // 7. Legacy ANSI path normalization (PathIsURLA preserved; relative combined via Str_SetPtrA).
    reset_obs();
    char url_buf[] = "http://example.invalid/folder438";
    memset(&nfi, 0, sizeof(nfi));
    nfi.psz = url_buf;
    nfi.nShow = 1;
    CHECK(pCreateFromDesktop(&nfi) == TRUE);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);
    CHECK(nfi.psz == (void *)url_buf);
    CHECK(g_cmd_count == 1);

    reset_obs();
    char rel_buf[] = "rel_folder438";
    memset(&nfi, 0, sizeof(nfi));
    nfi.psz = rel_buf;
    nfi.nShow = 1;
    CHECK(pCreateFromDesktop(&nfi) == TRUE);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);
    CHECK(nfi.psz != NULL && nfi.psz != (void *)rel_buf);
    CHECK(strstr((const char *)nfi.psz, "rel_folder438") != NULL);
    CHECK(p_Str_SetPtrA((LPSTR *)&nfi.psz, NULL) == TRUE);
    CHECK(nfi.psz == NULL);

    // 8. Separate-process Proxy Desktop routing via DesktopProcess=1 and WM_USER+13.
    static const WCHAR kExplorerKey[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer";
    static const WCHAR kDesktopProcVal[] = L"DesktopProcess";
    DWORD prev_dp = 0, prev_cb = sizeof(prev_dp);
    BOOL had_prev_dp = (p_SHGetValueW(
        HKEY_CURRENT_USER, kExplorerKey, kDesktopProcVal, NULL, &prev_dp, &prev_cb
    ) == ERROR_SUCCESS && prev_cb == sizeof(prev_dp));
    DWORD dp_one = 1u;
    CHECK(p_SHSetValueW(
        HKEY_CURRENT_USER, kExplorerKey, kDesktopProcVal, REG_DWORD, &dp_one, sizeof(dp_one)
    ) == ERROR_SUCCESS);

    static const WCHAR kProxyClass[] = L"Proxy Desktop";
    WNDCLASSEXW pwc;
    memset(&pwc, 0, sizeof(pwc));
    pwc.cbSize = sizeof(pwc);
    pwc.lpfnWndProc = desktop_consumer_proc;
    pwc.hInstance = hinst;
    pwc.lpszClassName = kProxyClass;
    CHECK(p_RegisterClassExW(&pwc) != 0);

    HWND proxy_reject = p_CreateWindowExW(
        0, kProxyClass, kProxyClass, WS_POPUP,
        0, 0, 32, 32, NULL, NULL, hinst, NULL
    );
    HWND proxy_accept = p_CreateWindowExW(
        0, kProxyClass, kProxyClass, WS_POPUP,
        0, 0, 32, 32, NULL, NULL, hinst, NULL
    );
    CHECK(proxy_reject != NULL && proxy_accept != NULL);
    g_proxy_accept_hwnd = proxy_accept;
    g_proxy_self_destroy = FALSE;

    reset_obs();
    memset(&nfi, 0, sizeof(nfi));
    nfi.pidl = (void *)sample_pidl;
    nfi.uFlags = COF_CREATENEWWINDOW;
    nfi.nShow = 1;
    CHECK(pCreateFromDesktop(&nfi) == TRUE);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);

    CHECK(g_cmp_count >= 1);
    CHECK(g_cmp_pid == pid);
    CHECK(g_cmp_pidl_len == sizeof(sample_pidl));
    CHECK(memcmp(g_cmp_pidl, sample_pidl, sizeof(sample_pidl)) == 0);
    // Temporary WM_USER+13 shared PIDL must already be freed.
    CHECK(p_SHLockShared(g_cmp_handle, pid) == NULL);
    // Message must be routed to proxy_accept, NOT shell_hwnd.
    CHECK(g_cmd_count == 1 && g_cmd_hwnd == proxy_accept);

    // A proxy may change the original request during the synchronous comparison.
    reset_obs();
    g_change_request = &nfi;
    CHECK(!pCreateFromDesktop(&nfi));
    CHECK(!g_change_request && nfi.nShow == 3);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);
    CHECK(g_cmd_count == 0 && p_SHLockShared(g_cmp_handle, pid) == NULL);
    nfi.nShow = 1;

    // Self-destroying Proxy Desktop during WM_USER+13 must fail cleanly.
    CHECK(p_DestroyWindow(proxy_reject) == TRUE);
    reset_obs();
    g_proxy_self_destroy = TRUE;
    SetLastError(0);
    CHECK(pCreateFromDesktop(&nfi) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(p_IsWindow(proxy_accept) == FALSE);
    drain_msgs(p_PeekMessageW, p_TranslateMessage, p_DispatchMessageW);
    CHECK(g_cmd_count == 0);
    g_proxy_self_destroy = FALSE;

    // 9. Restore DesktopProcess, destroy shell window, unregister classes, free memory.
    if (had_prev_dp) {
        CHECK(p_SHSetValueW(
            HKEY_CURRENT_USER, kExplorerKey, kDesktopProcVal, REG_DWORD, &prev_dp, sizeof(prev_dp)
        ) == ERROR_SUCCESS);
    } else {
        p_SHDeleteValueW(HKEY_CURRENT_USER, kExplorerKey, kDesktopProcVal);
    }
    CHECK(p_UnregisterClassW(kProxyClass, hinst) == TRUE);
    CHECK(p_DestroyWindow(shell_hwnd) == TRUE);
    CHECK(p_GetShellWindow() == NULL);
    CHECK(p_UnregisterClassW(kShellClass, hinst) == TRUE);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE) == TRUE);

    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(comctl32));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(shell32));
    CHECK(FreeLibrary(shlwapi));
    CHECK(FreeLibrary(shdocvw));

    puts("PASS zero_folder438");
    return 0;
}
