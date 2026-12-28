// Dynamic Win64 guest checks for windows.storage.dll:
// - CopyDefaultLibrariesFromGroupPolicy (Win11 #150, RVA 0x4bd8a0)
// - DetermineFolderDestinationParentAppID (Win11 #176, RVA 0x2feea0)
// (SHSysErrorMessageBox #527 and STORAGE_SHConfirmOperation #557 / shell32 #760
//  are intentionally omitted: unbacked modal shell32.dll.mui UI dialogs.)
// ABI and behavior verified read-only against retail x64 windows.storage.dll
// 10.0.26100.863 + Windows.Storage.pdb and shell32.dll + shell32.pdb.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define G_GUARD_STRIDE                  0x4000u
#define G_S_OK                          ((HRESULT)0x00000000L)
#define G_S_FALSE                       ((HRESULT)0x00000001L)
#define G_E_NOTIMPL                     ((HRESULT)0x80004001L)
#define G_E_NOINTERFACE                 ((HRESULT)0x80004002L)
#define G_E_POINTER                     ((HRESULT)0x80004003L)
#define G_E_FAIL                        ((HRESULT)0x80004005L)
#define G_E_INVALIDARG                  ((HRESULT)0x80070057L)
#define G_HRESULT_FILE_NOT_FOUND        ((HRESULT)0x80070002L)
#define G_HRESULT_ACCESS_DENIED         ((HRESULT)0x80070005L)
#define G_HRESULT_WRITE_PROTECT         ((HRESULT)0x80070013L)
#define G_HRESULT_SHARING_VIOLATION     ((HRESULT)0x80070020L)
#define G_STRSAFE_E_INSUFFICIENT_BUFFER ((HRESULT)0x8007007AL)
#define G_HRESULT_INVALID_NAME          ((HRESULT)0x8007007BL)
#define G_DESTS_E_DIRECT_APPID          ((HRESULT)0x80040F04L)

#define G_CLSCTX_INPROC_SERVER          1u
#define G_REGCLS_MULTIPLEUSE            1u
#define G_VT_UNKNOWN                    13u
#define G_VT_LPWSTR                     31u
#define G_GPS_HANDLER_OPENSLOW          0x11u

typedef HRESULT (WINAPI *pfn_copy_default_libraries)(LPCWSTR filter);
typedef HRESULT (WINAPI *pfn_determine_parent_appid)(
    void *app_resolver,
    void *folder_item,
    void **out_app_item,
    LPWSTR *out_app_id,
    BOOL *out_is_explorer);
typedef BOOL (WINAPI *pfn_is_library_created_by_policy)(LPCWSTR name);

typedef LONG (WINAPI *pfn_reg_open_w)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_query_w)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *pfn_reg_del_val_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_del_key_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_del_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

typedef void *  (WINAPI *pfn_cotask_alloc)(SIZE_T);
typedef void    (WINAPI *pfn_cotask_free)(void *);
typedef HRESULT (WINAPI *pfn_co_init_ex)(void *, DWORD);
typedef void    (WINAPI *pfn_co_uninit)(void);
typedef HRESULT (WINAPI *pfn_co_register_class)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_co_revoke_class)(DWORD);
typedef HRESULT (WINAPI *pfn_sh_create_item_from_parsing_name)(LPCWSTR, void *, const GUID *, void **);
typedef BOOLEAN (WINAPI *pfn_create_symlink_w)(LPCWSTR, LPCWSTR, DWORD);

typedef HRESULT (WINAPI *pfn_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_addref)(void *);
typedef ULONG   (WINAPI *pfn_release)(void *);

typedef struct G_PROPERTYKEY {
    GUID fmtid;
    DWORD pid;
} G_PROPERTYKEY;

typedef struct G_PROPVARIANT {
    WORD vt;
    WORD r1;
    WORD r2;
    WORD r3;
    uint64_t val0;
    uint64_t val1;
} G_PROPVARIANT;

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersiststream = {
    0x00000109u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishellitem = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ishellitem2 = {
    0x7E9FB0D3u, 0x919Fu, 0x4307u, {0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93}};
static const GUID k_iid_ipropertystore = {
    0x886D8EEBu, 0x8CF2u, 0x4446u, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}};
static const GUID k_iid_ilibrarydescription = {
    0x86187C37u, 0xE662u, 0x4D1Eu, {0xA1, 0x22, 0x74, 0x78, 0x67, 0x6D, 0x7E, 0x6E}};
static const GUID k_clsid_librarydescription = {
    0xFE5AFCF2u, 0xE681u, 0x4ADAu, {0x97, 0x03, 0xEF, 0x39, 0xB8, 0xEC, 0xB9, 0xBF}};
static const G_PROPERTYKEY k_pkey_app_user_model_id = {
    {0x9F4C2855u, 0x9F79u, 0x4B39u, {0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3}},
    5u};
static const G_PROPERTYKEY k_pkey_owner_sid = {
    {0x5D76B67Fu, 0x9B3Du, 0x44BBu, {0xB6, 0xAE, 0x25, 0xDA, 0x4F, 0x63, 0x8A, 0x67}},
    6u};

static const WCHAR k_policy_subkey[] = L"Software\\Policies\\Microsoft\\Windows\\Explorer";
static const WCHAR k_policy_value[] = L"DefaultLibrariesLocation";
static const WCHAR k_usf_subkey[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
static const WCHAR k_folderid_libraries[] = L"{1B3EA5DC-B587-4786-B4EF-BD1DC332AEAE}";
static const WCHAR k_libraries_prefix[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Libraries";
static const WCHAR k_explorer_appid[] = L"Microsoft.Windows.Explorer";

static pfn_cotask_alloc g_cotask_alloc = NULL;
static pfn_cotask_free g_cotask_free = NULL;
static pfn_determine_parent_appid g_determine_appid = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static LPWSTR dup_cotask_w(LPCWSTR s) {
    size_t bytes = (wcslen(s) + 1u) * sizeof(WCHAR);
    LPWSTR p = (LPWSTR)g_cotask_alloc(bytes);
    if (p) {
        memcpy(p, s, bytes);
    }
    return p;
}

static void **vtbl_of(void *obj) {
    return *(void ***)obj;
}

static ULONG call_release(void *obj) {
    return ((pfn_release)vtbl_of(obj)[2])(obj);
}

// =============================================================================
// Registry & temp-file cleanup guard
// =============================================================================

typedef struct {
    HKEY root;
    LPCWSTR subkey;
    LPCWSTR value;
    BOOL key_existed;
    BOOL val_existed;
    DWORD val_type;
    BYTE *val_data;
    DWORD val_len;
} saved_reg_val_t;

typedef struct {
    pfn_reg_open_w open_w;
    pfn_reg_create_w create_w;
    pfn_reg_set_w set_w;
    pfn_reg_query_w query_w;
    pfn_reg_del_val_w del_val_w;
    pfn_reg_del_key_w del_key_w;
    pfn_reg_del_tree_w del_tree_w;
    pfn_reg_close close_key;

    saved_reg_val_t hklm_pol;
    saved_reg_val_t hkcu_pol;
    saved_reg_val_t usf_libs;

    WCHAR reg_alpha[320];
    WCHAR reg_beta[320];
    WCHAR reg_bad[320];
    WCHAR reg_stale[320];

    WCHAR base_dir[260];
    WCHAR policy_dir[260];
    WCHAR dest_dir[260];
    WCHAR src_alpha[260];
    WCHAR src_beta[260];
    WCHAR src_bad[260];
    WCHAR dst_alpha[260];
    WCHAR dst_beta[260];
    WCHAR dst_bad[260];
    WCHAR src_sym[260];
    WCHAR src_symdst[260];
    WCHAR dst_sym[260];
    WCHAR sym_target[260];
    WCHAR pol_link[260];

    DWORD lib_class_cookie;
    pfn_co_revoke_class revoke_class;
    BOOL restored;
} cleanup_state_t;

static cleanup_state_t g_clean;

static BOOL save_and_clear_reg(HKEY root, LPCWSTR subkey, LPCWSTR value, saved_reg_val_t *slot) {
    memset(slot, 0, sizeof(*slot));
    slot->root = root;
    slot->subkey = subkey;
    slot->value = value;
    HKEY h = NULL;
    if (g_clean.open_w(root, subkey, 0, KEY_ALL_ACCESS, &h) != ERROR_SUCCESS) {
        return TRUE;
    }
    slot->key_existed = TRUE;
    DWORD ty = 0, len = 0;
    if (g_clean.query_w(h, value, NULL, &ty, NULL, &len) == ERROR_SUCCESS) {
        BYTE *buf = len ? (BYTE *)malloc(len) : NULL;
        if (len && !buf) {
            g_clean.close_key(h);
            return FALSE;
        }
        if (g_clean.query_w(h, value, NULL, &ty, buf, &len) == ERROR_SUCCESS) {
            slot->val_existed = TRUE;
            slot->val_type = ty;
            slot->val_data = buf;
            slot->val_len = len;
        } else {
            free(buf);
        }
        g_clean.del_val_w(h, value);
    }
    g_clean.close_key(h);
    return TRUE;
}

static BOOL set_reg_raw(HKEY root, LPCWSTR subkey, LPCWSTR value, DWORD ty, const BYTE *data, DWORD len) {
    HKEY h = NULL;
    if (g_clean.create_w(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, NULL) != ERROR_SUCCESS) {
        return FALSE;
    }
    LONG rc1 = g_clean.set_w(h, value, 0, ty, data, len);
    LONG rc2 = g_clean.close_key(h);
    return rc1 == ERROR_SUCCESS && rc2 == ERROR_SUCCESS;
}

static BOOL set_reg_sz(HKEY root, LPCWSTR subkey, LPCWSTR value, LPCWSTR s) {
    DWORD bytes = (DWORD)((wcslen(s) + 1u) * sizeof(WCHAR));
    return set_reg_raw(root, subkey, value, REG_SZ, (const BYTE *)s, bytes);
}

static void restore_reg_slot(saved_reg_val_t *slot) {
    if (!slot->subkey) return;
    if (slot->val_existed) {
        (void)set_reg_raw(slot->root, slot->subkey, slot->value, slot->val_type, slot->val_data, slot->val_len);
    } else {
        HKEY h = NULL;
        if (g_clean.open_w(slot->root, slot->subkey, 0, KEY_SET_VALUE, &h) == ERROR_SUCCESS) {
            g_clean.del_val_w(h, slot->value);
            g_clean.close_key(h);
        }
        if (!slot->key_existed) {
            g_clean.del_key_w(slot->root, slot->subkey);
        }
    }
    free(slot->val_data);
    slot->val_data = NULL;
    slot->val_len = 0;
}

static void run_cleanup(void) {
    if (g_clean.restored) return;
    g_clean.restored = TRUE;

    if (g_clean.lib_class_cookie && g_clean.revoke_class) {
        g_clean.revoke_class(g_clean.lib_class_cookie);
        g_clean.lib_class_cookie = 0;
    }
    if (g_clean.reg_alpha[0]) g_clean.del_tree_w(HKEY_CURRENT_USER, g_clean.reg_alpha);
    if (g_clean.reg_beta[0])  g_clean.del_tree_w(HKEY_CURRENT_USER, g_clean.reg_beta);
    if (g_clean.reg_bad[0])   g_clean.del_tree_w(HKEY_CURRENT_USER, g_clean.reg_bad);
    if (g_clean.reg_stale[0]) g_clean.del_tree_w(HKEY_CURRENT_USER, g_clean.reg_stale);

    restore_reg_slot(&g_clean.usf_libs);
    restore_reg_slot(&g_clean.hklm_pol);
    restore_reg_slot(&g_clean.hkcu_pol);

    if (g_clean.src_alpha[0]) DeleteFileW(g_clean.src_alpha);
    if (g_clean.src_beta[0])  DeleteFileW(g_clean.src_beta);
    if (g_clean.src_bad[0])   DeleteFileW(g_clean.src_bad);
    if (g_clean.dst_alpha[0]) {
        SetFileAttributesW(g_clean.dst_alpha, FILE_ATTRIBUTE_NORMAL);
        DeleteFileW(g_clean.dst_alpha);
    }
    if (g_clean.dst_beta[0])   DeleteFileW(g_clean.dst_beta);
    if (g_clean.dst_bad[0])    DeleteFileW(g_clean.dst_bad);
    if (g_clean.src_sym[0])    DeleteFileW(g_clean.src_sym);
    if (g_clean.src_symdst[0]) DeleteFileW(g_clean.src_symdst);
    if (g_clean.dst_sym[0])    DeleteFileW(g_clean.dst_sym);
    if (g_clean.sym_target[0]) DeleteFileW(g_clean.sym_target);
    if (g_clean.pol_link[0]) {
        RemoveDirectoryW(g_clean.pol_link);
        DeleteFileW(g_clean.pol_link);
    }
    if (g_clean.policy_dir[0]) RemoveDirectoryW(g_clean.policy_dir);
    if (g_clean.dest_dir[0])   RemoveDirectoryW(g_clean.dest_dir);
    if (g_clean.base_dir[0])   RemoveDirectoryW(g_clean.base_dir);
}

#define RCHECK(expr) do { \
    if (!(expr)) { \
        DWORD saved_err_ = GetLastError(); \
        run_cleanup(); \
        SetLastError(saved_err_); \
        CHECK(0 && #expr); \
    } \
} while (0)

static BOOL write_file_bytes(LPCWSTR path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static BOOL read_file_bytes(LPCWSTR path, BYTE *buf, DWORD cap, DWORD *out_len) {
    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD got = 0;
    BOOL ok = ReadFile(h, buf, cap, &got, NULL);
    CloseHandle(h);
    if (ok && out_len) *out_len = got;
    return ok;
}

static BOOL set_file_mtime(LPCWSTR path, DWORD lo, DWORD hi) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    FILETIME ft = { lo, hi };
    BOOL ok = SetFileTime(h, NULL, NULL, &ft);
    CloseHandle(h);
    return ok;
}

static BOOL dir_has_tmp_files(LPCWSTR dir) {
    WCHAR pat[260];
    swprintf(pat, 260, L"%ls\\*.tmp", dir);
    WIN32_FIND_DATAW wfd;
    HANDLE h = FindFirstFileW(pat, &wfd);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    FindClose(h);
    return TRUE;
}

// =============================================================================
// Guest COM objects for CLSID_LibraryDescription override test
// =============================================================================

static LONG g_lib_loads = 0;
static LONG g_lib_resolves = 0;
static LONG g_lib_commits = 0;
static LONG g_lib_live = 0;
static BOOL g_lib_fail_commit = FALSE;
static WCHAR g_lib_sid[128];

typedef struct {
    void **vtbl;
    LONG refs;
} guest_simple_com_t;

static HRESULT WINAPI gloc_qi(void *self, const GUID *iid, void **out) {
    guest_simple_com_t *o = (guest_simple_com_t *)self;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown)) {
        o->refs++;
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gloc_addref(void *self) { return (ULONG)++((guest_simple_com_t *)self)->refs; }
static ULONG WINAPI gloc_release(void *self) {
    guest_simple_com_t *o = (guest_simple_com_t *)self;
    LONG r = --o->refs;
    if (r == 0) {
        g_lib_live--;
        free(o);
    }
    return (ULONG)r;
}
static HRESULT WINAPI gcom_notimpl(void *self) { (void)self; return G_E_NOTIMPL; }
static HRESULT WINAPI gloc_resolve(void *self) { (void)self; g_lib_resolves++; return G_S_OK; }

static void *g_loc_vtbl[28];

static HRESULT WINAPI gps_qi(void *self, const GUID *iid, void **out) {
    guest_simple_com_t *o = (guest_simple_com_t *)self;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_ipropertystore)) {
        o->refs++;
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static HRESULT WINAPI gps_set_value(void *self, const G_PROPERTYKEY *key, const G_PROPVARIANT *pv) {
    (void)self;
    if (!key || !pv) return G_E_POINTER;
    if (guid_eq(&key->fmtid, &k_pkey_owner_sid.fmtid)
        && key->pid == k_pkey_owner_sid.pid
        && pv->vt == G_VT_LPWSTR) {
        LPCWSTR s = (LPCWSTR)(uintptr_t)pv->val0;
        if (s) {
            wcsncpy(g_lib_sid, s, 127u);
            g_lib_sid[127] = L'\0';
            return G_S_OK;
        }
    }
    return G_E_INVALIDARG;
}
static void *g_ps_vtbl[8] = {
    (void *)gps_qi, (void *)gloc_addref, (void *)gloc_release,
    (void *)gcom_notimpl, (void *)gcom_notimpl, (void *)gcom_notimpl,
    (void *)gps_set_value, (void *)gcom_notimpl
};

static HRESULT WINAPI glib_qi(void *self, const GUID *iid, void **out) {
    guest_simple_com_t *o = (guest_simple_com_t *)self;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown)
        || guid_eq(iid, &k_iid_ipersiststream)
        || guid_eq(iid, &k_iid_ilibrarydescription)) {
        o->refs++;
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static HRESULT WINAPI glib_load(void *self, void *stream) {
    (void)self;
    if (!stream) return G_E_INVALIDARG;
    g_lib_loads++;
    return G_S_OK;
}
static HRESULT WINAPI glib_get_pstore(void *self, DWORD flags, const GUID *riid, void **out) {
    (void)self;
    if (flags != G_GPS_HANDLER_OPENSLOW || !guid_eq(riid, &k_iid_ipropertystore) || !out) {
        return G_E_INVALIDARG;
    }
    guest_simple_com_t *ps = (guest_simple_com_t *)malloc(sizeof(*ps));
    if (!ps) return (HRESULT)0x8007000EL;
    ps->vtbl = g_ps_vtbl;
    ps->refs = 1;
    g_lib_live++;
    *out = ps;
    return G_S_OK;
}
static HRESULT WINAPI glib_get_loc_count(void *self, UINT *out) {
    (void)self;
    if (!out) return G_E_POINTER;
    *out = 1u;
    return G_S_OK;
}
static HRESULT WINAPI glib_get_loc(void *self, UINT idx, void **out) {
    (void)self;
    if (idx != 0u || !out) return G_E_INVALIDARG;
    guest_simple_com_t *loc = (guest_simple_com_t *)malloc(sizeof(*loc));
    if (!loc) return (HRESULT)0x8007000EL;
    loc->vtbl = g_loc_vtbl;
    loc->refs = 1;
    g_lib_live++;
    *out = loc;
    return G_S_OK;
}
static HRESULT WINAPI glib_commit(void *self) {
    (void)self;
    g_lib_commits++;
    return g_lib_fail_commit ? G_E_FAIL : G_S_OK;
}
static void *g_lib_vtbl[19];

static HRESULT WINAPI gfac_qi(void *self, const GUID *iid, void **out) {
    guest_simple_com_t *o = (guest_simple_com_t *)self;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_iclassfactory)) {
        o->refs++;
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gfac_addref(void *self) { return (ULONG)++((guest_simple_com_t *)self)->refs; }
static ULONG WINAPI gfac_release(void *self) { return (ULONG)--((guest_simple_com_t *)self)->refs; }
static HRESULT WINAPI gfac_create(void *self, void *outer, const GUID *iid, void **out) {
    (void)self;
    if (outer || !out) return G_E_INVALIDARG;
    guest_simple_com_t *lib = (guest_simple_com_t *)malloc(sizeof(*lib));
    if (!lib) return (HRESULT)0x8007000EL;
    lib->vtbl = g_lib_vtbl;
    lib->refs = 1;
    g_lib_live++;
    HRESULT hr = glib_qi(lib, iid, out);
    gloc_release(lib);
    return hr;
}
static HRESULT WINAPI gfac_lock(void *self, BOOL f) { (void)self; (void)f; return G_S_OK; }
static void *g_fac_vtbl[5] = {
    (void *)gfac_qi, (void *)gfac_addref, (void *)gfac_release,
    (void *)gfac_create, (void *)gfac_lock
};

// =============================================================================
// Guest COM objects for DetermineFolderDestinationParentAppID tests
// =============================================================================

typedef struct guest_shell_item {
    void **vtbl;
    LONG refs;
    DWORD attribs;
    LPCWSTR direct_str;
    LPCWSTR prop_appid;
    struct guest_shell_item *parent;
    BOOL fail_qi_item2;
    HRESULT fail_attrs;
    BOOL use_raw_prop;
    WORD raw_vt;
    uint64_t raw_val;
} guest_shell_item_t;

static HRESULT WINAPI gsi_qi(void *self, const GUID *iid, void **out) {
    guest_shell_item_t *o = (guest_shell_item_t *)self;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (o->fail_qi_item2 && guid_eq(iid, &k_iid_ishellitem2)) {
        return G_E_NOINTERFACE;
    }
    if (guid_eq(iid, &k_iid_iunknown)
        || guid_eq(iid, &k_iid_ishellitem)
        || guid_eq(iid, &k_iid_ishellitem2)) {
        o->refs++;
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gsi_addref(void *self) { return (ULONG)++((guest_shell_item_t *)self)->refs; }
static ULONG WINAPI gsi_release(void *self) { return (ULONG)--((guest_shell_item_t *)self)->refs; }
static HRESULT WINAPI gsi_get_parent(void *self, void **out) {
    guest_shell_item_t *o = (guest_shell_item_t *)self;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (!o->parent) return G_E_FAIL;
    o->parent->refs++;
    *out = o->parent;
    return G_S_OK;
}
static HRESULT WINAPI gsi_get_attributes(void *self, DWORD mask, DWORD *out) {
    guest_shell_item_t *o = (guest_shell_item_t *)self;
    if (!out) return G_E_POINTER;
    if (o->fail_attrs < 0) {
        *out = 0u;
        return o->fail_attrs;
    }
    DWORD m = o->attribs & mask;
    *out = m;
    return (m == mask) ? G_S_OK : G_S_FALSE;
}
static HRESULT WINAPI gsi_get_property(void *self, const G_PROPERTYKEY *key, G_PROPVARIANT *pv) {
    guest_shell_item_t *o = (guest_shell_item_t *)self;
    if (!key || !pv) return G_E_POINTER;
    memset(pv, 0, sizeof(*pv));
    if (guid_eq(&key->fmtid, &k_pkey_app_user_model_id.fmtid)
        && key->pid == k_pkey_app_user_model_id.pid) {
        if (o->use_raw_prop) {
            pv->vt = o->raw_vt;
            pv->val0 = o->raw_val;
            return G_S_OK;
        }
        if (o->prop_appid) {
            LPWSTR copy = dup_cotask_w(o->prop_appid);
            if (!copy) return (HRESULT)0x8007000EL;
            pv->vt = G_VT_LPWSTR;
            pv->val0 = (uint64_t)(uintptr_t)copy;
            return G_S_OK;
        }
    }
    return G_E_FAIL;
}
static HRESULT WINAPI gsi_get_string(void *self, const G_PROPERTYKEY *key, LPWSTR *out) {
    guest_shell_item_t *o = (guest_shell_item_t *)self;
    if (!key || !out) return G_E_POINTER;
    *out = NULL;
    if (guid_eq(&key->fmtid, &k_pkey_app_user_model_id.fmtid)
        && key->pid == k_pkey_app_user_model_id.pid
        && o->direct_str) {
        LPWSTR copy = dup_cotask_w(o->direct_str);
        if (!copy) return (HRESULT)0x8007000EL;
        *out = copy;
        return G_S_OK;
    }
    return G_E_FAIL;
}

static void *g_si_vtbl[18] = {
    (void *)gsi_qi, (void *)gsi_addref, (void *)gsi_release,
    (void *)gcom_notimpl,        // 3 BindToHandler
    (void *)gsi_get_parent,      // 4 GetParent
    (void *)gcom_notimpl,        // 5 GetDisplayName
    (void *)gsi_get_attributes,  // 6 GetAttributes
    (void *)gcom_notimpl,        // 7 Compare
    (void *)gcom_notimpl,        // 8 GetPropertyStore
    (void *)gcom_notimpl,        // 9 GetPropertyStoreWithCreateObject
    (void *)gcom_notimpl,        // 10 GetPropertyStoreForKeys
    (void *)gcom_notimpl,        // 11 GetPropertyDescriptionList
    (void *)gcom_notimpl,        // 12 Update
    (void *)gsi_get_property,    // 13 GetProperty
    (void *)gcom_notimpl,        // 14 GetCLSID
    (void *)gcom_notimpl,        // 15 GetFileTime
    (void *)gcom_notimpl,        // 16 GetInt32
    (void *)gsi_get_string       // 17 GetString
};

typedef struct {
    void **vtbl;
    LONG refs;
    LONG slot8_calls;
    LONG slot14_calls;
    HRESULT fail_hr;
    WCHAR last_slot8[64];
    void *reenter_item;
    BOOL reenter_ok;
    guest_shell_item_t *slot8_return_item;
    void *bogus_out;
    void *protect_page;
} guest_resolver_t;

static HRESULT WINAPI gr_qi(void *self, const GUID *iid, void **out) {
    guest_resolver_t *o = (guest_resolver_t *)self;
    if (!out) return G_E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown)) {
        o->refs++;
        *out = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gr_addref(void *self) { return (ULONG)++((guest_resolver_t *)self)->refs; }
static ULONG WINAPI gr_release(void *self) { return (ULONG)--((guest_resolver_t *)self)->refs; }
static HRESULT WINAPI gr_slot8(void *self, LPCWSTR app_id, void **out_item) {
    guest_resolver_t *o = (guest_resolver_t *)self;
    o->slot8_calls++;
    if (app_id) {
        wcsncpy(o->last_slot8, app_id, 63u);
        o->last_slot8[63] = L'\0';
    }
    if (o->protect_page) {
        DWORD old = 0u;
        VirtualProtect(o->protect_page, G_GUARD_STRIDE, PAGE_NOACCESS, &old);
    }
    if (o->reenter_item && g_determine_appid) {
        LPWSTR nested_id = NULL;
        BOOL nested_exp = FALSE;
        if (g_determine_appid(NULL, o->reenter_item, NULL, &nested_id, &nested_exp) == G_S_OK
            && nested_id && wcscmp(nested_id, k_explorer_appid) == 0 && nested_exp == TRUE) {
            o->reenter_ok = TRUE;
        }
        if (nested_id) g_cotask_free(nested_id);
    }
    if (o->bogus_out && out_item) {
        *out_item = o->bogus_out;
        return o->fail_hr;
    }
    if (o->fail_hr < 0) return o->fail_hr;
    if (out_item && o->slot8_return_item) {
        o->slot8_return_item->refs++;
        *out_item = o->slot8_return_item;
        return G_S_OK;
    }
    return G_E_INVALIDARG;
}
static HRESULT WINAPI gr_slot14(void *self, void *root_item, void **out_item) {
    guest_resolver_t *o = (guest_resolver_t *)self;
    o->slot14_calls++;
    if (o->protect_page) {
        DWORD old = 0u;
        VirtualProtect(o->protect_page, G_GUARD_STRIDE, PAGE_NOACCESS, &old);
    }
    if (o->bogus_out && out_item) {
        *out_item = o->bogus_out;
        return o->fail_hr;
    }
    if (o->fail_hr < 0) return o->fail_hr;
    if (!root_item || !out_item) return G_E_INVALIDARG;
    return ((pfn_qi)vtbl_of(root_item)[0])(root_item, &k_iid_ishellitem, out_item);
}

static void *g_resolver_vtbl[15] = {
    (void *)gr_qi, (void *)gr_addref, (void *)gr_release,
    (void *)gcom_notimpl, (void *)gcom_notimpl, (void *)gcom_notimpl,
    (void *)gcom_notimpl, (void *)gcom_notimpl,
    (void *)gr_slot8,     // 8 (+0x40)
    (void *)gcom_notimpl, (void *)gcom_notimpl, (void *)gcom_notimpl,
    (void *)gcom_notimpl, (void *)gcom_notimpl,
    (void *)gr_slot14     // 14 (+0x70)
};

int main(void) {
    // 1. Direct candidate probe FIRST.
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ws  = LoadLibraryW(L"windows.storage.dll");
    CHECK(k32 && ws && is_port_builtin(k32) && is_port_builtin(ws));

    pfn_copy_default_libraries p_copy_libs =
        (pfn_copy_default_libraries)(void *)GetProcAddress(ws, "CopyDefaultLibrariesFromGroupPolicy");
    pfn_determine_parent_appid p_det_appid =
        (pfn_determine_parent_appid)(void *)GetProcAddress(ws, "DetermineFolderDestinationParentAppID");
    pfn_is_library_created_by_policy p_is_lib_created =
        (pfn_is_library_created_by_policy)(void *)GetProcAddress(ws, "IsLibraryCreatedByPolicy");
    CHECK(p_copy_libs && p_det_appid && p_is_lib_created);
    g_determine_appid = p_det_appid;

    HMODULE advapi  = LoadLibraryW(L"advapi32.dll");
    HMODULE ole32   = LoadLibraryW(L"ole32.dll");
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    CHECK(advapi && ole32 && shell32);

    g_clean.open_w     = (pfn_reg_open_w)(void *)GetProcAddress(advapi, "RegOpenKeyExW");
    g_clean.create_w   = (pfn_reg_create_w)(void *)GetProcAddress(advapi, "RegCreateKeyExW");
    g_clean.set_w      = (pfn_reg_set_w)(void *)GetProcAddress(advapi, "RegSetValueExW");
    g_clean.query_w    = (pfn_reg_query_w)(void *)GetProcAddress(advapi, "RegQueryValueExW");
    g_clean.del_val_w  = (pfn_reg_del_val_w)(void *)GetProcAddress(advapi, "RegDeleteValueW");
    g_clean.del_key_w  = (pfn_reg_del_key_w)(void *)GetProcAddress(advapi, "RegDeleteKeyW");
    g_clean.del_tree_w = (pfn_reg_del_tree_w)(void *)GetProcAddress(advapi, "RegDeleteTreeW");
    g_clean.close_key  = (pfn_reg_close)(void *)GetProcAddress(advapi, "RegCloseKey");
    CHECK(g_clean.open_w && g_clean.create_w && g_clean.set_w && g_clean.query_w);
    CHECK(g_clean.del_val_w && g_clean.del_key_w && g_clean.del_tree_w && g_clean.close_key);

    pfn_co_init_ex p_co_init = (pfn_co_init_ex)(void *)GetProcAddress(ole32, "CoInitializeEx");
    pfn_co_uninit p_co_uninit = (pfn_co_uninit)(void *)GetProcAddress(ole32, "CoUninitialize");
    g_cotask_alloc = (pfn_cotask_alloc)(void *)GetProcAddress(ole32, "CoTaskMemAlloc");
    g_cotask_free  = (pfn_cotask_free)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    pfn_co_register_class p_co_reg =
        (pfn_co_register_class)(void *)GetProcAddress(ole32, "CoRegisterClassObject");
    pfn_co_revoke_class p_co_rev =
        (pfn_co_revoke_class)(void *)GetProcAddress(ole32, "CoRevokeClassObject");
    pfn_sh_create_item_from_parsing_name p_create_item =
        (pfn_sh_create_item_from_parsing_name)(void *)GetProcAddress(shell32, "SHCreateItemFromParsingName");
    CHECK(p_co_init && p_co_uninit && g_cotask_alloc && g_cotask_free && p_co_reg && p_co_rev && p_create_item);
    g_clean.revoke_class = p_co_rev;

    // Initialize dynamic vtables for CLSID_LibraryDescription mock.
    for (int i = 0; i < 28; ++i) g_loc_vtbl[i] = (void *)gcom_notimpl;
    g_loc_vtbl[0] = (void *)gloc_qi;
    g_loc_vtbl[1] = (void *)gloc_addref;
    g_loc_vtbl[2] = (void *)gloc_release;
    g_loc_vtbl[27] = (void *)gloc_resolve;

    for (int i = 0; i < 19; ++i) g_lib_vtbl[i] = (void *)gcom_notimpl;
    g_lib_vtbl[0] = (void *)glib_qi;
    g_lib_vtbl[1] = (void *)gloc_addref;
    g_lib_vtbl[2] = (void *)gloc_release;
    g_lib_vtbl[5] = (void *)glib_load;
    g_lib_vtbl[12] = (void *)glib_get_pstore;
    g_lib_vtbl[13] = (void *)glib_get_loc_count;
    g_lib_vtbl[14] = (void *)glib_get_loc;
    g_lib_vtbl[18] = (void *)glib_commit;

    // Set up 2-page guard region (page 0 RW, page 1 NOACCESS).
    BYTE *region = (BYTE *)VirtualAlloc(NULL, G_GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    DWORD old_prot = 0u;
    BYTE *guard = region + G_GUARD_STRIDE;
    CHECK(VirtualProtect(guard, G_GUARD_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    CHECK(p_co_init(NULL, 0u) >= 0);

    // Capture and isolate guest registry state before writes.
    CHECK(save_and_clear_reg(HKEY_LOCAL_MACHINE, k_policy_subkey, k_policy_value, &g_clean.hklm_pol));
    RCHECK(save_and_clear_reg(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value, &g_clean.hkcu_pol));
    RCHECK(save_and_clear_reg(HKEY_CURRENT_USER, k_usf_subkey, k_folderid_libraries, &g_clean.usf_libs));

    // Create isolated guest temp directories.
    WCHAR temp_root[200];
    DWORD tlen = GetTempPathW(200u, temp_root);
    RCHECK(tlen > 0u && tlen < 160u);
    while (tlen > 0u && temp_root[tlen - 1u] == L'\\') {
        temp_root[--tlen] = L'\0';
    }
    DWORD pid = GetCurrentProcessId();
    swprintf(g_clean.base_dir, 260, L"%ls\\z137_%lu", temp_root, (unsigned long)pid);
    swprintf(g_clean.policy_dir, 260, L"%ls\\pol", g_clean.base_dir);
    swprintf(g_clean.dest_dir, 260, L"%ls\\dst", g_clean.base_dir);
    CreateDirectoryW(g_clean.base_dir, NULL);
    CreateDirectoryW(g_clean.policy_dir, NULL);
    CreateDirectoryW(g_clean.dest_dir, NULL);

    WCHAR alpha_name[64], beta_name[64], bad_name[64], stale_name[64];
    swprintf(alpha_name, 64, L"z137_%lu_a.library-ms", (unsigned long)pid);
    swprintf(beta_name,  64, L"z137_%lu_b.library-ms", (unsigned long)pid);
    swprintf(bad_name,   64, L"z137_%lu_bad.library-ms", (unsigned long)pid);
    swprintf(stale_name, 64, L"z137_%lu_stale.library-ms", (unsigned long)pid);

    swprintf(g_clean.reg_alpha, 320, L"%ls\\%ls", k_libraries_prefix, alpha_name);
    swprintf(g_clean.reg_beta,  320, L"%ls\\%ls", k_libraries_prefix, beta_name);
    swprintf(g_clean.reg_bad,   320, L"%ls\\%ls", k_libraries_prefix, bad_name);
    swprintf(g_clean.reg_stale, 320, L"%ls\\%ls", k_libraries_prefix, stale_name);

    swprintf(g_clean.src_alpha, 260, L"%ls\\%ls", g_clean.policy_dir, alpha_name);
    swprintf(g_clean.src_beta,  260, L"%ls\\%ls", g_clean.policy_dir, beta_name);
    swprintf(g_clean.src_bad,   260, L"%ls\\%ls", g_clean.policy_dir, bad_name);
    swprintf(g_clean.dst_alpha, 260, L"%ls\\%ls", g_clean.dest_dir, alpha_name);
    swprintf(g_clean.dst_beta,  260, L"%ls\\%ls", g_clean.dest_dir, beta_name);
    swprintf(g_clean.dst_bad,   260, L"%ls\\%ls", g_clean.dest_dir, bad_name);

    // =========================================================================
    // Section A: CopyDefaultLibrariesFromGroupPolicy
    // =========================================================================
    RCHECK(p_copy_libs(NULL) == G_HRESULT_FILE_NOT_FOUND);
    RCHECK(p_copy_libs((LPCWSTR)(const void *)guard) == G_E_POINTER);
    memcpy(guard - 8u, alpha_name, 8u);
    RCHECK(p_copy_libs((LPCWSTR)(const void *)(guard - 8u)) == G_E_POINTER);

    DWORD bad_dword = 1u;
    RCHECK(set_reg_raw(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value,
                       REG_DWORD, (const BYTE *)&bad_dword, sizeof(bad_dword)));
    RCHECK(p_copy_libs(NULL) < 0);

    RCHECK(set_reg_sz(HKEY_CURRENT_USER, k_usf_subkey, k_folderid_libraries, g_clean.dest_dir));
    RCHECK(set_reg_sz(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value, L""));
    RCHECK(p_copy_libs(NULL) == G_S_FALSE);

    RCHECK(set_reg_sz(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value, g_clean.policy_dir));

    static const char k_xml_alpha[] =
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n"
        "<libraryDescription xmlns=\"http://schemas.microsoft.com/windows/2009/library\">\r\n"
        "  <name>GuestAlpha</name>\r\n"
        "</libraryDescription>\r\n";
    RCHECK(write_file_bytes(g_clean.src_alpha, k_xml_alpha, (DWORD)(sizeof(k_xml_alpha) - 1u)));

    static const WCHAR k_xml_beta[] =
        L"<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n"
        L"<libraryDescription xmlns=\"http://schemas.microsoft.com/windows/2009/library\">\r\n"
        L"  <name>GuestBeta</name>\r\n"
        L"  <ownerSID>S-1-5-OLD</ownerSID>\r\n"
        L"</libraryDescription>\r\n";
    BYTE beta_buf[sizeof(k_xml_beta) + 2u];
    beta_buf[0] = 0xFFu;
    beta_buf[1] = 0xFEu;
    memcpy(beta_buf + 2u, k_xml_beta, sizeof(k_xml_beta) - sizeof(WCHAR));
    RCHECK(write_file_bytes(g_clean.src_beta, beta_buf, (DWORD)(2u + sizeof(k_xml_beta) - sizeof(WCHAR))));

    // Unaligned filter copies alpha, tags <ownerSID>, and activates IsLibraryCreatedByPolicy.
    size_t alpha_bytes = (wcslen(alpha_name) + 1u) * sizeof(WCHAR);
    BYTE unaligned_filter[160];
    memset(unaligned_filter, 0x5A, sizeof(unaligned_filter));
    memcpy(unaligned_filter + 1u, alpha_name, alpha_bytes);
    RCHECK(p_copy_libs((LPCWSTR)(const void *)(unaligned_filter + 1u)) == G_S_OK);
    RCHECK(unaligned_filter[0] == 0x5A && unaligned_filter[1u + alpha_bytes] == 0x5A);
    RCHECK(p_is_lib_created(alpha_name) == TRUE);

    BYTE read_buf[1024];
    DWORD read_len = 0u;
    RCHECK(read_file_bytes(g_clean.dst_alpha, read_buf, sizeof(read_buf) - 1u, &read_len));
    read_buf[read_len] = '\0';
    RCHECK(strstr((const char *)read_buf, "<ownerSID>S-1-") != NULL);

    // Unchanged re-run returns S_FALSE; NUL-terminated filter flush at guard succeeds with S_FALSE.
    RCHECK(p_copy_libs(alpha_name) == G_S_FALSE);
    memcpy(guard - alpha_bytes, alpha_name, alpha_bytes);
    RCHECK(p_copy_libs((LPCWSTR)(const void *)(guard - alpha_bytes)) == G_S_FALSE);

    // Wildcard NULL copies UTF-16LE beta and replaces S-1-5-OLD; next wildcard returns S_FALSE.
    RCHECK(p_copy_libs(NULL) == G_S_OK);
    RCHECK(read_file_bytes(g_clean.dst_beta, read_buf, sizeof(read_buf) - 2u, &read_len));
    RCHECK(read_len >= 4u && read_buf[0] == 0xFFu && read_buf[1] == 0xFEu);
    read_buf[read_len] = 0;
    read_buf[read_len + 1u] = 0;
    RCHECK(wcsstr((const WCHAR *)(const void *)(read_buf + 2u), L"<ownerSID>S-1-") != NULL);
    RCHECK(wcsstr((const WCHAR *)(const void *)(read_buf + 2u), L"S-1-5-OLD") == NULL);
    RCHECK(p_copy_libs(NULL) == G_S_FALSE);

    // Deleting destination forces restore -> S_OK.
    RCHECK(DeleteFileW(g_clean.dst_alpha) == TRUE);
    RCHECK(p_copy_libs(alpha_name) == G_S_OK);

    // Updating source mtime forces re-copy -> S_OK.
    HANDLE h_src = CreateFileW(g_clean.src_alpha, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    RCHECK(h_src != INVALID_HANDLE_VALUE);
    FILETIME ft_new = { 0x10000000u, 0x01DA5000u };
    RCHECK(SetFileTime(h_src, NULL, NULL, &ft_new) == TRUE);
    CloseHandle(h_src);
    RCHECK(p_copy_libs(alpha_name) == G_S_OK);

    // Corrupt non-XML .library-ms fails cleanly without creating dest file or registry key.
    static const char k_bad_data[] = "not-xml-library";
    RCHECK(write_file_bytes(g_clean.src_bad, k_bad_data, (DWORD)(sizeof(k_bad_data) - 1u)));
    RCHECK(p_copy_libs(bad_name) == G_E_FAIL);
    RCHECK(GetFileAttributesW(g_clean.dst_bad) == INVALID_FILE_ATTRIBUTES);
    RCHECK(p_is_lib_created(bad_name) == FALSE);
    DeleteFileW(g_clean.src_bad);

    // Preservation on failure: corrupt update over existing valid dst_alpha preserves content.
    BYTE saved_alpha[1024];
    DWORD saved_alpha_len = 0u;
    RCHECK(read_file_bytes(g_clean.dst_alpha, saved_alpha, sizeof(saved_alpha), &saved_alpha_len));
    RCHECK(saved_alpha_len > 0u);
    RCHECK(write_file_bytes(g_clean.src_alpha, k_bad_data, (DWORD)(sizeof(k_bad_data) - 1u)));
    RCHECK(set_file_mtime(g_clean.src_alpha, 0x20000000u, 0x01DA5000u));
    RCHECK(p_copy_libs(alpha_name) == G_E_FAIL);
    RCHECK(read_file_bytes(g_clean.dst_alpha, read_buf, sizeof(read_buf), &read_len));
    RCHECK(read_len == saved_alpha_len && memcmp(read_buf, saved_alpha, saved_alpha_len) == 0);
    RCHECK(!dir_has_tmp_files(g_clean.dest_dir));

    // Restore valid XML on src_alpha with newer mtime for sharing / read-only / COM failure checks.
    RCHECK(write_file_bytes(g_clean.src_alpha, k_xml_alpha, (DWORD)(sizeof(k_xml_alpha) - 1u)));
    RCHECK(set_file_mtime(g_clean.src_alpha, 0x30000000u, 0x01DA5000u));

    // Exclusive reader on dst_alpha triggers ERROR_SHARING_VIOLATION and preserves content.
    HANDLE h_lock = CreateFileW(g_clean.dst_alpha, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    RCHECK(h_lock != INVALID_HANDLE_VALUE);
    RCHECK(p_copy_libs(alpha_name) == G_HRESULT_SHARING_VIOLATION);
    CloseHandle(h_lock);
    RCHECK(read_file_bytes(g_clean.dst_alpha, read_buf, sizeof(read_buf), &read_len));
    RCHECK(read_len == saved_alpha_len && memcmp(read_buf, saved_alpha, saved_alpha_len) == 0);
    RCHECK(!dir_has_tmp_files(g_clean.dest_dir));

    // Read-only dst_alpha fails with ERROR_WRITE_PROTECT and preserves content.
    RCHECK(SetFileAttributesW(g_clean.dst_alpha, FILE_ATTRIBUTE_READONLY) == TRUE);
    RCHECK(p_copy_libs(alpha_name) == G_HRESULT_WRITE_PROTECT);
    RCHECK(SetFileAttributesW(g_clean.dst_alpha, FILE_ATTRIBUTE_NORMAL) == TRUE);
    RCHECK(read_file_bytes(g_clean.dst_alpha, read_buf, sizeof(read_buf), &read_len));
    RCHECK(read_len == saved_alpha_len && memcmp(read_buf, saved_alpha, saved_alpha_len) == 0);

    // Untrusted filters and policy paths rejected cleanly.
    static const LPCWSTR k_bad_filters[] = {
        L"", L"..", L"..\\a.library-ms", L"sub\\a.library-ms",
        L"sub/a.library-ms", L"a:ads.library-ms", L"%TEMP%.library-ms", L"CON.library-ms"
    };
    for (size_t i = 0; i < sizeof(k_bad_filters) / sizeof(k_bad_filters[0]); ++i) {
        RCHECK(p_copy_libs(k_bad_filters[i]) == G_HRESULT_INVALID_NAME);
    }
    WCHAR trav_dir[260];
    swprintf(trav_dir, 260, L"%ls\\pol\\..\\dst", g_clean.base_dir);
    RCHECK(set_reg_sz(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value, L"\\\\server\\share"));
    RCHECK(p_copy_libs(alpha_name) == G_HRESULT_INVALID_NAME);
    RCHECK(set_reg_sz(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value, trav_dir));
    RCHECK(p_copy_libs(alpha_name) == G_HRESULT_INVALID_NAME);
    RCHECK(set_reg_sz(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value, g_clean.policy_dir));

    // Symlink rejection (source file, destination file, policy directory) preserves targets.
    pfn_create_symlink_w p_symlink =
        (pfn_create_symlink_w)(void *)GetProcAddress(k32, "CreateSymbolicLinkW");
    RCHECK(p_symlink != NULL);
    WCHAR sym_src_name[64], sym_dst_name[64];
    swprintf(sym_src_name, 64, L"z137_%lu_symsrc.library-ms", (unsigned long)pid);
    swprintf(sym_dst_name, 64, L"z137_%lu_symdst.library-ms", (unsigned long)pid);
    swprintf(g_clean.src_sym,    260, L"%ls\\%ls", g_clean.policy_dir, sym_src_name);
    swprintf(g_clean.src_symdst, 260, L"%ls\\%ls", g_clean.policy_dir, sym_dst_name);
    swprintf(g_clean.dst_sym,    260, L"%ls\\%ls", g_clean.dest_dir, sym_dst_name);
    swprintf(g_clean.sym_target, 260, L"%ls\\sentinel.txt", g_clean.base_dir);
    swprintf(g_clean.pol_link,   260, L"%ls\\pol_link", g_clean.base_dir);

    static const char k_sentinel[] = "SENTINEL_TARGET";
    RCHECK(write_file_bytes(g_clean.sym_target, k_sentinel, (DWORD)(sizeof(k_sentinel) - 1u)));
    RCHECK(p_symlink(g_clean.src_sym, g_clean.src_alpha, 0u) != 0);
    RCHECK(p_copy_libs(sym_src_name) == G_HRESULT_ACCESS_DENIED);
    DeleteFileW(g_clean.src_sym);
    g_clean.src_sym[0] = L'\0';

    RCHECK(write_file_bytes(g_clean.src_symdst, k_xml_alpha, (DWORD)(sizeof(k_xml_alpha) - 1u)));
    RCHECK(p_symlink(g_clean.dst_sym, g_clean.sym_target, 0u) != 0);
    RCHECK(p_copy_libs(sym_dst_name) == G_HRESULT_ACCESS_DENIED);
    RCHECK(read_file_bytes(g_clean.sym_target, read_buf, sizeof(read_buf) - 1u, &read_len));
    read_buf[read_len] = '\0';
    RCHECK(strcmp((const char *)read_buf, k_sentinel) == 0);
    DeleteFileW(g_clean.dst_sym);
    DeleteFileW(g_clean.src_symdst);
    DeleteFileW(g_clean.sym_target);
    g_clean.dst_sym[0] = L'\0';
    g_clean.src_symdst[0] = L'\0';
    g_clean.sym_target[0] = L'\0';

    RCHECK(p_symlink(g_clean.pol_link, g_clean.policy_dir, 1u) != 0);
    RCHECK(set_reg_sz(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value, g_clean.pol_link));
    RCHECK(p_copy_libs(alpha_name) == G_HRESULT_ACCESS_DENIED);
    RCHECK(set_reg_sz(HKEY_CURRENT_USER, k_policy_subkey, k_policy_value, g_clean.policy_dir));
    RemoveDirectoryW(g_clean.pol_link);
    DeleteFileW(g_clean.pol_link);
    g_clean.pol_link[0] = L'\0';

    // Overlong filter overflows WCHAR[260] -> STRSAFE_E_INSUFFICIENT_BUFFER.
    WCHAR overlong[260];
    for (int i = 0; i < 255; ++i) overlong[i] = L'x';
    overlong[255] = L'\0';
    RCHECK(p_copy_libs(overlong) == G_STRSAFE_E_INSUFFICIENT_BUFFER);

    // Stale deleted-library cleanup when FindFirstFileW misses.
    HKEY h_stale = NULL;
    RCHECK(g_clean.create_w(HKEY_CURRENT_USER, g_clean.reg_stale, 0, NULL, 0,
                            KEY_ALL_ACCESS, NULL, &h_stale, NULL) == ERROR_SUCCESS);
    g_clean.close_key(h_stale);
    RCHECK(p_is_lib_created(stale_name) == TRUE);
    RCHECK(p_copy_libs(L"no_match_z137_*.library-ms") == G_HRESULT_FILE_NOT_FOUND);
    RCHECK(p_is_lib_created(stale_name) == FALSE);
    RCHECK(p_is_lib_created(alpha_name) == TRUE);

    // Registered CLSID_LibraryDescription COM override path:
    // Commit failure preserves existing dst_alpha, leaves no temp files, leaks zero COM objects.
    guest_simple_com_t lib_factory = { g_fac_vtbl, 1 };
    RCHECK(p_co_reg(&k_clsid_librarydescription, &lib_factory,
                    G_CLSCTX_INPROC_SERVER, G_REGCLS_MULTIPLEUSE, &g_clean.lib_class_cookie) == G_S_OK);
    g_lib_fail_commit = TRUE;
    RCHECK(p_copy_libs(alpha_name) == G_E_FAIL);
    RCHECK(read_file_bytes(g_clean.dst_alpha, read_buf, sizeof(read_buf), &read_len));
    RCHECK(read_len == saved_alpha_len && memcmp(read_buf, saved_alpha, saved_alpha_len) == 0);
    RCHECK(!dir_has_tmp_files(g_clean.dest_dir));
    RCHECK(g_lib_live == 0);

    g_lib_fail_commit = FALSE;
    DeleteFileW(g_clean.dst_alpha);
    g_lib_loads = 0;
    g_lib_resolves = 0;
    g_lib_commits = 0;
    g_lib_sid[0] = L'\0';
    RCHECK(p_copy_libs(alpha_name) == G_S_OK);
    RCHECK(g_lib_loads == 1 && g_lib_resolves == 1 && g_lib_commits == 1);
    RCHECK(wcsncmp(g_lib_sid, L"S-1-", 4u) == 0);
    RCHECK(g_lib_live == 0);
    RCHECK(p_co_rev(g_clean.lib_class_cookie) == G_S_OK);
    g_clean.lib_class_cookie = 0;
    RCHECK(lib_factory.refs == 1);

    // =========================================================================
    // Section B: DetermineFolderDestinationParentAppID
    // =========================================================================
    LPWSTR out_id = (LPWSTR)(uintptr_t)0x1234u;
    void *out_item = (void *)(uintptr_t)0x5678u;
    BOOL is_exp = TRUE;

    // Guard / null pointer validation.
    RCHECK(p_det_appid(NULL, NULL, NULL, NULL, NULL) == G_E_POINTER);
    RCHECK(p_det_appid(NULL, NULL, NULL, (LPWSTR *)(void *)guard, NULL) == G_E_POINTER);
    RCHECK(p_det_appid(NULL, NULL, (void **)(void *)guard, &out_id, NULL) == G_E_POINTER);
    RCHECK(out_id == NULL);
    RCHECK(p_det_appid(NULL, NULL, NULL, &out_id, (BOOL *)(void *)guard) == G_E_POINTER);
    RCHECK(p_det_appid(NULL, (void *)guard, &out_item, &out_id, &is_exp) == G_E_POINTER);
    RCHECK(out_id == NULL && out_item == NULL && is_exp == FALSE);

    // Real built-in SHCreateItemFromParsingName filesystem folder -> Explorer fallback.
    void *fs_item = NULL;
    RCHECK(p_create_item(g_clean.policy_dir, NULL, &k_iid_ishellitem, &fs_item) == G_S_OK && fs_item);

    // Unaligned out_app_id and out_is_explorer with NULL resolver & NULL out_app_item.
    BYTE unaligned_out[32];
    memset(unaligned_out, 0xCC, sizeof(unaligned_out));
    RCHECK(p_det_appid(NULL, fs_item, NULL,
                       (LPWSTR *)(void *)(unaligned_out + 1u),
                       (BOOL *)(void *)(unaligned_out + 11u)) == G_S_OK);
    LPWSTR got_fs_id = NULL;
    BOOL got_fs_exp = FALSE;
    memcpy(&got_fs_id, unaligned_out + 1u, sizeof(got_fs_id));
    memcpy(&got_fs_exp, unaligned_out + 11u, sizeof(got_fs_exp));
    RCHECK(got_fs_id && wcscmp(got_fs_id, k_explorer_appid) == 0 && got_fs_exp == TRUE);
    RCHECK(unaligned_out[0] == 0xCC && unaligned_out[15] == 0xCC);
    g_cotask_free(got_fs_id);

    // Live guest IApplicationResolver + callback reentry on Explorer fallback (slot 8).
    guest_shell_item_t dummy_exp = { g_si_vtbl, 1, 0x40000000u, NULL, NULL, NULL, FALSE, G_S_OK, FALSE, 0u, 0u };
    guest_resolver_t res_ok = { g_resolver_vtbl, 1, 0, 0, G_S_OK, {0}, fs_item, FALSE, &dummy_exp, NULL, NULL };
    out_id = NULL;
    out_item = NULL;
    is_exp = FALSE;
    RCHECK(p_det_appid(&res_ok, fs_item, &out_item, &out_id, &is_exp) == G_S_OK);
    RCHECK(out_id && wcscmp(out_id, k_explorer_appid) == 0 && is_exp == TRUE);
    RCHECK(out_item == &dummy_exp && dummy_exp.refs == 2);
    RCHECK(res_ok.slot8_calls == 1 && wcscmp(res_ok.last_slot8, k_explorer_appid) == 0 && res_ok.reenter_ok);
    g_cotask_free(out_id);
    RCHECK(call_release(out_item) == 1u);
    res_ok.reenter_item = NULL;
    RCHECK(call_release(fs_item) == 0u);

    // Direct PKEY_AppUserModel_ID on virtual folder -> 0x80040F04.
    guest_shell_item_t direct_item = { g_si_vtbl, 1, 0u, L"Guest.DirectApp", NULL, NULL, FALSE, G_S_OK, FALSE, 0u, 0u };
    out_id = (LPWSTR)(uintptr_t)1u;
    is_exp = TRUE;
    RCHECK(p_det_appid(&res_ok, &direct_item, NULL, &out_id, &is_exp) == G_DESTS_E_DIRECT_APPID);
    RCHECK(out_id == NULL && is_exp == FALSE && direct_item.refs == 1);

    // Ancestor chain walk (child -> mid -> app_root) -> parent AppID + resolver slot 14.
    guest_shell_item_t app_root = { g_si_vtbl, 1, 0u, NULL, L"Guest.ParentApp137", NULL, FALSE, G_S_OK, FALSE, 0u, 0u };
    guest_shell_item_t mid_item = { g_si_vtbl, 1, 0u, NULL, NULL, &app_root, FALSE, G_S_OK, FALSE, 0u, 0u };
    guest_shell_item_t child_item = { g_si_vtbl, 1, 0u, NULL, NULL, &mid_item, FALSE, G_S_OK, FALSE, 0u, 0u };
    out_id = NULL;
    out_item = NULL;
    is_exp = TRUE;
    RCHECK(p_det_appid(&res_ok, &child_item, &out_item, &out_id, &is_exp) == G_S_OK);
    RCHECK(out_id && wcscmp(out_id, L"Guest.ParentApp137") == 0 && is_exp == FALSE);
    RCHECK(out_item == &app_root && res_ok.slot14_calls == 1);
    g_cotask_free(out_id);
    RCHECK(call_release(out_item) == 1u);
    RCHECK(child_item.refs == 1 && mid_item.refs == 1 && app_root.refs == 1);

    // Resolver slot 14 failure propagates error and leaves out-params nulled.
    guest_resolver_t res_fail = { g_resolver_vtbl, 1, 0, 0, G_E_FAIL, {0}, NULL, FALSE, NULL, NULL, NULL };
    out_id = (LPWSTR)(uintptr_t)1u;
    out_item = (void *)(uintptr_t)1u;
    is_exp = TRUE;
    RCHECK(p_det_appid(&res_fail, &child_item, &out_item, &out_id, &is_exp) == G_E_FAIL);
    RCHECK(out_id == NULL && out_item == NULL && is_exp == FALSE);
    RCHECK(child_item.refs == 1 && mid_item.refs == 1 && app_root.refs == 1);

    // Non-filesystem orphan without ancestor AppID -> Explorer fallback; slot 8 failure propagates.
    guest_shell_item_t orphan = { g_si_vtbl, 1, 0u, NULL, NULL, NULL, FALSE, G_S_OK, FALSE, 0u, 0u };
    out_id = NULL;
    is_exp = FALSE;
    RCHECK(p_det_appid(NULL, &orphan, NULL, &out_id, &is_exp) == G_S_OK);
    RCHECK(out_id && wcscmp(out_id, k_explorer_appid) == 0 && is_exp == TRUE);
    g_cotask_free(out_id);
    RCHECK(p_det_appid(&res_fail, &orphan, &out_item, &out_id, &is_exp) == G_E_FAIL);
    RCHECK(out_id == NULL && out_item == NULL && is_exp == FALSE && orphan.refs == 1);

    // Output aliasing & COM header aliasing rejected before writes.
    BYTE alias_buf[16];
    memset(alias_buf, 0x5A, sizeof(alias_buf));
    RCHECK(p_det_appid(&res_ok, &orphan, (void **)(void *)alias_buf, (LPWSTR *)(void *)alias_buf, NULL) == G_E_INVALIDARG);
    RCHECK(p_det_appid(NULL, &orphan, NULL, (LPWSTR *)(void *)alias_buf, (BOOL *)(void *)(alias_buf + 4u)) == G_E_INVALIDARG);
    RCHECK(p_det_appid(&res_ok, &orphan, (void **)(void *)alias_buf, &out_id, (BOOL *)(void *)alias_buf) == G_E_INVALIDARG);
    RCHECK(p_det_appid(NULL, &orphan, NULL, (LPWSTR *)(void *)&orphan, NULL) == G_E_INVALIDARG);
    for (size_t i = 0; i < sizeof(alias_buf); ++i) RCHECK(alias_buf[i] == 0x5A);

    // Malformed PROPVARIANT payloads rejected without faulting or leaking.
    guest_shell_item_t bad_pv_guard = { g_si_vtbl, 1, 0u, NULL, NULL, NULL, FALSE, G_S_OK, TRUE, G_VT_LPWSTR, (uint64_t)(uintptr_t)guard };
    RCHECK(p_det_appid(NULL, &bad_pv_guard, NULL, &out_id, &is_exp) == G_E_POINTER && bad_pv_guard.refs == 1);
    guest_shell_item_t bad_pv_null = { g_si_vtbl, 1, 0u, NULL, NULL, NULL, FALSE, G_S_OK, TRUE, G_VT_LPWSTR, 0u };
    RCHECK(p_det_appid(NULL, &bad_pv_null, NULL, &out_id, &is_exp) == G_E_INVALIDARG && bad_pv_null.refs == 1);
    guest_shell_item_t bad_pv_unk = { g_si_vtbl, 1, 0u, NULL, NULL, NULL, FALSE, G_S_OK, TRUE, G_VT_UNKNOWN, (uint64_t)(uintptr_t)guard };
    RCHECK(p_det_appid(NULL, &bad_pv_unk, NULL, &out_id, &is_exp) == G_E_INVALIDARG && bad_pv_unk.refs == 1);
    guest_shell_item_t bad_pv_empty = { g_si_vtbl, 1, 0u, NULL, L"", NULL, FALSE, G_S_OK, FALSE, 0u, 0u };
    RCHECK(p_det_appid(NULL, &bad_pv_empty, NULL, &out_id, &is_exp) == G_E_INVALIDARG && bad_pv_empty.refs == 1);

    // Bogus COM output on failing/succeeding resolver & post-callback page revocation.
    guest_resolver_t res_bogus_fail = { g_resolver_vtbl, 1, 0, 0, G_E_FAIL, {0}, NULL, FALSE, NULL, (void *)guard, NULL };
    RCHECK(p_det_appid(&res_bogus_fail, &orphan, &out_item, &out_id, &is_exp) == G_E_FAIL && res_bogus_fail.refs == 1);
    guest_resolver_t res_bogus_ok = { g_resolver_vtbl, 1, 0, 0, G_S_OK, {0}, NULL, FALSE, NULL, (void *)guard, NULL };
    RCHECK(p_det_appid(&res_bogus_ok, &orphan, &out_item, &out_id, &is_exp) == G_E_POINTER && res_bogus_ok.refs == 1);

    BYTE *rev_page = (BYTE *)VirtualAlloc(NULL, G_GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    RCHECK(rev_page != NULL);
    guest_resolver_t res_revoke = { g_resolver_vtbl, 1, 0, 0, G_S_OK, {0}, NULL, FALSE, &dummy_exp, NULL, rev_page };
    out_id = NULL;
    out_item = NULL;
    RCHECK(p_det_appid(&res_revoke, &orphan, &out_item, &out_id, (BOOL *)(void *)rev_page) == G_E_POINTER);
    RCHECK(out_id == NULL && out_item == NULL && dummy_exp.refs == 1 && res_revoke.refs == 1);
    RCHECK(VirtualFree(rev_page, 0u, MEM_RELEASE) == TRUE);

    // Cyclic parent chain (cyc_a -> cyc_b -> cyc_a) terminates boundedly -> Explorer fallback.
    guest_shell_item_t cyc_a = { g_si_vtbl, 1, 0u, NULL, NULL, NULL, FALSE, G_S_OK, FALSE, 0u, 0u };
    guest_shell_item_t cyc_b = { g_si_vtbl, 1, 0u, NULL, NULL, &cyc_a, FALSE, G_S_OK, FALSE, 0u, 0u };
    cyc_a.parent = &cyc_b;
    out_id = NULL;
    is_exp = FALSE;
    RCHECK(p_det_appid(NULL, &cyc_a, NULL, &out_id, &is_exp) == G_S_OK);
    RCHECK(out_id && wcscmp(out_id, k_explorer_appid) == 0 && is_exp == TRUE);
    g_cotask_free(out_id);
    RCHECK(cyc_a.refs == 1 && cyc_b.refs == 1);

    // QI(IShellItem2) and GetAttributes failures propagate cleanly.
    guest_shell_item_t no_si2 = { g_si_vtbl, 1, 0u, NULL, NULL, NULL, TRUE, G_S_OK, FALSE, 0u, 0u };
    RCHECK(p_det_appid(NULL, &no_si2, NULL, &out_id, NULL) == G_E_NOINTERFACE && no_si2.refs == 1);
    guest_shell_item_t bad_attr = { g_si_vtbl, 1, 0u, NULL, NULL, NULL, FALSE, G_E_INVALIDARG, FALSE, 0u, 0u };
    RCHECK(p_det_appid(NULL, &bad_attr, NULL, &out_id, NULL) == G_E_INVALIDARG && bad_attr.refs == 1);
    RCHECK(res_ok.refs == 1 && res_fail.refs == 1);

    run_cleanup();
    p_co_uninit();
    CHECK(VirtualFree(region, 0u, MEM_RELEASE) == TRUE);
    CHECK(FreeLibrary(shell32) == TRUE);
    CHECK(FreeLibrary(ole32) == TRUE);
    CHECK(FreeLibrary(advapi) == TRUE);
    CHECK(FreeLibrary(ws) == TRUE);

    puts("PASS zero_lib137");
    return 0;
}
