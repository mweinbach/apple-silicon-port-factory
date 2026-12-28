// Verified Win64 dynamic guest test for D3DX10CreateReduction and
// ID3DX10Reduction across d3dx10_37.dll, d3dx10_38.dll, and d3dx10_39.dll
// (absent from d3dx10_36.dll, d3dx10_40.dll, and d3dx10_43.dll).
#undef _WIN32_WINNT
#include "check.h"
#include <math.h>
#include <stddef.h>
#include <stdint.h>

#define D3DERR_INVALIDCALL ((HRESULT)0x8876086CL)
#define HR_OK              ((HRESULT)0x00000000L)
#define HR_NOINTERFACE     ((HRESULT)0x80004002L)
#define HR_POINTER         ((HRESULT)0x80004003L)
#define HR_FAIL            ((HRESULT)0x80004005L)
#define HR_OUTOFMEMORY     ((HRESULT)0x8007000EL)
#define HR_INVALIDARG      ((HRESULT)0x80070057L)

#define PAGE_STRIDE        0x4000u

#define OP_SUM             0u
#define OP_MIN             1u
#define OP_MAX             2u

#define DXGI_FMT_R32G32B32A32_FLOAT 2u
#define DXGI_FMT_R16G16B16A16_FLOAT 10u
#define DXGI_FMT_R8G8B8A8_TYPELESS  27u
#define DXGI_FMT_R8G8B8A8_UNORM     28u
#define DXGI_FMT_R32_FLOAT          41u
#define DXGI_FMT_R8_UNORM           61u

#define USAGE_DEFAULT      0u
#define USAGE_STAGING      3u
#define BIND_SRV           0x8u
#define BIND_RTV           0x20u
#define CPU_WRITE          0x10000u
#define CPU_READ           0x20000u
#define MAP_READ           1u
#define DIM_TEX2D          3u
#define SRV_DIM_TEX2D      4u
#define SRV_DIM_TEX2DARRAY 5u
#define SRV_DIM_TEXCUBE    9u
#define SRV_DIM_TEXCUBEARR 10u
#define RTV_DIM_TEX2D      4u
#define RTV_DIM_TEX2DARRAY 5u
#define MISC_TEXTURECUBE   0x4u

#define METHOD(obj, slot, fn_t) ((fn_t)(*(void ***)(obj))[slot])

typedef struct {
    uint32_t Operation;
    uint32_t Format;
    uint32_t Width;
    uint32_t Height;
} D3DX10_REDUCTION_DESC;

_Static_assert(sizeof(D3DX10_REDUCTION_DESC) == 16, "D3DX10_REDUCTION_DESC size");
_Static_assert(offsetof(D3DX10_REDUCTION_DESC, Operation) == 0, "Operation offset");
_Static_assert(offsetof(D3DX10_REDUCTION_DESC, Format) == 4, "Format offset");
_Static_assert(offsetof(D3DX10_REDUCTION_DESC, Width) == 8, "Width offset");
_Static_assert(offsetof(D3DX10_REDUCTION_DESC, Height) == 12, "Height offset");

typedef struct {
    uint32_t Count;
    uint32_t Quality;
} LOCAL_SAMPLE_DESC;

typedef struct {
    uint32_t Width;
    uint32_t Height;
    uint32_t MipLevels;
    uint32_t ArraySize;
    uint32_t Format;
    LOCAL_SAMPLE_DESC SampleDesc;
    uint32_t Usage;
    uint32_t BindFlags;
    uint32_t CPUAccessFlags;
    uint32_t MiscFlags;
} LOCAL_TEX2D_DESC;

typedef struct {
    const void *pSysMem;
    uint32_t SysMemPitch;
    uint32_t SysMemSlicePitch;
} LOCAL_SUBRESOURCE_DATA;

typedef struct {
    void *pData;
    uint32_t RowPitch;
} LOCAL_MAPPED_TEX2D;

typedef struct {
    uint32_t left, top, front, right, bottom, back;
} LOCAL_BOX;

typedef struct {
    uint32_t Format;
    uint32_t ViewDimension;
    uint32_t UnionWords[4];
} LOCAL_SRV_DESC;

typedef struct {
    uint32_t Format;
    uint32_t ViewDimension;
    uint32_t UnionWords[3];
} LOCAL_RTV_DESC;

_Static_assert(sizeof(LOCAL_TEX2D_DESC) == 44, "LOCAL_TEX2D_DESC size");
_Static_assert(sizeof(LOCAL_SUBRESOURCE_DATA) == 16, "LOCAL_SUBRESOURCE_DATA size");
_Static_assert(sizeof(LOCAL_MAPPED_TEX2D) == 16, "LOCAL_MAPPED_TEX2D size");
_Static_assert(sizeof(LOCAL_BOX) == 24, "LOCAL_BOX size");
_Static_assert(sizeof(LOCAL_SRV_DESC) == 24, "LOCAL_SRV_DESC size");
_Static_assert(sizeof(LOCAL_RTV_DESC) == 20, "LOCAL_RTV_DESC size");

typedef HRESULT (WINAPI *pfn_create_reduction)(void *, const D3DX10_REDUCTION_DESC *, void **);
typedef HRESULT (WINAPI *pfn_d3d10_create_device)(void *, uint32_t, void *, uint32_t, uint32_t, void **);
typedef HRESULT (WINAPI *pfn_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_ref)(void *);
typedef void    (WINAPI *pfn_get_desc)(void *, D3DX10_REDUCTION_DESC *);
typedef HRESULT (WINAPI *pfn_apply)(void *, void *, void *);

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID kIID_ID3DX10Reduction = {
    0x98b9922bu, 0x627du, 0x4014u, {0xa3, 0x1a, 0x72, 0x30, 0x44, 0x64, 0xd1, 0x2f}
};
static const GUID kIID_Bogus = {
    0x11111111u, 0x2222u, 0x3333u, {0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55}
};

// ---------------------------------------------------------------------------
// Guest-local mock ID3D10Device / ID3D10Texture2D / SRV / RTV
// ---------------------------------------------------------------------------

typedef struct MockDevice MockDevice;
typedef struct MockTex2d MockTex2d;
typedef struct MockView MockView;

struct MockTex2d {
    void **vtbl;
    uint32_t refs;
    MockDevice *dev;
    uint32_t dim;
    LOCAL_TEX2D_DESC desc;
    uint32_t sub_count;
    uint32_t sub_pitch[4];
    uint32_t sub_off[4];
    uint32_t sub_len[4];
    uint8_t *sub_buf[4];
    uint32_t mapped;
    HRESULT fail_map;
    void *map_override_ptr;
    int is_temp_staging;
    uint8_t inline_storage[512];
};

struct MockView {
    void **vtbl;
    uint32_t refs;
    int fail_addref;
    uint32_t release_calls;
    uint32_t get_desc_calls;
    MockTex2d *res;
    LOCAL_SRV_DESC srv_desc;
    LOCAL_RTV_DESC rtv_desc;
};

struct MockDevice {
    void **vtbl;
    uint32_t refs;
    int fail_addref;
    uint32_t release_calls;
    HRESULT fail_create_tex;
    uint32_t create_tex_calls;
    uint32_t copy_calls;
    uint32_t last_copy_dst_x;
    uint32_t last_copy_dst_y;
    uint32_t last_copy_dst_z;
    uint32_t last_copy_src_sub;
    const LOCAL_BOX *last_copy_src_box;
    uint32_t staging_live;
    uint32_t update_calls;
    uint32_t last_update_sub;
    LOCAL_BOX last_update_box;
    void *reenter_red;
    void *reenter_srv;
    void *reenter_rtv;
    HRESULT reenter_hr;
    void *reenter_release_red;
    ULONG reenter_release_ret;
    ULONG reenter_addref_ret;
    HRESULT reenter_qi_hr;
    HRESULT reenter_apply_hr;
    int reenter_getdesc_wrote;
    uint32_t reenter_dev_refs_after_release;
    pfn_create_reduction recreate_fn;
    int recreate_on_release;
    HRESULT recreate_hr;
    void *recreated_red;
    void **corrupt_dev_copy_vtbl;
    void **corrupt_rtv_desc_vtbl;
    MockView *observe_srv;
    MockView *observe_rtv;
    uint32_t observed_srv_refs_in_copy;
    uint32_t observed_rtv_refs_in_copy;
    int drop_rtv_caller_ref_in_copy;
    MockTex2d staging_pool[4];
};

static uint32_t fmt_bpp(uint32_t fmt) {
    switch (fmt) {
    case DXGI_FMT_R32G32B32A32_FLOAT: return 16u;
    case DXGI_FMT_R16G16B16A16_FLOAT: return 8u;
    case DXGI_FMT_R8G8B8A8_TYPELESS:  return 4u;
    case DXGI_FMT_R8G8B8A8_UNORM:     return 4u;
    case DXGI_FMT_R32_FLOAT:          return 4u;
    case DXGI_FMT_R8_UNORM:           return 1u;
    default:                          return 4u;
    }
}

static void *g_dev_vtbl[74];
static void *g_tex_vtbl[13];
static void *g_srv_vtbl[9];
static void *g_rtv_vtbl[9];

static ULONG WINAPI m_view_release(MockView *v);

static ULONG WINAPI m_dev_addref(MockDevice *d) {
    if (d->fail_addref) return 0u;
    return ++d->refs;
}
static ULONG WINAPI m_dev_release(MockDevice *d) {
    d->release_calls++;
    uint32_t n = d->refs ? --d->refs : 0u;
    if (d->recreate_on_release && d->recreate_fn) {
        d->recreate_on_release = 0;
        D3DX10_REDUCTION_DESC rd = { OP_SUM, DXGI_FMT_R32G32B32A32_FLOAT, 1u, 1u };
        void *out = NULL;
        d->recreate_hr = d->recreate_fn(d, &rd, &out);
        d->recreated_red = out;
    }
    return n;
}

static void WINAPI m_dev_copy_subresource_region(
    MockDevice *d,
    MockTex2d *dst, uint32_t dst_sub,
    uint32_t dst_x, uint32_t dst_y, uint32_t dst_z,
    MockTex2d *src, uint32_t src_sub,
    const LOCAL_BOX *src_box
) {
    d->copy_calls++;
    d->last_copy_dst_x = dst_x;
    d->last_copy_dst_y = dst_y;
    d->last_copy_dst_z = dst_z;
    d->last_copy_src_sub = src_sub;
    d->last_copy_src_box = src_box;
    if (d->observe_srv) {
        d->observed_srv_refs_in_copy = d->observe_srv->refs;
    }
    if (d->observe_rtv) {
        d->observed_rtv_refs_in_copy = d->observe_rtv->refs;
        if (d->drop_rtv_caller_ref_in_copy) {
            d->drop_rtv_caller_ref_in_copy = 0;
            m_view_release(d->observe_rtv);
        }
    }
    if (d->corrupt_rtv_desc_vtbl) {
        void **vt = d->corrupt_rtv_desc_vtbl;
        d->corrupt_rtv_desc_vtbl = NULL;
        vt[8] = NULL;
    }
    if (d->reenter_red) {
        void *red = d->reenter_red;
        d->reenter_red = NULL;
        d->reenter_hr = METHOD(red, 4, pfn_apply)(red, d->reenter_srv, d->reenter_rtv);
    }
    if (d->reenter_release_red) {
        void *red = d->reenter_release_red;
        d->reenter_release_red = NULL;
        void **saved_vtbl = *(void ***)red;
        d->reenter_release_ret = ((pfn_ref)saved_vtbl[2])(red);
        d->reenter_dev_refs_after_release = d->refs;
        d->reenter_addref_ret = ((pfn_ref)saved_vtbl[1])(red);
        void *qi_out = (void *)(uintptr_t)0x1234u;
        d->reenter_qi_hr = ((pfn_qi)saved_vtbl[0])(red, &kIID_IUnknown, &qi_out);
        D3DX10_REDUCTION_DESC sentinel_desc = { 0xDEADu, 0xBEEFu, 77u, 88u };
        D3DX10_REDUCTION_DESC got_desc = sentinel_desc;
        ((pfn_get_desc)saved_vtbl[3])(red, &got_desc);
        d->reenter_getdesc_wrote = (memcmp(&got_desc, &sentinel_desc, sizeof(got_desc)) != 0);
        d->reenter_apply_hr = ((pfn_apply)saved_vtbl[4])(red, d->reenter_srv, d->reenter_rtv);
    }
    if (src_sub < src->sub_count && dst_sub < dst->sub_count) {
        uint32_t n = src->sub_len[src_sub];
        if (n > dst->sub_len[dst_sub]) n = dst->sub_len[dst_sub];
        memcpy(dst->sub_buf[dst_sub] + dst->sub_off[dst_sub],
               src->sub_buf[src_sub] + src->sub_off[src_sub], n);
        dst->sub_pitch[dst_sub] = src->sub_pitch[src_sub];
    }
}

static void WINAPI m_dev_update_subresource(
    MockDevice *d,
    MockTex2d *dst, uint32_t dst_sub,
    const LOCAL_BOX *dst_box,
    const void *src_data, uint32_t src_row_pitch, uint32_t src_depth_pitch
) {
    (void)src_depth_pitch;
    d->update_calls++;
    d->last_update_sub = dst_sub;
    if (dst_box) {
        d->last_update_box = *dst_box;
    } else {
        memset(&d->last_update_box, 0, sizeof(d->last_update_box));
    }
    if (dst_sub < dst->sub_count && dst_box) {
        uint32_t bpp = fmt_bpp(dst->desc.Format);
        uint32_t row_bytes = (dst_box->right - dst_box->left) * bpp;
        for (uint32_t y = dst_box->top; y < dst_box->bottom; ++y) {
            uint32_t dst_pos = dst->sub_off[dst_sub] + y * dst->sub_pitch[dst_sub] + dst_box->left * bpp;
            uint32_t src_pos = (y - dst_box->top) * src_row_pitch;
            memcpy(dst->sub_buf[dst_sub] + dst_pos, (const uint8_t *)src_data + src_pos, row_bytes);
        }
    }
}

static HRESULT WINAPI m_dev_create_tex2d(
    MockDevice *d,
    const LOCAL_TEX2D_DESC *desc,
    const LOCAL_SUBRESOURCE_DATA *init,
    void **out_tex
) {
    (void)init;
    d->create_tex_calls++;
    if (d->corrupt_dev_copy_vtbl) {
        void **vt = d->corrupt_dev_copy_vtbl;
        d->corrupt_dev_copy_vtbl = NULL;
        vt[32] = NULL;
    }
    if (d->fail_create_tex < 0) {
        if (out_tex) *out_tex = NULL;
        return d->fail_create_tex;
    }
    for (int i = 0; i < 4; ++i) {
        MockTex2d *slot = &d->staging_pool[i];
        if (slot->refs == 0) {
            memset(slot, 0, sizeof(*slot));
            slot->vtbl = g_tex_vtbl;
            slot->refs = 1;
            slot->dev = d;
            slot->dim = DIM_TEX2D;
            slot->desc = *desc;
            slot->sub_count = 1;
            uint32_t pitch = desc->Width * fmt_bpp(desc->Format);
            uint32_t bytes = pitch * desc->Height;
            if (bytes + 4u > sizeof(slot->inline_storage)) {
                slot->refs = 0;
                return HR_OUTOFMEMORY;
            }
            slot->sub_pitch[0] = pitch;
            slot->sub_off[0] = 1u; // intentionally unaligned +1 mapped staging buffer
            slot->sub_len[0] = bytes;
            slot->sub_buf[0] = slot->inline_storage;
            slot->is_temp_staging = 1;
            d->staging_live++;
            *out_tex = slot;
            return HR_OK;
        }
    }
    return HR_OUTOFMEMORY;
}

static ULONG WINAPI m_tex_addref(MockTex2d *t) { return ++t->refs; }
static ULONG WINAPI m_tex_release(MockTex2d *t) {
    uint32_t n = t->refs ? --t->refs : 0u;
    if (n == 0 && t->is_temp_staging && t->dev && t->dev->staging_live > 0) {
        t->dev->staging_live--;
    }
    return n;
}
static void WINAPI m_tex_get_type(MockTex2d *t, uint32_t *out_dim) { *out_dim = t->dim; }
static HRESULT WINAPI m_tex_map(MockTex2d *t, uint32_t sub, uint32_t mode, uint32_t flags, LOCAL_MAPPED_TEX2D *out) {
    (void)mode; (void)flags;
    if (t->fail_map < 0) return t->fail_map;
    if (sub >= t->sub_count) return HR_INVALIDARG;
    t->mapped++;
    out->pData = t->map_override_ptr ? t->map_override_ptr : (t->sub_buf[sub] + t->sub_off[sub]);
    out->RowPitch = t->sub_pitch[sub];
    return HR_OK;
}
static void WINAPI m_tex_unmap(MockTex2d *t, uint32_t sub) {
    (void)sub;
    if (t->mapped > 0) t->mapped--;
}
static void WINAPI m_tex_get_desc(MockTex2d *t, LOCAL_TEX2D_DESC *out) { *out = t->desc; }

static ULONG WINAPI m_view_addref(MockView *v) {
    if (v->fail_addref) return 0u;
    return ++v->refs;
}
static ULONG WINAPI m_view_release(MockView *v) {
    v->release_calls++;
    return v->refs ? --v->refs : 0u;
}
static void WINAPI m_view_get_resource(MockView *v, void **out_res) {
    m_tex_addref(v->res);
    *out_res = v->res;
}
static void WINAPI m_srv_get_desc(MockView *v, LOCAL_SRV_DESC *out) {
    v->get_desc_calls++;
    *out = v->srv_desc;
}
static void WINAPI m_rtv_get_desc(MockView *v, LOCAL_RTV_DESC *out) {
    v->get_desc_calls++;
    *out = v->rtv_desc;
}

static void init_mock_vtbls(void) {
    memset(g_dev_vtbl, 0, sizeof(g_dev_vtbl));
    memset(g_tex_vtbl, 0, sizeof(g_tex_vtbl));
    memset(g_srv_vtbl, 0, sizeof(g_srv_vtbl));
    memset(g_rtv_vtbl, 0, sizeof(g_rtv_vtbl));

    g_dev_vtbl[1]  = (void *)m_dev_addref;
    g_dev_vtbl[2]  = (void *)m_dev_release;
    g_dev_vtbl[32] = (void *)m_dev_copy_subresource_region;
    g_dev_vtbl[34] = (void *)m_dev_update_subresource;
    g_dev_vtbl[73] = (void *)m_dev_create_tex2d;

    g_tex_vtbl[1]  = (void *)m_tex_addref;
    g_tex_vtbl[2]  = (void *)m_tex_release;
    g_tex_vtbl[7]  = (void *)m_tex_get_type;
    g_tex_vtbl[10] = (void *)m_tex_map;
    g_tex_vtbl[11] = (void *)m_tex_unmap;
    g_tex_vtbl[12] = (void *)m_tex_get_desc;

    g_srv_vtbl[1]  = (void *)m_view_addref;
    g_srv_vtbl[2]  = (void *)m_view_release;
    g_srv_vtbl[7]  = (void *)m_view_get_resource;
    g_srv_vtbl[8]  = (void *)m_srv_get_desc;

    g_rtv_vtbl[1]  = (void *)m_view_addref;
    g_rtv_vtbl[2]  = (void *)m_view_release;
    g_rtv_vtbl[7]  = (void *)m_view_get_resource;
    g_rtv_vtbl[8]  = (void *)m_rtv_get_desc;
}

static uint32_t f32_bits(float v) {
    uint32_t b = 0;
    memcpy(&b, &v, sizeof(b));
    return b;
}

static float bits_f32(uint32_t b) {
    float v = 0.0f;
    memcpy(&v, &b, sizeof(v));
    return v;
}

static int approx_eq(float a, float b, float eps) {
    return fabsf(a - b) <= eps;
}

static int exercise_full_contract(pfn_create_reduction create_fn) {
    MockDevice dev;
    memset(&dev, 0, sizeof(dev));
    dev.vtbl = g_dev_vtbl;
    dev.refs = 1;

    D3DX10_REDUCTION_DESC valid_desc = { OP_SUM, DXGI_FMT_R32G32B32A32_FLOAT, 4u, 4u };
    void *const sentinel = (void *)(uintptr_t)0x12345678u;
    void *out = sentinel;

    // 1. Negative validation: null pointers, bogus device, bad op, bad formats.
    CHECK(create_fn(NULL, &valid_desc, &out) == D3DERR_INVALIDCALL);
    CHECK(out == sentinel);
    CHECK(create_fn(&dev, NULL, &out) == D3DERR_INVALIDCALL);
    CHECK(out == sentinel);
    CHECK(create_fn(&dev, &valid_desc, NULL) == D3DERR_INVALIDCALL);

    void *bogus_vt = NULL;
    CHECK(create_fn(&bogus_vt, &valid_desc, &out) == D3DERR_INVALIDCALL);
    CHECK(out == sentinel);

    const uint32_t bad_ops[] = { 3u, 4u, 0x80000000u, 0xffffffffu };
    for (size_t i = 0; i < sizeof(bad_ops) / sizeof(bad_ops[0]); ++i) {
        D3DX10_REDUCTION_DESC d = valid_desc;
        d.Operation = bad_ops[i];
        CHECK(create_fn(&dev, &d, &out) == HR_INVALIDARG);
        CHECK(out == sentinel);
    }

    const uint32_t bad_fmts[] = { 0u, 1u, 3u, 4u, 6u, 27u, 29u, 40u, 55u, 65u, 71u, 94u, 999u };
    for (size_t i = 0; i < sizeof(bad_fmts) / sizeof(bad_fmts[0]); ++i) {
        D3DX10_REDUCTION_DESC d = valid_desc;
        d.Format = bad_fmts[i];
        CHECK(create_fn(&dev, &d, &out) == HR_INVALIDARG);
        CHECK(out == sentinel);
    }
    CHECK(dev.refs == 1u);

    // 2. Guard-page edge safety (0x4000 stride).
    uint8_t *pages = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(create_fn(&dev, (const D3DX10_REDUCTION_DESC *)(pages + PAGE_STRIDE - 8u), &out) == D3DERR_INVALIDCALL);
    CHECK(out == sentinel);
    CHECK(create_fn(&dev, &valid_desc, (void **)(pages + PAGE_STRIDE - 4u)) == D3DERR_INVALIDCALL);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // 3. Unaligned +1 creation, GetDesc, and QueryInterface.
    uint8_t desc_raw[18], out_raw[10], get_raw[18], iid_raw[18], qi_raw[10];
    memset(desc_raw, 0xAA, sizeof(desc_raw));
    memset(out_raw, 0xBB, sizeof(out_raw));
    memset(get_raw, 0xCC, sizeof(get_raw));
    memset(iid_raw, 0xDD, sizeof(iid_raw));
    memset(qi_raw, 0xEE, sizeof(qi_raw));
    memcpy(desc_raw + 1, &valid_desc, sizeof(valid_desc));

    CHECK(create_fn(&dev, (const D3DX10_REDUCTION_DESC *)(desc_raw + 1), (void **)(out_raw + 1)) == HR_OK);
    CHECK(out_raw[0] == 0xBB && out_raw[9] == 0xBB);
    void *red = NULL;
    memcpy(&red, out_raw + 1, sizeof(red));
    CHECK(red != NULL);
    CHECK(dev.refs == 2u);

    // GetDesc: null-safe + unaligned +1 roundtrip.
    METHOD(red, 3, pfn_get_desc)(red, NULL);
    METHOD(red, 3, pfn_get_desc)(red, (D3DX10_REDUCTION_DESC *)(get_raw + 1));
    CHECK(get_raw[0] == 0xCC && get_raw[17] == 0xCC);
    D3DX10_REDUCTION_DESC got_desc;
    memcpy(&got_desc, get_raw + 1, sizeof(got_desc));
    CHECK(memcmp(&got_desc, &valid_desc, sizeof(valid_desc)) == 0);

    // QueryInterface: IID_IUnknown, IID_ID3DX10Reduction, bogus IID, null guards.
    memcpy(iid_raw + 1, &kIID_ID3DX10Reduction, sizeof(GUID));
    CHECK(METHOD(red, 0, pfn_qi)(red, (const GUID *)(iid_raw + 1), (void **)(qi_raw + 1)) == HR_OK);
    CHECK(qi_raw[0] == 0xEE && qi_raw[9] == 0xEE);
    void *qi_obj = NULL;
    memcpy(&qi_obj, qi_raw + 1, sizeof(qi_obj));
    CHECK(qi_obj == red);
    CHECK(METHOD(qi_obj, 2, pfn_ref)(qi_obj) == 1u);

    void *unk = NULL;
    CHECK(METHOD(red, 0, pfn_qi)(red, &kIID_IUnknown, &unk) == HR_OK);
    CHECK(unk == red);
    CHECK(METHOD(unk, 2, pfn_ref)(unk) == 1u);

    void *missing = sentinel;
    CHECK(METHOD(red, 0, pfn_qi)(red, &kIID_Bogus, &missing) == HR_NOINTERFACE);
    CHECK(missing == NULL);
    CHECK(METHOD(red, 0, pfn_qi)(red, &kIID_IUnknown, NULL) == HR_POINTER);
    missing = sentinel;
    CHECK(METHOD(red, 0, pfn_qi)(red, NULL, &missing) == HR_POINTER);
    CHECK(missing == NULL);

    // Apply rejects null SRV or RTV with D3DERR_INVALIDCALL.
    CHECK(METHOD(red, 4, pfn_apply)(red, NULL, NULL) == D3DERR_INVALIDCALL);
    CHECK(METHOD(red, 4, pfn_apply)(red, red, NULL) == D3DERR_INVALIDCALL);
    CHECK(METHOD(red, 4, pfn_apply)(red, NULL, red) == D3DERR_INVALIDCALL);
    CHECK(METHOD(red, 2, pfn_ref)(red) == 0u);
    CHECK(dev.refs == 1u);

    // 4. Positive SUM, MIN, MAX on 4x4 R32G32B32A32_FLOAT (unaligned src, 2x2 dst).
    uint8_t src_bytes[1 + 16 * 16 + 1];
    uint8_t dst_bytes[4 * 16];
    src_bytes[0] = 0xA5;
    src_bytes[sizeof(src_bytes) - 1] = 0x5A;
    float exp_sum[4] = {0, 0, 0, 0};
    float exp_min[4] = {3.40282347e+38f, 3.40282347e+38f, 3.40282347e+38f, 3.40282347e+38f};
    float exp_max[4] = {bits_f32(0x00800000u), bits_f32(0x00800000u), bits_f32(0x00800000u), bits_f32(0x00800000u)};
    for (int i = 0; i < 16; ++i) {
        float px[4] = {
            (float)i * 0.5f - 2.0f,
            10.0f - (float)i,
            (i == 5) ? -4.25f : (float)i * 1.25f,
            ((float)i + 1.0f) * 0.25f
        };
        memcpy(src_bytes + 1 + i * 16, px, 16);
        for (int c = 0; c < 4; ++c) {
            exp_sum[c] += px[c];
            if (px[c] < exp_min[c]) exp_min[c] = px[c];
            if (px[c] > exp_max[c]) exp_max[c] = px[c];
        }
    }

    MockTex2d src_tex, dst_tex;
    memset(&src_tex, 0, sizeof(src_tex));
    memset(&dst_tex, 0, sizeof(dst_tex));
    src_tex.vtbl = g_tex_vtbl; src_tex.refs = 1; src_tex.dev = &dev; src_tex.dim = DIM_TEX2D;
    src_tex.desc = (LOCAL_TEX2D_DESC){4, 4, 1, 1, DXGI_FMT_R32G32B32A32_FLOAT, {1, 0}, USAGE_DEFAULT, BIND_SRV, 0, 0};
    src_tex.sub_count = 1; src_tex.sub_pitch[0] = 64; src_tex.sub_off[0] = 1; src_tex.sub_len[0] = 256; src_tex.sub_buf[0] = src_bytes;

    dst_tex.vtbl = g_tex_vtbl; dst_tex.refs = 1; dst_tex.dev = &dev; dst_tex.dim = DIM_TEX2D;
    dst_tex.desc = (LOCAL_TEX2D_DESC){2, 2, 1, 1, DXGI_FMT_R32G32B32A32_FLOAT, {1, 0}, USAGE_DEFAULT, BIND_RTV, 0, 0};
    dst_tex.sub_count = 1; dst_tex.sub_pitch[0] = 32; dst_tex.sub_off[0] = 0; dst_tex.sub_len[0] = 64; dst_tex.sub_buf[0] = dst_bytes;

    MockView srv, rtv;
    memset(&srv, 0, sizeof(srv));
    memset(&rtv, 0, sizeof(rtv));
    srv.vtbl = g_srv_vtbl; srv.refs = 1; srv.res = &src_tex;
    srv.srv_desc = (LOCAL_SRV_DESC){DXGI_FMT_R32G32B32A32_FLOAT, SRV_DIM_TEX2D, {0, 1, 0, 0}};
    rtv.vtbl = g_rtv_vtbl; rtv.refs = 1; rtv.res = &dst_tex;
    rtv.rtv_desc = (LOCAL_RTV_DESC){DXGI_FMT_R32G32B32A32_FLOAT, RTV_DIM_TEX2D, {0, 0, 0}};

    const float *expected_list[3] = { exp_sum, exp_min, exp_max };
    for (uint32_t op = 0; op < 3u; ++op) {
        memset(dst_bytes, 0xCC, sizeof(dst_bytes));
        D3DX10_REDUCTION_DESC d = { op, DXGI_FMT_R32G32B32A32_FLOAT, 4u, 4u };
        void *r = NULL;
        CHECK(create_fn(&dev, &d, &r) == HR_OK);
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == HR_OK);
        CHECK(dev.staging_live == 0u);
        CHECK(src_tex.refs == 1u && dst_tex.refs == 1u && src_tex.mapped == 0u);
        CHECK(dev.last_update_box.left == 0u && dev.last_update_box.top == 0u &&
              dev.last_update_box.right == 1u && dev.last_update_box.bottom == 1u);
        float got[4];
        memcpy(got, dst_bytes, 16);
        for (int c = 0; c < 4; ++c) {
            CHECK(approx_eq(got[c], expected_list[op][c], 1e-4f));
        }
        // Pixel (1, 0) in 2x2 destination must be untouched.
        for (int b = 16; b < 32; ++b) CHECK(dst_bytes[b] == 0xCC);
        CHECK(METHOD(r, 2, pfn_ref)(r) == 0u);
    }

    // 5. Partial sub-rect (2x2), zero-dim identity, re-entrancy guard, and OOM error propagation.
    {
        D3DX10_REDUCTION_DESC dsub = { OP_SUM, DXGI_FMT_R32G32B32A32_FLOAT, 2u, 2u };
        void *r = NULL;
        CHECK(create_fn(&dev, &dsub, &r) == HR_OK);
        dev.reenter_red = r;
        dev.reenter_srv = &srv;
        dev.reenter_rtv = &rtv;
        dev.reenter_hr = HR_OK;
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == HR_OK);
        CHECK(dev.reenter_hr == HR_FAIL);
        float got[4];
        memcpy(got, dst_bytes, 16);
        // Indices 0,1,4,5 -> R = -2.0 + -1.5 + 0.0 + 0.5 = -3.0
        CHECK(approx_eq(got[0], -3.0f, 1e-4f));

        dev.fail_create_tex = HR_OUTOFMEMORY;
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == HR_OUTOFMEMORY);
        dev.fail_create_tex = HR_OK;
        CHECK(dev.staging_live == 0u && src_tex.refs == 1u && dst_tex.refs == 1u);
        CHECK(METHOD(r, 2, pfn_ref)(r) == 0u);
    }

    // 6. R8G8B8A8_UNORM SUM clamping via direct staging read/write.
    {
        uint8_t u_src_buf[1 + 8] = { 0x55, 100, 10, 50, 255, 200, 20, 60, 255 };
        uint8_t u_dst_buf[1 + 4] = { 0x66, 0, 0, 0, 0 };
        MockTex2d u_src, u_dst;
        memset(&u_src, 0, sizeof(u_src));
        memset(&u_dst, 0, sizeof(u_dst));
        u_src.vtbl = g_tex_vtbl; u_src.refs = 1; u_src.dev = &dev; u_src.dim = DIM_TEX2D;
        u_src.desc = (LOCAL_TEX2D_DESC){2, 1, 1, 1, DXGI_FMT_R8G8B8A8_UNORM, {1, 0}, USAGE_STAGING, 0, CPU_READ, 0};
        u_src.sub_count = 1; u_src.sub_pitch[0] = 8; u_src.sub_off[0] = 1; u_src.sub_len[0] = 8; u_src.sub_buf[0] = u_src_buf;

        u_dst.vtbl = g_tex_vtbl; u_dst.refs = 1; u_dst.dev = &dev; u_dst.dim = DIM_TEX2D;
        u_dst.desc = (LOCAL_TEX2D_DESC){1, 1, 1, 1, DXGI_FMT_R8G8B8A8_UNORM, {1, 0}, USAGE_STAGING, 0, CPU_WRITE, 0};
        u_dst.sub_count = 1; u_dst.sub_pitch[0] = 4; u_dst.sub_off[0] = 1; u_dst.sub_len[0] = 4; u_dst.sub_buf[0] = u_dst_buf;

        MockView u_srv, u_rtv;
        memset(&u_srv, 0, sizeof(u_srv));
        memset(&u_rtv, 0, sizeof(u_rtv));
        u_srv.vtbl = g_srv_vtbl; u_srv.refs = 1; u_srv.res = &u_src;
        u_srv.srv_desc = (LOCAL_SRV_DESC){0u, SRV_DIM_TEX2D, {0, 1, 0, 0}};
        u_rtv.vtbl = g_rtv_vtbl; u_rtv.refs = 1; u_rtv.res = &u_dst;
        u_rtv.rtv_desc = (LOCAL_RTV_DESC){0u, RTV_DIM_TEX2D, {0, 0, 0}};

        D3DX10_REDUCTION_DESC du = { OP_SUM, DXGI_FMT_R8G8B8A8_UNORM, 2u, 1u };
        void *r = NULL;
        CHECK(create_fn(&dev, &du, &r) == HR_OK);
        CHECK(METHOD(r, 4, pfn_apply)(r, &u_srv, &u_rtv) == HR_OK);
        CHECK(u_dst_buf[0] == 0x66);
        CHECK(u_dst_buf[1] == 255 && u_dst_buf[2] == 30 && u_dst_buf[3] == 110 && u_dst_buf[4] == 255);
        CHECK(u_src.mapped == 0u && u_dst.mapped == 0u);
        CHECK(METHOD(r, 2, pfn_ref)(r) == 0u);
    }

    // 7. All-negative R32_FLOAT MAX -> retail FLT_MIN (0x00800000); MIN ignores NaN.
    {
        uint32_t raw_vals[4] = {
            f32_bits(-5.0f),
            0x7fc00000u, // NaN
            f32_bits(-1.5f),
            f32_bits(-3.0f)
        };
        uint8_t n_src_buf[16], n_dst_buf[4];
        memcpy(n_src_buf, raw_vals, 16);
        MockTex2d n_src, n_dst;
        memset(&n_src, 0, sizeof(n_src));
        memset(&n_dst, 0, sizeof(n_dst));
        n_src.vtbl = g_tex_vtbl; n_src.refs = 1; n_src.dev = &dev; n_src.dim = DIM_TEX2D;
        n_src.desc = (LOCAL_TEX2D_DESC){2, 2, 1, 1, DXGI_FMT_R32_FLOAT, {1, 0}, USAGE_DEFAULT, BIND_SRV, 0, 0};
        n_src.sub_count = 1; n_src.sub_pitch[0] = 8; n_src.sub_off[0] = 0; n_src.sub_len[0] = 16; n_src.sub_buf[0] = n_src_buf;

        n_dst.vtbl = g_tex_vtbl; n_dst.refs = 1; n_dst.dev = &dev; n_dst.dim = DIM_TEX2D;
        n_dst.desc = (LOCAL_TEX2D_DESC){1, 1, 1, 1, DXGI_FMT_R32_FLOAT, {1, 0}, USAGE_DEFAULT, BIND_RTV, 0, 0};
        n_dst.sub_count = 1; n_dst.sub_pitch[0] = 4; n_dst.sub_off[0] = 0; n_dst.sub_len[0] = 4; n_dst.sub_buf[0] = n_dst_buf;

        MockView n_srv, n_rtv;
        memset(&n_srv, 0, sizeof(n_srv));
        memset(&n_rtv, 0, sizeof(n_rtv));
        n_srv.vtbl = g_srv_vtbl; n_srv.refs = 1; n_srv.res = &n_src;
        n_srv.srv_desc = (LOCAL_SRV_DESC){DXGI_FMT_R32_FLOAT, SRV_DIM_TEX2D, {0, 1, 0, 0}};
        n_rtv.vtbl = g_rtv_vtbl; n_rtv.refs = 1; n_rtv.res = &n_dst;
        n_rtv.rtv_desc = (LOCAL_RTV_DESC){DXGI_FMT_R32_FLOAT, RTV_DIM_TEX2D, {0, 0, 0}};

        D3DX10_REDUCTION_DESC dmax = { OP_MAX, DXGI_FMT_R32_FLOAT, 2u, 2u };
        void *r = NULL;
        CHECK(create_fn(&dev, &dmax, &r) == HR_OK);
        CHECK(METHOD(r, 4, pfn_apply)(r, &n_srv, &n_rtv) == HR_OK);
        uint32_t got_bits = 0;
        memcpy(&got_bits, n_dst_buf, 4);
        CHECK(got_bits == 0x00800000u);
        CHECK(METHOD(r, 2, pfn_ref)(r) == 0u);

        D3DX10_REDUCTION_DESC dmin = { OP_MIN, DXGI_FMT_R32_FLOAT, 2u, 2u };
        CHECK(create_fn(&dev, &dmin, &r) == HR_OK);
        CHECK(METHOD(r, 4, pfn_apply)(r, &n_srv, &n_rtv) == HR_OK);
        float got_min = 0.0f;
        memcpy(&got_min, n_dst_buf, 4);
        CHECK(got_min == -5.0f);
        CHECK(METHOD(r, 2, pfn_ref)(r) == 0u);
    }

    // 8. Forged/stale identity rejection and live-header write protection.
    {
        void *r1 = NULL, *r2 = NULL;
        CHECK(create_fn(&dev, &valid_desc, &r1) == HR_OK);
        CHECK(create_fn(&dev, &valid_desc, &r2) == HR_OK);
        void **saved_vtbl = *(void ***)r1;

        void *forged_hdr = (void *)saved_vtbl;
        void *forged = &forged_hdr;
        void *qi_out = sentinel;
        CHECK(METHOD(forged, 0, pfn_qi)(forged, &kIID_IUnknown, &qi_out) == D3DERR_INVALIDCALL);
        CHECK(qi_out == NULL);
        CHECK(METHOD(forged, 1, pfn_ref)(forged) == 0u);
        CHECK(METHOD(forged, 2, pfn_ref)(forged) == 0u);
        D3DX10_REDUCTION_DESC sd = { 99u, 99u, 99u, 99u };
        D3DX10_REDUCTION_DESC gd = sd;
        METHOD(forged, 3, pfn_get_desc)(forged, &gd);
        CHECK(memcmp(&gd, &sd, sizeof(gd)) == 0);
        CHECK(METHOD(forged, 4, pfn_apply)(forged, &srv, &rtv) == D3DERR_INVALIDCALL);

        // Live header write protection across Create, QI, GetDesc, and staging Map.
        CHECK(create_fn(&dev, &valid_desc, (void **)r1) == D3DERR_INVALIDCALL);
        CHECK(*(void ***)r1 == saved_vtbl);
        CHECK(METHOD(r1, 0, pfn_qi)(r1, &kIID_IUnknown, (void **)r1) == HR_POINTER);
        CHECK(METHOD(r2, 0, pfn_qi)(r2, &kIID_IUnknown, (void **)r1) == HR_POINTER);
        CHECK(*(void ***)r1 == saved_vtbl);
        METHOD(r1, 3, pfn_get_desc)(r1, (D3DX10_REDUCTION_DESC *)r1);
        METHOD(r2, 3, pfn_get_desc)(r2, (D3DX10_REDUCTION_DESC *)r1);
        CHECK(*(void ***)r1 == saved_vtbl);

        uint8_t m_src_buf[8] = { 10, 20, 30, 40, 1, 2, 3, 4 };
        uint8_t m_dst_buf[4] = { 0, 0, 0, 0 };
        MockTex2d m_src, m_dst;
        memset(&m_src, 0, sizeof(m_src));
        memset(&m_dst, 0, sizeof(m_dst));
        m_src.vtbl = g_tex_vtbl; m_src.refs = 1; m_src.dev = &dev; m_src.dim = DIM_TEX2D;
        m_src.desc = (LOCAL_TEX2D_DESC){2, 1, 1, 1, DXGI_FMT_R8G8B8A8_UNORM, {1, 0}, USAGE_STAGING, 0, CPU_READ, 0};
        m_src.sub_count = 1; m_src.sub_pitch[0] = 8; m_src.sub_len[0] = 8; m_src.sub_buf[0] = m_src_buf;
        m_dst.vtbl = g_tex_vtbl; m_dst.refs = 1; m_dst.dev = &dev; m_dst.dim = DIM_TEX2D;
        m_dst.desc = (LOCAL_TEX2D_DESC){1, 1, 1, 1, DXGI_FMT_R8G8B8A8_UNORM, {1, 0}, USAGE_STAGING, 0, CPU_WRITE, 0};
        m_dst.sub_count = 1; m_dst.sub_pitch[0] = 4; m_dst.sub_len[0] = 4; m_dst.sub_buf[0] = m_dst_buf;
        m_dst.map_override_ptr = r1;
        MockView m_srv, m_rtv;
        memset(&m_srv, 0, sizeof(m_srv));
        memset(&m_rtv, 0, sizeof(m_rtv));
        m_srv.vtbl = g_srv_vtbl; m_srv.refs = 1; m_srv.res = &m_src;
        m_srv.srv_desc = (LOCAL_SRV_DESC){DXGI_FMT_R8G8B8A8_UNORM, SRV_DIM_TEX2D, {0, 1, 0, 0}};
        m_rtv.vtbl = g_rtv_vtbl; m_rtv.refs = 1; m_rtv.res = &m_dst;
        m_rtv.rtv_desc = (LOCAL_RTV_DESC){DXGI_FMT_R8G8B8A8_UNORM, RTV_DIM_TEX2D, {0, 0, 0}};
        CHECK(METHOD(r2, 4, pfn_apply)(r2, &m_srv, &m_rtv) == HR_FAIL);
        CHECK(*(void ***)r1 == saved_vtbl);
        CHECK(m_dst.mapped == 0u);

        // Stale identity rejected across all 5 vtable slots after Release -> 0.
        CHECK(METHOD(r1, 2, pfn_ref)(r1) == 0u);
        qi_out = sentinel;
        CHECK(((pfn_qi)saved_vtbl[0])(r1, &kIID_IUnknown, &qi_out) == D3DERR_INVALIDCALL);
        CHECK(qi_out == NULL);
        CHECK(((pfn_ref)saved_vtbl[1])(r1) == 0u);
        CHECK(((pfn_ref)saved_vtbl[2])(r1) == 0u);
        gd = sd;
        ((pfn_get_desc)saved_vtbl[3])(r1, &gd);
        CHECK(memcmp(&gd, &sd, sizeof(gd)) == 0);
        CHECK(((pfn_apply)saved_vtbl[4])(r1, &srv, &rtv) == D3DERR_INVALIDCALL);
        CHECK(METHOD(r2, 2, pfn_ref)(r2) == 0u);
    }

    // 9. Failed AddRef (returning 0) on device, SRV, and RTV (no spurious Release).
    {
        uint32_t rel_before = dev.release_calls;
        out = sentinel;
        dev.fail_addref = 1;
        CHECK(create_fn(&dev, &valid_desc, &out) == D3DERR_INVALIDCALL);
        CHECK(out == sentinel);
        CHECK(dev.release_calls == rel_before);
        dev.fail_addref = 0;

        void *r = NULL;
        CHECK(create_fn(&dev, &valid_desc, &r) == HR_OK);

        uint32_t srv_rel = srv.release_calls;
        uint32_t rtv_rel = rtv.release_calls;
        srv.fail_addref = 1;
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == D3DERR_INVALIDCALL);
        CHECK(srv.release_calls == srv_rel && rtv.release_calls == rtv_rel);
        srv.fail_addref = 0;

        rtv.fail_addref = 1;
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == D3DERR_INVALIDCALL);
        CHECK(srv.refs == 1u && srv.release_calls == srv_rel + 1u);
        CHECK(rtv.release_calls == rtv_rel);
        rtv.fail_addref = 0;

        CHECK(METHOD(r, 2, pfn_ref)(r) == 0u);
    }

    // 10. View retention across callbacks, 9-arg CopySubresourceRegion ABI, and
    //     vtable revalidation after CreateTexture2D and CopySubresourceRegion.
    {
        void *r = NULL;
        CHECK(create_fn(&dev, &valid_desc, &r) == HR_OK);

        dev.observe_srv = &srv;
        dev.observe_rtv = &rtv;
        dev.drop_rtv_caller_ref_in_copy = 1;
        dev.last_copy_dst_x = 99u;
        dev.last_copy_dst_y = 99u;
        dev.last_copy_dst_z = 99u;
        dev.last_copy_src_sub = 99u;
        dev.last_copy_src_box = (const LOCAL_BOX *)(uintptr_t)0xDEADu;
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == HR_OK);
        CHECK(dev.observed_srv_refs_in_copy == 2u);
        CHECK(dev.observed_rtv_refs_in_copy == 2u);
        CHECK(dev.last_copy_dst_x == 0u && dev.last_copy_dst_y == 0u && dev.last_copy_dst_z == 0u);
        CHECK(dev.last_copy_src_sub == 0u && dev.last_copy_src_box == NULL);
        CHECK(srv.refs == 1u && rtv.refs == 0u);
        rtv.refs = 1u;
        dev.observe_srv = NULL;
        dev.observe_rtv = NULL;

        // Mutating device slot 32 (CopySubresourceRegion) inside CreateTexture2D.
        void *local_dev_vtbl[74];
        memcpy(local_dev_vtbl, g_dev_vtbl, sizeof(local_dev_vtbl));
        dev.vtbl = local_dev_vtbl;
        dev.copy_calls = 0u;
        dev.corrupt_dev_copy_vtbl = local_dev_vtbl;
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == D3DERR_INVALIDCALL);
        CHECK(dev.copy_calls == 0u && dev.staging_live == 0u && srv.refs == 1u && rtv.refs == 1u);
        dev.vtbl = g_dev_vtbl;

        // Mutating RTV slot 8 (GetDesc) inside CopySubresourceRegion.
        void *local_rtv_vtbl[9];
        memcpy(local_rtv_vtbl, g_rtv_vtbl, sizeof(local_rtv_vtbl));
        rtv.vtbl = local_rtv_vtbl;
        rtv.get_desc_calls = 0u;
        dev.corrupt_rtv_desc_vtbl = local_rtv_vtbl;
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == D3DERR_INVALIDCALL);
        CHECK(rtv.get_desc_calls == 0u && dev.staging_live == 0u && srv.refs == 1u && rtv.refs == 1u);
        rtv.vtbl = g_rtv_vtbl;

        CHECK(METHOD(r, 2, pfn_ref)(r) == 0u);
    }

    // 11. Reentrant Release + non-resurrection during Apply, and unlocked final Release.
    {
        void *r = NULL;
        CHECK(create_fn(&dev, &valid_desc, &r) == HR_OK);
        CHECK(dev.refs == 2u);
        dev.reenter_release_red = r;
        dev.reenter_srv = &srv;
        dev.reenter_rtv = &rtv;
        dev.reenter_release_ret = 99u;
        dev.reenter_addref_ret = 99u;
        dev.reenter_qi_hr = HR_OK;
        dev.reenter_apply_hr = HR_OK;
        dev.reenter_getdesc_wrote = 1;
        dev.reenter_dev_refs_after_release = 0u;
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &rtv) == HR_OK);
        CHECK(dev.reenter_release_ret == 0u);
        CHECK(dev.reenter_dev_refs_after_release == 2u);
        CHECK(dev.reenter_addref_ret == 0u);
        CHECK(dev.reenter_qi_hr == D3DERR_INVALIDCALL);
        CHECK(dev.reenter_getdesc_wrote == 0);
        CHECK(dev.reenter_apply_hr == D3DERR_INVALIDCALL);
        CHECK(dev.refs == 1u);

        // Final device->Release() runs outside registry lock so reentrant create succeeds.
        void *r2 = NULL;
        CHECK(create_fn(&dev, &valid_desc, &r2) == HR_OK);
        dev.recreate_fn = create_fn;
        dev.recreate_on_release = 1;
        dev.recreate_hr = HR_FAIL;
        dev.recreated_red = NULL;
        CHECK(METHOD(r2, 2, pfn_ref)(r2) == 0u);
        CHECK(dev.recreate_hr == HR_OK && dev.recreated_red != NULL);
        CHECK(dev.refs == 2u);
        CHECK(METHOD(dev.recreated_red, 2, pfn_ref)(dev.recreated_red) == 0u);
        dev.recreated_red = NULL;
        CHECK(dev.refs == 1u);
    }

    // 12. Staging size bound BEFORE creation, format mismatch/typeless, and cube rejection.
    {
        void *r = NULL;
        CHECK(create_fn(&dev, &valid_desc, &r) == HR_OK);

        // 8192x8192 RGBA32F = 1 GiB > 256 MiB -> E_OUTOFMEMORY with 0 CreateTexture2D calls.
        MockTex2d huge_tex;
        memset(&huge_tex, 0, sizeof(huge_tex));
        huge_tex.vtbl = g_tex_vtbl; huge_tex.refs = 1; huge_tex.dev = &dev; huge_tex.dim = DIM_TEX2D;
        huge_tex.desc = (LOCAL_TEX2D_DESC){8192, 8192, 1, 1, DXGI_FMT_R32G32B32A32_FLOAT, {1, 0}, USAGE_DEFAULT, BIND_SRV, 0, 0};
        MockView huge_srv;
        memset(&huge_srv, 0, sizeof(huge_srv));
        huge_srv.vtbl = g_srv_vtbl; huge_srv.refs = 1; huge_srv.res = &huge_tex;
        huge_srv.srv_desc = (LOCAL_SRV_DESC){DXGI_FMT_R32G32B32A32_FLOAT, SRV_DIM_TEX2D, {0, 1, 0, 0}};
        dev.create_tex_calls = 0u;
        CHECK(METHOD(r, 4, pfn_apply)(r, &huge_srv, &rtv) == HR_OUTOFMEMORY);
        CHECK(dev.create_tex_calls == 0u);

        // Mismatched view/texture format size (R8_UNORM tex with RGBA32F view) rejected.
        uint8_t r8_buf[4] = { 1, 2, 3, 4 };
        MockTex2d r8_tex;
        memset(&r8_tex, 0, sizeof(r8_tex));
        r8_tex.vtbl = g_tex_vtbl; r8_tex.refs = 1; r8_tex.dev = &dev; r8_tex.dim = DIM_TEX2D;
        r8_tex.desc = (LOCAL_TEX2D_DESC){2, 2, 1, 1, DXGI_FMT_R8_UNORM, {1, 0}, USAGE_DEFAULT, BIND_SRV, 0, 0};
        r8_tex.sub_count = 1; r8_tex.sub_pitch[0] = 2; r8_tex.sub_len[0] = 4; r8_tex.sub_buf[0] = r8_buf;
        MockView bad_fmt_srv, bad_fmt_rtv;
        memset(&bad_fmt_srv, 0, sizeof(bad_fmt_srv));
        memset(&bad_fmt_rtv, 0, sizeof(bad_fmt_rtv));
        bad_fmt_srv.vtbl = g_srv_vtbl; bad_fmt_srv.refs = 1; bad_fmt_srv.res = &r8_tex;
        bad_fmt_srv.srv_desc = (LOCAL_SRV_DESC){DXGI_FMT_R32G32B32A32_FLOAT, SRV_DIM_TEX2D, {0, 1, 0, 0}};
        bad_fmt_rtv.vtbl = g_rtv_vtbl; bad_fmt_rtv.refs = 1; bad_fmt_rtv.res = &r8_tex;
        bad_fmt_rtv.rtv_desc = (LOCAL_RTV_DESC){DXGI_FMT_R32G32B32A32_FLOAT, RTV_DIM_TEX2D, {0, 0, 0}};
        CHECK(METHOD(r, 4, pfn_apply)(r, &bad_fmt_srv, &rtv) == HR_INVALIDARG);
        CHECK(METHOD(r, 4, pfn_apply)(r, &srv, &bad_fmt_rtv) == HR_INVALIDARG);

        // Compatible same-width typeless cast (R8G8B8A8_TYPELESS -> R8G8B8A8_UNORM) succeeds.
        uint8_t tl_src_buf[8] = { 50, 60, 70, 255, 10, 20, 30, 255 };
        uint8_t tl_dst_buf[4] = { 0, 0, 0, 0 };
        MockTex2d tl_src, tl_dst;
        memset(&tl_src, 0, sizeof(tl_src));
        memset(&tl_dst, 0, sizeof(tl_dst));
        tl_src.vtbl = g_tex_vtbl; tl_src.refs = 1; tl_src.dev = &dev; tl_src.dim = DIM_TEX2D;
        tl_src.desc = (LOCAL_TEX2D_DESC){2, 1, 1, 1, DXGI_FMT_R8G8B8A8_TYPELESS, {1, 0}, USAGE_DEFAULT, BIND_SRV, 0, 0};
        tl_src.sub_count = 1; tl_src.sub_pitch[0] = 8; tl_src.sub_len[0] = 8; tl_src.sub_buf[0] = tl_src_buf;
        tl_dst.vtbl = g_tex_vtbl; tl_dst.refs = 1; tl_dst.dev = &dev; tl_dst.dim = DIM_TEX2D;
        tl_dst.desc = (LOCAL_TEX2D_DESC){1, 1, 1, 1, DXGI_FMT_R8G8B8A8_TYPELESS, {1, 0}, USAGE_DEFAULT, BIND_RTV, 0, 0};
        tl_dst.sub_count = 1; tl_dst.sub_pitch[0] = 4; tl_dst.sub_len[0] = 4; tl_dst.sub_buf[0] = tl_dst_buf;
        MockView tl_srv, tl_rtv;
        memset(&tl_srv, 0, sizeof(tl_srv));
        memset(&tl_rtv, 0, sizeof(tl_rtv));
        tl_srv.vtbl = g_srv_vtbl; tl_srv.refs = 1; tl_srv.res = &tl_src;
        tl_srv.srv_desc = (LOCAL_SRV_DESC){DXGI_FMT_R8G8B8A8_UNORM, SRV_DIM_TEX2D, {0, 1, 0, 0}};
        tl_rtv.vtbl = g_rtv_vtbl; tl_rtv.refs = 1; tl_rtv.res = &tl_dst;
        tl_rtv.rtv_desc = (LOCAL_RTV_DESC){DXGI_FMT_R8G8B8A8_UNORM, RTV_DIM_TEX2D, {0, 0, 0}};
        D3DX10_REDUCTION_DESC dtl = { OP_SUM, DXGI_FMT_R8G8B8A8_UNORM, 2u, 1u };
        void *r_tl = NULL;
        CHECK(create_fn(&dev, &dtl, &r_tl) == HR_OK);
        CHECK(METHOD(r_tl, 4, pfn_apply)(r_tl, &tl_srv, &tl_rtv) == HR_OK);
        CHECK(tl_dst_buf[0] == 60 && tl_dst_buf[1] == 80 && tl_dst_buf[2] == 100 && tl_dst_buf[3] == 255);
        CHECK(METHOD(r_tl, 2, pfn_ref)(r_tl) == 0u);

        // Cube SRV dimensions (9, 10) and MISC_TEXTURECUBE flag rejected.
        MockView cube_srv = srv;
        cube_srv.srv_desc.ViewDimension = SRV_DIM_TEXCUBE;
        CHECK(METHOD(r, 4, pfn_apply)(r, &cube_srv, &rtv) == HR_INVALIDARG);
        cube_srv.srv_desc.ViewDimension = SRV_DIM_TEXCUBEARR;
        CHECK(METHOD(r, 4, pfn_apply)(r, &cube_srv, &rtv) == HR_INVALIDARG);

        MockTex2d cube_tex = src_tex;
        cube_tex.desc.ArraySize = 6u;
        cube_tex.desc.MiscFlags = MISC_TEXTURECUBE;
        cube_srv.res = &cube_tex;
        cube_srv.srv_desc = (LOCAL_SRV_DESC){DXGI_FMT_R32G32B32A32_FLOAT, SRV_DIM_TEX2DARRAY, {0, 1, 0, 6}};
        CHECK(METHOD(r, 4, pfn_apply)(r, &cube_srv, &rtv) == HR_INVALIDARG);

        CHECK(METHOD(r, 2, pfn_ref)(r) == 0u);
    }

    CHECK(dev.refs == 1u);
    CHECK(dev.staging_live == 0u);
    return 0;
}

static int exercise_live_d3d10(pfn_create_reduction create_fn) {
    HMODULE d3d10 = LoadLibraryA("d3d10.dll");
    if (!d3d10) return 0;
    pfn_d3d10_create_device create_dev =
        (pfn_d3d10_create_device)(void *)GetProcAddress(d3d10, "D3D10CreateDevice");
    if (!create_dev) {
        FreeLibrary(d3d10);
        return 0;
    }
    void *dev = NULL;
    if (create_dev(NULL, 0u, NULL, 0u, 29u, &dev) != HR_OK || !dev) {
        // Headless CI without Metal device.
        FreeLibrary(d3d10);
        return 0;
    }

    typedef HRESULT (WINAPI *pfn_create_tex2d)(void *, const LOCAL_TEX2D_DESC *, const LOCAL_SUBRESOURCE_DATA *, void **);
    typedef HRESULT (WINAPI *pfn_create_srv)(void *, void *, const LOCAL_SRV_DESC *, void **);
    typedef HRESULT (WINAPI *pfn_create_rtv)(void *, void *, const LOCAL_RTV_DESC *, void **);
    typedef void    (WINAPI *pfn_copy_region)(void *, void *, uint32_t, uint32_t, uint32_t, uint32_t, void *, uint32_t, const LOCAL_BOX *);
    typedef HRESULT (WINAPI *pfn_map)(void *, uint32_t, uint32_t, uint32_t, LOCAL_MAPPED_TEX2D *);
    typedef void    (WINAPI *pfn_unmap)(void *, uint32_t);

    float src_pixels[4][4] = {
        { 1.0f,  2.0f, -3.0f, 0.5f },
        { 4.0f, -1.0f,  5.0f, 1.5f },
        { 2.0f,  6.0f,  1.0f, 2.0f },
        { 3.0f,  3.0f,  7.0f, 4.0f }
    };
    LOCAL_TEX2D_DESC sdesc = { 2, 2, 1, 1, DXGI_FMT_R32G32B32A32_FLOAT, {1, 0}, USAGE_DEFAULT, BIND_SRV, 0, 0 };
    LOCAL_SUBRESOURCE_DATA init = { src_pixels, 32u, 64u };
    void *src_tex = NULL, *srv = NULL, *dst_tex = NULL, *rtv = NULL, *stage_tex = NULL;

    CHECK(METHOD(dev, 73, pfn_create_tex2d)(dev, &sdesc, &init, &src_tex) == HR_OK);
    CHECK(METHOD(dev, 75, pfn_create_srv)(dev, src_tex, NULL, &srv) == HR_OK);

    LOCAL_TEX2D_DESC ddesc = { 1, 1, 1, 1, DXGI_FMT_R32G32B32A32_FLOAT, {1, 0}, USAGE_DEFAULT, BIND_RTV, 0, 0 };
    CHECK(METHOD(dev, 73, pfn_create_tex2d)(dev, &ddesc, NULL, &dst_tex) == HR_OK);
    CHECK(METHOD(dev, 76, pfn_create_rtv)(dev, dst_tex, NULL, &rtv) == HR_OK);

    LOCAL_TEX2D_DESC tdesc = ddesc;
    tdesc.Usage = USAGE_STAGING;
    tdesc.BindFlags = 0u;
    tdesc.CPUAccessFlags = CPU_READ;
    CHECK(METHOD(dev, 73, pfn_create_tex2d)(dev, &tdesc, NULL, &stage_tex) == HR_OK);

    const float expected[3][4] = {
        { 10.0f, 10.0f, 10.0f, 8.0f },
        {  1.0f, -1.0f, -3.0f, 0.5f },
        {  4.0f,  6.0f,  7.0f, 4.0f }
    };
    for (uint32_t op = 0; op < 3u; ++op) {
        D3DX10_REDUCTION_DESC rd = { op, DXGI_FMT_R32G32B32A32_FLOAT, 2u, 2u };
        void *red = NULL;
        CHECK(create_fn(dev, &rd, &red) == HR_OK);
        D3DX10_REDUCTION_DESC got_rd = { 0, 0, 0, 0 };
        METHOD(red, 3, pfn_get_desc)(red, &got_rd);
        CHECK(memcmp(&got_rd, &rd, sizeof(rd)) == 0);
        CHECK(METHOD(red, 4, pfn_apply)(red, srv, rtv) == HR_OK);

        METHOD(dev, 32, pfn_copy_region)(dev, stage_tex, 0u, 0u, 0u, 0u, dst_tex, 0u, NULL);
        LOCAL_MAPPED_TEX2D mapped = { NULL, 0u };
        CHECK(METHOD(stage_tex, 10, pfn_map)(stage_tex, 0u, MAP_READ, 0u, &mapped) == HR_OK);
        float got[4];
        memcpy(got, mapped.pData, 16);
        METHOD(stage_tex, 11, pfn_unmap)(stage_tex, 0u);
        for (int c = 0; c < 4; ++c) {
            CHECK(approx_eq(got[c], expected[op][c], 1e-4f));
        }
        CHECK(METHOD(red, 2, pfn_ref)(red) == 0u);
    }

    CHECK(METHOD(stage_tex, 2, pfn_ref)(stage_tex) == 0u);
    CHECK(METHOD(rtv, 2, pfn_ref)(rtv) == 0u);
    CHECK(METHOD(dst_tex, 2, pfn_ref)(dst_tex) == 0u);
    CHECK(METHOD(srv, 2, pfn_ref)(srv) == 0u);
    CHECK(METHOD(src_tex, 2, pfn_ref)(src_tex) == 0u);
    CHECK(METHOD(dev, 2, pfn_ref)(dev) == 0u);
    CHECK(FreeLibrary(d3d10));
    return 0;
}

int main(void) {
    init_mock_vtbls();

    static const char *const kPresentDlls[3] = {
        "d3dx10_37.dll",
        "d3dx10_38.dll",
        "d3dx10_39.dll"
    };
    for (size_t i = 0; i < 3; ++i) {
        HMODULE mod = LoadLibraryA(kPresentDlls[i]);
        CHECK(mod != NULL);
        pfn_create_reduction fn =
            (pfn_create_reduction)(void *)GetProcAddress(mod, "D3DX10CreateReduction");
        CHECK(fn != NULL);
        if (exercise_full_contract(fn) != 0) return 1;
        if (i == 0) {
            if (exercise_live_d3d10(fn) != 0) return 1;
        }
        CHECK(FreeLibrary(mod));
    }

    static const char *const kAbsentDlls[3] = {
        "d3dx10_36.dll",
        "d3dx10_40.dll",
        "d3dx10_43.dll"
    };
    for (size_t i = 0; i < 3; ++i) {
        HMODULE mod = LoadLibraryA(kAbsentDlls[i]);
        CHECK(mod != NULL);
        CHECK(GetProcAddress(mod, "D3DX10CreateReduction") == NULL);
        CHECK(FreeLibrary(mod));
    }

    puts("PASS zero_reduction168");
    return 0;
}
