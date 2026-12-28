// Dynamic Win64 guest checks for windows.storage.dll shell-item array,
// collection, enumerator, selection-state, and free-threaded item container
// exports: CShellItemArray_CreateInstance,
// CShellItemArrayWithCommonParent_CreateInstance,
// CShellItemArrayAsCollection_CreateInstance,
// CShellItemArrayAsVirtualizedObjectArray_CreateInstance,
// CreateItemArrayFromObjectArray, CreateItemArrayFromItemStore,
// CFreeThreadedItemContainer_CreateInstance, EnumShellItemsFromEnumFullIdList,
// GetSelectionStateFromItemArray, and CShellItem_CreateInstance.
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <shellapi.h>
#include <shlobj.h>

typedef HRESULT (WINAPI *pfn_create_instance)(IUnknown *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_create_from_oa)(IShellFolder *, IUnknown *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_create_from_store)(
    DWORD, IShellFolder *, IUnknown *, IUnknown *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_enum_from_full_idlist)(IUnknown *, IEnumShellItems **);
typedef DWORD (WINAPI *pfn_get_selection_state)(IShellItemArray *);

typedef HRESULT (WINAPI *pfn_sh_il_from_path)(LPCWSTR, PIDLIST_ABSOLUTE *, DWORD *);
typedef PUITEMID_CHILD (WINAPI *pfn_il_find_child)(PCIDLIST_ABSOLUTE, PCIDLIST_ABSOLUTE);
typedef PIDLIST_ABSOLUTE (WINAPI *pfn_il_clone)(PCIDLIST_ABSOLUTE);
typedef void (WINAPI *pfn_il_free)(PIDLIST_RELATIVE);
typedef BOOL (WINAPI *pfn_il_is_equal)(PCIDLIST_ABSOLUTE, PCIDLIST_ABSOLUTE);
typedef HRESULT (WINAPI *pfn_sh_bind_to_object)(
    IShellFolder *, PCUIDLIST_RELATIVE, IBindCtx *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_sh_create_item_from_parsing_name)(
    LPCWSTR, IBindCtx *, REFIID, void **);
typedef void (WINAPI *pfn_co_task_mem_free)(void *);
typedef HRESULT (WINAPI *pfn_create_stream_on_hglobal)(HGLOBAL, BOOL, IStream **);

// Verified CLSIDs & IIDs from windows.storage.dll.
static const GUID k_clsid_shell_item_array = {
    0x26671179, 0x2EC2, 0x42BF, {0x93, 0xD3, 0x64, 0x10, 0x85, 0x89, 0xCA, 0xD5}};
static const GUID k_clsid_shell_item_array_common_parent = {
    0xB77B1CBF, 0xE827, 0x44A9, {0xA3, 0x3A, 0x6C, 0xCF, 0xEE, 0xAA, 0x14, 0x2A}};
static const GUID k_clsid_shell_item_array_as_collection = {
    0xCDC82860, 0x468D, 0x4D4E, {0xB7, 0xE7, 0xC2, 0x98, 0xFF, 0x23, 0xAB, 0x2C}};
static const GUID k_clsid_shell_item_array_as_virt_oa = {
    0xF6166DAD, 0xD3BE, 0x4EBD, {0x84, 0x19, 0x9B, 0x5E, 0xAD, 0x8D, 0x0E, 0xC7}};
static const GUID k_clsid_free_threaded_container = {
    0x11D162B6, 0x1CEA, 0x4B4A, {0x80, 0x37, 0x25, 0x18, 0xEC, 0xD6, 0x55, 0x4B}};

static const GUID k_iid_iunknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_imarshal = {
    0x00000003, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_istream = {
    0x0000000C, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist = {
    0x0000010C, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist_stream = {
    0x00000109, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist_idlist = {
    0x1079ACFC, 0x29BD, 0x11D3, {0x8E, 0x0D, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_iid_ishell_folder = {
    0x000214E6, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishell_item = {
    0x43826D1E, 0xE718, 0x42EE, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ishell_item2 = {
    0x7E9FB0D3, 0x919F, 0x4307, {0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93}};
static const GUID k_iid_ishell_item_array = {
    0xB63EA76D, 0x1F85, 0x456F, {0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B}};
static const GUID k_iid_iobject_array = {
    0x92CA9DCD, 0x5622, 0x4BBA, {0xA8, 0x05, 0x5E, 0x9F, 0x54, 0x1B, 0xD8, 0xC9}};
static const GUID k_iid_iobject_collection = {
    0x5632B1A4, 0xE38A, 0x400A, {0x92, 0x8A, 0xD4, 0xCD, 0x63, 0x23, 0x02, 0x95}};
static const GUID k_iid_ishell_item_array_init = {
    0xA0130B58, 0x3D96, 0x405C, {0x8E, 0xA0, 0xE8, 0xE4, 0x3D, 0xB3, 0xAB, 0x6D}};
static const GUID k_iid_iobject_array_priv = {
    0xD4C5A1A7, 0xE152, 0x4A59, {0xB3, 0xF6, 0x01, 0x90, 0xA5, 0xA6, 0xD3, 0x85}};
static const GUID k_iid_iitem_devirt_priv = {
    0x0A4FA434, 0x9F9B, 0x4243, {0x80, 0xEC, 0x61, 0x28, 0xF8, 0x2F, 0xF8, 0x75}};
static const GUID k_iid_ifree_threaded_container = {
    0x0C904B4A, 0x164A, 0x4D81, {0x92, 0xD9, 0xA5, 0xFC, 0x86, 0x6F, 0x7F, 0xB8}};
static const GUID k_iid_iinitialize_with_item = {
    0x7F73BE3F, 0xFB79, 0x493C, {0xA6, 0xC7, 0x7E, 0xE1, 0x4E, 0x24, 0x58, 0x41}};
static const GUID k_iid_iobject_with_site = {
    0xFC4801A3, 0x2BA9, 0x11CF, {0xA2, 0x29, 0x00, 0xAA, 0x00, 0x3D, 0x73, 0x52}};
static const GUID k_iid_ichild_id = {
    0xC412BF5B, 0x91EA, 0x4904, {0xB3, 0x4A, 0x85, 0x55, 0x04, 0xFB, 0xBF, 0x0B}};
static const GUID k_iid_iitem = {
    0xAECC1438, 0x059C, 0x44AD, {0xA2, 0xB4, 0xE8, 0x7F, 0x4D, 0x3A, 0x49, 0x87}};
static const GUID k_bhid_child_id = {
    0x72644AAD, 0xD4D2, 0x4650, {0xBB, 0xDE, 0xDA, 0x34, 0x18, 0x5C, 0xD0, 0x01}};
static const GUID k_bhid_stream = {
    0x1CEBB3AB, 0x7C10, 0x499A, {0xA4, 0x17, 0x92, 0xCA, 0x16, 0xC4, 0xCB, 0x83}};
static const GUID k_iid_bogus = {
    0x11111111, 0x2222, 0x3333, {0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55}};

// --- Minimal explicit COM interface definitions for direct guest calls ---

typedef struct arr_col_iface arr_col_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(arr_col_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(arr_col_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(arr_col_iface *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(arr_col_iface *, UINT *);
    HRESULT (STDMETHODCALLTYPE *GetAt)(arr_col_iface *, UINT, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *AddObject)(arr_col_iface *, IUnknown *);
    HRESULT (STDMETHODCALLTYPE *AddFromArray)(arr_col_iface *, IUnknown *);
    HRESULT (STDMETHODCALLTYPE *RemoveObjectAt)(arr_col_iface *, UINT);
    HRESULT (STDMETHODCALLTYPE *Clear)(arr_col_iface *);
} arr_col_vtbl;
struct arr_col_iface { const arr_col_vtbl *lpVtbl; };

typedef struct arr_init_iface arr_init_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(arr_init_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(arr_init_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(arr_init_iface *);
    HRESULT (STDMETHODCALLTYPE *InitializeWithObjectArray)(
        arr_init_iface *, IShellFolder *, IUnknown *);
} arr_init_vtbl;
struct arr_init_iface { const arr_init_vtbl *lpVtbl; };

typedef struct arr_priv_iface arr_priv_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(arr_priv_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(arr_priv_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(arr_priv_iface *);
    HRESULT (STDMETHODCALLTYPE *GetEstimatedCount)(arr_priv_iface *, UINT *);
} arr_priv_vtbl;
struct arr_priv_iface { const arr_priv_vtbl *lpVtbl; };

typedef struct arr_devirt_iface arr_devirt_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(arr_devirt_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(arr_devirt_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(arr_devirt_iface *);
    HRESULT (STDMETHODCALLTYPE *GetElapsedFullDevirtualizationTime)(arr_devirt_iface *, DWORD *);
} arr_devirt_vtbl;
struct arr_devirt_iface { const arr_devirt_vtbl *lpVtbl; };

typedef struct ftc_iface ftc_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(ftc_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(ftc_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(ftc_iface *);
    HRESULT (STDMETHODCALLTYPE *GetShellItem)(ftc_iface *, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *GetShellFolder)(ftc_iface *, REFIID, void **);
} ftc_vtbl;
struct ftc_iface { const ftc_vtbl *lpVtbl; };

typedef struct init_item_iface init_item_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(init_item_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(init_item_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(init_item_iface *);
    HRESULT (STDMETHODCALLTYPE *Initialize)(init_item_iface *, IShellItem *, DWORD);
} init_item_vtbl;
struct init_item_iface { const init_item_vtbl *lpVtbl; };

// --- Guest COM object: IChildId ---

typedef struct guest_child_id guest_child_id;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_child_id *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_child_id *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_child_id *);
    PCUITEMID_CHILD (STDMETHODCALLTYPE *GetIDList)(guest_child_id *);
} guest_child_id_vtbl;
struct guest_child_id {
    const guest_child_id_vtbl *lpVtbl;
    LONG refs;
    PCUITEMID_CHILD pidl;
    int calls;
};
static HRESULT STDMETHODCALLTYPE gcid_qi(guest_child_id *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown) || IsEqualIID(riid, &k_iid_ichild_id)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gcid_addref(guest_child_id *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gcid_release(guest_child_id *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static PCUITEMID_CHILD STDMETHODCALLTYPE gcid_get_idlist(guest_child_id *self) {
    self->calls++;
    return self->pidl;
}
static const guest_child_id_vtbl k_gcid_vtbl = {
    gcid_qi, gcid_addref, gcid_release, gcid_get_idlist};

// --- Guest COM object: IItem (slot 9 BindToHandler(BHID_ChildId, IID_IChildId)) ---

typedef struct guest_iitem guest_iitem;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_iitem *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_iitem *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_iitem *);
    HRESULT (STDMETHODCALLTYPE *Slot3)(guest_iitem *);
    HRESULT (STDMETHODCALLTYPE *Slot4)(guest_iitem *);
    HRESULT (STDMETHODCALLTYPE *Slot5)(guest_iitem *);
    HRESULT (STDMETHODCALLTYPE *Slot6)(guest_iitem *);
    HRESULT (STDMETHODCALLTYPE *Slot7)(guest_iitem *);
    HRESULT (STDMETHODCALLTYPE *Slot8)(guest_iitem *);
    HRESULT (STDMETHODCALLTYPE *BindToHandler)(guest_iitem *, REFIID, REFIID, void **);
} guest_iitem_vtbl;
struct guest_iitem {
    const guest_iitem_vtbl *lpVtbl;
    LONG refs;
    guest_child_id *child;
    int bind_calls;
};
static HRESULT STDMETHODCALLTYPE gi_qi(guest_iitem *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown) || IsEqualIID(riid, &k_iid_iitem)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gi_addref(guest_iitem *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gi_release(guest_iitem *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE gi_notimpl(guest_iitem *self) {
    (void)self;
    return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gi_bind(
    guest_iitem *self, REFIID bhid, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    self->bind_calls++;
    if (IsEqualIID(bhid, &k_bhid_child_id)) {
        return self->child->lpVtbl->QueryInterface(self->child, riid, ppv);
    }
    return E_NOINTERFACE;
}
static const guest_iitem_vtbl k_gi_vtbl = {
    gi_qi, gi_addref, gi_release,
    gi_notimpl, gi_notimpl, gi_notimpl, gi_notimpl, gi_notimpl, gi_notimpl,
    gi_bind};

// --- Guest COM object: IObjectArray + IObjectArrayPriv + IItemDevirtualizerPriv ---

typedef struct guest_oa guest_oa;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_oa *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_oa *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_oa *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(guest_oa *, UINT *);
    HRESULT (STDMETHODCALLTYPE *GetAt)(guest_oa *, UINT, REFIID, void **);
} guest_oa_vtbl;

typedef struct guest_oa_priv_sub {
    const arr_priv_vtbl *lpVtbl;
    guest_oa *parent;
} guest_oa_priv_sub;

typedef struct guest_oa_devirt_sub {
    const arr_devirt_vtbl *lpVtbl;
    guest_oa *parent;
} guest_oa_devirt_sub;

struct guest_oa {
    const guest_oa_vtbl *lpVtbl;
    LONG refs;
    IUnknown *items[4];
    UINT count;
    BOOL has_priv;
    UINT estimated;
    DWORD devirt_ms;
    guest_oa_priv_sub priv_sub;
    guest_oa_devirt_sub devirt_sub;
};
static HRESULT STDMETHODCALLTYPE goa_qi(guest_oa *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown) || IsEqualIID(riid, &k_iid_iobject_array)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    if (self->has_priv && IsEqualIID(riid, &k_iid_iobject_array_priv)) {
        InterlockedIncrement(&self->refs);
        *ppv = &self->priv_sub;
        return S_OK;
    }
    if (self->devirt_ms > 0 && IsEqualIID(riid, &k_iid_iitem_devirt_priv)) {
        InterlockedIncrement(&self->refs);
        *ppv = &self->devirt_sub;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE goa_addref(guest_oa *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE goa_release(guest_oa *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE goa_get_count(guest_oa *self, UINT *pc) {
    if (!pc) return E_POINTER;
    *pc = self->count;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE goa_get_at(guest_oa *self, UINT idx, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (idx >= self->count || !self->items[idx]) return E_INVALIDARG;
    return self->items[idx]->lpVtbl->QueryInterface(self->items[idx], riid, ppv);
}
static HRESULT STDMETHODCALLTYPE goa_priv_qi(arr_priv_iface *sub, REFIID riid, void **ppv) {
    return goa_qi(((guest_oa_priv_sub *)sub)->parent, riid, ppv);
}
static ULONG STDMETHODCALLTYPE goa_priv_addref(arr_priv_iface *sub) {
    return goa_addref(((guest_oa_priv_sub *)sub)->parent);
}
static ULONG STDMETHODCALLTYPE goa_priv_release(arr_priv_iface *sub) {
    return goa_release(((guest_oa_priv_sub *)sub)->parent);
}
static HRESULT STDMETHODCALLTYPE goa_priv_est(arr_priv_iface *sub, UINT *pc) {
    if (!pc) return E_POINTER;
    *pc = ((guest_oa_priv_sub *)sub)->parent->estimated;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE goa_devirt_qi(arr_devirt_iface *sub, REFIID riid, void **ppv) {
    return goa_qi(((guest_oa_devirt_sub *)sub)->parent, riid, ppv);
}
static ULONG STDMETHODCALLTYPE goa_devirt_addref(arr_devirt_iface *sub) {
    return goa_addref(((guest_oa_devirt_sub *)sub)->parent);
}
static ULONG STDMETHODCALLTYPE goa_devirt_release(arr_devirt_iface *sub) {
    return goa_release(((guest_oa_devirt_sub *)sub)->parent);
}
static HRESULT STDMETHODCALLTYPE goa_devirt_ms(arr_devirt_iface *sub, DWORD *ms) {
    if (!ms) return E_POINTER;
    *ms = ((guest_oa_devirt_sub *)sub)->parent->devirt_ms;
    return S_OK;
}
static const guest_oa_vtbl k_goa_vtbl = {
    goa_qi, goa_addref, goa_release, goa_get_count, goa_get_at};
static const arr_priv_vtbl k_goa_priv_vtbl = {
    goa_priv_qi, goa_priv_addref, goa_priv_release, goa_priv_est};
static const arr_devirt_vtbl k_goa_devirt_vtbl = {
    goa_devirt_qi, goa_devirt_addref, goa_devirt_release, goa_devirt_ms};

// --- Guest COM objects: IItemKeyArray & IItemStore ---

typedef struct { DWORD a; DWORD b; } guest_item_key;

typedef struct guest_key_array guest_key_array;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_key_array *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_key_array *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_key_array *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(guest_key_array *, int *);
    HRESULT (STDMETHODCALLTYPE *GetAt)(guest_key_array *, int, guest_item_key *);
} guest_key_array_vtbl;
struct guest_key_array {
    const guest_key_array_vtbl *lpVtbl;
    LONG refs;
    guest_item_key keys[4];
    int count;
};
static HRESULT STDMETHODCALLTYPE gka_qi(guest_key_array *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gka_addref(guest_key_array *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gka_release(guest_key_array *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE gka_get_count(guest_key_array *self, int *pc) {
    if (!pc) return E_POINTER;
    *pc = self->count;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE gka_get_at(guest_key_array *self, int idx, guest_item_key *out) {
    if (!out || idx < 0 || idx >= self->count) return E_INVALIDARG;
    *out = self->keys[idx];
    return S_OK;
}
static const guest_key_array_vtbl k_gka_vtbl = {
    gka_qi, gka_addref, gka_release, gka_get_count, gka_get_at};

typedef struct guest_item_store guest_item_store;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_item_store *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_item_store *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_item_store *);
    HRESULT (STDMETHODCALLTYPE *Slot3)(guest_item_store *);
    HRESULT (STDMETHODCALLTYPE *Slot4)(guest_item_store *);
    HRESULT (STDMETHODCALLTYPE *Slot5)(guest_item_store *);
    HRESULT (STDMETHODCALLTYPE *Slot6)(guest_item_store *);
    HRESULT (STDMETHODCALLTYPE *Slot7)(guest_item_store *);
    HRESULT (STDMETHODCALLTYPE *GetItem)(
        guest_item_store *, const guest_item_key *, IShellFolder *, void *, REFIID, void **);
} guest_item_store_vtbl;
struct guest_item_store {
    const guest_item_store_vtbl *lpVtbl;
    LONG refs;
    guest_item_key keys[4];
    guest_child_id *children[4];
    int count;
    int get_calls;
};
static HRESULT STDMETHODCALLTYPE gis_qi(guest_item_store *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gis_addref(guest_item_store *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gis_release(guest_item_store *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE gis_notimpl(guest_item_store *self) {
    (void)self;
    return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gis_get_item(
    guest_item_store *self,
    const guest_item_key *pkey,
    IShellFolder *psf,
    void *pvsi,
    REFIID riid,
    void **ppv) {
    (void)pvsi;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!pkey || !psf) return E_INVALIDARG;
    self->get_calls++;
    for (int i = 0; i < self->count; i++) {
        if (self->keys[i].a == pkey->a && self->keys[i].b == pkey->b) {
            return self->children[i]->lpVtbl->QueryInterface(self->children[i], riid, ppv);
        }
    }
    return E_FAIL;
}
static const guest_item_store_vtbl k_gis_vtbl = {
    gis_qi, gis_addref, gis_release,
    gis_notimpl, gis_notimpl, gis_notimpl, gis_notimpl, gis_notimpl,
    gis_get_item};

// --- Guest COM object: IEnumFullIDList ---

typedef struct guest_full_enum guest_full_enum;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_full_enum *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_full_enum *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_full_enum *);
    HRESULT (STDMETHODCALLTYPE *Next)(guest_full_enum *, ULONG, PIDLIST_ABSOLUTE *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Skip)(guest_full_enum *, ULONG);
    HRESULT (STDMETHODCALLTYPE *Reset)(guest_full_enum *);
} guest_full_enum_vtbl;
struct guest_full_enum {
    const guest_full_enum_vtbl *lpVtbl;
    LONG refs;
    PCIDLIST_ABSOLUTE pidls[4];
    ULONG count;
    ULONG pos;
    int fail_at;
    pfn_il_clone il_clone;
};
static HRESULT STDMETHODCALLTYPE gfe_qi(guest_full_enum *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gfe_addref(guest_full_enum *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gfe_release(guest_full_enum *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE gfe_next(
    guest_full_enum *self, ULONG celt, PIDLIST_ABSOLUTE *rgelt, ULONG *fetched) {
    ULONG n = 0;
    while (n < celt && self->pos < self->count) {
        if (self->fail_at >= 0 && (int)self->pos == self->fail_at) {
            return E_FAIL;
        }
        rgelt[n] = self->il_clone(self->pidls[self->pos]);
        self->pos++;
        n++;
    }
    if (fetched) *fetched = n;
    return (n == celt) ? S_OK : S_FALSE;
}
static HRESULT STDMETHODCALLTYPE gfe_skip(guest_full_enum *self, ULONG celt) {
    if (self->pos + celt <= self->count) {
        self->pos += celt;
        return S_OK;
    }
    self->pos = self->count;
    return S_FALSE;
}
static HRESULT STDMETHODCALLTYPE gfe_reset(guest_full_enum *self) {
    self->pos = 0;
    return S_OK;
}
static const guest_full_enum_vtbl k_gfe_vtbl = {
    gfe_qi, gfe_addref, gfe_release, gfe_next, gfe_skip, gfe_reset};

// --- Guest COM object: custom IShellItemArray for GetSelectionStateFromItemArray ---

typedef struct guest_sel_array guest_sel_array;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_sel_array *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_sel_array *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_sel_array *);
    HRESULT (STDMETHODCALLTYPE *Slot3)(guest_sel_array *);
    HRESULT (STDMETHODCALLTYPE *Slot4)(guest_sel_array *);
    HRESULT (STDMETHODCALLTYPE *Slot5)(guest_sel_array *);
    HRESULT (STDMETHODCALLTYPE *GetAttributes)(guest_sel_array *, DWORD, DWORD, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(guest_sel_array *, DWORD *);
} guest_sel_array_vtbl;
struct guest_sel_array {
    const guest_sel_array_vtbl *lpVtbl;
    LONG refs;
    DWORD count;
    DWORD attrs;
    BOOL fail_count;
};
static HRESULT STDMETHODCALLTYPE gsa_qi(guest_sel_array *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (IsEqualIID(riid, &k_iid_iunknown) || IsEqualIID(riid, &k_iid_ishell_item_array)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gsa_addref(guest_sel_array *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}
static ULONG STDMETHODCALLTYPE gsa_release(guest_sel_array *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}
static HRESULT STDMETHODCALLTYPE gsa_notimpl(guest_sel_array *self) {
    (void)self;
    return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE gsa_get_attrs(
    guest_sel_array *self, DWORD flags, DWORD mask, DWORD *out) {
    (void)flags;
    if (!out) return E_POINTER;
    *out = self->attrs & mask;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE gsa_get_count(guest_sel_array *self, DWORD *out) {
    if (self->fail_count) return E_FAIL;
    *out = self->count;
    return S_OK;
}
static const guest_sel_array_vtbl k_gsa_vtbl = {
    gsa_qi, gsa_addref, gsa_release,
    gsa_notimpl, gsa_notimpl, gsa_notimpl,
    gsa_get_attrs, gsa_get_count};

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

    HMODULE mod = LoadLibraryW(L"windows.storage.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(mod && ole32);
    CHECK(is_port_builtin(mod));

    pfn_create_instance p_sia_create =
        (pfn_create_instance)(void *)GetProcAddress(mod, "CShellItemArray_CreateInstance");
    pfn_create_instance p_sia_cp =
        (pfn_create_instance)(void *)GetProcAddress(
            mod, "CShellItemArrayWithCommonParent_CreateInstance");
    pfn_create_instance p_sia_col =
        (pfn_create_instance)(void *)GetProcAddress(
            mod, "CShellItemArrayAsCollection_CreateInstance");
    pfn_create_instance p_sia_virt =
        (pfn_create_instance)(void *)GetProcAddress(
            mod, "CShellItemArrayAsVirtualizedObjectArray_CreateInstance");
    pfn_create_from_oa p_from_oa =
        (pfn_create_from_oa)(void *)GetProcAddress(mod, "CreateItemArrayFromObjectArray");
    pfn_create_from_store p_from_store =
        (pfn_create_from_store)(void *)GetProcAddress(mod, "CreateItemArrayFromItemStore");
    pfn_create_instance p_ftc_create =
        (pfn_create_instance)(void *)GetProcAddress(
            mod, "CFreeThreadedItemContainer_CreateInstance");
    pfn_enum_from_full_idlist p_enum_full =
        (pfn_enum_from_full_idlist)(void *)GetProcAddress(
            mod, "EnumShellItemsFromEnumFullIdList");
    pfn_get_selection_state p_sel_state =
        (pfn_get_selection_state)(void *)GetProcAddress(mod, "GetSelectionStateFromItemArray");
    pfn_create_instance p_si_create =
        (pfn_create_instance)(void *)GetProcAddress(mod, "CShellItem_CreateInstance");

    CHECK(p_sia_create && p_sia_cp && p_sia_col && p_sia_virt);
    CHECK(p_from_oa && p_from_store && p_ftc_create && p_enum_full);
    CHECK(p_sel_state && p_si_create);

    pfn_sh_il_from_path p_il_from_path =
        (pfn_sh_il_from_path)(void *)GetProcAddress(mod, "SHILCreateFromPath");
    pfn_il_find_child p_il_find_child =
        (pfn_il_find_child)(void *)GetProcAddress(mod, "ILFindChild");
    pfn_il_clone p_il_clone = (pfn_il_clone)(void *)GetProcAddress(mod, "ILClone");
    pfn_il_free p_il_free = (pfn_il_free)(void *)GetProcAddress(mod, "ILFree");
    pfn_il_is_equal p_il_is_equal = (pfn_il_is_equal)(void *)GetProcAddress(mod, "ILIsEqual");
    pfn_sh_bind_to_object p_bind_to_obj =
        (pfn_sh_bind_to_object)(void *)GetProcAddress(mod, "SHBindToObject");
    pfn_sh_create_item_from_parsing_name p_create_from_path =
        (pfn_sh_create_item_from_parsing_name)(void *)GetProcAddress(
            mod, "SHCreateItemFromParsingName");
    pfn_co_task_mem_free p_co_free =
        (pfn_co_task_mem_free)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    pfn_create_stream_on_hglobal p_create_stream =
        (pfn_create_stream_on_hglobal)(void *)GetProcAddress(ole32, "CreateStreamOnHGlobal");
    CHECK(p_il_from_path && p_il_find_child && p_il_clone && p_il_free && p_il_is_equal);
    CHECK(p_bind_to_obj && p_create_from_path && p_co_free && p_create_stream);

    // Prepare isolated guest VFS directory, subfolder, and file.
    WCHAR temp[MAX_PATH], root[MAX_PATH], sub[MAX_PATH], doc[MAX_PATH];
    DWORD tn = GetTempPathW(MAX_PATH, temp);
    CHECK(tn > 0 && tn < MAX_PATH - 64 && GetTempFileNameW(temp, L"wsa", 0, root));
    CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));
    wcscpy(sub, root); wcscat(sub, L"\\SubFolder");
    wcscpy(doc, root); wcscat(doc, L"\\sample.txt");
    CHECK(CreateDirectoryW(sub, NULL));
    HANDLE fh = CreateFileW(doc, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(fh != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(fh, "guest-array-bytes", 17, &written, NULL) && written == 17);
    CHECK(CloseHandle(fh));

    PIDLIST_ABSOLUTE root_pidl = NULL, sub_pidl = NULL, doc_pidl = NULL;
    CHECK(p_il_from_path(root, &root_pidl, NULL) == S_OK && root_pidl);
    CHECK(p_il_from_path(sub, &sub_pidl, NULL) == S_OK && sub_pidl);
    CHECK(p_il_from_path(doc, &doc_pidl, NULL) == S_OK && doc_pidl);
    PCUITEMID_CHILD c_sub = p_il_find_child(root_pidl, sub_pidl);
    PCUITEMID_CHILD c_doc = p_il_find_child(root_pidl, doc_pidl);
    CHECK(c_sub && c_doc);

    IShellFolder *folder = NULL;
    CHECK(p_bind_to_obj(NULL, root_pidl, NULL, &k_iid_ishell_folder, (void **)&folder) == S_OK);
    CHECK(folder != NULL);

    // 1. CShellItem_CreateInstance (unaligned out) + IPersistIDList::SetIDList -> IShellItem.
    BYTE raw_si[12];
    memset(raw_si, 0x5A, sizeof(raw_si));
    CHECK(p_si_create(NULL, &k_iid_ipersist_idlist, (void **)(raw_si + 1)) == S_OK);
    CHECK(raw_si[0] == 0x5A && raw_si[9] == 0x5A);
    IPersistIDList *si_pil = NULL;
    memcpy(&si_pil, raw_si + 1, sizeof(si_pil));
    CHECK(si_pil != NULL);
    CHECK(si_pil->lpVtbl->SetIDList(si_pil, sub_pidl) == S_OK);
    IShellItem *sub_item = NULL;
    CHECK(si_pil->lpVtbl->QueryInterface(si_pil, &k_iid_ishell_item, (void **)&sub_item) == S_OK);
    CHECK(shell_item_path_equals(sub_item, sub, p_co_free));
    si_pil->lpVtbl->Release(si_pil);

    IShellItem *doc_item = NULL;
    CHECK(p_create_from_path(doc, NULL, &k_iid_ishell_item, (void **)&doc_item) == S_OK && doc_item);

    // 2. CShellItemArrayAsCollection_CreateInstance + AddObject + GetClassID + GetAttributes + EnumItems.
    BYTE raw_col[12];
    memset(raw_col, 0xA5, sizeof(raw_col));
    CHECK(p_sia_col(NULL, &k_iid_iobject_collection, (void **)(raw_col + 1)) == S_OK);
    CHECK(raw_col[0] == 0xA5 && raw_col[9] == 0xA5);
    arr_col_iface *col = NULL;
    memcpy(&col, raw_col + 1, sizeof(col));
    CHECK(col != NULL);

    IPersistStream *ps = NULL;
    CHECK(col->lpVtbl->QueryInterface(col, &k_iid_ipersist_stream, (void **)&ps) == S_OK && ps);
    CLSID clsid;
    memset(&clsid, 0, sizeof(clsid));
    CHECK(ps->lpVtbl->GetClassID(ps, &clsid) == S_OK && IsEqualCLSID(&clsid, &k_clsid_shell_item_array));
    CHECK(ps->lpVtbl->IsDirty(ps) == S_FALSE);
    CHECK(ps->lpVtbl->Load(ps, NULL) == E_NOTIMPL);
    CHECK(ps->lpVtbl->Save(ps, NULL, FALSE) == E_NOTIMPL);
    ULARGE_INTEGER sz_max;
    sz_max.QuadPart = 123;
    CHECK(ps->lpVtbl->GetSizeMax(ps, &sz_max) == E_NOTIMPL && sz_max.QuadPart == 0);

    IShellItemArray *sia = NULL;
    CHECK(col->lpVtbl->QueryInterface(col, &k_iid_ishell_item_array, (void **)&sia) == S_OK && sia);
    CHECK(p_sel_state(sia) == 2); // empty -> 2

    CHECK(col->lpVtbl->AddObject(col, (IUnknown *)sub_item) == S_OK);
    CHECK(ps->lpVtbl->GetClassID(ps, &clsid) == S_OK &&
          IsEqualCLSID(&clsid, &k_clsid_shell_item_array_as_collection));
    CHECK(p_sel_state(sia) == 4); // single folder -> 4

    CHECK(col->lpVtbl->AddObject(col, (IUnknown *)doc_item) == S_OK);
    CHECK(p_sel_state(sia) == 5); // multiple -> 5
    CHECK(col->lpVtbl->RemoveObjectAt(col, 0) == E_NOTIMPL);
    CHECK(col->lpVtbl->Clear(col) == E_NOTIMPL);

    DWORD cnt = 0;
    CHECK(sia->lpVtbl->GetCount(sia, &cnt) == S_OK && cnt == 2);
    DWORD attrs = 0;
    CHECK(sia->lpVtbl->GetAttributes(sia, 0, SFGAO_FOLDER, &attrs) == E_INVALIDARG);
    CHECK(sia->lpVtbl->GetAttributes(sia, SIATTRIBFLAGS_AND, SFGAO_FOLDER, &attrs) == S_FALSE &&
          attrs == 0);
    CHECK(sia->lpVtbl->GetAttributes(sia, SIATTRIBFLAGS_OR, SFGAO_FOLDER, &attrs) == S_OK &&
          attrs == SFGAO_FOLDER);

    IEnumShellItems *en = NULL;
    CHECK(sia->lpVtbl->EnumItems(sia, &en) == S_OK && en);
    IShellItem *batch[3] = {NULL, NULL, NULL};
    ULONG fetched = 0;
    CHECK(en->lpVtbl->Next(en, 3, batch, &fetched) == S_FALSE && fetched == 2);
    CHECK(shell_item_path_equals(batch[0], sub, p_co_free));
    CHECK(shell_item_path_equals(batch[1], doc, p_co_free));
    batch[0]->lpVtbl->Release(batch[0]);
    batch[1]->lpVtbl->Release(batch[1]);
    en->lpVtbl->Release(en);

    // 3. CShellItemArray_CreateInstance (single file -> state 3 + BindToHandler BHID_Stream) & CommonParent AddFromArray.
    arr_col_iface *file_col = NULL;
    CHECK(p_sia_create(NULL, &k_iid_iobject_collection, (void **)&file_col) == S_OK && file_col);
    CHECK(file_col->lpVtbl->AddObject(file_col, (IUnknown *)doc_item) == S_OK);
    IShellItemArray *file_sia = NULL;
    CHECK(file_col->lpVtbl->QueryInterface(file_col, &k_iid_ishell_item_array, (void **)&file_sia) == S_OK);
    CHECK(p_sel_state(file_sia) == 3); // single file -> 3
    IStream *fstm = NULL;
    CHECK(file_sia->lpVtbl->BindToHandler(
              file_sia, NULL, &k_bhid_stream, &k_iid_istream, (void **)&fstm) == S_OK && fstm);
    fstm->lpVtbl->Release(fstm);
    file_sia->lpVtbl->Release(file_sia);
    file_col->lpVtbl->Release(file_col);

    arr_col_iface *cp_col = NULL;
    CHECK(p_sia_cp(NULL, &k_iid_iobject_collection, (void **)&cp_col) == S_OK && cp_col);
    CHECK(cp_col->lpVtbl->AddFromArray(cp_col, (IUnknown *)col) == S_OK);
    IPersist *cp_p = NULL;
    CHECK(cp_col->lpVtbl->QueryInterface(cp_col, &k_iid_ipersist, (void **)&cp_p) == S_OK);
    CHECK(cp_p->lpVtbl->GetClassID(cp_p, &clsid) == S_OK &&
          IsEqualCLSID(&clsid, &k_clsid_shell_item_array_common_parent));
    cp_p->lpVtbl->Release(cp_p);
    cp_col->lpVtbl->Release(cp_col);
    sia->lpVtbl->Release(sia);
    ps->lpVtbl->Release(ps);
    col->lpVtbl->Release(col);

    // 4. CShellItemArrayAsVirtualizedObjectArray_CreateInstance + InitializeWithObjectArray with guest IObjectArray/Priv/Devirt.
    guest_oa virt_oa;
    memset(&virt_oa, 0, sizeof(virt_oa));
    virt_oa.lpVtbl = &k_goa_vtbl;
    virt_oa.refs = 1;
    virt_oa.items[0] = (IUnknown *)sub_item;
    virt_oa.items[1] = (IUnknown *)doc_item;
    virt_oa.count = 2;
    virt_oa.has_priv = TRUE;
    virt_oa.estimated = 17;
    virt_oa.devirt_ms = 55;
    virt_oa.priv_sub.lpVtbl = &k_goa_priv_vtbl;
    virt_oa.priv_sub.parent = &virt_oa;
    virt_oa.devirt_sub.lpVtbl = &k_goa_devirt_vtbl;
    virt_oa.devirt_sub.parent = &virt_oa;

    arr_init_iface *vinit = NULL;
    CHECK(p_sia_virt(NULL, &k_iid_ishell_item_array_init, (void **)&vinit) == S_OK && vinit);
    CHECK(vinit->lpVtbl->InitializeWithObjectArray(vinit, folder, (IUnknown *)&virt_oa) == S_OK);
    CHECK(vinit->lpVtbl->InitializeWithObjectArray(vinit, folder, (IUnknown *)&virt_oa) == E_UNEXPECTED);
    arr_col_iface *vcol = NULL;
    CHECK(vinit->lpVtbl->QueryInterface(vinit, &k_iid_iobject_collection, (void **)&vcol) == S_OK);
    CHECK(vcol->lpVtbl->AddObject(vcol, (IUnknown *)doc_item) == E_UNEXPECTED);
    vcol->lpVtbl->Release(vcol);
    IPersist *vp = NULL;
    CHECK(vinit->lpVtbl->QueryInterface(vinit, &k_iid_ipersist, (void **)&vp) == S_OK);
    CHECK(vp->lpVtbl->GetClassID(vp, &clsid) == S_OK &&
          IsEqualCLSID(&clsid, &k_clsid_shell_item_array_as_virt_oa));
    vp->lpVtbl->Release(vp);
    arr_priv_iface *vpriv = NULL;
    CHECK(vinit->lpVtbl->QueryInterface(vinit, &k_iid_iobject_array_priv, (void **)&vpriv) == S_OK);
    UINT est = 0;
    CHECK(vpriv->lpVtbl->GetEstimatedCount(vpriv, &est) == S_OK && est == 17);
    vpriv->lpVtbl->Release(vpriv);
    arr_devirt_iface *vdev = NULL;
    CHECK(vinit->lpVtbl->QueryInterface(vinit, &k_iid_iitem_devirt_priv, (void **)&vdev) == S_OK);
    DWORD dev_ms = 0;
    CHECK(vdev->lpVtbl->GetElapsedFullDevirtualizationTime(vdev, &dev_ms) == S_OK && dev_ms == 55);
    vdev->lpVtbl->Release(vdev);
    vinit->lpVtbl->Release(vinit);
    CHECK(virt_oa.refs == 1);

    // 5. CreateItemArrayFromObjectArray (guest IChildId + guest IItem->BHID_ChildId).
    guest_child_id cid_sub = {&k_gcid_vtbl, 1, c_sub, 0};
    guest_child_id cid_doc = {&k_gcid_vtbl, 1, c_doc, 0};
    guest_iitem iitem_doc = {&k_gi_vtbl, 1, &cid_doc, 0};
    guest_oa src_oa;
    memset(&src_oa, 0, sizeof(src_oa));
    src_oa.lpVtbl = &k_goa_vtbl;
    src_oa.refs = 1;
    src_oa.items[0] = (IUnknown *)&cid_sub;
    src_oa.items[1] = (IUnknown *)&iitem_doc;
    src_oa.count = 2;

    IShellItemArray *oa_arr = NULL;
    CHECK(p_from_oa(folder, (IUnknown *)&src_oa, &k_iid_ishell_item_array, (void **)&oa_arr) == S_OK);
    CHECK(oa_arr != NULL && cid_sub.calls == 1 && cid_doc.calls == 1 && iitem_doc.bind_calls == 1);
    IShellItem *oa0 = NULL, *oa1 = NULL;
    CHECK(oa_arr->lpVtbl->GetItemAt(oa_arr, 0, &oa0) == S_OK && shell_item_path_equals(oa0, sub, p_co_free));
    CHECK(oa_arr->lpVtbl->GetItemAt(oa_arr, 1, &oa1) == S_OK && shell_item_path_equals(oa1, doc, p_co_free));
    oa0->lpVtbl->Release(oa0);
    oa1->lpVtbl->Release(oa1);
    oa_arr->lpVtbl->Release(oa_arr);
    CHECK(src_oa.refs == 1 && cid_sub.refs == 1 && cid_doc.refs == 1 && iitem_doc.refs == 1);

    guest_oa empty_oa;
    memset(&empty_oa, 0, sizeof(empty_oa));
    empty_oa.lpVtbl = &k_goa_vtbl;
    empty_oa.refs = 1;
    void *neg_out = (void *)(UINT_PTR)1;
    CHECK(p_from_oa(folder, (IUnknown *)&empty_oa, &k_iid_ishell_item_array, &neg_out) == E_FAIL &&
          neg_out == NULL);
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_from_oa(NULL, (IUnknown *)&src_oa, &k_iid_ishell_item_array, &neg_out) == E_INVALIDARG &&
          neg_out == NULL);

    // 6. CreateItemArrayFromItemStore (guest IItemKeyArray + guest IItemStore slot 8 GetItem).
    guest_key_array gka;
    memset(&gka, 0, sizeof(gka));
    gka.lpVtbl = &k_gka_vtbl;
    gka.refs = 1;
    gka.count = 2;
    gka.keys[0].a = 101; gka.keys[0].b = 1;
    gka.keys[1].a = 202; gka.keys[1].b = 2;

    guest_item_store gis;
    memset(&gis, 0, sizeof(gis));
    gis.lpVtbl = &k_gis_vtbl;
    gis.refs = 1;
    gis.count = 2;
    gis.keys[0] = gka.keys[0]; gis.children[0] = &cid_sub;
    gis.keys[1] = gka.keys[1]; gis.children[1] = &cid_doc;

    BYTE raw_store_arr[12];
    memset(raw_store_arr, 0xCC, sizeof(raw_store_arr));
    CHECK(p_from_store(
              0, folder, (IUnknown *)&gis, (IUnknown *)&gka,
              &k_iid_ishell_item_array, (void **)(raw_store_arr + 1)) == S_OK);
    CHECK(raw_store_arr[0] == 0xCC && raw_store_arr[9] == 0xCC);
    IShellItemArray *st_arr = NULL;
    memcpy(&st_arr, raw_store_arr + 1, sizeof(st_arr));
    CHECK(st_arr != NULL && gis.get_calls == 2);
    IShellItem *st0 = NULL, *st1 = NULL;
    CHECK(st_arr->lpVtbl->GetItemAt(st_arr, 0, &st0) == S_OK && shell_item_path_equals(st0, sub, p_co_free));
    CHECK(st_arr->lpVtbl->GetItemAt(st_arr, 1, &st1) == S_OK && shell_item_path_equals(st1, doc, p_co_free));
    st0->lpVtbl->Release(st0);
    st1->lpVtbl->Release(st1);
    st_arr->lpVtbl->Release(st_arr);
    CHECK(gka.refs == 1 && gis.refs == 1 && cid_sub.refs == 1 && cid_doc.refs == 1);

    guest_key_array empty_ka;
    memset(&empty_ka, 0, sizeof(empty_ka));
    empty_ka.lpVtbl = &k_gka_vtbl;
    empty_ka.refs = 1;
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_from_store(0, folder, (IUnknown *)&gis, (IUnknown *)&empty_ka,
                       &k_iid_ishell_item_array, &neg_out) == E_FAIL && neg_out == NULL);

    // 7. CFreeThreadedItemContainer_CreateInstance: uninit checks, Initialize, GetIDList, GetShellItem, GetShellFolder, IMarshal.
    ftc_iface *ftc = NULL;
    CHECK(p_ftc_create(NULL, &k_iid_ifree_threaded_container, (void **)&ftc) == S_OK && ftc);
    init_item_iface *ftc_init = NULL;
    IPersistIDList *ftc_pil = NULL;
    CHECK(ftc->lpVtbl->QueryInterface(ftc, &k_iid_iinitialize_with_item, (void **)&ftc_init) == S_OK);
    CHECK(ftc->lpVtbl->QueryInterface(ftc, &k_iid_ipersist_idlist, (void **)&ftc_pil) == S_OK);
    CHECK(ftc_pil->lpVtbl->GetClassID(ftc_pil, &clsid) == S_OK &&
          IsEqualCLSID(&clsid, &k_clsid_free_threaded_container));
    CHECK(ftc_pil->lpVtbl->SetIDList(ftc_pil, sub_pidl) == E_NOTIMPL);
    PIDLIST_ABSOLUTE bad_pidl = (PIDLIST_ABSOLUTE)(UINT_PTR)1;
    CHECK(ftc_pil->lpVtbl->GetIDList(ftc_pil, &bad_pidl) == E_INVALIDARG && bad_pidl == NULL);
    CHECK(ftc->lpVtbl->GetShellItem(ftc, &k_iid_ishell_item, &neg_out) == E_INVALIDARG);

    CHECK(ftc_init->lpVtbl->Initialize(ftc_init, sub_item, 0) == S_OK);
    PIDLIST_ABSOLUTE ftc_pidl = NULL;
    CHECK(ftc_pil->lpVtbl->GetIDList(ftc_pil, &ftc_pidl) == S_OK && ftc_pidl);
    CHECK(p_il_is_equal(ftc_pidl, sub_pidl));
    p_il_free(ftc_pidl);

    IShellItem *ftc_si = NULL;
    CHECK(ftc->lpVtbl->GetShellItem(ftc, &k_iid_ishell_item2, (void **)&ftc_si) == S_OK && ftc_si);
    CHECK(shell_item_path_equals(ftc_si, sub, p_co_free));
    ftc_si->lpVtbl->Release(ftc_si);

    IShellFolder *ftc_sf = NULL;
    CHECK(ftc->lpVtbl->GetShellFolder(ftc, &k_iid_ishell_folder, (void **)&ftc_sf) == S_OK && ftc_sf);
    ftc_sf->lpVtbl->Release(ftc_sf);

    IMarshal *ftc_marshal = NULL;
    CHECK(ftc->lpVtbl->QueryInterface(ftc, &k_iid_imarshal, (void **)&ftc_marshal) == S_OK && ftc_marshal);
    IStream *mstm = NULL;
    CHECK(p_create_stream(NULL, TRUE, &mstm) == S_OK && mstm);
    CHECK(ftc_marshal->lpVtbl->MarshalInterface(
              ftc_marshal, mstm, &k_iid_ifree_threaded_container, ftc, MSHCTX_INPROC, NULL,
              MSHLFLAGS_NORMAL) == S_OK);
    LARGE_INTEGER zero_li;
    zero_li.QuadPart = 0;
    CHECK(mstm->lpVtbl->Seek(mstm, zero_li, STREAM_SEEK_SET, NULL) == S_OK);
    ftc_iface *ftc_unm = NULL;
    CHECK(ftc_marshal->lpVtbl->UnmarshalInterface(
              ftc_marshal, mstm, &k_iid_ifree_threaded_container, (void **)&ftc_unm) == S_OK);
    CHECK(ftc_unm == ftc);
    ftc_unm->lpVtbl->Release(ftc_unm);
    mstm->lpVtbl->Release(mstm);
    ftc_marshal->lpVtbl->Release(ftc_marshal);
    ftc_pil->lpVtbl->Release(ftc_pil);
    ftc_init->lpVtbl->Release(ftc_init);

    // 8. EnumShellItemsFromEnumFullIdList (guest IEnumFullIDList + IObjectWithSite + error rollback).
    guest_full_enum gfe;
    memset(&gfe, 0, sizeof(gfe));
    gfe.lpVtbl = &k_gfe_vtbl;
    gfe.refs = 1;
    gfe.pidls[0] = sub_pidl;
    gfe.pidls[1] = doc_pidl;
    gfe.count = 2;
    gfe.fail_at = -1;
    gfe.il_clone = p_il_clone;

    IEnumShellItems *enum_si = NULL;
    CHECK(p_enum_full((IUnknown *)&gfe, &enum_si) == S_OK && enum_si);
    IShellItem *epair[2] = {NULL, NULL};
    ULONG egot = 0;
    CHECK(enum_si->lpVtbl->Next(enum_si, 2, epair, NULL) == E_INVALIDARG);
    CHECK(enum_si->lpVtbl->Next(enum_si, 2, epair, &egot) == S_OK && egot == 2);
    CHECK(shell_item_path_equals(epair[0], sub, p_co_free));
    CHECK(shell_item_path_equals(epair[1], doc, p_co_free));
    epair[0]->lpVtbl->Release(epair[0]);
    epair[1]->lpVtbl->Release(epair[1]);
    CHECK(enum_si->lpVtbl->Reset(enum_si) == S_OK);
    CHECK(enum_si->lpVtbl->Skip(enum_si, 1) == S_OK);
    IShellItem *esecond = NULL;
    CHECK(enum_si->lpVtbl->Next(enum_si, 1, &esecond, NULL) == S_OK && esecond);
    CHECK(shell_item_path_equals(esecond, doc, p_co_free));
    esecond->lpVtbl->Release(esecond);
    IEnumShellItems *eclone = (IEnumShellItems *)(UINT_PTR)1;
    CHECK(enum_si->lpVtbl->Clone(enum_si, &eclone) == E_NOTIMPL && eclone == NULL);

    IObjectWithSite *ows = NULL;
    CHECK(enum_si->lpVtbl->QueryInterface(enum_si, &k_iid_iobject_with_site, (void **)&ows) == S_OK);
    CHECK(ows->lpVtbl->SetSite(ows, (IUnknown *)ftc) == S_OK);
    ftc_iface *got_site = NULL;
    CHECK(ows->lpVtbl->GetSite(ows, &k_iid_ifree_threaded_container, (void **)&got_site) == S_OK);
    CHECK(got_site == ftc);
    got_site->lpVtbl->Release(got_site);
    ows->lpVtbl->Release(ows);
    enum_si->lpVtbl->Release(enum_si);
    CHECK(gfe.refs == 1);

    // Mid-batch failure rollback check.
    guest_full_enum gfe_fail = gfe;
    gfe_fail.pos = 0;
    gfe_fail.fail_at = 1;
    IEnumShellItems *enum_fail = NULL;
    CHECK(p_enum_full((IUnknown *)&gfe_fail, &enum_fail) == S_OK && enum_fail);
    IShellItem *fpair[2] = {(IShellItem *)(UINT_PTR)1, (IShellItem *)(UINT_PTR)1};
    ULONG fgot = 77;
    CHECK(enum_fail->lpVtbl->Next(enum_fail, 2, fpair, &fgot) == E_FAIL);
    CHECK(fgot == 0 && fpair[0] == NULL && fpair[1] == NULL);
    enum_fail->lpVtbl->Release(enum_fail);
    CHECK(gfe_fail.refs == 1);

    // 9. GetSelectionStateFromItemArray edge cases via guest IShellItemArray.
    CHECK(p_sel_state(NULL) == 2);
    guest_sel_array zip_sel = {&k_gsa_vtbl, 1, 1, SFGAO_FOLDER | SFGAO_STREAM, FALSE};
    CHECK(p_sel_state((IShellItemArray *)&zip_sel) == 3 && zip_sel.refs == 1);
    guest_sel_array err_sel = {&k_gsa_vtbl, 1, 1, SFGAO_FOLDER, TRUE};
    CHECK(p_sel_state((IShellItemArray *)&err_sel) == 2 && err_sel.refs == 1);

    // Negative constructor checks.
    CHECK(p_sia_create(NULL, &k_iid_ishell_item_array, NULL) == E_POINTER);
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_sia_create(NULL, &k_iid_bogus, &neg_out) == E_NOINTERFACE && neg_out == NULL);
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_ftc_create(NULL, &k_iid_bogus, &neg_out) == E_NOINTERFACE && neg_out == NULL);
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_enum_full(NULL, (IEnumShellItems **)&neg_out) == E_INVALIDARG && neg_out == NULL);

    ftc->lpVtbl->Release(ftc);
    doc_item->lpVtbl->Release(doc_item);
    sub_item->lpVtbl->Release(sub_item);
    folder->lpVtbl->Release(folder);
    p_il_free(doc_pidl);
    p_il_free(sub_pidl);
    p_il_free(root_pidl);

    CHECK(DeleteFileW(doc) && RemoveDirectoryW(sub) && RemoveDirectoryW(root));
    puts("PASS zero_storage_arrays");
    return 0;
}
