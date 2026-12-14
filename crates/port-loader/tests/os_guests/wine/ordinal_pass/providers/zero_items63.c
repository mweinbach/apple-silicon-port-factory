// Dynamic Win64 guest checks for windows.storage.dll unprivileged local
// StorageItem conversion and validation exports:
// - CreateStorageItemFromShellItem (+ Wine ord #942)
// - STORAGE_CreateStorageItemFromShellItem_FullTrustCaller
// - CreateStorageItemFromShellItem_FullTrustCaller_ForPackage (+ Wine ord #925)
// - STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage
// - STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandle
// - STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage
// - CreateStorageItemFromPath_FullTrustCaller_ForPackage (+ Wine ord #6)
// - STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage
// - STORAGE_CStorageItem_GetValidatedStorageItem
// - CStorageItem_GetValidatedStorageItemObject
// - STORAGE_CStorageItem_GetValidatedStorageItemObject
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <shellapi.h>
#include <shlobj.h>
#include <stddef.h>

typedef void *HSTRING_VAL;

typedef struct {
    DWORD creationFlags;
    DWORD reserved;
    LPCWSTR packageFamilyName;
    HANDLE processHandle;
    LPCWSTR secondaryStreamName;
} storage_item_create_options;

typedef struct {
    GUID fmtid;
    DWORD pid;
} raw_pkey;

typedef struct {
    WORD vt;
    WORD r1;
    WORD r2;
    WORD r3;
    union {
        ULONG ulVal;
        void *ptrVal;
    } u;
} raw_pv;

typedef HRESULT (WINAPI *pfn_create_from_shell_item)(
    IShellItem *, const storage_item_create_options *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_create_from_shell_ft)(IShellItem *, DWORD, REFIID, void **);
typedef HRESULT (WINAPI *pfn_create_from_shell_pkg)(IShellItem *, DWORD, LPCWSTR, REFIID, void **);
typedef HRESULT (WINAPI *pfn_create_from_shell_proc)(
    IShellItem *, DWORD, LPCWSTR, HANDLE, REFIID, void **);
typedef HRESULT (WINAPI *pfn_create_from_path_pkg)(LPCWSTR, DWORD, LPCWSTR, REFIID, void **);
typedef HRESULT (WINAPI *pfn_get_validated_item)(IUnknown *, LPCWSTR, void **);
typedef HRESULT (WINAPI *pfn_get_validated_obj)(IUnknown *, LPCWSTR, REFIID, void **);
typedef HRESULT (WINAPI *pfn_get_shell_item)(IUnknown *, REFIID, void **);

typedef HRESULT (WINAPI *pfn_sh_create_from_parsing)(LPCWSTR, IBindCtx *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_sh_create_from_idlist)(PCIDLIST_ABSOLUTE, REFIID, void **);
typedef HRESULT (WINAPI *pfn_sh_get_idlist_from_obj)(IUnknown *, PIDLIST_ABSOLUTE *);
typedef PIDLIST_ABSOLUTE (WINAPI *pfn_sh_simple_idlist)(LPCWSTR);
typedef void (WINAPI *pfn_il_free)(PIDLIST_RELATIVE);
typedef void *(WINAPI *pfn_co_task_mem_alloc)(SIZE_T);
typedef void (WINAPI *pfn_co_task_mem_free)(void *);
typedef LPCWSTR (WINAPI *pfn_win_get_raw_buf)(HSTRING_VAL, UINT32 *);
typedef HRESULT (WINAPI *pfn_win_delete_string)(HSTRING_VAL);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_istorage_item = {
    0x4207A996u, 0xCA2Fu, 0x42F7u, {0xBD, 0xE8, 0x8B, 0x10, 0x45, 0x7A, 0x7F, 0x30}};
static const GUID k_iid_istorage_folder = {
    0x72D1CB78u, 0xB3EFu, 0x4F75u, {0xA8, 0x0B, 0x6F, 0xD9, 0xDA, 0xE2, 0x94, 0x4B}};
static const GUID k_iid_istorage_file = {
    0xFA3F6186u, 0x4214u, 0x428Cu, {0xA6, 0x4C, 0x14, 0xC9, 0xAC, 0x73, 0x15, 0xEA}};
static const GUID k_iid_internal_cross_process = {
    0xD75C13BBu, 0x3883u, 0x4BD2u, {0x9B, 0x7A, 0x33, 0x4F, 0xF6, 0xD8, 0x30, 0x66}};
static const GUID k_iid_ishell_item = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ishell_item2 = {
    0x7E9FB0D3u, 0x919Fu, 0x4307u, {0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93}};
static const GUID k_iid_ipersist_idlist = {
    0x1079ACFCu, 0x29BDu, 0x11D3u, {0x8E, 0x0D, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_iid_iproperty_store = {
    0x886D8EEBu, 0x8CF2u, 0x4446u, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}};
static const GUID k_iid_irpc_options = {
    0x00000144u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};

static const raw_pkey k_pkey_creation_flags = {
    {0x4D61FD0Au, 0x0DC9u, 0x4462u, {0x9C, 0x3A, 0xBD, 0x21, 0x57, 0xE4, 0xAF, 0xAB}}, 100u};
static const raw_pkey k_pkey_package_family = {
    {0x9F4C2855u, 0x9F79u, 0x4B39u, {0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3}}, 17u};

static BOOL guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static LPWSTR dup_cotask_wide(pfn_co_task_mem_alloc co_alloc, LPCWSTR s) {
    SIZE_T n = (wcslen(s) + 1u) * sizeof(WCHAR);
    LPWSTR p = (LPWSTR)co_alloc(n);
    if (p) {
        memcpy(p, s, n);
    }
    return p;
}

// Minimal WinRT IStorageItem / IStorageFile vtables for direct guest checks.
typedef struct storage_item_iface storage_item_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(storage_item_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(storage_item_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(storage_item_iface *);
    HRESULT (STDMETHODCALLTYPE *GetIids)(storage_item_iface *, ULONG *, GUID **);
    HRESULT (STDMETHODCALLTYPE *GetRuntimeClassName)(storage_item_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *GetTrustLevel)(storage_item_iface *, INT32 *);
    HRESULT (STDMETHODCALLTYPE *RenameDefault)(storage_item_iface *, HSTRING_VAL, void **);
    HRESULT (STDMETHODCALLTYPE *Rename)(storage_item_iface *, HSTRING_VAL, INT32, void **);
    HRESULT (STDMETHODCALLTYPE *DeleteDefault)(storage_item_iface *, void **);
    HRESULT (STDMETHODCALLTYPE *Delete)(storage_item_iface *, INT32, void **);
    HRESULT (STDMETHODCALLTYPE *GetBasicPropertiesAsync)(storage_item_iface *, void **);
    HRESULT (STDMETHODCALLTYPE *get_Name)(storage_item_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *get_Path)(storage_item_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *get_Attributes)(storage_item_iface *, UINT32 *);
    HRESULT (STDMETHODCALLTYPE *get_DateCreated)(storage_item_iface *, INT64 *);
    HRESULT (STDMETHODCALLTYPE *IsOfType)(storage_item_iface *, INT32, BYTE *);
} storage_item_vtbl;
struct storage_item_iface {
    const storage_item_vtbl *lpVtbl;
};

typedef struct storage_file_iface storage_file_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(storage_file_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(storage_file_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(storage_file_iface *);
    HRESULT (STDMETHODCALLTYPE *GetIids)(storage_file_iface *, ULONG *, GUID **);
    HRESULT (STDMETHODCALLTYPE *GetRuntimeClassName)(storage_file_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *GetTrustLevel)(storage_file_iface *, INT32 *);
    HRESULT (STDMETHODCALLTYPE *get_FileType)(storage_file_iface *, HSTRING_VAL *);
    HRESULT (STDMETHODCALLTYPE *get_ContentType)(storage_file_iface *, HSTRING_VAL *);
} storage_file_vtbl;
struct storage_file_iface {
    const storage_file_vtbl *lpVtbl;
};

// 1. Guest custom IShellItem to verify callback invocation and SFGAO_STREAM vs bit 0x2.
typedef struct guest_shell_item guest_shell_item;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_shell_item *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_shell_item *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_shell_item *);
    HRESULT (STDMETHODCALLTYPE *BindToHandler)(guest_shell_item *, IBindCtx *, REFGUID, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *GetParent)(guest_shell_item *, IShellItem **);
    HRESULT (STDMETHODCALLTYPE *GetDisplayName)(guest_shell_item *, SIGDN, LPWSTR *);
    HRESULT (STDMETHODCALLTYPE *GetAttributes)(guest_shell_item *, SFGAOF, SFGAOF *);
    HRESULT (STDMETHODCALLTYPE *Compare)(guest_shell_item *, IShellItem *, SICHINTF, int *);
} guest_shell_item_vtbl;

struct guest_shell_item {
    const guest_shell_item_vtbl *lpVtbl;
    LONG refs;
    LPCWSTR path;
    DWORD sfgao;
    int display_calls;
    int attr_calls;
    pfn_co_task_mem_alloc co_alloc;
};

static HRESULT STDMETHODCALLTYPE gsh_qi(guest_shell_item *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_ishell_item)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gsh_addref(guest_shell_item *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gsh_release(guest_shell_item *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE gsh_bind(
    guest_shell_item *self, IBindCtx *b, REFGUID g, REFIID r, void **o) {
    (void)self; (void)b; (void)g; (void)r; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsh_parent(guest_shell_item *self, IShellItem **o) {
    (void)self; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsh_display(guest_shell_item *self, SIGDN sigdn, LPWSTR *out) {
    if (!out) return E_POINTER;
    *out = NULL;
    self->display_calls++;
    if (sigdn != SIGDN_FILESYSPATH) return E_INVALIDARG;
    if (!self->path) return E_INVALIDARG;
    *out = dup_cotask_wide(self->co_alloc, self->path);
    return *out ? S_OK : E_OUTOFMEMORY;
}
static HRESULT STDMETHODCALLTYPE gsh_attrs(guest_shell_item *self, SFGAOF mask, SFGAOF *out) {
    if (!out) return E_POINTER;
    self->attr_calls++;
    *out = self->sfgao & mask;
    return (*out == mask) ? S_OK : S_FALSE;
}
static HRESULT STDMETHODCALLTYPE gsh_compare(
    guest_shell_item *self, IShellItem *other, SICHINTF h, int *o) {
    (void)self; (void)other; (void)h; if (o) *o = 0; return E_NOTIMPL;
}
static const guest_shell_item_vtbl k_gsh_vtbl = {
    gsh_qi, gsh_addref, gsh_release, gsh_bind, gsh_parent, gsh_display, gsh_attrs, gsh_compare};

// 2. Guest IPropertyStore + IShellItem2 + IPersistIDList for UseImplicitFlagsAndPackage.
typedef struct guest_prop_store guest_prop_store;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_prop_store *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_prop_store *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_prop_store *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(guest_prop_store *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetAt)(guest_prop_store *, DWORD, raw_pkey *);
    HRESULT (STDMETHODCALLTYPE *GetValue)(guest_prop_store *, const raw_pkey *, raw_pv *);
    HRESULT (STDMETHODCALLTYPE *SetValue)(guest_prop_store *, const raw_pkey *, const raw_pv *);
    HRESULT (STDMETHODCALLTYPE *Commit)(guest_prop_store *);
} guest_prop_store_vtbl;

struct guest_prop_store {
    const guest_prop_store_vtbl *lpVtbl;
    LONG refs;
    int flags_mode; // 0 = missing, 1 = VT_UI4, 2 = wrong VT_LPWSTR
    DWORD flags_val;
    LPCWSTR pkg_val;
    int calls;
    pfn_co_task_mem_alloc co_alloc;
};

static HRESULT STDMETHODCALLTYPE gps_qi(guest_prop_store *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iproperty_store)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gps_addref(guest_prop_store *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gps_release(guest_prop_store *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE gps_count(guest_prop_store *self, DWORD *out) {
    (void)self; if (out) *out = 0; return S_OK;
}
static HRESULT STDMETHODCALLTYPE gps_at(guest_prop_store *self, DWORD idx, raw_pkey *out) {
    (void)self; (void)idx; (void)out; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gps_get_value(
    guest_prop_store *self, const raw_pkey *key, raw_pv *pv) {
    if (!key || !pv) return E_POINTER;
    memset(pv, 0, sizeof(*pv));
    self->calls++;
    if (guid_eq(&key->fmtid, &k_pkey_creation_flags.fmtid) &&
        key->pid == k_pkey_creation_flags.pid) {
        if (self->flags_mode == 1) {
            pv->vt = 19u; // VT_UI4
            pv->u.ulVal = self->flags_val;
        } else if (self->flags_mode == 2) {
            pv->vt = 31u; // VT_LPWSTR
            pv->u.ptrVal = dup_cotask_wide(self->co_alloc, L"bad-type");
        }
        return S_OK;
    }
    if (guid_eq(&key->fmtid, &k_pkey_package_family.fmtid) &&
        key->pid == k_pkey_package_family.pid) {
        if (self->pkg_val) {
            pv->vt = 31u; // VT_LPWSTR
            pv->u.ptrVal = dup_cotask_wide(self->co_alloc, self->pkg_val);
        }
        return S_OK;
    }
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE gps_set_value(
    guest_prop_store *self, const raw_pkey *k, const raw_pv *pv) {
    (void)self; (void)k; (void)pv; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gps_commit(guest_prop_store *self) {
    (void)self; return E_NOTIMPL;
}
static const guest_prop_store_vtbl k_gps_vtbl = {
    gps_qi, gps_addref, gps_release, gps_count, gps_at, gps_get_value, gps_set_value, gps_commit};

typedef struct guest_implicit_item guest_implicit_item;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *BindToHandler)(void *, IBindCtx *, REFGUID, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *GetParent)(void *, IShellItem **);
    HRESULT (STDMETHODCALLTYPE *GetDisplayName)(void *, SIGDN, LPWSTR *);
    HRESULT (STDMETHODCALLTYPE *GetAttributes)(void *, SFGAOF, SFGAOF *);
    HRESULT (STDMETHODCALLTYPE *Compare)(void *, IShellItem *, SICHINTF, int *);
    HRESULT (STDMETHODCALLTYPE *GetPropertyStore)(void *, DWORD, REFIID, void **);
} guest_item2_vtbl;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetClassID)(void *, CLSID *);
    HRESULT (STDMETHODCALLTYPE *SetIDList)(void *, PCIDLIST_ABSOLUTE);
    HRESULT (STDMETHODCALLTYPE *GetIDList)(void *, PIDLIST_ABSOLUTE *);
} guest_persist_vtbl;

struct guest_implicit_item {
    const guest_item2_vtbl *vtbl_item2;
    const guest_persist_vtbl *vtbl_persist;
    LONG refs;
    LPCWSTR path;
    BOOL simple_pidl;
    guest_prop_store *store;
    int gps_calls;
    int pidl_calls;
    pfn_sh_simple_idlist simple_idlist;
    pfn_sh_create_from_parsing create_from_parsing;
    pfn_sh_get_idlist_from_obj get_idlist_from_obj;
    pfn_co_task_mem_alloc co_alloc;
};

static guest_implicit_item *gii_from_persist(void *p) {
    return (guest_implicit_item *)((BYTE *)p - offsetof(guest_implicit_item, vtbl_persist));
}
static HRESULT STDMETHODCALLTYPE gii_qi(void *p, REFIID riid, void **ppv) {
    guest_implicit_item *self = (guest_implicit_item *)p;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_ishell_item) ||
        guid_eq(riid, &k_iid_ishell_item2)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    if (guid_eq(riid, &k_iid_ipersist_idlist)) {
        InterlockedIncrement(&self->refs);
        *ppv = &self->vtbl_persist;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gii_addref(void *p) {
    return (ULONG)InterlockedIncrement(&((guest_implicit_item *)p)->refs);
}
static ULONG STDMETHODCALLTYPE gii_release(void *p) {
    return (ULONG)InterlockedDecrement(&((guest_implicit_item *)p)->refs);
}
static HRESULT STDMETHODCALLTYPE gii_bind(void *p, IBindCtx *b, REFGUID g, REFIID r, void **o) {
    (void)p; (void)b; (void)g; (void)r; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gii_parent(void *p, IShellItem **o) {
    (void)p; if (o) *o = NULL; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gii_display(void *p, SIGDN sigdn, LPWSTR *out) {
    guest_implicit_item *self = (guest_implicit_item *)p;
    if (!out) return E_POINTER;
    *out = NULL;
    if (sigdn != SIGDN_FILESYSPATH) return E_INVALIDARG;
    *out = dup_cotask_wide(self->co_alloc, self->path);
    return *out ? S_OK : E_OUTOFMEMORY;
}
static HRESULT STDMETHODCALLTYPE gii_attrs(void *p, SFGAOF mask, SFGAOF *out) {
    (void)p; (void)mask; if (out) *out = 0; return S_FALSE;
}
static HRESULT STDMETHODCALLTYPE gii_compare(void *p, IShellItem *o, SICHINTF h, int *r) {
    (void)p; (void)o; (void)h; if (r) *r = 0; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gii_get_prop_store(void *p, DWORD flags, REFIID riid, void **ppv) {
    guest_implicit_item *self = (guest_implicit_item *)p;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    self->gps_calls++;
    if (flags != 4u) return E_INVALIDARG; // GPS_HANDLERPROPERTIESONLY
    return self->store->lpVtbl->QueryInterface(self->store, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE giip_qi(void *p, REFIID r, void **o) {
    return gii_qi(gii_from_persist(p), r, o);
}
static ULONG STDMETHODCALLTYPE giip_addref(void *p) { return gii_addref(gii_from_persist(p)); }
static ULONG STDMETHODCALLTYPE giip_release(void *p) { return gii_release(gii_from_persist(p)); }
static HRESULT STDMETHODCALLTYPE giip_clsid(void *p, CLSID *c) {
    (void)p; (void)c; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE giip_set(void *p, PCIDLIST_ABSOLUTE pidl) {
    (void)p; (void)pidl; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE giip_get(void *p, PIDLIST_ABSOLUTE *ppidl) {
    guest_implicit_item *self = gii_from_persist(p);
    if (!ppidl) return E_POINTER;
    *ppidl = NULL;
    self->pidl_calls++;
    if (self->simple_pidl) {
        *ppidl = self->simple_idlist(self->path);
        return *ppidl ? S_OK : E_FAIL;
    }
    IShellItem *tmp = NULL;
    HRESULT hr = self->create_from_parsing(self->path, NULL, &k_iid_ishell_item, (void **)&tmp);
    if (hr < 0) return hr;
    hr = self->get_idlist_from_obj((IUnknown *)tmp, ppidl);
    tmp->lpVtbl->Release(tmp);
    return hr;
}
static const guest_item2_vtbl k_gii_item2_vtbl = {
    gii_qi, gii_addref, gii_release, gii_bind, gii_parent, gii_display, gii_attrs, gii_compare,
    gii_get_prop_store};
static const guest_persist_vtbl k_gii_persist_vtbl = {
    giip_qi, giip_addref, giip_release, giip_clsid, giip_set, giip_get};

// 3. Guest IRpcOptions COM object to verify locality check and cross-process proxy refusal.
typedef struct guest_rpc_proxy guest_rpc_proxy;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *Set)(void *, IUnknown *, DWORD, ULONG_PTR);
    HRESULT (STDMETHODCALLTYPE *Query)(void *, IUnknown *, DWORD, ULONG_PTR *);
} guest_rpc_vtbl;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG (STDMETHODCALLTYPE *Release)(void *);
} guest_unk_vtbl;

struct guest_rpc_proxy {
    const guest_rpc_vtbl *vtbl_rpc;
    const guest_unk_vtbl *vtbl_item;
    LONG refs;
    ULONG_PTR locality;
    BOOL expose_cross_process;
    int query_calls;
};

static guest_rpc_proxy *grp_from_item(void *p) {
    return (guest_rpc_proxy *)((BYTE *)p - offsetof(guest_rpc_proxy, vtbl_item));
}
static HRESULT STDMETHODCALLTYPE grp_qi(void *p, REFIID riid, void **ppv) {
    guest_rpc_proxy *self = (guest_rpc_proxy *)p;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_irpc_options)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    if (guid_eq(riid, &k_iid_istorage_item) ||
        (self->expose_cross_process && guid_eq(riid, &k_iid_internal_cross_process))) {
        InterlockedIncrement(&self->refs);
        *ppv = &self->vtbl_item;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE grp_addref(void *p) {
    return (ULONG)InterlockedIncrement(&((guest_rpc_proxy *)p)->refs);
}
static ULONG STDMETHODCALLTYPE grp_release(void *p) {
    return (ULONG)InterlockedDecrement(&((guest_rpc_proxy *)p)->refs);
}
static HRESULT STDMETHODCALLTYPE grp_set(void *p, IUnknown *prx, DWORD prop, ULONG_PTR val) {
    (void)p; (void)prx; (void)prop; (void)val; return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE grp_query(void *p, IUnknown *prx, DWORD prop, ULONG_PTR *out) {
    guest_rpc_proxy *self = (guest_rpc_proxy *)p;
    (void)prx;
    if (!out) return E_POINTER;
    self->query_calls++;
    if (prop != 2u) return E_INVALIDARG; // COMBND_SERVER_LOCALITY
    *out = self->locality;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE grpi_qi(void *p, REFIID r, void **o) {
    return grp_qi(grp_from_item(p), r, o);
}
static ULONG STDMETHODCALLTYPE grpi_addref(void *p) { return grp_addref(grp_from_item(p)); }
static ULONG STDMETHODCALLTYPE grpi_release(void *p) { return grp_release(grp_from_item(p)); }
static const guest_rpc_vtbl k_grp_rpc_vtbl = {
    grp_qi, grp_addref, grp_release, grp_set, grp_query};
static const guest_unk_vtbl k_grp_item_vtbl = {grpi_qi, grpi_addref, grpi_release};

// Unrelated IUnknown for negative validation checks.
typedef struct {
    const guest_unk_vtbl *lpVtbl;
    LONG refs;
} guest_unrelated;
static HRESULT STDMETHODCALLTYPE gu_qi(void *p, REFIID riid, void **ppv) {
    guest_unrelated *self = (guest_unrelated *)p;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gu_addref(void *p) {
    return (ULONG)InterlockedIncrement(&((guest_unrelated *)p)->refs);
}
static ULONG STDMETHODCALLTYPE gu_release(void *p) {
    return (ULONG)InterlockedDecrement(&((guest_unrelated *)p)->refs);
}
static const guest_unk_vtbl k_gu_vtbl = {gu_qi, gu_addref, gu_release};

static BOOL shell_item_path_equals(
    IShellItem *item, LPCWSTR expected, pfn_co_task_mem_free co_free) {
    LPWSTR got = NULL;
    if (item->lpVtbl->GetDisplayName(item, SIGDN_FILESYSPATH, &got) != S_OK || !got) {
        return FALSE;
    }
    BOOL ok = (_wcsicmp(got, expected) == 0);
    co_free(got);
    return ok;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE sh32 = LoadLibraryW(L"shell32.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(ws && sh32 && combase && ole32);
    CHECK(is_port_builtin(ws));

    // Resolve all 11 target exports + named ordinals (#6, #925, #942).
    pfn_create_from_shell_item p_from_shell =
        (pfn_create_from_shell_item)(void *)GetProcAddress(ws, "CreateStorageItemFromShellItem");
    pfn_create_from_shell_item p_from_shell_ord942 =
        (pfn_create_from_shell_item)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(942));
    pfn_create_from_shell_ft p_from_shell_ft =
        (pfn_create_from_shell_ft)(void *)GetProcAddress(
            ws, "STORAGE_CreateStorageItemFromShellItem_FullTrustCaller");
    pfn_create_from_shell_pkg p_from_shell_pkg =
        (pfn_create_from_shell_pkg)(void *)GetProcAddress(
            ws, "CreateStorageItemFromShellItem_FullTrustCaller_ForPackage");
    pfn_create_from_shell_pkg p_from_shell_pkg_ord925 =
        (pfn_create_from_shell_pkg)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(925));
    pfn_create_from_shell_pkg p_storage_from_shell_pkg =
        (pfn_create_from_shell_pkg)(void *)GetProcAddress(
            ws, "STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage");
    pfn_create_from_shell_proc p_from_shell_proc =
        (pfn_create_from_shell_proc)(void *)GetProcAddress(
            ws, "STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandle");
    pfn_create_from_shell_ft p_from_shell_implicit =
        (pfn_create_from_shell_ft)(void *)GetProcAddress(
            ws, "STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage");
    pfn_create_from_path_pkg p_from_path_pkg =
        (pfn_create_from_path_pkg)(void *)GetProcAddress(
            ws, "CreateStorageItemFromPath_FullTrustCaller_ForPackage");
    pfn_create_from_path_pkg p_from_path_pkg_ord6 =
        (pfn_create_from_path_pkg)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(6));
    pfn_create_from_path_pkg p_storage_from_path_pkg =
        (pfn_create_from_path_pkg)(void *)GetProcAddress(
            ws, "STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage");
    pfn_get_validated_item p_get_validated =
        (pfn_get_validated_item)(void *)GetProcAddress(
            ws, "STORAGE_CStorageItem_GetValidatedStorageItem");
    pfn_get_validated_obj p_get_validated_obj =
        (pfn_get_validated_obj)(void *)GetProcAddress(
            ws, "CStorageItem_GetValidatedStorageItemObject");
    pfn_get_validated_obj p_storage_get_validated_obj =
        (pfn_get_validated_obj)(void *)GetProcAddress(
            ws, "STORAGE_CStorageItem_GetValidatedStorageItemObject");

    CHECK(p_from_shell && p_from_shell_ord942 && p_from_shell_ft);
    CHECK(p_from_shell_pkg && p_from_shell_pkg_ord925 && p_storage_from_shell_pkg);
    CHECK(p_from_shell_proc && p_from_shell_implicit);
    CHECK(p_from_path_pkg && p_from_path_pkg_ord6 && p_storage_from_path_pkg);
    CHECK(p_get_validated && p_get_validated_obj && p_storage_get_validated_obj);

    pfn_get_shell_item p_get_shell =
        (pfn_get_shell_item)(void *)GetProcAddress(ws, "STORAGE_GetShellItemFromStorageItem");
    pfn_sh_create_from_parsing p_sh_from_parsing =
        (pfn_sh_create_from_parsing)(void *)GetProcAddress(ws, "SHCreateItemFromParsingName");
    pfn_sh_create_from_idlist p_sh_from_idlist =
        (pfn_sh_create_from_idlist)(void *)GetProcAddress(ws, "SHCreateItemFromIDList");
    pfn_sh_get_idlist_from_obj p_sh_get_idlist =
        (pfn_sh_get_idlist_from_obj)(void *)GetProcAddress(ws, "SHGetIDListFromObject");
    pfn_sh_simple_idlist p_sh_simple_idlist =
        (pfn_sh_simple_idlist)(void *)GetProcAddress(sh32, "SHSimpleIDListFromPath");
    pfn_il_free p_il_free = (pfn_il_free)(void *)GetProcAddress(ws, "ILFree");
    pfn_co_task_mem_alloc p_co_alloc =
        (pfn_co_task_mem_alloc)(void *)GetProcAddress(ole32, "CoTaskMemAlloc");
    pfn_co_task_mem_free p_co_free =
        (pfn_co_task_mem_free)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    pfn_win_get_raw_buf p_win_get_raw =
        (pfn_win_get_raw_buf)(void *)GetProcAddress(combase, "WindowsGetStringRawBuffer");
    pfn_win_delete_string p_win_del_str =
        (pfn_win_delete_string)(void *)GetProcAddress(combase, "WindowsDeleteString");
    CHECK(p_get_shell && p_sh_from_parsing && p_sh_from_idlist && p_sh_get_idlist);
    CHECK(p_sh_simple_idlist && p_il_free && p_co_alloc && p_co_free);
    CHECK(p_win_get_raw && p_win_del_str);

    // Prepare isolated guest-local directory, subfolder, file, zip file, and future path.
    WCHAR temp[MAX_PATH], root[MAX_PATH], sub[MAX_PATH], doc[MAX_PATH], zipf[MAX_PATH], future[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n > 0 && n < MAX_PATH - 64 && GetTempFileNameW(temp, L"i63", 0, root));
    CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));
    wcscpy(sub, root); wcscat(sub, L"\\SubDir");
    wcscpy(doc, root); wcscat(doc, L"\\report.txt");
    wcscpy(zipf, root); wcscat(zipf, L"\\bundle.zip");
    wcscpy(future, root); wcscat(future, L"\\future.bin");
    CHECK(CreateDirectoryW(sub, NULL));
    HANDLE fh = CreateFileW(doc, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(fh != INVALID_HANDLE_VALUE && CloseHandle(fh));
    HANDLE zh = CreateFileW(zipf, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(zh != INVALID_HANDLE_VALUE && CloseHandle(zh));

    // Create real IShellItems for file, folder, and non-existent simple PIDL.
    IShellItem *sh_file = NULL, *sh_dir = NULL, *sh_future = NULL;
    CHECK(p_sh_from_parsing(doc, NULL, &k_iid_ishell_item, (void **)&sh_file) == S_OK && sh_file);
    CHECK(p_sh_from_parsing(sub, NULL, &k_iid_ishell_item, (void **)&sh_dir) == S_OK && sh_dir);
    PIDLIST_ABSOLUTE simple_pidl = p_sh_simple_idlist(future);
    CHECK(simple_pidl != NULL);
    CHECK(p_sh_from_idlist(simple_pidl, &k_iid_ishell_item, (void **)&sh_future) == S_OK && sh_future);
    p_il_free(simple_pidl);

    // 1. CreateStorageItemFromShellItem (name & ord #942) with unaligned options + unaligned output.
    storage_item_create_options opts = {0x2000u, 0u, NULL, GetCurrentProcess(), NULL};
    BYTE raw_opts[sizeof(opts) + 4u];
    memset(raw_opts, 0x33, sizeof(raw_opts));
    memcpy(raw_opts + 1u, &opts, sizeof(opts));
    BYTE raw_out[12];
    memset(raw_out, 0x5A, sizeof(raw_out));
    CHECK(p_from_shell_ord942(
              sh_file,
              (const storage_item_create_options *)(const void *)(raw_opts + 1u),
              &k_iid_istorage_file,
              (void **)(void *)(raw_out + 1u)) == S_OK);
    CHECK(raw_opts[0] == 0x33 && raw_opts[1u + sizeof(opts)] == 0x33);
    CHECK(raw_out[0] == 0x5A && raw_out[9] == 0x5A);
    storage_file_iface *sfile = NULL;
    memcpy(&sfile, raw_out + 1u, sizeof(sfile));
    CHECK(sfile != NULL);

    HSTRING_VAL h_ext = NULL, h_name = NULL, h_path = NULL;
    CHECK(sfile->lpVtbl->get_FileType(sfile, &h_ext) == S_OK);
    CHECK(wcscmp(p_win_get_raw(h_ext, NULL), L".txt") == 0);
    p_win_del_str(h_ext);

    storage_item_iface *sitem = NULL;
    CHECK(sfile->lpVtbl->QueryInterface(sfile, &k_iid_istorage_item, (void **)&sitem) == S_OK && sitem);
    BYTE is_file = 0, is_folder = 1;
    CHECK(sitem->lpVtbl->get_Name(sitem, &h_name) == S_OK);
    CHECK(sitem->lpVtbl->get_Path(sitem, &h_path) == S_OK);
    CHECK(sitem->lpVtbl->IsOfType(sitem, 1, &is_file) == S_OK && is_file == 1);
    CHECK(sitem->lpVtbl->IsOfType(sitem, 2, &is_folder) == S_OK && is_folder == 0);
    CHECK(wcscmp(p_win_get_raw(h_name, NULL), L"report.txt") == 0);
    CHECK(_wcsicmp(p_win_get_raw(h_path, NULL), doc) == 0);
    p_win_del_str(h_name);
    p_win_del_str(h_path);

    // Roundtrip back to IShellItem via STORAGE_GetShellItemFromStorageItem.
    IShellItem *rt_sh = NULL;
    CHECK(p_get_shell((IUnknown *)sfile, &k_iid_ishell_item, (void **)&rt_sh) == S_OK && rt_sh);
    CHECK(shell_item_path_equals(rt_sh, doc, p_co_free));
    rt_sh->lpVtbl->Release(rt_sh);

    // 2. STORAGE_CStorageItem_GetValidatedStorageItem + CStorageItem_GetValidatedStorageItemObject
    //    + STORAGE_CStorageItem_GetValidatedStorageItemObject on real local StorageFile.
    BYTE raw_val[12];
    memset(raw_val, 0xA5, sizeof(raw_val));
    CHECK(p_get_validated((IUnknown *)sfile, NULL, (void **)(void *)(raw_val + 1u)) == S_OK);
    CHECK(raw_val[0] == 0xA5 && raw_val[9] == 0xA5);
    storage_item_iface *val_item = NULL;
    memcpy(&val_item, raw_val + 1u, sizeof(val_item));
    CHECK(val_item != NULL);

    storage_file_iface *val_file1 = NULL, *val_file2 = NULL;
    CHECK(p_get_validated_obj((IUnknown *)val_item, NULL, &k_iid_istorage_file, (void **)&val_file1) == S_OK && val_file1);
    CHECK(p_storage_get_validated_obj((IUnknown *)sfile, NULL, &k_iid_istorage_file, (void **)&val_file2) == S_OK && val_file2);
    void *wrong_iface = (void *)(UINT_PTR)1;
    CHECK(p_get_validated_obj((IUnknown *)sfile, NULL, &k_iid_istorage_folder, &wrong_iface) == E_NOINTERFACE);
    CHECK(wrong_iface == NULL);
    val_file2->lpVtbl->Release(val_file2);
    val_file1->lpVtbl->Release(val_file1);
    val_item->lpVtbl->Release(val_item);
    sitem->lpVtbl->Release(sitem);
    sfile->lpVtbl->Release(sfile);

    // 3. STORAGE_CreateStorageItemFromShellItem_FullTrustCaller on folder + simple non-existent path.
    IUnknown *sfolder = NULL;
    CHECK(p_from_shell_ft(sh_dir, 0u, &k_iid_istorage_folder, (void **)&sfolder) == S_OK && sfolder);
    wrong_iface = (void *)(UINT_PTR)1;
    CHECK(p_from_shell_ft(sh_dir, 0u, &k_iid_istorage_file, &wrong_iface) == E_NOINTERFACE && !wrong_iface);
    sfolder->lpVtbl->Release(sfolder);

    IUnknown *out_item = (IUnknown *)(UINT_PTR)1;
    CHECK(p_from_shell_ft(sh_future, 0u, &k_iid_istorage_item, (void **)&out_item) == (HRESULT)0x80070002u);
    CHECK(out_item == NULL);
    CHECK(p_from_shell_pkg_ord925(sh_future, 0x20u, L"", &k_iid_istorage_file, (void **)&out_item) == S_OK && out_item);
    CHECK(GetFileAttributesW(future) == INVALID_FILE_ATTRIBUTES);
    out_item->lpVtbl->Release(out_item);

    // 4. ForPackage + WithProcessHandle + Path_ForPackage (+ ord #6) happy paths and security refusals.
    CHECK(p_storage_from_shell_pkg(sh_file, 0u, NULL, &k_iid_istorage_file, (void **)&out_item) == S_OK && out_item);
    out_item->lpVtbl->Release(out_item);
    CHECK(p_from_shell_proc(sh_dir, 0u, NULL, GetCurrentProcess(), &k_iid_istorage_folder, (void **)&out_item) == S_OK && out_item);
    out_item->lpVtbl->Release(out_item);
    CHECK(p_from_path_pkg_ord6(doc, 0u, NULL, &k_iid_istorage_file, (void **)&out_item) == S_OK && out_item);
    out_item->lpVtbl->Release(out_item);
    CHECK(p_storage_from_path_pkg(sub, 0x2000u, L"", &k_iid_istorage_folder, (void **)&out_item) == S_OK && out_item);
    out_item->lpVtbl->Release(out_item);

    // Refuse package identity scoping, foreign process handles, secondary stream names, unknown flags.
    out_item = (IUnknown *)(UINT_PTR)1;
    CHECK(p_from_shell_pkg(sh_file, 0u, L"Contoso.App_12345", &k_iid_istorage_file, (void **)&out_item) == E_NOTIMPL && !out_item);
    CHECK(p_from_path_pkg(doc, 0u, L"Contoso.App_12345", &k_iid_istorage_file, (void **)&out_item) == E_NOTIMPL && !out_item);
    CHECK(p_from_shell_proc(sh_file, 0u, NULL, (HANDLE)(UINT_PTR)0x1234u, &k_iid_istorage_file, (void **)&out_item) == E_ACCESSDENIED && !out_item);
    storage_item_create_options bad_stream = {0u, 0u, NULL, NULL, L"altstream"};
    CHECK(p_from_shell(sh_file, &bad_stream, &k_iid_istorage_file, (void **)&out_item) == E_NOTIMPL && !out_item);
    CHECK(p_from_shell_ft(sh_file, 0x1000u, &k_iid_istorage_file, (void **)&out_item) == E_NOTIMPL && !out_item);

    // 5. Custom guest IShellItem callback test: SFGAO_FOLDER | SFGAO_STREAM with & without bit 0x2.
    guest_shell_item zip_mock = {&k_gsh_vtbl, 1, zipf, SFGAO_FOLDER | SFGAO_STREAM, 0, 0, p_co_alloc};
    CHECK(p_from_shell_ft((IShellItem *)&zip_mock, 0u, &k_iid_istorage_file, (void **)&out_item) == S_OK && out_item);
    out_item->lpVtbl->Release(out_item);
    CHECK(p_from_shell_ft((IShellItem *)&zip_mock, 0x2u, &k_iid_istorage_folder, (void **)&out_item) == S_OK && out_item);
    out_item->lpVtbl->Release(out_item);
    CHECK(zip_mock.display_calls == 2 && zip_mock.attr_calls == 2 && zip_mock.refs == 1);

    guest_shell_item unc_mock = {&k_gsh_vtbl, 1, L"\\\\server\\share\\doc.txt", 0u, 0, 0, p_co_alloc};
    CHECK(p_from_shell_ft((IShellItem *)&unc_mock, 0u, &k_iid_istorage_item, (void **)&out_item) == E_INVALIDARG && !out_item);
    CHECK(unc_mock.refs == 1);

    // 6. UseImplicitFlagsAndPackage: custom guest IShellItem2 + IPersistIDList + IPropertyStore.
    guest_prop_store ps_ok = {&k_gps_vtbl, 1, 1, 0x20u, NULL, 0, p_co_alloc};
    guest_implicit_item gii_ok = {
        &k_gii_item2_vtbl, &k_gii_persist_vtbl, 1, future, TRUE, &ps_ok, 0, 0,
        p_sh_simple_idlist, p_sh_from_parsing, p_sh_get_idlist, p_co_alloc};
    CHECK(p_from_shell_implicit((IShellItem *)&gii_ok, 0u, &k_iid_istorage_file, (void **)&out_item) == S_OK && out_item);
    out_item->lpVtbl->Release(out_item);
    CHECK(gii_ok.gps_calls == 1 && gii_ok.pidl_calls == 1 && ps_ok.calls == 2);
    CHECK(gii_ok.refs == 1 && ps_ok.refs == 1);

    guest_prop_store ps_missing = {&k_gps_vtbl, 1, 0, 0u, NULL, 0, p_co_alloc};
    guest_implicit_item gii_missing = gii_ok;
    gii_missing.path = doc; gii_missing.simple_pidl = FALSE; gii_missing.store = &ps_missing;
    gii_missing.refs = 1; gii_missing.gps_calls = 0; gii_missing.pidl_calls = 0;
    CHECK(p_from_shell_implicit((IShellItem *)&gii_missing, 0u, &k_iid_istorage_file, (void **)&out_item) == (HRESULT)0x80070490u);
    CHECK(gii_missing.refs == 1 && ps_missing.refs == 1);

    guest_prop_store ps_badvt = {&k_gps_vtbl, 1, 2, 0u, NULL, 0, p_co_alloc};
    gii_missing.store = &ps_badvt;
    CHECK(p_from_shell_implicit((IShellItem *)&gii_missing, 0u, &k_iid_istorage_file, (void **)&out_item) == (HRESULT)0x80020005u);
    CHECK(gii_missing.refs == 1 && ps_badvt.refs == 1);

    guest_prop_store ps_pkg = {&k_gps_vtbl, 1, 1, 0u, L"Contoso.Implicit_123", 0, p_co_alloc};
    gii_missing.store = &ps_pkg;
    CHECK(p_from_shell_implicit((IShellItem *)&gii_missing, 0u, &k_iid_istorage_file, (void **)&out_item) == E_NOTIMPL);
    CHECK(gii_missing.refs == 1 && ps_pkg.refs == 1);

    // 7. IRpcOptions locality callback check: local (0) succeeds; cross-process (1) refused!
    guest_rpc_proxy rpc_local = {&k_grp_rpc_vtbl, &k_grp_item_vtbl, 1, 0u, TRUE, 0};
    IUnknown *val_local = NULL;
    CHECK(p_get_validated((IUnknown *)&rpc_local, NULL, (void **)&val_local) == S_OK && val_local);
    CHECK(rpc_local.query_calls == 1);
    val_local->lpVtbl->Release(val_local);
    CHECK(rpc_local.refs == 1);

    guest_rpc_proxy rpc_remote = {&k_grp_rpc_vtbl, &k_grp_item_vtbl, 1, 1u, TRUE, 0};
    val_local = (IUnknown *)(UINT_PTR)1;
    CHECK(p_get_validated((IUnknown *)&rpc_remote, NULL, (void **)&val_local) == E_ACCESSDENIED && !val_local);
    CHECK(rpc_remote.query_calls == 1 && rpc_remote.refs == 1);

    guest_rpc_proxy rpc_remote_no_icp = {&k_grp_rpc_vtbl, &k_grp_item_vtbl, 1, 1u, FALSE, 0};
    CHECK(p_get_validated_obj((IUnknown *)&rpc_remote_no_icp, NULL, &k_iid_istorage_item, (void **)&val_local) == E_NOINTERFACE);
    CHECK(rpc_remote_no_icp.refs == 1);

    guest_unrelated unrel = {&k_gu_vtbl, 1};
    CHECK(p_get_validated((IUnknown *)&unrel, NULL, (void **)&val_local) == E_NOINTERFACE && unrel.refs == 1);
    CHECK(p_get_validated(NULL, NULL, (void **)&val_local) == E_POINTER);
    CHECK(p_get_validated((IUnknown *)&unrel, NULL, NULL) == E_POINTER);
    CHECK(p_get_validated_obj((IUnknown *)&unrel, NULL, NULL, (void **)&val_local) == E_POINTER);

    // 8. Guard-page boundary checks for options struct and packageFamilyName string.
    const SIZE_T k_stride = 0x4000u;
    BYTE *region = (BYTE *)VirtualAlloc(NULL, k_stride * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    DWORD old_prot = 0;
    BYTE *guard = region + k_stride;
    CHECK(VirtualProtect(guard, k_stride, PAGE_NOACCESS, &old_prot));

    CHECK(p_from_shell(sh_file, (const storage_item_create_options *)(const void *)guard, &k_iid_istorage_file, (void **)&out_item) == E_POINTER);
    CHECK(p_from_shell(sh_file, (const storage_item_create_options *)(const void *)(guard - 16u), &k_iid_istorage_file, (void **)&out_item) == E_POINTER);
    CHECK(p_from_shell_pkg(sh_file, 0u, (LPCWSTR)(const void *)guard, &k_iid_istorage_file, (void **)&out_item) == E_INVALIDARG);
    memcpy(guard - 8u, L"Contoso", 8u);
    CHECK(p_from_shell_pkg(sh_file, 0u, (LPCWSTR)(const void *)(guard - 8u), &k_iid_istorage_file, (void **)&out_item) == E_INVALIDARG);
    CHECK(VirtualFree(region, 0, MEM_RELEASE));

    sh_future->lpVtbl->Release(sh_future);
    sh_dir->lpVtbl->Release(sh_dir);
    sh_file->lpVtbl->Release(sh_file);
    CHECK(DeleteFileW(zipf) && DeleteFileW(doc) && RemoveDirectoryW(sub) && RemoveDirectoryW(root));

    puts("PASS zero_items63");
    return 0;
}
