// Dynamic Win64 guest checks for windows.storage.dll property-store, info-tip,
// and related-item exports: CreateVolatilePropertyStore,
// CreateExtrinsicPropertyStore (+ #943), #243 (SHGetPropertyStoreFromIDList),
// #264 (CreateInfoTipFromItem2), #781 (SHApplyPropertiesToItem),
// #788 (SHCreateRelatedItemFromIDList), #789 (SHCreateRelatedItemWithParent),
// and #791 (SHCreateRelatedItem).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define HR_UNEXPECTED           ((HRESULT)0x8000FFFFL)
#define HR_STG_ACCESSDENIED     ((HRESULT)0x80030005L)
#define HR_ALREADY_INITIALIZED  ((HRESULT)0x800704DFL)
#define HR_COPYENGINE_S_RETRY   ((HRESULT)0x00270004L)

#define GPS_DEFAULT_VAL         0u
#define GPS_READWRITE_VAL       2u
#define PKA_SET_VAL             0
#define QITIPF_SINGLELINE_VAL   0x10u
#define SIGDN_FILESYSPATH_VAL   0x80058000u

#define VT_EMPTY_VAL            0u
#define VT_BSTR_VAL             8u
#define VT_UI4_VAL              19u
#define VT_UI8_VAL              21u
#define VT_VECTOR_VAL           0x1000u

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
        struct {
            ULONG cElems;
            ULONG pad;
            void *pElems;
        } vec;
    } u;
} raw_pv;

typedef struct {
    void **vt;
} com_iface;

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iagile = {
    0x94EA2B94u, 0xE9CCu, 0x49E0u, {0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90}};
static const GUID k_iid_ipropstore = {
    0x886D8EEBu, 0x8CF2u, 0x4446u, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}};
static const GUID k_iid_inamed_propstore = {
    0x71604B0Fu, 0x97B0u, 0x4764u, {0x85, 0x77, 0x2F, 0x13, 0xE9, 0x8A, 0x14, 0x22}};
static const GUID k_iid_iinit_file = {
    0xB7D14566u, 0x0509u, 0x4CCEu, {0xA7, 0x1F, 0x0A, 0x55, 0x42, 0x33, 0xBD, 0x9B}};
static const GUID k_iid_iprop_change_array = {
    0x380F5CADu, 0x1B5Eu, 0x42F2u, {0x80, 0x5D, 0x63, 0x7F, 0xD3, 0x92, 0xD3, 0x1E}};
static const GUID k_iid_ishell_folder = {
    0x000214E6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishell_folder2 = {
    0x93F2F68Cu, 0x1D1Bu, 0x11D3u, {0xA3, 0x0E, 0x00, 0xC0, 0x4F, 0x79, 0xAB, 0xD1}};
static const GUID k_iid_ishell_item = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ishell_item2 = {
    0x7E9FB0D3u, 0x919Fu, 0x4307u, {0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93}};
static const GUID k_iid_iquery_info = {
    0x00021500u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_icustomize_tip = {
    0xDA22171Fu, 0x70B4u, 0x43DBu, {0xB3, 0x8F, 0x29, 0x67, 0x41, 0xD1, 0x49, 0x4C}};
static const GUID k_iid_iparent_and_item = {
    0xB3A4B685u, 0xB685u, 0x4805u, {0x99, 0xD9, 0x5D, 0xEA, 0xD2, 0x87, 0x32, 0x36}};
static const GUID k_iid_irelated_item = {
    0xA73CE67Au, 0x8AB1u, 0x44F1u, {0x8D, 0x43, 0xD2, 0xFC, 0xBF, 0x6B, 0x1C, 0xD0}};
static const GUID k_iid_itransfer_medium = {
    0x7D903FCAu, 0xD6F9u, 0x4810u, {0x83, 0x32, 0x94, 0x6C, 0x01, 0x77, 0xE2, 0x47}};
static const GUID k_iid_idisplay_item = {
    0x240A7174u, 0xD653u, 0x4A1Du, {0xA6, 0xD3, 0xD4, 0x94, 0x3C, 0xFB, 0xFE, 0x3D}};
static const GUID k_iid_icurrent_item = {
    0x77F295D5u, 0x2D6Fu, 0x4E19u, {0xB8, 0xAE, 0x32, 0x2F, 0x3E, 0x72, 0x1A, 0xB5}};
static const GUID k_iid_iidentity_name = {
    0xC6FD5997u, 0x9F6Bu, 0x4888u, {0x87, 0x03, 0x94, 0xE8, 0x0E, 0x8C, 0xDE, 0x3F}};
static const GUID k_bhid_sfobject = {
    0x3981E224u, 0xF559u, 0x11D3u, {0x8E, 0x3A, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};

static const raw_pkey k_pkey_item_name_display = {
    {0xB725F130u, 0x47EFu, 0x101Au, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}}, 10u};
static const raw_pkey k_pkey_title = {
    {0xF29F85E0u, 0x4FF9u, 0x1068u, {0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9}}, 2u};
static const raw_pkey k_pkey_custom = {
    {0x77777777u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x44, 0x44}}, 42u};
static const raw_pkey k_pkey_volatile_progress = {
    {0xE77E90DFu, 0x6271u, 0x4F5Bu, {0x83, 0x4F, 0x2D, 0xD1, 0xF2, 0x45, 0xDD, 0xA4}}, 4u};
static const raw_pkey k_pkey_volatile_status = {
    {0xFCEFF153u, 0xE839u, 0x4CF3u, {0xA9, 0xE7, 0xEA, 0x22, 0x83, 0x20, 0x94, 0xB8}}, 103u};

// Target export function pointers.
typedef HRESULT (WINAPI *pfn_create_store)(const GUID *, void **);
typedef HRESULT (WINAPI *pfn_get_store_from_idlist)(const void *, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_create_infotip2)(
    void *, const void *, const raw_pkey *, LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_apply_props)(void *, void *, void *, void **);
typedef HRESULT (WINAPI *pfn_related_from_idlist)(const void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_related_with_parent)(void *, const void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_related_item)(void *, const GUID *, void **);

// Support API function pointers.
typedef HRESULT (WINAPI *pfn_co_init_ex)(void *, DWORD);
typedef void    (WINAPI *pfn_co_uninit)(void);
typedef void    (WINAPI *pfn_co_free)(void *);
typedef HRESULT (WINAPI *pfn_pv_clear)(raw_pv *);
typedef LPWSTR  (WINAPI *pfn_sys_alloc_str)(LPCWSTR);
typedef HRESULT (WINAPI *pfn_sh_il_from_path)(LPCWSTR, void **, DWORD *);
typedef void    (WINAPI *pfn_il_free)(void *);
typedef BOOL    (WINAPI *pfn_il_is_equal)(const void *, const void *);
typedef HRESULT (WINAPI *pfn_sh_bind_to_parent)(
    const void *, const GUID *, void **, const void **);
typedef HRESULT (WINAPI *pfn_ps_create_mem_store)(const GUID *, void **);
typedef HRESULT (WINAPI *pfn_ps_create_change_array)(
    const raw_pkey *, const INT *, const raw_pv *, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_pv_to_str_alloc)(const raw_pv *, LPWSTR *);

// COM call helpers.
typedef HRESULT (WINAPI *m_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *m_addref)(void *);
typedef ULONG   (WINAPI *m_release)(void *);
typedef HRESULT (WINAPI *m_ps_get_count)(void *, DWORD *);
typedef HRESULT (WINAPI *m_ps_get_at)(void *, DWORD, raw_pkey *);
typedef HRESULT (WINAPI *m_ps_get_val)(void *, const raw_pkey *, raw_pv *);
typedef HRESULT (WINAPI *m_ps_set_val)(void *, const raw_pkey *, const raw_pv *);
typedef HRESULT (WINAPI *m_ps_commit)(void *);
typedef HRESULT (WINAPI *m_init_file)(void *, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *m_rel_get_idlist)(void *, void **);
typedef HRESULT (WINAPI *m_rel_get_item)(void *, void **);
typedef HRESULT (WINAPI *m_item_get_name)(void *, DWORD, LPWSTR *);
typedef HRESULT (WINAPI *m_qi_get_tip)(void *, DWORD, LPWSTR *);
typedef HRESULT (WINAPI *m_qi_get_flags)(void *, DWORD *);
typedef HRESULT (WINAPI *m_cust_set_str)(void *, LPCWSTR);
typedef HRESULT (WINAPI *m_pai_get)(void *, void **, void **, void **);

static HRESULT call_qi(void *p, const GUID *iid, void **out) {
    return ((m_qi)((com_iface *)p)->vt[0])(p, iid, out);
}
static ULONG call_release(void *p) {
    return ((m_release)((com_iface *)p)->vt[2])(p);
}

static BOOL guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static pfn_sys_alloc_str g_sys_alloc_str = NULL;

// ---------------------------------------------------------------------------
// Guest COM object: ITransferMediumItem + IShellItem for #791 delegation test
// ---------------------------------------------------------------------------
typedef struct {
    void **vt;
    LONG refs;
    void *target_item;
    int get_item_calls;
} guest_medium_item;

static HRESULT WINAPI gm_qi(void *self, const GUID *iid, void **out) {
    guest_medium_item *m = (guest_medium_item *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_irelated_item) ||
        guid_eq(iid, &k_iid_itransfer_medium)) {
        InterlockedIncrement(&m->refs);
        *out = m;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gm_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_medium_item *)self)->refs);
}
static ULONG WINAPI gm_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_medium_item *)self)->refs);
}
static HRESULT WINAPI gm_get_idlist(void *self, void **ppidl) {
    (void)self;
    if (ppidl) *ppidl = NULL;
    return E_NOTIMPL;
}
static HRESULT WINAPI gm_get_item(void *self, void **ppsi) {
    guest_medium_item *m = (guest_medium_item *)self;
    if (!ppsi) return E_POINTER;
    m->get_item_calls++;
    return call_qi(m->target_item, &k_iid_ishell_item, ppsi);
}
static void *g_gm_vt[5] = {
    (void *)gm_qi, (void *)gm_addref, (void *)gm_release,
    (void *)gm_get_idlist, (void *)gm_get_item
};

typedef struct {
    void **vt;
    LONG refs;
    guest_medium_item *medium;
    int bind_calls;
} guest_bind_item;

static HRESULT WINAPI gbi_qi(void *self, const GUID *iid, void **out) {
    guest_bind_item *b = (guest_bind_item *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_ishell_item)) {
        InterlockedIncrement(&b->refs);
        *out = b;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gbi_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_bind_item *)self)->refs);
}
static ULONG WINAPI gbi_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_bind_item *)self)->refs);
}
static HRESULT WINAPI gbi_bind(
    void *self, void *pbc, const GUID *bhid, const GUID *riid, void **ppv) {
    guest_bind_item *b = (guest_bind_item *)self;
    (void)pbc;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    b->bind_calls++;
    if (guid_eq(bhid, &k_bhid_sfobject) && guid_eq(riid, &k_iid_itransfer_medium)) {
        return gm_qi(b->medium, riid, ppv);
    }
    return E_NOINTERFACE;
}
static HRESULT WINAPI gbi_notimpl(void *self) { (void)self; return E_NOTIMPL; }
static void *g_gbi_vt[8] = {
    (void *)gbi_qi, (void *)gbi_addref, (void *)gbi_release,
    (void *)gbi_bind, (void *)gbi_notimpl, (void *)gbi_notimpl,
    (void *)gbi_notimpl, (void *)gbi_notimpl
};

// ---------------------------------------------------------------------------
// Guest COM object: IShellFolder2 for #264 pszPropList == NULL fallback
// ---------------------------------------------------------------------------
typedef struct {
    void **vt;
    LONG refs;
    LPCWSTR tip_text;
    int details_calls;
} guest_sf2;

static HRESULT WINAPI gsf2_qi(void *self, const GUID *iid, void **out) {
    guest_sf2 *f = (guest_sf2 *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_ishell_folder) ||
        guid_eq(iid, &k_iid_ishell_folder2)) {
        InterlockedIncrement(&f->refs);
        *out = f;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gsf2_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_sf2 *)self)->refs);
}
static ULONG WINAPI gsf2_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_sf2 *)self)->refs);
}
static HRESULT WINAPI gsf2_notimpl(void *self) { (void)self; return E_NOTIMPL; }
static HRESULT WINAPI gsf2_get_details_ex(
    void *self, const void *pidl, const raw_pkey *pkey, raw_pv *pvar) {
    guest_sf2 *f = (guest_sf2 *)self;
    (void)pidl; (void)pkey;
    if (!pvar) return E_POINTER;
    memset(pvar, 0, sizeof(*pvar));
    f->details_calls++;
    pvar->vt = VT_BSTR_VAL;
    pvar->u.ptrVal = g_sys_alloc_str(f->tip_text);
    return pvar->u.ptrVal ? S_OK : E_OUTOFMEMORY;
}
static void *g_gsf2_vt[18] = {
    (void *)gsf2_qi, (void *)gsf2_addref, (void *)gsf2_release,
    (void *)gsf2_notimpl, (void *)gsf2_notimpl, (void *)gsf2_notimpl,
    (void *)gsf2_notimpl, (void *)gsf2_notimpl, (void *)gsf2_notimpl,
    (void *)gsf2_notimpl, (void *)gsf2_notimpl, (void *)gsf2_notimpl,
    (void *)gsf2_notimpl, (void *)gsf2_notimpl, (void *)gsf2_notimpl,
    (void *)gsf2_notimpl, (void *)gsf2_notimpl, (void *)gsf2_get_details_ex
};

// ---------------------------------------------------------------------------
// Guest COM objects for #781: IShellItem2 + flaky IPropertyStore + ITransferAdviseSink
// ---------------------------------------------------------------------------
typedef struct {
    void **vt;
    LONG refs;
    void *inner_store;
    int set_calls;
    BOOL fail_first_set;
    BOOL fail_commit;
} guest_flaky_store;

static HRESULT WINAPI gfs_qi(void *self, const GUID *iid, void **out) {
    guest_flaky_store *s = (guest_flaky_store *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_ipropstore)) {
        InterlockedIncrement(&s->refs);
        *out = s;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gfs_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_flaky_store *)self)->refs);
}
static ULONG WINAPI gfs_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_flaky_store *)self)->refs);
}
static HRESULT WINAPI gfs_get_count(void *self, DWORD *c) {
    guest_flaky_store *s = (guest_flaky_store *)self;
    return ((m_ps_get_count)((com_iface *)s->inner_store)->vt[3])(s->inner_store, c);
}
static HRESULT WINAPI gfs_get_at(void *self, DWORD i, raw_pkey *k) {
    guest_flaky_store *s = (guest_flaky_store *)self;
    return ((m_ps_get_at)((com_iface *)s->inner_store)->vt[4])(s->inner_store, i, k);
}
static HRESULT WINAPI gfs_get_val(void *self, const raw_pkey *k, raw_pv *v) {
    guest_flaky_store *s = (guest_flaky_store *)self;
    return ((m_ps_get_val)((com_iface *)s->inner_store)->vt[5])(s->inner_store, k, v);
}
static HRESULT WINAPI gfs_set_val(void *self, const raw_pkey *k, const raw_pv *v) {
    guest_flaky_store *s = (guest_flaky_store *)self;
    s->set_calls++;
    if (s->fail_first_set && s->set_calls == 1) {
        return E_FAIL;
    }
    return ((m_ps_set_val)((com_iface *)s->inner_store)->vt[6])(s->inner_store, k, v);
}
static HRESULT WINAPI gfs_commit(void *self) {
    guest_flaky_store *s = (guest_flaky_store *)self;
    return s->fail_commit ? HR_STG_ACCESSDENIED : S_OK;
}
static void *g_gfs_vt[8] = {
    (void *)gfs_qi, (void *)gfs_addref, (void *)gfs_release,
    (void *)gfs_get_count, (void *)gfs_get_at, (void *)gfs_get_val,
    (void *)gfs_set_val, (void *)gfs_commit
};

typedef struct {
    void **vt;
    LONG refs;
    void *store;
} guest_item2;

static HRESULT WINAPI gi2_qi(void *self, const GUID *iid, void **out) {
    guest_item2 *it = (guest_item2 *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_ishell_item) ||
        guid_eq(iid, &k_iid_ishell_item2)) {
        InterlockedIncrement(&it->refs);
        *out = it;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gi2_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_item2 *)self)->refs);
}
static ULONG WINAPI gi2_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_item2 *)self)->refs);
}
static HRESULT WINAPI gi2_notimpl(void *self) { (void)self; return E_NOTIMPL; }
static HRESULT WINAPI gi2_get_store_keys(
    void *self, const raw_pkey *keys, UINT count, DWORD flags, const GUID *riid, void **ppv) {
    guest_item2 *it = (guest_item2 *)self;
    (void)keys; (void)count;
    if ((flags & GPS_READWRITE_VAL) == 0) return E_INVALIDARG;
    return call_qi(it->store, riid, ppv);
}
static void *g_gi2_vt[12] = {
    (void *)gi2_qi, (void *)gi2_addref, (void *)gi2_release,
    (void *)gi2_notimpl, (void *)gi2_notimpl, (void *)gi2_notimpl,
    (void *)gi2_notimpl, (void *)gi2_notimpl, (void *)gi2_notimpl,
    (void *)gi2_notimpl, (void *)gi2_get_store_keys, (void *)gi2_notimpl
};

typedef struct {
    void **vt;
    LONG refs;
    int prop_fail_calls;
    int file_fail_calls;
} guest_sink;

static HRESULT WINAPI gs_qi(void *self, const GUID *iid, void **out) {
    guest_sink *s = (guest_sink *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &k_iid_iunknown)) {
        InterlockedIncrement(&s->refs);
        *out = s;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gs_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((guest_sink *)self)->refs);
}
static ULONG WINAPI gs_release(void *self) {
    return (ULONG)InterlockedDecrement(&((guest_sink *)self)->refs);
}
static HRESULT WINAPI gs_noop(void *self) { (void)self; return S_OK; }
static HRESULT WINAPI gs_file_fail(
    void *self, void *psi, LPCWSTR item, HRESULT hr, LPWSTR rename, ULONG cch) {
    guest_sink *s = (guest_sink *)self;
    (void)psi; (void)item; (void)rename; (void)cch;
    s->file_fail_calls++;
    return hr;
}
static HRESULT WINAPI gs_prop_fail(
    void *self, void *psi, const raw_pkey *pkey, HRESULT hr) {
    guest_sink *s = (guest_sink *)self;
    (void)psi; (void)pkey; (void)hr;
    s->prop_fail_calls++;
    return (s->prop_fail_calls == 1) ? HR_COPYENGINE_S_RETRY : E_FAIL;
}
static void *g_gs_vt[10] = {
    (void *)gs_qi, (void *)gs_addref, (void *)gs_release,
    (void *)gs_noop, (void *)gs_noop, (void *)gs_noop, (void *)gs_noop,
    (void *)gs_file_fail, (void *)gs_noop, (void *)gs_prop_fail
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE mod = LoadLibraryW(L"windows.storage.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE oleaut = LoadLibraryW(L"oleaut32.dll");
    HMODULE propsys = LoadLibraryW(L"propsys.dll");
    CHECK(mod && ole32 && oleaut && propsys);
    CHECK(is_port_builtin(mod));

    // Resolve all 8 target exports and verify ordinal-only visibility.
    pfn_create_store p_create_volatile =
        (pfn_create_store)(void *)GetProcAddress(mod, "CreateVolatilePropertyStore");
    pfn_create_store p_create_extrinsic =
        (pfn_create_store)(void *)GetProcAddress(mod, "CreateExtrinsicPropertyStore");
    pfn_create_store p_create_extrinsic_ord =
        (pfn_create_store)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(943));
    pfn_get_store_from_idlist p_ord243 =
        (pfn_get_store_from_idlist)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(243));
    pfn_create_infotip2 p_ord264 =
        (pfn_create_infotip2)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(264));
    pfn_apply_props p_ord781 =
        (pfn_apply_props)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(781));
    pfn_related_from_idlist p_ord788 =
        (pfn_related_from_idlist)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(788));
    pfn_related_with_parent p_ord789 =
        (pfn_related_with_parent)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(789));
    pfn_related_item p_ord791 =
        (pfn_related_item)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(791));

    CHECK(p_create_volatile && p_create_extrinsic && p_create_extrinsic_ord);
    CHECK(p_ord243 && p_ord264 && p_ord781 && p_ord788 && p_ord789 && p_ord791);
    CHECK(!GetProcAddress(mod, "#243") && !GetProcAddress(mod, "#264"));
    CHECK(!GetProcAddress(mod, "#781") && !GetProcAddress(mod, "#788"));
    CHECK(!GetProcAddress(mod, "#789") && !GetProcAddress(mod, "#791"));

    // Resolve supporting guest providers.
    pfn_co_init_ex p_co_init = (pfn_co_init_ex)(void *)GetProcAddress(ole32, "CoInitializeEx");
    pfn_co_uninit p_co_uninit = (pfn_co_uninit)(void *)GetProcAddress(ole32, "CoUninitialize");
    pfn_co_free p_co_free = (pfn_co_free)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    pfn_pv_clear p_pv_clear = (pfn_pv_clear)(void *)GetProcAddress(ole32, "PropVariantClear");
    g_sys_alloc_str = (pfn_sys_alloc_str)(void *)GetProcAddress(oleaut, "SysAllocString");
    pfn_sh_il_from_path p_il_from_path =
        (pfn_sh_il_from_path)(void *)GetProcAddress(mod, "SHILCreateFromPath");
    pfn_il_free p_il_free = (pfn_il_free)(void *)GetProcAddress(mod, "ILFree");
    pfn_il_is_equal p_il_is_equal = (pfn_il_is_equal)(void *)GetProcAddress(mod, "ILIsEqual");
    pfn_sh_bind_to_parent p_bind_parent =
        (pfn_sh_bind_to_parent)(void *)GetProcAddress(mod, "SHBindToParent");
    pfn_ps_create_mem_store p_mem_store =
        (pfn_ps_create_mem_store)(void *)GetProcAddress(propsys, "PSCreateMemoryPropertyStore");
    pfn_ps_create_change_array p_change_array =
        (pfn_ps_create_change_array)(void *)GetProcAddress(propsys, "PSCreatePropertyChangeArray");
    pfn_pv_to_str_alloc p_pv_to_str =
        (pfn_pv_to_str_alloc)(void *)GetProcAddress(propsys, "PropVariantToStringAlloc");
    CHECK(p_co_init && p_co_uninit && p_co_free && p_pv_clear && g_sys_alloc_str);
    CHECK(p_il_from_path && p_il_free && p_il_is_equal && p_bind_parent);
    CHECK(p_mem_store && p_change_array && p_pv_to_str);

    CHECK(p_co_init(NULL, 0) >= 0);

    // Prepare isolated temp directory & file.
    WCHAR temp[MAX_PATH], root[MAX_PATH], doc[MAX_PATH];
    DWORD tn = GetTempPathW(MAX_PATH, temp);
    CHECK(tn > 0 && tn < MAX_PATH - 64 && GetTempFileNameW(temp, L"wsp", 0, root));
    CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));
    wcscpy(doc, root);
    wcscat(doc, L"\\report.txt");
    HANDLE hf = CreateFileW(doc, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(hf, "storage-properties", 18, &written, NULL) && written == 18);
    CloseHandle(hf);

    void *doc_pidl = NULL;
    DWORD attrs = 0;
    CHECK(p_il_from_path(doc, &doc_pidl, &attrs) == S_OK && doc_pidl != NULL);

    // 1. #243 SHGetPropertyStoreFromIDList (unaligned out + property read + negative checks).
    BYTE raw_out[12];
    memset(raw_out, 0x5A, sizeof(raw_out));
    CHECK(p_ord243(doc_pidl, GPS_DEFAULT_VAL, &k_iid_ipropstore, (void **)(raw_out + 1)) == S_OK);
    CHECK(raw_out[0] == 0x5A && raw_out[9] == 0x5A);
    void *item_store = NULL;
    memcpy(&item_store, raw_out + 1, sizeof(item_store));
    CHECK(item_store != NULL);

    raw_pv pv_name;
    memset(&pv_name, 0, sizeof(pv_name));
    CHECK(((m_ps_get_val)((com_iface *)item_store)->vt[5])(
              item_store, &k_pkey_item_name_display, &pv_name) == S_OK);
    LPWSTR name_str = NULL;
    CHECK(p_pv_to_str(&pv_name, &name_str) == S_OK && name_str != NULL);
    CHECK(_wcsicmp(name_str, L"report.txt") == 0);
    p_co_free(name_str);
    p_pv_clear(&pv_name);
    call_release(item_store);

    void *neg = (void *)(UINT_PTR)1;
    CHECK(p_ord243(doc_pidl, GPS_DEFAULT_VAL, &k_iid_ipropstore, NULL) == E_POINTER);
    CHECK(p_ord243(doc_pidl, GPS_DEFAULT_VAL, NULL, &neg) == E_POINTER && neg == NULL);
    neg = (void *)(UINT_PTR)1;
    CHECK(p_ord243(NULL, GPS_DEFAULT_VAL, &k_iid_ipropstore, &neg) == E_INVALIDARG && neg == NULL);

    // 2. #788, #789, #791 SHCreateRelatedItem*.
    void *rel1 = NULL;
    CHECK(p_ord788(doc_pidl, &k_iid_idisplay_item, &rel1) == S_OK && rel1 != NULL);
    void *rel_base = NULL;
    CHECK(call_qi(rel1, &k_iid_irelated_item, &rel_base) == S_OK && rel_base == rel1);
    call_release(rel_base);
    neg = (void *)(UINT_PTR)1;
    CHECK(call_qi(rel1, &k_iid_icurrent_item, &neg) == E_NOINTERFACE && neg == NULL);

    void *got_pidl = NULL;
    CHECK(((m_rel_get_idlist)((com_iface *)rel1)->vt[3])(rel1, &got_pidl) == S_OK && got_pidl);
    CHECK(p_il_is_equal(got_pidl, doc_pidl) == TRUE);
    p_il_free(got_pidl);

    void *got_item = NULL;
    CHECK(((m_rel_get_item)((com_iface *)rel1)->vt[4])(rel1, &got_item) == S_OK && got_item);
    LPWSTR disp_path = NULL;
    CHECK(((m_item_get_name)((com_iface *)got_item)->vt[5])(
              got_item, SIGDN_FILESYSPATH_VAL, &disp_path) == S_OK && disp_path);
    CHECK(_wcsicmp(disp_path, doc) == 0);
    p_co_free(disp_path);

    // #791 wrapping real IShellItem + guest ITransferMediumItem delegation.
    void *rel2 = NULL;
    CHECK(p_ord791(got_item, &k_iid_icurrent_item, &rel2) == S_OK && rel2 != NULL);
    void *got_item2 = NULL;
    CHECK(((m_rel_get_item)((com_iface *)rel2)->vt[4])(rel2, &got_item2) == S_OK);
    CHECK(got_item2 == got_item);
    call_release(got_item2);
    call_release(rel2);

    guest_medium_item gmed = {g_gm_vt, 1, got_item, 0};
    guest_bind_item gbind = {g_gbi_vt, 1, &gmed, 0};
    void *rel_med = NULL;
    CHECK(p_ord791(&gbind, &k_iid_itransfer_medium, &rel_med) == S_OK && rel_med != NULL);
    void *med_target = NULL;
    CHECK(((m_rel_get_item)((com_iface *)rel_med)->vt[4])(rel_med, &med_target) == S_OK);
    CHECK(med_target == got_item && gbind.bind_calls == 1 && gmed.get_item_calls == 1);
    call_release(med_target);
    call_release(rel_med);
    CHECK(gbind.refs == 1 && gmed.refs == 1);

    call_release(got_item);
    call_release(rel1);

    // #789 SHCreateRelatedItemWithParent.
    void *parent_sf = NULL;
    const void *child_pidl = NULL;
    CHECK(p_bind_parent(doc_pidl, &k_iid_ishell_folder, &parent_sf, &child_pidl) == S_OK);
    CHECK(parent_sf != NULL && child_pidl != NULL);
    void *rel3 = NULL;
    CHECK(p_ord789(parent_sf, child_pidl, &k_iid_iidentity_name, &rel3) == S_OK && rel3 != NULL);
    void *pidl3 = NULL;
    CHECK(((m_rel_get_idlist)((com_iface *)rel3)->vt[3])(rel3, &pidl3) == S_OK && pidl3);
    CHECK(p_il_is_equal(pidl3, doc_pidl) == TRUE);
    p_il_free(pidl3);
    call_release(rel3);

    neg = (void *)(UINT_PTR)1;
    CHECK(p_ord788(doc_pidl, &k_iid_irelated_item, &neg) == E_INVALIDARG && neg == NULL);
    CHECK(p_ord788(doc_pidl, &k_iid_iunknown, &neg) == E_INVALIDARG && neg == NULL);
    CHECK(p_ord791(NULL, &k_iid_idisplay_item, &neg) == E_INVALIDARG && neg == NULL);

    // 3. #264 CreateInfoTipFromItem2: property list, customization, IParentAndItem, and GetDetailsEx.
    void *qinfo = NULL;
    CHECK(p_ord264(parent_sf, child_pidl, NULL, L"prop:System.ItemNameDisplay;System.Size",
                   &k_iid_iquery_info, &qinfo) == S_OK && qinfo != NULL);
    DWORD tip_flags = 0xDEADBEEFu;
    CHECK(((m_qi_get_flags)((com_iface *)qinfo)->vt[4])(qinfo, &tip_flags) == S_OK);
    CHECK(tip_flags == 0);

    LPWSTR tip_multi = NULL;
    CHECK(((m_qi_get_tip)((com_iface *)qinfo)->vt[3])(qinfo, 0, &tip_multi) == S_OK && tip_multi);
    CHECK(wcsstr(tip_multi, L"report.txt") != NULL && wcschr(tip_multi, L'\n') != NULL);
    p_co_free(tip_multi);

    void *cust = NULL;
    CHECK(call_qi(qinfo, &k_iid_icustomize_tip, &cust) == S_OK && cust != NULL);
    void *unk_c = NULL;
    CHECK(call_qi(cust, &k_iid_iunknown, &unk_c) == S_OK && unk_c == qinfo);
    call_release(unk_c);
    CHECK(((m_cust_set_str)((com_iface *)cust)->vt[3])(cust, L"Prefix") == S_OK);
    call_release(cust);

    LPWSTR tip_single = NULL;
    CHECK(((m_qi_get_tip)((com_iface *)qinfo)->vt[3])(
              qinfo, QITIPF_SINGLELINE_VAL, &tip_single) == S_OK && tip_single);
    CHECK(wcsncmp(tip_single, L"Prefix ", 7) == 0 && wcschr(tip_single, L'\n') == NULL);
    p_co_free(tip_single);

    void *pai = NULL;
    CHECK(call_qi(qinfo, &k_iid_iparent_and_item, &pai) == S_OK && pai != NULL);
    void *out_sf = NULL, *out_child = NULL;
    CHECK(((m_pai_get)((com_iface *)pai)->vt[4])(pai, NULL, &out_sf, &out_child) == S_OK);
    CHECK(out_sf != NULL && out_child != NULL && p_il_is_equal(out_child, child_pidl) == TRUE);
    p_il_free(out_child);
    call_release(out_sf);
    call_release(pai);
    call_release(qinfo);

    // #264 pszPropList == NULL path via guest IShellFolder2::GetDetailsEx.
    guest_sf2 gsf2 = {g_gsf2_vt, 1, L"Guest Tip Text", 0};
    void *qinfo2 = NULL;
    CHECK(p_ord264(&gsf2, child_pidl, &k_pkey_title, NULL, &k_iid_iquery_info, &qinfo2) == S_OK);
    CHECK(gsf2.details_calls == 1 && qinfo2 != NULL);
    LPWSTR tip_lit = NULL;
    CHECK(((m_qi_get_tip)((com_iface *)qinfo2)->vt[3])(qinfo2, 0, &tip_lit) == S_OK && tip_lit);
    CHECK(wcscmp(tip_lit, L"Guest Tip Text") == 0);
    p_co_free(tip_lit);
    call_release(qinfo2);
    CHECK(gsf2.refs == 1);

    neg = (void *)(UINT_PTR)1;
    CHECK(p_ord264(parent_sf, child_pidl, NULL, L"", &k_iid_iquery_info, &neg) == E_INVALIDARG);
    CHECK(neg == NULL);
    CHECK(p_ord264(NULL, NULL, &k_pkey_title, NULL, &k_iid_iquery_info, &neg) == E_INVALIDARG);
    CHECK(p_ord264(parent_sf, child_pidl, NULL, L"Literal", &k_iid_iquery_info, NULL) == E_POINTER);

    // 4. #781 SHApplyPropertiesToItem: commit, undo round-trip, and ITransferAdviseSink callbacks.
    void *backing = NULL;
    CHECK(p_mem_store(&k_iid_ipropstore, &backing) == S_OK && backing != NULL);
    raw_pv v_orig;
    memset(&v_orig, 0, sizeof(v_orig));
    v_orig.vt = VT_UI4_VAL;
    v_orig.u.ulVal = 17u;
    CHECK(((m_ps_set_val)((com_iface *)backing)->vt[6])(backing, &k_pkey_custom, &v_orig) == S_OK);

    guest_item2 gi2 = {g_gi2_vt, 1, backing};
    raw_pv v_new;
    memset(&v_new, 0, sizeof(v_new));
    v_new.vt = VT_UI4_VAL;
    v_new.u.ulVal = 88u;
    INT op_set = PKA_SET_VAL;
    void *pca = NULL;
    CHECK(p_change_array(&k_pkey_custom, &op_set, &v_new, 1, &k_iid_iprop_change_array, &pca) == S_OK);

    void *undo = NULL;
    CHECK(p_ord781(&gi2, pca, NULL, &undo) == S_OK && undo != NULL);
    raw_pv v_check;
    memset(&v_check, 0, sizeof(v_check));
    CHECK(((m_ps_get_val)((com_iface *)backing)->vt[5])(backing, &k_pkey_custom, &v_check) == S_OK);
    CHECK(v_check.vt == VT_UI4_VAL && v_check.u.ulVal == 88u);

    CHECK(p_ord781(&gi2, undo, NULL, NULL) == S_OK);
    memset(&v_check, 0, sizeof(v_check));
    CHECK(((m_ps_get_val)((com_iface *)backing)->vt[5])(backing, &k_pkey_custom, &v_check) == S_OK);
    CHECK(v_check.vt == VT_UI4_VAL && v_check.u.ulVal == 17u);
    call_release(undo);

    // Flaky store + guest ITransferAdviseSink retry and commit failure.
    guest_flaky_store flaky = {g_gfs_vt, 1, backing, 0, TRUE, TRUE};
    guest_item2 gi2_flaky = {g_gi2_vt, 1, &flaky};
    guest_sink gsink = {g_gs_vt, 1, 0, 0};
    CHECK(p_ord781(&gi2_flaky, pca, &gsink, NULL) == HR_STG_ACCESSDENIED);
    CHECK(flaky.set_calls == 2 && gsink.prop_fail_calls == 1 && gsink.file_fail_calls == 1);
    CHECK(flaky.refs == 1 && gi2_flaky.refs == 1 && gsink.refs == 1 && gi2.refs == 1);
    call_release(pca);
    call_release(backing);

    CHECK(p_ord781(NULL, NULL, NULL, NULL) == E_INVALIDARG);

    // 5. CreateVolatilePropertyStore: QI identity, validation, commit, cross-instance read.
    void *vps = NULL;
    CHECK(p_create_volatile(&k_iid_ipropstore, &vps) == S_OK && vps != NULL);
    void *vnamed = NULL, *vinit = NULL, *vagile = NULL, *vunk = NULL;
    CHECK(call_qi(vps, &k_iid_inamed_propstore, &vnamed) == S_OK && vnamed != NULL);
    CHECK(call_qi(vnamed, &k_iid_iunknown, &vunk) == S_OK && vunk == vps);
    call_release(vunk);
    DWORD ncnt = 99u;
    CHECK(((m_ps_get_count)((com_iface *)vnamed)->vt[5])(vnamed, &ncnt) == E_NOTIMPL && ncnt == 0);
    call_release(vnamed);
    CHECK(call_qi(vps, &k_iid_iagile, &vagile) == S_OK && vagile != NULL);
    call_release(vagile);

    CHECK(call_qi(vps, &k_iid_iinit_file, &vinit) == S_OK && vinit != NULL);
    CHECK(((m_init_file)((com_iface *)vinit)->vt[3])(vinit, doc, 2u) == S_OK);
    CHECK(((m_init_file)((com_iface *)vinit)->vt[3])(vinit, doc, 2u) == HR_ALREADY_INITIALIZED);
    call_release(vinit);

    DWORD vcnt = 7u;
    CHECK(((m_ps_get_count)((com_iface *)vps)->vt[3])(vps, &vcnt) == S_OK && vcnt == 0);
    raw_pkey vk_at;
    memset(&vk_at, 0xFF, sizeof(vk_at));
    CHECK(((m_ps_get_at)((com_iface *)vps)->vt[4])(vps, 0, &vk_at) == HR_UNEXPECTED);
    CHECK(vk_at.pid == 0);

    ULONG bad_pair[2] = {90u, 50u};
    raw_pv pv_prog;
    memset(&pv_prog, 0, sizeof(pv_prog));
    pv_prog.vt = VT_VECTOR_VAL | VT_UI4_VAL;
    pv_prog.u.vec.cElems = 2u;
    pv_prog.u.vec.pElems = bad_pair;
    CHECK(((m_ps_set_val)((com_iface *)vps)->vt[6])(
              vps, &k_pkey_volatile_progress, &pv_prog) == E_INVALIDARG);

    ULONG good_pair[2] = {25u, 100u};
    pv_prog.u.vec.pElems = good_pair;
    CHECK(((m_ps_set_val)((com_iface *)vps)->vt[6])(
              vps, &k_pkey_volatile_progress, &pv_prog) == S_OK);
    raw_pv pv_stat;
    memset(&pv_stat, 0, sizeof(pv_stat));
    pv_stat.vt = VT_UI4_VAL;
    pv_stat.u.ulVal = 42u;
    CHECK(((m_ps_set_val)((com_iface *)vps)->vt[6])(
              vps, &k_pkey_volatile_status, &pv_stat) == S_OK);
    CHECK(((m_ps_set_val)((com_iface *)vps)->vt[6])(
              vps, &k_pkey_custom, &pv_stat) == E_NOTIMPL);
    CHECK(((m_ps_commit)((com_iface *)vps)->vt[7])(vps) == S_OK);
    call_release(vps);

    void *vps2 = NULL;
    CHECK(p_create_volatile(&k_iid_ipropstore, &vps2) == S_OK && vps2 != NULL);
    CHECK(call_qi(vps2, &k_iid_iinit_file, &vinit) == S_OK);
    CHECK(((m_init_file)((com_iface *)vinit)->vt[3])(vinit, doc, 0u) == S_OK);
    call_release(vinit);

    raw_pv pv_got;
    memset(&pv_got, 0, sizeof(pv_got));
    CHECK(((m_ps_get_val)((com_iface *)vps2)->vt[5])(
              vps2, &k_pkey_volatile_progress, &pv_got) == S_OK);
    CHECK(pv_got.vt == (VT_VECTOR_VAL | VT_UI8_VAL) && pv_got.u.vec.cElems == 2u);
    UINT64 *u64s = (UINT64 *)pv_got.u.vec.pElems;
    CHECK(u64s != NULL && u64s[0] == 25u && u64s[1] == 100u);
    p_pv_clear(&pv_got);

    CHECK(((m_ps_get_val)((com_iface *)vps2)->vt[5])(
              vps2, &k_pkey_volatile_status, &pv_got) == S_OK);
    CHECK(pv_got.vt == VT_UI4_VAL && pv_got.u.ulVal == 42u);
    CHECK(((m_ps_commit)((com_iface *)vps2)->vt[7])(vps2) == HR_STG_ACCESSDENIED);
    call_release(vps2);

    // 6. CreateExtrinsicPropertyStore (named + #943): innate split, commit isolation & persistence.
    void *eps = NULL;
    CHECK(p_create_extrinsic(&k_iid_ipropstore, &eps) == S_OK && eps != NULL);
    memset(&pv_got, 0, sizeof(pv_got));
    CHECK(((m_ps_get_val)((com_iface *)eps)->vt[5])(eps, &k_pkey_title, &pv_got) == HR_UNEXPECTED);

    void *einit = NULL;
    CHECK(call_qi(eps, &k_iid_iinit_file, &einit) == S_OK);
    CHECK(((m_init_file)((com_iface *)einit)->vt[3])(einit, doc, 0x1002u) == S_OK);
    CHECK(((m_init_file)((com_iface *)einit)->vt[3])(einit, doc, 2u) == HR_ALREADY_INITIALIZED);
    call_release(einit);

    raw_pv ev1, ev2;
    memset(&ev1, 0, sizeof(ev1));
    memset(&ev2, 0, sizeof(ev2));
    ev1.vt = VT_UI4_VAL; ev1.u.ulVal = 314u;
    ev2.vt = VT_UI4_VAL; ev2.u.ulVal = 628u;
    CHECK(((m_ps_set_val)((com_iface *)eps)->vt[6])(eps, &k_pkey_title, &ev1) == S_OK);
    CHECK(((m_ps_set_val)((com_iface *)eps)->vt[6])(eps, &k_pkey_item_name_display, &ev2) == S_OK);

    DWORD ecnt = 0;
    CHECK(((m_ps_get_count)((com_iface *)eps)->vt[3])(eps, &ecnt) == S_OK && ecnt == 2u);
    raw_pkey ek0, ek1;
    CHECK(((m_ps_get_at)((com_iface *)eps)->vt[4])(eps, 0, &ek0) == S_OK);
    CHECK(((m_ps_get_at)((com_iface *)eps)->vt[4])(eps, 1, &ek1) == S_OK);
    CHECK(((m_ps_get_at)((com_iface *)eps)->vt[4])(eps, 2, &ek1) == E_INVALIDARG);

    // Pre-commit isolation check via ordinal #943.
    void *eps_pre = NULL;
    CHECK(p_create_extrinsic_ord(&k_iid_ipropstore, &eps_pre) == S_OK && eps_pre != NULL);
    CHECK(call_qi(eps_pre, &k_iid_iinit_file, &einit) == S_OK);
    CHECK(((m_init_file)((com_iface *)einit)->vt[3])(einit, doc, 0u) == S_OK);
    call_release(einit);
    ecnt = 99u;
    CHECK(((m_ps_get_count)((com_iface *)eps_pre)->vt[3])(eps_pre, &ecnt) == S_OK && ecnt == 0u);
    CHECK(((m_ps_commit)((com_iface *)eps_pre)->vt[7])(eps_pre) == HR_STG_ACCESSDENIED);
    call_release(eps_pre);

    // Commit and verify persistence in a fresh read-only instance via #943.
    CHECK(((m_ps_commit)((com_iface *)eps)->vt[7])(eps) == S_OK);
    call_release(eps);

    void *eps_post = NULL;
    CHECK(p_create_extrinsic_ord(&k_iid_ipropstore, &eps_post) == S_OK && eps_post != NULL);
    CHECK(call_qi(eps_post, &k_iid_iinit_file, &einit) == S_OK);
    CHECK(((m_init_file)((com_iface *)einit)->vt[3])(einit, doc, 0u) == S_OK);
    call_release(einit);
    CHECK(((m_ps_get_count)((com_iface *)eps_post)->vt[3])(eps_post, &ecnt) == S_OK && ecnt == 2u);
    CHECK(((m_ps_get_val)((com_iface *)eps_post)->vt[5])(
              eps_post, &k_pkey_title, &pv_got) == S_OK);
    CHECK(pv_got.vt == VT_UI4_VAL && pv_got.u.ulVal == 314u);
    CHECK(((m_ps_get_val)((com_iface *)eps_post)->vt[5])(
              eps_post, &k_pkey_item_name_display, &pv_got) == S_OK);
    CHECK(pv_got.vt == VT_UI4_VAL && pv_got.u.ulVal == 628u);
    call_release(eps_post);

    // Negative factory pointer checks.
    CHECK(p_create_volatile(&k_iid_ipropstore, NULL) == E_POINTER);
    CHECK(p_create_extrinsic(NULL, &neg) == E_POINTER && neg == NULL);

    call_release(parent_sf);
    p_il_free(doc_pidl);
    p_co_uninit();

    CHECK(DeleteFileW(doc) && RemoveDirectoryW(root));
    puts("PASS zero_storage_properties");
    return 0;
}
