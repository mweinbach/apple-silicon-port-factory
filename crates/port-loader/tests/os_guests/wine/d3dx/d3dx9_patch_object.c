// Patch mesh factories and all 26 ID3DXPatchMesh COM slots through a CPU-only guest device.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>

#define GET(sym)                                                 \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(lib, #sym); \
    CHECK(p##sym)
#define REJECT(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
#define FVF (D3DFVF_XYZ | D3DFVF_NORMAL | D3DFVF_TEX1)
_Static_assert(sizeof(D3DRECTPATCH_INFO) == 28, "rectangle ABI");
_Static_assert(sizeof(D3DTRIPATCH_INFO) == 16, "triangle ABI");
_Static_assert(offsetof(IDirect3DVertexBuffer9Vtbl, GetDesc) == 13 * 8, "VB descriptor");

typedef struct {
    void *table;
    ULONG refs;
    UINT bytes;
    BOOL locked;
    BYTE data[1026];
} Resource;
typedef struct {
    float x, y, z, nx, ny, nz, u, v;
} Vertex;
static Resource objects[12];
static UINT live, bad, fail;
static ULONG refs = 1;
static IDirect3DDevice9 device;
static ULONG WINAPI add(IDirect3DDevice9 *p) {
    REJECT(p != &device);
    return ++refs;
}
static ULONG WINAPI drop(IDirect3DDevice9 *p) {
    REJECT(p != &device || refs < 2);
    return --refs;
}
static HRESULT make(void *table, UINT n, void **out) {
    REJECT(!table || !n || n > 1024 || !out);
    for (UINT i = 0; i < 12; i++)
        if (!objects[i].refs) {
            Resource *r = objects + i;
            *r = (Resource){.table = table, .refs = 1, .bytes = n};
            memset(r->data, 0xa5, sizeof r->data);
            *out = r;
            ++live;
            return S_OK;
        }
    return E_OUTOFMEMORY;
}
#define REF(T, f)                                                        \
    static ULONG WINAPI f##_add(T *p) {                                  \
        Resource *r = (Resource *)p;                                     \
        REJECT(!r || !r->refs);                                          \
        return ++r->refs;                                                \
    }                                                                    \
    static ULONG WINAPI f##_drop(T *p) {                                 \
        Resource *r = (Resource *)p;                                     \
        REJECT(!r || !r->refs || r->locked);                             \
        if (!--r->refs) {                                                \
            REJECT(r->data[0] != 0xa5 || r->data[r->bytes + 1] != 0xa5); \
            --live;                                                      \
        }                                                                \
        return r->refs;                                                  \
    }
#define LOCK(T, f)                                                                                     \
    static HRESULT WINAPI f##_lock(T *p, UINT o, UINT n, void **out, DWORD flags) {                    \
        Resource *r = (Resource *)p;                                                                   \
        REJECT(!r || !r->refs || r->locked || o || n || !out || (flags && flags != D3DLOCK_READONLY)); \
        r->locked = TRUE;                                                                              \
        *out = r->data + 1;                                                                            \
        return S_OK;                                                                                   \
    }                                                                                                  \
    static HRESULT WINAPI f##_unlock(T *p) {                                                           \
        Resource *r = (Resource *)p;                                                                   \
        REJECT(!r || !r->locked);                                                                      \
        r->locked = FALSE;                                                                             \
        return S_OK;                                                                                   \
    }
REF(IDirect3DVertexDeclaration9, d)
REF(IDirect3DVertexBuffer9, v)
REF(IDirect3DIndexBuffer9, i)
LOCK(IDirect3DVertexBuffer9, v)
LOCK(IDirect3DIndexBuffer9, i)
static HRESULT WINAPI declaration(IDirect3DDevice9 *p, const D3DVERTEXELEMENT9 *e,
                                  IDirect3DVertexDeclaration9 **out) {
    static IDirect3DVertexDeclaration9Vtbl vt = {.AddRef = d_add, .Release = d_drop};
    REJECT(p != &device || !e || e[1].Usage != D3DDECLUSAGE_NORMAL || e[2].Offset != 24 ||
           e[3].Stream != 255);
    return make(&vt, 1, (void **)out);
}
static HRESULT WINAPI vb(IDirect3DDevice9 *p, UINT n, DWORD usage, DWORD fvf, D3DPOOL pool,
                         IDirect3DVertexBuffer9 **out, HANDLE *s) {
    static IDirect3DVertexBuffer9Vtbl vt = {
        .AddRef = v_add, .Release = v_drop, .Lock = v_lock, .Unlock = v_unlock};
    REJECT(p != &device || usage || (fvf != FVF && fvf != D3DFVF_XYZ) || pool != D3DPOOL_SYSTEMMEM || s);
    return make(&vt, n, (void **)out);
}
static HRESULT WINAPI ib(IDirect3DDevice9 *p, UINT n, DWORD usage, D3DFORMAT fmt, D3DPOOL pool,
                         IDirect3DIndexBuffer9 **out, HANDLE *s) {
    static IDirect3DIndexBuffer9Vtbl vt = {
        .AddRef = i_add, .Release = i_drop, .Lock = i_lock, .Unlock = i_unlock};
    REJECT(p != &device || usage || fmt != D3DFMT_INDEX16 || pool != D3DPOOL_SYSTEMMEM || s);
    return fail ? E_FAIL : make(&vt, n, (void **)out);
}
static int verify(ID3DXMesh *m, UINT count, UINT faces) {
    CHECK(m && m->lpVtbl->GetNumVertices(m) == count && m->lpVtbl->GetNumFaces(m) == faces);
    void *data = NULL;
    CHECK(m->lpVtbl->LockVertexBuffer(m, D3DLOCK_READONLY, &data) == S_OK && data);
    for (UINT k = 0; k < count; k++) {
        Vertex v;
        memcpy(&v, (BYTE *)data + sizeof v * k, sizeof v);
        CHECK(v.x == v.u && v.y == v.v && v.z == 0 && v.nx == 0 && v.ny == 0 && v.nz == 1);
        CHECK(v.u >= 0 && v.u <= 1 && v.v >= 0 && v.v <= 1);
    }
    CHECK(m->lpVtbl->UnlockVertexBuffer(m) == S_OK);
    CHECK(m->lpVtbl->LockIndexBuffer(m, D3DLOCK_READONLY, &data) == S_OK && data);
    for (UINT k = 0; k < faces; k++) {
        WORD t[3];
        memcpy(t, (BYTE *)data + 6 * k, sizeof t);
        CHECK(t[0] < count && t[1] < count && t[2] < count && t[0] != t[1] && t[1] != t[2] && t[2] != t[0]);
    }
    CHECK(m->lpVtbl->UnlockIndexBuffer(m) == S_OK);
    return 0;
}
typedef HRESULT(WINAPI *CreateNPatchMesh)(ID3DXMesh *, ID3DXPatchMesh **);
_Static_assert(sizeof(ID3DXPatchMeshVtbl) == 26 * 8, "patch slots");
_Static_assert(offsetof(ID3DXPatchMeshVtbl, GetTessSize) == 18 * 8, "tess size");
_Static_assert(offsetof(ID3DXPatchMeshVtbl, Tessellate) == 24 * 8, "uniform");
_Static_assert(sizeof(D3DXPATCHINFO) == 12, "patch info");
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    GET(D3DXCreateMeshFVF);
    GET(D3DXCreatePatchMesh);
    GET(D3DXValidPatchMesh);
    CreateNPatchMesh create_n = (void *)GetProcAddress(lib, "D3DXCreateNPatchMesh");
    CHECK(create_n);
    IDirect3DDevice9Vtbl dt = {.AddRef = add,
                               .Release = drop,
                               .CreateVertexDeclaration = declaration,
                               .CreateVertexBuffer = vb,
                               .CreateIndexBuffer = ib};
    device.lpVtbl = &dt;
    const D3DVERTEXELEMENT9 decl[] = {
        {0, 0, D3DDECLTYPE_FLOAT3, D3DDECLMETHOD_DEFAULT, D3DDECLUSAGE_POSITION, 0},
        {0, 0, D3DDECLTYPE_FLOAT3, D3DDECLMETHOD_CROSSUV, D3DDECLUSAGE_NORMAL, 0},
        {0, 0, D3DDECLTYPE_UNUSED, D3DDECLMETHOD_UV, D3DDECLUSAGE_TEXCOORD, 0},
        D3DDECL_END()};
    const D3DXPATCHINFO info = {D3DXPATCHMESH_TRI, D3DDEGREE_QUADRATIC, D3DBASIS_BEZIER};
    ID3DXPatchMesh *patch = NULL, *clone = NULL;
    fail = 1;
    CHECK(pD3DXCreatePatchMesh(&info, 1, 6, 0, decl, &device, &patch) == E_FAIL && !patch && refs == 1 &&
          !live);
    fail = 0;
    CHECK(pD3DXCreatePatchMesh(&info, 1, 6, 0, decl, &device, &patch) == S_OK && patch && refs == 2 &&
          live == 2);
    ID3DXPatchMeshVtbl *vt = patch->lpVtbl;
    const GUID iid = {0x3ce6cc22, 0xdbf2, 0x44f4, {0x89, 0x4d, 0xf9, 0xc3, 0x4a, 0x33, 0x71, 0x39}};
    void *other = NULL;
    CHECK(vt->QueryInterface(patch, &iid, &other) == S_OK && other == patch);
    CHECK(vt->AddRef(patch) == 3 && vt->Release(patch) == 2 && vt->Release(patch) == 1);
    CHECK(vt->GetNumPatches(patch) == 1 && vt->GetControlVerticesPerPatch(patch) == 6);
    CHECK(vt->GetNumVertices(patch) == 6 && vt->GetOptions(patch) == D3DXPATCHMESH_TRI);
    IDirect3DDevice9 *dev = NULL;
    IDirect3DIndexBuffer9 *indices = NULL;
    IDirect3DVertexBuffer9 *vertices = NULL;
    CHECK(vt->GetDevice(patch, &dev) == S_OK && dev == &device && dev->lpVtbl->Release(dev) == 2);
    CHECK(vt->GetVertexBuffer(patch, &vertices) == S_OK && vertices &&
          vertices->lpVtbl->Release(vertices) == 1);
    CHECK(vt->GetIndexBuffer(patch, &indices) == S_OK && indices && indices->lpVtbl->Release(indices) == 1);
    D3DXPATCHINFO read_info = {0};
    CHECK(vt->GetPatchInfo(patch, &read_info) == S_OK && !memcmp(&read_info, &info, sizeof info));
    D3DVERTEXELEMENT9 read_decl[65] = {0};
    CHECK(vt->GetDeclaration(patch, read_decl) == S_OK && !memcmp(read_decl, decl, sizeof decl));
    void *data = NULL;
    const float points[][3] = {{0, 0, 0}, {.5f, 0, 0}, {0, .5f, 0}, {1, 0, 0}, {.5f, .5f, 0}, {0, 1, 0}};
    const WORD idx[] = {0, 1, 2, 3, 4, 5};
    CHECK(vt->LockVertexBuffer(patch, 0, &data) == S_OK && data);
    memcpy(data, points, sizeof points);
    CHECK(vt->GenerateAdjacency(patch, 0.f) == D3DERR_INVALIDCALL);
    CHECK(vt->UnlockVertexBuffer(patch) == S_OK);
    CHECK(vt->LockIndexBuffer(patch, 0, &data) == S_OK && data);
    memcpy(data, idx, sizeof idx);
    CHECK(vt->UnlockIndexBuffer(patch) == S_OK);
    DWORD *attrs = NULL;
    CHECK(vt->LockAttributeBuffer(patch, 0, &attrs) == S_OK && attrs);
    *attrs = 7;
    CHECK(vt->UnlockAttributeBuffer(patch) == S_OK);
    DWORD bad_v = 1, bad_p = 1;
    CHECK(pD3DXValidPatchMesh(patch, &bad_v, &bad_p, NULL) == S_OK && !bad_v && !bad_p);
    CHECK(vt->GenerateAdjacency(patch, 0.f) == S_OK);
    CHECK(vt->Optimize(patch, 0) == S_OK);
    CHECK(vt->CloneMesh(patch, D3DXMESH_SYSTEMMEM, decl, &clone) == S_OK && clone && live == 4);
    CHECK(!vt->Release(patch) && live == 2);
    DWORD nf = 99, nv = 99;
    CHECK(vt->GetTessSize(clone, 1.5f, 0, &nf, &nv) == D3DERR_INVALIDCALL && nf == 99 && nv == 99);
    CHECK(vt->GetTessSize(clone, 1.f, 0, &nf, &nv) == S_OK && nf == 4 && nv == 6);
    ID3DXMesh *mesh = NULL;
    CHECK(pD3DXCreateMeshFVF(nf, nv, D3DXMESH_SYSTEMMEM, FVF, &device, &mesh) == S_OK);
    CHECK(vt->Tessellate(clone, 1.f, mesh) == S_OK && !verify(mesh, nv, nf));
    CHECK(mesh->lpVtbl->LockAttributeBuffer(mesh, D3DLOCK_READONLY, &attrs) == S_OK);
    for (UINT i = 0; i < nf; i++)
        CHECK(attrs[i] == 7);
    CHECK(mesh->lpVtbl->UnlockAttributeBuffer(mesh) == S_OK);
    D3DXVECTOR4 z = {0, 0, 0, 1};
    CHECK(vt->TessellateAdaptive(clone, &z, 1, 1, mesh) == S_OK && !verify(mesh, nv, nf));
    CHECK(!vt->Release(clone));
    CHECK(create_n(mesh, &patch) == S_OK && patch);
    CHECK(!mesh->lpVtbl->Release(mesh));
    CHECK(vt->GetNumPatches(patch) == 4 && vt->GetControlVerticesPerPatch(patch) == 3);
    CHECK(vt->GetOptions(patch) == D3DXPATCHMESH_NPATCH);
    CHECK(vt->SetDisplaceParam(patch, NULL, D3DTEXF_LINEAR, D3DTEXF_LINEAR, D3DTEXF_NONE, D3DTADDRESS_CLAMP,
                               9) == S_OK);
    IDirect3DBaseTexture9 *texture = (void *)1;
    D3DTEXTUREFILTERTYPE minf, magf, mipf;
    D3DTEXTUREADDRESS wrap;
    DWORD bias = 0;
    CHECK(vt->GetDisplaceParam(patch, &texture, &minf, &magf, &mipf, &wrap, &bias) == S_OK);
    CHECK(!texture && minf == D3DTEXF_LINEAR && magf == minf && mipf == D3DTEXF_NONE &&
          wrap == D3DTADDRESS_CLAMP && bias == 9);
    CHECK(vt->GetTessSize(patch, 1.f, 1, &nf, &nv) == S_OK && nf == 16 && nv == 24);
    CHECK(pD3DXCreateMeshFVF(nf, nv, D3DXMESH_SYSTEMMEM, FVF, &device, &mesh) == S_OK);
    CHECK(vt->Tessellate(patch, 1.f, mesh) == S_OK && !verify(mesh, nv, nf));
    CHECK(!mesh->lpVtbl->Release(mesh) && !vt->Release(patch));
    CHECK(!bad && !live && refs == 1);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_patch_object");
    return 0;
}
