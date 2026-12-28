// Dynamic Win64 guest checks for windows.storage.dll:
// - CustomStatePropertyDescription_CreateWithItemPropertyStore
// - CustomStatePropertyDescription_CreateWithStateIdentifier
// - CreateStorageProviderPropertyStore (named + ordinal #947)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define HR_BOUNDS               ((HRESULT)0x8000000BL)
#define HR_UNEXPECTED           ((HRESULT)0x8000FFFFL)
#define HR_TYPEMISMATCH         ((HRESULT)0x80020005L)
#define HR_STG_ACCESSDENIED     ((HRESULT)0x80030005L)
#define HR_CLASSNOTREG          ((HRESULT)0x80040154L)
#define HR_NOT_FOUND            ((HRESULT)0x80070490L)

#define CLSCTX_INPROC_SERVER_V  1u
#define REGCLS_MULTIPLEUSE_V    1u
#define STGM_CREATE_V           0x1000u
#define STGM_READWRITE_V        2u

#define VT_EMPTY_V              0u
#define VT_UI4_V                19u
#define VT_LPWSTR_V             31u
#define VT_VECTOR_LPWSTR_V      0x101Fu

#define GUARD_STRIDE            0x4000u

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
            LPWSTR *pElems;
        } calpwstr;
    } u;
} raw_pv;

typedef struct {
    void **vt;
} com_iface;

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_imarshal = {
    0x00000003u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iagile = {
    0x94EA2B94u, 0xE9CCu, 0x49E0u, {0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90}};
static const GUID k_iid_ipropstore = {
    0x886D8EEBu, 0x8CF2u, 0x4446u, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}};
static const GUID k_iid_iinit_file = {
    0xB7D14566u, 0x0509u, 0x4CCEu, {0xA7, 0x1F, 0x0A, 0x55, 0x42, 0x33, 0xBD, 0x9B}};
static const GUID k_iid_iinit_file_keys = {
    0xA591EDCDu, 0x2213u, 0x4C11u, {0x9E, 0xE2, 0x90, 0xFC, 0xDD, 0xBA, 0x6C, 0xE6}};
static const GUID k_iid_ipropdesc = {
    0x6F79D558u, 0x3E96u, 0x4549u, {0xA1, 0xD1, 0x7D, 0x75, 0xD2, 0x28, 0x88, 0x14}};
static const GUID k_iid_ipropdesc2 = {
    0x57D2EDEDu, 0x5062u, 0x400Eu, {0xB1, 0x07, 0x5D, 0xAE, 0x79, 0xFE, 0x57, 0xA6}};

static const GUID k_clsid_sync_root_mgr = {
    0xF324E4F9u, 0x8496u, 0x40B2u, {0xA1, 0xFF, 0x96, 0x17, 0xC1, 0xC9, 0xAF, 0xFE}};
static const GUID k_iid_isync_root_mgr = {
    0x692D40A4u, 0xEFA1u, 0x4089u, {0x88, 0xF8, 0x15, 0xFD, 0x6F, 0x5F, 0x8B, 0x64}};
static const GUID k_iid_isp_handler = {
    0x162C6FB5u, 0x44D3u, 0x435Bu, {0x90, 0x3D, 0xE6, 0x13, 0xFA, 0x09, 0x3F, 0xB5}};
static const GUID k_iid_isp_prop_handler = {
    0x301DFBE5u, 0x524Cu, 0x4B0Fu, {0x8B, 0x2D, 0x21, 0xC4, 0x0B, 0x3A, 0x29, 0x88}};

static const GUID k_fmtid_custom_state = {
    0x0E6B2B12u, 0x2EE4u, 0x43EBu, {0xBA, 0x9D, 0x7C, 0xED, 0xFE, 0x74, 0x3E, 0x6F}};
static const raw_pkey k_pkey_provider_fqid = {
    {0xFCEFF153u, 0xE839u, 0x4CF3u, {0xA9, 0xE7, 0xEA, 0x22, 0x83, 0x20, 0x94, 0xB8}}, 119u};
static const raw_pkey k_pkey_state_list = {
    {0xFCEFF153u, 0xE839u, 0x4CF3u, {0xA9, 0xE7, 0xEA, 0x22, 0x83, 0x20, 0x94, 0xB8}}, 121u};
static const raw_pkey k_pkey_state_values = {
    {0xFCEFF153u, 0xE839u, 0x4CF3u, {0xA9, 0xE7, 0xEA, 0x22, 0x83, 0x20, 0x94, 0xB8}}, 122u};
static const raw_pkey k_pkey_state_icons = {
    {0xFCEFF153u, 0xE839u, 0x4CF3u, {0xA9, 0xE7, 0xEA, 0x22, 0x83, 0x20, 0x94, 0xB8}}, 123u};

static const raw_pkey k_pkey_null = {
    {0u, 0u, 0u, {0, 0, 0, 0, 0, 0, 0, 0}}, 0u};
static const raw_pkey k_pkey_k1 = {
    {0x22222222u, 0x3333u, 0x4444u, {0x55, 0x55, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66}}, 11u};
static const raw_pkey k_pkey_k2 = {
    {0x22222222u, 0x3333u, 0x4444u, {0x55, 0x55, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66}}, 22u};
static const raw_pkey k_pkey_k3 = {
    {0x22222222u, 0x3333u, 0x4444u, {0x55, 0x55, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66}}, 33u};

// Target export function pointers.
typedef HRESULT (WINAPI *pfn_cspd_from_store)(void *, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_cspd_from_id)(LPCWSTR, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_create_spps)(const GUID *, void **);

// Support API function pointers.
typedef HRESULT (WINAPI *pfn_co_init_ex)(void *, DWORD);
typedef void    (WINAPI *pfn_co_uninit)(void);
typedef HRESULT (WINAPI *pfn_co_reg_class)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_co_revoke_class)(DWORD);
typedef void *  (WINAPI *pfn_co_alloc)(SIZE_T);
typedef void    (WINAPI *pfn_co_free)(void *);
typedef HRESULT (WINAPI *pfn_pv_clear)(raw_pv *);
typedef HRESULT (WINAPI *pfn_ps_create_mem_store)(const GUID *, void **);

// COM vtable method types.
typedef HRESULT (WINAPI *m_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *m_ref)(void *);
typedef HRESULT (WINAPI *m_ps_get_count)(void *, DWORD *);
typedef HRESULT (WINAPI *m_ps_get_at)(void *, DWORD, raw_pkey *);
typedef HRESULT (WINAPI *m_ps_get_val)(void *, const raw_pkey *, raw_pv *);
typedef HRESULT (WINAPI *m_ps_set_val)(void *, const raw_pkey *, const raw_pv *);
typedef HRESULT (WINAPI *m_ps_commit)(void *);
typedef HRESULT (WINAPI *m_init_file)(void *, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *m_init_file_keys)(void *, LPCWSTR, DWORD, const raw_pkey *, UINT);
typedef HRESULT (WINAPI *m_pd_get_key)(void *, raw_pkey *);
typedef HRESULT (WINAPI *m_pd_get_str)(void *, LPWSTR *);
typedef HRESULT (WINAPI *m_pd_get_type)(void *, WORD *);
typedef HRESULT (WINAPI *m_pd_get_u32)(void *, DWORD *);
typedef HRESULT (WINAPI *m_pd_format)(void *, const raw_pv *, DWORD, LPWSTR *);
typedef HRESULT (WINAPI *m_pd_image)(void *, const raw_pv *, LPWSTR *);

static pfn_co_alloc g_co_alloc = NULL;
static pfn_pv_clear g_pv_clear = NULL;
static pfn_ps_create_mem_store g_ps_create_mem_store = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static int pkey_eq(const raw_pkey *a, const raw_pkey *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(raw_pkey)) == 0;
}

static HRESULT call_qi(void *obj, const GUID *iid, void **out) {
    return ((m_qi)((com_iface *)obj)->vt[0])(obj, iid, out);
}

static ULONG call_addref(void *obj) {
    return ((m_ref)((com_iface *)obj)->vt[1])(obj);
}

static ULONG call_release(void *obj) {
    return ((m_ref)((com_iface *)obj)->vt[2])(obj);
}

static LPWSTR dup_cotask_w(LPCWSTR s) {
    size_t len = wcslen(s) + 1u;
    LPWSTR p = (LPWSTR)g_co_alloc(len * sizeof(WCHAR));
    if (p) {
        memcpy(p, s, len * sizeof(WCHAR));
    }
    return p;
}

// ---------------------------------------------------------------------------
// Guest COM producer hierarchy for CLSID_SyncRootManager
// ---------------------------------------------------------------------------

static WCHAR g_last_provider_id[128];
static UINT  g_last_state_id = 0;
static WCHAR g_last_handler_path[256];
static WCHAR g_last_prop_path[256];
static DWORD g_retrieve_calls = 0;
static DWORD g_save_calls = 0;
static DWORD g_saved_count = 0;
static DWORD g_saved_k3_val = 0;
static void *g_reenter_store = NULL;
static DWORD g_reenter_seen_count = 0xFFFFFFFFu;
static HRESULT g_fail_get_handler = S_OK;
static HRESULT g_fail_retrieve = S_OK;
static void *g_release_cspd_in_cb = NULL;
static ULONG g_cspd_rel1 = 99u;
static ULONG g_cspd_rel2 = 99u;
static HRESULT g_cspd_post_key_hr = S_OK;
static void *g_protect_page_in_display = NULL;
static void *g_release_spps_in_cb = NULL;
static ULONG g_spps_rel1 = 99u;
static ULONG g_spps_rel2 = 99u;
static void *g_protect_page_in_retrieve = NULL;
static void *g_teardown_spps = NULL;
static m_ref g_teardown_spps_addref = NULL;
static m_ref g_teardown_spps_release = NULL;
static m_ps_get_count g_teardown_spps_get_count = NULL;
static DWORD g_teardown_reenter_ran = 0;
static ULONG g_teardown_rel_ret = 99u;
static ULONG g_teardown_add_ret = 99u;
static HRESULT g_teardown_cnt_hr = S_OK;

typedef struct {
    void **vt;
    LONG refs;
} mock_obj;

// --- IStorageProviderInfo (25 slots, slot 24 = GetCustomStateDisplayName) ---
static HRESULT WINAPI minfo_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&((mock_obj *)self)->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI minfo_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_obj *)self)->refs);
}
static ULONG WINAPI minfo_release(void *self) {
    LONG r = InterlockedDecrement(&((mock_obj *)self)->refs);
    if (r == 0) free(self);
    return (ULONG)r;
}
static HRESULT WINAPI minfo_stub(void *self) {
    (void)self;
    return E_NOTIMPL;
}
static HRESULT WINAPI minfo_get_custom_state_display_name(
    void *self, UINT state_id, LPWSTR *out_name) {
    (void)self;
    if (!out_name) return E_POINTER;
    g_last_state_id = state_id;
    if (g_release_cspd_in_cb != NULL) {
        void *p = g_release_cspd_in_cb;
        g_release_cspd_in_cb = NULL;
        m_ref fn_rel = (m_ref)((com_iface *)p)->vt[2];
        m_pd_get_key fn_key = (m_pd_get_key)((com_iface *)p)->vt[3];
        g_cspd_rel1 = fn_rel(p);
        g_cspd_rel2 = fn_rel(p);
        raw_pkey tmp_k;
        g_cspd_post_key_hr = fn_key(p, &tmp_k);
    }
    if (g_protect_page_in_display != NULL) {
        void *pg = g_protect_page_in_display;
        g_protect_page_in_display = NULL;
        DWORD oldp = 0;
        VirtualProtect(pg, GUARD_STRIDE, PAGE_NOACCESS, &oldp);
    }
    WCHAR buf[192];
    swprintf(buf, 192, L"Display(%u):%ls", state_id, g_last_provider_id);
    *out_name = dup_cotask_w(buf);
    return *out_name ? S_OK : E_OUTOFMEMORY;
}
static void *g_minfo_vt[25] = {
    (void *)minfo_qi, (void *)minfo_addref, (void *)minfo_release,
    (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub,
    (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub,
    (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub,
    (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub,
    (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub, (void *)minfo_stub,
    (void *)minfo_stub, (void *)minfo_get_custom_state_display_name
};

// --- IStorageProviderPropertyHandler (5 slots: RetrieveProperties=3, SaveProperties=4) ---
static HRESULT WINAPI mph_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_isp_prop_handler)) {
        InterlockedIncrement(&((mock_obj *)self)->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI mph_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_obj *)self)->refs);
}
static ULONG WINAPI mph_release(void *self) {
    LONG r = InterlockedDecrement(&((mock_obj *)self)->refs);
    if (r == 0) {
        free(self);
        if (g_teardown_spps != NULL) {
            void *p = g_teardown_spps;
            g_teardown_spps = NULL;
            g_teardown_rel_ret = g_teardown_spps_release(p);
            g_teardown_add_ret = g_teardown_spps_addref(p);
            DWORD cnt = 0xDEADBEEFu;
            g_teardown_cnt_hr = g_teardown_spps_get_count(p, &cnt);
            g_teardown_reenter_ran = 1u;
        }
    }
    return (ULONG)r;
}
static HRESULT WINAPI mph_retrieve(
    void *self, const raw_pkey *keys, ULONG c_keys, void **out_store) {
    (void)self;
    if (!out_store) return E_POINTER;
    *out_store = NULL;
    g_retrieve_calls++;

    if (g_reenter_store != NULL) {
        DWORD cnt = 0xDEADBEEFu;
        if (((m_ps_get_count)((com_iface *)g_reenter_store)->vt[3])(g_reenter_store, &cnt) == S_OK) {
            g_reenter_seen_count = cnt;
        }
    }
    if (g_release_spps_in_cb != NULL) {
        void *p = g_release_spps_in_cb;
        g_release_spps_in_cb = NULL;
        m_ref fn_rel = (m_ref)((com_iface *)p)->vt[2];
        g_spps_rel1 = fn_rel(p);
        g_spps_rel2 = fn_rel(p);
    }
    if (g_protect_page_in_retrieve != NULL) {
        void *pg = g_protect_page_in_retrieve;
        g_protect_page_in_retrieve = NULL;
        DWORD oldp = 0;
        VirtualProtect(pg, GUARD_STRIDE, PAGE_NOACCESS, &oldp);
    }
    if (FAILED(g_fail_retrieve)) {
        return g_fail_retrieve;
    }

    void *store = NULL;
    HRESULT hr = g_ps_create_mem_store(&k_iid_ipropstore, &store);
    if (FAILED(hr)) return hr;
    for (ULONG i = 0; i < c_keys; ++i) {
        raw_pv pv;
        memset(&pv, 0, sizeof(pv));
        if (pkey_eq(&keys[i], &k_pkey_k1)) {
            pv.vt = VT_UI4_V;
            pv.u.ulVal = 111u;
            hr = ((m_ps_set_val)((com_iface *)store)->vt[6])(store, &k_pkey_k1, &pv);
            if (FAILED(hr)) { call_release(store); return hr; }
        } else if (pkey_eq(&keys[i], &k_pkey_k2)) {
            pv.vt = VT_UI4_V;
            pv.u.ulVal = 222u;
            hr = ((m_ps_set_val)((com_iface *)store)->vt[6])(store, &k_pkey_k2, &pv);
            if (FAILED(hr)) { call_release(store); return hr; }
        }
    }
    *out_store = store;
    return S_OK;
}
static HRESULT WINAPI mph_save(void *self, void *props) {
    (void)self;
    g_save_calls++;
    if (g_reenter_store != NULL) {
        DWORD cnt = 0xDEADBEEFu;
        if (((m_ps_get_count)((com_iface *)g_reenter_store)->vt[3])(g_reenter_store, &cnt) == S_OK) {
            g_reenter_seen_count = cnt;
        }
    }
    if (!props) return E_INVALIDARG;
    DWORD cnt = 0;
    HRESULT hr = ((m_ps_get_count)((com_iface *)props)->vt[3])(props, &cnt);
    if (FAILED(hr)) return hr;
    g_saved_count = cnt;
    for (DWORD i = 0; i < cnt; ++i) {
        raw_pkey k;
        raw_pv pv;
        memset(&pv, 0, sizeof(pv));
        hr = ((m_ps_get_at)((com_iface *)props)->vt[4])(props, i, &k);
        if (FAILED(hr)) return hr;
        hr = ((m_ps_get_val)((com_iface *)props)->vt[5])(props, &k, &pv);
        if (FAILED(hr)) return hr;
        if (pkey_eq(&k, &k_pkey_k3) && pv.vt == VT_UI4_V) {
            g_saved_k3_val = pv.u.ulVal;
        }
        g_pv_clear(&pv);
    }
    return S_OK;
}
static void *g_mph_vt[5] = {
    (void *)mph_qi, (void *)mph_addref, (void *)mph_release,
    (void *)mph_retrieve, (void *)mph_save
};

// --- IStorageProviderHandler (4 slots: GetPropertyHandlerFromPath=3) ---
static HRESULT WINAPI mh_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_isp_handler)) {
        InterlockedIncrement(&((mock_obj *)self)->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI mh_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_obj *)self)->refs);
}
static ULONG WINAPI mh_release(void *self) {
    LONG r = InterlockedDecrement(&((mock_obj *)self)->refs);
    if (r == 0) free(self);
    return (ULONG)r;
}
static HRESULT WINAPI mh_get_prop_handler(void *self, LPCWSTR path, void **out_ph) {
    (void)self;
    if (!out_ph) return E_POINTER;
    *out_ph = NULL;
    wcsncpy(g_last_prop_path, path ? path : L"", 255);
    g_last_prop_path[255] = 0;
    mock_obj *ph = (mock_obj *)malloc(sizeof(mock_obj));
    if (!ph) return E_OUTOFMEMORY;
    ph->vt = g_mph_vt;
    ph->refs = 1;
    *out_ph = ph;
    return S_OK;
}
static void *g_mh_vt[4] = {
    (void *)mh_qi, (void *)mh_addref, (void *)mh_release, (void *)mh_get_prop_handler
};

// --- ISyncRootManager (7 slots: GetStorageProviderInfo=3, GetStorageProviderHandlerFromPath=6) ---
static HRESULT WINAPI mmgr_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_isync_root_mgr)) {
        InterlockedIncrement(&((mock_obj *)self)->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI mmgr_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_obj *)self)->refs);
}
static ULONG WINAPI mmgr_release(void *self) {
    LONG r = InterlockedDecrement(&((mock_obj *)self)->refs);
    if (r == 0) free(self);
    return (ULONG)r;
}
static HRESULT WINAPI mmgr_get_info(void *self, LPCWSTR provider_id, void **out_info) {
    (void)self;
    if (!out_info) return E_POINTER;
    *out_info = NULL;
    wcsncpy(g_last_provider_id, provider_id ? provider_id : L"", 127);
    g_last_provider_id[127] = 0;
    mock_obj *info = (mock_obj *)malloc(sizeof(mock_obj));
    if (!info) return E_OUTOFMEMORY;
    info->vt = g_minfo_vt;
    info->refs = 1;
    *out_info = info;
    return S_OK;
}
static HRESULT WINAPI mmgr_stub(void *self) {
    (void)self;
    return E_NOTIMPL;
}
static HRESULT WINAPI mmgr_get_handler(
    void *self, LPCWSTR path, const GUID *riid, void **out_handler) {
    (void)self;
    if (!out_handler) return E_POINTER;
    *out_handler = NULL;
    wcsncpy(g_last_handler_path, path ? path : L"", 255);
    g_last_handler_path[255] = 0;
    if (FAILED(g_fail_get_handler)) {
        return g_fail_get_handler;
    }
    mock_obj *h = (mock_obj *)malloc(sizeof(mock_obj));
    if (!h) return E_OUTOFMEMORY;
    h->vt = g_mh_vt;
    h->refs = 1;
    HRESULT hr = mh_qi(h, riid, out_handler);
    mh_release(h);
    return hr;
}
static void *g_mmgr_vt[7] = {
    (void *)mmgr_qi, (void *)mmgr_addref, (void *)mmgr_release,
    (void *)mmgr_get_info, (void *)mmgr_stub, (void *)mmgr_stub,
    (void *)mmgr_get_handler
};

// --- IClassFactory for CLSID_SyncRootManager ---
static HRESULT WINAPI mcf_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iclassfactory)) {
        InterlockedIncrement(&((mock_obj *)self)->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI mcf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((mock_obj *)self)->refs);
}
static ULONG WINAPI mcf_release(void *self) {
    LONG r = InterlockedDecrement(&((mock_obj *)self)->refs);
    if (r == 0) free(self);
    return (ULONG)r;
}
static HRESULT WINAPI mcf_create_instance(
    void *self, void *outer, const GUID *riid, void **ppv) {
    (void)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (outer != NULL) return E_NOINTERFACE;
    mock_obj *m = (mock_obj *)malloc(sizeof(mock_obj));
    if (!m) return E_OUTOFMEMORY;
    m->vt = g_mmgr_vt;
    m->refs = 1;
    HRESULT hr = mmgr_qi(m, riid, ppv);
    mmgr_release(m);
    return hr;
}
static HRESULT WINAPI mcf_lock_server(void *self, BOOL lock) {
    (void)self;
    (void)lock;
    return S_OK;
}
static void *g_mcf_vt[5] = {
    (void *)mcf_qi, (void *)mcf_addref, (void *)mcf_release,
    (void *)mcf_create_instance, (void *)mcf_lock_server
};

static HRESULT set_lpwstr_prop(void *store, const raw_pkey *k, LPCWSTR text) {
    raw_pv pv;
    memset(&pv, 0, sizeof(pv));
    pv.vt = VT_LPWSTR_V;
    pv.u.ptrVal = dup_cotask_w(text);
    if (!pv.u.ptrVal) return E_OUTOFMEMORY;
    HRESULT hr = ((m_ps_set_val)((com_iface *)store)->vt[6])(store, k, &pv);
    g_pv_clear(&pv);
    return hr;
}

static HRESULT set_vec_lpwstr_prop(
    void *store, const raw_pkey *k, const LPCWSTR *items, ULONG count) {
    LPWSTR *arr = (LPWSTR *)g_co_alloc(count * sizeof(LPWSTR));
    if (!arr) return E_OUTOFMEMORY;
    for (ULONG i = 0; i < count; ++i) {
        arr[i] = dup_cotask_w(items[i]);
        if (!arr[i]) return E_OUTOFMEMORY;
    }
    raw_pv pv;
    memset(&pv, 0, sizeof(pv));
    pv.vt = VT_VECTOR_LPWSTR_V;
    pv.u.calpwstr.cElems = count;
    pv.u.calpwstr.pElems = arr;
    HRESULT hr = ((m_ps_set_val)((com_iface *)store)->vt[6])(store, k, &pv);
    g_pv_clear(&pv);
    return hr;
}

int main(void) {
    HMODULE ws = LoadLibraryA("windows.storage.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    HMODULE psys = LoadLibraryA("propsys.dll");
    CHECK(ws && ole && psys);

    pfn_cspd_from_store p_cspd_store =
        (pfn_cspd_from_store)GetProcAddress(ws, "CustomStatePropertyDescription_CreateWithItemPropertyStore");
    pfn_cspd_from_id p_cspd_id =
        (pfn_cspd_from_id)GetProcAddress(ws, "CustomStatePropertyDescription_CreateWithStateIdentifier");
    pfn_create_spps p_create_spps =
        (pfn_create_spps)GetProcAddress(ws, "CreateStorageProviderPropertyStore");
    pfn_create_spps p_create_spps_ord =
        (pfn_create_spps)GetProcAddress(ws, (LPCSTR)(ULONG_PTR)947u);
    CHECK(p_cspd_store && p_cspd_id && p_create_spps && p_create_spps_ord);

    pfn_co_init_ex p_co_init = (pfn_co_init_ex)GetProcAddress(ole, "CoInitializeEx");
    pfn_co_uninit p_co_uninit = (pfn_co_uninit)GetProcAddress(ole, "CoUninitialize");
    pfn_co_reg_class p_co_reg = (pfn_co_reg_class)GetProcAddress(ole, "CoRegisterClassObject");
    pfn_co_revoke_class p_co_revoke = (pfn_co_revoke_class)GetProcAddress(ole, "CoRevokeClassObject");
    g_co_alloc = (pfn_co_alloc)GetProcAddress(ole, "CoTaskMemAlloc");
    pfn_co_free p_co_free = (pfn_co_free)GetProcAddress(ole, "CoTaskMemFree");
    g_pv_clear = (pfn_pv_clear)GetProcAddress(ole, "PropVariantClear");
    g_ps_create_mem_store =
        (pfn_ps_create_mem_store)GetProcAddress(psys, "PSCreateMemoryPropertyStore");
    CHECK(p_co_init && p_co_uninit && p_co_reg && p_co_revoke
        && g_co_alloc && p_co_free && g_pv_clear && g_ps_create_mem_store);

    CHECK(SUCCEEDED(p_co_init(NULL, 0u)));

    // Guarded region for unmapped pointer / unterminated string checks.
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(region != NULL);
    BYTE *guard = region + GUARD_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    ((WCHAR *)guard)[-1] = L'X';

    // Register local Win64 guest CLSID_SyncRootManager factory.
    mock_obj *cf = (mock_obj *)malloc(sizeof(mock_obj));
    CHECK(cf != NULL);
    cf->vt = g_mcf_vt;
    cf->refs = 1;
    DWORD reg_cookie = 0;
    CHECK(p_co_reg(&k_clsid_sync_root_mgr, cf, CLSCTX_INPROC_SERVER_V,
                   REGCLS_MULTIPLEUSE_V, &reg_cookie) == S_OK);
    CHECK(reg_cookie != 0);
    mcf_release(cf);

    // 1. CustomStatePropertyDescription_CreateWithItemPropertyStore
    void *item_store = NULL;
    CHECK(g_ps_create_mem_store(&k_iid_ipropstore, &item_store) == S_OK && item_store);

    // Missing PKEY_StorageProviderFullyQualifiedId -> ERROR_NOT_FOUND.
    void *neg = (void *)0x1;
    CHECK(p_cspd_store(item_store, 0u, &k_iid_ipropdesc, &neg) == HR_NOT_FOUND && neg == NULL);

    // Non-string provider ID -> DISP_E_TYPEMISMATCH.
    raw_pv bad_pv;
    memset(&bad_pv, 0, sizeof(bad_pv));
    bad_pv.vt = VT_UI4_V;
    bad_pv.u.ulVal = 5u;
    CHECK(((m_ps_set_val)((com_iface *)item_store)->vt[6])(
        item_store, &k_pkey_provider_fqid, &bad_pv) == S_OK);
    CHECK(p_cspd_store(item_store, 0u, &k_iid_ipropdesc, &neg) == HR_TYPEMISMATCH && neg == NULL);

    const LPCWSTR states[2] = { L"10", L"  42ms" };
    const LPCWSTR values[2] = { L"Synced", L"External Share" };
    const LPCWSTR icons[2]  = { L"C:\\sync\\ok.ico,0", L"C:\\sync\\share.ico,-2" };
    CHECK(set_lpwstr_prop(item_store, &k_pkey_provider_fqid, L"CloudSync!User1!Org") == S_OK);
    CHECK(set_vec_lpwstr_prop(item_store, &k_pkey_state_list, states, 2u) == S_OK);
    CHECK(set_vec_lpwstr_prop(item_store, &k_pkey_state_values, values, 2u) == S_OK);
    CHECK(set_vec_lpwstr_prop(item_store, &k_pkey_state_icons, icons, 2u) == S_OK);

    // Out-of-bounds index -> E_BOUNDS.
    CHECK(p_cspd_store(item_store, 2u, &k_iid_ipropdesc, &neg) == HR_BOUNDS && neg == NULL);

    void *pd2 = NULL;
    CHECK(p_cspd_store(item_store, 1u, &k_iid_ipropdesc2, &pd2) == S_OK && pd2 != NULL);

    // Unaligned GetPropertyKey with canary bytes.
    BYTE pk_raw[sizeof(raw_pkey) + 2];
    memset(pk_raw, 0x5A, sizeof(pk_raw));
    CHECK(((m_pd_get_key)((com_iface *)pd2)->vt[3])(pd2, (raw_pkey *)(pk_raw + 1)) == S_OK);
    CHECK(pk_raw[0] == 0x5A && pk_raw[sizeof(pk_raw) - 1] == 0x5A);
    raw_pkey got_pk;
    memcpy(&got_pk, pk_raw + 1, sizeof(raw_pkey));
    CHECK(guid_eq(&got_pk.fmtid, &k_fmtid_custom_state) && got_pk.pid == 42u);

    WORD vt_out = 0;
    DWORD u32_out = 99u;
    LPWSTR s_out = NULL;
    CHECK(((m_pd_get_type)((com_iface *)pd2)->vt[5])(pd2, &vt_out) == S_OK && vt_out == VT_LPWSTR_V);
    CHECK(((m_pd_get_u32)((com_iface *)pd2)->vt[10])(pd2, &u32_out) == S_OK && u32_out == 20u);
    CHECK(((m_pd_get_u32)((com_iface *)pd2)->vt[11])(pd2, &u32_out) == S_OK && u32_out == 0u);
    CHECK(((m_pd_get_u32)((com_iface *)pd2)->vt[12])(pd2, &u32_out) == S_OK && u32_out == 1u);
    CHECK(((m_pd_get_str)((com_iface *)pd2)->vt[4])(pd2, &s_out) == E_NOTIMPL);

    raw_pv empty_pv;
    memset(&empty_pv, 0, sizeof(empty_pv));
    CHECK(((m_pd_format)((com_iface *)pd2)->vt[22])(pd2, &empty_pv, 0u, &s_out) == S_OK && s_out);
    CHECK(wcscmp(s_out, L"External Share") == 0);
    p_co_free(s_out);
    s_out = NULL;

    CHECK(((m_pd_image)((com_iface *)pd2)->vt[24])(pd2, &empty_pv, &s_out) == S_OK && s_out);
    CHECK(wcscmp(s_out, L"C:\\sync\\share.ico,-2") == 0);
    p_co_free(s_out);
    s_out = NULL;

    // GetDisplayName routes through registered CLSID_SyncRootManager -> IStorageProviderInfo.
    CHECK(((m_pd_get_str)((com_iface *)pd2)->vt[6])(pd2, &s_out) == S_OK && s_out);
    CHECK(wcscmp(s_out, L"Display(42):CloudSync!User1!Org") == 0);
    CHECK(g_last_state_id == 42u);
    p_co_free(s_out);
    s_out = NULL;
    call_release(pd2);
    call_release(item_store);

    // Scalar VT_LPWSTR properties coerce to VT_VECTOR|VT_LPWSTR.
    void *scalar_store = NULL;
    CHECK(g_ps_create_mem_store(&k_iid_ipropstore, &scalar_store) == S_OK && scalar_store);
    CHECK(set_lpwstr_prop(scalar_store, &k_pkey_provider_fqid, L"ScalarProvider") == S_OK);
    CHECK(set_lpwstr_prop(scalar_store, &k_pkey_state_list, L"77") == S_OK);
    CHECK(set_lpwstr_prop(scalar_store, &k_pkey_state_values, L"Pinned") == S_OK);
    CHECK(set_lpwstr_prop(scalar_store, &k_pkey_state_icons, L"shell32.dll,-5") == S_OK);
    void *pd_scalar = NULL;
    CHECK(p_cspd_store(scalar_store, 0u, &k_iid_ipropdesc, &pd_scalar) == S_OK && pd_scalar);
    CHECK(((m_pd_get_key)((com_iface *)pd_scalar)->vt[3])(pd_scalar, &got_pk) == S_OK);
    CHECK(got_pk.pid == 77u);
    call_release(pd_scalar);
    call_release(scalar_store);

    // 2. CustomStatePropertyDescription_CreateWithStateIdentifier
    void *pd_id = NULL;
    CHECK(p_cspd_id(L"DriveSync!U2", 9u, &k_iid_ipropdesc, &pd_id) == S_OK && pd_id);
    void *pd_id2 = NULL;
    CHECK(call_qi(pd_id, &k_iid_ipropdesc2, &pd_id2) == S_OK && pd_id2);
    CHECK(((m_pd_get_key)((com_iface *)pd_id)->vt[3])(pd_id, &got_pk) == S_OK);
    CHECK(guid_eq(&got_pk.fmtid, &k_fmtid_custom_state) && got_pk.pid == 9u);

    s_out = (LPWSTR)0x1;
    CHECK(((m_pd_format)((com_iface *)pd_id)->vt[22])(pd_id, &empty_pv, 0u, &s_out) == HR_UNEXPECTED);
    CHECK(s_out == NULL);
    s_out = (LPWSTR)0x1;
    CHECK(((m_pd_image)((com_iface *)pd_id2)->vt[24])(pd_id2, &empty_pv, &s_out) == HR_UNEXPECTED);
    CHECK(s_out == NULL);

    CHECK(((m_pd_get_str)((com_iface *)pd_id)->vt[6])(pd_id, &s_out) == S_OK && s_out);
    CHECK(wcscmp(s_out, L"Display(9):DriveSync!U2") == 0);
    p_co_free(s_out);
    s_out = NULL;

    // Guard-page unterminated wide string check.
    CHECK(p_cspd_id(((const WCHAR *)guard) - 1, 1u, &k_iid_ipropdesc, &neg) == E_INVALIDARG);
    CHECK(p_cspd_id(NULL, 1u, &k_iid_ipropdesc, &neg) == E_INVALIDARG);
    CHECK(p_cspd_id(L"P", 1u, &k_iid_ipropdesc, NULL) == E_POINTER);
    call_release(pd_id2);

    // 3. CreateStorageProviderPropertyStore (named + ordinal #947)
    void *spps = NULL;
    CHECK(p_create_spps(&k_iid_ipropstore, &spps) == S_OK && spps != NULL);

    // QI across all 5 interfaces + canonical IUnknown identity.
    void *if_file = NULL, *if_keys = NULL, *if_marshal = NULL, *if_agile = NULL;
    void *u0 = NULL, *u1 = NULL, *u2 = NULL, *u3 = NULL;
    CHECK(call_qi(spps, &k_iid_iinit_file, &if_file) == S_OK && if_file);
    CHECK(call_qi(spps, &k_iid_iinit_file_keys, &if_keys) == S_OK && if_keys);
    CHECK(call_qi(spps, &k_iid_imarshal, &if_marshal) == S_OK && if_marshal);
    CHECK(call_qi(spps, &k_iid_iagile, &if_agile) == S_OK && if_agile);
    CHECK(call_qi(spps, &k_iid_iunknown, &u0) == S_OK);
    CHECK(call_qi(if_file, &k_iid_iunknown, &u1) == S_OK);
    CHECK(call_qi(if_keys, &k_iid_iunknown, &u2) == S_OK);
    CHECK(call_qi(if_marshal, &k_iid_iunknown, &u3) == S_OK);
    CHECK(u0 == u1 && u0 == u2 && u0 == u3);
    call_release(u3); call_release(u2); call_release(u1); call_release(u0);
    call_release(if_agile); call_release(if_marshal);

    // Uninitialized calls -> E_UNEXPECTED.
    DWORD cnt = 77u;
    CHECK(((m_ps_get_count)((com_iface *)spps)->vt[3])(spps, &cnt) == HR_UNEXPECTED && cnt == 0u);
    CHECK(((m_ps_commit)((com_iface *)spps)->vt[7])(spps) == HR_UNEXPECTED);

    // InitializeFileWithPropertyKeys with STGM_CREATE (0x1000 -> stripped to read-only 0).
    g_reenter_store = spps;
    g_reenter_seen_count = 0xFFFFFFFFu;
    CHECK(((m_init_file_keys)((com_iface *)if_keys)->vt[3])(
        if_keys, L"C:\\SyncRoot\\file.bin", STGM_CREATE_V, &k_pkey_k1, 1u) == S_OK);
    CHECK(wcscmp(g_last_handler_path, L"C:\\SyncRoot\\file.bin") == 0);
    CHECK(wcscmp(g_last_prop_path, L"C:\\SyncRoot\\file.bin") == 0);
    CHECK(g_retrieve_calls == 1u);
    CHECK(g_reenter_seen_count == 0u);

    // k1 is prefetched in cache -> GetValue serves without another RetrieveProperties call.
    raw_pv got_pv;
    memset(&got_pv, 0, sizeof(got_pv));
    CHECK(((m_ps_get_val)((com_iface *)spps)->vt[5])(spps, &k_pkey_k1, &got_pv) == S_OK);
    CHECK(got_pv.vt == VT_UI4_V && got_pv.u.ulVal == 111u);
    CHECK(g_retrieve_calls == 1u);

    // PKEY_Null resolves to VT_EMPTY without querying provider.
    CHECK(((m_ps_get_val)((com_iface *)spps)->vt[5])(spps, &k_pkey_null, &got_pv) == S_OK);
    CHECK(got_pv.vt == VT_EMPTY_V && g_retrieve_calls == 1u);

    // Lazy GetValue(k2) calls RetrieveProperties once, then caches.
    CHECK(((m_ps_get_val)((com_iface *)spps)->vt[5])(spps, &k_pkey_k2, &got_pv) == S_OK);
    CHECK(got_pv.vt == VT_UI4_V && got_pv.u.ulVal == 222u && g_retrieve_calls == 2u);
    CHECK(((m_ps_get_val)((com_iface *)spps)->vt[5])(spps, &k_pkey_k2, &got_pv) == S_OK);
    CHECK(got_pv.vt == VT_UI4_V && got_pv.u.ulVal == 222u && g_retrieve_calls == 2u);

    // Commit on read-only store (STGM_CREATE cleared) -> STG_E_ACCESSDENIED.
    CHECK(((m_ps_commit)((com_iface *)spps)->vt[7])(spps) == HR_STG_ACCESSDENIED);
    CHECK(g_save_calls == 0u);
    g_reenter_store = NULL;
    call_release(if_keys);
    call_release(if_file);
    call_release(spps);

    // Ordinal #947 instance with STGM_READWRITE: SetValue + GetCount/GetAt (unaligned) + Commit.
    void *spps2 = NULL;
    CHECK(p_create_spps_ord(&k_iid_ipropstore, &spps2) == S_OK && spps2 != NULL);
    void *if_file2 = NULL;
    CHECK(call_qi(spps2, &k_iid_iinit_file, &if_file2) == S_OK && if_file2);
    CHECK(((m_init_file)((com_iface *)if_file2)->vt[3])(
        if_file2, L"C:\\SyncRoot\\edit.bin", STGM_CREATE_V | STGM_READWRITE_V) == S_OK);
    raw_pv v3;
    memset(&v3, 0, sizeof(v3));
    v3.vt = VT_UI4_V;
    v3.u.ulVal = 333u;
    CHECK(((m_ps_set_val)((com_iface *)spps2)->vt[6])(spps2, &k_pkey_k3, &v3) == S_OK);
    CHECK(((m_ps_get_count)((com_iface *)spps2)->vt[3])(spps2, &cnt) == S_OK && cnt == 1u);
    memset(pk_raw, 0xA5, sizeof(pk_raw));
    CHECK(((m_ps_get_at)((com_iface *)spps2)->vt[4])(spps2, 0u, (raw_pkey *)(pk_raw + 1)) == S_OK);
    CHECK(pk_raw[0] == 0xA5 && pk_raw[sizeof(pk_raw) - 1] == 0xA5);
    memcpy(&got_pk, pk_raw + 1, sizeof(raw_pkey));
    CHECK(pkey_eq(&got_pk, &k_pkey_k3));

    g_reenter_store = spps2;
    g_reenter_seen_count = 0xFFFFFFFFu;
    CHECK(((m_ps_commit)((com_iface *)spps2)->vt[7])(spps2) == S_OK);
    CHECK(g_save_calls == 1u && g_saved_count == 1u && g_saved_k3_val == 333u);
    CHECK(g_reenter_seen_count == 1u);
    g_reenter_store = NULL;
    call_release(if_file2);
    call_release(spps2);

    // 4. Forged / stale headers, overlapping outputs, reentrant final Release,
    //    post-callback pointer revalidation, and init rollback checks.
    {
        // 4a. Forged aligned & +1 unaligned CSPD header + stale rejection.
        void *cspd_live = NULL;
        CHECK(p_cspd_id(L"ForgeProv", 55u, &k_iid_ipropdesc, &cspd_live) == S_OK && cspd_live);
        m_ref cspd_fn_add = (m_ref)((com_iface *)cspd_live)->vt[1];
        m_ref cspd_fn_rel = (m_ref)((com_iface *)cspd_live)->vt[2];
        m_pd_get_key cspd_fn_key = (m_pd_get_key)((com_iface *)cspd_live)->vt[3];
        BYTE forged_cspd[32];
        for (size_t off = 0; off <= 1; ++off) {
            memset(forged_cspd, 0, sizeof(forged_cspd));
            memcpy(forged_cspd + off, cspd_live, sizeof(void *));
            void *f = (void *)(forged_cspd + off);
            void *tmp_out = (void *)0x1;
            raw_pkey tmp_pk;
            CHECK(call_addref(f) == 0u);
            CHECK(call_release(f) == 0u);
            CHECK(call_qi(f, &k_iid_iunknown, &tmp_out) == E_INVALIDARG && tmp_out == NULL);
            CHECK(cspd_fn_key(f, &tmp_pk) == E_INVALIDARG);
        }
        // Overlapping outputs with live CSPD header & riid.
        GUID iid_copy = k_iid_ipropdesc;
        CHECK(call_qi(cspd_live, &iid_copy, (void **)((BYTE *)&iid_copy + 2)) == E_INVALIDARG);
        CHECK(guid_eq(&iid_copy, &k_iid_ipropdesc));
        CHECK(call_qi(cspd_live, &k_iid_iunknown, (void **)cspd_live) == E_INVALIDARG);
        CHECK(cspd_fn_key(cspd_live, (raw_pkey *)cspd_live) == E_INVALIDARG);
        // Live header intact + reentrant final Release inside GetDisplayName.
        g_release_cspd_in_cb = cspd_live;
        s_out = NULL;
        CHECK(((m_pd_get_str)((com_iface *)cspd_live)->vt[6])(cspd_live, &s_out) == S_OK && s_out);
        CHECK(wcscmp(s_out, L"Display(55):ForgeProv") == 0);
        p_co_free(s_out);
        s_out = NULL;
        CHECK(g_cspd_rel1 == 0u && g_cspd_rel2 == 0u && g_cspd_post_key_hr == E_INVALIDARG);
        // Stale pointer rejected without touching freed header.
        CHECK(cspd_fn_add(cspd_live) == 0u);
        CHECK(cspd_fn_rel(cspd_live) == 0u);
        CHECK(cspd_fn_key(cspd_live, &got_pk) == E_INVALIDARG);

        // 4b. Forged SPPS header + overlapping outputs + reentrant final Release during RetrieveProperties.
        void *spps_live = NULL;
        CHECK(p_create_spps(&k_iid_ipropstore, &spps_live) == S_OK && spps_live);
        void *spps_if = NULL;
        CHECK(call_qi(spps_live, &k_iid_iinit_file, &spps_if) == S_OK && spps_if);
        m_ref spps_fn_add = (m_ref)((com_iface *)spps_live)->vt[1];
        m_ref spps_fn_rel = (m_ref)((com_iface *)spps_live)->vt[2];
        m_ps_get_count spps_fn_cnt = (m_ps_get_count)((com_iface *)spps_live)->vt[3];
        m_init_file spps_fn_init = (m_init_file)((com_iface *)spps_if)->vt[3];
        BYTE forged_spps[48];
        for (size_t off = 0; off <= 1; ++off) {
            memset(forged_spps, 0, sizeof(forged_spps));
            memcpy(forged_spps + off, spps_live, 3u * sizeof(void *));
            void *fs = (void *)(forged_spps + off);
            void *ff = (void *)(forged_spps + off + sizeof(void *));
            DWORD tmp_cnt = 9u;
            CHECK(call_addref(fs) == 0u);
            CHECK(call_release(fs) == 0u);
            CHECK(spps_fn_cnt(fs, &tmp_cnt) == E_INVALIDARG && tmp_cnt == 0u);
            CHECK(spps_fn_init(ff, L"C:\\SyncRoot\\f.bin", 0u) == E_INVALIDARG);
        }
        // Factory overlapping riid & ppv.
        GUID spps_iid_copy = k_iid_ipropstore;
        CHECK(p_create_spps(&spps_iid_copy, (void **)((BYTE *)&spps_iid_copy + 4)) == E_INVALIDARG);
        CHECK(guid_eq(&spps_iid_copy, &k_iid_ipropstore));
        // GetValue overlapping key_ptr & pv_out, and overlapping spps header.
        BYTE ov_buf[40];
        memcpy(ov_buf + 4, &k_pkey_k1, sizeof(raw_pkey));
        CHECK(((m_ps_get_val)((com_iface *)spps_live)->vt[5])(
            spps_live, (const raw_pkey *)(ov_buf + 4), (raw_pv *)ov_buf) == E_INVALIDARG);
        CHECK(memcmp(ov_buf + 4, &k_pkey_k1, sizeof(raw_pkey)) == 0);
        CHECK(((m_ps_get_val)((com_iface *)spps_live)->vt[5])(
            spps_live, &k_pkey_k1, (raw_pv *)spps_live) == E_INVALIDARG);

        CHECK(spps_fn_init(spps_if, L"C:\\SyncRoot\\reenter.bin", 0u) == S_OK);
        CHECK(call_release(spps_if) == 1u);
        g_release_spps_in_cb = spps_live;
        memset(&got_pv, 0, sizeof(got_pv));
        CHECK(((m_ps_get_val)((com_iface *)spps_live)->vt[5])(spps_live, &k_pkey_k2, &got_pv) == S_OK);
        CHECK(got_pv.vt == VT_UI4_V && got_pv.u.ulVal == 222u);
        CHECK(g_spps_rel1 == 0u && g_spps_rel2 == 0u);
        CHECK(spps_fn_add(spps_live) == 0u && spps_fn_rel(spps_live) == 0u);
        CHECK(spps_fn_cnt(spps_live, &cnt) == E_INVALIDARG);

        // 4c. Reentrant final Release during SPPS teardown (mph_release).
        void *spps_td = NULL;
        CHECK(p_create_spps(&k_iid_ipropstore, &spps_td) == S_OK && spps_td);
        void *if_td = NULL;
        CHECK(call_qi(spps_td, &k_iid_iinit_file, &if_td) == S_OK && if_td);
        CHECK(((m_init_file)((com_iface *)if_td)->vt[3])(if_td, L"C:\\SyncRoot\\td.bin", 0u) == S_OK);
        CHECK(call_release(if_td) == 1u);
        g_teardown_spps_addref = (m_ref)((com_iface *)spps_td)->vt[1];
        g_teardown_spps_release = (m_ref)((com_iface *)spps_td)->vt[2];
        g_teardown_spps_get_count = (m_ps_get_count)((com_iface *)spps_td)->vt[3];
        g_teardown_reenter_ran = 0u;
        g_teardown_spps = spps_td;
        CHECK(call_release(spps_td) == 0u);
        CHECK(g_teardown_reenter_ran == 1u);
        CHECK(g_teardown_rel_ret == 0u && g_teardown_add_ret == 0u && g_teardown_cnt_hr == E_INVALIDARG);

        // 4d. Post-callback output pointer revalidation + rollback via VirtualProtect.
        BYTE *cb_page = (BYTE *)VirtualAlloc(
            NULL, GUARD_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(cb_page != NULL);
        void *pd_prot = NULL;
        CHECK(p_cspd_id(L"ProtProv", 8u, &k_iid_ipropdesc, &pd_prot) == S_OK && pd_prot);
        g_protect_page_in_display = cb_page;
        CHECK(((m_pd_get_str)((com_iface *)pd_prot)->vt[6])(pd_prot, (LPWSTR *)cb_page) == E_POINTER);
        call_release(pd_prot);

        CHECK(VirtualProtect(cb_page, GUARD_STRIDE, PAGE_READWRITE, &old_prot));
        void *spps_prot = NULL;
        CHECK(p_create_spps(&k_iid_ipropstore, &spps_prot) == S_OK && spps_prot);
        void *if_prot = NULL;
        CHECK(call_qi(spps_prot, &k_iid_iinit_file, &if_prot) == S_OK && if_prot);
        CHECK(((m_init_file)((com_iface *)if_prot)->vt[3])(if_prot, L"C:\\SyncRoot\\prot.bin", 0u) == S_OK);
        DWORD prev_ret = g_retrieve_calls;
        g_protect_page_in_retrieve = cb_page;
        CHECK(((m_ps_get_val)((com_iface *)spps_prot)->vt[5])(
            spps_prot, &k_pkey_k2, (raw_pv *)cb_page) == E_POINTER);
        CHECK(g_retrieve_calls == prev_ret + 1u);
        // k2 was NOT cached on rollback; next GetValue calls RetrieveProperties again.
        memset(&got_pv, 0, sizeof(got_pv));
        CHECK(((m_ps_get_val)((com_iface *)spps_prot)->vt[5])(spps_prot, &k_pkey_k2, &got_pv) == S_OK);
        CHECK(g_retrieve_calls == prev_ret + 2u && got_pv.vt == VT_UI4_V && got_pv.u.ulVal == 222u);
        call_release(if_prot);
        call_release(spps_prot);
        CHECK(VirtualFree(cb_page, 0, MEM_RELEASE));

        // 4e. Rollback on failed Initialize and failed InitializeFileWithPropertyKeys.
        void *spps_rb = NULL;
        CHECK(p_create_spps(&k_iid_ipropstore, &spps_rb) == S_OK && spps_rb);
        void *if_rb = NULL, *ik_rb = NULL;
        CHECK(call_qi(spps_rb, &k_iid_iinit_file, &if_rb) == S_OK && if_rb);
        CHECK(call_qi(spps_rb, &k_iid_iinit_file_keys, &ik_rb) == S_OK && ik_rb);
        g_fail_retrieve = E_FAIL;
        CHECK(((m_init_file_keys)((com_iface *)ik_rb)->vt[3])(
            ik_rb, L"C:\\SyncRoot\\rb.bin", STGM_READWRITE_V, &k_pkey_k1, 1u) == E_FAIL);
        g_fail_retrieve = S_OK;
        CHECK(((m_ps_get_count)((com_iface *)spps_rb)->vt[3])(spps_rb, &cnt) == HR_UNEXPECTED);

        CHECK(((m_init_file_keys)((com_iface *)ik_rb)->vt[3])(
            ik_rb, L"C:\\SyncRoot\\rb.bin", 0u, &k_pkey_k1, 1u) == S_OK);
        g_fail_get_handler = E_FAIL;
        CHECK(((m_init_file)((com_iface *)if_rb)->vt[3])(
            if_rb, L"C:\\SyncRoot\\rb_new.bin", STGM_READWRITE_V) == E_FAIL);
        g_fail_get_handler = S_OK;
        // Read-only mode & cached k1 preserved after failed re-initialize.
        CHECK(((m_ps_commit)((com_iface *)spps_rb)->vt[7])(spps_rb) == HR_STG_ACCESSDENIED);
        memset(&got_pv, 0, sizeof(got_pv));
        CHECK(((m_ps_get_val)((com_iface *)spps_rb)->vt[5])(spps_rb, &k_pkey_k1, &got_pv) == S_OK);
        CHECK(got_pv.vt == VT_UI4_V && got_pv.u.ulVal == 111u);
        call_release(ik_rb);
        call_release(if_rb);
        call_release(spps_rb);
    }

    // Revoke CLSID_SyncRootManager -> GetDisplayName & Initialize fail with REGDB_E_CLASSNOTREG.
    CHECK(p_co_revoke(reg_cookie) == S_OK);
    s_out = (LPWSTR)0x1;
    CHECK(((m_pd_get_str)((com_iface *)pd_id)->vt[6])(pd_id, &s_out) == HR_CLASSNOTREG);
    CHECK(s_out == NULL);
    call_release(pd_id);

    void *spps3 = NULL;
    CHECK(p_create_spps(&k_iid_iinit_file, &spps3) == S_OK && spps3);
    CHECK(((m_init_file)((com_iface *)spps3)->vt[3])(spps3, L"C:\\SyncRoot\\x.bin", 0u) == HR_CLASSNOTREG);
    call_release(spps3);

    // Factory pointer & guard-page checks.
    CHECK(p_create_spps(&k_iid_ipropstore, NULL) == E_POINTER);
    CHECK(p_create_spps(NULL, &neg) == E_POINTER && neg == NULL);
    CHECK(p_create_spps(&k_iid_ipropstore, (void **)guard) == E_POINTER);
    CHECK(p_create_spps(&k_iid_ipropdesc, &neg) == E_NOINTERFACE && neg == NULL);

    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    p_co_uninit();
    puts("PASS zero_prop171");
    return 0;
}
