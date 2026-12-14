// Dynamic Win64 guest checks for verified windows.storage.dll exports:
//   - CTaskAddDoc_Create (#140, RVA 0x2e92b0)
//   - STORAGE_MakeDestinationItem (#553, RVA 0x51ea80 -> 0x1800b4a70)
//   - #2001 TestHook_CShellItem_GetProperty (RVA 0x2aaef0)
//   - #2005 TestHook_QueryFeatureState (RVA 0x301380)
//   - #2008 TestHook_IsDeferredPrecreateAllowed (RVA 0x4b9ca0)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define HR_DESTS_NO_HANDLER ((HRESULT)0x80040F03L)
#define HR_DESTS_NORECDOCS  ((HRESULT)0x80040F04L)
#define WM_SHELL_ADD_RECENT 0x0412u
#define SFGAO_CANLINK_VAL   0x00000004u
#define SFGAO_FOLDER_VAL    0x20000000u
#define SFGAO_FILESYS_VAL   0x40000000u
#define VT_BSTR_VAL         8u
#define VT_BOOL_VAL         11u
#define VT_LPWSTR_VAL       31u

typedef struct {
    GUID fmtid;
    DWORD pid;
} TEST_PROPERTYKEY;

typedef struct {
    WORD vt;
    WORD r1;
    WORD r2;
    WORD r3;
    union {
        int16_t boolVal;
        LPWSTR pwszVal;
        void *ptrVal;
        uint64_t raw[2];
    };
} TEST_VARIANT;

_Static_assert(sizeof(TEST_PROPERTYKEY) == 20, "PROPERTYKEY size");
_Static_assert(sizeof(TEST_VARIANT) == 24, "VARIANT/PROPVARIANT size");

typedef HRESULT (WINAPI *pfn_task_add_doc_create)(HANDLE, DWORD, void **);
typedef HRESULT (WINAPI *pfn_make_dest_item)(void *, void *, LPCWSTR, DWORD, LPCWSTR, DWORD, LPWSTR *);
typedef HRESULT (WINAPI *pfn_hook_get_prop)(void *, const TEST_PROPERTYKEY *, TEST_VARIANT *);
typedef BOOL    (WINAPI *pfn_hook_query_feat)(UINT, DWORD *);
typedef uint8_t (WINAPI *pfn_hook_deferred_precreate)(void);

typedef void    (WINAPI *pfn_add_item_recent)(const void *, LPCWSTR, LPCWSTR, LPCWSTR, BOOL, DWORD, DWORD, BOOL);
typedef void    (WINAPI *pfn_sh_add_recent)(UINT, const void *);
typedef HRESULT (WINAPI *pfn_sh_set_kf)(const GUID *, DWORD, HANDLE, LPCWSTR);
typedef HANDLE  (WINAPI *pfn_sh_alloc_shared)(const void *, DWORD, DWORD);
typedef void *  (WINAPI *pfn_sh_lock_shared)(HANDLE, DWORD);
typedef BOOL    (WINAPI *pfn_sh_unlock_shared)(void *);
typedef BOOL    (WINAPI *pfn_sh_free_shared)(HANDLE, DWORD);
typedef BOOL    (WINAPI *pfn_set_shell_win)(HWND);
typedef void *  (WINAPI *pfn_cotask_alloc)(SIZE_T);
typedef void    (WINAPI *pfn_cotask_free)(void *);
typedef HRESULT (WINAPI *pfn_propvar_clear)(void *);
typedef HRESULT (WINAPI *pfn_var_clear)(void *);
typedef LONG    (WINAPI *pfn_reg_override)(HKEY, HKEY);

static pfn_cotask_alloc g_cotask_alloc = NULL;
static pfn_cotask_free g_cotask_free = NULL;
static pfn_var_clear g_var_clear = NULL;

static const GUID k_iid_unknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_runnable = {
    0x85788D00u, 0x6807u, 0x11D0u, {0xB8, 0x10, 0x00, 0xC0, 0x4F, 0xD7, 0x06, 0xEC}};
static const GUID k_iid_sp = {
    0x6D5140C1u, 0x7436u, 0x11CEu, {0x80, 0x34, 0x00, 0xAA, 0x00, 0x60, 0x09, 0xFA}};
static const GUID k_iid_qc = {
    0x7307055Cu, 0xB24Au, 0x486Bu, {0x9F, 0x25, 0x16, 0x3E, 0x59, 0x7A, 0x28, 0xA9}};
static const GUID k_iid_cancel = {
    0xF279B885u, 0x0AE9u, 0x4B85u, {0xAC, 0x06, 0xDD, 0xEC, 0xF9, 0x40, 0x89, 0x41}};
static const GUID k_iid_test_task = {
    0xACBA1158u, 0x6622u, 0x4EF0u, {0x9B, 0x2E, 0x99, 0x62, 0xFF, 0x72, 0xDA, 0x8C}};
static const GUID k_iid_shell_item2 = {
    0x7E9FB0D3u, 0x919Fu, 0x4307u, {0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93}};
static const GUID k_iid_prop_store = {
    0x886D8EEBu, 0x8CF2u, 0x4446u, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}};
static const GUID k_iid_prop_bag = {
    0x55272A00u, 0x42CBu, 0x11CEu, {0x81, 0x35, 0x00, 0xAA, 0x00, 0x4B, 0xB8, 0x51}};
static const GUID k_iid_enum_handlers = {
    0x973810AEu, 0x9599u, 0x4B88u, {0x9E, 0x4D, 0x6E, 0xE9, 0x8C, 0x95, 0x52, 0xDA}};
static const GUID k_iid_with_appid = {
    0x36DB0196u, 0x9665u, 0x46D1u, {0x9B, 0xA7, 0xD3, 0x70, 0x9E, 0xEC, 0xF9, 0xED}};
static const GUID k_iid_with_progid = {
    0x71E806FBu, 0x8DEEu, 0x46FCu, {0xBF, 0x8C, 0x77, 0x48, 0xA8, 0xA1, 0xAE, 0x13}};
static const GUID k_iid_app_resolver = {
    0xDE25675Au, 0x72DEu, 0x44B4u, {0x93, 0x73, 0x05, 0x17, 0x04, 0x50, 0xC1, 0x40}};
static const GUID k_bhid_enum_all = {
    0xA4F44537u, 0x5D1Cu, 0x466Bu, {0xA7, 0x4A, 0x62, 0x93, 0x7C, 0x38, 0xFA, 0x0C}};
static const GUID k_folderid_recent = {
    0xAE50C081u, 0xEBD2u, 0x438Au, {0x86, 0x55, 0x8A, 0x09, 0x2E, 0x34, 0x98, 0x7A}};
static const TEST_PROPERTYKEY k_pkey_title = {
    {0xF29F85E0u, 0x4FF9u, 0x1068u, {0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9}}, 2u};

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static LPWSTR dup_cotask_w(const WCHAR *src) {
    size_t n = wcslen(src) + 1;
    LPWSTR p = (LPWSTR)g_cotask_alloc(n * sizeof(WCHAR));
    if (p) memcpy(p, src, n * sizeof(WCHAR));
    return p;
}

static ULONG com_addref(void *obj) {
    typedef ULONG (WINAPI *fn_t)(void *);
    void **v = *(void ***)obj;
    return ((fn_t)v[1])(obj);
}

static ULONG com_release(void *obj) {
    typedef ULONG (WINAPI *fn_t)(void *);
    void **v = *(void ***)obj;
    return ((fn_t)v[2])(obj);
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    typedef HRESULT (WINAPI *fn_t)(void *, const GUID *, void **);
    void **v = *(void ***)obj;
    return ((fn_t)v[0])(obj, iid, out);
}

static int openwith_key_exists(const WCHAR *ext) {
    WCHAR sub[256];
    swprintf(sub, 256,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\%ls\\OpenWithList",
        ext);
    HKEY hk = NULL;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, sub, 0, KEY_READ, &hk) == ERROR_SUCCESS) {
        RegCloseKey(hk);
        return 1;
    }
    return 0;
}

static size_t build_raw_packet(
    uint8_t *buf, size_t cap,
    const WCHAR *path, const WCHAR *proc_name,
    const uint8_t *pidl, size_t pidl_len,
    DWORD sender_pid, DWORD f_is_link, DWORD f_add_to_recent) {
    if (cap < 0x3cu) return 0;
    memset(buf, 0, cap);
    size_t pos = 0x3cu;
    uint32_t off_path = 0, off_pidl = 0, off_proc = 0;

    if (path) {
        size_t bytes = (wcslen(path) + 1) * sizeof(WCHAR);
        size_t aligned = (bytes + 3u) & ~3u;
        if (pos + aligned > cap) return 0;
        off_path = (uint32_t)pos;
        memcpy(buf + pos, path, bytes);
        pos += aligned;
    }
    if (pidl && pidl_len > 0) {
        size_t aligned = (pidl_len + 3u) & ~3u;
        if (pos + aligned > cap) return 0;
        off_pidl = (uint32_t)pos;
        memcpy(buf + pos, pidl, pidl_len);
        pos += aligned;
    }
    if (proc_name) {
        size_t bytes = (wcslen(proc_name) + 1) * sizeof(WCHAR);
        size_t aligned = (bytes + 3u) & ~3u;
        if (pos + aligned > cap) return 0;
        off_proc = (uint32_t)pos;
        memcpy(buf + pos, proc_name, bytes);
        pos += aligned;
    }
    memcpy(buf + 0x00, &off_path, 4);
    memcpy(buf + 0x04, &off_pidl, 4);
    memcpy(buf + 0x08, &off_proc, 4);
    memcpy(buf + 0x20, &sender_pid, 4);
    memcpy(buf + 0x24, &f_is_link, 4);
    memcpy(buf + 0x2c, &f_add_to_recent, 4);
    buf[0x38] = 1;
    return pos;
}

// ---------------------------------------------------------------------------
// Guest COM mocks for STORAGE_MakeDestinationItem and #2001
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
    const WCHAR *prop_val;
    void *protect_on_get;
} guest_pstore;

static HRESULT WINAPI gps_qi(void *self, const GUID *iid, void **ppv) {
    guest_pstore *o = (guest_pstore *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &k_iid_unknown) || guid_eq(iid, &k_iid_prop_store)) {
        InterlockedIncrement(&o->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gps_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_pstore *)self)->refs);
}
static ULONG WINAPI gps_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_pstore *)self)->refs);
}
static HRESULT WINAPI gps_unused(void *self) { (void)self; return E_NOTIMPL; }
static HRESULT WINAPI gps_get_value(void *self, const TEST_PROPERTYKEY *key, TEST_VARIANT *out) {
    guest_pstore *o = (guest_pstore *)self;
    if (!key || !out) return E_POINTER;
    if (guid_eq(&key->fmtid, &k_pkey_title.fmtid) && key->pid == k_pkey_title.pid) {
        out->vt = VT_LPWSTR_VAL;
        out->pwszVal = dup_cotask_w(o->prop_val);
        if (o->protect_on_get) {
            DWORD old_prot = 0;
            VirtualProtect(o->protect_on_get, 0x1000, PAGE_NOACCESS, &old_prot);
        }
        return out->pwszVal ? S_OK : E_OUTOFMEMORY;
    }
    return S_OK;
}
static void *g_ps_vtbl[8] = {
    (void *)gps_qi, (void *)gps_addref, (void *)gps_release,
    (void *)gps_unused, (void *)gps_unused, (void *)gps_get_value,
    (void *)gps_unused, (void *)gps_unused
};

typedef struct {
    void **vtbl;
    LONG refs;
    const WCHAR *id;
} guest_handler;

static HRESULT WINAPI gh_qi(void *self, const GUID *iid, void **ppv) {
    guest_handler *o = (guest_handler *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &k_iid_unknown) || guid_eq(iid, &k_iid_with_appid) || guid_eq(iid, &k_iid_with_progid)) {
        InterlockedIncrement(&o->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gh_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_handler *)self)->refs);
}
static ULONG WINAPI gh_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_handler *)self)->refs);
}
static HRESULT WINAPI gh_get_name(void *self, LPWSTR *out) {
    (void)self;
    *out = dup_cotask_w(L"C:\\Apps\\guest_demo.exe");
    return *out ? S_OK : E_OUTOFMEMORY;
}
static HRESULT WINAPI gh_get_id(void *self, LPWSTR *out) {
    guest_handler *o = (guest_handler *)self;
    *out = dup_cotask_w(o->id);
    return *out ? S_OK : E_OUTOFMEMORY;
}
static void *g_handler_vtbl[5] = {
    (void *)gh_qi, (void *)gh_addref, (void *)gh_release,
    (void *)gh_get_name, (void *)gh_get_id
};

typedef struct {
    void **vtbl;
    LONG refs;
    int emitted;
    guest_handler *handler;
} guest_enum;

static HRESULT WINAPI ge_qi(void *self, const GUID *iid, void **ppv) {
    guest_enum *o = (guest_enum *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &k_iid_unknown) || guid_eq(iid, &k_iid_enum_handlers)) {
        InterlockedIncrement(&o->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI ge_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_enum *)self)->refs);
}
static ULONG WINAPI ge_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_enum *)self)->refs);
}
static HRESULT WINAPI ge_next(void *self, ULONG celt, void **out, ULONG *fetched) {
    guest_enum *o = (guest_enum *)self;
    if (celt == 0 || o->emitted) {
        if (fetched) *fetched = 0;
        return S_FALSE;
    }
    o->emitted = 1;
    InterlockedIncrement(&o->handler->refs);
    *out = o->handler;
    if (fetched) *fetched = 1;
    return S_OK;
}
static void *g_enum_vtbl[4] = {
    (void *)ge_qi, (void *)ge_addref, (void *)ge_release, (void *)ge_next
};

typedef struct {
    void **vtbl;
    LONG refs;
    DWORD attrs;
    int set_success;
    int update_calls;
    int ps_keys_calls;
    WCHAR seen_progid[128];
    guest_enum *enumerator;
    guest_pstore *pstore;
    void *protect_on_addref;
    void *protect_on_update;
} guest_item;

static HRESULT WINAPI gi_qi(void *self, const GUID *iid, void **ppv) {
    guest_item *o = (guest_item *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &k_iid_unknown) || guid_eq(iid, &k_iid_shell_item2)) {
        InterlockedIncrement(&o->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gi_addref(void *self) {
    guest_item *o = (guest_item *)self;
    if (o->protect_on_addref) {
        DWORD old_prot = 0;
        VirtualProtect(o->protect_on_addref, 0x1000, PAGE_NOACCESS, &old_prot);
    }
    return (ULONG)InterlockedIncrement(&o->refs);
}
static ULONG WINAPI gi_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_item *)self)->refs);
}
static HRESULT WINAPI gi_bind(void *self, void *pbc, const GUID *bhid, const GUID *riid, void **ppv) {
    guest_item *o = (guest_item *)self;
    (void)pbc; (void)riid;
    *ppv = NULL;
    if (o->enumerator && guid_eq(bhid, &k_bhid_enum_all)) {
        o->enumerator->emitted = 0;
        InterlockedIncrement(&o->enumerator->refs);
        *ppv = o->enumerator;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static HRESULT WINAPI gi_get_attrs(void *self, DWORD mask, DWORD *out) {
    guest_item *o = (guest_item *)self;
    *out = o->attrs & mask;
    return S_OK;
}
static HRESULT WINAPI gi_get_ps_for_keys(
    void *self, const TEST_PROPERTYKEY *keys, UINT ckeys, DWORD flags, const GUID *riid, void **ppv) {
    guest_item *o = (guest_item *)self;
    (void)keys; (void)riid;
    o->ps_keys_calls++;
    if (ckeys != 1 || flags != 0x60 || !o->pstore) return E_INVALIDARG;
    InterlockedIncrement(&o->pstore->refs);
    *ppv = o->pstore;
    return S_OK;
}
static HRESULT WINAPI gi_update(void *self, void *pbc) {
    typedef HRESULT (WINAPI *get_param_fn)(void *, LPCWSTR, void **);
    typedef HRESULT (WINAPI *bag_read_fn)(void *, LPCWSTR, TEST_VARIANT *, void *);
    typedef HRESULT (WINAPI *bag_write_fn)(void *, LPCWSTR, const TEST_VARIANT *);
    guest_item *o = (guest_item *)self;
    o->update_calls++;
    if (!pbc) return E_INVALIDARG;
    void **pv = *(void ***)pbc;
    void *unk = NULL;
    HRESULT hr = ((get_param_fn)pv[10])(pbc, L"SHBindCtxPropertyBag", &unk);
    if (hr < 0 || !unk) return E_FAIL;
    void *bag = NULL;
    hr = com_qi(unk, &k_iid_prop_bag, &bag);
    com_release(unk);
    if (hr < 0 || !bag) return E_FAIL;

    void **bv = *(void ***)bag;
    TEST_VARIANT v;
    memset(&v, 0, sizeof(v));
    v.vt = VT_BSTR_VAL;
    if (((bag_read_fn)bv[3])(bag, L"ExplicitProgid", &v, NULL) >= 0 && v.pwszVal) {
        wcsncpy(o->seen_progid, v.pwszVal, 127);
        o->seen_progid[127] = 0;
        g_var_clear(&v);
    }
    if (o->set_success) {
        TEST_VARIANT okv;
        memset(&okv, 0, sizeof(okv));
        okv.vt = VT_BOOL_VAL;
        okv.boolVal = -1;
        ((bag_write_fn)bv[4])(bag, L"ExplicitAssociationSuccessful", &okv);
    }
    com_release(bag);
    if (o->protect_on_update) {
        DWORD old_prot = 0;
        VirtualProtect(o->protect_on_update, 0x1000, PAGE_NOACCESS, &old_prot);
    }
    return S_OK;
}
static HRESULT WINAPI gi_unused(void *self) { (void)self; return E_NOTIMPL; }
static void *g_item_vtbl[13] = {
    (void *)gi_qi, (void *)gi_addref, (void *)gi_release,
    (void *)gi_bind, (void *)gi_unused, (void *)gi_unused,
    (void *)gi_get_attrs, (void *)gi_unused, (void *)gi_unused,
    (void *)gi_unused, (void *)gi_get_ps_for_keys, (void *)gi_unused,
    (void *)gi_update
};

typedef struct {
    void **vtbl;
    LONG refs;
    const WCHAR *app_id;
} guest_resolver;

static HRESULT WINAPI gr_qi(void *self, const GUID *iid, void **ppv) {
    guest_resolver *o = (guest_resolver *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &k_iid_unknown) || guid_eq(iid, &k_iid_app_resolver)) {
        InterlockedIncrement(&o->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gr_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_resolver *)self)->refs);
}
static ULONG WINAPI gr_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_resolver *)self)->refs);
}
static HRESULT WINAPI gr_unused(void *self) { (void)self; return E_NOTIMPL; }
static HRESULT WINAPI gr_get_appid_for_proc(
    void *self, DWORD pid, LPWSTR *out_id, void *a, void *b, void *c) {
    guest_resolver *o = (guest_resolver *)self;
    (void)pid; (void)a; (void)b; (void)c;
    *out_id = dup_cotask_w(o->app_id);
    return *out_id ? S_OK : E_OUTOFMEMORY;
}
static void *g_res_vtbl[7] = {
    (void *)gr_qi, (void *)gr_addref, (void *)gr_release,
    (void *)gr_unused, (void *)gr_unused, (void *)gr_unused,
    (void *)gr_get_appid_for_proc
};

int main(void) {
    HMODULE h_storage = LoadLibraryA("windows.storage.dll");
    HMODULE h_shell = LoadLibraryA("shell32.dll");
    HMODULE h_shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE h_ole32 = LoadLibraryA("ole32.dll");
    HMODULE h_oleaut = LoadLibraryA("oleaut32.dll");
    HMODULE h_user32 = LoadLibraryA("user32.dll");
    HMODULE h_advapi = LoadLibraryA("advapi32.dll");
    CHECK(h_storage && h_shell && h_shlwapi && h_ole32 && h_oleaut && h_user32 && h_advapi);

    pfn_reg_override p_reg_override =
        (pfn_reg_override)(void *)GetProcAddress(h_advapi, "RegOverridePredefKey");
    CHECK(p_reg_override != NULL);

    // Isolate HKCU and HKLM so guest tests never mutate or delete preexisting registry state.
    WCHAR hkcu_iso[96];
    WCHAR hklm_iso[96];
    HKEY h_cu_root = NULL;
    HKEY h_lm_root = NULL;
    DWORD pid = GetCurrentProcessId();
    DWORD tick = GetTickCount();
    int hives_ok = 0;
    for (unsigned attempt = 0; attempt < 64u; attempt++) {
        DWORD disp_cu = 0, disp_lm = 0;
        swprintf(hkcu_iso, 96, L"ZeroPersist171CU_%lu_%lu_%u", (unsigned long)pid, (unsigned long)tick, attempt);
        swprintf(hklm_iso, 96, L"ZeroPersist171LM_%lu_%lu_%u", (unsigned long)pid, (unsigned long)tick, attempt);
        if (RegCreateKeyExW(HKEY_USERS, hkcu_iso, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_cu_root, &disp_cu) != ERROR_SUCCESS) {
            continue;
        }
        if (disp_cu != REG_CREATED_NEW_KEY) {
            RegCloseKey(h_cu_root);
            h_cu_root = NULL;
            continue;
        }
        if (RegCreateKeyExW(HKEY_USERS, hklm_iso, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_lm_root, &disp_lm) != ERROR_SUCCESS) {
            RegCloseKey(h_cu_root);
            RegDeleteTreeW(HKEY_USERS, hkcu_iso);
            h_cu_root = NULL;
            continue;
        }
        if (disp_lm != REG_CREATED_NEW_KEY) {
            RegCloseKey(h_lm_root);
            RegCloseKey(h_cu_root);
            RegDeleteTreeW(HKEY_USERS, hkcu_iso);
            h_lm_root = NULL;
            h_cu_root = NULL;
            continue;
        }
        hives_ok = 1;
        break;
    }
    CHECK(hives_ok);
    CHECK(p_reg_override(HKEY_CURRENT_USER, h_cu_root) == ERROR_SUCCESS);
    CHECK(p_reg_override(HKEY_LOCAL_MACHINE, h_lm_root) == ERROR_SUCCESS);
    CHECK(RegCloseKey(h_cu_root) == ERROR_SUCCESS);
    CHECK(RegCloseKey(h_lm_root) == ERROR_SUCCESS);

    g_cotask_alloc = (pfn_cotask_alloc)(void *)GetProcAddress(h_ole32, "CoTaskMemAlloc");
    g_cotask_free = (pfn_cotask_free)(void *)GetProcAddress(h_ole32, "CoTaskMemFree");
    g_var_clear = (pfn_var_clear)(void *)GetProcAddress(h_oleaut, "VariantClear");
    pfn_propvar_clear p_pv_clear = (pfn_propvar_clear)(void *)GetProcAddress(h_ole32, "PropVariantClear");
    CHECK(g_cotask_alloc && g_cotask_free && g_var_clear && p_pv_clear);

    pfn_task_add_doc_create p_task_create =
        (pfn_task_add_doc_create)(void *)GetProcAddress(h_storage, "CTaskAddDoc_Create");
    pfn_task_add_doc_create p_task_create_ord =
        (pfn_task_add_doc_create)(void *)GetProcAddress(h_storage, (LPCSTR)(uintptr_t)140);
    pfn_make_dest_item p_make_dest =
        (pfn_make_dest_item)(void *)GetProcAddress(h_storage, "STORAGE_MakeDestinationItem");
    pfn_make_dest_item p_make_dest_ord =
        (pfn_make_dest_item)(void *)GetProcAddress(h_storage, (LPCSTR)(uintptr_t)553);
    pfn_hook_get_prop p_hook_2001 =
        (pfn_hook_get_prop)(void *)GetProcAddress(h_storage, (LPCSTR)(uintptr_t)2001);
    pfn_hook_query_feat p_hook_2005 =
        (pfn_hook_query_feat)(void *)GetProcAddress(h_storage, (LPCSTR)(uintptr_t)2005);
    pfn_hook_deferred_precreate p_hook_2008 =
        (pfn_hook_deferred_precreate)(void *)GetProcAddress(h_storage, (LPCSTR)(uintptr_t)2008);
    CHECK(p_task_create && p_task_create == p_task_create_ord);
    CHECK(p_make_dest && p_make_dest == p_make_dest_ord);
    CHECK(p_hook_2001 && p_hook_2005 && p_hook_2008);

    // 1. CTaskAddDoc_Create (#140) with real RecentDocs backend.
    {
        pfn_add_item_recent p_add_recent =
            (pfn_add_item_recent)(void *)GetProcAddress(h_storage, "STORAGE_AddItemToRecentDocs");
        pfn_sh_add_recent p_sh_add_recent =
            (pfn_sh_add_recent)(void *)GetProcAddress(h_shell, "SHAddToRecentDocs");
        pfn_sh_set_kf p_set_kf =
            (pfn_sh_set_kf)(void *)GetProcAddress(h_storage, "SHSetKnownFolderPath");
        pfn_sh_alloc_shared p_alloc_shared =
            (pfn_sh_alloc_shared)(void *)GetProcAddress(h_shlwapi, "SHAllocShared");
        pfn_sh_lock_shared p_lock_shared =
            (pfn_sh_lock_shared)(void *)GetProcAddress(h_shlwapi, "SHLockShared");
        pfn_sh_unlock_shared p_unlock_shared =
            (pfn_sh_unlock_shared)(void *)GetProcAddress(h_shlwapi, "SHUnlockShared");
        pfn_sh_free_shared p_free_shared =
            (pfn_sh_free_shared)(void *)GetProcAddress(h_shlwapi, "SHFreeShared");
        pfn_set_shell_win p_set_shell =
            (pfn_set_shell_win)(void *)GetProcAddress(h_user32, "SetShellWindow");
        CHECK(p_add_recent && p_sh_add_recent && p_set_kf &&
              p_alloc_shared && p_lock_shared && p_unlock_shared && p_free_shared && p_set_shell);

        CHECK(p_task_create(NULL, 0, NULL) == E_POINTER);
        void *sentinel = (void *)(uintptr_t)0x1234;
        CHECK(p_task_create(NULL, 0, &sentinel) == E_FAIL);
        CHECK(sentinel == NULL);

        // Create a strictly new unique temp directory so preexisting files are never affected.
        WCHAR temp_root[MAX_PATH];
        CHECK(GetTempPathW(MAX_PATH, temp_root) > 0);
        WCHAR parent_dir[MAX_PATH], recent_dir[MAX_PATH];
        int dir_created = 0;
        for (unsigned attempt = 0; attempt < 64u; attempt++) {
            swprintf(parent_dir, MAX_PATH, L"%lszero_persist171_recent_%lu_%lu_%u",
                     temp_root, (unsigned long)pid, (unsigned long)tick, attempt);
            if (CreateDirectoryW(parent_dir, NULL)) {
                dir_created = 1;
                break;
            }
            CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
        }
        CHECK(dir_created);
        CHECK(swprintf(recent_dir, MAX_PATH, L"%ls\\Recent", parent_dir) > 0);
        CHECK(CreateDirectoryW(recent_dir, NULL));
        CHECK(p_set_kf(&k_folderid_recent, 0x2000, NULL, recent_dir) == S_OK);

        WCHAR unowned_path[MAX_PATH];
        swprintf(unowned_path, MAX_PATH, L"%ls\\preexisting_keep.txt", recent_dir);
        HANDLE hu = CreateFileW(unowned_path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hu != INVALID_HANDLE_VALUE);
        DWORD wr = 0;
        CHECK(WriteFile(hu, "keep", 4, &wr, NULL) && CloseHandle(hu));

        WCHAR doc_path[MAX_PATH];
        swprintf(doc_path, MAX_PATH, L"%ls\\guest_doc.p171g", recent_dir);
        HANDLE hf = CreateFileW(doc_path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        CHECK(WriteFile(hf, "p171", 4, &wr, NULL) && CloseHandle(hf));

        p_sh_add_recent(0, NULL);

        HWND hwnd = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 16, 16, NULL, NULL, NULL, NULL);
        CHECK(hwnd && p_set_shell(hwnd));

        p_add_recent(NULL, doc_path, NULL, L"C:\\Apps\\zero_persist171_app.exe", TRUE, 0, 0, FALSE);

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, hwnd, WM_SHELL_ADD_RECENT, WM_SHELL_ADD_RECENT, PM_REMOVE));
        HANDLE h_shared = (HANDLE)msg.wParam;
        DWORD spid = (DWORD)msg.lParam;
        CHECK(h_shared != NULL);

        uint8_t unaligned_out[16];
        memset(unaligned_out, 0xAA, sizeof(unaligned_out));
        CHECK(p_task_create(h_shared, spid, (void **)(unaligned_out + 1)) == S_OK);
        void *task = NULL;
        memcpy(&task, unaligned_out + 1, sizeof(task));
        CHECK(task != NULL);

        // Verify IRunnableTask state + secondary interfaces.
        void **tv = *(void ***)task;
        typedef HRESULT (WINAPI *run_fn)(void *);
        typedef HRESULT (WINAPI *kill_fn)(void *, BOOL);
        typedef ULONG   (WINAPI *is_run_fn)(void *);
        typedef HRESULT (WINAPI *qs_fn)(void *, const GUID *, const GUID *, void **);
        typedef HRESULT (WINAPI *get_ev_fn)(void *, HANDLE *);

        // Forged stack stub copying live vtables is rejected without deref.
        void *forged_stub[5];
        memcpy(forged_stub, task, sizeof(forged_stub));
        void *f_out = (void *)(uintptr_t)0x5678;
        CHECK(com_qi(forged_stub, &k_iid_unknown, &f_out) == E_INVALIDARG && f_out == NULL);
        CHECK(com_addref(forged_stub) == 0u);
        CHECK(com_release(forged_stub) == 0u);
        CHECK(((run_fn)tv[3])(forged_stub) == E_INVALIDARG);
        CHECK(((kill_fn)tv[4])(forged_stub, FALSE) == E_INVALIDARG);
        CHECK(((run_fn)tv[5])(forged_stub) == E_INVALIDARG);
        CHECK(((run_fn)tv[6])(forged_stub) == E_INVALIDARG);
        CHECK(((is_run_fn)tv[7])(forged_stub) == 0u);

        void *run_if = NULL;
        CHECK(com_qi(task, &k_iid_runnable, &run_if) == S_OK && run_if == task);
        com_release(run_if);

        void *sp = NULL;
        CHECK(com_qi(task, &k_iid_sp, &sp) == S_OK && sp != NULL);
        // Cross-interface confusion rejected.
        CHECK(((run_fn)tv[3])(sp) == E_INVALIDARG);
        CHECK(((qs_fn)(*(void ***)sp)[3])(task, &k_iid_qc, &k_iid_qc, &f_out) == E_INVALIDARG);
        void *qc = NULL;
        CHECK(((qs_fn)(*(void ***)sp)[3])(sp, &k_iid_qc, &k_iid_qc, &qc) == S_OK && qc != NULL);
        CHECK(((run_fn)(*(void ***)qc)[3])(qc) == S_OK);
        com_release(qc);
        com_release(sp);

        void *cancel_if = NULL;
        CHECK(com_qi(task, &k_iid_cancel, &cancel_if) == S_OK && cancel_if != NULL);
        HANDLE ev = NULL;
        CHECK(((get_ev_fn)(*(void ***)cancel_if)[3])(cancel_if, &ev) == S_OK && ev != NULL);
        CHECK(CloseHandle(ev));
        com_release(cancel_if);

        CHECK(((is_run_fn)tv[7])(task) == 0u);
        CHECK(((kill_fn)tv[4])(task, FALSE) == E_NOTIMPL);
        CHECK(((run_fn)tv[5])(task) == E_NOTIMPL);
        CHECK(((run_fn)tv[6])(task) == E_FAIL);

        CHECK(((run_fn)tv[3])(task) == S_OK);
        CHECK(((is_run_fn)tv[7])(task) == 4u);
        CHECK(((run_fn)tv[3])(task) == E_FAIL);
        CHECK(p_lock_shared(h_shared, spid) == NULL);
        CHECK(com_release(task) == 0u);
        // Stale `this` rejected after final Release via saved vtable pointers (no deref of freed stub).
        typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
        typedef ULONG   (WINAPI *ref_fn)(void *);
        CHECK(((ref_fn)tv[2])(task) == 0u);
        CHECK(((ref_fn)tv[1])(task) == 0u);
        CHECK(((qi_fn)tv[0])(task, &k_iid_unknown, &f_out) == E_INVALIDARG);
        CHECK(((run_fn)tv[3])(task) == E_INVALIDARG);

        // Verify real RecentDocs .lnk + HKCU OpenWithList side effects & unowned file preserved.
        WCHAR lnk_path[MAX_PATH];
        swprintf(lnk_path, MAX_PATH, L"%ls\\guest_doc.p171g.lnk", recent_dir);
        CHECK(GetFileAttributesW(lnk_path) != INVALID_FILE_ATTRIBUTES);
        CHECK(GetFileAttributesW(unowned_path) != INVALID_FILE_ATTRIBUTES);

        HKEY hk = NULL;
        CHECK(RegOpenKeyExW(
            HKEY_CURRENT_USER,
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.p171g\\OpenWithList",
            0, KEY_READ, &hk) == ERROR_SUCCESS);
        WCHAR app_buf[64];
        DWORD app_cb = sizeof(app_buf);
        DWORD ty = 0;
        CHECK(RegQueryValueExW(hk, L"a", NULL, &ty, (BYTE *)app_buf, &app_cb) == ERROR_SUCCESS);
        CHECK(wcscmp(app_buf, L"zero_persist171_app.exe") == 0);
        RegCloseKey(hk);

        // Truncated shared packet via ITestRunnableTask::TestTask + CAS single run across TestTask/Run.
        uint8_t tiny[8] = {0};
        HANDLE h_tiny = p_alloc_shared(tiny, sizeof(tiny), pid);
        CHECK(h_tiny != NULL);
        void *t2 = NULL;
        CHECK(p_task_create(h_tiny, pid, &t2) == S_OK && t2 != NULL);
        void *test_if = NULL;
        CHECK(com_qi(t2, &k_iid_test_task, &test_if) == S_OK && test_if != NULL);
        CHECK(((run_fn)(*(void ***)test_if)[3])(test_if) == S_OK);
        CHECK(((is_run_fn)(*(void ***)t2)[7])(t2) == 4u);
        CHECK(((run_fn)(*(void ***)t2)[3])(t2) == E_FAIL);
        CHECK(((run_fn)(*(void ***)test_if)[3])(test_if) == E_FAIL);
        CHECK(p_lock_shared(h_tiny, pid) == NULL);
        com_release(test_if);
        com_release(t2);

        // Guest-local sender/handle identity + packet bounds + forged registry path regressions.
        uint8_t raw_pkt[512];
        WCHAR bad_doc[MAX_PATH];
        swprintf(bad_doc, MAX_PATH, L"%ls\\bad_doc.p171bad", recent_dir);
        size_t pkt_len = build_raw_packet(
            raw_pkt, sizeof(raw_pkt), bad_doc, L"C:\\Apps\\bad_app.exe", NULL, 0, pid, 0, 1);
        CHECK(pkt_len >= 0x3cu);

        // Foreign dwProcId rejected cleanly; handle remains valid for caller to free.
        HANDLE h_for = p_alloc_shared(raw_pkt, (DWORD)pkt_len, pid);
        CHECK(h_for != NULL);
        void *t_bad = (void *)(uintptr_t)0x9999;
        CHECK(p_task_create(h_for, pid + 1u, &t_bad) == E_INVALIDARG && t_bad == NULL);
        CHECK(p_free_shared(h_for, pid));

        // Non-mapping Event handle rejected cleanly and not closed.
        HANDLE h_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(h_ev != NULL);
        CHECK(p_task_create(h_ev, pid, &t_bad) == E_INVALIDARG && t_bad == NULL);
        CHECK(SetEvent(h_ev) && CloseHandle(h_ev));

        // Inflated hidden DWORD (> mapping_size - 4) rejected.
        HANDLE h_inf = p_alloc_shared(raw_pkt, (DWORD)pkt_len, pid);
        CHECK(h_inf != NULL);
        uint8_t *p_inf = (uint8_t *)p_lock_shared(h_inf, pid);
        CHECK(p_inf != NULL);
        DWORD fake_sz = 0x4000u;
        memcpy(p_inf - 4, &fake_sz, 4);
        CHECK(p_unlock_shared(p_inf));
        CHECK(p_task_create(h_inf, pid, &t_bad) == S_OK && t_bad != NULL);
        CHECK(((run_fn)(*(void ***)t_bad)[3])(t_bad) == S_OK);
        com_release(t_bad);
        CHECK(!openwith_key_exists(L".p171bad"));

        // Oversized file mapping with small hidden DWORD: string crossing SHGetSizeShared rejected.
        HANDLE h_over = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096, NULL);
        CHECK(h_over != NULL);
        uint8_t *over_view = (uint8_t *)MapViewOfFile(h_over, FILE_MAP_WRITE, 0, 0, 0);
        CHECK(over_view != NULL);
        DWORD short_sz = 0x3cu + 8u;
        memcpy(over_view, &short_sz, 4);
        memcpy(over_view + 4, raw_pkt, pkt_len);
        CHECK(UnmapViewOfFile(over_view));
        CHECK(p_task_create(h_over, pid, &t_bad) == S_OK && t_bad != NULL);
        CHECK(((run_fn)(*(void ***)t_bad)[3])(t_bad) == S_OK);
        com_release(t_bad);
        CHECK(!openwith_key_exists(L".p171bad"));

        // Forged sender_pid (+0x20), PIDL crossing payload, and traversal registry path rejected.
        uint8_t bad_pidl[4] = {0x40, 0x00, 0xAA, 0xBB};
        size_t len_pidl = build_raw_packet(
            raw_pkt, sizeof(raw_pkt), bad_doc, L"C:\\Apps\\bad_app.exe", bad_pidl, sizeof(bad_pidl), pid, 0, 1);
        HANDLE h_pidl = p_alloc_shared(raw_pkt, (DWORD)len_pidl, pid);
        CHECK(h_pidl && p_task_create(h_pidl, pid, &t_bad) == S_OK);
        CHECK(((run_fn)(*(void ***)t_bad)[3])(t_bad) == S_OK);
        com_release(t_bad);

        size_t len_spid = build_raw_packet(
            raw_pkt, sizeof(raw_pkt), bad_doc, L"C:\\Apps\\bad_app.exe", NULL, 0, pid + 7u, 0, 1);
        HANDLE h_spid = p_alloc_shared(raw_pkt, (DWORD)len_spid, pid);
        CHECK(h_spid && p_task_create(h_spid, pid, &t_bad) == S_OK);
        CHECK(((run_fn)(*(void ***)t_bad)[3])(t_bad) == S_OK);
        com_release(t_bad);

        size_t len_trav = build_raw_packet(
            raw_pkt, sizeof(raw_pkt), L"C:\\Temp\\..\\evil.p171bad", L"C:\\Apps\\bad_app.exe", NULL, 0, pid, 0, 1);
        HANDLE h_trav = p_alloc_shared(raw_pkt, (DWORD)len_trav, pid);
        CHECK(h_trav && p_task_create(h_trav, pid, &t_bad) == S_OK);
        CHECK(((run_fn)(*(void ***)t_bad)[3])(t_bad) == S_OK);
        com_release(t_bad);
        CHECK(!openwith_key_exists(L".p171bad"));

        // Cleanup only the newly created files/directory and window.
        p_sh_add_recent(0, NULL);
        CHECK(DeleteFileW(lnk_path));
        CHECK(DeleteFileW(doc_path));
        CHECK(DeleteFileW(unowned_path));
        CHECK(RemoveDirectoryW(recent_dir));
        CHECK(RemoveDirectoryW(parent_dir));
        DestroyWindow(hwnd);
    }

    // 2. STORAGE_MakeDestinationItem (#553).
    {
        LPWSTR out_id = (LPWSTR)(uintptr_t)0x1234;
        CHECK(p_make_dest(NULL, NULL, L"Microsoft.Windows.Explorer_RecentFiles", 0, NULL, 0, &out_id) == S_OK);
        CHECK(out_id == NULL);

        guest_handler h = { g_handler_vtbl, 1, L"Contoso.GuestApp" };
        guest_enum en = { g_enum_vtbl, 1, 0, &h };
        guest_pstore ps = { g_ps_vtbl, 1, L"GuestProp2001", NULL };
        guest_item item = { g_item_vtbl, 1, SFGAO_CANLINK_VAL, 1, 0, 0, {0}, &en, &ps, NULL, NULL };

        CHECK(p_make_dest(&item, NULL, NULL, 0, NULL, 0, NULL) == E_INVALIDARG);

        uint8_t unaligned_id[16];
        memset(unaligned_id, 0x55, sizeof(unaligned_id));
        CHECK(p_make_dest(&item, NULL, L"Contoso.GuestApp", 99, NULL, 0, (LPWSTR *)(unaligned_id + 1)) == S_OK);
        LPWSTR got_id = NULL;
        memcpy(&got_id, unaligned_id + 1, sizeof(got_id));
        CHECK(got_id && wcscmp(got_id, L"Contoso.GuestApp") == 0);
        CHECK(item.update_calls == 1 && wcscmp(item.seen_progid, L"Contoso.GuestApp") == 0);
        g_cotask_free(got_id);

        item.set_success = 0;
        CHECK(p_make_dest(&item, NULL, L"Contoso.GuestApp", 0, NULL, 0, NULL) == HR_DESTS_NO_HANDLER);

        item.set_success = 1;
        item.attrs = 0;
        CHECK(p_make_dest(&item, NULL, L"Contoso.GuestApp", 0, NULL, 0, NULL) == HR_DESTS_NORECDOCS);

        // Resolver + folder destination path.
        guest_resolver res = { g_res_vtbl, 1, L"Contoso.FromResolver" };
        item.attrs = SFGAO_CANLINK_VAL;
        LPWSTR res_id = NULL;
        CHECK(p_make_dest(&item, &res, NULL, 777, NULL, 0x8, &res_id) == S_OK);
        CHECK(res_id && wcscmp(res_id, L"Contoso.FromResolver") == 0);
        g_cotask_free(res_id);

        guest_item folder = { g_item_vtbl, 1, SFGAO_FOLDER_VAL | SFGAO_FILESYS_VAL, 1, 0, 0, {0}, NULL, NULL, NULL, NULL };
        LPWSTR folder_id = NULL;
        CHECK(p_make_dest(&folder, &res, NULL, 777, L"C:\\Windows\\explorer.exe", 0, &folder_id) == S_OK);
        CHECK(folder_id && wcscmp(folder_id, L"Microsoft.Windows.Explorer") == 0);
        g_cotask_free(folder_id);

        // Destination output rechecked after callback protects ppszAppIDOut to PAGE_NOACCESS.
        void *dest_out_page = VirtualAlloc(NULL, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(dest_out_page != NULL);
        item.protect_on_update = dest_out_page;
        CHECK(p_make_dest(&item, NULL, L"Contoso.GuestApp", 0, NULL, 0, (LPWSTR *)dest_out_page) == E_POINTER);
        item.protect_on_update = NULL;
        CHECK(VirtualFree(dest_out_page, 0, MEM_RELEASE));

        // 3. #2001 TestHook_CShellItem_GetProperty (unaligned key + variant).
        uint8_t key_raw[32];
        uint8_t pv_raw[32];
        memset(key_raw, 0, sizeof(key_raw));
        memset(pv_raw, 0xCC, sizeof(pv_raw));
        memcpy(key_raw + 1, &k_pkey_title, sizeof(k_pkey_title));
        CHECK(p_hook_2001(&item, (const TEST_PROPERTYKEY *)(key_raw + 1), (TEST_VARIANT *)(pv_raw + 1)) == S_OK);
        TEST_VARIANT got_pv;
        memcpy(&got_pv, pv_raw + 1, sizeof(got_pv));
        CHECK(item.ps_keys_calls == 1 && got_pv.vt == VT_LPWSTR_VAL && got_pv.pwszVal);
        CHECK(wcscmp(got_pv.pwszVal, L"GuestProp2001") == 0);
        p_pv_clear(&got_pv);
        CHECK(p_hook_2001(NULL, &k_pkey_title, &got_pv) == E_INVALIDARG);
        CHECK(p_hook_2001(&item, NULL, &got_pv) == E_POINTER);

        // #2001 reads pkey BEFORE retain_checked invokes guest AddRef.
        void *key_page = VirtualAlloc(NULL, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(key_page != NULL);
        memcpy(key_page, &k_pkey_title, sizeof(k_pkey_title));
        item.protect_on_addref = key_page;
        memset(&got_pv, 0, sizeof(got_pv));
        CHECK(p_hook_2001(&item, (const TEST_PROPERTYKEY *)key_page, &got_pv) == S_OK);
        item.protect_on_addref = NULL;
        CHECK(got_pv.vt == VT_LPWSTR_VAL && got_pv.pwszVal && wcscmp(got_pv.pwszVal, L"GuestProp2001") == 0);
        p_pv_clear(&got_pv);
        CHECK(VirtualFree(key_page, 0, MEM_RELEASE));

        // #2001 rechecks ppropvar after GetValue callback protects it to PAGE_NOACCESS.
        void *pv_page = VirtualAlloc(NULL, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pv_page != NULL);
        ps.protect_on_get = pv_page;
        CHECK(p_hook_2001(&item, &k_pkey_title, (TEST_VARIANT *)pv_page) == E_POINTER);
        ps.protect_on_get = NULL;
        CHECK(VirtualFree(pv_page, 0, MEM_RELEASE));
    }

    // 4. #2005 TestHook_QueryFeatureState.
    {
        uint8_t st_raw[8];
        memset(st_raw, 0, sizeof(st_raw));
        CHECK(p_hook_2005(0x006698A6u, (DWORD *)(st_raw + 1)) == TRUE);
        DWORD st = 0;
        memcpy(&st, st_raw + 1, sizeof(st));
        CHECK(st == 2u);
        CHECK(p_hook_2005(0x00639BC8u, (DWORD *)(st_raw + 1)) == TRUE);
        memcpy(&st, st_raw + 1, sizeof(st));
        CHECK(st == 2u);
        CHECK(p_hook_2005(0x11223344u, (DWORD *)(st_raw + 1)) == FALSE);
        memcpy(&st, st_raw + 1, sizeof(st));
        CHECK(st == 1u);
        CHECK(p_hook_2005(0x006698A6u, NULL) == FALSE);
    }

    // 5. #2008 TestHook_IsDeferredPrecreateAllowed (isolated HKCU + HKLM).
    {
        HKEY hk = NULL;
        CHECK(RegCreateKeyExW(
            HKEY_CURRENT_USER,
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\KnownFolderSettings",
            0, NULL, 0, KEY_READ | KEY_WRITE, NULL, &hk, NULL) == ERROR_SUCCESS);
        RegDeleteValueW(hk, L"AllowDeferredPrecreate");
        CHECK(p_hook_2008() == 0);
        DWORD one = 1;
        CHECK(RegSetValueExW(hk, L"AllowDeferredPrecreate", 0, REG_DWORD, (const BYTE *)&one, 4) == ERROR_SUCCESS);
        CHECK(p_hook_2008() == 1);
        DWORD zero = 0;
        CHECK(RegSetValueExW(hk, L"AllowDeferredPrecreate", 0, REG_DWORD, (const BYTE *)&zero, 4) == ERROR_SUCCESS);
        CHECK(p_hook_2008() == 0);
        RegDeleteValueW(hk, L"AllowDeferredPrecreate");
        RegCloseKey(hk);
    }

    CHECK(p_reg_override(HKEY_LOCAL_MACHINE, NULL) == ERROR_SUCCESS);
    CHECK(p_reg_override(HKEY_CURRENT_USER, NULL) == ERROR_SUCCESS);
    RegDeleteTreeW(HKEY_USERS, hklm_iso);
    RegDeleteTreeW(HKEY_USERS, hkcu_iso);

    puts("PASS zero_persist171");
    return 0;
}
