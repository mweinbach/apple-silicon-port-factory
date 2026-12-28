// CPU-only D3DXSplitMesh/D3DXConcatenateMeshes, including the Win64 ninth
// parameter, native pointers embedded in ID3DXBuffer and late device failure.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#define BIND(s)                                              \
    __typeof__(&s) fn_##s = (void *)GetProcAddress(lib, #s); \
    CHECK(fn_##s)
#define REJECT(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
#define COUNT(a) (sizeof(a) / sizeof((a)[0]))
#define FVF (D3DFVF_XYZ | D3DFVF_NORMAL | D3DFVF_TEX1)
typedef struct {
    void *table;
    ULONG refs;
    UINT size;
    BOOL locked;
    BYTE bytes[258];
} Resource;
static Resource pool[16];
static IDirect3DDevice9 device;
static IDirect3DVertexDeclaration9Vtbl dt;
static IDirect3DVertexBuffer9Vtbl vt;
static IDirect3DIndexBuffer9Vtbl it;
static DWORD bad, device_refs = 1, creates, fail_at;
static ULONG WINAPI device_add(IDirect3DDevice9 *p) {
    REJECT(p != &device);
    return ++device_refs;
}
static ULONG WINAPI device_drop(IDirect3DDevice9 *p) {
    REJECT(p != &device || device_refs < 2);
    return --device_refs;
}
static UINT live(void) {
    UINT count = 0;
    for (UINT i = 0; i < COUNT(pool); i++)
        count += !!pool[i].refs;
    return count;
}
static HRESULT make(void *table, UINT length, void **out) {
    REJECT(!out || length > 256);
    for (UINT i = 0; i < COUNT(pool); i++)
        if (!pool[i].refs) {
            pool[i] = (Resource){.table = table, .refs = 1, .size = length};
            memset(pool[i].bytes, 0xcd, sizeof pool[i].bytes);
            *out = &pool[i];
            return S_OK;
        }
    return E_OUTOFMEMORY;
}
static HRESULT WINAPI create_decl(IDirect3DDevice9 *d, const D3DVERTEXELEMENT9 *e,
                                  IDirect3DVertexDeclaration9 **out) {
    REJECT(d != &device || !e || e[0].Usage != D3DDECLUSAGE_POSITION || e[1].Usage != D3DDECLUSAGE_NORMAL ||
           e[2].Usage != D3DDECLUSAGE_TEXCOORD || e[3].Stream != 255);
    return make(&dt, 0, (void **)out);
}
static HRESULT WINAPI create_vb(IDirect3DDevice9 *d, UINT len, DWORD usage, DWORD fvf, D3DPOOL kind,
                                IDirect3DVertexBuffer9 **out, HANDLE *shared) {
    REJECT(d != &device || !len || len % 32 || usage || fvf != FVF || kind != D3DPOOL_MANAGED || shared);
    return make(&vt, len, (void **)out);
}
static HRESULT WINAPI create_ib(IDirect3DDevice9 *d, UINT len, DWORD usage, D3DFORMAT fmt, D3DPOOL kind,
                                IDirect3DIndexBuffer9 **out, HANDLE *shared) {
    REJECT(d != &device || !len || usage || (fmt != D3DFMT_INDEX16 && fmt != D3DFMT_INDEX32) ||
           kind != D3DPOOL_MANAGED || shared);
    if (++creates == fail_at)
        return E_FAIL;
    return make(&it, len, (void **)out);
}
#define REFS(T, n)                                                                             \
    static ULONG WINAPI n##_add(T *p) {                                                        \
        Resource *r = (void *)p;                                                               \
        REJECT(!r->refs);                                                                      \
        return ++r->refs;                                                                      \
    }                                                                                          \
    static ULONG WINAPI n##_drop(T *p) {                                                       \
        Resource *r = (void *)p;                                                               \
        REJECT(!r->refs || r->locked || r->bytes[0] != 0xcd || r->bytes[r->size + 1] != 0xcd); \
        return --r->refs;                                                                      \
    }
#define BUFFER(T, n)                                                                                   \
    REFS(T, n)                                                                                         \
    static HRESULT WINAPI n##_lock(T *p, UINT start, UINT len, void **out, DWORD flags) {              \
        Resource *r = (void *)p;                                                                       \
        REJECT(start || len || !out || r->locked || !r->refs || (flags && flags != D3DLOCK_READONLY)); \
        *out = r->bytes + 1;                                                                           \
        r->locked = TRUE;                                                                              \
        return S_OK;                                                                                   \
    }                                                                                                  \
    static HRESULT WINAPI n##_unlock(T *p) {                                                           \
        Resource *r = (void *)p;                                                                       \
        REJECT(!r->locked);                                                                            \
        r->locked = FALSE;                                                                             \
        return S_OK;                                                                                   \
    }
REFS(IDirect3DVertexDeclaration9, decl)
BUFFER(IDirect3DVertexBuffer9, vertex)
BUFFER(IDirect3DIndexBuffer9, index)
static BOOL maps(ID3DXBuffer *buffer, const DWORD *expected, UINT n, UINT first) {
    if (buffer->lpVtbl->GetBufferSize(buffer) != 16 + 4 * n)
        return FALSE;
    BYTE *raw = buffer->lpVtbl->GetBufferPointer(buffer);
    DWORD *one, *two;
    memcpy(&one, raw, 8);
    memcpy(&two, raw + 8, 8);
    return (BYTE *)one == raw + 16 && two == one + first && !memcmp(one, expected, 4 * n);
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXCreateMeshFVF);
    BIND(D3DXSplitMesh);
    BIND(D3DXConcatenateMeshes);
    IDirect3DDevice9Vtbl dv = {.AddRef = device_add,
                               .Release = device_drop,
                               .CreateVertexDeclaration = create_decl,
                               .CreateVertexBuffer = create_vb,
                               .CreateIndexBuffer = create_ib};
    dt = (IDirect3DVertexDeclaration9Vtbl){.AddRef = decl_add, .Release = decl_drop};
    vt = (IDirect3DVertexBuffer9Vtbl){
        .AddRef = vertex_add, .Release = vertex_drop, .Lock = vertex_lock, .Unlock = vertex_unlock};
    it = (IDirect3DIndexBuffer9Vtbl){
        .AddRef = index_add, .Release = index_drop, .Lock = index_lock, .Unlock = index_unlock};
    device.lpVtbl = &dv;
    ID3DXMesh *source = NULL;
    DWORD wide = D3DXMESH_MANAGED | D3DXMESH_32BIT;
    CHECK(fn_D3DXCreateMeshFVF(3, 5, wide, FVF, &device, &source) == S_OK);
    CHECK(source && !bad && live() == 3 && device_refs == 2);
    void *raw;
    CHECK(source->lpVtbl->LockVertexBuffer(source, 0, &raw) == S_OK);
    for (UINT i = 0; i < 5; i++) {
        float v[] = {(float)i, 0, 0, 0, 1, 0, .25f, .5f};
        memcpy((BYTE *)raw + 32 * i, v, 32);
    }
    CHECK(source->lpVtbl->UnlockVertexBuffer(source) == S_OK);
    CHECK(source->lpVtbl->LockIndexBuffer(source, 0, &raw) == S_OK);
    const DWORD indices[] = {0, 1, 2, 2, 1, 3, 3, 1, 4}, groups[] = {7, 7, 11};
    memcpy(raw, indices, sizeof indices);
    CHECK(source->lpVtbl->UnlockIndexBuffer(source) == S_OK);
    DWORD *attrs;
    CHECK(source->lpVtbl->LockAttributeBuffer(source, 0, &attrs) == S_OK);
    memcpy(attrs, groups, sizeof groups);
    CHECK(source->lpVtbl->UnlockAttributeBuffer(source) == S_OK);
    const DWORD adjacency[] = {~0u, 1, ~0u, 0, 2, ~0u, 1, ~0u, ~0u};
    BYTE bytes[38];
    memset(bytes, 0xce, sizeof bytes);
    DWORD *count = (DWORD *)(bytes + 1);
    ID3DXBuffer **out = (ID3DXBuffer **)(bytes + 5);
    CHECK(fn_D3DXSplitMesh(source, adjacency, 2, D3DXMESH_MANAGED, count, out, NULL, NULL, NULL) ==
          D3DERR_INVALIDCALL);
    fail_at = 3;
    CHECK(fn_D3DXSplitMesh(source, adjacency, 4, D3DXMESH_MANAGED, count, out, out + 1, out + 2, out + 3) ==
          E_FAIL);
    CHECK(live() == 3 && device_refs == 2 && !bad && bytes[1] == 0xce && bytes[5] == 0xce);
    CHECK(fn_D3DXSplitMesh(source, adjacency, 4, D3DXMESH_MANAGED, count, out, out + 1, out + 2, out + 3) ==
          S_OK);
    DWORD n;
    memcpy(&n, count, 4);
    CHECK(n == 2 && live() == 9 && device_refs == 4 && !bad && bytes[0] == 0xce && bytes[37] == 0xce);
    ID3DXBuffer *buffers[4];
    memcpy(buffers, out, sizeof buffers);
    const DWORD links[] = {~0u, 1, ~0u, 0, ~0u, ~0u, ~0u, ~0u, ~0u}, face_map[] = {0, 1, 2},
                vertex_map[] = {0, 1, 2, 3, 3, 1, 4};
    CHECK(maps(buffers[1], links, 9, 6));
    CHECK(maps(buffers[2], face_map, 3, 2));
    CHECK(maps(buffers[3], vertex_map, 7, 4));
    ID3DXMesh *parts[2];
    CHECK(buffers[0]->lpVtbl->GetBufferSize(buffers[0]) == sizeof parts);
    memcpy(parts, buffers[0]->lpVtbl->GetBufferPointer(buffers[0]), sizeof parts);
    for (UINT i = 0; i < 4; i++)
        CHECK(buffers[i]->lpVtbl->Release(buffers[i]) == 0);
    CHECK(parts[0]->lpVtbl->GetNumVertices(parts[0]) == 4 && parts[1]->lpVtbl->GetNumFaces(parts[1]) == 1);
    CHECK(parts[0]->lpVtbl->GetOptions(parts[0]) == D3DXMESH_MANAGED);
    D3DXMATRIX world[2] = {0}, uv[2] = {0};
    for (UINT i = 0; i < 2; i++)
        for (UINT k = 0; k < 4; k++)
            world[i].m[k][k] = uv[i].m[k][k] = 1;
    world[1].m[3][0] = 10;
    uv[1].m[3][1] = 2;
    ID3DXMesh *joined = NULL;
    CHECK(fn_D3DXConcatenateMeshes(parts, 2, wide, world, uv, NULL, &device, &joined) == S_OK);
    CHECK(joined && joined->lpVtbl->GetNumVertices(joined) == 7 && joined->lpVtbl->GetNumFaces(joined) == 3);
    CHECK(joined->lpVtbl->LockVertexBuffer(joined, D3DLOCK_READONLY, &raw) == S_OK);
    float record[8];
    memcpy(record, (BYTE *)raw + 4 * 32, 32);
    CHECK(record[0] == 13 && record[4] == 1 && record[6] == .25f && record[7] == 2.5f);
    CHECK(joined->lpVtbl->UnlockVertexBuffer(joined) == S_OK);
    CHECK(joined->lpVtbl->LockIndexBuffer(joined, D3DLOCK_READONLY, &raw) == S_OK);
    const DWORD new_indices[] = {0, 1, 2, 2, 1, 3, 4, 5, 6};
    CHECK(!memcmp(raw, new_indices, sizeof new_indices));
    CHECK(joined->lpVtbl->UnlockIndexBuffer(joined) == S_OK);
    CHECK(joined->lpVtbl->LockAttributeBuffer(joined, D3DLOCK_READONLY, &attrs) == S_OK);
    CHECK(!memcmp(attrs, groups, sizeof groups));
    CHECK(joined->lpVtbl->UnlockAttributeBuffer(joined) == S_OK);
    CHECK(joined->lpVtbl->Release(joined) == 0);
    for (UINT i = 0; i < 2; i++)
        CHECK(parts[i]->lpVtbl->Release(parts[i]) == 0);
    CHECK(source->lpVtbl->Release(source) == 0);
    CHECK(!bad && device_refs == 1 && !live());
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_mesh_parts");
    return 0;
}
