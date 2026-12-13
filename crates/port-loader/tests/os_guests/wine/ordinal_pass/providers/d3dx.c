// Win64 guest test for D3DXCreatePRTEngine and ID3DXPRTEngine across d3dx9_24..43.
#undef _WIN32_WINNT
#include "check.h"
#include <math.h>

#define INVALIDCALL ((HRESULT)0x8876086c)
#define METHOD(obj,slot,type) ((type)(*(void ***)(obj))[slot])

typedef struct { void **v; UINT refs, size; BOOL busy; BYTE bytes[513]; } mock_obj;
typedef struct { float x, y, z; } vec3;
typedef struct { float r, g, b, a; } color4;
typedef struct {
    color4 diffuse;
    BOOL mirror;
    BOOL subsurf;
    float relative_ior;
    color4 absorption;
    color4 reduced_scattering;
} sh_material;

typedef HRESULT (WINAPI *create_prt_engine_fn)(void *, DWORD *, BOOL, void *, void **);
typedef HRESULT (WINAPI *create_prt_buf_fn)(UINT, UINT, UINT, void **);
typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG (WINAPI *ref_fn)(void *);
typedef UINT (WINAPI *uint_fn)(void *);
typedef HRESULT (WINAPI *set_mats_fn)(void *, const sh_material **, UINT, UINT, BOOL, float);
typedef HRESULT (WINAPI *set_alb_fn)(void *, const void *, UINT, UINT);
typedef HRESULT (WINAPI *get_alb_fn)(void *, color4 *, UINT);
typedef HRESULT (WINAPI *adapted_fn)(void *, void *, UINT *, UINT *, float *, void **);
typedef HRESULT (WINAPI *minmax_fn)(void *, float, float);
typedef HRESULT (WINAPI *refine_fn)(void *, float, UINT);
typedef HRESULT (WINAPI *sampling_fn)(void *, UINT, BOOL, BOOL, BOOL, float);
typedef HRESULT (WINAPI *direct_sh_fn)(void *, UINT, void *);
typedef HRESULT (WINAPI *ss_fn)(void *, void *, void *, void *);
typedef HRESULT (WINAPI *surf_sh_fn)(void *, UINT, UINT, const vec3 *, const vec3 *, void *);
typedef HRESULT (WINAPI *ldprt_fn)(void *, void *, UINT, vec3 *, void *);
typedef HRESULT (WINAPI *scale_chunk_fn)(void *, UINT, float, void *);
typedef HRESULT (WINAPI *mul_alb_fn)(void *, void *);
typedef HRESULT (WINAPI *sim_cb_fn)(float, void *);
typedef HRESULT (WINAPI *set_cb_fn)(void *, sim_cb_fn, float, void *);
typedef BOOL (WINAPI *shadow_ray_fn)(void *, const vec3 *, const vec3 *);
typedef BOOL (WINAPI *closest_ray_fn)(void *, const vec3 *, const vec3 *, DWORD *, float *, float *, float *);
typedef HRESULT (WINAPI *lock_prt_fn)(void *, UINT, UINT, float **);
typedef HRESULT (WINAPI *simple_fn)(void *);

static const GUID IID_PRT_ENGINE = {
    0x683a4278, 0xcd5f, 0x4d24, {0x90, 0xad, 0xc4, 0xe1, 0xb6, 0x85, 0x5d, 0x53}
};

static mock_obj quad_mesh, blocker_mesh, dev_obj, storage[8];
static float quad_verts[4][6] = {
    {-1.f, -1.f, 0.f, 0.f, 0.f, 1.f},
    { 1.f, -1.f, 0.f, 0.f, 0.f, 1.f},
    { 1.f,  1.f, 0.f, 0.f, 0.f, 1.f},
    {-1.f,  1.f, 0.f, 0.f, 0.f, 1.f}
};
static float blocker_verts[4][6] = {
    {-10.f, -10.f, 2.f, 0.f, 0.f, -1.f},
    { 10.f, -10.f, 2.f, 0.f, 0.f, -1.f},
    { 10.f,  10.f, 2.f, 0.f, 0.f, -1.f},
    {-10.f,  10.f, 2.f, 0.f, 0.f, -1.f}
};
static WORD tri_indices[6] = {0, 1, 2, 0, 2, 3};
static DWORD face_attrs[2] = {0, 0};

static ULONG WINAPI m_add(mock_obj *o) { return ++o->refs; }
static ULONG WINAPI m_rel(mock_obj *o) { return --o->refs; }
static HRESULT WINAPI m_get_dev(mock_obj *o, void **out) { (void)o; m_add(&dev_obj); *out = &dev_obj; return S_OK; }
static DWORD WINAPI m_nf(mock_obj *o) { (void)o; return 2; }
static DWORD WINAPI m_nv(mock_obj *o) { (void)o; return 4; }
static DWORD WINAPI m_stride(mock_obj *o) { (void)o; return 24; }
static DWORD WINAPI m_options(mock_obj *o) { (void)o; return 0x220; }
static HRESULT WINAPI m_decl(mock_obj *o, void *out) {
    // POSITION(float3@0), NORMAL(float3@12), D3DDECL_END
    static const BYTE layout[] = {
        0,0,0,0, 2,0,0,0,
        0,0,12,0, 2,0,3,0,
        255,0,0,0, 17,0,0,0
    };
    (void)o;
    memcpy(out, layout, sizeof(layout));
    return S_OK;
}
static HRESULT WINAPI m_lock_vb(mock_obj *o, DWORD flags, void **out) {
    (void)flags;
    *out = (o == &blocker_mesh) ? (void *)blocker_verts : (void *)quad_verts;
    return S_OK;
}
static HRESULT WINAPI m_lock_ib(mock_obj *o, DWORD flags, void **out) {
    (void)o; (void)flags; *out = tri_indices; return S_OK;
}
static HRESULT WINAPI m_lock_ab(mock_obj *o, DWORD flags, void **out) {
    (void)o; (void)flags; *out = face_attrs; return S_OK;
}
static HRESULT WINAPI m_unlock(mock_obj *o) { (void)o; return S_OK; }
static HRESULT WINAPI m_buf_lock(mock_obj *o, UINT off, UINT len, void **out, DWORD flags) {
    (void)flags;
    if (off || len || o->busy) return E_FAIL;
    o->busy = TRUE;
    *out = o->bytes + 1;
    return S_OK;
}
static HRESULT WINAPI m_buf_unlock(mock_obj *o) {
    if (!o->busy) return E_FAIL;
    o->busy = FALSE;
    return S_OK;
}
static HRESULT WINAPI m_create_buf(mock_obj *o, UINT size, DWORD usage, DWORD fmt, DWORD pool, void **out, void *sh) {
    (void)o; (void)usage; (void)fmt;
    if (!size || size > 512 || sh || pool != 1) return E_FAIL;
    for (UINT i = 0; i < 8; i++) {
        if (!storage[i].refs) {
            storage[i].refs = 1;
            storage[i].size = size;
            *out = &storage[i];
            return S_OK;
        }
    }
    return E_OUTOFMEMORY;
}
static HRESULT WINAPI m_create_decl(mock_obj *o, const void *elems, void **out) {
    if (!elems) return E_FAIL;
    return m_get_dev(o, out);
}

static void setup_mocks(void) {
    static void *mesh_vt[26], *dev_vt[87], *buf_vt[13];
    mesh_vt[1] = dev_vt[1] = buf_vt[1] = m_add;
    mesh_vt[2] = dev_vt[2] = buf_vt[2] = m_rel;
    mesh_vt[4] = m_nf;
    mesh_vt[5] = m_nv;
    mesh_vt[7] = m_decl;
    mesh_vt[8] = m_stride;
    mesh_vt[9] = m_options;
    mesh_vt[10] = m_get_dev;
    mesh_vt[15] = m_lock_vb;
    mesh_vt[16] = m_unlock;
    mesh_vt[17] = m_lock_ib;
    mesh_vt[18] = m_unlock;
    mesh_vt[24] = m_lock_ab;
    mesh_vt[25] = m_unlock;
    dev_vt[26] = dev_vt[27] = m_create_buf;
    dev_vt[86] = m_create_decl;
    buf_vt[11] = m_buf_lock;
    buf_vt[12] = m_buf_unlock;
    dev_obj.v = dev_vt; dev_obj.refs = 1;
    quad_mesh.v = mesh_vt; quad_mesh.refs = 1;
    blocker_mesh.v = mesh_vt; blocker_mesh.refs = 1;
    for (UINT i = 0; i < 8; i++) storage[i].v = buf_vt;
}

static HRESULT WINAPI prt_progress(float done, void *ctx) {
    float *last = (float *)ctx;
    if (done < 0.f || done > 1.f || done < *last) return E_FAIL;
    *last = done;
    return S_OK;
}

int main(void) {
    setup_mocks();

    // Verify shared SDK provider across early, mid, and latest d3dx9 DLLs.
    const char *dlls[] = {"d3dx9_24.dll", "d3dx9_36.dll", "d3dx9_43.dll"};
    create_prt_engine_fn create_engine = NULL;
    create_prt_buf_fn create_buf = NULL;
    for (int i = 0; i < 3; i++) {
        HMODULE mod = LoadLibraryA(dlls[i]);
        CHECK(mod != NULL);
        create_prt_engine_fn fn = (create_prt_engine_fn)(void *)GetProcAddress(mod, "D3DXCreatePRTEngine");
        CHECK(fn != NULL);
        if (i == 2) {
            create_engine = fn;
            create_buf = (create_prt_buf_fn)(void *)GetProcAddress(mod, "D3DXCreatePRTBuffer");
        }
        // Quick creation + release smoke test per SDK DLL.
        void *e = NULL;
        CHECK(fn(&quad_mesh, NULL, FALSE, NULL, &e) == S_OK && e != NULL);
        CHECK(METHOD(e, 11, uint_fn)(e) == 4);
        CHECK(METHOD(e, 12, uint_fn)(e) == 2);
        CHECK(METHOD(e, 2, ref_fn)(e) == 0);
    }
    CHECK(create_engine != NULL && create_buf != NULL);

    // Error paths.
    void *eng = (void *)0xdead;
    CHECK(create_engine(NULL, NULL, FALSE, NULL, &eng) == INVALIDCALL && eng == NULL);
    CHECK(create_engine(&quad_mesh, NULL, FALSE, NULL, NULL) == INVALIDCALL);

    // Unaligned output pointer for engine creation.
    BYTE out_raw[16];
    memset(out_raw, 0xcc, sizeof(out_raw));
    void **unaligned_out = (void **)(out_raw + 1);
    CHECK(create_engine(&quad_mesh, NULL, FALSE, NULL, unaligned_out) == S_OK);
    memcpy(&eng, unaligned_out, sizeof(eng));
    CHECK(eng != NULL && out_raw[0] == 0xcc && out_raw[9] == 0xcc);

    // QueryInterface & refcount.
    void *qi = NULL;
    CHECK(METHOD(eng, 0, qi_fn)(eng, &IID_PRT_ENGINE, &qi) == S_OK && qi == eng);
    CHECK(METHOD(qi, 2, ref_fn)(qi) == 1);

    // Mixed float/int ABI methods: SetMinMaxIntersection, SetSamplingInfo, SetCallback.
    CHECK(METHOD(eng, 13, minmax_fn)(eng, 1.f, 0.5f) == INVALIDCALL);
    CHECK(METHOD(eng, 13, minmax_fn)(eng, 1e-4f, 100.f) == S_OK);
    CHECK(METHOD(eng, 15, sampling_fn)(eng, 0, FALSE, TRUE, FALSE, 0.005f) == INVALIDCALL);
    CHECK(METHOD(eng, 15, sampling_fn)(eng, 256, FALSE, TRUE, FALSE, 0.005f) == S_OK);

    float last_prog = -1.f;
    CHECK(METHOD(eng, 32, set_cb_fn)(eng, prt_progress, 0.25f, &last_prog) == S_OK);

    // Unaligned ray queries.
    BYTE ray_raw[32];
    vec3 rpos = {0.f, 0.f, 5.f};
    vec3 rdir_hit = {0.f, 0.f, -1.f};
    vec3 rdir_miss = {0.f, 0.f, 1.f};
    memcpy(ray_raw + 1, &rpos, sizeof(rpos));
    memcpy(ray_raw + 15, &rdir_hit, sizeof(rdir_hit));
    CHECK(METHOD(eng, 33, shadow_ray_fn)(eng, (const vec3 *)(ray_raw + 1), (const vec3 *)(ray_raw + 15)) == TRUE);
    DWORD hit_face = 99;
    float hit_dist = 0.f;
    CHECK(METHOD(eng, 34, closest_ray_fn)(eng, (const vec3 *)(ray_raw + 1), (const vec3 *)(ray_raw + 15), &hit_face, NULL, NULL, &hit_dist) == TRUE);
    CHECK(hit_face < 2 && fabsf(hit_dist - 5.f) < 0.001f);
    CHECK(METHOD(eng, 33, shadow_ray_fn)(eng, &rpos, &rdir_miss) == FALSE);

    // Direct lighting SH + callback completion + LDPRT + albedo + ScaleMeshChunk.
    void *buf = NULL;
    CHECK(create_buf(4, 9, 3, &buf) == S_OK);
    CHECK(METHOD(eng, 16, direct_sh_fn)(eng, 3, buf) == S_OK);
    CHECK(last_prog == 1.f);
    float *vals = NULL;
    CHECK(METHOD(buf, 10, lock_prt_fn)(buf, 0, 4, &vals) == S_OK && vals != NULL);
    float dc0 = vals[0];
    CHECK(fabsf(dc0 - 0.282095f) < 0.03f);
    CHECK(METHOD(buf, 11, simple_fn)(buf) == S_OK);

    // LDPRT fitting.
    void *ldprt = NULL;
    vec3 lobes[4];
    CHECK(create_buf(4, 3, 3, &ldprt) == S_OK);
    CHECK(METHOD(eng, 29, ldprt_fn)(eng, buf, 3, lobes, ldprt) == S_OK);
    CHECK(lobes[0].z > 0.9f);

    // Per-vertex albedo + MultiplyAlbedo + ScaleMeshChunk.
    float alb[4][3] = {{0.5f, 0.25f, 0.75f}, {0.5f, 0.25f, 0.75f}, {0.5f, 0.25f, 0.75f}, {0.5f, 0.25f, 0.75f}};
    color4 got_alb[4];
    CHECK(METHOD(eng, 4, set_alb_fn)(eng, alb, 3, 12) == S_OK);
    CHECK(METHOD(eng, 6, get_alb_fn)(eng, got_alb, 4) == S_OK);
    CHECK(got_alb[0].r == 0.5f && got_alb[0].g == 0.25f && got_alb[0].b == 0.75f);
    CHECK(METHOD(eng, 31, mul_alb_fn)(eng, buf) == S_OK);
    CHECK(METHOD(eng, 30, scale_chunk_fn)(eng, 0, 2.f, buf) == S_OK);
    CHECK(METHOD(buf, 10, lock_prt_fn)(buf, 0, 4, &vals) == S_OK);
    CHECK(fabsf(vals[0] - dc0) < 0.001f);
    CHECK(METHOD(buf, 11, simple_fn)(buf) == S_OK);

    // Subsurface scattering material + ComputeSS (including callback abort and reset).
    void *ss_buf = NULL;
    CHECK(create_buf(4, 9, 3, &ss_buf) == S_OK);
    CHECK(METHOD(eng, 19, ss_fn)(eng, buf, ss_buf, NULL) == INVALIDCALL);
    sh_material mat = {{0.8f, 0.8f, 0.8f, 1.f}, FALSE, TRUE, 1.3f, {0.05f, 0.05f, 0.05f, 1.f}, {1.5f, 1.5f, 1.5f, 1.f}};
    const sh_material *mat_ptrs[1] = {&mat};
    CHECK(METHOD(eng, 3, set_mats_fn)(eng, mat_ptrs, 1, 3, FALSE, 1.0f) == S_OK);
    CHECK(METHOD(eng, 19, ss_fn)(eng, buf, ss_buf, NULL) == E_ABORT);
    last_prog = -1.f;
    CHECK(METHOD(eng, 19, ss_fn)(eng, buf, ss_buf, NULL) == S_OK);
    CHECK(last_prog == 1.f);
    CHECK(METHOD(ss_buf, 10, lock_prt_fn)(ss_buf, 0, 4, &vals) == S_OK && vals != NULL);
    CHECK(vals[0] > 0.f && isfinite(vals[0]));
    CHECK(METHOD(ss_buf, 11, simple_fn)(ss_buf) == S_OK);

    // Occluded engine with blocker reduces DC transfer.
    void *occ_eng = NULL, *occ_buf = NULL;
    CHECK(create_engine(&quad_mesh, NULL, FALSE, &blocker_mesh, &occ_eng) == S_OK);
    CHECK(METHOD(occ_eng, 15, sampling_fn)(occ_eng, 256, FALSE, TRUE, FALSE, 0.005f) == S_OK);
    CHECK(create_buf(4, 9, 3, &occ_buf) == S_OK);
    CHECK(METHOD(occ_eng, 16, direct_sh_fn)(occ_eng, 3, occ_buf) == S_OK);
    CHECK(METHOD(occ_buf, 10, lock_prt_fn)(occ_buf, 0, 4, &vals) == S_OK);
    CHECK(vals[0] < dc0 * 0.25f);
    CHECK(METHOD(occ_buf, 11, simple_fn)(occ_buf) == S_OK);

    // Surface sample direct SH + callback completion and removal.
    void *surf_buf = NULL;
    vec3 sp = {0.f, 0.f, 0.f}, sn = {0.f, 0.f, 1.f};
    CHECK(create_buf(1, 9, 1, &surf_buf) == S_OK);
    last_prog = -1.f;
    CHECK(METHOD(eng, 25, surf_sh_fn)(eng, 3, 1, &sp, &sn, surf_buf) == S_OK);
    CHECK(last_prog == 1.f);
    CHECK(METHOD(surf_buf, 10, lock_prt_fn)(surf_buf, 0, 1, &vals) == S_OK && vals != NULL);
    CHECK(fabsf(vals[0] - 0.282095f) < 0.03f);
    CHECK(METHOD(surf_buf, 11, simple_fn)(surf_buf) == S_OK);
    CHECK(METHOD(eng, 32, set_cb_fn)(eng, NULL, 0.f, NULL) == S_OK);

    // Mesh refinement + GetAdaptedMesh.
    CHECK(METHOD(eng, 14, refine_fn)(eng, 1.0f, 1) == S_OK);
    CHECK(METHOD(eng, 11, uint_fn)(eng) > 4 && METHOD(eng, 12, uint_fn)(eng) > 2);
    void *adapted = NULL;
    CHECK(METHOD(eng, 10, adapted_fn)(eng, &dev_obj, NULL, NULL, NULL, &adapted) == S_OK && adapted != NULL);

    CHECK(METHOD(adapted, 2, ref_fn)(adapted) == 0);
    CHECK(METHOD(surf_buf, 2, ref_fn)(surf_buf) == 0);
    CHECK(METHOD(occ_buf, 2, ref_fn)(occ_buf) == 0);
    CHECK(METHOD(occ_eng, 2, ref_fn)(occ_eng) == 0);
    CHECK(METHOD(ss_buf, 2, ref_fn)(ss_buf) == 0);
    CHECK(METHOD(ldprt, 2, ref_fn)(ldprt) == 0);
    CHECK(METHOD(buf, 2, ref_fn)(buf) == 0);
    CHECK(METHOD(eng, 2, ref_fn)(eng) == 0);

    puts("PASS d3dx");
    return 0;
}
