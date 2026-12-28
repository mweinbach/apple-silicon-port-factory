// Win64 guest verification for dcomp.dll / wuceffects.dll effect description exports:
// CreateEffectDescription, SerializeEffectDescription, and DeserializeEffectDescription.
// Verifies the real Windows 17763.9020 WinRT/D2D interop graph flattening,
// exact 19-slot IEffectDescription / 4-slot ISerializedEffectDescription / 3-slot
// IWrappedString vtable ABIs, exact 4-section binary wire format roundtrip,
// private Rust ownership tamper resistance, odd-aligned guest I/O, and negative
// validation paths.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define FX_S_OK          ((HRESULT)0x00000000L)
#define FX_E_NOTIMPL     ((HRESULT)0x80004001L)
#define FX_E_NOINTERFACE ((HRESULT)0x80004002L)
#define FX_E_POINTER     ((HRESULT)0x80004003L)
#define FX_E_OUTOFMEMORY ((HRESULT)0x8007000EL)
#define FX_E_INVALIDARG  ((HRESULT)0x80070057L)

#define EXPR_TYPE_SCALAR    0x12u
#define EXPR_TYPE_COLOR     0x46u
#define EXPR_TYPE_MATRIX3X2 0x68u

#define MAPPING_DIRECT           1u
#define MAPPING_COLOR_TO_VECTOR4 10u

#define PT_UINT32       5
#define PT_SINGLE       8
#define PT_SINGLE_ARRAY 1032

typedef uintptr_t HSTRING_HANDLE;

typedef HRESULT (WINAPI *WinCreateStringFn)(LPCWSTR, UINT32, HSTRING_HANDLE *);
typedef HRESULT (WINAPI *WinDeleteStringFn)(HSTRING_HANDLE);
typedef LPCWSTR (WINAPI *WinGetRawBufFn)(HSTRING_HANDLE, UINT32 *);
typedef void *  (WINAPI *CoTaskMemAllocFn)(SIZE_T);

typedef HRESULT (WINAPI *CreateEffectDescFn)(void *, void *, void **);
typedef HRESULT (WINAPI *SerializeEffectDescFn)(const void *, void **);
typedef HRESULT (WINAPI *DeserializeEffectDescFn)(const void *, UINT32, void **);

// Verified vtable method signatures from wuceffects.dll 17763.9020.
typedef ULONG       (WINAPI *RefAddRefFn)(void *);
typedef ULONG       (WINAPI *RefReleaseFn)(void *);
typedef UINT32      (WINAPI *FxGetU32Fn)(const void *);
typedef UINT32      (WINAPI *FxGetU32ByIdxFn)(const void *, UINT32);
typedef void        (WINAPI *FxGetPropDescFn)(const void *, UINT32, HSTRING_HANDLE *, UINT32 *, BYTE *);
typedef void        (WINAPI *FxGetInputNameFn)(const void *, UINT32, HSTRING_HANDLE *);
typedef BYTE        (WINAPI *FxFindByNameFn)(const void *, HSTRING_HANDLE, UINT32 *);
typedef BYTE        (WINAPI *FxGetBoolFn)(const void *);
typedef BYTE        (WINAPI *FxGetBoolByIdxFn)(const void *, UINT32);
typedef BYTE        (WINAPI *FxIsExternalSgFn)(const void *, UINT32, GUID *);
typedef HRESULT     (WINAPI *FxCreateInstanceFn)(const void *, void **);
typedef HRESULT     (WINAPI *FxGetTelemetryFn)(const void *, void **);
typedef BYTE        (WINAPI *FxIsEquivFn)(const void *, const void *);
typedef const char *(WINAPI *WrappedStrGetFn)(const void *);
typedef UINT32      (WINAPI *SerGetSizeFn)(const void *);
typedef const BYTE *(WINAPI *SerGetBufFn)(const void *);

static WinCreateStringFn g_win_create_str = NULL;
static WinDeleteStringFn g_win_delete_str = NULL;
static WinGetRawBufFn    g_win_get_raw    = NULL;
static CoTaskMemAllocFn  g_co_alloc       = NULL;

static const GUID kIID_IUnknown = {
    0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID kIID_IInspectable = {
    0xaf86e2e0, 0xb12d, 0x4c6a, { 0x9c, 0x5a, 0xd7, 0xaa, 0x65, 0x10, 0x1e, 0x90 }
};
static const GUID kIID_IPropertyValue = {
    0x4bd682dd, 0x7554, 0x40e9, { 0x9a, 0x9b, 0x82, 0x65, 0x4e, 0xde, 0x7e, 0x62 }
};
static const GUID kIID_IGraphicsEffect = {
    0xcb51c0ce, 0x8fe6, 0x4636, { 0xb2, 0x02, 0x86, 0x1f, 0xaa, 0x07, 0xd8, 0xf3 }
};
static const GUID kIID_IGraphicsEffectSource = {
    0x2d8f9ddc, 0x4339, 0x4eb9, { 0x92, 0x16, 0xf9, 0xde, 0xb7, 0x56, 0x58, 0xa2 }
};
static const GUID kIID_IGraphicsEffectD2D1Interop = {
    0x2fc57384, 0xa068, 0x44d7, { 0xa3, 0x31, 0x30, 0x98, 0x2f, 0xcf, 0x71, 0x77 }
};
static const GUID kIID_ICompositionEffectSourceParameter = {
    0x858ab13a, 0x3292, 0x4e4e, { 0xb3, 0xbb, 0x2b, 0x6c, 0x65, 0x44, 0xa6, 0xee }
};
static const GUID kIID_IIterable_HSTRING = {
    0xe2fcc7c1, 0x3bfc, 0x5a0b, { 0xb2, 0xb0, 0x72, 0xe7, 0x69, 0xd1, 0xcb, 0x7e }
};
static const GUID kIID_IIterator_HSTRING = {
    0x8c304ebb, 0x6615, 0x50a4, { 0x88, 0x29, 0x87, 0x9e, 0xcd, 0x44, 0x32, 0x36 }
};

static const GUID kCLSID_Null = {
    0x00000000, 0x0000, 0x0000, { 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00 }
};
static const GUID kCLSID_Unknown = {
    0x11111111, 0x2222, 0x3333, { 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb }
};
static const GUID kCLSID_GaussianBlur = {
    0x1feb6d69, 0x2fe6, 0x4ac9, { 0x8c, 0x58, 0x1d, 0x7f, 0x93, 0xe7, 0xa6, 0xa5 }
};
static const GUID kCLSID_Saturation = {
    0x5cb2d9cf, 0x327d, 0x459f, { 0xa0, 0xce, 0x40, 0xc0, 0xb2, 0x08, 0x6b, 0xf7 }
};
static const GUID kCLSID_Flood = {
    0x61c23c20, 0xae69, 0x4d8e, { 0x94, 0xcf, 0x50, 0x07, 0x8d, 0xf6, 0x38, 0xf2 }
};
static const GUID kCLSID_Composite = {
    0x48fc9f51, 0xf6ac, 0x48f1, { 0x8b, 0x58, 0x3b, 0x28, 0xac, 0x46, 0xf7, 0x6d }
};
static const GUID kCLSID_AffineTransform2D = {
    0x6aa97485, 0x6354, 0x4cfc, { 0x90, 0x8c, 0xe4, 0xa7, 0x4f, 0x62, 0xc9, 0x6c }
};
static const GUID kCLSID_Border = {
    0x2a2d49c0, 0x4acf, 0x43c7, { 0x8c, 0x6a, 0x7c, 0x4a, 0x27, 0x87, 0x4d, 0x27 }
};

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT make_hstr(LPCWSTR s, HSTRING_HANDLE *out) {
    return g_win_create_str(s, (UINT32)wcslen(s), out);
}

static int hstr_eq_w(HSTRING_HANDLE h, LPCWSTR expected) {
    UINT32 len = 0;
    LPCWSTR raw = g_win_get_raw(h, &len);
    if (!raw) return expected[0] == 0;
    return len == (UINT32)wcslen(expected) && wcsncmp(raw, expected, len) == 0;
}

static UINT32 read_le32(const BYTE *p) {
    UINT32 v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void write_le32(BYTE *p, UINT32 v) {
    memcpy(p, &v, sizeof(v));
}

// ---------------------------------------------------------------------------
// Guest IPropertyValue COM Object
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
    INT32 ptype;
    UINT32 u32_val;
    float f32_val;
    float f32_arr[6];
    UINT32 arr_len;
} GuestPv;

static HRESULT WINAPI gpv_notimpl(void *this_) { (void)this_; return FX_E_NOTIMPL; }

static HRESULT WINAPI gpv_qi(void *this_, const GUID *iid, void **ppv) {
    GuestPv *self = (GuestPv *)this_;
    if (!ppv) return FX_E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &kIID_IUnknown) || guid_eq(iid, &kIID_IInspectable)
        || guid_eq(iid, &kIID_IPropertyValue)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return FX_S_OK;
    }
    return FX_E_NOINTERFACE;
}

static ULONG WINAPI gpv_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestPv *)this_)->refs);
}

static ULONG WINAPI gpv_release(void *this_) {
    GuestPv *self = (GuestPv *)this_;
    LONG r = InterlockedDecrement(&self->refs);
    if (r == 0) free(self);
    return (ULONG)r;
}

static HRESULT WINAPI gpv_get_type(void *this_, INT32 *out) {
    *out = ((GuestPv *)this_)->ptype;
    return FX_S_OK;
}

static HRESULT WINAPI gpv_get_u32(void *this_, UINT32 *out) {
    GuestPv *self = (GuestPv *)this_;
    if (self->ptype != PT_UINT32) return FX_E_INVALIDARG;
    *out = self->u32_val;
    return FX_S_OK;
}

static HRESULT WINAPI gpv_get_single(void *this_, float *out) {
    GuestPv *self = (GuestPv *)this_;
    if (self->ptype != PT_SINGLE) return FX_E_INVALIDARG;
    *out = self->f32_val;
    return FX_S_OK;
}

static HRESULT WINAPI gpv_get_f32_array(void *this_, UINT32 *count, float **out) {
    GuestPv *self = (GuestPv *)this_;
    if (self->ptype != PT_SINGLE_ARRAY) return FX_E_INVALIDARG;
    float *buf = (float *)g_co_alloc((SIZE_T)self->arr_len * sizeof(float));
    if (!buf) return FX_E_OUTOFMEMORY;
    memcpy(buf, self->f32_arr, (SIZE_T)self->arr_len * sizeof(float));
    *count = self->arr_len;
    *out = buf;
    return FX_S_OK;
}

static void *g_pv_vtbl[35];

static void init_pv_vtbl(void) {
    for (int i = 0; i < 35; ++i) g_pv_vtbl[i] = (void *)gpv_notimpl;
    g_pv_vtbl[0]  = (void *)gpv_qi;
    g_pv_vtbl[1]  = (void *)gpv_addref;
    g_pv_vtbl[2]  = (void *)gpv_release;
    g_pv_vtbl[6]  = (void *)gpv_get_type;
    g_pv_vtbl[12] = (void *)gpv_get_u32;
    g_pv_vtbl[15] = (void *)gpv_get_single;
    g_pv_vtbl[33] = (void *)gpv_get_f32_array;
}

static GuestPv *alloc_pv_f32(float v) {
    GuestPv *p = (GuestPv *)calloc(1, sizeof(GuestPv));
    p->vtbl = g_pv_vtbl;
    p->refs = 1;
    p->ptype = PT_SINGLE;
    p->f32_val = v;
    return p;
}

static GuestPv *alloc_pv_u32(UINT32 v) {
    GuestPv *p = (GuestPv *)calloc(1, sizeof(GuestPv));
    p->vtbl = g_pv_vtbl;
    p->refs = 1;
    p->ptype = PT_UINT32;
    p->u32_val = v;
    return p;
}

static GuestPv *alloc_pv_f32_arr(const float *vals, UINT32 len) {
    GuestPv *p = (GuestPv *)calloc(1, sizeof(GuestPv));
    p->vtbl = g_pv_vtbl;
    p->refs = 1;
    p->ptype = PT_SINGLE_ARRAY;
    memcpy(p->f32_arr, vals, (SIZE_T)len * sizeof(float));
    p->arr_len = len;
    return p;
}

// ---------------------------------------------------------------------------
// Guest ICompositionEffectSourceParameter COM Object
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
    LPCWSTR name;
} GuestSourceParam;

static HRESULT WINAPI gsp_notimpl(void *this_) { (void)this_; return FX_E_NOTIMPL; }

static HRESULT WINAPI gsp_qi(void *this_, const GUID *iid, void **ppv) {
    GuestSourceParam *self = (GuestSourceParam *)this_;
    if (!ppv) return FX_E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &kIID_IUnknown) || guid_eq(iid, &kIID_IInspectable)
        || guid_eq(iid, &kIID_IGraphicsEffectSource)
        || guid_eq(iid, &kIID_ICompositionEffectSourceParameter)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return FX_S_OK;
    }
    return FX_E_NOINTERFACE;
}

static ULONG WINAPI gsp_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestSourceParam *)this_)->refs);
}

static ULONG WINAPI gsp_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestSourceParam *)this_)->refs);
}

static HRESULT WINAPI gsp_get_name(void *this_, HSTRING_HANDLE *out) {
    return make_hstr(((GuestSourceParam *)this_)->name, out);
}

static void *g_sp_vtbl[7] = {
    (void *)gsp_qi, (void *)gsp_addref, (void *)gsp_release,
    (void *)gsp_notimpl, (void *)gsp_notimpl, (void *)gsp_notimpl,
    (void *)gsp_get_name
};

// ---------------------------------------------------------------------------
// Guest IGraphicsEffect + IGraphicsEffectD2D1Interop Dual-Face COM Object
// ---------------------------------------------------------------------------

typedef GuestPv *(*PvFactoryFn)(void);

typedef struct {
    LPCWSTR name;
    UINT32 mapping;
    PvFactoryFn make_pv;
} GuestEffectProp;

typedef struct {
    void **vtbl_gfx;
    void **vtbl_interop;
    LONG refs;
    GUID clsid;
    LPCWSTR name;
    const GuestEffectProp *props;
    UINT32 prop_count;
    void *sources[4];
    UINT32 source_count;
} GuestEffect;

static GuestEffect *ge_from_interop(void *interop) {
    return (GuestEffect *)((BYTE *)interop - offsetof(GuestEffect, vtbl_interop));
}

static HRESULT WINAPI ge_notimpl(void *this_) { (void)this_; return FX_E_NOTIMPL; }

static HRESULT WINAPI ge_qi(void *this_, const GUID *iid, void **ppv) {
    GuestEffect *self = (GuestEffect *)this_;
    if (!ppv) return FX_E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &kIID_IUnknown) || guid_eq(iid, &kIID_IInspectable)
        || guid_eq(iid, &kIID_IGraphicsEffect) || guid_eq(iid, &kIID_IGraphicsEffectSource)) {
        InterlockedIncrement(&self->refs);
        *ppv = &self->vtbl_gfx;
        return FX_S_OK;
    }
    if (guid_eq(iid, &kIID_IGraphicsEffectD2D1Interop)) {
        InterlockedIncrement(&self->refs);
        *ppv = &self->vtbl_interop;
        return FX_S_OK;
    }
    return FX_E_NOINTERFACE;
}

static ULONG WINAPI ge_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestEffect *)this_)->refs);
}

static ULONG WINAPI ge_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestEffect *)this_)->refs);
}

static HRESULT WINAPI ge_get_name(void *this_, HSTRING_HANDLE *out) {
    return make_hstr(((GuestEffect *)this_)->name, out);
}

static HRESULT WINAPI ge_i_qi(void *this_, const GUID *iid, void **ppv) {
    return ge_qi(ge_from_interop(this_), iid, ppv);
}

static ULONG WINAPI ge_i_addref(void *this_) {
    return ge_addref(ge_from_interop(this_));
}

static ULONG WINAPI ge_i_release(void *this_) {
    return ge_release(ge_from_interop(this_));
}

static HRESULT WINAPI ge_i_get_effect_id(void *this_, GUID *out) {
    *out = ge_from_interop(this_)->clsid;
    return FX_S_OK;
}

static HRESULT WINAPI ge_i_get_named_mapping(void *this_, LPCWSTR name, UINT32 *idx, UINT32 *map) {
    GuestEffect *self = ge_from_interop(this_);
    for (UINT32 i = 0; i < self->prop_count; ++i) {
        if (wcscmp(self->props[i].name, name) == 0) {
            *idx = i;
            *map = self->props[i].mapping;
            return FX_S_OK;
        }
    }
    return FX_E_INVALIDARG;
}

static HRESULT WINAPI ge_i_get_prop_count(void *this_, UINT32 *out) {
    *out = ge_from_interop(this_)->prop_count;
    return FX_S_OK;
}

static HRESULT WINAPI ge_i_get_prop(void *this_, UINT32 idx, void **out) {
    GuestEffect *self = ge_from_interop(this_);
    if (idx >= self->prop_count) return FX_E_INVALIDARG;
    *out = self->props[idx].make_pv();
    return FX_S_OK;
}

static HRESULT WINAPI ge_i_get_src(void *this_, UINT32 idx, void **out) {
    GuestEffect *self = ge_from_interop(this_);
    if (idx >= self->source_count) return FX_E_INVALIDARG;
    void *src = self->sources[idx];
    if (src) {
        void **vt = *(void ***)src;
        ((RefAddRefFn)vt[1])(src);
    }
    *out = src;
    return FX_S_OK;
}

static HRESULT WINAPI ge_i_get_src_count(void *this_, UINT32 *out) {
    *out = ge_from_interop(this_)->source_count;
    return FX_S_OK;
}

static void *g_ge_gfx_vtbl[8] = {
    (void *)ge_qi, (void *)ge_addref, (void *)ge_release,
    (void *)ge_notimpl, (void *)ge_notimpl, (void *)ge_notimpl,
    (void *)ge_get_name, (void *)ge_notimpl
};

static void *g_ge_interop_vtbl[9] = {
    (void *)ge_i_qi, (void *)ge_i_addref, (void *)ge_i_release,
    (void *)ge_i_get_effect_id, (void *)ge_i_get_named_mapping,
    (void *)ge_i_get_prop_count, (void *)ge_i_get_prop,
    (void *)ge_i_get_src, (void *)ge_i_get_src_count
};

// ---------------------------------------------------------------------------
// Guest IIterable<HSTRING> / IIterator<HSTRING>
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
    const LPCWSTR *items;
    UINT32 count;
    UINT32 pos;
} GuestStrIter;

static HRESULT WINAPI gsi_notimpl(void *this_) { (void)this_; return FX_E_NOTIMPL; }

static HRESULT WINAPI gsi_qi(void *this_, const GUID *iid, void **ppv) {
    GuestStrIter *self = (GuestStrIter *)this_;
    if (!ppv) return FX_E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &kIID_IUnknown) || guid_eq(iid, &kIID_IInspectable)
        || guid_eq(iid, &kIID_IIterator_HSTRING)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return FX_S_OK;
    }
    return FX_E_NOINTERFACE;
}

static ULONG WINAPI gsi_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestStrIter *)this_)->refs);
}

static ULONG WINAPI gsi_release(void *this_) {
    GuestStrIter *self = (GuestStrIter *)this_;
    LONG r = InterlockedDecrement(&self->refs);
    if (r == 0) free(self);
    return (ULONG)r;
}

static HRESULT WINAPI gsi_current(void *this_, HSTRING_HANDLE *out) {
    GuestStrIter *self = (GuestStrIter *)this_;
    if (self->pos >= self->count) return FX_E_INVALIDARG;
    return make_hstr(self->items[self->pos], out);
}

static HRESULT WINAPI gsi_has_current(void *this_, BYTE *out) {
    GuestStrIter *self = (GuestStrIter *)this_;
    *out = (self->pos < self->count) ? 1 : 0;
    return FX_S_OK;
}

static HRESULT WINAPI gsi_move_next(void *this_, BYTE *out) {
    GuestStrIter *self = (GuestStrIter *)this_;
    if (self->pos < self->count) self->pos++;
    *out = (self->pos < self->count) ? 1 : 0;
    return FX_S_OK;
}

static void *g_iter_vtbl[9] = {
    (void *)gsi_qi, (void *)gsi_addref, (void *)gsi_release,
    (void *)gsi_notimpl, (void *)gsi_notimpl, (void *)gsi_notimpl,
    (void *)gsi_current, (void *)gsi_has_current, (void *)gsi_move_next
};

typedef struct {
    void **vtbl;
    LONG refs;
    const LPCWSTR *items;
    UINT32 count;
} GuestStrIterable;

static HRESULT WINAPI gsib_qi(void *this_, const GUID *iid, void **ppv) {
    GuestStrIterable *self = (GuestStrIterable *)this_;
    if (!ppv) return FX_E_POINTER;
    *ppv = NULL;
    if (guid_eq(iid, &kIID_IUnknown) || guid_eq(iid, &kIID_IInspectable)
        || guid_eq(iid, &kIID_IIterable_HSTRING)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return FX_S_OK;
    }
    return FX_E_NOINTERFACE;
}

static ULONG WINAPI gsib_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestStrIterable *)this_)->refs);
}

static ULONG WINAPI gsib_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestStrIterable *)this_)->refs);
}

static HRESULT WINAPI gsib_first(void *this_, void **out) {
    GuestStrIterable *self = (GuestStrIterable *)this_;
    GuestStrIter *it = (GuestStrIter *)calloc(1, sizeof(GuestStrIter));
    if (!it) return FX_E_OUTOFMEMORY;
    it->vtbl = g_iter_vtbl;
    it->refs = 1;
    it->items = self->items;
    it->count = self->count;
    it->pos = 0;
    *out = it;
    return FX_S_OK;
}

static void *g_iterable_vtbl[7] = {
    (void *)gsib_qi, (void *)gsib_addref, (void *)gsib_release,
    (void *)gsi_notimpl, (void *)gsi_notimpl, (void *)gsi_notimpl,
    (void *)gsib_first
};

// Property value factories matching exact Windows D2D effect property schemas.
static GuestPv *mk_blur_amount(void)     { return alloc_pv_f32(6.5f); }
static GuestPv *mk_blur_oob(void)        { return alloc_pv_f32(300.0f); }
static GuestPv *mk_sat_amount(void)      { return alloc_pv_f32(0.35f); }
static GuestPv *mk_sharpness(void)       { return alloc_pv_f32(0.5f); }
static GuestPv *mk_u32_0(void)           { return alloc_pv_u32(0u); }
static GuestPv *mk_u32_1(void)           { return alloc_pv_u32(1u); }
static GuestPv *mk_bad_comp_mode(void)   { return alloc_pv_u32(11u); } // BoundedSourceCopy rejected
static GuestPv *mk_flood_color(void) {
    static const float rgba[4] = { 0.8f, 0.4f, 0.2f, 1.0f };
    return alloc_pv_f32_arr(rgba, 4u);
}
static GuestPv *mk_mat3x2(void) {
    static const float m[6] = { 2.0f, 0.0f, 0.0f, 3.0f, 10.5f, -5.25f };
    return alloc_pv_f32_arr(m, 6u);
}

int main(void) {
    init_pv_vtbl();

    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(dcomp && combase && ole32);

    g_win_create_str = (WinCreateStringFn)(void *)GetProcAddress(combase, "WindowsCreateString");
    g_win_delete_str = (WinDeleteStringFn)(void *)GetProcAddress(combase, "WindowsDeleteString");
    g_win_get_raw    = (WinGetRawBufFn)(void *)GetProcAddress(combase, "WindowsGetStringRawBuffer");
    g_co_alloc       = (CoTaskMemAllocFn)(void *)GetProcAddress(ole32, "CoTaskMemAlloc");

    CreateEffectDescFn      create_fx = (CreateEffectDescFn)(void *)GetProcAddress(dcomp, "CreateEffectDescription");
    SerializeEffectDescFn   ser_fx    = (SerializeEffectDescFn)(void *)GetProcAddress(dcomp, "SerializeEffectDescription");
    DeserializeEffectDescFn deser_fx  = (DeserializeEffectDescFn)(void *)GetProcAddress(dcomp, "DeserializeEffectDescription");

    CHECK(g_win_create_str && g_win_delete_str && g_win_get_raw && g_co_alloc);
    CHECK(create_fx && ser_fx && deser_fx);

    // 1. Negative parameter validation & GetLastError preservation.
    SetLastError(0x65001234u);
    void *out_ptr = (void *)(uintptr_t)0xDEADBEEFULL;
    CHECK(create_fx(NULL, NULL, NULL) == FX_E_POINTER);
    CHECK(create_fx(NULL, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x1234ULL;
    CHECK(create_fx((void *)(uintptr_t)0x40ULL, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    CHECK(ser_fx(NULL, NULL) == FX_E_POINTER);
    out_ptr = (void *)(uintptr_t)0x1234ULL;
    CHECK(ser_fx((void *)(uintptr_t)0x123456ULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    CHECK(deser_fx(NULL, 0u, NULL) == FX_E_POINTER);
    out_ptr = (void *)(uintptr_t)0x1234ULL;
    CHECK(deser_fx(NULL, 64u, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);
    CHECK(GetLastError() == 0x65001234u);

    // 2. Reject GUID_NULL, unknown CLSID, cycles, and shared non-tree effect nodes.
    GuestEffect bad_null = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Null, L"NullFx", NULL, 0, { NULL }, 0
    };
    out_ptr = (void *)(uintptr_t)0x1111ULL;
    CHECK(create_fx(&bad_null, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    GuestEffect bad_unknown = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Unknown, L"UnknownFx", NULL, 0, { NULL }, 0
    };
    CHECK(create_fx(&bad_unknown, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    static const GuestEffectProp blur_props[3] = {
        { L"BlurAmount",   MAPPING_DIRECT, mk_blur_amount },
        { L"Optimization", MAPPING_DIRECT, mk_u32_0 },
        { L"BorderMode",   MAPPING_DIRECT, mk_u32_1 }
    };
    static const GuestEffectProp blur_oob_props[3] = {
        { L"BlurAmount",   MAPPING_DIRECT, mk_blur_oob },
        { L"Optimization", MAPPING_DIRECT, mk_u32_0 },
        { L"BorderMode",   MAPPING_DIRECT, mk_u32_0 }
    };
    static const GuestEffectProp sat_props[1] = {
        { L"Saturation", MAPPING_DIRECT, mk_sat_amount }
    };
    static const GuestEffectProp flood_props[1] = {
        { L"Color", MAPPING_COLOR_TO_VECTOR4, mk_flood_color }
    };
    static const GuestEffectProp comp_props[1] = {
        { L"Mode", MAPPING_DIRECT, mk_u32_0 }
    };
    static const GuestEffectProp bad_comp_props[1] = {
        { L"Mode", MAPPING_DIRECT, mk_bad_comp_mode }
    };
    static const GuestEffectProp xform_props[4] = {
        { L"InterpolationMode", MAPPING_DIRECT, mk_u32_1 },
        { L"BorderMode",        MAPPING_DIRECT, mk_u32_0 },
        { L"TransformMatrix",   MAPPING_DIRECT, mk_mat3x2 },
        { L"Sharpness",         MAPPING_DIRECT, mk_sharpness }
    };
    static const GuestEffectProp border_props[2] = {
        { L"ExtendX", MAPPING_DIRECT, mk_u32_1 },
        { L"ExtendY", MAPPING_DIRECT, mk_u32_1 }
    };

    GuestSourceParam src_a = { g_sp_vtbl, 1, L"SourceA" };
    GuestSourceParam src_b = { g_sp_vtbl, 1, L"SourceB" };
    GuestSourceParam bad_src_name = { g_sp_vtbl, 1, L"1Bad" };

    // Cycle: cyc_a -> cyc_b -> cyc_a.
    GuestEffect cyc_a = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Saturation, L"A", sat_props, 1, { NULL }, 1
    };
    GuestEffect cyc_b = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Saturation, L"B", sat_props, 1, { &cyc_a }, 1
    };
    cyc_a.sources[0] = &cyc_b;
    out_ptr = (void *)(uintptr_t)0x2222ULL;
    CHECK(create_fx(&cyc_a, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);
    CHECK(cyc_a.refs == 1 && cyc_b.refs == 1);

    // Non-tree shared effect node (DAG, not tree): rejected by Windows Traverser.
    GuestEffect shared_sat = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Saturation, L"SharedSat", sat_props, 1, { &src_a }, 1
    };
    GuestEffect dag_comp = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Composite, L"Dag", comp_props, 1,
        { &shared_sat, &shared_sat }, 2
    };
    CHECK(create_fx(&dag_comp, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);
    CHECK(shared_sat.refs == 1 && dag_comp.refs == 1 && src_a.refs == 1);

    // Out-of-bounds BlurAmount (300.0 > 250.0), invalid Composite mode (11), invalid identifier.
    GuestEffect bad_blur = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_GaussianBlur, L"BadBlur",
        blur_oob_props, 3, { &src_a }, 1
    };
    CHECK(create_fx(&bad_blur, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    GuestEffect bad_comp = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Composite, L"BadComp",
        bad_comp_props, 1, { &src_a }, 1
    };
    CHECK(create_fx(&bad_comp, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    GuestEffect bad_in_fx = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Saturation, L"SatBadIn",
        sat_props, 1, { &bad_src_name }, 1
    };
    CHECK(create_fx(&bad_in_fx, NULL, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    // 3. Build real multi-node tree effect graph:
    //    RootComp(Blur(SourceA), Sat(SourceB), Tint(), SourceA)
    GuestEffect fx_blur = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_GaussianBlur, L"Blur",
        blur_props, 3, { &src_a }, 1
    };
    GuestEffect fx_sat = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Saturation, L"Sat",
        sat_props, 1, { &src_b }, 1
    };
    GuestEffect fx_tint = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Flood, L"Tint",
        flood_props, 1, { NULL }, 0
    };
    GuestEffect fx_root = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Composite, L"RootComp",
        comp_props, 1, { &fx_blur, &fx_sat, &fx_tint, &src_a }, 4
    };

    // Reject unqualified, unknown, duplicate (case-insensitive), and non-float animatable props.
    static const LPCWSTR unqual_prop_list[1] = { L"BlurAmount" };
    GuestStrIterable unqual_iter = { g_iterable_vtbl, 1, unqual_prop_list, 1 };
    CHECK(create_fx(&fx_root, &unqual_iter, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    static const LPCWSTR bad_prop_list[1] = { L"Blur.DoesNotExist" };
    GuestStrIterable bad_iter = { g_iterable_vtbl, 1, bad_prop_list, 1 };
    CHECK(create_fx(&fx_root, &bad_iter, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    static const LPCWSTR dup_prop_list[2] = { L"Blur.BlurAmount", L"blur.bluramount" };
    GuestStrIterable dup_iter = { g_iterable_vtbl, 1, dup_prop_list, 2 };
    CHECK(create_fx(&fx_root, &dup_iter, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    static const LPCWSTR nonfloat_prop_list[1] = { L"RootComp.Mode" };
    GuestStrIterable nonfloat_iter = { g_iterable_vtbl, 1, nonfloat_prop_list, 1 };
    CHECK(create_fx(&fx_root, &nonfloat_iter, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    static const LPCWSTR anim_names[3] = {
        L"Blur.BlurAmount", L"Sat.Saturation", L"Tint.Color"
    };
    GuestStrIterable anim_iter = { g_iterable_vtbl, 1, anim_names, 3 };

    // CreateEffectDescription into an odd-aligned (+1 byte) output slot with guard bytes.
    BYTE desc_out_buf[10];
    memset(desc_out_buf, 0xA5, sizeof(desc_out_buf));
    CHECK(create_fx(&fx_root, &anim_iter, (void **)(desc_out_buf + 1)) == FX_S_OK);
    CHECK(desc_out_buf[0] == 0xA5 && desc_out_buf[9] == 0xA5);

    void *desc = NULL;
    memcpy(&desc, desc_out_buf + 1, sizeof(desc));
    CHECK(desc != NULL);
    // Guest COM fixture refcounts must return cleanly to 1.
    CHECK(src_a.refs == 1 && src_b.refs == 1 && fx_blur.refs == 1 && fx_sat.refs == 1
          && fx_tint.refs == 1 && fx_root.refs == 1 && anim_iter.refs == 1);

    // 4. Exercise all 19 verified IEffectDescription vtable slots directly from Win64 guest.
    void **dvt = *(void ***)desc;
    RefAddRefFn        fx_addref     = (RefAddRefFn)dvt[0];
    RefReleaseFn       fx_release    = (RefReleaseFn)dvt[1];
    FxGetU32Fn         fx_pcount     = (FxGetU32Fn)dvt[2];
    FxGetPropDescFn    fx_getprop    = (FxGetPropDescFn)dvt[3];
    FxGetU32Fn         fx_icount     = (FxGetU32Fn)dvt[4];
    FxGetInputNameFn   fx_iname      = (FxGetInputNameFn)dvt[5];
    FxGetU32Fn         fx_sgcount    = (FxGetU32Fn)dvt[6];
    FxGetU32ByIdxFn    fx_sgincount  = (FxGetU32ByIdxFn)dvt[7];
    FxFindByNameFn     fx_findprop   = (FxFindByNameFn)dvt[8];
    FxFindByNameFn     fx_findin     = (FxFindByNameFn)dvt[9];
    FxGetBoolByIdxFn   fx_xformed    = (FxGetBoolByIdxFn)dvt[10];
    FxGetBoolByIdxFn   fx_hasborder  = (FxGetBoolByIdxFn)dvt[11];
    FxIsExternalSgFn   fx_isextsg    = (FxIsExternalSgFn)dvt[12];
    FxCreateInstanceFn fx_createinst = (FxCreateInstanceFn)dvt[13];
    FxGetU32Fn         fx_nodecount  = (FxGetU32Fn)dvt[14];
    FxGetTelemetryFn   fx_gettel     = (FxGetTelemetryFn)dvt[15];
    FxIsEquivFn        fx_isequiv    = (FxIsEquivFn)dvt[16];
    FxGetU32Fn         fx_gethash    = (FxGetU32Fn)dvt[17];
    FxGetBoolFn        fx_hasblur    = (FxGetBoolFn)dvt[18];

    CHECK(fx_addref(desc) == 2u);
    CHECK(fx_release(desc) == 1u);

    // Subgraph partitioning: sg0=Composite(SourceA), sg1=GaussianBlur(sg0), sg2=RootComp(...)
    CHECK(fx_sgcount(desc) == 3u);
    CHECK(fx_sgincount(desc, 0u) == 1u);
    CHECK(fx_sgincount(desc, 1u) == 1u);
    CHECK(fx_sgincount(desc, 2u) == 3u);
    CHECK(fx_nodecount(desc) == 5u);
    CHECK(fx_hasblur(desc) == 1);
    CHECK(fx_icount(desc) == 2u);
    CHECK(fx_pcount(desc) == 3u);
    CHECK(fx_xformed(desc, 0u) == 0 && fx_hasborder(desc, 0u) == 0);

    GUID ext_clsid = kCLSID_Null;
    CHECK(fx_isextsg(desc, 0u, &ext_clsid) == 0);
    CHECK(fx_isextsg(desc, 1u, &ext_clsid) == 1 && guid_eq(&ext_clsid, &kCLSID_GaussianBlur));
    CHECK(fx_isextsg(desc, 1u, NULL) == 1);
    CHECK(fx_isextsg(desc, 2u, &ext_clsid) == 0);

    // Case-insensitive FindInput & FindAnimatableProperty (miss clears *out_index = 0).
    HSTRING_HANDLE h_src_a = 0, h_src_b = 0, h_missing = 0, h_got_in = 0;
    CHECK(make_hstr(L"sourcea", &h_src_a) == FX_S_OK);
    CHECK(make_hstr(L"SOURCEB", &h_src_b) == FX_S_OK);
    CHECK(make_hstr(L"NoSuchSource", &h_missing) == FX_S_OK);

    UINT32 idx_out = 99u;
    CHECK(fx_findin(desc, h_src_a, &idx_out) == 1 && idx_out == 0u);
    CHECK(fx_findin(desc, h_src_b, &idx_out) == 1 && idx_out == 1u);
    idx_out = 77u;
    CHECK(fx_findin(desc, h_missing, &idx_out) == 0 && idx_out == 0u);

    fx_iname(desc, 0u, &h_got_in);
    CHECK(h_got_in != 0 && hstr_eq_w(h_got_in, L"SourceA"));
    CHECK(g_win_delete_str(h_got_in) == FX_S_OK);
    fx_iname(desc, 1u, &h_got_in);
    CHECK(h_got_in != 0 && hstr_eq_w(h_got_in, L"SourceB"));
    CHECK(g_win_delete_str(h_got_in) == FX_S_OK);

    HSTRING_HANDLE h_anim_hit = 0, h_anim_miss = 0;
    CHECK(make_hstr(L"sat.saturation", &h_anim_hit) == FX_S_OK);
    CHECK(make_hstr(L"Sat.Missing", &h_anim_miss) == FX_S_OK);
    idx_out = 99u;
    CHECK(fx_findprop(desc, h_anim_hit, &idx_out) == 1 && idx_out == 1u);
    idx_out = 88u;
    CHECK(fx_findprop(desc, h_anim_miss, &idx_out) == 0 && idx_out == 0u);
    CHECK(g_win_delete_str(h_anim_hit) == FX_S_OK);
    CHECK(g_win_delete_str(h_anim_miss) == FX_S_OK);
    CHECK(g_win_delete_str(h_src_a) == FX_S_OK);
    CHECK(g_win_delete_str(h_src_b) == FX_S_OK);
    CHECK(g_win_delete_str(h_missing) == FX_S_OK);

    // Exact void GetAnimatablePropertyDesc with odd alignment, exact byte width, and NULL params.
    HSTRING_HANDLE h_pname = 0;
    UINT32 ptype = 0u;
    BYTE val_buf[32];
    memset(val_buf, 0xCC, sizeof(val_buf));
    fx_getprop(desc, 0u, &h_pname, &ptype, val_buf + 1);
    CHECK(h_pname != 0 && hstr_eq_w(h_pname, L"Blur.BlurAmount") && ptype == EXPR_TYPE_SCALAR);
    CHECK(val_buf[0] == 0xCC && val_buf[5] == 0xCC);
    float blur_f = 0.0f;
    memcpy(&blur_f, val_buf + 1, sizeof(blur_f));
    CHECK(blur_f > 6.49f && blur_f < 6.51f);
    CHECK(g_win_delete_str(h_pname) == FX_S_OK);

    memset(val_buf, 0xDD, sizeof(val_buf));
    ptype = 0u;
    fx_getprop(desc, 2u, NULL, &ptype, val_buf + 1);
    CHECK(ptype == EXPR_TYPE_COLOR && val_buf[0] == 0xDD && val_buf[17] == 0xDD);
    float rgba[4] = { 0 };
    memcpy(rgba, val_buf + 1, sizeof(rgba));
    CHECK(rgba[0] > 0.79f && rgba[0] < 0.81f);
    CHECK(rgba[1] > 0.39f && rgba[1] < 0.41f);
    CHECK(rgba[2] > 0.19f && rgba[2] < 0.21f);
    CHECK(rgba[3] > 0.99f && rgba[3] < 1.01f);

    // Slot 13 CreateEffectInstance returns honest E_NOTIMPL and nulls out_instance.
    void *inst = (void *)(uintptr_t)0x5555ULL;
    CHECK(fx_createinst(desc, &inst) == FX_E_NOTIMPL && inst == NULL);

    // Slot 15 GetGraphStringForTelemetry -> IWrappedString (3 slots).
    void *wstr = NULL;
    CHECK(fx_gettel(desc, &wstr) == FX_S_OK && wstr != NULL);
    void **wvt = *(void ***)wstr;
    CHECK(((RefAddRefFn)wvt[0])(wstr) == 2u);
    CHECK(((RefReleaseFn)wvt[1])(wstr) == 1u);
    const char *gstr = ((WrappedStrGetFn)wvt[2])(wstr);
    CHECK(gstr != NULL && strcmp(gstr, "Composite(GaussianBlur(Composite(0));Saturation(1);Flood();0)") == 0);
    CHECK(((RefReleaseFn)wvt[1])(wstr) == 0u);

    UINT32 hash1 = fx_gethash(desc);
    CHECK(hash1 != 0u);

    // 5. Serialize -> verify exact wuceffects wire header -> odd-aligned Deserialize -> Re-serialize.
    BYTE ser_out_buf[10];
    memset(ser_out_buf, 0x5A, sizeof(ser_out_buf));
    CHECK(ser_fx(desc, (void **)(ser_out_buf + 1)) == FX_S_OK);
    CHECK(ser_out_buf[0] == 0x5A && ser_out_buf[9] == 0x5A);
    void *ser1 = NULL;
    memcpy(&ser1, ser_out_buf + 1, sizeof(ser1));
    CHECK(ser1 != NULL);

    void **svt = *(void ***)ser1;
    CHECK(((RefAddRefFn)svt[0])(ser1) == 2u);
    CHECK(((RefReleaseFn)svt[1])(ser1) == 1u);
    UINT32 sz1 = ((SerGetSizeFn)svt[2])(ser1);
    const BYTE *buf1 = ((SerGetBufFn)svt[3])(ser1);
    CHECK(sz1 > 32u && buf1 != NULL);
    // Real wire header: u32 named_input_count == 2, u32 utf16_len("SourceA") == 7,
    // followed by 14 bytes UTF-16LE, i32 transform_node_index == -1, u8 has_border == 0.
    CHECK(read_le32(buf1 + 0) == 2u);
    CHECK(read_le32(buf1 + 4) == 7u);
    CHECK(read_le32(buf1 + 22) == 0xFFFFFFFFu);
    CHECK(buf1[26] == 0u);

    BYTE *odd_blob = (BYTE *)malloc((SIZE_T)sz1 + 4u);
    CHECK(odd_blob != NULL);
    odd_blob[0] = 0xE1;
    memcpy(odd_blob + 1, buf1, sz1);
    odd_blob[1 + sz1] = 0xE2;

    BYTE desc2_out_buf[10];
    memset(desc2_out_buf, 0x3C, sizeof(desc2_out_buf));
    CHECK(deser_fx(odd_blob + 1, sz1, (void **)(desc2_out_buf + 1)) == FX_S_OK);
    CHECK(desc2_out_buf[0] == 0x3C && desc2_out_buf[9] == 0x3C);
    void *desc2 = NULL;
    memcpy(&desc2, desc2_out_buf + 1, sizeof(desc2));
    CHECK(desc2 != NULL);

    void **dvt2 = *(void ***)desc2;
    CHECK(fx_isequiv(desc, desc2) == 1);
    CHECK(((FxGetU32Fn)dvt2[17])(desc2) == hash1);
    CHECK(((FxGetU32Fn)dvt2[4])(desc2) == 2u);
    CHECK(((FxGetU32Fn)dvt2[2])(desc2) == 3u);
    CHECK(((FxGetU32Fn)dvt2[6])(desc2) == 3u);
    CHECK(((FxGetU32Fn)dvt2[14])(desc2) == 5u);

    void *ser2 = NULL;
    CHECK(ser_fx(desc2, &ser2) == FX_S_OK && ser2 != NULL);
    void **svt2 = *(void ***)ser2;
    UINT32 sz2 = ((SerGetSizeFn)svt2[2])(ser2);
    const BYTE *buf2 = ((SerGetBufFn)svt2[3])(ser2);
    CHECK(sz2 == sz1 && buf2 != NULL && memcmp(buf1, buf2, sz1) == 0);

    // 6. Reject truncated, trailing-garbage, and corrupted wire blobs.
    CHECK(deser_fx(odd_blob + 1, sz1 - 1u, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);

    BYTE *trailing = (BYTE *)malloc((SIZE_T)sz1 + 1u);
    CHECK(trailing != NULL);
    memcpy(trailing, buf1, sz1);
    trailing[sz1] = 0x00;
    CHECK(deser_fx(trailing, sz1 + 1u, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);
    free(trailing);

    // Non-boolean has_border byte (2) rejected.
    odd_blob[1 + 26] = 2u;
    CHECK(deser_fx(odd_blob + 1, sz1, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);
    odd_blob[1 + 26] = 0u;

    // Over-limit named_input_count (5 > 4) rejected.
    write_le32(odd_blob + 1, 5u);
    CHECK(deser_fx(odd_blob + 1, sz1, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);
    free(odd_blob);

    // 7. AffineTransform2D (IsInputTransformed + Matrix3x2), Border (DoesInputHaveBorder),
    //    and standalone GaussianBlur root (wrapped with synthetic Composite root).
    GuestEffect fx_xform = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_AffineTransform2D, L"Xf",
        xform_props, 4, { &src_a }, 1
    };
    static const LPCWSTR xf_anim_names[1] = { L"Xf.TransformMatrix" };
    GuestStrIterable xf_anim = { g_iterable_vtbl, 1, xf_anim_names, 1 };
    void *xdesc = NULL;
    CHECK(create_fx(&fx_xform, &xf_anim, &xdesc) == FX_S_OK && xdesc != NULL);
    void **xvt = *(void ***)xdesc;
    CHECK(((FxGetBoolByIdxFn)xvt[10])(xdesc, 0u) == 1);
    CHECK(((FxGetBoolByIdxFn)xvt[11])(xdesc, 0u) == 0);
    CHECK(((FxGetBoolFn)xvt[18])(xdesc) == 0);
    CHECK(fx_isequiv(desc, xdesc) == 0);
    memset(val_buf, 0xEE, sizeof(val_buf));
    ptype = 0u;
    ((FxGetPropDescFn)xvt[3])(xdesc, 0u, NULL, &ptype, val_buf + 1);
    CHECK(ptype == EXPR_TYPE_MATRIX3X2 && val_buf[0] == 0xEE && val_buf[25] == 0xEE);
    float mat[6] = { 0 };
    memcpy(mat, val_buf + 1, sizeof(mat));
    CHECK(mat[0] == 2.0f && mat[3] == 3.0f && mat[4] == 10.5f && mat[5] == -5.25f);
    CHECK(((RefReleaseFn)xvt[1])(xdesc) == 0u);

    GuestEffect fx_border = {
        g_ge_gfx_vtbl, g_ge_interop_vtbl, 1, kCLSID_Border, L"Bdr",
        border_props, 2, { &src_a }, 1
    };
    void *bdesc = NULL;
    CHECK(create_fx(&fx_border, NULL, &bdesc) == FX_S_OK && bdesc != NULL);
    void **bvt = *(void ***)bdesc;
    CHECK(((FxGetBoolByIdxFn)bvt[10])(bdesc, 0u) == 0);
    CHECK(((FxGetBoolByIdxFn)bvt[11])(bdesc, 0u) == 1);
    CHECK(((RefReleaseFn)bvt[1])(bdesc) == 0u);

    void *blur_root_desc = NULL;
    CHECK(create_fx(&fx_blur, NULL, &blur_root_desc) == FX_S_OK && blur_root_desc != NULL);
    void **brvt = *(void ***)blur_root_desc;
    CHECK(((FxGetU32Fn)brvt[6])(blur_root_desc) == 3u);
    CHECK(((FxGetU32Fn)brvt[14])(blur_root_desc) == 3u);
    CHECK(((FxGetBoolFn)brvt[18])(blur_root_desc) == 1);
    void *br_wstr = NULL;
    CHECK(((FxGetTelemetryFn)brvt[15])(blur_root_desc, &br_wstr) == FX_S_OK && br_wstr != NULL);
    void **br_wvt = *(void ***)br_wstr;
    CHECK(strcmp(((WrappedStrGetFn)br_wvt[2])(br_wstr), "Composite(GaussianBlur(Composite(0)))") == 0);
    CHECK(((RefReleaseFn)br_wvt[1])(br_wstr) == 0u);
    CHECK(((RefReleaseFn)brvt[1])(blur_root_desc) == 0u);

    // 8. Private Rust ownership tamper resistance: clobbering guest-visible stub bytes
    //    must not corrupt private Rust refcounts or safe release.
    *(uintptr_t *)desc2 = (uintptr_t)0xDEADBEEFCAFEBABEULL;
    CHECK(((RefAddRefFn)dvt2[0])(desc2) == 2u);
    CHECK(((RefReleaseFn)dvt2[1])(desc2) == 1u);
    CHECK(((RefReleaseFn)dvt2[1])(desc2) == 0u);

    // 9. Release remaining objects and verify stale pointer rejection.
    CHECK(((RefReleaseFn)svt2[1])(ser2) == 0u);
    CHECK(((RefReleaseFn)svt[1])(ser1) == 0u);
    CHECK(fx_release(desc) == 0u);

    out_ptr = (void *)(uintptr_t)0x9999ULL;
    CHECK(ser_fx(desc, &out_ptr) == FX_E_INVALIDARG && out_ptr == NULL);
    CHECK(GetLastError() == 0x65001234u);

    puts("PASS zero_fx65");
    return 0;
}
