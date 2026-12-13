// D3DX9 CPU patch evaluation. Guest-owned control buffer and allocation
// device, native mesh objects and generated adjacency. No hardware or draws.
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
    BYTE data[514];
} Resource;
typedef struct {
    float x, y, z, nx, ny, nz, u, v;
} Vertex;
static Resource objects[12];
static UINT live, bad, fail;
static ULONG refs = 1;
static IDirect3DDevice9 device;
static IDirect3DVertexBuffer9 controls;
static BYTE points[50];
static UINT locks, unlocks;

static HRESULT WINAPI desc(IDirect3DVertexBuffer9 *p, D3DVERTEXBUFFER_DESC *out) {
    REJECT(p != &controls || !out);
    *out = (D3DVERTEXBUFFER_DESC){.Type = D3DRTYPE_VERTEXBUFFER, .Size = 48};
    return S_OK;
}
static HRESULT WINAPI read_vb(IDirect3DVertexBuffer9 *p, UINT offset, UINT n, void **out, DWORD flags) {
    REJECT(p != &controls || offset || (n != 36 && n != 48) || flags != D3DLOCK_READONLY || !out ||
           locks != unlocks);
    ++locks;
    *out = points + 1;
    return S_OK;
}
static HRESULT WINAPI end_read(IDirect3DVertexBuffer9 *p) {
    REJECT(p != &controls || locks != unlocks + 1);
    ++unlocks;
    return S_OK;
}
static ULONG WINAPI add(IDirect3DDevice9 *p) {
    REJECT(p != &device);
    return ++refs;
}
static ULONG WINAPI drop(IDirect3DDevice9 *p) {
    REJECT(p != &device || refs < 2);
    return --refs;
}
static HRESULT make(void *table, UINT n, void **out) {
    REJECT(!table || !n || n > 512 || !out);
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
    REJECT(p != &device || usage || fvf != FVF || pool != D3DPOOL_MANAGED || s);
    return make(&vt, n, (void **)out);
}
static HRESULT WINAPI ib(IDirect3DDevice9 *p, UINT n, DWORD usage, D3DFORMAT fmt, D3DPOOL pool,
                         IDirect3DIndexBuffer9 **out, HANDLE *s) {
    static IDirect3DIndexBuffer9Vtbl vt = {
        .AddRef = i_add, .Release = i_drop, .Lock = i_lock, .Unlock = i_unlock};
    REJECT(p != &device || usage || fmt != D3DFMT_INDEX16 || pool != D3DPOOL_MANAGED || s);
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
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    GET(D3DXCreateMeshFVF);
    GET(D3DXTessellateNPatches);
    GET(D3DXTessellateRectPatch);
    GET(D3DXTessellateTriPatch);
    IDirect3DDevice9Vtbl dt = {.AddRef = add,
                               .Release = drop,
                               .CreateVertexDeclaration = declaration,
                               .CreateVertexBuffer = vb,
                               .CreateIndexBuffer = ib};
    IDirect3DVertexBuffer9Vtbl vt = {.GetDesc = desc, .Lock = read_vb, .Unlock = end_read};
    device.lpVtbl = &dt;
    controls.lpVtbl = &vt;
    const float grid[][3] = {{0, 0, 0}, {1, 0, 0}, {0, 1, 0}, {1, 1, 0}};
    memcpy(points + 1, grid, sizeof grid);
    D3DVERTEXELEMENT9 decl[] = {{0, 0, D3DDECLTYPE_FLOAT3, D3DDECLMETHOD_DEFAULT, D3DDECLUSAGE_POSITION, 0},
                                {0, 0, D3DDECLTYPE_FLOAT3, D3DDECLMETHOD_CROSSUV, D3DDECLUSAGE_NORMAL, 0},
                                {0, 0, D3DDECLTYPE_UNUSED, D3DDECLMETHOD_UV, D3DDECLUSAGE_TEXCOORD, 0},
                                D3DDECL_END()};
    D3DRECTPATCH_INFO rect = {0, 0, 2, 2, 2, D3DBASIS_BEZIER, D3DDEGREE_LINEAR};
    D3DTRIPATCH_INFO tri = {0, 3, D3DBASIS_BEZIER, D3DDEGREE_LINEAR};
    float one[] = {1, 1, 1, 1}, two[] = {2, 2, 2};
    ID3DXMesh *mesh = NULL, *out = NULL;
    ID3DXBuffer *links = NULL;
    CHECK(pD3DXCreateMeshFVF(2, 4, D3DXMESH_MANAGED, FVF, &device, &mesh) == S_OK);
    CHECK(pD3DXTessellateRectPatch(&controls, one, decl, &rect, mesh) == S_OK);
    CHECK(!verify(mesh, 4, 2));
    DWORD *ids = NULL;
    CHECK(mesh->lpVtbl->LockAttributeBuffer(mesh, 0, &ids) == S_OK && ids);
    ids[0] = 11;
    ids[1] = 17;
    CHECK(mesh->lpVtbl->UnlockAttributeBuffer(mesh) == S_OK);
    DWORD adjacency[] = {~0u, 1, ~0u, ~0u, ~0u, 0};
    CHECK(pD3DXTessellateNPatches(mesh, adjacency, 2.f, TRUE, &out, &links) == S_OK);
    CHECK(!verify(out, 9, 8));
    CHECK(out->lpVtbl->LockAttributeBuffer(out, D3DLOCK_READONLY, &ids) == S_OK && ids);
    for (UINT k = 0; k < 8; k++)
        CHECK(ids[k] == (k < 4 ? 11 : 17));
    CHECK(out->lpVtbl->UnlockAttributeBuffer(out) == S_OK);
    CHECK(links && ID3DXBuffer_GetBufferSize(links) == 96);
    DWORD neighbors[24];
    memcpy(neighbors, ID3DXBuffer_GetBufferPointer(links), sizeof neighbors);
    UINT edges = 0;
    for (UINT k = 0; k < 24; k++) {
        if (neighbors[k] == ~0u) {
            ++edges;
            continue;
        }
        UINT j = neighbors[k] * 3;
        CHECK(j < 24 && (neighbors[j] == k / 3 || neighbors[j + 1] == k / 3 || neighbors[j + 2] == k / 3));
    }
    CHECK(edges == 8 && !ID3DXBuffer_Release(links) && !out->lpVtbl->Release(out));
    fail = 1;
    CHECK(pD3DXTessellateNPatches(mesh, adjacency, 2.f, FALSE, &out, &links) == E_FAIL);
    CHECK(!out && !links && live == 3 && refs == 2);
    fail = 0;
    CHECK(pD3DXTessellateNPatches(mesh, NULL, 1.5f, FALSE, &out, &links) == D3DERR_INVALIDCALL);
    CHECK(!out && !links && !mesh->lpVtbl->Release(mesh));
    CHECK(pD3DXCreateMeshFVF(4, 6, D3DXMESH_MANAGED, FVF, &device, &mesh) == S_OK);
    CHECK(pD3DXTessellateTriPatch(&controls, two, decl, &tri, mesh) == S_OK);
    CHECK(!verify(mesh, 6, 4));
    tri.NumVertices = 4;
    CHECK(pD3DXTessellateTriPatch(&controls, two, decl, &tri, mesh) == D3DERR_INVALIDCALL);
    CHECK(!mesh->lpVtbl->Release(mesh));
    CHECK(!bad && live == 0 && refs == 1 && locks == 2 && unlocks == 2 && !points[0] && !points[49]);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_tessellate");
    return 0;
}
