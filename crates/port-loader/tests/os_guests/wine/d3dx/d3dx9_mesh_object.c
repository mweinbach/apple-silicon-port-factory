#define PROBE_CLEAN_MESH 1
// ID3DXMesh and ID3DXSkinInfo use only these guest-owned COM objects.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>
_Static_assert(sizeof(ID3DXMeshVtbl) == 29 * 8, "ID3DXMesh slots");
_Static_assert(offsetof(ID3DXSkinInfoVtbl, ConvertToBlendedMesh) == 25 * 8, "Convert slot");
_Static_assert(offsetof(ID3DXSkinInfoVtbl, ConvertToIndexedBlendedMesh) == 26 * 8, "Indexed slot");
_Static_assert(sizeof(D3DXBONECOMBINATION) == 32 && offsetof(D3DXBONECOMBINATION, BoneId) == 24,
               "Combination ABI");
#define BIND(sym)                                                  \
    __typeof__(&sym) fn_##sym = (void *)GetProcAddress(lib, #sym); \
    CHECK(fn_##sym)
#define REJECT(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
static int bad, fail, live, draws, binds;
static ULONG refs = 1;
static IDirect3DDevice9 device;
static ID3DXMesh *reentry;
static ID3DXSkinInfo *skin;
typedef struct Buffer {
    void *vtbl;
    UINT kind, refs, len;
    BOOL locked;
    BYTE bytes[1026];
} Buffer;
static Buffer objects[16];
static HRESULT allocate(UINT kind, UINT bytes, void *vtbl, void **out) {
    REJECT(!out || !vtbl || !bytes || bytes > 1024);
    if (fail == (int)kind)
        return E_FAIL;
    for (UINT i = 0; i < 16; i++) {
        Buffer *b = &objects[i];
        if (b->refs)
            continue;
        b->vtbl = vtbl;
        b->refs = 1;
        b->kind = kind;
        b->len = bytes;
        b->locked = FALSE;
        memset(b->bytes, 0x77, sizeof b->bytes);
        live++;
        *out = b;
        return S_OK;
    }
    return E_OUTOFMEMORY;
}
static ULONG WINAPI device_add(IDirect3DDevice9 *self) {
    REJECT(self != &device);
    return ++refs;
}
static ULONG WINAPI device_drop(IDirect3DDevice9 *self) {
    REJECT(self != &device || refs < 2);
    return --refs;
}
#define RESOURCE(T, prefix, k)                                                        \
    static ULONG WINAPI prefix##_add(T *p) {                                          \
        Buffer *b = (Buffer *)p;                                                      \
        REJECT(!b || b->kind != (k) || !b->refs);                                     \
        return ++b->refs;                                                             \
    }                                                                                 \
    static ULONG WINAPI prefix##_drop(T *p) {                                         \
        Buffer *b = (Buffer *)p;                                                      \
        REJECT(!b || b->kind != (k) || !b->refs);                                     \
        if (!--b->refs) {                                                             \
            REJECT(b->locked || b->bytes[0] != 0x77 || b->bytes[1 + b->len] != 0x77); \
            live--;                                                                   \
        }                                                                             \
        return b->refs;                                                               \
    }
RESOURCE(IDirect3DVertexBuffer9, vb, 26)
RESOURCE(IDirect3DIndexBuffer9, ib, 27)
RESOURCE(IDirect3DVertexDeclaration9, decl, 86)
static HRESULT begin(Buffer *b, UINT kind, UINT offset, UINT size, void **out, DWORD flags) {
    REJECT(!b || b->kind != kind || !b->refs || b->locked || offset || size || !out ||
           (flags && flags != D3DLOCK_READONLY));
    if (fail == 11)
        return E_FAIL;
    if (reentry && kind == 26) {
        ID3DXMesh *m = reentry;
        reentry = NULL;
        REJECT(m->lpVtbl->UnlockVertexBuffer(m) != D3DERR_INVALIDCALL);
        void *ignored = NULL;
        REJECT(m->lpVtbl->LockVertexBuffer(m, 0, &ignored) != D3DERR_INVALIDCALL);
    }
    if (skin)
        REJECT(skin->lpVtbl->GetNumBones(skin) != 4);
    b->locked = TRUE;
    *out = b->bytes + 1;
    return S_OK;
}
static HRESULT finish(Buffer *b, UINT kind) {
    REJECT(!b || b->kind != kind || !b->refs || !b->locked);
    b->locked = FALSE;
    return fail == 12 ? E_FAIL : S_OK;
}
#define LOCK(T, prefix, k)                                                           \
    static HRESULT WINAPI prefix##_lock(T *p, UINT o, UINT n, void **out, DWORD f) { \
        return begin((Buffer *)p, k, o, n, out, f);                                  \
    }                                                                                \
    static HRESULT WINAPI prefix##_unlock(T *p) {                                    \
        return finish((Buffer *)p, k);                                               \
    }
LOCK(IDirect3DVertexBuffer9, vb, 26)
LOCK(IDirect3DIndexBuffer9, ib, 27)
static HRESULT WINAPI declaration(IDirect3DDevice9 *d, const D3DVERTEXELEMENT9 *e,
                                  IDirect3DVertexDeclaration9 **out) {
    static IDirect3DVertexDeclaration9Vtbl v = {.AddRef = decl_add, .Release = decl_drop};
    REJECT(d != &device || !e || e[0].Type != D3DDECLTYPE_FLOAT3 || e[0].Usage != D3DDECLUSAGE_POSITION);
    return allocate(86, 1, &v, (void **)out);
}
static HRESULT WINAPI create_vb(IDirect3DDevice9 *d, UINT len, DWORD usage, DWORD fvf, D3DPOOL pool,
                                IDirect3DVertexBuffer9 **out, HANDLE *shared) {
    static IDirect3DVertexBuffer9Vtbl v = {
        .AddRef = vb_add, .Release = vb_drop, .Lock = vb_lock, .Unlock = vb_unlock};
    REJECT(d != &device || usage || !fvf || pool != D3DPOOL_MANAGED || shared);
    return allocate(26, len, &v, (void **)out);
}
static HRESULT WINAPI create_ib(IDirect3DDevice9 *d, UINT len, DWORD usage, D3DFORMAT format, D3DPOOL pool,
                                IDirect3DIndexBuffer9 **out, HANDLE *shared) {
    static IDirect3DIndexBuffer9Vtbl v = {
        .AddRef = ib_add, .Release = ib_drop, .Lock = ib_lock, .Unlock = ib_unlock};
    REJECT(d != &device || usage || (format != D3DFMT_INDEX16 && format != D3DFMT_INDEX32) ||
           pool != D3DPOOL_MANAGED || shared);
    return allocate(27, len, &v, (void **)out);
}
static HRESULT WINAPI set_decl(IDirect3DDevice9 *d, IDirect3DVertexDeclaration9 *p) {
    REJECT(d != &device || !p || ((Buffer *)p)->kind != 86);
    binds = 1;
    return S_OK;
}
static HRESULT WINAPI set_stream(IDirect3DDevice9 *d, UINT stream, IDirect3DVertexBuffer9 *p, UINT offset,
                                 UINT stride) {
    REJECT(d != &device || binds != 1 || stream || offset || stride != 20 || !p || ((Buffer *)p)->kind != 26);
    binds++;
    return S_OK;
}
static HRESULT WINAPI set_indices(IDirect3DDevice9 *d, IDirect3DIndexBuffer9 *p) {
    REJECT(d != &device || binds != 2 || !p || ((Buffer *)p)->kind != 27);
    binds++;
    return S_OK;
}
static HRESULT WINAPI draw(IDirect3DDevice9 *d, D3DPRIMITIVETYPE mode, INT base, UINT min, UINT vertices,
                           UINT first, UINT n) {
    REJECT(d != &device || binds != 3 || mode != D3DPT_TRIANGLELIST || base || min || vertices != 4 ||
           first != 3 || n != 1);
    draws++;
    return fail == 82 ? E_FAIL : S_OK;
}
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXCreateMesh);
    BIND(D3DXCreateMeshFVF);
    BIND(D3DXCreateSkinInfoFVF);
    BIND(D3DXCreateSkinInfoFromBlendedMesh);
    static IDirect3DDevice9Vtbl vtbl = {.AddRef = device_add,
                                        .Release = device_drop,
                                        .CreateVertexDeclaration = declaration,
                                        .CreateVertexBuffer = create_vb,
                                        .CreateIndexBuffer = create_ib,
                                        .SetVertexDeclaration = set_decl,
                                        .SetStreamSource = set_stream,
                                        .SetIndices = set_indices,
                                        .DrawIndexedPrimitive = draw};
    device.lpVtbl = &vtbl;
    ID3DXMesh *mesh = NULL, *other = NULL;
    CHECK(fn_D3DXCreateMeshFVF(2, 4, D3DXMESH_MANAGED, 0x102, (IDirect3DDevice9 *)(uintptr_t)1, &mesh) ==
          D3DERR_INVALIDCALL);
    fail = 27;
    CHECK(fn_D3DXCreateMeshFVF(2, 4, D3DXMESH_MANAGED, 0x102, &device, &mesh) == E_FAIL && !mesh &&
          live == 0 && refs == 1 && !bad);
    fail = 0;
    CHECK(fn_D3DXCreateMeshFVF(2, 4, D3DXMESH_MANAGED, 0x102, &device, &mesh) == S_OK && mesh && live == 3 &&
          refs == 2 && !bad);
    ID3DXMeshVtbl *m = mesh->lpVtbl;
    CHECK(m->GetNumFaces(mesh) == 2 && m->GetNumVertices(mesh) == 4 && m->GetNumBytesPerVertex(mesh) == 20);
    D3DVERTEXELEMENT9 elements[65] = {0};
    CHECK(m->GetDeclaration(mesh, elements) == S_OK && elements[2].Stream == 0xff);
    CHECK(fn_D3DXCreateMesh(2, 4, D3DXMESH_MANAGED, elements, &device, &other) == S_OK && other &&
          live == 6 && refs == 3);
    CHECK(other->lpVtbl->Release(other) == 0 && live == 3 && refs == 2);
    other = NULL;
    float verts[][5] = {{0, 0, 0, 0, .5f}, {1, 0, 0, 1, .5f}, {0, 1, 0, 0, 1}, {1, 1, 0, 1, 1}};
    WORD indices[] = {0, 1, 2, 1, 3, 2};
    DWORD attrs[] = {8, 9};
    void *data = NULL;
    DWORD *attributes = NULL;
    reentry = mesh;
    CHECK(m->LockVertexBuffer(mesh, 0, &data) == S_OK && data && !reentry && !bad);
    CHECK(m->DrawSubset(mesh, 9) == D3DERR_INVALIDCALL);
    memcpy(data, verts, sizeof verts);
    CHECK(m->UnlockVertexBuffer(mesh) == S_OK);
    CHECK(m->LockIndexBuffer(mesh, 0, &data) == S_OK && data);
    memcpy(data, indices, sizeof indices);
    CHECK(m->UnlockIndexBuffer(mesh) == S_OK);
    CHECK(m->LockAttributeBuffer(mesh, 0, &attributes) == S_OK && attributes);
    memcpy(attributes, attrs, sizeof attrs);
    CHECK(m->UnlockAttributeBuffer(mesh) == S_OK);
    CHECK(m->DrawSubset(mesh, 9) == S_OK && draws == 1 && !bad);
    fail = 82;
    CHECK(m->DrawSubset(mesh, 9) == E_FAIL && draws == 2 && !bad);
    fail = 0;
    CHECK(m->CloneMeshFVF(mesh, D3DXMESH_MANAGED | D3DXMESH_32BIT, 0x102, &device, &other) == S_OK);
    CHECK(other && other->lpVtbl->GetNumBytesPerVertex(other) == 20);
    CHECK(other->lpVtbl->LockIndexBuffer(other, D3DLOCK_READONLY, &data) == S_OK);
    DWORD wide[] = {0, 1, 2, 1, 3, 2};
    CHECK(!memcmp(data, wide, sizeof wide));
    CHECK(other->lpVtbl->UnlockIndexBuffer(other) == S_OK);
    CHECK(other->lpVtbl->Release(other) == 0 && !bad);
    other = NULL;
    DWORD face_map[2] = {9, 9};
    CHECK(m->Optimize(mesh, D3DXMESHOPT_ATTRSORT | D3DXMESHOPT_IGNOREVERTS, NULL, NULL, face_map, NULL,
                      &other) == S_OK);
    CHECK(other && face_map[0] == 0 && face_map[1] == 1);
    D3DXATTRIBUTERANGE ranges[2] = {{0}};
    DWORD count = 1;
    CHECK(other->lpVtbl->GetAttributeTable(other, ranges, &count) == D3DERR_INVALIDCALL && count == 2 &&
          !ranges[0].AttribId);
    CHECK(other->lpVtbl->GetAttributeTable(other, ranges, &count) == S_OK && ranges[0].AttribId == 8 &&
          ranges[1].AttribId == 9);
    CHECK(other->lpVtbl->Release(other) == 0 && !bad);
    other = NULL;
#ifdef PROBE_CLEAN_MESH
    BIND(D3DXCleanMesh);
    DWORD neighbors[] = {~0u, 1, ~0u, ~0u, ~0u, 0};
    ID3DXBuffer *warnings = NULL;
    CHECK(fn_D3DXCleanMesh(D3DXCLEAN_SIMPLIFICATION, mesh, neighbors, &other, neighbors, &warnings) == S_OK);
    CHECK(other == mesh && !warnings && m->Release(other) == 1);
    other = NULL;
    memset(neighbors, 0xff, sizeof neighbors);
    CHECK(fn_D3DXCleanMesh(D3DXCLEAN_SIMPLIFICATION, mesh, neighbors, &other, neighbors, &warnings) == S_OK);
    CHECK(other && other != mesh && warnings && warnings->lpVtbl->GetBufferSize(warnings) > 1);
    CHECK(other->lpVtbl->GetNumVertices(other) == 6 && m->GetNumVertices(mesh) == 4);
    CHECK(other->lpVtbl->Release(other) == 0 && warnings->lpVtbl->Release(warnings) == 0);
    CHECK(!bad && live == 3 && refs == 2);
    other = NULL;
#endif
    CHECK(fn_D3DXCreateSkinInfoFVF(4, 0x102, 4, &skin) == S_OK && skin);
    ID3DXSkinInfoVtbl *s = skin->lpVtbl;
    DWORD va[] = {0, 1}, vb[] = {1, 2}, vc = 3;
    float wa[] = {1, .25f}, wb[] = {.75f, 1}, wc = 1;
    CHECK(s->SetBoneInfluence(skin, 0, 2, va, wa) == S_OK && s->SetBoneInfluence(skin, 1, 2, vb, wb) == S_OK);
    CHECK(s->SetBoneInfluence(skin, 3, 1, &vc, &wc) == S_OK);
    DWORD max = 42;
    ID3DXBuffer *table = NULL, *map = NULL;
    CHECK(s->ConvertToIndexedBlendedMesh(skin, mesh, 0, 2, NULL, NULL, NULL, NULL, &max, &count, &table,
                                         &other) == D3DERR_INVALIDCALL);
    CHECK(!other && !table && max == 42);
    fail = 27;
    CHECK(s->ConvertToBlendedMesh(skin, mesh, 0, NULL, NULL, NULL, NULL, &max, &count, &table, &other) ==
          E_FAIL);
    CHECK(!other && !table && max == 42 && live == 3 && refs == 2);
    fail = 0;
    for (UINT indexed = 0; indexed < 2; indexed++) {
        DWORD adj[] = {~0u, 1, ~0u, ~0u, ~0u, 0};
        BYTE bytes[10] = {0x45};
        ID3DXMesh **out = (ID3DXMesh **)(bytes + 1);
        HRESULT hr = indexed ? s->ConvertToIndexedBlendedMesh(skin, mesh, D3DXMESH_MANAGED, 4, adj, adj,
                                                              face_map, &map, &max, &count, &table, out)
                             : s->ConvertToBlendedMesh(skin, mesh, D3DXMESH_MANAGED, adj, adj, face_map, &map,
                                                       &max, &count, &table, out);
        CHECK(hr == S_OK && !bad && bytes[0] == 0x45 && !bytes[9]);
        memcpy(&other, bytes + 1, sizeof other);
        CHECK(other && table && map && count == 2 && max == (indexed ? 2u : 3u) && adj[1] == 1 &&
              adj[5] == 0);
        CHECK(other->lpVtbl->GetFVF(other) == (indexed ? 0x1108u : 0x108u));
        CHECK(other->lpVtbl->GetNumBytesPerVertex(other) == 28 && other->lpVtbl->GetNumVertices(other) == 6);
        CHECK(other->lpVtbl->LockVertexBuffer(other, D3DLOCK_READONLY, &data) == S_OK);
        float blend = 0;
        memcpy(&blend, (BYTE *)data + 28 + 12, 4);
        CHECK(blend == .25f && !memcmp((BYTE *)data + 28 + 20, &verts[1][3], 8));
        CHECK(other->lpVtbl->UnlockVertexBuffer(other) == S_OK);
        DWORD order[] = {0, 1, 2, 1, 3, 2};
        CHECK(map->lpVtbl->GetBufferSize(map) == sizeof order &&
              !memcmp(map->lpVtbl->GetBufferPointer(map), order, sizeof order));
        DWORD capacity = indexed ? 4u : 3u;
        CHECK(table->lpVtbl->GetBufferSize(table) == 64 + capacity * 8);
        D3DXBONECOMBINATION *c = table->lpVtbl->GetBufferPointer(table);
        CHECK(c[0].AttribId == 8 && c[1].AttribId == 9 && c[1].FaceStart == 1 && c[1].VertexStart == 3);
        CHECK(c[0].BoneId[0] == 0 && c[0].BoneId[1] == 1 && c[0].BoneId[2] == ~0u && c[1].BoneId[2] == 3);
        ID3DXSkinInfo *roundtrip = NULL;
        CHECK(fn_D3DXCreateSkinInfoFromBlendedMesh((ID3DXBaseMesh *)other, capacity, c, &roundtrip) == S_OK &&
              roundtrip);
        CHECK(roundtrip->lpVtbl->GetNumBones(roundtrip) == 4 &&
              roundtrip->lpVtbl->GetNumBoneInfluences(roundtrip, 0) == 3);
        DWORD vertex = 0;
        float weight = 0;
        CHECK(roundtrip->lpVtbl->GetBoneVertexInfluence(roundtrip, 1, 2, &weight, &vertex) == S_OK &&
              weight == .75f && vertex == 3);
        CHECK(roundtrip->lpVtbl->Release(roundtrip) == 0);
        CHECK(other->lpVtbl->Release(other) == 0 && table->lpVtbl->Release(table) == 0 &&
              map->lpVtbl->Release(map) == 0);
        CHECK(!bad && live == 3 && refs == 2);
        table = NULL;
        map = NULL;
        other = NULL;
    }
    CHECK(s->Release(skin) == 0);
    skin = NULL;
    CHECK(m->Release(mesh) == 0 && refs == 1 && !live && !bad);
    CHECK(m->GetNumFaces(mesh) == 0 && m->GetNumVertices(mesh) == 0 && m->Release(mesh) == 0);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_mesh_object");
    return 0;
}
