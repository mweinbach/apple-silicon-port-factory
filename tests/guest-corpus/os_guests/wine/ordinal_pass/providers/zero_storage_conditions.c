// Dynamic Win64 guest checks for windows.storage.dll structured query condition
// construction ordinals: #814 (SHCreateLeafConditionEx),
// #815 (SHCreateAndOrConditionEx), #816 (SHCreateAndOrCondition),
// #817 (SHCreateLeafCondition), #825 (SHCombineMultipleConditions),
// #830 (SHCreateNotConditionEx), #844 (SHCreateNotCondition),
// #845 (CreateConditionRange), #847 (SHCombineMultipleConditionsEx),
// and #849 (SHCreateConditionFactory).
//
// ABI and semantics verified read-only against Windows x64 windows.storage.dll
// and Microsoft public PDB RVA map (storage1.map).
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <ole2.h>
#include <propidl.h>
#include <objectarray.h>
#include <structuredquerycondition.h>

#define CONDITION_CREATION_DEFAULT_VAL  0u
#define CONDITION_CREATION_SIMPLIFY_VAL 1u
#define SQRO_DONT_RESOLVE_DATETIME_VAL  1u

static const GUID k_clsid_condition_factory = {
    0x934D4698u, 0x6A59u, 0x48F8u, {0x9F, 0x29, 0x9F, 0xB3, 0x06, 0x70, 0x32, 0x0E}};
static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_icondition_factory = {
    0xA5EFE073u, 0xB16Fu, 0x474Fu, {0x9F, 0x3E, 0x9F, 0x8B, 0x49, 0x7A, 0x3E, 0x08}};
static const GUID k_iid_icondition_factory2 = {
    0x71D222E1u, 0x432Fu, 0x429Eu, {0x8C, 0x13, 0xB6, 0xDA, 0xFD, 0xE5, 0x07, 0x7A}};
static const GUID k_iid_icondition = {
    0x0FC988D4u, 0xC935u, 0x4B97u, {0xA9, 0x73, 0x46, 0x28, 0x2E, 0xA1, 0x75, 0xC8}};
static const GUID k_iid_icondition2 = {
    0x0DB8851Du, 0x2E5Bu, 0x47EBu, {0x92, 0x08, 0xD2, 0x8C, 0x32, 0x5A, 0x01, 0xD7}};
static const GUID k_iid_irich_chunk = {
    0x4FDEF69Cu, 0xDBC9u, 0x454Eu, {0x99, 0x10, 0xB3, 0x4F, 0x3C, 0x64, 0xB5, 0x10}};
static const GUID k_iid_iobject_array = {
    0x92CA9DCDu, 0x5622u, 0x4BBAu, {0xA8, 0x05, 0x5E, 0x9F, 0x54, 0x1B, 0xD8, 0xC9}};
static const GUID k_iid_ienum_unknown = {
    0x00000100u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};

// System.Size: {B725F130-47EF-101A-A5F1-02608C9EEBAC}, 12
static const PROPERTYKEY k_pkey_size = {
    {0xB725F130u, 0x47EFu, 0x101Au, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}}, 12u};
// Custom property key for fallback formatting verification.
static const PROPERTYKEY k_pkey_custom = {
    {0x12345678u, 0x9ABCu, 0xDEF0u, {0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0}}, 42u};

// Minimal IConditionFactory2 C vtable matching structuredquery.h (16 slots).
typedef struct icf2_iface icf2_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(icf2_iface *, REFIID, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(icf2_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(icf2_iface *);
    HRESULT (STDMETHODCALLTYPE *MakeNot)(icf2_iface *, ICondition *, BOOL, ICondition **);
    HRESULT (STDMETHODCALLTYPE *MakeAndOr)(icf2_iface *, CONDITION_TYPE, IEnumUnknown *, BOOL, ICondition **);
    HRESULT (STDMETHODCALLTYPE *MakeLeaf)(
        icf2_iface *, LPCWSTR, CONDITION_OPERATION, LPCWSTR, const PROPVARIANT *,
        IRichChunk *, IRichChunk *, IRichChunk *, BOOL, ICondition **);
    HRESULT (STDMETHODCALLTYPE *Resolve)(
        icf2_iface *, ICondition *, DWORD, const SYSTEMTIME *, ICondition **);
    HRESULT (STDMETHODCALLTYPE *CreateTrueFalse)(icf2_iface *, BOOL, DWORD, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *CreateNegation)(icf2_iface *, ICondition *, DWORD, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *CreateCompoundFromObjectArray)(
        icf2_iface *, CONDITION_TYPE, IObjectArray *, DWORD, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *CreateCompoundFromArray)(
        icf2_iface *, CONDITION_TYPE, ICondition **, ULONG, DWORD, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *CreateStringLeaf)(
        icf2_iface *, const PROPERTYKEY *, CONDITION_OPERATION, LPCWSTR, LPCWSTR, DWORD, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *CreateIntegerLeaf)(
        icf2_iface *, const PROPERTYKEY *, CONDITION_OPERATION, INT32, DWORD, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *CreateBooleanLeaf)(
        icf2_iface *, const PROPERTYKEY *, CONDITION_OPERATION, BOOL, DWORD, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *CreateLeaf)(
        icf2_iface *, const PROPERTYKEY *, CONDITION_OPERATION, const PROPVARIANT *,
        LPCWSTR, LPCWSTR, IRichChunk *, IRichChunk *, IRichChunk *, DWORD, REFIID, void **);
    HRESULT (STDMETHODCALLTYPE *ResolveCondition)(
        icf2_iface *, ICondition *, DWORD, const SYSTEMTIME *, REFIID, void **);
} icf2_vtbl;

struct icf2_iface {
    const icf2_vtbl *lpVtbl;
};

typedef HRESULT (WINAPI *pfn_leaf_ex)(
    const PROPERTYKEY *, CONDITION_OPERATION, const PROPVARIANT *, LPCWSTR, LPCWSTR,
    IRichChunk *, IRichChunk *, IRichChunk *, icf2_iface *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_and_or_ex)(
    CONDITION_TYPE, IObjectArray *, icf2_iface *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_and_or)(CONDITION_TYPE, IObjectArray *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_leaf)(
    const PROPERTYKEY *, CONDITION_OPERATION, const PROPVARIANT *, LPCWSTR, REFIID, void **);
typedef HRESULT (WINAPI *pfn_combine)(
    CONDITION_TYPE, ICondition **, UINT, REFIID, void **);
typedef HRESULT (WINAPI *pfn_not_ex)(ICondition *, icf2_iface *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_not)(ICondition *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_range)(
    const PROPERTYKEY *, CONDITION_OPERATION, const PROPVARIANT *,
    CONDITION_OPERATION, const PROPVARIANT *, LPCWSTR, LPCWSTR, ICondition **);
typedef HRESULT (WINAPI *pfn_combine_ex)(
    CONDITION_TYPE, ICondition **, UINT, icf2_iface *, REFIID, void **);
typedef HRESULT (WINAPI *pfn_create_factory)(REFIID, void **);

typedef void (WINAPI *pfn_cotask_free)(void *);
typedef HRESULT (WINAPI *pfn_pv_clear)(PROPVARIANT *);
typedef HRESULT (WINAPI *pfn_co_reg_cf)(REFCLSID, LPUNKNOWN, DWORD, DWORD, LPDWORD);
typedef HRESULT (WINAPI *pfn_co_rev_cf)(DWORD);

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

// ---------------------------------------------------------------------------
// Guest COM object 1: IRichChunk
// ---------------------------------------------------------------------------

typedef struct {
    const IRichChunkVtbl *lpVtbl;
    LONG refs;
    ULONG first;
    ULONG len;
} guest_rich_chunk;

static HRESULT STDMETHODCALLTYPE grc_qi(IRichChunk *iface, REFIID riid, void **ppv) {
    guest_rich_chunk *self = (guest_rich_chunk *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_irich_chunk)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE grc_addref(IRichChunk *iface) {
    return (ULONG)InterlockedIncrement(&((guest_rich_chunk *)iface)->refs);
}
static ULONG STDMETHODCALLTYPE grc_release(IRichChunk *iface) {
    return (ULONG)InterlockedDecrement(&((guest_rich_chunk *)iface)->refs);
}
static HRESULT STDMETHODCALLTYPE grc_get_data(
    IRichChunk *iface, ULONG *p_first, ULONG *p_len, LPWSTR *ppsz, PROPVARIANT *pv) {
    guest_rich_chunk *self = (guest_rich_chunk *)iface;
    if (p_first) *p_first = self->first;
    if (p_len) *p_len = self->len;
    if (ppsz) *ppsz = NULL;
    if (pv) memset(pv, 0, sizeof(*pv));
    return S_OK;
}
static const IRichChunkVtbl k_grc_vtbl = {grc_qi, grc_addref, grc_release, grc_get_data};

// ---------------------------------------------------------------------------
// Guest COM object 2: IObjectArray
// ---------------------------------------------------------------------------

typedef struct {
    const IObjectArrayVtbl *lpVtbl;
    LONG refs;
    IUnknown *items[4];
    UINT count;
} guest_object_array;

static HRESULT STDMETHODCALLTYPE goa_qi(IObjectArray *iface, REFIID riid, void **ppv) {
    guest_object_array *self = (guest_object_array *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iobject_array)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE goa_addref(IObjectArray *iface) {
    return (ULONG)InterlockedIncrement(&((guest_object_array *)iface)->refs);
}
static ULONG STDMETHODCALLTYPE goa_release(IObjectArray *iface) {
    return (ULONG)InterlockedDecrement(&((guest_object_array *)iface)->refs);
}
static HRESULT STDMETHODCALLTYPE goa_get_count(IObjectArray *iface, UINT *pc) {
    if (!pc) return E_POINTER;
    *pc = ((guest_object_array *)iface)->count;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE goa_get_at(
    IObjectArray *iface, UINT idx, REFIID riid, void **ppv) {
    guest_object_array *self = (guest_object_array *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (idx >= self->count || !self->items[idx]) return E_INVALIDARG;
    return self->items[idx]->lpVtbl->QueryInterface(self->items[idx], riid, ppv);
}
static const IObjectArrayVtbl k_goa_vtbl = {
    goa_qi, goa_addref, goa_release, goa_get_count, goa_get_at};

// ---------------------------------------------------------------------------
// Guest COM object 3: ICondition-only (refuses IID_ICondition2)
// ---------------------------------------------------------------------------

typedef struct {
    const IConditionVtbl *lpVtbl;
    LONG refs;
    int qi_calls;
} guest_cond_v1_only;

static HRESULT STDMETHODCALLTYPE gv1_qi(ICondition *iface, REFIID riid, void **ppv) {
    guest_cond_v1_only *self = (guest_cond_v1_only *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    self->qi_calls++;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_icondition)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gv1_addref(ICondition *iface) {
    return (ULONG)InterlockedIncrement(&((guest_cond_v1_only *)iface)->refs);
}
static ULONG STDMETHODCALLTYPE gv1_release(ICondition *iface) {
    return (ULONG)InterlockedDecrement(&((guest_cond_v1_only *)iface)->refs);
}
static HRESULT STDMETHODCALLTYPE gv1_get_clsid(ICondition *s, CLSID *c) { (void)s; (void)c; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE gv1_is_dirty(ICondition *s) { (void)s; return S_FALSE; }
static HRESULT STDMETHODCALLTYPE gv1_load(ICondition *s, IStream *st) { (void)s; (void)st; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE gv1_save(ICondition *s, IStream *st, BOOL b) { (void)s; (void)st; (void)b; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE gv1_size(ICondition *s, ULARGE_INTEGER *u) { (void)s; (void)u; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE gv1_type(ICondition *s, CONDITION_TYPE *t) { (void)s; if (!t) return E_POINTER; *t = CT_LEAF_CONDITION; return S_OK; }
static HRESULT STDMETHODCALLTYPE gv1_subs(ICondition *s, REFIID r, void **p) { (void)s; (void)r; if (p) *p = NULL; return E_FAIL; }
static HRESULT STDMETHODCALLTYPE gv1_cmp(ICondition *s, LPWSTR *a, CONDITION_OPERATION *b, PROPVARIANT *c) { (void)s; (void)a; (void)b; (void)c; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE gv1_vt(ICondition *s, LPWSTR *a) { (void)s; (void)a; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE gv1_norm(ICondition *s, LPWSTR *a) { (void)s; (void)a; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE gv1_terms(ICondition *s, IRichChunk **a, IRichChunk **b, IRichChunk **c) { (void)s; (void)a; (void)b; (void)c; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE gv1_clone(ICondition *s, ICondition **p) { (void)s; if (p) *p = NULL; return E_NOTIMPL; }

static const IConditionVtbl k_gv1_vtbl = {
    gv1_qi, gv1_addref, gv1_release, gv1_get_clsid, gv1_is_dirty, gv1_load, gv1_save,
    gv1_size, gv1_type, gv1_subs, gv1_cmp, gv1_vt, gv1_norm, gv1_terms, gv1_clone};

// ---------------------------------------------------------------------------
// Guest COM object 4: Recording IConditionFactory2 + IClassFactory
// ---------------------------------------------------------------------------

typedef struct {
    const icf2_vtbl *lpVtbl;
    LONG refs;
    icf2_iface *delegate;
    int leaf_calls;
    int not_calls;
    int compound_calls;
    int resolve_calls;
    CONDITION_OPERATION last_cop;
    DWORD last_cco;
    DWORD last_sqro;
    UINT last_compound_count;
    int last_sem_null;
    WCHAR last_sem[128];
    int last_loc_null;
    WCHAR last_loc[64];
    WCHAR last_leaf_str[128];
    IRichChunk *last_pt;
    IRichChunk *last_ot;
    IRichChunk *last_vt;
    HRESULT force_resolve_hr;
} guest_rec_factory;

static void copy_wstr_bounded(WCHAR *dst, size_t cap, LPCWSTR src) {
    if (!src) {
        dst[0] = 0;
        return;
    }
    size_t i = 0;
    while (i + 1 < cap && src[i] != 0) {
        dst[i] = src[i];
        i++;
    }
    dst[i] = 0;
}

static HRESULT STDMETHODCALLTYPE grf_qi(icf2_iface *iface, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_icondition_factory) ||
        guid_eq(riid, &k_iid_icondition_factory2)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE grf_addref(icf2_iface *iface) {
    return (ULONG)InterlockedIncrement(&((guest_rec_factory *)iface)->refs);
}
static ULONG STDMETHODCALLTYPE grf_release(icf2_iface *iface) {
    return (ULONG)InterlockedDecrement(&((guest_rec_factory *)iface)->refs);
}
static HRESULT STDMETHODCALLTYPE grf_make_not(icf2_iface *s, ICondition *a, BOOL b, ICondition **c) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->MakeNot(self->delegate, a, b, c);
}
static HRESULT STDMETHODCALLTYPE grf_make_and_or(icf2_iface *s, CONDITION_TYPE a, IEnumUnknown *b, BOOL c, ICondition **d) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->MakeAndOr(self->delegate, a, b, c, d);
}
static HRESULT STDMETHODCALLTYPE grf_make_leaf(
    icf2_iface *s, LPCWSTR a, CONDITION_OPERATION b, LPCWSTR c, const PROPVARIANT *d,
    IRichChunk *e, IRichChunk *f, IRichChunk *g, BOOL h, ICondition **i) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->MakeLeaf(self->delegate, a, b, c, d, e, f, g, h, i);
}
static HRESULT STDMETHODCALLTYPE grf_resolve(icf2_iface *s, ICondition *a, DWORD b, const SYSTEMTIME *c, ICondition **d) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->Resolve(self->delegate, a, b, c, d);
}
static HRESULT STDMETHODCALLTYPE grf_true_false(icf2_iface *s, BOOL a, DWORD b, REFIID c, void **d) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->CreateTrueFalse(self->delegate, a, b, c, d);
}
static HRESULT STDMETHODCALLTYPE grf_negation(icf2_iface *s, ICondition *sub, DWORD cco, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    self->not_calls++;
    self->last_cco = cco;
    return self->delegate->lpVtbl->CreateNegation(self->delegate, sub, cco, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE grf_compound_oa(
    icf2_iface *s, CONDITION_TYPE ct, IObjectArray *poa, DWORD cco, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    self->compound_calls++;
    self->last_cco = cco;
    UINT cnt = 0;
    if (poa && poa->lpVtbl->GetCount(poa, &cnt) == S_OK) {
        self->last_compound_count = cnt;
    } else {
        self->last_compound_count = 0xFFFFFFFFu;
    }
    return self->delegate->lpVtbl->CreateCompoundFromObjectArray(self->delegate, ct, poa, cco, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE grf_compound_arr(
    icf2_iface *s, CONDITION_TYPE ct, ICondition **arr, ULONG n, DWORD cco, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->CreateCompoundFromArray(self->delegate, ct, arr, n, cco, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE grf_str_leaf(
    icf2_iface *s, const PROPERTYKEY *pk, CONDITION_OPERATION op, LPCWSTR v, LPCWSTR loc,
    DWORD cco, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->CreateStringLeaf(self->delegate, pk, op, v, loc, cco, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE grf_int_leaf(
    icf2_iface *s, const PROPERTYKEY *pk, CONDITION_OPERATION op, INT32 v,
    DWORD cco, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->CreateIntegerLeaf(self->delegate, pk, op, v, cco, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE grf_bool_leaf(
    icf2_iface *s, const PROPERTYKEY *pk, CONDITION_OPERATION op, BOOL v,
    DWORD cco, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    return self->delegate->lpVtbl->CreateBooleanLeaf(self->delegate, pk, op, v, cco, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE grf_create_leaf(
    icf2_iface *s, const PROPERTYKEY *pk, CONDITION_OPERATION cop, const PROPVARIANT *pv,
    LPCWSTR sem, LPCWSTR loc, IRichChunk *pt, IRichChunk *ot, IRichChunk *vt,
    DWORD cco, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    self->leaf_calls++;
    self->last_cop = cop;
    self->last_cco = cco;
    self->last_sem_null = (sem == NULL);
    copy_wstr_bounded(self->last_sem, 128, sem);
    self->last_loc_null = (loc == NULL);
    copy_wstr_bounded(self->last_loc, 64, loc);
    self->last_pt = pt;
    self->last_ot = ot;
    self->last_vt = vt;
    if (pv && pv->vt == VT_LPWSTR && pv->pwszVal) {
        copy_wstr_bounded(self->last_leaf_str, 128, pv->pwszVal);
    }
    return self->delegate->lpVtbl->CreateLeaf(
        self->delegate, pk, cop, pv, sem, loc, pt, ot, vt, cco, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE grf_resolve_cond(
    icf2_iface *s, ICondition *pc, DWORD sqro, const SYSTEMTIME *pst, REFIID riid, void **ppv) {
    guest_rec_factory *self = (guest_rec_factory *)s;
    self->resolve_calls++;
    self->last_sqro = sqro;
    if (FAILED(self->force_resolve_hr)) {
        if (ppv) *ppv = NULL;
        return self->force_resolve_hr;
    }
    return self->delegate->lpVtbl->ResolveCondition(self->delegate, pc, sqro, pst, riid, ppv);
}

static const icf2_vtbl k_grf_vtbl = {
    grf_qi, grf_addref, grf_release,
    grf_make_not, grf_make_and_or, grf_make_leaf, grf_resolve,
    grf_true_false, grf_negation, grf_compound_oa, grf_compound_arr,
    grf_str_leaf, grf_int_leaf, grf_bool_leaf, grf_create_leaf, grf_resolve_cond};

typedef struct {
    const IClassFactoryVtbl *lpVtbl;
    LONG refs;
    guest_rec_factory *target;
} guest_class_factory;

static HRESULT STDMETHODCALLTYPE gcf_qi(IClassFactory *iface, REFIID riid, void **ppv) {
    guest_class_factory *self = (guest_class_factory *)iface;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iclassfactory)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gcf_addref(IClassFactory *iface) {
    return (ULONG)InterlockedIncrement(&((guest_class_factory *)iface)->refs);
}
static ULONG STDMETHODCALLTYPE gcf_release(IClassFactory *iface) {
    return (ULONG)InterlockedDecrement(&((guest_class_factory *)iface)->refs);
}
static HRESULT STDMETHODCALLTYPE gcf_create(
    IClassFactory *iface, IUnknown *outer, REFIID riid, void **ppv) {
    guest_class_factory *self = (guest_class_factory *)iface;
    if (outer) return CLASS_E_NOAGGREGATION;
    return grf_qi((icf2_iface *)self->target, riid, ppv);
}
static HRESULT STDMETHODCALLTYPE gcf_lock(IClassFactory *iface, BOOL lock) {
    (void)iface; (void)lock;
    return S_OK;
}
static const IClassFactoryVtbl k_gcf_vtbl = {
    gcf_qi, gcf_addref, gcf_release, gcf_create, gcf_lock};

int main(void) {
    HMODULE h_storage = LoadLibraryA("windows.storage.dll");
    HMODULE h_ole32 = LoadLibraryA("ole32.dll");
    CHECK(h_storage != NULL && h_ole32 != NULL);

    pfn_leaf_ex p_leaf_ex = (pfn_leaf_ex)GetProcAddress(h_storage, MAKEINTRESOURCEA(814));
    pfn_and_or_ex p_and_or_ex = (pfn_and_or_ex)GetProcAddress(h_storage, MAKEINTRESOURCEA(815));
    pfn_and_or p_and_or = (pfn_and_or)GetProcAddress(h_storage, MAKEINTRESOURCEA(816));
    pfn_leaf p_leaf = (pfn_leaf)GetProcAddress(h_storage, MAKEINTRESOURCEA(817));
    pfn_combine p_combine = (pfn_combine)GetProcAddress(h_storage, MAKEINTRESOURCEA(825));
    pfn_not_ex p_not_ex = (pfn_not_ex)GetProcAddress(h_storage, MAKEINTRESOURCEA(830));
    pfn_not p_not = (pfn_not)GetProcAddress(h_storage, MAKEINTRESOURCEA(844));
    pfn_range p_range = (pfn_range)GetProcAddress(h_storage, MAKEINTRESOURCEA(845));
    pfn_combine_ex p_combine_ex = (pfn_combine_ex)GetProcAddress(h_storage, MAKEINTRESOURCEA(847));
    pfn_create_factory p_factory = (pfn_create_factory)GetProcAddress(h_storage, MAKEINTRESOURCEA(849));
    CHECK(p_leaf_ex && p_and_or_ex && p_and_or && p_leaf && p_combine &&
          p_not_ex && p_not && p_range && p_combine_ex && p_factory);

    pfn_cotask_free p_co_free = (pfn_cotask_free)GetProcAddress(h_ole32, "CoTaskMemFree");
    pfn_pv_clear p_pv_clear = (pfn_pv_clear)GetProcAddress(h_ole32, "PropVariantClear");
    pfn_co_reg_cf p_co_reg = (pfn_co_reg_cf)GetProcAddress(h_ole32, "CoRegisterClassObject");
    pfn_co_rev_cf p_co_rev = (pfn_co_rev_cf)GetProcAddress(h_ole32, "CoRevokeClassObject");
    CHECK(p_co_free && p_pv_clear && p_co_reg && p_co_rev);

    // 1. #849 SHCreateConditionFactory: negative + positive + unaligned output.
    void *bad_out = (void *)(UINT_PTR)1;
    CHECK(p_factory(&k_iid_icondition_factory2, NULL) == E_POINTER);
    CHECK(p_factory(NULL, &bad_out) == E_INVALIDARG && bad_out == NULL);
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_factory(&k_iid_icondition, &bad_out) == E_NOINTERFACE && bad_out == NULL);

    BYTE raw_cf[12];
    memset(raw_cf, 0xA5, sizeof(raw_cf));
    CHECK(p_factory(&k_iid_icondition_factory2, (void **)(raw_cf + 1)) == S_OK);
    CHECK(raw_cf[0] == 0xA5 && raw_cf[9] == 0xA5);
    icf2_iface *pcf = NULL;
    memcpy(&pcf, raw_cf + 1, sizeof(pcf));
    CHECK(pcf != NULL);

    // Verify QI for IConditionFactory & IUnknown on the returned factory.
    void *pcf1 = NULL;
    CHECK(pcf->lpVtbl->QueryInterface(pcf, &k_iid_icondition_factory, &pcf1) == S_OK && pcf1);
    ((IUnknown *)pcf1)->lpVtbl->Release((IUnknown *)pcf1);

    // 2. #814 SHCreateLeafConditionEx: guest IRichChunk + unaligned PROPERTYKEY/PROPVARIANT/out.
    guest_rich_chunk c_prop = {&k_grc_vtbl, 1, 0, 4};
    guest_rich_chunk c_op = {&k_grc_vtbl, 1, 5, 2};
    guest_rich_chunk c_val = {&k_grc_vtbl, 1, 8, 4};

    BYTE raw_pk[sizeof(PROPERTYKEY) + 2];
    memcpy(raw_pk + 1, &k_pkey_size, sizeof(PROPERTYKEY));
    PROPVARIANT pv_i4;
    memset(&pv_i4, 0, sizeof(pv_i4));
    pv_i4.vt = VT_I4;
    pv_i4.lVal = 2048;
    BYTE raw_pv[sizeof(PROPVARIANT) + 2];
    memcpy(raw_pv + 1, &pv_i4, sizeof(PROPVARIANT));
    BYTE raw_leaf_out[12];
    memset(raw_leaf_out, 0x3C, sizeof(raw_leaf_out));

    CHECK(p_leaf_ex(
        (const PROPERTYKEY *)(raw_pk + 1), COP_GREATERTHANOREQUAL, (const PROPVARIANT *)(raw_pv + 1),
        L"System.StructuredQueryType.Integer", L"en-US",
        (IRichChunk *)&c_prop, (IRichChunk *)&c_op, (IRichChunk *)&c_val,
        pcf, &k_iid_icondition2, (void **)(raw_leaf_out + 1)) == S_OK);
    CHECK(raw_leaf_out[0] == 0x3C && raw_leaf_out[9] == 0x3C);
    ICondition2 *leaf2 = NULL;
    memcpy(&leaf2, raw_leaf_out + 1, sizeof(leaf2));
    CHECK(leaf2 != NULL);
    CHECK(c_prop.refs == 2 && c_op.refs == 2 && c_val.refs == 2);

    CONDITION_TYPE ct = (CONDITION_TYPE)99;
    CHECK(leaf2->lpVtbl->GetConditionType(leaf2, &ct) == S_OK && ct == CT_LEAF_CONDITION);

    PROPERTYKEY pk_out;
    CONDITION_OPERATION op_out = COP_IMPLICIT;
    PROPVARIANT pv_out;
    memset(&pv_out, 0, sizeof(pv_out));
    CHECK(leaf2->lpVtbl->GetLeafConditionInfo(leaf2, &pk_out, &op_out, &pv_out) == S_OK);
    CHECK(memcmp(&pk_out, &k_pkey_size, sizeof(PROPERTYKEY)) == 0);
    CHECK(op_out == COP_GREATERTHANOREQUAL);
    CHECK(pv_out.vt == VT_I4 && pv_out.lVal == 2048);
    CHECK(p_pv_clear(&pv_out) == S_OK);

    LPWSTR pname = NULL;
    CHECK(leaf2->lpVtbl->GetComparisonInfo(leaf2, &pname, NULL, NULL) == S_OK && pname);
    CHECK(wcscmp(pname, L"System.Size") == 0);
    p_co_free(pname);

    LPWSTR vt_str = NULL;
    CHECK(leaf2->lpVtbl->GetValueType(leaf2, &vt_str) == S_OK && vt_str);
    CHECK(wcscmp(vt_str, L"System.StructuredQueryType.Integer") == 0);
    p_co_free(vt_str);

    LPWSTR loc_str = NULL;
    CHECK(leaf2->lpVtbl->GetLocale(leaf2, &loc_str) == S_OK && loc_str);
    CHECK(wcscmp(loc_str, L"en-US") == 0);
    p_co_free(loc_str);

    IRichChunk *t0 = NULL, *t1 = NULL, *t2 = NULL;
    CHECK(leaf2->lpVtbl->GetInputTerms(leaf2, &t0, &t1, &t2) == S_OK);
    CHECK(t0 == (IRichChunk *)&c_prop && t1 == (IRichChunk *)&c_op && t2 == (IRichChunk *)&c_val);
    t0->lpVtbl->Release(t0);
    t1->lpVtbl->Release(t1);
    t2->lpVtbl->Release(t2);

    // Clone produces an independent condition.
    ICondition *cloned_leaf = NULL;
    CHECK(leaf2->lpVtbl->Clone(leaf2, &cloned_leaf) == S_OK && cloned_leaf && cloned_leaf != (ICondition *)leaf2);
    cloned_leaf->lpVtbl->Release(cloned_leaf);

    // Release leaf2 -> all 3 guest IRichChunk refs drop back to 1.
    CHECK(leaf2->lpVtbl->Release(leaf2) == 0);
    CHECK(c_prop.refs == 1 && c_op.refs == 1 && c_val.refs == 1);

    // Negative #814 checks.
    CHECK(p_leaf_ex(&k_pkey_size, COP_EQUAL, &pv_i4, NULL, NULL, NULL, NULL, NULL, pcf, &k_iid_icondition, NULL) == E_POINTER);
    CHECK(p_leaf_ex(&k_pkey_size, COP_EQUAL, &pv_i4, NULL, NULL, NULL, NULL, NULL, NULL, &k_iid_icondition, &bad_out) == E_INVALIDARG);
    CHECK(p_leaf_ex(&k_pkey_size, (CONDITION_OPERATION)99, &pv_i4, NULL, NULL, NULL, NULL, NULL, pcf, &k_iid_icondition, &bad_out) == E_INVALIDARG);

    // 3. #817 SHCreateLeafCondition: VT_LPWSTR + locale + NULL semantic type.
    PROPVARIANT bad_value = {0};
    bad_value.vt = VT_UNKNOWN;
    bad_value.punkVal = (IUnknown *)(UINT_PTR)1;
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_leaf(&k_pkey_custom, COP_EQUAL, &bad_value, NULL, &k_iid_icondition, &bad_out) == E_INVALIDARG && !bad_out);
    bad_value.vt = VT_LPWSTR;
    CHECK(p_leaf(&k_pkey_custom, COP_EQUAL, &bad_value, NULL, &k_iid_icondition, &bad_out) == E_INVALIDARG && !bad_out);
    PROPVARIANT pv_str;
    memset(&pv_str, 0, sizeof(pv_str));
    pv_str.vt = VT_LPWSTR;
    pv_str.pwszVal = (LPWSTR)L"hello";
    ICondition2 *leaf_s = NULL;
    CHECK(p_leaf(&k_pkey_custom, COP_VALUE_CONTAINS, &pv_str, L"fr-FR", &k_iid_icondition2, (void **)&leaf_s) == S_OK);
    CHECK(leaf_s != NULL);
    vt_str = (LPWSTR)(UINT_PTR)1;
    CHECK(leaf_s->lpVtbl->GetValueType(leaf_s, &vt_str) == S_OK && vt_str == NULL);
    loc_str = NULL;
    CHECK(leaf_s->lpVtbl->GetLocale(leaf_s, &loc_str) == S_OK && loc_str && wcscmp(loc_str, L"fr-FR") == 0);
    p_co_free(loc_str);

    PROPVARIANT pv_i4_b;
    memset(&pv_i4_b, 0, sizeof(pv_i4_b));
    pv_i4_b.vt = VT_I4;
    pv_i4_b.lVal = 4096;
    ICondition *c1 = NULL, *c2 = NULL;
    CHECK(p_leaf(&k_pkey_size, COP_GREATERTHAN, &pv_i4, NULL, &k_iid_icondition, (void **)&c1) == S_OK);
    CHECK(p_leaf(&k_pkey_size, COP_LESSTHAN, &pv_i4_b, NULL, &k_iid_icondition, (void **)&c2) == S_OK);

    // 4. #815 SHCreateAndOrConditionEx & #816 SHCreateAndOrCondition with guest IObjectArray.
    guest_object_array goa = {&k_goa_vtbl, 1, {(IUnknown *)c1, (IUnknown *)c2, NULL, NULL}, 2};
    ICondition *and_c = NULL, *or_c = NULL;
    CHECK(p_and_or_ex(CT_AND_CONDITION, (IObjectArray *)&goa, pcf, &k_iid_icondition, (void **)&and_c) == S_OK);
    CHECK(and_c->lpVtbl->GetConditionType(and_c, &ct) == S_OK && ct == CT_AND_CONDITION);
    CHECK(p_and_or(CT_OR_CONDITION, (IObjectArray *)&goa, &k_iid_icondition, (void **)&or_c) == S_OK);
    CHECK(or_c->lpVtbl->GetConditionType(or_c, &ct) == S_OK && ct == CT_OR_CONDITION);

    IEnumUnknown *en = NULL;
    CHECK(and_c->lpVtbl->GetSubConditions(and_c, &k_iid_ienum_unknown, (void **)&en) == S_OK && en);
    IUnknown *enum_items[3] = {NULL, NULL, NULL};
    ULONG fetched = 0;
    CHECK(en->lpVtbl->Next(en, 3, enum_items, &fetched) == S_FALSE && fetched == 2);
    CHECK(enum_items[0] == (IUnknown *)c1 && enum_items[1] == (IUnknown *)c2);
    enum_items[0]->lpVtbl->Release(enum_items[0]);
    enum_items[1]->lpVtbl->Release(enum_items[1]);
    en->lpVtbl->Release(en);
    and_c->lpVtbl->Release(and_c);
    or_c->lpVtbl->Release(or_c);
    CHECK(goa.refs == 1);

    // Invalid CT on #815 / #816.
    CHECK(p_and_or_ex(CT_NOT_CONDITION, (IObjectArray *)&goa, pcf, &k_iid_icondition, &bad_out) == E_INVALIDARG);
    CHECK(p_and_or(CT_LEAF_CONDITION, (IObjectArray *)&goa, &k_iid_icondition, &bad_out) == E_INVALIDARG);
    CHECK(p_and_or(CT_AND_CONDITION, (IObjectArray *)(UINT_PTR)0x10, &k_iid_icondition, &bad_out) == E_INVALIDARG);

    // 5. #830 SHCreateNotConditionEx & #844 SHCreateNotCondition.
    // Guest ICondition-only object (no ICondition2) must fail with E_NOINTERFACE.
    guest_cond_v1_only v1_only = {&k_gv1_vtbl, 1, 0};
    bad_out = (void *)(UINT_PTR)1;
    CHECK(p_not_ex((ICondition *)&v1_only, pcf, &k_iid_icondition, &bad_out) == E_NOINTERFACE);
    CHECK(bad_out == NULL && v1_only.qi_calls == 1 && v1_only.refs == 1);
    CHECK(p_not((ICondition *)&v1_only, &k_iid_icondition, &bad_out) == E_NOINTERFACE);
    CHECK(bad_out == NULL && v1_only.refs == 1);

    ICondition *not_c = NULL;
    CHECK(p_not(c1, &k_iid_icondition, (void **)&not_c) == S_OK && not_c);
    CHECK(not_c->lpVtbl->GetConditionType(not_c, &ct) == S_OK && ct == CT_NOT_CONDITION);
    ICondition *inner_c = NULL;
    CHECK(not_c->lpVtbl->GetSubConditions(not_c, &k_iid_icondition, (void **)&inner_c) == S_OK);
    CHECK(inner_c == c1);
    inner_c->lpVtbl->Release(inner_c);
    not_c->lpVtbl->Release(not_c);

    // 6. #847 SHCombineMultipleConditionsEx & #825 SHCombineMultipleConditions.
    CHECK(p_combine_ex(CT_AND_CONDITION, NULL, 0, pcf, &k_iid_icondition, &bad_out) == E_INVALIDARG);
    ICondition *all_null[2] = {NULL, NULL};
    CHECK(p_combine_ex(CT_AND_CONDITION, all_null, 2, pcf, &k_iid_icondition, &bad_out) == E_INVALIDARG);
    CHECK(p_combine(CT_NOT_CONDITION, &c1, 1, &k_iid_icondition, &bad_out) == E_INVALIDARG);

    // Sparse single entry -> returns c1 directly without calling pcf!
    ICondition *sparse1[3] = {NULL, c1, NULL};
    ICondition *unwrapped = NULL;
    CHECK(p_combine_ex(CT_OR_CONDITION, sparse1, 3, NULL, &k_iid_icondition, (void **)&unwrapped) == S_OK);
    CHECK(unwrapped == c1);
    unwrapped->lpVtbl->Release(unwrapped);

    // Sparse 2 entries via unaligned array and unaligned output.
    ICondition *sparse2_src[4] = {NULL, c1, NULL, c2};
    BYTE raw_arr[sizeof(sparse2_src) + 2];
    memcpy(raw_arr + 1, sparse2_src, sizeof(sparse2_src));
    BYTE raw_comb_out[12];
    memset(raw_comb_out, 0x77, sizeof(raw_comb_out));
    CHECK(p_combine(
        CT_AND_CONDITION, (ICondition **)(raw_arr + 1), 4,
        &k_iid_icondition, (void **)(raw_comb_out + 1)) == S_OK);
    CHECK(raw_comb_out[0] == 0x77 && raw_comb_out[9] == 0x77);
    ICondition *comb = NULL;
    memcpy(&comb, raw_comb_out + 1, sizeof(comb));
    CHECK(comb != NULL);
    CHECK(comb->lpVtbl->GetConditionType(comb, &ct) == S_OK && ct == CT_AND_CONDITION);
    IObjectArray *oa_sub = NULL;
    CHECK(comb->lpVtbl->GetSubConditions(comb, &k_iid_iobject_array, (void **)&oa_sub) == S_OK && oa_sub);
    UINT sub_cnt = 0;
    CHECK(oa_sub->lpVtbl->GetCount(oa_sub, &sub_cnt) == S_OK && sub_cnt == 2);
    oa_sub->lpVtbl->Release(oa_sub);
    comb->lpVtbl->Release(comb);

    // 7. #845 CreateConditionRange: Path A bounded, Path A unbounded, Path B (NULL/excluded/FILETIME).
    PROPVARIANT pv_lo, pv_hi, pv_empty;
    memset(&pv_lo, 0, sizeof(pv_lo));
    memset(&pv_hi, 0, sizeof(pv_hi));
    memset(&pv_empty, 0, sizeof(pv_empty));
    pv_lo.vt = VT_I4; pv_lo.lVal = 10;
    pv_hi.vt = VT_I4; pv_hi.lVal = 25;

    ICondition *r_bounded = NULL;
    CHECK(p_range(
        &k_pkey_size, COP_GREATERTHANOREQUAL, &pv_lo, COP_LESSTHAN, &pv_hi,
        L"System.StructuredQueryType.Integer", L"en-US", &r_bounded) == S_OK && r_bounded);
    CHECK(r_bounded->lpVtbl->GetConditionType(r_bounded, &ct) == S_OK && ct == CT_AND_CONDITION);
    r_bounded->lpVtbl->Release(r_bounded);

    ICondition *r_unbounded = NULL;
    CHECK(p_range(
        &k_pkey_size, COP_GREATERTHAN, &pv_lo, COP_LESSTHANOREQUAL, &pv_empty,
        L"System.StructuredQueryType.Integer", NULL, &r_unbounded) == S_OK && r_unbounded);
    CHECK(r_unbounded->lpVtbl->GetConditionType(r_unbounded, &ct) == S_OK && ct == CT_LEAF_CONDITION);
    r_unbounded->lpVtbl->Release(r_unbounded);

    PROPVARIANT pv_ft1, pv_ft2;
    memset(&pv_ft1, 0, sizeof(pv_ft1));
    memset(&pv_ft2, 0, sizeof(pv_ft2));
    pv_ft1.vt = VT_FILETIME; pv_ft1.filetime.dwLowDateTime = 100; pv_ft1.filetime.dwHighDateTime = 1;
    pv_ft2.vt = VT_FILETIME; pv_ft2.filetime.dwLowDateTime = 200; pv_ft2.filetime.dwHighDateTime = 1;
    ICondition *r_ft = NULL;
    CHECK(p_range(
        &k_pkey_size, COP_GREATERTHANOREQUAL, &pv_ft1, COP_LESSTHANOREQUAL, &pv_ft2,
        L"System.StructuredQueryType.DateTime", L"en-US", &r_ft) == S_OK && r_ft);
    CHECK(r_ft->lpVtbl->GetConditionType(r_ft, &ct) == S_OK && ct == CT_AND_CONDITION);
    r_ft->lpVtbl->Release(r_ft);

    CHECK(p_range(&k_pkey_size, COP_GREATERTHANOREQUAL, &pv_lo, COP_LESSTHAN, &pv_hi, NULL, NULL, NULL) == E_POINTER);
    CHECK(p_range(NULL, COP_GREATERTHANOREQUAL, &pv_lo, COP_LESSTHAN, &pv_hi, NULL, NULL, (ICondition **)&bad_out) == E_INVALIDARG);

    // 8. Guest IConditionFactory2 direct dispatch (#814 12-arg bridge, #815, #830, #847)
    //    AND CoRegisterClassObject(CLSID_ConditionFactory) override (#849, #817, #845 Path A->B).
    guest_rec_factory rec;
    memset(&rec, 0, sizeof(rec));
    rec.lpVtbl = &k_grf_vtbl;
    rec.refs = 1;
    rec.delegate = pcf;
    rec.force_resolve_hr = S_OK;

    ICondition *g_leaf = NULL;
    CHECK(p_leaf_ex(
        &k_pkey_size, COP_EQUAL, &pv_lo, L"Custom.Sem", L"ja-JP",
        (IRichChunk *)&c_prop, (IRichChunk *)&c_op, (IRichChunk *)&c_val,
        (icf2_iface *)&rec, &k_iid_icondition, (void **)&g_leaf) == S_OK && g_leaf);
    CHECK(rec.leaf_calls == 1 && rec.last_cop == COP_EQUAL && rec.last_cco == 0);
    CHECK(!rec.last_sem_null && wcscmp(rec.last_sem, L"Custom.Sem") == 0);
    CHECK(!rec.last_loc_null && wcscmp(rec.last_loc, L"ja-JP") == 0);
    CHECK(rec.last_pt == (IRichChunk *)&c_prop && rec.last_ot == (IRichChunk *)&c_op &&
          rec.last_vt == (IRichChunk *)&c_val);
    g_leaf->lpVtbl->Release(g_leaf);

    ICondition *g_comb = NULL;
    CHECK(p_combine_ex(
        CT_OR_CONDITION, sparse2_src, 4, (icf2_iface *)&rec,
        &k_iid_icondition, (void **)&g_comb) == S_OK && g_comb);
    CHECK(rec.compound_calls == 1 && rec.last_compound_count == 2);
    g_comb->lpVtbl->Release(g_comb);

    guest_class_factory gcf = {&k_gcf_vtbl, 1, &rec};
    DWORD cookie = 0;
    CHECK(p_co_reg(
        &k_clsid_condition_factory, (IUnknown *)&gcf, CLSCTX_INPROC_SERVER,
        REGCLS_MULTIPLEUSE, &cookie) == S_OK && cookie != 0);

    // #849 returns our registered guest factory.
    icf2_iface *reg_cf = NULL;
    CHECK(p_factory(&k_iid_icondition_factory2, (void **)&reg_cf) == S_OK);
    CHECK(reg_cf == (icf2_iface *)&rec);
    reg_cf->lpVtbl->Release(reg_cf);

    // #817 passes 4th parameter as pszLocaleName and pszSemanticType == NULL.
    rec.leaf_calls = 0;
    ICondition *reg_leaf = NULL;
    CHECK(p_leaf(&k_pkey_size, COP_EQUAL, &pv_lo, L"de-DE", &k_iid_icondition, (void **)&reg_leaf) == S_OK);
    CHECK(rec.leaf_calls == 1 && rec.last_sem_null && !rec.last_loc_null && wcscmp(rec.last_loc, L"de-DE") == 0);
    reg_leaf->lpVtbl->Release(reg_leaf);

    // #845 Path A -> Path B fallback when guest ResolveCondition returns E_FAIL.
    rec.leaf_calls = 0;
    rec.resolve_calls = 0;
    rec.compound_calls = 0;
    rec.force_resolve_hr = E_FAIL;
    ICondition *fb_range = NULL;
    CHECK(p_range(
        &k_pkey_size, COP_GREATERTHANOREQUAL, &pv_lo, COP_LESSTHAN, &pv_hi,
        L"System.StructuredQueryType.Integer", L"de-DE", &fb_range) == S_OK && fb_range);
    CHECK(rec.resolve_calls == 1 && rec.last_sqro == SQRO_DONT_RESOLVE_DATETIME_VAL);
    CHECK(wcscmp(rec.last_leaf_str, L"[10|(25|F") == 0);
    CHECK(rec.leaf_calls == 3 && rec.compound_calls == 1 && rec.last_compound_count == 2);
    CHECK(wcscmp(rec.last_loc, L"de-DE") == 0);
    fb_range->lpVtbl->Release(fb_range);

    // #845 excluded semantic type skips Path A directly.
    rec.leaf_calls = 0;
    rec.resolve_calls = 0;
    rec.compound_calls = 0;
    ICondition *excl_range = NULL;
    CHECK(p_range(
        &k_pkey_size, COP_GREATERTHANOREQUAL, &pv_lo, COP_LESSTHANOREQUAL, &pv_hi,
        L"System.StructuredQueryType.SortKeyDescription", L"de-DE", &excl_range) == S_OK && excl_range);
    CHECK(rec.resolve_calls == 0 && rec.leaf_calls == 2 && rec.compound_calls == 1);
    excl_range->lpVtbl->Release(excl_range);

    CHECK(p_co_rev(cookie) == S_OK);
    CHECK(rec.refs == 1 && gcf.refs == 1);

    leaf_s->lpVtbl->Release(leaf_s);
    c1->lpVtbl->Release(c1);
    c2->lpVtbl->Release(c2);
    pcf->lpVtbl->Release(pcf);

    puts("PASS zero_storage_conditions");
    return 0;
}
