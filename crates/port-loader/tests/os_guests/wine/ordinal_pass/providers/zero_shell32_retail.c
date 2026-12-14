// Dynamic Win64 guest checks for retail-verified shell32.dll guest-local
// exports replacing Wine 12 stubs:
//   #69 (SHGetNetResource, ordinal-only), DragQueryFileAorW,
//   DragQueryInfo (#76), SheSetCurDrive,
//   PrintersGetCommand_RunDLL / RunDLLA / RunDLLW,
//   Printers_AddPrinterPropPages (#212).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

typedef UINT  (WINAPI *sh_get_net_resource_fn)(HANDLE, UINT, void *, UINT);
typedef UINT  (WINAPI *drag_query_file_aorw_fn)(HANDLE, UINT, void *, UINT, BOOL, BOOL);
typedef BOOL  (WINAPI *drag_query_info_fn)(HANDLE, void *);
typedef DWORD (WINAPI *she_set_cur_drive_fn)(int);
typedef void  (WINAPI *printers_cmd_a_fn)(HWND, HINSTANCE, LPCSTR, int);
typedef void  (WINAPI *printers_cmd_w_fn)(HWND, HINSTANCE, LPWSTR, int);
typedef void  (WINAPI *printers_add_pages_fn)(LPCWSTR, void *);

typedef HRESULT (WINAPI *co_init_ex_fn)(LPVOID, DWORD);
typedef void    (WINAPI *co_uninit_fn)(void);
typedef HRESULT (WINAPI *co_reg_class_fn)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *co_revoke_class_fn)(DWORD);
typedef void    (WINAPI *co_task_mem_free_fn)(LPVOID);

typedef LONG (WINAPI *reg_create_key_ex_w_fn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *reg_close_key_fn)(HKEY);
typedef LONG (WINAPI *reg_delete_tree_w_fn)(HKEY, LPCWSTR);

typedef BOOL (WINAPI *add_prop_page_cb_fn)(HANDLE, LPARAM);

typedef struct {
    DWORD  dwScope;
    DWORD  dwType;
    DWORD  dwDisplayType;
    DWORD  dwUsage;
    LPWSTR lpLocalName;
    LPWSTR lpRemoteName;
    LPWSTR lpComment;
    LPWSTR lpProvider;
} TestNetResourceW;

typedef struct {
    UINT   uSize;
    POINT  pt;
    BOOL   fNC;
    LPWSTR lpFileList;
    DWORD  grfKeyState;
} TestDragInfoW;

typedef struct {
    DWORD     dwSize;
    DWORD     dwFlags;
    HWND      hwndParent;
    HINSTANCE hInstance;
    void     *icon_or_name;
    LPCWSTR   pszCaption;
    UINT      nPages;
    UINT      pad0;
    void     *start_page;
    HANDLE   *phpage;
    void     *pfnCallback;
} TestPropSheetHeaderW;

_Static_assert(sizeof(TestNetResourceW) == 0x30, "NETRESOURCEW size");
_Static_assert(offsetof(TestNetResourceW, lpRemoteName) == 0x18, "NETRESOURCEW.lpRemoteName");
_Static_assert(offsetof(TestNetResourceW, lpProvider) == 0x28, "NETRESOURCEW.lpProvider");
_Static_assert(sizeof(TestDragInfoW) == 0x20, "DRAGINFO size");
_Static_assert(offsetof(TestDragInfoW, lpFileList) == 0x10, "DRAGINFO.lpFileList");
_Static_assert(offsetof(TestDragInfoW, grfKeyState) == 0x18, "DRAGINFO.grfKeyState");
_Static_assert(offsetof(TestPropSheetHeaderW, nPages) == 0x28, "PROPSHEETHEADERW.nPages");
_Static_assert(offsetof(TestPropSheetHeaderW, phpage) == 0x38, "PROPSHEETHEADERW.phpage");

static void wr16(BYTE *p, size_t off, uint16_t v) { memcpy(p + off, &v, sizeof(v)); }
static void wr32(BYTE *p, size_t off, uint32_t v) { memcpy(p + off, &v, sizeof(v)); }
static void wr64(BYTE *p, size_t off, uint64_t v) { memcpy(p + off, &v, sizeof(v)); }
static uint32_t rd32(const BYTE *p, size_t off) { uint32_t v = 0; memcpy(&v, p + off, sizeof(v)); return v; }
static int32_t  rdi32(const BYTE *p, size_t off) { int32_t v = 0; memcpy(&v, p + off, sizeof(v)); return v; }
static uint64_t rd64(const BYTE *p, size_t off) { uint64_t v = 0; memcpy(&v, p + off, sizeof(v)); return v; }

static HANDLE alloc_global_copy(const void *src, size_t len) {
    HANDLE h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, len);
    if (!h) return NULL;
    void *p = GlobalLock(h);
    if (!p) {
        GlobalFree(h);
        return NULL;
    }
    memcpy(p, src, len);
    GlobalUnlock(h);
    return h;
}

static size_t build_dropfiles_w(BYTE *buf, int32_t x, int32_t y, uint32_t fnc,
                                const wchar_t *f1, const wchar_t *f2) {
    wr32(buf, 0, 20u);
    wr32(buf, 4, (uint32_t)x);
    wr32(buf, 8, (uint32_t)y);
    wr32(buf, 12, fnc);
    wr32(buf, 16, 1u);
    size_t pos = 20;
    size_t n1 = wcslen(f1) + 1;
    memcpy(buf + pos, f1, n1 * 2);
    pos += n1 * 2;
    if (f2) {
        size_t n2 = wcslen(f2) + 1;
        memcpy(buf + pos, f2, n2 * 2);
        pos += n2 * 2;
    }
    wr16(buf, pos, 0);
    return pos + 2;
}

static size_t build_dropfiles_a(BYTE *buf, int32_t x, int32_t y, uint32_t fnc,
                                const char *f1) {
    wr32(buf, 0, 20u);
    wr32(buf, 4, (uint32_t)x);
    wr32(buf, 8, (uint32_t)y);
    wr32(buf, 12, fnc);
    wr32(buf, 16, 0u);
    size_t pos = 20;
    size_t n1 = strlen(f1) + 1;
    memcpy(buf + pos, f1, n1);
    pos += n1;
    buf[pos++] = 0;
    return pos;
}

static size_t build_dropfiles_win16(BYTE *buf, int16_t x, int16_t y, uint16_t fnc,
                                    const char *f1) {
    wr16(buf, 0, 8u);
    wr16(buf, 2, (uint16_t)x);
    wr16(buf, 4, (uint16_t)y);
    wr16(buf, 6, fnc);
    size_t pos = 8;
    size_t n1 = strlen(f1) + 1;
    memcpy(buf + pos, f1, n1);
    pos += n1;
    buf[pos++] = 0;
    return pos;
}

// ---------------------------------------------------------------------------
// Minimal guest COM IShellExtInit + IShellPropSheetExt + IClassFactory
// ---------------------------------------------------------------------------

static const GUID G_IID_IUNKNOWN = {
    0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_ICLASSFACTORY = {
    0x00000001, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_ISHELLEXTINIT = {
    0x000214e8, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_ISHELLPROPSHEETEXT = {
    0x000214e9, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_CLSID_PRINTER_EXT = {
    0x7a4f31c2, 0x9b18, 0x4e77, { 0x92, 0x6a, 0x10, 0x5c, 0x44, 0x88, 0xbe, 0xef }
};

static int g_init_calls = 0;
static int g_saw_dataobj_and_hkey = 0;
static int g_addpages_calls = 0;
static int g_accepted_pages = 0;
static int g_rejected_pages = 0;

typedef struct { const void *const *vtbl; } ComIface;

static ComIface g_pse_obj;
static ComIface g_init_obj;
static ComIface g_factory_obj;

static HRESULT WINAPI pse_qi(void *self, const GUID *riid, void **ppv) {
    (void)self;
    if (!ppv || !riid) return E_POINTER;
    *ppv = NULL;
    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0 ||
        memcmp(riid, &G_IID_ISHELLPROPSHEETEXT, sizeof(GUID)) == 0) {
        *ppv = &g_pse_obj;
        return S_OK;
    }
    if (memcmp(riid, &G_IID_ISHELLEXTINIT, sizeof(GUID)) == 0) {
        *ppv = &g_init_obj;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI static_addref(void *self) { (void)self; return 2; }
static ULONG WINAPI static_release(void *self) { (void)self; return 1; }

static HRESULT WINAPI init_initialize(void *self, const void *pidl, void *pdtobj, HKEY hkey) {
    (void)self;
    (void)pidl;
    ++g_init_calls;
    if (pdtobj != NULL && hkey != NULL) {
        ++g_saw_dataobj_and_hkey;
    }
    return S_OK;
}

static HRESULT WINAPI pse_add_pages(void *self, add_prop_page_cb_fn cb, LPARAM lp) {
    (void)self;
    ++g_addpages_calls;
    for (int i = 0; i < 3; ++i) {
        HANDLE fake_page = (HANDLE)(uintptr_t)(0x6000u + (unsigned)i);
        if (cb(fake_page, lp)) {
            ++g_accepted_pages;
        } else {
            ++g_rejected_pages;
        }
    }
    return S_OK;
}

static HRESULT WINAPI pse_replace_page(void *self, UINT page_id, add_prop_page_cb_fn cb, LPARAM lp) {
    (void)self; (void)page_id; (void)cb; (void)lp;
    return E_NOTIMPL;
}

static HRESULT WINAPI factory_qi(void *self, const GUID *riid, void **ppv) {
    (void)self;
    if (!ppv || !riid) return E_POINTER;
    *ppv = NULL;
    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0 ||
        memcmp(riid, &G_IID_ICLASSFACTORY, sizeof(GUID)) == 0) {
        *ppv = &g_factory_obj;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static HRESULT WINAPI factory_create(void *self, void *outer, const GUID *riid, void **ppv) {
    (void)self;
    if (outer) return CLASS_E_NOAGGREGATION;
    return pse_qi(&g_pse_obj, riid, ppv);
}

static HRESULT WINAPI factory_lock(void *self, BOOL lock) {
    (void)self; (void)lock;
    return S_OK;
}

static const void *const G_PSE_VTBL[5] = {
    (const void *)pse_qi,
    (const void *)static_addref,
    (const void *)static_release,
    (const void *)pse_add_pages,
    (const void *)pse_replace_page
};

static const void *const G_INIT_VTBL[4] = {
    (const void *)pse_qi,
    (const void *)static_addref,
    (const void *)static_release,
    (const void *)init_initialize
};

static const void *const G_FACTORY_VTBL[5] = {
    (const void *)factory_qi,
    (const void *)static_addref,
    (const void *)static_release,
    (const void *)factory_create,
    (const void *)factory_lock
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(shell32 && ole32 && advapi32);
    CHECK(is_port_builtin(shell32) && is_port_builtin(ole32) && is_port_builtin(advapi32));

    // Verify export visibility and ordinal bindings.
    sh_get_net_resource_fn p_sh_get_net_res =
        (sh_get_net_resource_fn)(void *)GetProcAddress(shell32, MAKEINTRESOURCEA(69));
    CHECK(p_sh_get_net_res != NULL);
    CHECK(GetProcAddress(shell32, "SHGetNetResource") == NULL);
    CHECK(GetProcAddress(shell32, "#69") == NULL);

    BIND(shell32, drag_query_file_aorw_fn, DragQueryFileAorW);
    BIND(shell32, drag_query_info_fn, DragQueryInfo);
    CHECK((void *)GetProcAddress(shell32, MAKEINTRESOURCEA(76)) == (void *)p_DragQueryInfo);
    BIND(shell32, she_set_cur_drive_fn, SheSetCurDrive);
    BIND(shell32, printers_cmd_a_fn, PrintersGetCommand_RunDLL);
    BIND(shell32, printers_cmd_a_fn, PrintersGetCommand_RunDLLA);
    BIND(shell32, printers_cmd_w_fn, PrintersGetCommand_RunDLLW);
    BIND(shell32, printers_add_pages_fn, Printers_AddPrinterPropPages);
    CHECK((void *)GetProcAddress(shell32, MAKEINTRESOURCEA(212)) ==
          (void *)p_Printers_AddPrinterPropPages);

    BIND(ole32, co_init_ex_fn, CoInitializeEx);
    BIND(ole32, co_uninit_fn, CoUninitialize);
    BIND(ole32, co_reg_class_fn, CoRegisterClassObject);
    BIND(ole32, co_revoke_class_fn, CoRevokeClassObject);
    BIND(ole32, co_task_mem_free_fn, CoTaskMemFree);

    BIND(advapi32, reg_create_key_ex_w_fn, RegCreateKeyExW);
    BIND(advapi32, reg_close_key_fn, RegCloseKey);
    BIND(advapi32, reg_delete_tree_w_fn, RegDeleteTreeW);

    // -----------------------------------------------------------------------
    // 1. #69 SHGetNetResource: NRESARRAY count, unaligned copy, bounds checks
    // -----------------------------------------------------------------------
    {
        const wchar_t prov[] = L"Guest Net Provider";
        const wchar_t rem[] = L"\\\\guest-box\\public";
        const size_t hdr_len = 8 + 2 * 0x30;
        const size_t prov_off = hdr_len;
        const size_t rem_off = prov_off + sizeof(prov);
        const size_t total = rem_off + sizeof(rem);
        BYTE blob[512];
        memset(blob, 0, sizeof(blob));

        wr32(blob, 0, 2u);
        // Item 0
        wr32(blob, 8 + 0x00, 2u);
        wr32(blob, 8 + 0x04, 1u);
        wr32(blob, 8 + 0x08, 3u);
        wr32(blob, 8 + 0x0c, 1u);
        wr64(blob, 8 + 0x18, (uint64_t)rem_off);
        wr64(blob, 8 + 0x28, (uint64_t)prov_off);
        // Item 1 (no strings)
        wr32(blob, 8 + 0x30 + 0x00, 1u);
        wr32(blob, 8 + 0x30 + 0x04, 2u);
        memcpy(blob + prov_off, prov, sizeof(prov));
        memcpy(blob + rem_off, rem, sizeof(rem));

        HANDLE hnres = alloc_global_copy(blob, total);
        CHECK(hnres != NULL);

        CHECK(p_sh_get_net_res(hnres, (UINT)-1, NULL, 0) == 2u);

        BYTE out_raw[256];
        memset(out_raw, 0xAA, sizeof(out_raw));
        BYTE *unaligned = out_raw + 1;
        CHECK(p_sh_get_net_res(hnres, 0, unaligned, 250) == 1u);
        CHECK(out_raw[0] == 0xAA);
        CHECK(rd32(unaligned, 0x00) == 2u);
        CHECK(rd32(unaligned, 0x04) == 1u);
        CHECK(rd32(unaligned, 0x08) == 3u);
        CHECK(rd32(unaligned, 0x0c) == 1u);
        const wchar_t *got_rem = (const wchar_t *)(uintptr_t)rd64(unaligned, 0x18);
        const wchar_t *got_prov = (const wchar_t *)(uintptr_t)rd64(unaligned, 0x28);
        CHECK(got_rem != NULL && got_prov != NULL);
        CHECK(wcscmp(got_prov, prov) == 0);
        CHECK(wcscmp(got_rem, rem) == 0);

        // Item 1 fits in exact 48 bytes.
        BYTE item1[0x30];
        memset(item1, 0, sizeof(item1));
        CHECK(p_sh_get_net_res(hnres, 1, item1, 0x30) == 1u);
        CHECK(rd32(item1, 0x00) == 1u && rd32(item1, 0x04) == 2u);

        // Negative cases.
        CHECK(p_sh_get_net_res(hnres, 0, out_raw, 0x2f) == 0u);
        CHECK(p_sh_get_net_res(hnres, 0, out_raw, 0x30) == 0u);
        CHECK(p_sh_get_net_res(hnres, 2, out_raw, 250) == 0u);
        CHECK(p_sh_get_net_res(NULL, 0, out_raw, 250) == 0u);
        CHECK(p_sh_get_net_res(hnres, 0, NULL, 250) == 0u);
        GlobalFree(hnres);

        // Out-of-bounds string offset inside HGLOBAL fails cleanly.
        BYTE bad_blob[8 + 0x30];
        memset(bad_blob, 0, sizeof(bad_blob));
        wr32(bad_blob, 0, 1u);
        wr64(bad_blob, 8 + 0x18, 0x4000u);
        HANDLE hbad = alloc_global_copy(bad_blob, sizeof(bad_blob));
        CHECK(hbad != NULL);
        CHECK(p_sh_get_net_res(hbad, 0, out_raw, 250) == 0u);
        GlobalFree(hbad);
    }

    // -----------------------------------------------------------------------
    // 2. DragQueryFileAorW & 3. DragQueryInfo (#76)
    // -----------------------------------------------------------------------
    {
        BYTE raw_w[256];
        size_t len_w = build_dropfiles_w(raw_w, -17, 29, 1u, L"C:\\First.txt", L"C:\\Second.bin");
        HANDLE hw = alloc_global_copy(raw_w, len_w);
        CHECK(hw != NULL);

        CHECK(p_DragQueryFileAorW(hw, (UINT)-1, NULL, 0, FALSE, FALSE) == 2u);
        CHECK(p_DragQueryFileAorW(hw, 0, NULL, 0, TRUE, FALSE) == 12u);
        CHECK(p_DragQueryFileAorW(hw, 1, NULL, 0, FALSE, FALSE) == 13u);

        BYTE a_buf[32];
        memset(a_buf, 0xEE, sizeof(a_buf));
        CHECK(p_DragQueryFileAorW(hw, 0, a_buf + 1, 8, TRUE, FALSE) == 7u);
        CHECK(a_buf[0] == 0xEE);
        CHECK(memcmp(a_buf + 1, "C:\\Firs\0", 8) == 0);

        BYTE w_buf[64];
        memset(w_buf, 0xEE, sizeof(w_buf));
        CHECK(p_DragQueryFileAorW(hw, 1, w_buf + 1, 6, FALSE, FALSE) == 5u);
        CHECK(w_buf[0] == 0xEE);
        wchar_t expected_w[6] = L"C:\\Se";
        CHECK(memcmp(w_buf + 1, expected_w, sizeof(expected_w)) == 0);
        CHECK(p_DragQueryFileAorW(hw, 2, a_buf, 16, TRUE, FALSE) == 0u);

        // DragQueryInfo on unaligned +1 buffer with guard bytes.
        BYTE di_raw[0x20 + 2];
        memset(di_raw, 0xCC, sizeof(di_raw));
        BYTE *di = di_raw + 1;
        wr32(di, 0x00, 0x20u);
        wr32(di, 0x18, 0x12345678u);
        CHECK(p_DragQueryInfo(hw, di) == TRUE);
        CHECK(di_raw[0] == 0xCC && di_raw[0x21] == 0xCC);
        CHECK(rdi32(di, 0x04) == -17);
        CHECK(rdi32(di, 0x08) == 29);
        CHECK(rd32(di, 0x0c) == 1u);
        CHECK(rd32(di, 0x18) == 0u);
        wchar_t *fl = (wchar_t *)(uintptr_t)rd64(di, 0x10);
        CHECK(fl != NULL);
        CHECK(wcscmp(fl, L"C:\\First.txt") == 0);
        CHECK(wcscmp(fl + 13, L"C:\\Second.bin") == 0);
        CHECK(fl[13 + 14] == 0);
        p_CoTaskMemFree(fl);

        // Negative DragQueryInfo: wrong uSize, NULLs.
        wr32(di, 0x00, 16u);
        CHECK(p_DragQueryInfo(hw, di) == FALSE);
        CHECK(p_DragQueryInfo(NULL, di) == FALSE);
        CHECK(p_DragQueryInfo(hw, NULL) == FALSE);
        GlobalFree(hw);

        // Win32 ANSI DROPFILES -> DragQueryInfo converts to UTF-16.
        BYTE raw_a[128];
        size_t len_a = build_dropfiles_a(raw_a, 5, 6, 0u, "C:\\AnsiItem.dat");
        HANDLE ha = alloc_global_copy(raw_a, len_a);
        CHECK(ha != NULL);
        TestDragInfoW di_a;
        memset(&di_a, 0, sizeof(di_a));
        di_a.uSize = sizeof(di_a);
        CHECK(p_DragQueryInfo(ha, &di_a) == TRUE);
        CHECK(di_a.pt.x == 5 && di_a.pt.y == 6 && di_a.fNC == 0);
        CHECK(di_a.lpFileList != NULL && wcscmp(di_a.lpFileList, L"C:\\AnsiItem.dat") == 0);
        p_CoTaskMemFree(di_a.lpFileList);
        GlobalFree(ha);

        // Win16 8-byte DROPFILES -> DragQueryFileAorW & DragQueryInfo sign-extend i16 coords.
        BYTE raw_16[128];
        size_t len_16 = build_dropfiles_win16(raw_16, -99, 144, 1u, "C:\\OLD16.TXT");
        HANDLE h16 = alloc_global_copy(raw_16, len_16);
        CHECK(h16 != NULL);
        wchar_t w16_out[32];
        CHECK(p_DragQueryFileAorW(h16, 0, w16_out, 32, FALSE, FALSE) == 12u);
        CHECK(wcscmp(w16_out, L"C:\\OLD16.TXT") == 0);
        TestDragInfoW di_16;
        memset(&di_16, 0, sizeof(di_16));
        di_16.uSize = sizeof(di_16);
        CHECK(p_DragQueryInfo(h16, &di_16) == TRUE);
        CHECK(di_16.pt.x == -99 && di_16.pt.y == 144 && di_16.fNC == 1);
        CHECK(di_16.lpFileList != NULL && wcscmp(di_16.lpFileList, L"C:\\OLD16.TXT") == 0);
        p_CoTaskMemFree(di_16.lpFileList);
        GlobalFree(h16);

        // Truncated / NULL handle checks.
        CHECK(p_DragQueryFileAorW(NULL, 0, NULL, 0, FALSE, FALSE) == 0u);
        BYTE trunc[24];
        memset(trunc, 0, sizeof(trunc));
        wr32(trunc, 0, 20u);
        memcpy(trunc + 20, "abcd", 4); // missing double-NUL
        HANDLE ht = alloc_global_copy(trunc, sizeof(trunc));
        CHECK(ht != NULL);
        TestDragInfoW di_t;
        memset(&di_t, 0, sizeof(di_t));
        di_t.uSize = sizeof(di_t);
        CHECK(p_DragQueryInfo(ht, &di_t) == FALSE);
        CHECK(di_t.lpFileList == NULL);
        GlobalFree(ht);
    }

    // -----------------------------------------------------------------------
    // 4. SheSetCurDrive: switch to dynamic guest DOS drive + reject invalid
    // -----------------------------------------------------------------------
    {
        wchar_t orig_cwd[MAX_PATH];
        DWORD orig_len = GetCurrentDirectoryW(MAX_PATH, orig_cwd);
        CHECK(orig_len > 0 && orig_len < MAX_PATH);

        wchar_t temp_root[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
        CHECK(tlen > 0 && tlen < MAX_PATH - 40);

        wchar_t sub_dir[MAX_PATH];
        swprintf(sub_dir, MAX_PATH, L"%lszero_shell32_drv_%lu", temp_root, GetCurrentProcessId());
        CreateDirectoryW(sub_dir, NULL);

        // Pick two unmounted drive indices: one to mount temporarily, one to leave unmounted.
        DWORD drives = GetLogicalDrives();
        int free_drv = -1;
        int absent_drv = -1;
        for (int i = 3; i < 26; ++i) {
            if ((drives & (1u << i)) == 0) {
                if (free_drv < 0) free_drv = i;
                else if (absent_drv < 0) { absent_drv = i; break; }
            }
        }
        CHECK(free_drv >= 3 && absent_drv >= 3);

        wchar_t dev_name[4] = { (wchar_t)(L'A' + free_drv), L':', 0, 0 };
        CHECK(DefineDosDeviceW(0, dev_name, sub_dir) == TRUE);

        // Positive: switch to new drive and verify CWD updates; second call is fast no-op.
        CHECK(p_SheSetCurDrive(free_drv) == ERROR_SUCCESS);
        wchar_t cur_after[MAX_PATH];
        CHECK(GetCurrentDirectoryW(MAX_PATH, cur_after) > 0);
        CHECK(cur_after[0] == (wchar_t)(L'A' + free_drv) && cur_after[1] == L':');
        CHECK(p_SheSetCurDrive(free_drv) == ERROR_SUCCESS);

        // Positive: switch back to C: (index 2).
        CHECK(p_SheSetCurDrive(2) == ERROR_SUCCESS);
        CHECK(GetCurrentDirectoryW(MAX_PATH, cur_after) > 0);
        CHECK((cur_after[0] == L'C' || cur_after[0] == L'c') && cur_after[1] == L':');

        // Negative: invalid indices and unmounted drive return ERROR_INVALID_DRIVE (15).
        CHECK(p_SheSetCurDrive(-1) == ERROR_INVALID_DRIVE);
        CHECK(p_SheSetCurDrive(26) == ERROR_INVALID_DRIVE);
        CHECK(p_SheSetCurDrive(absent_drv) == ERROR_INVALID_DRIVE);

        // Also exercise DragQueryFileAorW fShorten=TRUE on a real guest file in sub_dir.
        wchar_t fpath[MAX_PATH];
        swprintf(fpath, MAX_PATH, L"%ls\\longguestfile.txt", sub_dir);
        HANDLE hf = CreateFileW(fpath, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                                FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        CloseHandle(hf);
        BYTE short_drop[1024];
        size_t slen = build_dropfiles_w(short_drop, 0, 0, 0u, fpath, NULL);
        HANDLE hs = alloc_global_copy(short_drop, slen);
        CHECK(hs != NULL);
        wchar_t short_out[MAX_PATH];
        CHECK(p_DragQueryFileAorW(hs, 0, short_out, MAX_PATH, FALSE, TRUE) > 0u);
        CHECK(wcslen(short_out) > 0);
        GlobalFree(hs);
        DeleteFileW(fpath);

        SetCurrentDirectoryW(orig_cwd);
        DefineDosDeviceW(DDD_REMOVE_DEFINITION, dev_name, NULL);
        RemoveDirectoryW(sub_dir);
    }

    // -----------------------------------------------------------------------
    // 5. PrintersGetCommand_RunDLL / RunDLLA / RunDLLW
    // -----------------------------------------------------------------------
    {
        // Wide: unknown printer -> ERROR_INVALID_PRINTER_NAME (1801) + in-place NULs.
        wchar_t cmd1[64];
        wcscpy(cmd1, L"0,15,0,NoSuchPrinter99");
        SetLastError(0);
        p_PrintersGetCommand_RunDLLW(NULL, NULL, cmd1, SW_SHOWNORMAL);
        CHECK(GetLastError() == 1801u);
        CHECK(cmd1[1] == 0 && cmd1[4] == 0 && cmd1[6] == 0);

        // Wide: action 1 with unsupported page "Other" -> ERROR_NOT_SUPPORTED (50) + sep NUL.
        wchar_t cmd2[80];
        wcscpy(cmd2, L"1,22,5,Microsoft Print to PDF Other");
        SetLastError(0);
        p_PrintersGetCommand_RunDLLW(NULL, NULL, cmd2, SW_SHOWNORMAL);
        CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
        CHECK(cmd2[7 + 22] == 0);

        // Negative: length mismatch, missing commas, NULL do not dispatch.
        wchar_t bad_len[64];
        wcscpy(bad_len, L"0,40,0,NoSuchPrinter99");
        SetLastError(0x1357u);
        p_PrintersGetCommand_RunDLLW(NULL, NULL, bad_len, SW_SHOWNORMAL);
        CHECK(GetLastError() == 0x1357u);

        wchar_t no_commas[32];
        wcscpy(no_commas, L"0,15");
        SetLastError(0x2468u);
        p_PrintersGetCommand_RunDLLW(NULL, NULL, no_commas, SW_SHOWNORMAL);
        CHECK(GetLastError() == 0x2468u);
        p_PrintersGetCommand_RunDLLW(NULL, NULL, NULL, SW_SHOWNORMAL);
        CHECK(GetLastError() == 0x2468u);

        // ANSI RunDLLA & RunDLL convert without mutating caller's ANSI buffer.
        const char orig_a[] = "2,22,0,Microsoft Print to PDF";
        char copy_a[64];
        memcpy(copy_a, orig_a, sizeof(orig_a));
        SetLastError(0);
        p_PrintersGetCommand_RunDLLA(NULL, NULL, copy_a, SW_SHOWNORMAL);
        CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
        CHECK(memcmp(copy_a, orig_a, sizeof(orig_a)) == 0);

        SetLastError(0);
        p_PrintersGetCommand_RunDLL(NULL, NULL, "0,15,0,NoSuchPrinter99", SW_SHOWNORMAL);
        CHECK(GetLastError() == 1801u);
    }

    // -----------------------------------------------------------------------
    // 6. Printers_AddPrinterPropPages (#212): COM extension + 32-page cap
    // -----------------------------------------------------------------------
    {
        g_pse_obj.vtbl = G_PSE_VTBL;
        g_init_obj.vtbl = G_INIT_VTBL;
        g_factory_obj.vtbl = G_FACTORY_VTBL;

        HRESULT hr = p_CoInitializeEx(NULL, 0);
        CHECK(SUCCEEDED(hr));

        DWORD cookie = 0;
        CHECK(SUCCEEDED(p_CoRegisterClassObject(
            &G_CLSID_PRINTER_EXT, &g_factory_obj, 1u /* CLSCTX_INPROC_SERVER */, 1u /* REGCLS_MULTIPLEUSE */, &cookie)));

        const wchar_t subkey[] =
            L"Printers\\shellex\\PropertySheetHandlers\\{7a4f31c2-9b18-4e77-926a-105c4488beef}";
        HKEY hcreated = NULL;
        CHECK(p_RegCreateKeyExW(
            HKEY_CLASSES_ROOT, subkey, 0, NULL, 0, 0x20006u, NULL, &hcreated, NULL) == ERROR_SUCCESS);
        p_RegCloseKey(hcreated);

        HANDLE pages[34];
        memset(pages, 0, sizeof(pages));
        BYTE psh_raw[sizeof(TestPropSheetHeaderW) + 2];
        memset(psh_raw, 0, sizeof(psh_raw));
        BYTE *psh = psh_raw + 1;
        wr32(psh, 0x00, (uint32_t)sizeof(TestPropSheetHeaderW));
        wr32(psh, 0x28, 30u); // start at 30 so 3 proposed pages hit the 32-page cap
        wr64(psh, 0x38, (uint64_t)(uintptr_t)pages);

        p_Printers_AddPrinterPropPages(L"Microsoft Print to PDF", psh);
        CHECK(g_init_calls == 1);
        CHECK(g_saw_dataobj_and_hkey == 1);
        CHECK(g_addpages_calls == 1);
        CHECK(g_accepted_pages == 2);
        CHECK(g_rejected_pages == 1);
        CHECK(rd32(psh, 0x28) == 32u);
        CHECK(pages[30] == (HANDLE)(uintptr_t)0x6000u);
        CHECK(pages[31] == (HANDLE)(uintptr_t)0x6001u);
        CHECK(pages[32] == NULL);

        // Negative: unknown printer name or invalid dwSize/null does not invoke handler.
        wr32(psh, 0x28, 0u);
        p_Printers_AddPrinterPropPages(L"NoSuchGuestPrinter_XYZ", psh);
        CHECK(g_init_calls == 1 && rd32(psh, 0x28) == 0u);

        wr32(psh, 0x00, 16u);
        p_Printers_AddPrinterPropPages(L"Microsoft Print to PDF", psh);
        CHECK(g_init_calls == 1);

        p_Printers_AddPrinterPropPages(NULL, psh);
        p_Printers_AddPrinterPropPages(L"Microsoft Print to PDF", NULL);
        CHECK(g_init_calls == 1);

        p_RegDeleteTreeW(HKEY_CLASSES_ROOT, subkey);
        p_CoRevokeClassObject(cookie);
        p_CoUninitialize();
    }

    CHECK(FreeLibrary(advapi32));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(shell32));
    puts("PASS zero_shell32_retail");
    return 0;
}
