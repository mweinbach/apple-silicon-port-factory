// CPU simplification through caller-owned declarations, buffers, and a device.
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
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXCreateMeshFVF);
    BIND(D3DXSimplifyMesh);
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
    CHECK(fn_D3DXCreateMeshFVF(2, 4, wide, FVF, &device, &source) == S_OK);
    CHECK(source && !bad && live() == 3 && device_refs == 2);
    const float vertices[4][8] = {{0, 0, 0, 0, 0, 1, 0, 0},
                                  {1, 0, 0, 0, 0, 1, 1, 0},
                                  {0, 1, 0, 0, 0, 1, 0, 1},
                                  {1, 1, 0, 0, 0, 1, 0, 1}};
    const DWORD indices[] = {0, 1, 2, 2, 1, 3}, attrs[] = {7, 7};
    const DWORD adj[] = {~0u, 1, ~0u, 0, ~0u, ~0u}, broken[] = {~0u, 1, ~0u, ~0u, ~0u, ~0u};
    void *raw;
    CHECK(source->lpVtbl->LockVertexBuffer(source, 0, &raw) == S_OK);
    memcpy(raw, vertices, sizeof vertices);
    CHECK(source->lpVtbl->UnlockVertexBuffer(source) == S_OK);
    CHECK(source->lpVtbl->LockIndexBuffer(source, 0, &raw) == S_OK);
    memcpy(raw, indices, sizeof indices);
    CHECK(source->lpVtbl->UnlockIndexBuffer(source) == S_OK);
    DWORD *at;
    CHECK(source->lpVtbl->LockAttributeBuffer(source, 0, &at) == S_OK);
    memcpy(at, attrs, sizeof attrs);
    CHECK(source->lpVtbl->UnlockAttributeBuffer(source) == S_OK);
    float priorities[] = {9, 1, 1, 9};
    ID3DXMesh *out = (void *)(uintptr_t)1;
    CHECK(fn_D3DXSimplifyMesh(source, adj, NULL, NULL, 1, 3, &out) == D3DERR_INVALIDCALL && !out);
    CHECK(fn_D3DXSimplifyMesh(source, broken, NULL, NULL, 1, 2, &out) == D3DXERR_INVALIDDATA && !out);
    fail_at = 2;
    CHECK(fn_D3DXSimplifyMesh(source, adj, NULL, NULL, 1, 2, &out) == E_FAIL && !out);
    CHECK(!bad && live() == 3 && device_refs == 2);
    D3DXATTRIBUTEWEIGHTS weights = {0};
    weights.Texcoords[0] = 3.f;
    BYTE unaligned[sizeof weights + 2];
    memcpy(unaligned + 1, &weights, sizeof weights);
    const UINT expected[][3] = {{1, 2, 3}, {0, 2, 3}, {0, 1, 3}};
    for (UINT i = 0; i < 3; i++) {
        const D3DXATTRIBUTEWEIGHTS *w = i == 2 ? (void *)(unaligned + 1) : NULL;
        DWORD flag = i == 1 ? D3DXMESHSIMP_VERTEX : D3DXMESHSIMP_FACE;
        CHECK(fn_D3DXSimplifyMesh(source, adj, w, i == 1 ? priorities : NULL, i == 1 ? 3 : 1, flag, &out) ==
              S_OK);
        CHECK(out && out != source && !bad && live() == 6 && device_refs == 3);
        CHECK(out->lpVtbl->GetNumVertices(out) == 3 && out->lpVtbl->GetNumFaces(out) == 1);
        CHECK(out->lpVtbl->GetFVF(out) == FVF && out->lpVtbl->GetOptions(out) == wide);
        CHECK(out->lpVtbl->LockVertexBuffer(out, D3DLOCK_READONLY, &raw) == S_OK);
        for (UINT j = 0; j < 3; j++)
            CHECK(!memcmp((BYTE *)raw + j * 32, vertices[expected[i][j]], 32));
        CHECK(out->lpVtbl->UnlockVertexBuffer(out) == S_OK);
        CHECK(out->lpVtbl->LockAttributeBuffer(out, D3DLOCK_READONLY, &at) == S_OK);
        CHECK(*at == 7);
        CHECK(out->lpVtbl->UnlockAttributeBuffer(out) == S_OK);
        CHECK(out->lpVtbl->Release(out) == 0);
    }
    CHECK(source->lpVtbl->LockVertexBuffer(source, D3DLOCK_READONLY, &raw) == S_OK);
    CHECK(!memcmp(raw, vertices, sizeof vertices));
    CHECK(source->lpVtbl->UnlockVertexBuffer(source) == S_OK);
    CHECK(source->lpVtbl->Release(source) == 0);
    CHECK(!bad && device_refs == 1 && !live());
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_simplify");
    return 0;
}
