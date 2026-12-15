// Dynamic Win64 guest test for shdocvw.dll private ordinal-only (-noname)
// exports #116 (DDECreatePostNotify) and #117 (DDEHandleViewFolderNotify).
//
// Verified against WS03 SP2 x64 static PE/PDBs:
// - shdocvw.dll  #116 RVA 0x2fd10  -> shell32.dll #82  RVA 0x928b0
// - shdocvw.dll  #117 RVA 0x10ea80 -> shell32.dll #202 RVA 0x2a9590
// - shell32.dll  GetDDECommands 0xaacf0, DoDDE_ViewFolder 0xabae0
// - browseui.dll SHOpenFolderWindow 0x24850 / slot 11 call 0x52cda
//
// Strictly guest-local; restores all temporary files, windows, and registry keys.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                    0x4000u
#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_S_OK                         ((HRESULT)0x00000000L)
#define G_E_NOINTERFACE                ((HRESULT)0x80004002L)
#define G_E_POINTER                    ((HRESULT)0x80004003L)
#define G_E_FAIL                       ((HRESULT)0x80004005L)

#define G_ERROR_FILE_NOT_FOUND         2u
#define G_ERROR_NOT_SUPPORTED          50u
#define G_ERROR_INVALID_PARAMETER      87u
#define G_ERROR_NOACCESS               998u
#define G_ERROR_INVALID_WINDOW_HANDLE  1400u

#define G_SBSP_VIEW_FOLDER             0x0011u
#define G_SBSP_EXPLORE_FOLDER          0x0021u
#define G_SBCMDID_EXPLORE_LATCH        0x0023u
#define G_OLECMDF_LATCHED              0x0004u

#define G_CABINETSTATE_NEW_WINDOW      0x00000020u
#define G_SSF_SEPPROCESS               0x00080000u

#pragma pack(push, 4)
typedef struct {
    HWND     hwndFrom;
    UINT_PTR idFrom;
    UINT     code;
    DWORD    _pad;
    WCHAR    wszCommand[520];
    DWORD    dwHotKey;
    HMONITOR hMonitor;
} G_DDEPOSTNOTIFY;
#pragma pack(pop)

_Static_assert(sizeof(G_DDEPOSTNOTIFY) == 0x434u, "packed DDEPOSTNOTIFY size");
_Static_assert(offsetof(G_DDEPOSTNOTIFY, wszCommand) == 0x18u, "wszCommand offset");
_Static_assert(offsetof(G_DDEPOSTNOTIFY, dwHotKey) == 0x428u, "dwHotKey offset");
_Static_assert(offsetof(G_DDEPOSTNOTIFY, hMonitor) == 0x42cu, "hMonitor offset");

typedef struct {
    DWORD cmdID;
    DWORD cmdf;
} G_OLECMD;

typedef void *  (WINAPI *fn_DDECreatePostNotify)(const void *pdpn);
typedef BOOL    (WINAPI *fn_DDEHandleViewFolderNotify)(void *psb, HWND hwnd, const void *pdpn);

typedef ATOM    (WINAPI *fn_RegisterClassW)(const WNDCLASSW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetShellWindow)(void);
typedef BOOL    (WINAPI *fn_SetShellWindow)(HWND);

typedef LONG    (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);

typedef UINT    (WINAPI *fn_ILGetSize)(const void *pidl);
typedef BOOL    (WINAPI *fn_SHGetPathFromIDListW)(const void *pidl, LPWSTR pszPath);
typedef void    (WINAPI *fn_SHGetSetSettings)(void *lpss, DWORD dwMask, BOOL bSet);

typedef HANDLE  (WINAPI *fn_SHAllocShared)(const void *pvData, DWORD dwSize, DWORD dwProcessId);
typedef void *  (WINAPI *fn_SHLockShared)(HANDLE hData, DWORD dwProcessId);
typedef BOOL    (WINAPI *fn_SHUnlockShared)(void *pvData);
typedef BOOL    (WINAPI *fn_SHFreeShared)(HANDLE hData, DWORD dwProcessId);

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IOleCommandTarget = {
    0xB722BCCBu, 0x4E68u, 0x101Bu, {0xA2, 0xBC, 0x00, 0xAA, 0x00, 0x40, 0x47, 0x70}};
static const GUID kCGID_Explorer = {
    0x000214D0u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};

static fn_DefWindowProcW       g_DefWindowProcW = NULL;
static fn_ILGetSize            g_ILGetSize = NULL;
static fn_SHGetPathFromIDListW g_SHGetPathFromIDListW = NULL;

static BOOL guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static BOOL path_eq_i(const WCHAR *a, const WCHAR *b) {
    while (*a && *b) {
        WCHAR ca = *a++;
        WCHAR cb = *b++;
        if (ca >= L'A' && ca <= L'Z') ca = (WCHAR)(ca + (L'a' - L'A'));
        if (cb >= L'A' && cb <= L'Z') cb = (WCHAR)(cb + (L'a' - L'A'));
        if (ca != cb) return FALSE;
    }
    return *a == 0 && *b == 0;
}

static void fill_post_notify(
    G_DDEPOSTNOTIFY *out,
    const WCHAR *cmd,
    DWORD hotkey,
    HMONITOR hmon,
    BYTE tail_fill
) {
    memset(out, 0, sizeof(*out));
    out->hwndFrom = (HWND)(uintptr_t)0x00012340u;
    out->idFrom   = (UINT_PTR)0x0042u;
    out->code     = 0xFFFFFDDAu;
    out->_pad     = 0x11223344u;
    size_t len = wcslen(cmd);
    if (len >= 520u) len = 519u;
    memcpy(out->wszCommand, cmd, (len + 1u) * sizeof(WCHAR));
    if (tail_fill != 0u && len + 1u < 520u) {
        BYTE *tail = (BYTE *)&out->wszCommand[len + 1u];
        size_t tail_bytes = (520u - (len + 1u)) * sizeof(WCHAR);
        memset(tail, tail_fill, tail_bytes);
    }
    out->dwHotKey = hotkey;
    out->hMonitor = hmon;
}

// ---- Guest COM IOleCommandTarget ----

typedef struct MockOct MockOct;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(MockOct *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(MockOct *);
    ULONG   (WINAPI *Release)(MockOct *);
    HRESULT (WINAPI *QueryStatus)(MockOct *, const GUID *, ULONG, G_OLECMD *, void *);
    HRESULT (WINAPI *Exec)(MockOct *, const GUID *, DWORD, DWORD, void *, void *);
} MockOctVtbl;

struct MockOct {
    const MockOctVtbl *vtbl;
    LONG               refs;
    BOOL               latch;
    DWORD              query_calls;
};

static HRESULT WINAPI oct_qi(MockOct *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    if (guid_eq(riid, &kIID_IUnknown) || guid_eq(riid, &kIID_IOleCommandTarget)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}

static ULONG WINAPI oct_addref(MockOct *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI oct_release(MockOct *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI oct_query_status(
    MockOct *self,
    const GUID *group,
    ULONG count,
    G_OLECMD *cmds,
    void *text
) {
    (void)text;
    if (!group || count != 1u || !cmds || !guid_eq(group, &kCGID_Explorer)) {
        return G_E_FAIL;
    }
    self->query_calls++;
    if (cmds[0].cmdID == G_SBCMDID_EXPLORE_LATCH && self->latch) {
        cmds[0].cmdf = G_OLECMDF_LATCHED;
    } else {
        cmds[0].cmdf = 0u;
    }
    return G_S_OK;
}

static HRESULT WINAPI oct_exec(
    MockOct *self, const GUID *g, DWORD id, DWORD opt, void *in_v, void *out_v
) {
    (void)self; (void)g; (void)id; (void)opt; (void)in_v; (void)out_v;
    return G_E_FAIL;
}

static const MockOctVtbl kOctVtbl = {
    oct_qi, oct_addref, oct_release, oct_query_status, oct_exec
};

// ---- Guest COM IShellBrowser (slots 0..11, BrowseObject at slot 11 / +0x58) ----

typedef struct MockBrowser MockBrowser;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(MockBrowser *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(MockBrowser *);
    ULONG   (WINAPI *Release)(MockBrowser *);
    HRESULT (WINAPI *Slot3)(MockBrowser *);
    HRESULT (WINAPI *Slot4)(MockBrowser *);
    HRESULT (WINAPI *Slot5)(MockBrowser *);
    HRESULT (WINAPI *Slot6)(MockBrowser *);
    HRESULT (WINAPI *Slot7)(MockBrowser *);
    HRESULT (WINAPI *Slot8)(MockBrowser *);
    HRESULT (WINAPI *Slot9)(MockBrowser *);
    HRESULT (WINAPI *Slot10)(MockBrowser *);
    HRESULT (WINAPI *BrowseObject)(MockBrowser *, const void *pidl, UINT wFlags);
} MockBrowserVtbl;

struct MockBrowser {
    const MockBrowserVtbl *vtbl;
    LONG                   refs;
    DWORD                  addref_calls;
    DWORD                  release_calls;
    DWORD                  browse_calls;
    UINT                   last_flags;
    UINT                   last_pidl_size;
    WCHAR                  last_path[MAX_PATH];
    HRESULT                browse_hr;
    MockOct               *oct;
};

static HRESULT WINAPI sb_qi(MockBrowser *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    if (guid_eq(riid, &kIID_IOleCommandTarget)) {
        if (self->oct != NULL) {
            oct_addref(self->oct);
            *ppv = self->oct;
            return G_S_OK;
        }
        *ppv = NULL;
        return G_E_NOINTERFACE;
    }
    if (guid_eq(riid, &kIID_IUnknown)) {
        InterlockedIncrement(&self->refs);
        self->addref_calls++;
        *ppv = self;
        return G_S_OK;
    }
    *ppv = NULL;
    return G_E_NOINTERFACE;
}

static ULONG WINAPI sb_addref(MockBrowser *self) {
    self->addref_calls++;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI sb_release(MockBrowser *self) {
    self->release_calls++;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI sb_unused(MockBrowser *self) {
    (void)self;
    return G_E_FAIL;
}

static HRESULT WINAPI sb_browse_object(MockBrowser *self, const void *pidl, UINT wFlags) {
    self->browse_calls++;
    self->last_flags = wFlags;
    self->last_pidl_size = pidl ? g_ILGetSize(pidl) : 0u;
    self->last_path[0] = 0;
    if (pidl) {
        (void)g_SHGetPathFromIDListW(pidl, self->last_path);
    }
    return self->browse_hr;
}

static const MockBrowserVtbl kSbVtbl = {
    sb_qi, sb_addref, sb_release,
    sb_unused, sb_unused, sb_unused, sb_unused,
    sb_unused, sb_unused, sb_unused, sb_unused,
    sb_browse_object
};

static const MockBrowserVtbl kBadSlot11Vtbl = {
    sb_qi, sb_addref, sb_release,
    sb_unused, sb_unused, sb_unused, sb_unused,
    sb_unused, sb_unused, sb_unused, sb_unused,
    NULL
};

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    return g_DefWindowProcW(hwnd, msg, w, l);
}

static BOOL write_cabinet_state(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    BOOL new_window_mode
) {
    static const WCHAR kSub[] =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\CabinetState";
    BYTE blob[12];
    memset(blob, 0, sizeof(blob));
    blob[0] = 12u;
    blob[2] = 2u;
    DWORD flags = 0x010Au | (new_window_mode ? G_CABINETSTATE_NEW_WINDOW : 0u);
    memcpy(blob + 4, &flags, sizeof(flags));
    blob[8] = 96u;
    HKEY hk = NULL;
    DWORD disp = 0u;
    if (pCreate(HKEY_CURRENT_USER, kSub, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &hk, &disp) != 0) {
        return FALSE;
    }
    LONG rc = pSet(hk, L"Settings", 0u, REG_BINARY, blob, (DWORD)sizeof(blob));
    pClose(hk);
    return rc == 0;
}

int main(void) {
    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    HMODULE user32  = LoadLibraryW(L"user32.dll");
    HMODULE advapi  = LoadLibraryW(L"advapi32.dll");
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    CHECK(shdocvw && user32 && advapi && shell32 && shlwapi);

    // 1. Private ordinal-only (-noname) export visibility for #116 and #117.
    fn_DDECreatePostNotify pCreate =
        (fn_DDECreatePostNotify)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(116));
    fn_DDEHandleViewFolderNotify pHandle =
        (fn_DDEHandleViewFolderNotify)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(117));
    CHECK(pCreate != NULL && pHandle != NULL);
    CHECK(GetProcAddress(shdocvw, "DDECreatePostNotify") == NULL);
    CHECK(GetProcAddress(shdocvw, "DDEHandleViewFolderNotify") == NULL);
    CHECK(GetProcAddress(shdocvw, "#116") == NULL);
    CHECK(GetProcAddress(shdocvw, "#117") == NULL);

    GET(user32, fn_RegisterClassW, RegisterClassW);
    GET(user32, fn_UnregisterClassW, UnregisterClassW);
    GET(user32, fn_CreateWindowExW, CreateWindowExW);
    GET(user32, fn_DestroyWindow, DestroyWindow);
    GET(user32, fn_DefWindowProcW, DefWindowProcW);
    GET(user32, fn_GetShellWindow, GetShellWindow);
    GET(user32, fn_SetShellWindow, SetShellWindow);
    g_DefWindowProcW = pDefWindowProcW;

    GET(advapi, fn_RegOpenKeyExW, RegOpenKeyExW);
    GET(advapi, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(advapi, fn_RegQueryValueExW, RegQueryValueExW);
    GET(advapi, fn_RegSetValueExW, RegSetValueExW);
    GET(advapi, fn_RegDeleteValueW, RegDeleteValueW);
    GET(advapi, fn_RegCloseKey, RegCloseKey);

    GET(shell32, fn_ILGetSize, ILGetSize);
    GET(shell32, fn_SHGetPathFromIDListW, SHGetPathFromIDListW);
    GET(shell32, fn_SHGetSetSettings, SHGetSetSettings);
    g_ILGetSize = pILGetSize;
    g_SHGetPathFromIDListW = pSHGetPathFromIDListW;

    fn_SHAllocShared  pSHAllocShared  = (fn_SHAllocShared)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(7));
    fn_SHLockShared   pSHLockShared   = (fn_SHLockShared)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(8));
    fn_SHUnlockShared pSHUnlockShared = (fn_SHUnlockShared)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(9));
    fn_SHFreeShared   pSHFreeShared   = (fn_SHFreeShared)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(10));
    CHECK(pSHAllocShared && pSHLockShared && pSHUnlockShared && pSHFreeShared);

    // Save existing CabinetState\Settings so we restore cleanly on exit.
    static const WCHAR kCabSub[] =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\CabinetState";
    BOOL had_cab = FALSE;
    BYTE saved_cab[64];
    DWORD saved_cab_len = (DWORD)sizeof(saved_cab);
    {
        HKEY hk = NULL;
        if (pRegOpenKeyExW(HKEY_CURRENT_USER, kCabSub, 0u, KEY_READ, &hk) == 0) {
            DWORD ty = 0u;
            if (pRegQueryValueExW(hk, L"Settings", NULL, &ty, saved_cab, &saved_cab_len) == 0) {
                had_cab = TRUE;
            }
            pRegCloseKey(hk);
        }
    }
    CHECK(write_cabinet_state(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, FALSE));

    // Create isolated temp directory, subfolder, and regular file in guest VFS.
    WCHAR temp_base[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_base);
    CHECK(tlen > 0u && tlen < MAX_PATH - 64u);
    while (tlen > 0u && (temp_base[tlen - 1u] == L'\\' || temp_base[tlen - 1u] == L'/')) {
        temp_base[--tlen] = 0;
    }
    DWORD pid = GetCurrentProcessId();
    WCHAR root_dir[MAX_PATH];
    WCHAR sub_dir[MAX_PATH];
    WCHAR leaf_file[MAX_PATH];
    CHECK(swprintf(root_dir, MAX_PATH, L"%ls\\pf_dde438_%lu", temp_base, (unsigned long)pid) > 0);
    CHECK(swprintf(sub_dir, MAX_PATH, L"%ls\\Folder", root_dir) > 0);
    CHECK(swprintf(leaf_file, MAX_PATH, L"%ls\\leaf.txt", root_dir) > 0);
    (void)CreateDirectoryW(root_dir, NULL);
    CHECK(CreateDirectoryW(sub_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    {
        HANDLE hf = CreateFileW(
            leaf_file, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        DWORD written = 0u;
        CHECK(WriteFile(hf, "dde438", 6u, &written, NULL) && written == 6u);
        CHECK(CloseHandle(hf));
    }

    // Allocate 2 * 16 KiB pages with second page PAGE_NOACCESS for guard-boundary checks.
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // 2. DDECreatePostNotify (#116): packed 0x434 LocalAlloc copy + unaligned + guard + rejections.
    WCHAR cmd_view[520];
    WCHAR cmd_explore[520];
    WCHAR cmd_shellfile[520];
    CHECK(swprintf(cmd_view, 520, L"[ViewFolder(\"%ls\", :0, 1)]", sub_dir) > 0);
    CHECK(swprintf(cmd_explore, 520, L"  [  eXpLoReFoLdEr ( \"%ls\" , :0 , 5 )  ]  ", sub_dir) > 0);
    CHECK(swprintf(cmd_shellfile, 520, L"[ShellFile(\"%ls\")]", leaf_file) > 0);

    G_DDEPOSTNOTIFY src_view;
    fill_post_notify(&src_view, cmd_view, 0x00410203u, (HMONITOR)(uintptr_t)0x1122334455667788ULL, 0xA5u);

    BYTE unaligned_buf[sizeof(G_DDEPOSTNOTIFY) + 8u];
    memset(unaligned_buf, 0x5Au, sizeof(unaligned_buf));
    memcpy(unaligned_buf + 1u, &src_view, sizeof(src_view));
    BYTE snapshot_buf[sizeof(unaligned_buf)];
    memcpy(snapshot_buf, unaligned_buf, sizeof(unaligned_buf));

    void *copy_view = pCreate(unaligned_buf + 1u);
    CHECK(copy_view != NULL);
    CHECK(LocalSize((HLOCAL)copy_view) == 0x434u);
    CHECK(memcmp(copy_view, &src_view, 0x434u) == 0);
    CHECK(memcmp(unaligned_buf, snapshot_buf, sizeof(unaligned_buf)) == 0);

    G_DDEPOSTNOTIFY src_exp;
    fill_post_notify(&src_exp, cmd_explore, 0x77u, (HMONITOR)(uintptr_t)0xCAFEBABE12345678ULL, 0x3Cu);
    void *copy_exp = pCreate(&src_exp);
    CHECK(copy_exp != NULL);
    CHECK(LocalSize((HLOCAL)copy_exp) == 0x434u);
    CHECK(memcmp(copy_exp, &src_exp, 0x434u) == 0);

    G_DDEPOSTNOTIFY src_sf;
    fill_post_notify(&src_sf, cmd_shellfile, 0u, NULL, 0u);
    void *copy_sf = pCreate(&src_sf);
    CHECK(copy_sf != NULL);
    CHECK(LocalSize((HLOCAL)copy_sf) == 0x434u);
    CHECK(memcmp(copy_sf, &src_sf, 0x434u) == 0);

    // Exact-fit before guard page succeeds; straddling into guard page fails with ERROR_NOACCESS.
    BYTE *exact = guard - 0x434u;
    memcpy(exact, &src_view, 0x434u);
    void *copy_exact = pCreate(exact);
    CHECK(copy_exact != NULL);
    CHECK(memcmp(copy_exact, &src_view, 0x434u) == 0);
    CHECK(LocalFree((HLOCAL)copy_exact) == NULL);

    BYTE *straddle = guard - 0x433u;
    memcpy(straddle, &src_view, 0x433u);
    SetLastError(0u);
    CHECK(pCreate(straddle) == NULL);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    SetLastError(0u);
    CHECK(pCreate(NULL) == NULL);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    // Reject unsupported/malformed DDE commands in DDECreatePostNotify.
    static const WCHAR *const kBadCreateCmds[] = {
        L"",
        L"   ",
        L"[CreateGroup(\"Startup\")]",
        L"[FindFolder(\"C:\\\\\")]",
        L"[ConfirmCabinetID()]",
        L"[UnknownCmd(\"x\")]",
        L"[ViewFolder(\"unterminated]",
        L"[ViewFolder(C:\\a[bad], :0, 1)]",
        L"[ViewFolder(\"C:\\a\", :0, 1)][BadCmd()]",
    };
    for (size_t i = 0; i < sizeof(kBadCreateCmds) / sizeof(kBadCreateCmds[0]); ++i) {
        G_DDEPOSTNOTIFY bad;
        fill_post_notify(&bad, kBadCreateCmds[i], 0u, NULL, 0u);
        CHECK(pCreate(&bad) == NULL);
    }

    // Reject unterminated 520-WCHAR wszCommand field.
    G_DDEPOSTNOTIFY unterminated;
    memset(&unterminated, 0, sizeof(unterminated));
    for (size_t i = 0; i < 520u; ++i) unterminated.wszCommand[i] = L'A';
    SetLastError(0u);
    CHECK(pCreate(&unterminated) == NULL);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    // 3. DDEHandleViewFolderNotify (#117): live guest IShellBrowser slot 11 + verified flags.
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroBrowseDde438Wnd";
    CHECK(pRegisterClassW(&wc) != 0);
    HWND hwnd = pCreateWindowExW(
        0u, wc.lpszClassName, L"Host438", WS_POPUP,
        0, 0, 32, 32, NULL, NULL, wc.hInstance, NULL);
    CHECK(hwnd != NULL);

    MockBrowser sb;
    memset(&sb, 0, sizeof(sb));
    sb.vtbl = &kSbVtbl;
    sb.refs = 1;
    sb.browse_hr = G_S_OK;

    // 3a. Round-trip ViewFolder copy -> slot 11 with 0x0011 (SBSP_SAMEBROWSER | SBSP_OPENMODE).
    CHECK(pHandle(&sb, hwnd, copy_view) == TRUE);
    CHECK(sb.browse_calls == 1u);
    CHECK(sb.last_flags == G_SBSP_VIEW_FOLDER);
    CHECK(sb.last_pidl_size > 2u);
    CHECK(path_eq_i(sb.last_path, sub_dir));
    CHECK(sb.refs == 1 && sb.addref_calls == sb.release_calls && sb.addref_calls >= 1u);
    CHECK(LocalFree((HLOCAL)copy_view) == NULL);

    // 3b. Round-trip ExploreFolder copy -> slot 11 with 0x0021 (SBSP_SAMEBROWSER | SBSP_EXPLOREMODE).
    CHECK(pHandle(&sb, NULL, copy_exp) == TRUE);
    CHECK(sb.browse_calls == 2u);
    CHECK(sb.last_flags == G_SBSP_EXPLORE_FOLDER);
    CHECK(path_eq_i(sb.last_path, sub_dir));
    CHECK(sb.refs == 1 && sb.addref_calls == sb.release_calls);
    CHECK(LocalFree((HLOCAL)copy_exp) == NULL);

    // 3c. Direct param1 path, param1-missing fallback + PathQualify, unaligned +1 pdpn.
    WCHAR cmd_buf[520];
    G_DDEPOSTNOTIFY dpn;
    CHECK(swprintf(cmd_buf, 520, L"[ViewFolder(\"\", \"%ls\", 1)]", sub_dir) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    memcpy(unaligned_buf + 1u, &dpn, sizeof(dpn));
    CHECK(pHandle(&sb, hwnd, unaligned_buf + 1u) == TRUE);
    CHECK(sb.browse_calls == 3u && sb.last_flags == G_SBSP_VIEW_FOLDER);
    CHECK(path_eq_i(sb.last_path, sub_dir));

    CHECK(swprintf(cmd_buf, 520, L"[ViewFolder(\"%ls\\..\\Folder\", \"%ls\\missing\", 1)]", sub_dir, root_dir) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    CHECK(pHandle(&sb, NULL, &dpn) == TRUE);
    CHECK(sb.browse_calls == 4u && sb.last_flags == G_SBSP_VIEW_FOLDER);
    CHECK(path_eq_i(sb.last_path, sub_dir));

    // 3d. Non-folder ViewFolder -> rejected (COF_CREATENEWWINDOW, no spawn); ExploreFolder allows it.
    CHECK(swprintf(cmd_buf, 520, L"[ViewFolder(\"%ls\", :0, 1)]", leaf_file) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    SetLastError(0u);
    CHECK(pHandle(&sb, NULL, &dpn) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(sb.browse_calls == 4u);

    CHECK(swprintf(cmd_buf, 520, L"[ExploreFolder(\"%ls\", :0, 1)]", leaf_file) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    CHECK(pHandle(&sb, NULL, &dpn) == TRUE);
    CHECK(sb.browse_calls == 5u && sb.last_flags == G_SBSP_EXPLORE_FOLDER);
    CHECK(path_eq_i(sb.last_path, leaf_file));

    // 4. Reject ShellFile, wrong arity, URL, raw :ptr, and :handle:pid WITHOUT freeing shared handle.
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, copy_sf) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(LocalFree((HLOCAL)copy_sf) == NULL);

    static const char kSharedPayload[6] = "SH438";
    HANDLE h_shared = pSHAllocShared(kSharedPayload, 6u, pid);
    CHECK(h_shared != NULL);
    CHECK(swprintf(
        cmd_buf, 520, L"[ViewFolder(\"%ls\", :%llu:%lu, 1)]",
        sub_dir, (unsigned long long)(uintptr_t)h_shared, (unsigned long)pid) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &dpn) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    // Verify shared handle was NOT freed by DDEHandleViewFolderNotify.
    void *locked = pSHLockShared(h_shared, pid);
    CHECK(locked != NULL);
    CHECK(memcmp(locked, kSharedPayload, 6u) == 0);
    CHECK(pSHUnlockShared(locked) == TRUE);
    CHECK(pSHFreeShared(h_shared, pid) == TRUE);

    // Raw integer PIDL pointer :4096, URL, wrong arity, missing path, CreateGroup.
    CHECK(swprintf(cmd_buf, 520, L"[ViewFolder(\"%ls\", :4096, 1)]", sub_dir) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &dpn) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    fill_post_notify(&dpn, L"[ViewFolder(\"http://example.com\", :0, 1)]", 0u, NULL, 0u);
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &dpn) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    CHECK(swprintf(cmd_buf, 520, L"[ViewFolder(\"%ls\", :0)]", sub_dir) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &dpn) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    CHECK(swprintf(cmd_buf, 520, L"[ViewFolder(\"%ls\", :0, 1, extra)]", sub_dir) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &dpn) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    CHECK(swprintf(cmd_buf, 520, L"[ViewFolder(\"%ls\\missing_leaf\", :0, 1)]", root_dir) > 0);
    fill_post_notify(&dpn, cmd_buf, 0u, NULL, 0u);
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &dpn) == FALSE);
    CHECK(GetLastError() == G_ERROR_FILE_NOT_FOUND);

    fill_post_notify(&dpn, L"[CreateGroup(\"Startup\")]", 0u, NULL, 0u);
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &dpn) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(sb.browse_calls == 5u);

    // 5. NULL psb, dead hwnd, bad vtable slot 11, guard-page pdpn, and BrowseObject E_FAIL.
    SetLastError(0u);
    CHECK(pHandle(NULL, hwnd, &src_view) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    SetLastError(0u);
    CHECK(pHandle(&sb, (HWND)(uintptr_t)0x00123456u, &src_view) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    MockBrowser bad_sb;
    memset(&bad_sb, 0, sizeof(bad_sb));
    bad_sb.vtbl = &kBadSlot11Vtbl;
    bad_sb.refs = 1;
    SetLastError(0u);
    CHECK(pHandle(&bad_sb, hwnd, &src_view) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(bad_sb.addref_calls == 0u && bad_sb.browse_calls == 0u);

    SetLastError(0u);
    CHECK(pHandle(guard, hwnd, &src_view) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, straddle) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    sb.browse_hr = G_E_FAIL;
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &src_view) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(sb.browse_calls == 6u);
    CHECK(sb.refs == 1 && sb.addref_calls == sb.release_calls);
    sb.browse_hr = G_S_OK;

    // 6. CABINETSTATE.fNewWindowMode + IOleCommandTarget(CGID_Explorer, 0x23) latch override.
    CHECK(write_cabinet_state(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, TRUE));
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &src_view) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    SetLastError(0u);
    CHECK(pHandle(&sb, hwnd, &src_exp) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(sb.browse_calls == 6u);

    MockOct oct;
    memset(&oct, 0, sizeof(oct));
    oct.vtbl = &kOctVtbl;
    oct.refs = 1;
    oct.latch = TRUE;
    sb.oct = &oct;
    CHECK(pHandle(&sb, hwnd, &src_exp) == TRUE);
    CHECK(oct.query_calls == 1u && oct.refs == 1);
    CHECK(sb.browse_calls == 7u && sb.last_flags == G_SBSP_EXPLORE_FOLDER);
    CHECK(sb.refs == 1 && sb.addref_calls == sb.release_calls);
    sb.oct = NULL;
    CHECK(write_cabinet_state(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, FALSE));

    // 7. SeparateProcess with hwnd == GetShellWindow() -> rejected (no explorer.exe spawn).
    if (pGetShellWindow() == NULL && pSetShellWindow(hwnd)) {
        DWORD ss_old[8];
        memset(ss_old, 0, sizeof(ss_old));
        pSHGetSetSettings(ss_old, G_SSF_SEPPROCESS, FALSE);
        DWORD ss_on[8];
        memset(ss_on, 0, sizeof(ss_on));
        ss_on[7] = 1u;
        pSHGetSetSettings(ss_on, G_SSF_SEPPROCESS, TRUE);

        SetLastError(0u);
        CHECK(pHandle(&sb, hwnd, &src_view) == FALSE);
        CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);
        CHECK(sb.browse_calls == 7u);

        pSHGetSetSettings(ss_old, G_SSF_SEPPROCESS, TRUE);
    }

    // 8. Cleanup all guest-local resources and restore registry.
    {
        HKEY hk = NULL;
        if (pRegOpenKeyExW(HKEY_CURRENT_USER, kCabSub, 0u, KEY_ALL_ACCESS, &hk) == 0) {
            if (had_cab) {
                (void)pRegSetValueExW(hk, L"Settings", 0u, REG_BINARY, saved_cab, saved_cab_len);
            } else {
                (void)pRegDeleteValueW(hk, L"Settings");
            }
            pRegCloseKey(hk);
        }
    }
    CHECK(pDestroyWindow(hwnd));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(DeleteFileW(leaf_file));
    CHECK(RemoveDirectoryW(sub_dir));
    CHECK(RemoveDirectoryW(root_dir));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(shlwapi));
    CHECK(FreeLibrary(shell32));
    CHECK(FreeLibrary(advapi));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(shdocvw));

    puts("PASS zero_browsedde438");
    return 0;
}
