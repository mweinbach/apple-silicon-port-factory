// Dynamic Win64 guest checks for windows.storage.dll RecentDocs / FrequentPlaces exports:
//   STORAGE_AddItemToRecentDocs, STORAGE_AddNewFolderToFrequentPlaces,
//   STORAGE_SHAddToRecentDocsEx.
// ABI and behavior verified read-only against retail x64 windows.storage.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define WM_SHELL_ADD_RECENT_DOC 0x0412u
#define PACKET_HEADER_SIZE      0x3cu
#define SIGDN_DESKTOPABSOLUTEPARSING 0x80028000u
#define SLGP_RAWPATH            0x0004u

#define SHARD_PIDL              1u
#define SHARD_PATHA             2u
#define SHARD_PATHW             3u
#define SHARD_APPIDINFO         4u
#define SHARD_APPIDINFOIDLIST   5u
#define SHARD_LINK              6u
#define SHARD_APPIDINFOLINK     7u
#define SHARD_SHELLITEM         8u

#define VT_BOOL_VAL             11u
#define VT_LPWSTR_VAL           31u

typedef struct {
    GUID fmtid;
    DWORD pid;
} PROPKEY_RAW;

typedef struct {
    WORD vt;
    WORD r1;
    WORD r2;
    WORD r3;
    UINT64 val;
    UINT64 pad;
} PROPVAR_RAW;

typedef void    (WINAPI *pfn_add_item_recent)(
    const void *, LPCWSTR, LPCWSTR, LPCWSTR, BOOL, DWORD, DWORD, BOOL);
typedef HRESULT (WINAPI *pfn_add_folder_freq)(const void *);
typedef void    (WINAPI *pfn_add_recent_ex)(UINT, LPCVOID, DWORD);

typedef BOOL    (WINAPI *pfn_set_shell_window)(HWND);
typedef HWND    (WINAPI *pfn_get_shell_window)(void);
typedef void *  (WINAPI *pfn_sh_lock_shared)(HANDLE, DWORD);
typedef BOOL    (WINAPI *pfn_sh_unlock_shared)(void *);
typedef BOOL    (WINAPI *pfn_sh_free_shared)(HANDLE, DWORD);
typedef HRESULT (WINAPI *pfn_sh_parse_dn)(LPCWSTR, void *, void **, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_sh_create_item_il)(const void *, const GUID *, void **);
typedef UINT    (WINAPI *pfn_il_get_size)(const void *);
typedef void    (WINAPI *pfn_il_free)(void *);
typedef void *  (WINAPI *pfn_cotask_alloc)(SIZE_T);
typedef void    (WINAPI *pfn_cotask_free)(void *);
typedef LONG    (WINAPI *pfn_reg_create_key_ex_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *pfn_reg_set_value_ex_w)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *pfn_reg_delete_value_w)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *pfn_reg_close_key)(HKEY);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishellitem = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ipersistidlist = {
    0x1079ACFCu, 0x29BDu, 0x11D3u, {0x8E, 0x0D, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_iid_ishelllinkw = {
    0x000214F9u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipropertystore = {
    0x886D8EEBu, 0x8CF2u, 0x4446u, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}};

static const PROPKEY_RAW k_pkey_separator = {
    {0x9F4C2855u, 0x9F79u, 0x4B39u, {0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3}}, 6u};
static const PROPKEY_RAW k_pkey_link_args = {
    {0x436F2667u, 0x14E2u, 0x4FEBu, {0xB3, 0x0A, 0x14, 0x6C, 0x53, 0xB5, 0xB6, 0x74}}, 100u};
static const PROPKEY_RAW k_pkey_title = {
    {0xF29F85E0u, 0x4FF9u, 0x1068u, {0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9}}, 2u};

static pfn_cotask_alloc g_cotask_alloc = NULL;
static pfn_sh_lock_shared g_lock_shared = NULL;
static pfn_sh_unlock_shared g_unlock_shared = NULL;
static pfn_sh_free_shared g_free_shared = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static LPWSTR dup_cotask_w(LPCWSTR s) {
    size_t len = wcslen(s);
    LPWSTR copy = (LPWSTR)g_cotask_alloc((len + 1) * sizeof(WCHAR));
    if (copy) memcpy(copy, s, (len + 1) * sizeof(WCHAR));
    return copy;
}

static void com_release_raw(void *obj) {
    typedef ULONG (WINAPI *rel_fn)(void *);
    void **vtbl = *(void ***)obj;
    ((rel_fn)vtbl[2])(obj);
}

// ---------------------------------------------------------------------------
// Guest IShellItem + IPersistIDList implementation
// ---------------------------------------------------------------------------

typedef struct guest_shell_item guest_shell_item;

typedef struct {
    void **vtbl;
    guest_shell_item *owner;
} guest_persist_idlist;

struct guest_shell_item {
    void **vtbl;
    guest_persist_idlist persist;
    LONG refs;
    int get_name_calls;
    int get_idlist_calls;
    LPCWSTR display_path;
    const BYTE *pidl;
    UINT pidl_size;
};

static HRESULT WINAPI gsi_qi(void *self, const GUID *riid, void **ppv) {
    guest_shell_item *o = (guest_shell_item *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_ishellitem)) {
        InterlockedIncrement(&o->refs);
        *ppv = o;
        return S_OK;
    }
    if (guid_eq(riid, &k_iid_ipersistidlist)) {
        InterlockedIncrement(&o->refs);
        *ppv = &o->persist;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gsi_addref(void *self) {
    guest_shell_item *o = (guest_shell_item *)self;
    return (ULONG)InterlockedIncrement(&o->refs);
}

static ULONG WINAPI gsi_release(void *self) {
    guest_shell_item *o = (guest_shell_item *)self;
    return (ULONG)InterlockedDecrement(&o->refs);
}

static HRESULT WINAPI gsi_unimpl(void *self) {
    (void)self;
    return E_NOTIMPL;
}

static HRESULT WINAPI gsi_get_display_name(void *self, DWORD sigdn, LPWSTR *ppsz) {
    guest_shell_item *o = (guest_shell_item *)self;
    if (!ppsz) return E_POINTER;
    *ppsz = NULL;
    if (sigdn != SIGDN_DESKTOPABSOLUTEPARSING || !o->display_path) return E_INVALIDARG;
    o->get_name_calls++;
    LPWSTR copy = dup_cotask_w(o->display_path);
    if (!copy) return E_OUTOFMEMORY;
    *ppsz = copy;
    return S_OK;
}

static HRESULT WINAPI gpid_qi(void *self, const GUID *riid, void **ppv) {
    guest_persist_idlist *p = (guest_persist_idlist *)self;
    return gsi_qi(p->owner, riid, ppv);
}

static ULONG WINAPI gpid_addref(void *self) {
    guest_persist_idlist *p = (guest_persist_idlist *)self;
    return gsi_addref(p->owner);
}

static ULONG WINAPI gpid_release(void *self) {
    guest_persist_idlist *p = (guest_persist_idlist *)self;
    return gsi_release(p->owner);
}

static HRESULT WINAPI gpid_get_idlist(void *self, void **ppidl) {
    guest_persist_idlist *p = (guest_persist_idlist *)self;
    guest_shell_item *o = p->owner;
    if (!ppidl) return E_POINTER;
    *ppidl = NULL;
    if (!o->pidl || o->pidl_size < 2) return E_FAIL;
    o->get_idlist_calls++;
    void *copy = g_cotask_alloc(o->pidl_size);
    if (!copy) return E_OUTOFMEMORY;
    memcpy(copy, o->pidl, o->pidl_size);
    *ppidl = copy;
    return S_OK;
}

static void *g_shell_item_vtbl[8] = {
    (void *)gsi_qi,
    (void *)gsi_addref,
    (void *)gsi_release,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_get_display_name,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
};

static void *g_persist_idlist_vtbl[6] = {
    (void *)gpid_qi,
    (void *)gpid_addref,
    (void *)gpid_release,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gpid_get_idlist,
};

// ---------------------------------------------------------------------------
// Guest IShellLinkW + IPropertyStore implementation
// ---------------------------------------------------------------------------

typedef struct guest_shell_link guest_shell_link;

typedef struct {
    void **vtbl;
    guest_shell_link *owner;
} guest_prop_store;

struct guest_shell_link {
    void **vtbl;
    guest_prop_store props;
    LONG refs;
    int get_path_calls;
    LPCWSTR target;
    LPCWSTR args;
    LPCWSTR title;
    LPCWSTR desc;
    LPCWSTR icon_path;
    int icon_index;
    BOOL separator;
};

static HRESULT WINAPI gsl_qi(void *self, const GUID *riid, void **ppv) {
    guest_shell_link *o = (guest_shell_link *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_ishelllinkw)) {
        InterlockedIncrement(&o->refs);
        *ppv = o;
        return S_OK;
    }
    if (guid_eq(riid, &k_iid_ipropertystore)) {
        InterlockedIncrement(&o->refs);
        *ppv = &o->props;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gsl_addref(void *self) {
    guest_shell_link *o = (guest_shell_link *)self;
    return (ULONG)InterlockedIncrement(&o->refs);
}

static ULONG WINAPI gsl_release(void *self) {
    guest_shell_link *o = (guest_shell_link *)self;
    return (ULONG)InterlockedDecrement(&o->refs);
}

static HRESULT WINAPI gsl_get_path(void *self, LPWSTR buf, int cch, void *pfd, DWORD flags) {
    guest_shell_link *o = (guest_shell_link *)self;
    (void)pfd;
    if (!buf || cch <= 0 || !o->target || flags != SLGP_RAWPATH) return E_INVALIDARG;
    o->get_path_calls++;
    wcsncpy(buf, o->target, (size_t)cch - 1);
    buf[cch - 1] = 0;
    return S_OK;
}

static HRESULT WINAPI gsl_get_desc(void *self, LPWSTR buf, int cch) {
    guest_shell_link *o = (guest_shell_link *)self;
    if (!buf || cch <= 0 || !o->desc) return E_FAIL;
    wcsncpy(buf, o->desc, (size_t)cch - 1);
    buf[cch - 1] = 0;
    return S_OK;
}

static HRESULT WINAPI gsl_get_icon(void *self, LPWSTR buf, int cch, int *pi_icon) {
    guest_shell_link *o = (guest_shell_link *)self;
    if (!buf || cch <= 0 || !pi_icon || !o->icon_path) return E_FAIL;
    wcsncpy(buf, o->icon_path, (size_t)cch - 1);
    buf[cch - 1] = 0;
    *pi_icon = o->icon_index;
    return S_OK;
}

static HRESULT WINAPI gps_qi(void *self, const GUID *riid, void **ppv) {
    guest_prop_store *p = (guest_prop_store *)self;
    return gsl_qi(p->owner, riid, ppv);
}

static ULONG WINAPI gps_addref(void *self) {
    guest_prop_store *p = (guest_prop_store *)self;
    return gsl_addref(p->owner);
}

static ULONG WINAPI gps_release(void *self) {
    guest_prop_store *p = (guest_prop_store *)self;
    return gsl_release(p->owner);
}

static HRESULT WINAPI gps_get_value(void *self, const PROPKEY_RAW *pk, PROPVAR_RAW *pv) {
    guest_prop_store *p = (guest_prop_store *)self;
    guest_shell_link *o = p->owner;
    if (!pk || !pv) return E_POINTER;
    memset(pv, 0, sizeof(*pv));
    if (guid_eq(&pk->fmtid, &k_pkey_separator.fmtid) && pk->pid == k_pkey_separator.pid) {
        if (o->separator) {
            pv->vt = VT_BOOL_VAL;
            pv->val = (UINT64)(UINT16)0xFFFFu;
        }
        return S_OK;
    }
    if (guid_eq(&pk->fmtid, &k_pkey_link_args.fmtid) && pk->pid == k_pkey_link_args.pid) {
        LPWSTR copy = dup_cotask_w(o->args ? o->args : L"");
        if (!copy) return E_OUTOFMEMORY;
        pv->vt = VT_LPWSTR_VAL;
        pv->val = (UINT64)(UINT_PTR)copy;
        return S_OK;
    }
    if (guid_eq(&pk->fmtid, &k_pkey_title.fmtid) && pk->pid == k_pkey_title.pid) {
        LPWSTR copy = dup_cotask_w(o->title ? o->title : L"");
        if (!copy) return E_OUTOFMEMORY;
        pv->vt = VT_LPWSTR_VAL;
        pv->val = (UINT64)(UINT_PTR)copy;
        return S_OK;
    }
    return S_OK;
}

static void *g_shell_link_vtbl[21] = {
    (void *)gsl_qi,
    (void *)gsl_addref,
    (void *)gsl_release,
    (void *)gsl_get_path,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsl_get_desc,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsl_get_icon,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
};

static void *g_prop_store_vtbl[8] = {
    (void *)gps_qi,
    (void *)gps_addref,
    (void *)gps_release,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
    (void *)gps_get_value,
    (void *)gsi_unimpl,
    (void *)gsi_unimpl,
};

// ---------------------------------------------------------------------------
// Packet decoder for WM_USER + 0x12 (0x0412)
// ---------------------------------------------------------------------------

typedef struct {
    DWORD off_path;
    DWORD off_pidl;
    DWORD off_proc;
    DWORD off_appid;
    DWORD off_args;
    DWORD off_title;
    DWORD off_desc;
    DWORD off_icon;
    DWORD process_id;
    DWORD is_link;
    int icon_index;
    DWORD add_to_recent;
    DWORD dw_flags;
    DWORD dw_origin;
    BYTE notify;
    WCHAR path[MAX_PATH * 2];
    WCHAR proc[MAX_PATH];
    WCHAR appid[MAX_PATH];
    WCHAR args[MAX_PATH];
    WCHAR title[MAX_PATH];
    WCHAR desc[MAX_PATH];
    WCHAR icon[MAX_PATH];
    BYTE pidl[512];
    UINT pidl_len;
} decoded_packet;

static DWORD rd_u32(const BYTE *base, size_t off) {
    DWORD v = 0;
    memcpy(&v, base + off, sizeof(v));
    return v;
}

static void copy_w_opt(const BYTE *base, DWORD off, WCHAR *dst, size_t cap) {
    dst[0] = 0;
    if (off == 0) return;
    LPCWSTR src = (LPCWSTR)(const void *)(base + off);
    wcsncpy(dst, src, cap - 1);
    dst[cap - 1] = 0;
}

static BOOL pop_packet(HWND hwnd, pfn_il_get_size p_il_size, decoded_packet *out) {
    MSG msg;
    memset(&msg, 0, sizeof(msg));
    if (!PeekMessageW(&msg, hwnd, WM_SHELL_ADD_RECENT_DOC, WM_SHELL_ADD_RECENT_DOC, PM_REMOVE)) {
        return FALSE;
    }
    HANDLE shared = (HANDLE)msg.wParam;
    DWORD pid = (DWORD)msg.lParam;
    const BYTE *base = (const BYTE *)g_lock_shared(shared, pid);
    if (!base) {
        g_free_shared(shared, pid);
        return FALSE;
    }
    memset(out, 0, sizeof(*out));
    out->off_path = rd_u32(base, 0x00);
    out->off_pidl = rd_u32(base, 0x04);
    out->off_proc = rd_u32(base, 0x08);
    out->off_appid = rd_u32(base, 0x0c);
    out->off_args = rd_u32(base, 0x10);
    out->off_title = rd_u32(base, 0x14);
    out->off_desc = rd_u32(base, 0x18);
    out->off_icon = rd_u32(base, 0x1c);
    out->process_id = rd_u32(base, 0x20);
    out->is_link = rd_u32(base, 0x24);
    out->icon_index = (int)rd_u32(base, 0x28);
    out->add_to_recent = rd_u32(base, 0x2c);
    out->dw_flags = rd_u32(base, 0x30);
    out->dw_origin = rd_u32(base, 0x34);
    out->notify = base[0x38];
    copy_w_opt(base, out->off_path, out->path, sizeof(out->path) / sizeof(WCHAR));
    copy_w_opt(base, out->off_proc, out->proc, sizeof(out->proc) / sizeof(WCHAR));
    copy_w_opt(base, out->off_appid, out->appid, sizeof(out->appid) / sizeof(WCHAR));
    copy_w_opt(base, out->off_args, out->args, sizeof(out->args) / sizeof(WCHAR));
    copy_w_opt(base, out->off_title, out->title, sizeof(out->title) / sizeof(WCHAR));
    copy_w_opt(base, out->off_desc, out->desc, sizeof(out->desc) / sizeof(WCHAR));
    copy_w_opt(base, out->off_icon, out->icon, sizeof(out->icon) / sizeof(WCHAR));
    if (out->off_pidl != 0) {
        UINT sz = p_il_size(base + out->off_pidl);
        if (sz <= sizeof(out->pidl)) {
            memcpy(out->pidl, base + out->off_pidl, sz);
            out->pidl_len = sz;
        }
    }
    g_unlock_shared((void *)base);
    g_free_shared(shared, pid);
    return TRUE;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(sizeof(PROPKEY_RAW) == 20);
    CHECK(sizeof(PROPVAR_RAW) == 24);

    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE sh32 = LoadLibraryW(L"shell32.dll");
    HMODULE shlw = LoadLibraryW(L"shlwapi.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(ws && sh32 && shlw && user && ole && adv);
    CHECK(is_port_builtin(ws) && is_port_builtin(sh32) && is_port_builtin(shlw));

    pfn_add_item_recent p_add_item =
        (pfn_add_item_recent)(void *)GetProcAddress(ws, "STORAGE_AddItemToRecentDocs");
    pfn_add_folder_freq p_add_freq =
        (pfn_add_folder_freq)(void *)GetProcAddress(ws, "STORAGE_AddNewFolderToFrequentPlaces");
    pfn_add_recent_ex p_add_ex =
        (pfn_add_recent_ex)(void *)GetProcAddress(ws, "STORAGE_SHAddToRecentDocsEx");
    CHECK(p_add_item && p_add_freq && p_add_ex);

    pfn_set_shell_window p_set_shell =
        (pfn_set_shell_window)(void *)GetProcAddress(user, "SetShellWindow");
    pfn_get_shell_window p_get_shell =
        (pfn_get_shell_window)(void *)GetProcAddress(user, "GetShellWindow");
    g_lock_shared = (pfn_sh_lock_shared)(void *)GetProcAddress(shlw, "SHLockShared");
    g_unlock_shared = (pfn_sh_unlock_shared)(void *)GetProcAddress(shlw, "SHUnlockShared");
    g_free_shared = (pfn_sh_free_shared)(void *)GetProcAddress(shlw, "SHFreeShared");
    pfn_sh_parse_dn p_parse_dn =
        (pfn_sh_parse_dn)(void *)GetProcAddress(ws, "SHParseDisplayName");
    pfn_sh_create_item_il p_item_from_il =
        (pfn_sh_create_item_il)(void *)GetProcAddress(ws, "SHCreateItemFromIDList");
    pfn_il_get_size p_il_size =
        (pfn_il_get_size)(void *)GetProcAddress(ws, "ILGetSize");
    pfn_il_free p_il_free =
        (pfn_il_free)(void *)GetProcAddress(ws, "ILFree");
    g_cotask_alloc = (pfn_cotask_alloc)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    pfn_cotask_free p_cotask_free = (pfn_cotask_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    pfn_reg_create_key_ex_w p_reg_create =
        (pfn_reg_create_key_ex_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    pfn_reg_set_value_ex_w p_reg_set =
        (pfn_reg_set_value_ex_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    pfn_reg_delete_value_w p_reg_del =
        (pfn_reg_delete_value_w)(void *)GetProcAddress(adv, "RegDeleteValueW");
    pfn_reg_close_key p_reg_close =
        (pfn_reg_close_key)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(p_set_shell && p_get_shell && g_lock_shared && g_unlock_shared && g_free_shared);
    CHECK(p_parse_dn && p_item_from_il && p_il_size && p_il_free && g_cotask_alloc && p_cotask_free);
    CHECK(p_reg_create && p_reg_set && p_reg_del && p_reg_close);

    // Prepare isolated temporary workspace.
    WCHAR temp[MAX_PATH], root[MAX_PATH], parent_dir[MAX_PATH], child_dir[MAX_PATH];
    WCHAR doc_path[MAX_PATH], exe_path[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96);
    CHECK(GetTempFileNameW(temp, L"wsr", 0, root));
    CHECK(DeleteFileW(root));
    CHECK(CreateDirectoryW(root, NULL));
    swprintf(parent_dir, MAX_PATH, L"%ls\\Parent", root);
    swprintf(child_dir, MAX_PATH, L"%ls\\Child", parent_dir);
    swprintf(doc_path, MAX_PATH, L"%ls\\report.txt", root);
    swprintf(exe_path, MAX_PATH, L"%ls\\tool.exe", root);
    CHECK(CreateDirectoryW(parent_dir, NULL));
    CHECK(CreateDirectoryW(child_dir, NULL));

    HANDLE hf = CreateFileW(doc_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(hf, "recent-data", 11, &written, NULL));
    CloseHandle(hf);

    hf = CreateFileW(exe_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(hf, "MZ", 2, &written, NULL));
    CloseHandle(hf);

    HWND shell_hwnd = CreateWindowExW(
        0, L"STATIC", L"", WS_POPUP, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    CHECK(shell_hwnd != NULL);
    CHECK(p_set_shell(shell_hwnd) != FALSE && p_get_shell() == shell_hwnd);

    void *doc_pidl = NULL;
    CHECK(p_parse_dn(doc_path, NULL, &doc_pidl, 0, NULL) == S_OK && doc_pidl != NULL);
    UINT doc_pidl_sz = p_il_size(doc_pidl);
    CHECK(doc_pidl_sz >= 2 && doc_pidl_sz <= 512);

    decoded_packet pkt;

    // 1. STORAGE_AddItemToRecentDocs: unaligned path + PIDL, explicit AppID & process name.
    BYTE unaligned_path[MAX_PATH * 2 + 4];
    size_t doc_bytes = (wcslen(doc_path) + 1) * sizeof(WCHAR);
    memset(unaligned_path, 0xA5, sizeof(unaligned_path));
    memcpy(unaligned_path + 1, doc_path, doc_bytes);
    BYTE unaligned_pidl[516];
    memset(unaligned_pidl, 0x5A, sizeof(unaligned_pidl));
    memcpy(unaligned_pidl + 1, doc_pidl, doc_pidl_sz);

    p_add_item(
        unaligned_pidl + 1,
        (LPCWSTR)(const void *)(unaligned_path + 1),
        L"Contoso.RecentGuest",
        L"C:\\Apps\\guest.exe",
        TRUE,
        0x1234u,
        7u,
        FALSE);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(pkt.off_path == PACKET_HEADER_SIZE);
    CHECK(_wcsicmp(pkt.path, doc_path) == 0);
    CHECK(pkt.pidl_len == doc_pidl_sz && memcmp(pkt.pidl, doc_pidl, doc_pidl_sz) == 0);
    CHECK(wcscmp(pkt.appid, L"Contoso.RecentGuest") == 0);
    CHECK(wcscmp(pkt.proc, L"C:\\Apps\\guest.exe") == 0);
    CHECK(pkt.off_args == 0 && pkt.off_title == 0 && pkt.off_desc == 0 && pkt.off_icon == 0);
    CHECK(pkt.process_id == GetCurrentProcessId());
    CHECK(pkt.is_link == 0 && pkt.icon_index == 0);
    CHECK(pkt.add_to_recent == 1 && pkt.dw_flags == 0x1234u && pkt.dw_origin == 7u && pkt.notify == 0);

    // NULL process name populates current module path; .exe and NULL path rejected.
    p_add_item(NULL, doc_path, NULL, NULL, FALSE, 0u, 0u, TRUE);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(pkt.off_pidl == 0 && pkt.off_proc != 0 && pkt.proc[0] != 0);
    CHECK(pkt.add_to_recent == 0 && pkt.notify == 1);

    p_add_item(NULL, exe_path, NULL, NULL, TRUE, 0u, 0u, TRUE);
    p_add_item(NULL, NULL, NULL, NULL, TRUE, 0u, 0u, TRUE);
    CHECK(!pop_packet(shell_hwnd, p_il_size, &pkt));

    // 2. STORAGE_AddNewFolderToFrequentPlaces: posts folder (origin=9, notify=0) + parent (origin=12, notify=1).
    void *child_pidl = NULL;
    CHECK(p_parse_dn(child_dir, NULL, &child_pidl, 0, NULL) == S_OK && child_pidl != NULL);
    CHECK(p_add_freq(child_pidl) == S_OK);

    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, child_dir) == 0);
    CHECK(wcscmp(pkt.appid, L"Microsoft.Windows.Explorer") == 0);
    CHECK(pkt.add_to_recent == 1 && pkt.dw_flags == 0 && pkt.dw_origin == 9u && pkt.notify == 0);

    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, parent_dir) == 0);
    CHECK(wcscmp(pkt.appid, L"Microsoft.Windows.Explorer") == 0);
    CHECK(pkt.add_to_recent == 1 && pkt.dw_flags == 0 && pkt.dw_origin == 12u && pkt.notify == 1);
    CHECK(!pop_packet(shell_hwnd, p_il_size, &pkt));

    CHECK(p_add_freq(NULL) == E_INVALIDARG);
    CHECK(p_add_freq((const void *)(UINT_PTR)0x1234) == E_INVALIDARG);
    CHECK(!pop_packet(shell_hwnd, p_il_size, &pkt));
    p_il_free(child_pidl);

    // 3. STORAGE_SHAddToRecentDocsEx: SHARD_PIDL(1), PATHA(2), PATHW(3), APPIDINFOIDLIST(5).
    p_add_ex(SHARD_PIDL, doc_pidl, 0x11u);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, doc_path) == 0 && pkt.dw_flags == 0x11u && pkt.notify == 1);

    char doc_ansi[MAX_PATH * 2];
    int n_ansi = WideCharToMultiByte(CP_ACP, 0, doc_path, -1, doc_ansi, (int)sizeof(doc_ansi), NULL, NULL);
    CHECK(n_ansi > 0);
    p_add_ex(SHARD_PATHA, doc_ansi, 0x22u);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, doc_path) == 0 && pkt.off_pidl != 0 && pkt.dw_flags == 0x22u);

    p_add_ex(SHARD_PATHW, doc_path, 0x33u);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, doc_path) == 0 && pkt.off_pidl != 0 && pkt.dw_flags == 0x33u);

    BYTE pair_raw[18];
    memset(pair_raw, 0xCC, sizeof(pair_raw));
    LPCWSTR app_id = L"Contoso.ExGuest";
    memcpy(pair_raw + 1, &doc_pidl, sizeof(void *));
    memcpy(pair_raw + 9, &app_id, sizeof(LPCWSTR));
    p_add_ex(SHARD_APPIDINFOIDLIST, pair_raw + 1, 0x55u);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, doc_path) == 0 && wcscmp(pkt.appid, app_id) == 0 && pkt.dw_flags == 0x55u);

    // SHARD_SHELLITEM(8) with native IShellItem & SHARD_APPIDINFO(4) with dynamic guest COM object.
    void *native_item = NULL;
    CHECK(p_item_from_il(doc_pidl, &k_iid_ishellitem, &native_item) == S_OK && native_item != NULL);
    p_add_ex(SHARD_SHELLITEM, native_item, 0x88u);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, doc_path) == 0 && pkt.dw_flags == 0x88u);
    com_release_raw(native_item);

    guest_shell_item g_item;
    memset(&g_item, 0, sizeof(g_item));
    g_item.vtbl = g_shell_item_vtbl;
    g_item.persist.vtbl = g_persist_idlist_vtbl;
    g_item.persist.owner = &g_item;
    g_item.refs = 1;
    g_item.display_path = doc_path;
    g_item.pidl = (const BYTE *)doc_pidl;
    g_item.pidl_size = doc_pidl_sz;

    void *g_item_ptr = &g_item;
    memcpy(pair_raw + 1, &g_item_ptr, sizeof(void *));
    p_add_ex(SHARD_APPIDINFO, pair_raw + 1, 0x44u);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, doc_path) == 0 && wcscmp(pkt.appid, app_id) == 0 && pkt.dw_flags == 0x44u);
    CHECK(g_item.get_name_calls == 1 && g_item.get_idlist_calls == 1 && g_item.refs == 1);

    // SHARD_LINK(6) & unaligned SHARD_APPIDINFOLINK(7) targeting an .exe via guest IShellLinkW + IPropertyStore.
    guest_shell_link g_link;
    memset(&g_link, 0, sizeof(g_link));
    g_link.vtbl = g_shell_link_vtbl;
    g_link.props.vtbl = g_prop_store_vtbl;
    g_link.props.owner = &g_link;
    g_link.refs = 1;
    g_link.target = exe_path;
    g_link.args = L"--task demo";
    g_link.title = L"Run Demo";
    g_link.desc = L"Demo Task";
    g_link.icon_path = exe_path;
    g_link.icon_index = 5;
    g_link.separator = FALSE;

    p_add_ex(SHARD_LINK, &g_link, 0x99u);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(_wcsicmp(pkt.path, exe_path) == 0);
    CHECK(wcscmp(pkt.args, L"--task demo") == 0);
    CHECK(wcscmp(pkt.title, L"Run Demo") == 0);
    CHECK(wcscmp(pkt.desc, L"Demo Task") == 0);
    CHECK(_wcsicmp(pkt.icon, exe_path) == 0);
    CHECK(pkt.icon_index == 5 && pkt.is_link == 1 && pkt.add_to_recent == 0 && pkt.dw_flags == 0);
    CHECK(g_link.get_path_calls == 1 && g_link.refs == 1);

    void *g_link_ptr = &g_link;
    memcpy(pair_raw + 1, &g_link_ptr, sizeof(void *));
    p_add_ex(SHARD_APPIDINFOLINK, pair_raw + 1, 0x77u);
    CHECK(pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(wcscmp(pkt.appid, app_id) == 0 && pkt.is_link == 1 && pkt.icon_index == 5);
    CHECK(g_link.get_path_calls == 2 && g_link.refs == 1);
    CHECK(pair_raw[0] == 0xCC && pair_raw[17] == 0xCC);

    // Separator IShellLinkW rejected.
    g_link.separator = TRUE;
    p_add_ex(SHARD_LINK, &g_link, 0u);
    CHECK(!pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(g_link.refs == 1);

    // Non-executable vtable slot safely rejected without invoking stack bytes.
    BYTE fake_code[8] = {0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3};
    void *fake_vtbl[21];
    for (int i = 0; i < 21; ++i) fake_vtbl[i] = (void *)fake_code;
    void *fake_obj = (void *)fake_vtbl;
    p_add_ex(SHARD_SHELLITEM, &fake_obj, 0u);
    p_add_ex(SHARD_LINK, &fake_obj, 0u);
    CHECK(!pop_packet(shell_hwnd, p_il_size, &pkt));

    // Policy NoRecentDocsHistory = 1 suppresses posting; restore cleanly afterward.
    HKEY pol_key = NULL;
    CHECK(p_reg_create(
        HKEY_CURRENT_USER,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer",
        0, NULL, 0, KEY_SET_VALUE, NULL, &pol_key, NULL) == ERROR_SUCCESS);
    DWORD pol_one = 1u;
    CHECK(p_reg_set(pol_key, L"NoRecentDocsHistory", 0, REG_DWORD, (const BYTE *)&pol_one, sizeof(pol_one)) == ERROR_SUCCESS);
    p_add_ex(SHARD_PATHW, doc_path, 0u);
    CHECK(!pop_packet(shell_hwnd, p_il_size, &pkt));
    CHECK(p_reg_del(pol_key, L"NoRecentDocsHistory") == ERROR_SUCCESS);
    p_reg_close(pol_key);

    // pv == NULL performs non-destructive MRU clear and preserves workspace files.
    p_add_ex(0u, NULL, 0u);
    CHECK(GetFileAttributesW(doc_path) != INVALID_FILE_ATTRIBUTES);

    p_il_free(doc_pidl);
    CHECK(DestroyWindow(shell_hwnd));
    CHECK(p_get_shell() == NULL);
    CHECK(DeleteFileW(doc_path));
    CHECK(DeleteFileW(exe_path));
    CHECK(RemoveDirectoryW(child_dir));
    CHECK(RemoveDirectoryW(parent_dir));
    CHECK(RemoveDirectoryW(root));

    puts("PASS zero_storage_recent");
    return 0;
}
