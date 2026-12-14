// Dynamic Win64 guest checks for verified retail x64 propsys.dll ordinal-only
// property-provider and property-description-list factories:
//   #400 PSCreatePropertyProvider          (RVA 0x2e6a0)
//   #415 PSCreateAggregatePropertyProvider (RVA 0x69b70)
//   #416 PSCreatePropertyDescriptionList   (RVA 0x5dda0)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define HR_INPLACE_TRUNCATED      ((HRESULT)0x000401A0u)
#define HR_ELEMENTNOTFOUND        ((HRESULT)0x8002802Bu)
#define HR_TYPE_OUTOFBOUNDS       ((HRESULT)0x80028CA1u)
#define HR_STG_ACCESSDENIED       ((HRESULT)0x80030005u)
#define HR_UNEXPECTED             ((HRESULT)0x8000FFFFu)
#define SCODE_NOTACOLLECTION      0x80020011u

#define RAW_VT_EMPTY    0u
#define RAW_VT_ERROR    10u
#define RAW_VT_UI4      19u
#define RAW_VT_UI8      21u
#define RAW_VT_LPWSTR   31u
#define RAW_VT_FILETIME 64u
#define RAW_VT_VECTOR   0x1000u
#define RAW_VT_BYREF    0x4000u

typedef struct {
    void *const *vt;
} ComIface;

typedef struct {
    uint16_t vt;
    uint16_t r1;
    uint16_t r2;
    uint16_t r3;
    union {
        uint32_t ulVal;
        uint64_t uhVal;
        FILETIME filetime;
        LPWSTR pwszVal;
        struct {
            uint32_t count;
            uint32_t pad;
            void *ptr;
        } vec;
    } u;
} RawPropVariant;

typedef struct {
    GUID fmtid;
    DWORD pid;
} RawPropertyKey;

typedef struct {
    const RawPropertyKey *pkey;
    DWORD mask;
    DWORD flags;
} RawPropListElement;

_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(RawPropVariant) == 24, "Win64 PROPVARIANT size");
_Static_assert(sizeof(RawPropertyKey) == 20, "Win64 PROPERTYKEY size");
_Static_assert(sizeof(RawPropListElement) == 16, "Win64 PROPLIST_ELEMENT size");
_Static_assert(offsetof(RawPropListElement, mask) == 8, "PROPLIST_ELEMENT.mask offset");
_Static_assert(offsetof(RawPropListElement, flags) == 12, "PROPLIST_ELEMENT.flags offset");

// Retail ordinal-only propsys.dll signatures
typedef HRESULT (WINAPI *ord400_fn)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *ord415_fn)(const GUID *, void **);
typedef HRESULT (WINAPI *ord416_fn)(const GUID *, void **);

// Documented helper imports
typedef HRESULT (WINAPI *co_init_ex_fn)(LPVOID, DWORD);
typedef void    (WINAPI *co_uninit_fn)(void);
typedef LPVOID  (WINAPI *cotask_alloc_fn)(SIZE_T);
typedef void    (WINAPI *cotask_free_fn)(LPVOID);
typedef HRESULT (WINAPI *pv_clear_fn)(RawPropVariant *);
typedef HRESULT (WINAPI *pv_copy_fn)(RawPropVariant *, const RawPropVariant *);
typedef HRESULT (WINAPI *ps_create_mem_store_fn)(const GUID *, void **);
typedef HRESULT (WINAPI *init_pv_str_fn)(LPCWSTR, RawPropVariant *);
typedef HRESULT (WINAPI *init_pv_u64_fn)(ULONGLONG, RawPropVariant *);
typedef HRESULT (WINAPI *init_pv_strvec_fn)(const LPCWSTR *, ULONG, RawPropVariant *);
typedef HRESULT (WINAPI *init_pv_ft_fn)(const FILETIME *, RawPropVariant *);

// COM vtable method types
typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *addref_fn)(void *);
typedef ULONG   (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *ps_get_count_fn)(void *, DWORD *);
typedef HRESULT (WINAPI *ps_get_at_fn)(void *, DWORD, RawPropertyKey *);
typedef HRESULT (WINAPI *ps_get_val_fn)(void *, const RawPropertyKey *, RawPropVariant *);
typedef HRESULT (WINAPI *ps_set_val_fn)(void *, const RawPropertyKey *, const RawPropVariant *);
typedef HRESULT (WINAPI *ps_commit_fn)(void *);
typedef HRESULT (WINAPI *pp_get_val_obj_fn)(void *, const RawPropertyKey *, const GUID *, void **);
typedef HRESULT (WINAPI *psc_set_state_fn)(void *, const RawPropertyKey *, DWORD);
typedef HRESULT (WINAPI *pp_set_cache_fn)(void *, void *);
typedef HRESULT (WINAPI *pp_init_del_fn)(void *, void *);
typedef HRESULT (WINAPI *caps_writable_fn)(void *, const RawPropertyKey *);
typedef HRESULT (WINAPI *diag_get_val_path_fn)(void *, const RawPropertyKey *, RawPropVariant *, BOOL, LPWSTR *);
typedef HRESULT (WINAPI *diag_get_named_path_fn)(void *, LPCWSTR, RawPropVariant *, BOOL, LPWSTR *);
typedef HRESULT (WINAPI *classid_get_fn)(void *, LPWSTR *);
typedef HRESULT (WINAPI *pvobj_get_key_fn)(void *, RawPropertyKey *);
typedef HRESULT (WINAPI *pvobj_get_val_fn)(void *, RawPropVariant *);
typedef HRESULT (WINAPI *pvobj_init_val_fn)(void *, const RawPropVariant *);
typedef HRESULT (WINAPI *mv_get_count_fn)(void *, int *);
typedef HRESULT (WINAPI *mv_get_at_fn)(void *, int, RawPropVariant *);
typedef HRESULT (WINAPI *agg_add_store_fn)(void *, void *);
typedef HRESULT (WINAPI *agg_init_items_fn)(void *, void *, DWORD);
typedef HRESULT (WINAPI *cont_get_count_fn)(void *, DWORD *);
typedef HRESULT (WINAPI *cont_get_at_fn)(void *, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *pdl_get_count_fn)(void *, UINT *);
typedef HRESULT (WINAPI *pdl_get_at_fn)(void *, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *pdl_init_items_fn)(void *, void *, const RawPropertyKey *);
typedef HRESULT (WINAPI *pdl_init_str_fn)(void *, LPCWSTR);
typedef HRESULT (WINAPI *pdl_init_keys_fn)(void *, void *);
typedef HRESULT (WINAPI *pdl_add_prop_fn)(void *, void *);
typedef HRESULT (WINAPI *pdl_override_fn)(void *, const void *, UINT);
typedef HRESULT (WINAPI *pks_get_count_fn)(void *, int *);
typedef HRESULT (WINAPI *pks_get_at_fn)(void *, int, RawPropertyKey *);
typedef HRESULT (WINAPI *pks_key_fn)(void *, const RawPropertyKey *);
typedef HRESULT (WINAPI *pks_del_fn)(void *, int);
typedef HRESULT (WINAPI *enum_next_fn)(void *, ULONG, void **, ULONG *);
typedef HRESULT (WINAPI *enum_skip_fn)(void *, ULONG);
typedef HRESULT (WINAPI *enum_reset_fn)(void *);
typedef HRESULT (WINAPI *enum_clone_fn)(void *, void **);
typedef HRESULT (WINAPI *pd_get_view_flags_fn)(void *, DWORD *);

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name)

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(propsys, MAKEINTRESOURCEA(ord)); \
    CHECK(var && !GetProcAddress(propsys, "#" #ord) && !GetProcAddress(propsys, hidden))

static const GUID kIidUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidMarshal =
    { 0x00000003, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidEnumUnknown =
    { 0x00000100, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidPropStore =
    { 0x886D8EEB, 0x8CF2, 0x4446, { 0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99 } };
static const GUID kIidPropStoreCache =
    { 0x3017056D, 0x9A91, 0x4E90, { 0x93, 0x7D, 0x74, 0x6C, 0x72, 0xAB, 0xBF, 0x4F } };
static const GUID kIidPropStoreCaps =
    { 0xC8E2D566, 0x186E, 0x4D49, { 0xBF, 0x41, 0x69, 0x09, 0xEA, 0xD5, 0x6A, 0xCC } };
static const GUID kIidPropProvider =
    { 0x44140B42, 0x9155, 0x4D7A, { 0xB9, 0x52, 0x55, 0x77, 0x9D, 0x77, 0x8B, 0x7B } };
static const GUID kIidPropStoreInit =
    { 0xF06A4B42, 0xCA85, 0x47FD, { 0xA3, 0x5C, 0xCC, 0x3C, 0x45, 0x89, 0x38, 0xDB } };
static const GUID kIidPropStoreDiag =
    { 0xCD0188D2, 0xAEC9, 0x4C3B, { 0x8B, 0x58, 0xB7, 0x9C, 0xE8, 0x00, 0xD0, 0xB6 } };
static const GUID kIidClassIdentity =
    { 0x37941AB6, 0xDADC, 0x47A5, { 0x8F, 0x42, 0x3F, 0x9E, 0xE5, 0x96, 0x62, 0x24 } };
static const GUID kIidInitDelegate =
    { 0x465A756D, 0x45AD, 0x4305, { 0x85, 0xFD, 0xD3, 0x32, 0x16, 0x50, 0xF3, 0xB7 } };
static const GUID kIidPropValue =
    { 0x7AF7F355, 0x1066, 0x4E17, { 0xB1, 0xF2, 0x19, 0xFE, 0x2F, 0x09, 0x9C, 0xD2 } };
static const GUID kIidMultipleValues =
    { 0xAD4AE633, 0x00BF, 0x4BB6, { 0xB5, 0x27, 0x91, 0xA0, 0xE2, 0x8A, 0x6C, 0x78 } };
static const GUID kIidStoreContainer =
    { 0xDC6044C7, 0x1606, 0x4B00, { 0xB4, 0x3D, 0xA5, 0xF4, 0x61, 0xC7, 0x67, 0x66 } };
static const GUID kIidInitWithStores =
    { 0xB8158717, 0x9161, 0x46FD, { 0xB8, 0xD2, 0x26, 0xD4, 0x21, 0x85, 0xBC, 0x69 } };
static const GUID kIidInitWithItemArray =
    { 0x8C59322F, 0xF915, 0x4757, { 0x99, 0x25, 0x4F, 0xB4, 0xDF, 0x1D, 0xD7, 0xD7 } };
static const GUID kIidPropDesc =
    { 0x6F79D558, 0x3E96, 0x4549, { 0xA1, 0xD1, 0x7D, 0x75, 0xD2, 0x28, 0x88, 0x14 } };
static const GUID kIidPropDescList =
    { 0x1F9FC1D0, 0xC39B, 0x4B26, { 0x81, 0x7F, 0x01, 0x19, 0x67, 0xD3, 0x44, 0x0E } };
static const GUID kIidPropDescListInit =
    { 0x1C943EB9, 0x337C, 0x46DE, { 0xA8, 0x5A, 0x77, 0x94, 0x2B, 0x03, 0x90, 0x99 } };
static const GUID kIidPropKeyStore =
    { 0x75BD59AA, 0xF23B, 0x4963, { 0xAB, 0xA4, 0x0B, 0x35, 0x57, 0x52, 0xA9, 0x1B } };
static const GUID kIidSetPropDescList =
    { 0x706DB0C9, 0xEBD7, 0x4B5E, { 0x82, 0xCC, 0x0F, 0xE1, 0xB9, 0x32, 0xF4, 0x55 } };
static const GUID kIidShellItem2 =
    { 0x7E9FB0D3, 0x919F, 0x4307, { 0xAB, 0x2E, 0x9B, 0x18, 0x60, 0x31, 0x0C, 0x93 } };
static const GUID kIidBogus =
    { 0x12345678, 0x9ABC, 0xDEF0, { 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88 } };

static const GUID kFmtidStorage =
    { 0xB725F130, 0x47EF, 0x101A, { 0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC } };
static const GUID kFmtidSummary =
    { 0xF29F85E0, 0x4FF9, 0x1068, { 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9 } };
static const GUID kFmtidPropList =
    { 0xC9944A21, 0xA406, 0x48FE, { 0x82, 0x25, 0xAE, 0xC7, 0xE2, 0x4C, 0x21, 0x1B } };

static cotask_alloc_fn g_cotask_alloc = NULL;
static pv_copy_fn      g_pv_copy      = NULL;
static pv_clear_fn     g_pv_clear     = NULL;

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    ComIface *ci = (ComIface *)obj;
    return ((qi_fn)ci->vt[0])(obj, iid, out);
}

static ULONG com_addref(void *obj) {
    ComIface *ci = (ComIface *)obj;
    return ((addref_fn)ci->vt[1])(obj);
}

static ULONG com_release(void *obj) {
    ComIface *ci = (ComIface *)obj;
    return ((release_fn)ci->vt[2])(obj);
}

static BOOL pkey_eq(const RawPropertyKey *a, const RawPropertyKey *b) {
    return a->pid == b->pid && memcmp(&a->fmtid, &b->fmtid, sizeof(GUID)) == 0;
}

static LPWSTR dup_cotask_wstr(LPCWSTR src) {
    size_t len = wcslen(src);
    LPWSTR mem = (LPWSTR)g_cotask_alloc((len + 1) * sizeof(WCHAR));
    if (mem) {
        memcpy(mem, src, (len + 1) * sizeof(WCHAR));
    }
    return mem;
}

// ---- Guest COM IPropertyStore + IPropertyStoreCapabilities + IObjectWithClassIdentity ----

typedef struct {
    void *const *vt_store;
    void *const *vt_caps;
    void *const *vt_cid;
    LONG refs;
    LONG commit_calls;
    BOOL writable;
    RawPropertyKey key;
    RawPropVariant val;
    LPCWSTR class_id;
} GuestPropStore;

static GuestPropStore *gps_from_caps(void *p) {
    return (GuestPropStore *)((char *)p - offsetof(GuestPropStore, vt_caps));
}
static GuestPropStore *gps_from_cid(void *p) {
    return (GuestPropStore *)((char *)p - offsetof(GuestPropStore, vt_cid));
}

static HRESULT WINAPI gps_qi(void *self, const GUID *iid, void **out) {
    GuestPropStore *s = (GuestPropStore *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &kIidUnknown, sizeof(GUID)) == 0 ||
        memcmp(iid, &kIidPropStore, sizeof(GUID)) == 0) {
        s->refs++;
        *out = &s->vt_store;
        return S_OK;
    }
    if (memcmp(iid, &kIidPropStoreCaps, sizeof(GUID)) == 0) {
        s->refs++;
        *out = &s->vt_caps;
        return S_OK;
    }
    if (memcmp(iid, &kIidClassIdentity, sizeof(GUID)) == 0) {
        s->refs++;
        *out = &s->vt_cid;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gps_addref(void *self) {
    return (ULONG)(++((GuestPropStore *)self)->refs);
}

static ULONG WINAPI gps_release(void *self) {
    return (ULONG)(--((GuestPropStore *)self)->refs);
}

static HRESULT WINAPI gps_get_count(void *self, DWORD *pc) {
    GuestPropStore *s = (GuestPropStore *)self;
    if (!pc) return E_POINTER;
    *pc = (s->val.vt != RAW_VT_EMPTY) ? 1u : 0u;
    return S_OK;
}

static HRESULT WINAPI gps_get_at(void *self, DWORD idx, RawPropertyKey *pk) {
    GuestPropStore *s = (GuestPropStore *)self;
    if (!pk) return E_POINTER;
    if (idx != 0 || s->val.vt == RAW_VT_EMPTY) return E_INVALIDARG;
    *pk = s->key;
    return S_OK;
}

static HRESULT WINAPI gps_get_val(void *self, const RawPropertyKey *pk, RawPropVariant *pv) {
    GuestPropStore *s = (GuestPropStore *)self;
    if (!pk || !pv) return E_POINTER;
    memset(pv, 0, sizeof(*pv));
    if (s->val.vt != RAW_VT_EMPTY && pkey_eq(pk, &s->key)) {
        return g_pv_copy(pv, &s->val);
    }
    return S_OK;
}

static HRESULT WINAPI gps_set_val(void *self, const RawPropertyKey *pk, const RawPropVariant *pv) {
    GuestPropStore *s = (GuestPropStore *)self;
    if (!pk || !pv) return E_POINTER;
    if (!s->writable) return HR_STG_ACCESSDENIED;
    g_pv_clear(&s->val);
    s->key = *pk;
    return g_pv_copy(&s->val, pv);
}

static HRESULT WINAPI gps_commit(void *self) {
    GuestPropStore *s = (GuestPropStore *)self;
    s->commit_calls++;
    return s->writable ? S_OK : HR_STG_ACCESSDENIED;
}

static HRESULT WINAPI gps_caps_qi(void *p, const GUID *iid, void **out) {
    return gps_qi(gps_from_caps(p), iid, out);
}
static ULONG WINAPI gps_caps_addref(void *p) { return gps_addref(gps_from_caps(p)); }
static ULONG WINAPI gps_caps_release(void *p) { return gps_release(gps_from_caps(p)); }
static HRESULT WINAPI gps_caps_writable(void *p, const RawPropertyKey *pk) {
    (void)pk;
    return gps_from_caps(p)->writable ? S_OK : S_FALSE;
}

static HRESULT WINAPI gps_cid_qi(void *p, const GUID *iid, void **out) {
    return gps_qi(gps_from_cid(p), iid, out);
}
static ULONG WINAPI gps_cid_addref(void *p) { return gps_addref(gps_from_cid(p)); }
static ULONG WINAPI gps_cid_release(void *p) { return gps_release(gps_from_cid(p)); }
static HRESULT WINAPI gps_cid_get(void *p, LPWSTR *out) {
    if (!out) return E_POINTER;
    *out = dup_cotask_wstr(gps_from_cid(p)->class_id);
    return *out ? S_OK : E_OUTOFMEMORY;
}

static void *const g_gps_store_vtbl[8] = {
    (void *)gps_qi,
    (void *)gps_addref,
    (void *)gps_release,
    (void *)gps_get_count,
    (void *)gps_get_at,
    (void *)gps_get_val,
    (void *)gps_set_val,
    (void *)gps_commit,
};
static void *const g_gps_caps_vtbl[4] = {
    (void *)gps_caps_qi,
    (void *)gps_caps_addref,
    (void *)gps_caps_release,
    (void *)gps_caps_writable,
};
static void *const g_gps_cid_vtbl[4] = {
    (void *)gps_cid_qi,
    (void *)gps_cid_addref,
    (void *)gps_cid_release,
    (void *)gps_cid_get,
};

// ---- Guest COM IShellItem2 + IShellItemArray for #415 & #416 ----

typedef struct {
    void *const *vt;
    LONG refs;
    void *prop_store;
    LPCWSTR prop_list_str;
} GuestShellItem;

static HRESULT WINAPI gsi_qi(void *self, const GUID *iid, void **out) {
    GuestShellItem *it = (GuestShellItem *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &kIidUnknown, sizeof(GUID)) == 0 ||
        memcmp(iid, &kIidShellItem2, sizeof(GUID)) == 0) {
        it->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gsi_addref(void *self) { return (ULONG)(++((GuestShellItem *)self)->refs); }
static ULONG WINAPI gsi_release(void *self) { return (ULONG)(--((GuestShellItem *)self)->refs); }
static HRESULT WINAPI gsi_stub(void *self) { (void)self; return E_NOTIMPL; }

static HRESULT WINAPI gsi_get_prop_store(void *self, DWORD flags, const GUID *riid, void **ppv) {
    GuestShellItem *it = (GuestShellItem *)self;
    (void)flags;
    if (!it->prop_store) return E_FAIL;
    return com_qi(it->prop_store, riid, ppv);
}

static HRESULT WINAPI gsi_get_string(void *self, const RawPropertyKey *pk, LPWSTR *ppsz) {
    GuestShellItem *it = (GuestShellItem *)self;
    (void)pk;
    if (!ppsz) return E_POINTER;
    *ppsz = dup_cotask_wstr(it->prop_list_str);
    return *ppsz ? S_OK : E_OUTOFMEMORY;
}

static void *const g_gsi_vtbl[18] = {
    (void *)gsi_qi,            // 0 QueryInterface
    (void *)gsi_addref,        // 1 AddRef
    (void *)gsi_release,       // 2 Release
    (void *)gsi_stub,          // 3 BindToHandler
    (void *)gsi_stub,          // 4 GetParent
    (void *)gsi_stub,          // 5 GetDisplayName
    (void *)gsi_stub,          // 6 GetAttributes
    (void *)gsi_stub,          // 7 Compare
    (void *)gsi_get_prop_store,// 8 GetPropertyStore
    (void *)gsi_stub,          // 9 GetPropertyStoreWithCreateObject
    (void *)gsi_stub,          // 10 GetPropertyStoreForKeys
    (void *)gsi_stub,          // 11 GetPropertyDescriptionList
    (void *)gsi_stub,          // 12 Update
    (void *)gsi_stub,          // 13 GetProperty
    (void *)gsi_stub,          // 14 GetCLSID
    (void *)gsi_stub,          // 15 GetFileTime
    (void *)gsi_stub,          // 16 GetInt32
    (void *)gsi_get_string,    // 17 GetString
};

typedef struct {
    void *const *vt;
    LONG refs;
    GuestShellItem *items[2];
    DWORD count;
} GuestShellItemArray;

static HRESULT WINAPI gsia_qi(void *self, const GUID *iid, void **out) {
    GuestShellItemArray *a = (GuestShellItemArray *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &kIidUnknown, sizeof(GUID)) == 0) {
        a->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gsia_addref(void *self) { return (ULONG)(++((GuestShellItemArray *)self)->refs); }
static ULONG WINAPI gsia_release(void *self) { return (ULONG)(--((GuestShellItemArray *)self)->refs); }
static HRESULT WINAPI gsia_stub(void *self) { (void)self; return E_NOTIMPL; }
static HRESULT WINAPI gsia_get_count(void *self, DWORD *pc) {
    if (!pc) return E_POINTER;
    *pc = ((GuestShellItemArray *)self)->count;
    return S_OK;
}
static HRESULT WINAPI gsia_get_item_at(void *self, DWORD idx, void **out) {
    GuestShellItemArray *a = (GuestShellItemArray *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (idx >= a->count) return E_INVALIDARG;
    a->items[idx]->refs++;
    *out = a->items[idx];
    return S_OK;
}

static void *const g_gsia_vtbl[10] = {
    (void *)gsia_qi,          // 0 QueryInterface
    (void *)gsia_addref,      // 1 AddRef
    (void *)gsia_release,     // 2 Release
    (void *)gsia_stub,        // 3 BindToHandler
    (void *)gsia_stub,        // 4 GetPropertyStore
    (void *)gsia_stub,        // 5 GetPropertyDescriptionList
    (void *)gsia_stub,        // 6 GetAttributes
    (void *)gsia_get_count,   // 7 GetCount
    (void *)gsia_get_item_at, // 8 GetItemAt
    (void *)gsia_stub,        // 9 EnumItems
};

// ---- Adversarial guest COM objects for callback/reentrancy/rollback checks ----

typedef struct {
    void *const *vt;
    LONG refs;
    void *release_on_get;
    void *release_on_qi;
    void *qi_delegate_store;
    void *protect_page;
    BOOL return_bad_variant;
    ULONG reentry_addref;
    HRESULT reentry_count_hr;
} EvilPropStore;

static HRESULT WINAPI eps_qi(void *self, const GUID *iid, void **out) {
    EvilPropStore *e = (EvilPropStore *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (e->release_on_qi) {
        void *target = e->release_on_qi;
        e->release_on_qi = NULL;
        com_release(target);
    }
    if (e->qi_delegate_store && memcmp(iid, &kIidPropStore, sizeof(GUID)) == 0) {
        return com_qi(e->qi_delegate_store, iid, out);
    }
    if (memcmp(iid, &kIidUnknown, sizeof(GUID)) == 0 ||
        memcmp(iid, &kIidPropStore, sizeof(GUID)) == 0) {
        e->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI eps_addref(void *self) { return (ULONG)(++((EvilPropStore *)self)->refs); }
static ULONG WINAPI eps_release(void *self) { return (ULONG)(--((EvilPropStore *)self)->refs); }
static HRESULT WINAPI eps_get_count(void *self, DWORD *pc) {
    (void)self;
    if (!pc) return E_POINTER;
    *pc = 0;
    return S_OK;
}
static HRESULT WINAPI eps_get_at(void *self, DWORD idx, RawPropertyKey *pk) {
    (void)self; (void)idx; (void)pk;
    return E_INVALIDARG;
}
static HRESULT WINAPI eps_get_val(void *self, const RawPropertyKey *pk, RawPropVariant *pv) {
    EvilPropStore *e = (EvilPropStore *)self;
    (void)pk;
    if (!pv) return E_POINTER;
    memset(pv, 0, sizeof(*pv));
    if (e->release_on_get) {
        void *target = e->release_on_get;
        e->release_on_get = NULL;
        com_release(target);
        e->reentry_addref = com_addref(target);
        DWORD cnt = 99;
        e->reentry_count_hr = ((ps_get_count_fn)((ComIface *)target)->vt[3])(target, &cnt);
    }
    if (e->protect_page) {
        DWORD old_prot = 0;
        VirtualProtect(e->protect_page, 4096, PAGE_NOACCESS, &old_prot);
        e->protect_page = NULL;
    }
    if (e->return_bad_variant) {
        pv->vt = RAW_VT_LPWSTR;
        pv->u.pwszVal = (LPWSTR)(uintptr_t)0x1234u;
        return S_OK;
    }
    pv->vt = RAW_VT_UI8;
    pv->u.uhVal = 8888ULL;
    return S_OK;
}
static HRESULT WINAPI eps_set_val(void *self, const RawPropertyKey *pk, const RawPropVariant *pv) {
    (void)self; (void)pk; (void)pv;
    return S_OK;
}
static HRESULT WINAPI eps_commit(void *self) { (void)self; return S_OK; }

static void *const g_eps_vtbl[8] = {
    (void *)eps_qi,
    (void *)eps_addref,
    (void *)eps_release,
    (void *)eps_get_count,
    (void *)eps_get_at,
    (void *)eps_get_val,
    (void *)eps_set_val,
    (void *)eps_commit,
};

typedef struct {
    void *const *vt;
    LONG refs;
    RawPropertyKey keys[2];
    int count;
    void *release_on_get_at;
} GuestKeyStore;

static HRESULT WINAPI gks_qi(void *self, const GUID *iid, void **out) {
    GuestKeyStore *k = (GuestKeyStore *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &kIidUnknown, sizeof(GUID)) == 0 ||
        memcmp(iid, &kIidPropKeyStore, sizeof(GUID)) == 0) {
        k->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI gks_addref(void *self) { return (ULONG)(++((GuestKeyStore *)self)->refs); }
static ULONG WINAPI gks_release(void *self) { return (ULONG)(--((GuestKeyStore *)self)->refs); }
static HRESULT WINAPI gks_get_count(void *self, int *pc) {
    if (!pc) return E_POINTER;
    *pc = ((GuestKeyStore *)self)->count;
    return S_OK;
}
static HRESULT WINAPI gks_get_at(void *self, int idx, RawPropertyKey *pk) {
    GuestKeyStore *k = (GuestKeyStore *)self;
    if (!pk) return E_POINTER;
    if (k->release_on_get_at && idx == 0) {
        void *target = k->release_on_get_at;
        k->release_on_get_at = NULL;
        com_release(target);
    }
    if (idx < 0 || idx >= k->count) return E_INVALIDARG;
    *pk = k->keys[idx];
    return S_OK;
}

static void *const g_gks_vtbl[5] = {
    (void *)gks_qi,
    (void *)gks_addref,
    (void *)gks_release,
    (void *)gks_get_count,
    (void *)gks_get_at,
};

typedef struct {
    void *const *vt;
    LONG refs;
    void *protect_on_addref;
    RawPropertyKey key;
} ProtectPropDesc;

static HRESULT WINAPI ppd_qi(void *self, const GUID *iid, void **out) {
    ProtectPropDesc *d = (ProtectPropDesc *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &kIidUnknown, sizeof(GUID)) == 0 ||
        memcmp(iid, &kIidPropDesc, sizeof(GUID)) == 0) {
        d->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI ppd_addref(void *self) {
    ProtectPropDesc *d = (ProtectPropDesc *)self;
    if (d->protect_on_addref) {
        DWORD old_prot = 0;
        VirtualProtect(d->protect_on_addref, 4096, PAGE_NOACCESS, &old_prot);
        d->protect_on_addref = NULL;
    }
    return (ULONG)(++d->refs);
}
static ULONG WINAPI ppd_release(void *self) { return (ULONG)(--((ProtectPropDesc *)self)->refs); }
static HRESULT WINAPI ppd_get_key(void *self, RawPropertyKey *pk) {
    if (!pk) return E_POINTER;
    *pk = ((ProtectPropDesc *)self)->key;
    return S_OK;
}

static void *const g_ppd_vtbl[4] = {
    (void *)ppd_qi,
    (void *)ppd_addref,
    (void *)ppd_release,
    (void *)ppd_get_key,
};

int main(void) {
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    HMODULE propsys = LoadLibraryA("propsys.dll");
    CHECK(ole32 && propsys);

    BIND(ole32, CoInitializeEx, co_init_ex_fn);
    BIND(ole32, CoUninitialize, co_uninit_fn);
    BIND(ole32, CoTaskMemAlloc, cotask_alloc_fn);
    BIND(ole32, CoTaskMemFree, cotask_free_fn);
    BIND(ole32, PropVariantClear, pv_clear_fn);
    BIND(ole32, PropVariantCopy, pv_copy_fn);

    g_cotask_alloc = p_CoTaskMemAlloc;
    g_pv_copy = p_PropVariantCopy;
    g_pv_clear = p_PropVariantClear;

    BIND(propsys, PSCreateMemoryPropertyStore, ps_create_mem_store_fn);
    BIND(propsys, InitPropVariantFromString, init_pv_str_fn);
    BIND(propsys, InitPropVariantFromUInt64, init_pv_u64_fn);
    BIND(propsys, InitPropVariantFromStringVector, init_pv_strvec_fn);
    BIND(propsys, InitPropVariantFromFileTime, init_pv_ft_fn);

    // Anonymous ordinal-only slots #400, #415, #416.
    SLOT(ord400_fn, p400, 400, "PropsysOrdinal400");
    SLOT(ord415_fn, p415, 415, "PropsysOrdinal415");
    SLOT(ord416_fn, p416, 416, "PropsysOrdinal416");

    CHECK(SUCCEEDED(p_CoInitializeEx(NULL, 0)));

    const RawPropertyKey kSize   = { kFmtidStorage, 12 }; // System.Size (VT_UI8, SUM)
    const RawPropertyKey kDate   = { kFmtidStorage, 14 }; // System.DateModified (VT_FILETIME, MAX)
    const RawPropertyKey kTitle  = { kFmtidSummary, 2  }; // System.Title (VT_LPWSTR, DEFAULT)
    const RawPropertyKey kAuthor = { kFmtidSummary, 4  }; // System.Author (VT_VECTOR|VT_LPWSTR, multi)
    const RawPropertyKey kPropList = { kFmtidPropList, 2 }; // System.PropList.FullDetails

    // ---- 1. #400 PSCreatePropertyProvider with custom Win64 guest delegate ----
    {
        GuestPropStore gs;
        memset(&gs, 0, sizeof(gs));
        gs.vt_store = g_gps_store_vtbl;
        gs.vt_caps  = g_gps_caps_vtbl;
        gs.vt_cid   = g_gps_cid_vtbl;
        gs.refs     = 1;
        gs.writable = TRUE;
        gs.class_id = L"GuestStore";

        // Negative checks
        void *bad = (void *)(uintptr_t)0xdead;
        CHECK(p400(&gs, &kIidPropProvider, NULL) == E_POINTER);
        CHECK(p400(NULL, &kIidPropProvider, &bad) == E_INVALIDARG && bad == NULL);
        CHECK(p400(&gs, NULL, &bad) == E_INVALIDARG && bad == NULL);
        CHECK(p400(&gs, &kIidBogus, &bad) == E_NOINTERFACE && bad == NULL);
        CHECK(gs.refs == 1);

        // Positive creation into unaligned guest output buffer
        BYTE unaligned_out[16];
        memset(unaligned_out, 0, sizeof(unaligned_out));
        CHECK(p400(&gs, &kIidPropProvider, (void **)(unaligned_out + 1)) == S_OK);
        void *prov = NULL;
        memcpy(&prov, unaligned_out + 1, sizeof(void *));
        CHECK(prov != NULL && gs.refs == 2);

        // Attach memory cache via IPropertyStoreInit::SetCache
        void *cache_store = NULL;
        CHECK(p_PSCreateMemoryPropertyStore(&kIidPropStoreCache, &cache_store) == S_OK);
        void *init_if = NULL;
        CHECK(com_qi(prov, &kIidPropStoreInit, &init_if) == S_OK);
        CHECK(((pp_set_cache_fn)((ComIface *)init_if)->vt[3])(init_if, cache_store) == S_OK);
        com_release(init_if);

        // SetValue coerces string "12345" -> VT_UI8 for System.Size
        RawPropVariant pv_str;
        CHECK(p_InitPropVariantFromString(L"12345", &pv_str) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)prov)->vt[6])(prov, &kSize, &pv_str) == S_OK);
        p_PropVariantClear(&pv_str);
        CHECK(gs.val.vt == RAW_VT_UI8 && gs.val.u.uhVal == 12345ULL);

        // Commit forwards to guest delegate
        CHECK(((ps_commit_fn)((ComIface *)prov)->vt[7])(prov) == S_OK);
        CHECK(gs.commit_calls == 1);

        // GetCount / GetAt forward to guest delegate
        DWORD cnt = 0;
        RawPropertyKey got_k;
        CHECK(((ps_get_count_fn)((ComIface *)prov)->vt[3])(prov, &cnt) == S_OK && cnt == 1);
        CHECK(((ps_get_at_fn)((ComIface *)prov)->vt[4])(prov, 0, &got_k) == S_OK && pkey_eq(&got_k, &kSize));

        // Cache hit vs PSC_DIRTY refresh
        gs.val.u.uhVal = 54321ULL;
        RawPropVariant pv_out;
        CHECK(((ps_get_val_fn)((ComIface *)prov)->vt[5])(prov, &kSize, &pv_out) == S_OK);
        CHECK(pv_out.vt == RAW_VT_UI8 && pv_out.u.uhVal == 12345ULL);
        p_PropVariantClear(&pv_out);

        CHECK(((psc_set_state_fn)((ComIface *)cache_store)->vt[10])(cache_store, &kSize, 2u) == S_OK);
        CHECK(((ps_get_val_fn)((ComIface *)prov)->vt[5])(prov, &kSize, &pv_out) == S_OK);
        CHECK(pv_out.vt == RAW_VT_UI8 && pv_out.u.uhVal == 54321ULL);
        p_PropVariantClear(&pv_out);

        // GetValueObject -> IPropertyValue
        void *val_obj = NULL;
        CHECK(((pp_get_val_obj_fn)((ComIface *)prov)->vt[8])(prov, &kSize, &kIidPropValue, &val_obj) == S_OK);
        CHECK(((pvobj_get_key_fn)((ComIface *)val_obj)->vt[4])(val_obj, &got_k) == S_OK && pkey_eq(&got_k, &kSize));
        CHECK(((pvobj_get_val_fn)((ComIface *)val_obj)->vt[5])(val_obj, &pv_out) == S_OK);
        CHECK(pv_out.vt == RAW_VT_UI8 && pv_out.u.uhVal == 54321ULL);
        p_PropVariantClear(&pv_out);
        com_release(val_obj);

        // IPropertyStoreCapabilities reflects guest delegate writable flag
        void *caps = NULL;
        CHECK(com_qi(prov, &kIidPropStoreCaps, &caps) == S_OK);
        CHECK(((caps_writable_fn)((ComIface *)caps)->vt[3])(caps, &kSize) == S_OK);
        gs.writable = FALSE;
        CHECK(((caps_writable_fn)((ComIface *)caps)->vt[3])(caps, &kSize) == S_FALSE);
        com_release(caps);

        // IPropertyStoreWithDiagnostic chains "GuestStore\\PropertyProvider"
        void *diag = NULL;
        LPWSTR dpath = NULL;
        CHECK(com_qi(prov, &kIidPropStoreDiag, &diag) == S_OK);
        CHECK(((diag_get_val_path_fn)((ComIface *)diag)->vt[3])(diag, &kSize, &pv_out, TRUE, &dpath) == S_OK);
        CHECK(dpath != NULL && wcscmp(dpath, L"GuestStore\\PropertyProvider") == 0);
        p_CoTaskMemFree(dpath);
        p_PropVariantClear(&pv_out);
        CHECK(((diag_get_val_path_fn)((ComIface *)diag)->vt[3])(diag, &kSize, &pv_out, TRUE, NULL) == E_INVALIDARG);
        CHECK(((diag_get_named_path_fn)((ComIface *)diag)->vt[4])(diag, L"x", &pv_out, TRUE, &dpath) == E_NOTIMPL);
        com_release(diag);

        // IObjectWithClassIdentity & IMarshal
        void *cid = NULL;
        LPWSTR cid_str = NULL;
        CHECK(com_qi(prov, &kIidClassIdentity, &cid) == S_OK);
        CHECK(((classid_get_fn)((ComIface *)cid)->vt[3])(cid, &cid_str) == S_OK);
        CHECK(cid_str != NULL && wcscmp(cid_str, L"PropertyProvider") == 0);
        p_CoTaskMemFree(cid_str);
        com_release(cid);

        void *marshal = NULL;
        CHECK(com_qi(prov, &kIidMarshal, &marshal) == S_OK && marshal != NULL);
        com_release(marshal);

        com_release(cache_store);
        com_release(prov);
        CHECK(gs.refs == 1);
        g_pv_clear(&gs.val);
    }

    // ---- 2. #415 PSCreateAggregatePropertyProvider ----
    {
        void *agg = NULL;
        CHECK(p415(&kIidPropProvider, NULL) == E_POINTER);
        CHECK(p415(NULL, &agg) == E_INVALIDARG);
        CHECK(p415(&kIidPropProvider, &agg) == S_OK && agg != NULL);

        // Empty negative checks
        RawPropVariant pv;
        DWORD cnt = 7;
        CHECK(((ps_get_val_fn)((ComIface *)agg)->vt[5])(agg, &kSize, &pv) == HR_UNEXPECTED);
        CHECK(((ps_set_val_fn)((ComIface *)agg)->vt[6])(agg, &kSize, &pv) == HR_STG_ACCESSDENIED);
        CHECK(((ps_commit_fn)((ComIface *)agg)->vt[7])(agg) == HR_STG_ACCESSDENIED);
        CHECK(((ps_get_count_fn)((ComIface *)agg)->vt[3])(agg, &cnt) == E_NOTIMPL && cnt == 0);

        // Build two memory stores and populate via IInitializeWithPropertyStores
        void *s1 = NULL;
        void *s2 = NULL;
        CHECK(p_PSCreateMemoryPropertyStore(&kIidPropStore, &s1) == S_OK);
        CHECK(p_PSCreateMemoryPropertyStore(&kIidPropStore, &s2) == S_OK);

        CHECK(p_InitPropVariantFromUInt64(1000ULL, &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s1)->vt[6])(s1, &kSize, &pv) == S_OK);
        CHECK(p_InitPropVariantFromUInt64(2500ULL, &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s2)->vt[6])(s2, &kSize, &pv) == S_OK);

        CHECK(p_InitPropVariantFromString(L"One", &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s1)->vt[6])(s1, &kTitle, &pv) == S_OK);
        p_PropVariantClear(&pv);
        CHECK(p_InitPropVariantFromString(L"Two", &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s2)->vt[6])(s2, &kTitle, &pv) == S_OK);
        p_PropVariantClear(&pv);

        LPCWSTR a1[2] = { L"Zoe", L"Alice" };
        LPCWSTR a2[2] = { L"alice", L"Bob" };
        CHECK(p_InitPropVariantFromStringVector(a1, 2, &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s1)->vt[6])(s1, &kAuthor, &pv) == S_OK);
        p_PropVariantClear(&pv);
        CHECK(p_InitPropVariantFromStringVector(a2, 2, &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s2)->vt[6])(s2, &kAuthor, &pv) == S_OK);
        p_PropVariantClear(&pv);

        // Property canonicalization treats the first day of 1601 as absent.
        FILETIME ft1 = { 100u, 0x1da0000u };
        FILETIME ft2 = { 900u, 0x1db0000u };
        CHECK(p_InitPropVariantFromFileTime(&ft1, &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s1)->vt[6])(s1, &kDate, &pv) == S_OK);
        CHECK(p_InitPropVariantFromFileTime(&ft2, &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s2)->vt[6])(s2, &kDate, &pv) == S_OK);

        void *init_s = NULL;
        CHECK(com_qi(agg, &kIidInitWithStores, &init_s) == S_OK);
        CHECK(((agg_add_store_fn)((ComIface *)init_s)->vt[3])(init_s, NULL) == E_INVALIDARG);
        CHECK(((agg_add_store_fn)((ComIface *)init_s)->vt[3])(init_s, s1) == S_OK);
        CHECK(((agg_add_store_fn)((ComIface *)init_s)->vt[3])(init_s, s2) == S_OK);
        com_release(init_s);

        // Container count + bounds check
        void *cont = NULL;
        DWORD scnt = 0;
        void *s_out = NULL;
        CHECK(com_qi(agg, &kIidStoreContainer, &cont) == S_OK);
        CHECK(((cont_get_count_fn)((ComIface *)cont)->vt[3])(cont, &scnt) == S_OK && scnt == 2);
        CHECK(((cont_get_at_fn)((ComIface *)cont)->vt[4])(cont, 2, &kIidPropProvider, &s_out) == E_INVALIDARG);
        CHECK(((cont_get_at_fn)((ComIface *)cont)->vt[4])(cont, 0, &kIidPropProvider, &s_out) == S_OK && s_out != NULL);
        com_release(s_out);
        com_release(cont);

        // SUM (System.Size) = 3500
        CHECK(((ps_get_val_fn)((ComIface *)agg)->vt[5])(agg, &kSize, &pv) == S_OK);
        CHECK(pv.vt == RAW_VT_UI8 && pv.u.uhVal == 3500ULL);
        p_PropVariantClear(&pv);

        // DEFAULT differing (System.Title) = VT_ERROR(DISP_E_NOTACOLLECTION)
        CHECK(((ps_get_val_fn)((ComIface *)agg)->vt[5])(agg, &kTitle, &pv) == S_OK);
        CHECK(pv.vt == RAW_VT_ERROR && pv.u.ulVal == SCODE_NOTACOLLECTION);
        p_PropVariantClear(&pv);

        // MultipleValues intersection (System.Author) = ["Alice"]
        void *mv = NULL;
        int mcnt = 0;
        CHECK(((pp_get_val_obj_fn)((ComIface *)agg)->vt[8])(agg, &kAuthor, &kIidMultipleValues, &mv) == S_OK);
        CHECK(((mv_get_count_fn)((ComIface *)mv)->vt[12])(mv, &mcnt) == S_OK && mcnt == 1);
        CHECK(((mv_get_at_fn)((ComIface *)mv)->vt[11])(mv, 0, &pv) == S_OK);
        CHECK(pv.vt == RAW_VT_LPWSTR && wcscmp(pv.u.pwszVal, L"Alice") == 0);
        p_PropVariantClear(&pv);
        com_release(mv);

        // MAX (System.DateModified) = ft2
        CHECK(((ps_get_val_fn)((ComIface *)agg)->vt[5])(agg, &kDate, &pv) == S_OK);
        CHECK(pv.vt == RAW_VT_FILETIME && pv.u.filetime.dwHighDateTime == ft2.dwHighDateTime && pv.u.filetime.dwLowDateTime == ft2.dwLowDateTime);
        p_PropVariantClear(&pv);

        // Unknown key -> TYPE_E_ELEMENTNOTFOUND
        RawPropertyKey kUnknown = { kIidBogus, 77 };
        CHECK(((ps_get_val_fn)((ComIface *)agg)->vt[5])(agg, &kUnknown, &pv) == HR_ELEMENTNOTFOUND);

        // Also verify IInitializeWithItemArrayAndGPSFlags on a fresh aggregate provider
        void *agg2 = NULL;
        CHECK(p415(&kIidPropProvider, &agg2) == S_OK);
        GuestShellItem si1 = { g_gsi_vtbl, 1, s1, L"" };
        GuestShellItem si2 = { g_gsi_vtbl, 1, s2, L"" };
        GuestShellItemArray sia = { g_gsia_vtbl, 1, { &si1, &si2 }, 2 };
        void *init_items = NULL;
        CHECK(com_qi(agg2, &kIidInitWithItemArray, &init_items) == S_OK);
        CHECK(((agg_init_items_fn)((ComIface *)init_items)->vt[3])(init_items, NULL, 0) == E_INVALIDARG);
        CHECK(((agg_init_items_fn)((ComIface *)init_items)->vt[3])(init_items, &sia, 0) == S_OK);
        CHECK(((agg_init_items_fn)((ComIface *)init_items)->vt[3])(init_items, &sia, 0) == HR_UNEXPECTED);
        com_release(init_items);
        CHECK(((ps_get_val_fn)((ComIface *)agg2)->vt[5])(agg2, &kSize, &pv) == S_OK);
        CHECK(pv.vt == RAW_VT_UI8 && pv.u.uhVal == 3500ULL);
        p_PropVariantClear(&pv);
        com_release(agg2);
        CHECK(si1.refs == 1 && si2.refs == 1 && sia.refs == 1);

        com_release(agg);
        com_release(s1);
        com_release(s2);
    }

    // ---- 3. #416 PSCreatePropertyDescriptionList ----
    {
        void *pdl = NULL;
        CHECK(p416(&kIidPropDescList, NULL) == E_POINTER);
        CHECK(p416(NULL, &pdl) == E_INVALIDARG);
        CHECK(p416(&kIidPropDescList, &pdl) == S_OK && pdl != NULL);

        // Empty GetAt -> TYPE_E_OUTOFBOUNDS
        void *pd = NULL;
        CHECK(((pdl_get_at_fn)((ComIface *)pdl)->vt[4])(pdl, 0, &kIidPropDesc, &pd) == HR_TYPE_OUTOFBOUNDS);

        // InitFromString positive, unknown-entry INPLACE_S_TRUNCATED, and negative E_FAIL
        void *pdl_init = NULL;
        CHECK(com_qi(pdl, &kIidPropDescListInit, &pdl_init) == S_OK);
        CHECK(((pdl_init_str_fn)((ComIface *)pdl_init)->vt[4])(pdl_init, L"System.Title") == E_FAIL);
        CHECK(((pdl_init_str_fn)((ComIface *)pdl_init)->vt[4])(pdl_init, NULL) == E_INVALIDARG);
        CHECK(((pdl_init_str_fn)((ComIface *)pdl_init)->vt[4])(
            pdl_init, L"prop:~System.Title;System.NoSuchProp;*System.Size;System.Author") == HR_INPLACE_TRUNCATED);

        UINT lcnt = 0;
        CHECK(((pdl_get_count_fn)((ComIface *)pdl)->vt[3])(pdl, &lcnt) == S_OK && lcnt == 3);
        CHECK(((pdl_get_at_fn)((ComIface *)pdl)->vt[4])(pdl, 0, &kIidPropDesc, &pd) == S_OK && pd != NULL);
        DWORD vf = 0;
        CHECK(((pd_get_view_flags_fn)((ComIface *)pd)->vt[9])(pd, &vf) == S_OK && (vf & 0x200u) != 0);
        com_release(pd);

        // ISetPropertyDescriptionList::OverrideWith with unaligned guest element buffer
        void *setter = NULL;
        CHECK(com_qi(pdl, &kIidSetPropDescList, &setter) == S_OK);
        BYTE unaligned_elem[24];
        memset(unaligned_elem, 0, sizeof(unaligned_elem));
        RawPropListElement elem = { &kAuthor, 0x1u, 0x1u };
        memcpy(unaligned_elem + 1, &elem, sizeof(elem));
        CHECK(((pdl_override_fn)((ComIface *)setter)->vt[3])(setter, unaligned_elem + 1, 1) == S_OK);
        com_release(setter);

        // IPropertyKeyStore verifies Author moved to index 0, DeleteKey -> E_NOTIMPL, RemoveKey works
        void *ks = NULL;
        int kcnt = 0;
        RawPropertyKey k0;
        CHECK(com_qi(pdl, &kIidPropKeyStore, &ks) == S_OK);
        CHECK(((pks_get_count_fn)((ComIface *)ks)->vt[3])(ks, &kcnt) == S_OK && kcnt == 3);
        CHECK(((pks_get_at_fn)((ComIface *)ks)->vt[4])(ks, 0, &k0) == S_OK && pkey_eq(&k0, &kAuthor));
        CHECK(((pks_del_fn)((ComIface *)ks)->vt[6])(ks, 0) == E_NOTIMPL);
        CHECK(((pks_key_fn)((ComIface *)ks)->vt[7])(ks, &kAuthor) == S_OK);
        CHECK(((pks_key_fn)((ComIface *)ks)->vt[8])(ks, &kAuthor) == S_OK);
        CHECK(((pks_key_fn)((ComIface *)ks)->vt[7])(ks, &kAuthor) == S_FALSE);
        com_release(ks);

        // IEnumUnknown: Next(0) -> E_INVALIDARG, Skip -> E_NOTIMPL, Next + Clone + Reset
        void *en = NULL;
        void *ep[2] = { NULL, NULL };
        ULONG fetched = 0;
        CHECK(com_qi(pdl, &kIidEnumUnknown, &en) == S_OK);
        CHECK(((enum_next_fn)((ComIface *)en)->vt[3])(en, 0, ep, &fetched) == E_INVALIDARG);
        CHECK(((enum_skip_fn)((ComIface *)en)->vt[4])(en, 1) == E_NOTIMPL);
        CHECK(((enum_next_fn)((ComIface *)en)->vt[3])(en, 1, ep, &fetched) == S_OK && fetched == 1 && ep[0] != NULL);
        com_release(ep[0]);
        void *en_clone = NULL;
        CHECK(((enum_clone_fn)((ComIface *)en)->vt[6])(en, &en_clone) == S_OK && en_clone != NULL);
        CHECK(((enum_next_fn)((ComIface *)en_clone)->vt[3])(en_clone, 2, ep, &fetched) == S_FALSE && fetched == 1 && ep[0] != NULL);
        com_release(ep[0]);
        com_release(en_clone);
        CHECK(((enum_reset_fn)((ComIface *)en)->vt[5])(en) == S_OK);
        com_release(en);

        // InitFromShellItems intersects two guest IShellItem2 prop lists
        GuestShellItem si1 = { g_gsi_vtbl, 1, NULL, L"prop:System.Title;System.Size;System.Author" };
        GuestShellItem si2 = { g_gsi_vtbl, 1, NULL, L"prop:System.Size;System.DateModified" };
        GuestShellItemArray sia = { g_gsia_vtbl, 1, { &si1, &si2 }, 2 };
        CHECK(((pdl_init_items_fn)((ComIface *)pdl_init)->vt[3])(pdl_init, &sia, &kPropList) == S_OK);
        CHECK(((pdl_get_count_fn)((ComIface *)pdl)->vt[3])(pdl, &lcnt) == S_OK && lcnt == 1);
        CHECK(si1.refs == 1 && si2.refs == 1 && sia.refs == 1);

        com_release(pdl_init);
        com_release(pdl);
    }

    // ---- 4. Ownership, callback-safety, output-revalidation, recursion & rollback ----
    {
        RawPropVariant pv;
        memset(&pv, 0, sizeof(pv));

        // 4a. Forged stub & wrong-slot interface pointer rejected by private live identity.
        GuestPropStore gs;
        memset(&gs, 0, sizeof(gs));
        gs.vt_store = g_gps_store_vtbl;
        gs.vt_caps  = g_gps_caps_vtbl;
        gs.vt_cid   = g_gps_cid_vtbl;
        gs.refs     = 1;
        gs.writable = TRUE;
        gs.class_id = L"LiveCheck";

        void *prov = NULL;
        CHECK(p400(&gs, &kIidPropProvider, &prov) == S_OK && prov != NULL);
        void *const *saved_vt = ((ComIface *)prov)->vt;
        void *init_if = NULL;
        CHECK(com_qi(prov, &kIidPropStoreInit, &init_if) == S_OK);
        // Wrong interface slot pointer passed to primary IPropertyStore::GetValue -> E_INVALIDARG.
        CHECK(((ps_get_val_fn)saved_vt[5])(init_if, &kSize, &pv) == E_INVALIDARG);
        // Self-cache and self-delegation rejected immediately.
        CHECK(((pp_set_cache_fn)((ComIface *)init_if)->vt[3])(init_if, prov) == E_INVALIDARG);
        void *del_if = NULL;
        CHECK(com_qi(prov, &kIidInitDelegate, &del_if) == S_OK);
        CHECK(((pp_init_del_fn)((ComIface *)del_if)->vt[3])(del_if, prov) == E_INVALIDARG);
        com_release(del_if);
        com_release(init_if);
        com_release(prov);
        CHECK(gs.refs == 1);

        // Forged stub reusing the real vtable pointer is rejected without UAF/resurrection.
        ComIface forged = { saved_vt };
        CHECK(com_addref(&forged) == 0);
        CHECK(com_release(&forged) == 0);
        CHECK(((ps_get_val_fn)saved_vt[5])(&forged, &kSize, &pv) == E_INVALIDARG);

        // 4b. Re-entrant Release during delegate GetValue: pinned operation completes safely,
        // re-entrant calls fail cleanly, and delegate refcount balances to 1.
        EvilPropStore evil;
        memset(&evil, 0, sizeof(evil));
        evil.vt = g_eps_vtbl;
        evil.refs = 1;
        void *re_prov = NULL;
        CHECK(p400(&evil, &kIidPropProvider, &re_prov) == S_OK);
        CHECK(evil.refs == 2);
        evil.release_on_get = re_prov;
        CHECK(((ps_get_val_fn)((ComIface *)re_prov)->vt[5])(re_prov, &kSize, &pv) == S_OK);
        CHECK(pv.vt == RAW_VT_UI8 && pv.u.uhVal == 8888ULL);
        p_PropVariantClear(&pv);
        CHECK(evil.reentry_addref == 0 && evil.reentry_count_hr == E_INVALIDARG);
        CHECK(evil.refs == 1);

        // 4c. Re-entrant Release during IInitializeWithDelegate::Initialize: no UAF, no store leak.
        void *re_prov2 = NULL;
        CHECK(p400(&gs, &kIidPropProvider, &re_prov2) == S_OK);
        void *del2 = NULL;
        CHECK(com_qi(re_prov2, &kIidInitDelegate, &del2) == S_OK);
        com_release(re_prov2); // only del2 holds the final ref now
        memset(&evil, 0, sizeof(evil));
        evil.vt = g_eps_vtbl;
        evil.refs = 1;
        evil.release_on_qi = del2;
        evil.qi_delegate_store = &gs;
        CHECK(((pp_init_del_fn)((ComIface *)del2)->vt[3])(del2, &evil) == E_INVALIDARG);
        CHECK(gs.refs == 1 && evil.refs == 1);

        // 4d. Output revalidation when callback revokes output page write access, plus overlap rejection.
        BYTE *guard_page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(guard_page != NULL);
        memset(&evil, 0, sizeof(evil));
        evil.vt = g_eps_vtbl;
        evil.refs = 1;
        evil.protect_page = guard_page;
        void *prot_prov = NULL;
        CHECK(p400(&evil, &kIidPropProvider, &prot_prov) == S_OK);
        CHECK(((ps_get_val_fn)((ComIface *)prot_prov)->vt[5])(
            prot_prov, &kSize, (RawPropVariant *)guard_page) == E_POINTER);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(guard_page, 4096, PAGE_READWRITE, &old_prot));
        void *diag_if = NULL;
        CHECK(com_qi(prot_prov, &kIidPropStoreDiag, &diag_if) == S_OK);
        // Overlapping pv and ppsz_path rejected cleanly.
        CHECK(((diag_get_val_path_fn)((ComIface *)diag_if)->vt[3])(
            diag_if, &kSize, (RawPropVariant *)guard_page, TRUE, (LPWSTR *)(guard_page + 8)) == E_INVALIDARG);
        // Output revalidation across GetValueAndPath rolls back without leaking path.
        evil.protect_page = guard_page;
        CHECK(((diag_get_val_path_fn)((ComIface *)diag_if)->vt[3])(
            diag_if, &kSize, (RawPropVariant *)guard_page, TRUE, (LPWSTR *)(guard_page + 64)) == E_POINTER);
        CHECK(VirtualProtect(guard_page, 4096, PAGE_READWRITE, &old_prot));
        com_release(diag_if);
        com_release(prot_prov);
        CHECK(evil.refs == 1);

        // 4e. Indirect 2-cycle recursion bound (pp1 <-> pp2) and self-aggregate rejection.
        void *pp1 = NULL;
        void *pp2 = NULL;
        CHECK(p400(&gs, &kIidPropProvider, &pp1) == S_OK);
        CHECK(p400(&gs, &kIidPropProvider, &pp2) == S_OK);
        void *d1 = NULL;
        void *d2 = NULL;
        CHECK(com_qi(pp1, &kIidInitDelegate, &d1) == S_OK);
        CHECK(com_qi(pp2, &kIidInitDelegate, &d2) == S_OK);
        CHECK(((pp_init_del_fn)((ComIface *)d1)->vt[3])(d1, pp2) == S_OK);
        CHECK(((pp_init_del_fn)((ComIface *)d2)->vt[3])(d2, pp1) == S_OK);
        CHECK(((ps_get_val_fn)((ComIface *)pp1)->vt[5])(pp1, &kSize, &pv) == E_FAIL);
        CHECK(((pp_init_del_fn)((ComIface *)d1)->vt[3])(d1, &gs) == S_OK);
        CHECK(((pp_init_del_fn)((ComIface *)d2)->vt[3])(d2, &gs) == S_OK);
        com_release(d1);
        com_release(d2);
        com_release(pp1);
        com_release(pp2);
        CHECK(gs.refs == 1);

        void *agg_self = NULL;
        CHECK(p415(&kIidPropProvider, &agg_self) == S_OK);
        void *agg_init = NULL;
        CHECK(com_qi(agg_self, &kIidInitWithStores, &agg_init) == S_OK);
        CHECK(((agg_add_store_fn)((ComIface *)agg_init)->vt[3])(agg_init, agg_self) == E_INVALIDARG);
        com_release(agg_init);
        com_release(agg_self);

        // 4f. Malformed variant rejection & rollback on SetValue, GetValue, IPropertyValue.
        memset(&evil, 0, sizeof(evil));
        evil.vt = g_eps_vtbl;
        evil.refs = 1;
        evil.return_bad_variant = TRUE;
        void *bad_prov = NULL;
        CHECK(p400(&evil, &kIidPropProvider, &bad_prov) == S_OK);
        CHECK(FAILED(((ps_get_val_fn)((ComIface *)bad_prov)->vt[5])(bad_prov, &kTitle, &pv)));
        CHECK(pv.vt == RAW_VT_EMPTY);

        RawPropVariant bad_pv;
        memset(&bad_pv, 0, sizeof(bad_pv));
        bad_pv.vt = RAW_VT_BYREF | RAW_VT_UI4;
        CHECK(FAILED(((ps_set_val_fn)((ComIface *)bad_prov)->vt[6])(bad_prov, &kSize, &bad_pv)));
        bad_pv.vt = RAW_VT_LPWSTR;
        bad_pv.u.pwszVal = (LPWSTR)(uintptr_t)0x1234u;
        CHECK(FAILED(((ps_set_val_fn)((ComIface *)bad_prov)->vt[6])(bad_prov, &kTitle, &bad_pv)));
        bad_pv.vt = RAW_VT_VECTOR | RAW_VT_LPWSTR;
        bad_pv.u.vec.count = 0x100000u;
        bad_pv.u.vec.ptr = (void *)(uintptr_t)0x1234u;
        CHECK(FAILED(((ps_set_val_fn)((ComIface *)bad_prov)->vt[6])(bad_prov, &kAuthor, &bad_pv)));
        com_release(bad_prov);
        CHECK(evil.refs == 1);

        // IPropertyValue::InitValue rollback on invalid variant.
        CHECK(p_InitPropVariantFromUInt64(42ULL, &gs.val) == S_OK);
        gs.key = kSize;
        void *ok_prov = NULL;
        CHECK(p400(&gs, &kIidPropProvider, &ok_prov) == S_OK);
        void *pv_obj = NULL;
        CHECK(((pp_get_val_obj_fn)((ComIface *)ok_prov)->vt[8])(ok_prov, &kSize, &kIidPropValue, &pv_obj) == S_OK);
        CHECK(FAILED(((pvobj_init_val_fn)((ComIface *)pv_obj)->vt[6])(pv_obj, &bad_pv)));
        CHECK(((pvobj_get_val_fn)((ComIface *)pv_obj)->vt[5])(pv_obj, &pv) == S_OK);
        CHECK(pv.vt == RAW_VT_UI8 && pv.u.uhVal == 42ULL);
        p_PropVariantClear(&pv);
        com_release(pv_obj);
        com_release(ok_prov);
        g_pv_clear(&gs.val);
        CHECK(gs.refs == 1);

        // 4g. CPropertyDescriptionList rollback (InitFromString / InitFromKeys / InitFromShellItems),
        // re-entrant Release during InitFromKeys, and IEnumUnknown::Next output revalidation.
        void *pdl_rb = NULL;
        CHECK(p416(&kIidPropDescList, &pdl_rb) == S_OK);
        void *pdl_rb_init = NULL;
        CHECK(com_qi(pdl_rb, &kIidPropDescListInit, &pdl_rb_init) == S_OK);
        CHECK(((pdl_init_str_fn)((ComIface *)pdl_rb_init)->vt[4])(
            pdl_rb_init, L"prop:System.Title;System.Size") == S_OK);
        UINT rb_cnt = 0;
        CHECK(((pdl_get_count_fn)((ComIface *)pdl_rb)->vt[3])(pdl_rb, &rb_cnt) == S_OK && rb_cnt == 2);

        // Failed InitFromString rolls back (keeps 2 items).
        CHECK(((pdl_init_str_fn)((ComIface *)pdl_rb_init)->vt[4])(pdl_rb_init, L"no_prefix") == E_FAIL);
        CHECK(((pdl_get_count_fn)((ComIface *)pdl_rb)->vt[3])(pdl_rb, &rb_cnt) == S_OK && rb_cnt == 2);

        // Failed InitFromKeys (2nd key unknown) rolls back (keeps 2 items).
        RawPropertyKey kUnknown = { kIidBogus, 999 };
        GuestKeyStore gks;
        memset(&gks, 0, sizeof(gks));
        gks.vt = g_gks_vtbl;
        gks.refs = 1;
        gks.keys[0] = kSize;
        gks.keys[1] = kUnknown;
        gks.count = 2;
        CHECK(((pdl_init_keys_fn)((ComIface *)pdl_rb_init)->vt[5])(pdl_rb_init, &gks) == HR_ELEMENTNOTFOUND);
        CHECK(((pdl_get_count_fn)((ComIface *)pdl_rb)->vt[3])(pdl_rb, &rb_cnt) == S_OK && rb_cnt == 2);

        // IEnumUnknown::Next output revalidation + cursor/refcount rollback when AddRef protects rgelt.
        ProtectPropDesc ppd;
        memset(&ppd, 0, sizeof(ppd));
        ppd.vt = g_ppd_vtbl;
        ppd.refs = 1;
        ppd.key = kAuthor;
        CHECK(((pdl_add_prop_fn)((ComIface *)pdl_rb_init)->vt[6])(pdl_rb_init, &ppd) == S_OK);
        CHECK(ppd.refs == 2);
        void *en_rb = NULL;
        CHECK(com_qi(pdl_rb, &kIidEnumUnknown, &en_rb) == S_OK);
        // Overlapping rgelt & pcelt_fetched rejected.
        CHECK(((enum_next_fn)((ComIface *)en_rb)->vt[3])(
            en_rb, 1, (void **)guard_page, (ULONG *)guard_page) == E_INVALIDARG);
        ppd.protect_on_addref = guard_page;
        ULONG fetched_rb = 0;
        CHECK(((enum_next_fn)((ComIface *)en_rb)->vt[3])(
            en_rb, 3, (void **)guard_page, &fetched_rb) == E_POINTER);
        CHECK(VirtualProtect(guard_page, 4096, PAGE_READWRITE, &old_prot));
        // AddRef'd item was released and cursor rolled back to 0.
        CHECK(ppd.refs == 2);
        void *ep3[3] = { NULL, NULL, NULL };
        CHECK(((enum_next_fn)((ComIface *)en_rb)->vt[3])(en_rb, 3, ep3, &fetched_rb) == S_OK && fetched_rb == 3);
        com_release(ep3[0]);
        com_release(ep3[1]);
        com_release(ep3[2]);
        com_release(en_rb);
        com_release(pdl_rb_init);
        com_release(pdl_rb);
        CHECK(ppd.refs == 1);

        // Re-entrant Release during InitFromKeys must not UAF.
        void *pdl_re = NULL;
        CHECK(p416(&kIidPropDescListInit, &pdl_re) == S_OK);
        gks.keys[0] = kSize;
        gks.count = 1;
        gks.release_on_get_at = pdl_re;
        CHECK(((pdl_init_keys_fn)((ComIface *)pdl_re)->vt[5])(pdl_re, &gks) == E_INVALIDARG);

        CHECK(VirtualFree(guard_page, 0, MEM_RELEASE));
    }

    p_CoUninitialize();
    puts("PASS zero_props163");
    return 0;
}
