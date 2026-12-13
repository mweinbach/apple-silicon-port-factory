// D3DX9 shape bridges, mesh slots and owned buffer transfer. The device,
// declaration, vertex and index buffers live entirely in this guest.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#define BIND(sym)                                                  \
    __typeof__(&sym) fn_##sym = (void *)GetProcAddress(lib, #sym); \
    CHECK(fn_##sym)
#define BAD_IF(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
#define REF_METHODS(T, n)                \
    static ULONG WINAPI n##_add(T *p) {  \
        BAD_IF(p != &n || !n##_refs);    \
        return ++n##_refs;               \
    }                                    \
    static ULONG WINAPI n##_drop(T *p) { \
        BAD_IF(p != &n || !n##_refs);    \
        return --n##_refs;               \
    }
static IDirect3DDevice9 device;
static IDirect3DVertexDeclaration9 decl;
static IDirect3DVertexBuffer9 vertex;
static IDirect3DIndexBuffer9 index_buffer;
static DWORD bad, device_refs = 1, decl_refs, vertex_refs, index_buffer_refs;
static BYTE vb[24 * 64 + 2], ib[6 * 128 + 2];
static UINT vertex_len, index_len;
static BOOL vertices_locked, indices_locked, fail_index_lock;
REF_METHODS(IDirect3DDevice9, device)
REF_METHODS(IDirect3DVertexDeclaration9, decl)
REF_METHODS(IDirect3DVertexBuffer9, vertex)
REF_METHODS(IDirect3DIndexBuffer9, index_buffer)
static HRESULT WINAPI create_decl(IDirect3DDevice9 *d, const D3DVERTEXELEMENT9 *e,
                                  IDirect3DVertexDeclaration9 **out) {
    BAD_IF(d != &device || !e || !out || decl_refs);
    BAD_IF(e[0].Stream || e[0].Offset || e[0].Type != D3DDECLTYPE_FLOAT3 ||
           e[0].Usage != D3DDECLUSAGE_POSITION);
    BAD_IF(e[1].Stream || e[1].Offset != 12 || e[1].Type != D3DDECLTYPE_FLOAT3 ||
           e[1].Usage != D3DDECLUSAGE_NORMAL);
    BAD_IF(e[2].Stream != 0xff);
    ++decl_refs;
    *out = &decl;
    return S_OK;
}
static HRESULT WINAPI create_vb(IDirect3DDevice9 *d, UINT len, DWORD usage, DWORD fvf, D3DPOOL pool,
                                IDirect3DVertexBuffer9 **out, HANDLE *shared) {
    BAD_IF(d != &device || usage || fvf != (D3DFVF_XYZ | D3DFVF_NORMAL) || pool != D3DPOOL_MANAGED || !out ||
           shared || vertex_refs);
    BAD_IF(!len || len > sizeof(vb) - 2 || len % 24);
    memset(vb, 0xcc, sizeof vb);
    vertex_len = len;
    ++vertex_refs;
    *out = &vertex;
    return S_OK;
}
static HRESULT WINAPI create_ib(IDirect3DDevice9 *d, UINT len, DWORD usage, D3DFORMAT fmt, D3DPOOL pool,
                                IDirect3DIndexBuffer9 **out, HANDLE *shared) {
    BAD_IF(d != &device || usage || fmt != D3DFMT_INDEX16 || pool != D3DPOOL_MANAGED || !out || shared ||
           index_buffer_refs);
    BAD_IF(!len || len > sizeof(ib) - 2 || len % 6);
    memset(ib, 0xcc, sizeof ib);
    index_len = len;
    ++index_buffer_refs;
    *out = &index_buffer;
    return S_OK;
}
static HRESULT WINAPI lock_vb(IDirect3DVertexBuffer9 *p, UINT off, UINT len, void **out, DWORD flags) {
    BAD_IF(p != &vertex || off || len || !out || (flags && flags != D3DLOCK_READONLY) || vertices_locked ||
           !vertex_refs);
    vertices_locked = TRUE;
    *out = vb + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_vb(IDirect3DVertexBuffer9 *p) {
    BAD_IF(p != &vertex || !vertices_locked);
    vertices_locked = FALSE;
    return S_OK;
}
static HRESULT WINAPI lock_ib(IDirect3DIndexBuffer9 *p, UINT off, UINT len, void **out, DWORD flags) {
    BAD_IF(p != &index_buffer || off || len || !out || (flags && flags != D3DLOCK_READONLY) ||
           indices_locked || !index_buffer_refs);
    if (fail_index_lock)
        return E_FAIL;
    indices_locked = TRUE;
    *out = ib + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_ib(IDirect3DIndexBuffer9 *p) {
    BAD_IF(p != &index_buffer || !indices_locked);
    indices_locked = FALSE;
    return S_OK;
}
static BOOL idle(void) {
    return !bad && device_refs == 1 && !decl_refs && !vertex_refs && !index_buffer_refs && !vertices_locked &&
           !indices_locked;
}
static BOOL near_value(UINT i, UINT component, float value) {
    float f;
    memcpy(&f, vb + 1 + i * 24 + component * 4, 4);
    return f > value - 0.00001f && f < value + 0.00001f;
}
static BOOL face(UINT i, WORD a, WORD b, WORD c) {
    WORD expected[] = {a, b, c};
    return !memcmp(ib + 1 + i * 6, expected, sizeof expected);
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXCreateBox);
    BIND(D3DXCreatePolygon);
    BIND(D3DXCreateSphere);
    BIND(D3DXCreateCylinder);
    BIND(D3DXCreateTorus);
    BIND(D3DXValidMesh);
    IDirect3DDevice9Vtbl dvt = {.AddRef = device_add,
                                .Release = device_drop,
                                .CreateVertexDeclaration = create_decl,
                                .CreateVertexBuffer = create_vb,
                                .CreateIndexBuffer = create_ib};
    IDirect3DVertexDeclaration9Vtbl ddecl = {.AddRef = decl_add, .Release = decl_drop};
    IDirect3DVertexBuffer9Vtbl vvt = {
        .AddRef = vertex_add, .Release = vertex_drop, .Lock = lock_vb, .Unlock = unlock_vb};
    IDirect3DIndexBuffer9Vtbl ivt = {
        .AddRef = index_buffer_add, .Release = index_buffer_drop, .Lock = lock_ib, .Unlock = unlock_ib};
    device.lpVtbl = &dvt;
    decl.lpVtbl = &ddecl;
    vertex.lpVtbl = &vvt;
    index_buffer.lpVtbl = &ivt;
    ID3DXMesh *mesh = NULL;
    ID3DXBuffer *neighbors = NULL;
    CHECK(fn_D3DXCreateBox(&device, 1, -1, 3, &mesh, NULL) == D3DERR_INVALIDCALL);
    CHECK(fn_D3DXCreatePolygon(&device, 1, 2, &mesh, NULL) == D3DERR_INVALIDCALL);
    CHECK(fn_D3DXCreateSphere(&device, 1, 2, 1, &mesh, NULL) == D3DERR_INVALIDCALL);
    CHECK(fn_D3DXCreateCylinder(&device, 1, 1, 1, 2, 0, &mesh, NULL) == D3DERR_INVALIDCALL);
    CHECK(fn_D3DXCreateTorus(&device, 1, 1, 2, 3, &mesh, NULL) == D3DERR_INVALIDCALL);
    CHECK(idle());
    fail_index_lock = TRUE;
    CHECK(fn_D3DXCreateSphere(&device, 2, 4, 3, &mesh, &neighbors) == E_FAIL);
    CHECK(!mesh && !neighbors && idle());
    fail_index_lock = FALSE;
    const UINT sizes[][2] = {{24, 12}, {5, 4}, {10, 16}, {22, 24}, {12, 24}};
    for (UINT which = 0; which < 5; which++) {
        BYTE raw[1 + sizeof mesh + sizeof neighbors];
        memset(raw, 0xcc, sizeof raw);
        ID3DXMesh **out = (ID3DXMesh **)(raw + 1);
        ID3DXBuffer **adj = (ID3DXBuffer **)(raw + 1 + sizeof mesh);
        HRESULT hr;
        switch (which) {
        case 0:
            hr = fn_D3DXCreateBox(&device, 2, 4, 6, out, adj);
            break;
        case 1:
            hr = fn_D3DXCreatePolygon(&device, 2, 4, out, adj);
            break;
        case 2:
            hr = fn_D3DXCreateSphere(&device, 2, 4, 3, out, adj);
            break;
        case 3:
            hr = fn_D3DXCreateCylinder(&device, 3, 2, 4, 4, 2, out, adj);
            break;
        default:
            hr = fn_D3DXCreateTorus(&device, 1, 3, 4, 3, out, adj);
            break;
        }
        CHECK(hr == S_OK && raw[0] == 0xcc && !bad);
        memcpy(&mesh, raw + 1, sizeof mesh);
        memcpy(&neighbors, raw + 1 + sizeof mesh, sizeof neighbors);
        CHECK(mesh && neighbors && device_refs > 1 && decl_refs && vertex_refs && index_buffer_refs);
        CHECK(!vertices_locked && !indices_locked);
        CHECK(vb[0] == 0xcc && vb[1 + vertex_len] == 0xcc && ib[0] == 0xcc && ib[1 + index_len] == 0xcc);
        CHECK(mesh->lpVtbl->GetFVF(mesh) == (D3DFVF_XYZ | D3DFVF_NORMAL));
        CHECK(mesh->lpVtbl->GetOptions(mesh) == D3DXMESH_MANAGED);
        CHECK(mesh->lpVtbl->GetNumBytesPerVertex(mesh) == 24);
        UINT nv = sizes[which][0], nf = sizes[which][1];
        CHECK(mesh->lpVtbl->GetNumVertices(mesh) == nv && mesh->lpVtbl->GetNumFaces(mesh) == nf);
        CHECK(vertex_len == 24 * nv && index_len == 6 * nf);
        CHECK(neighbors->lpVtbl->GetBufferSize(neighbors) == 12 * nf);
        DWORD *links = neighbors->lpVtbl->GetBufferPointer(neighbors);
        CHECK(links);
        UINT boundary = 0;
        for (UINT i = 0; i < 3 * nf; i++) {
            if (links[i] == ~0u)
                ++boundary;
            else
                CHECK(links[i] < nf && links[i] != i / 3);
        }
        CHECK(boundary == (which == 1 ? 4 : 0));
        DWORD regenerated[128 * 3];
        CHECK(mesh->lpVtbl->GenerateAdjacency(mesh, 0.0f, regenerated) == S_OK);
        CHECK(!memcmp(links, regenerated, 12 * nf));
        CHECK(fn_D3DXValidMesh(mesh, links, NULL) == S_OK);
        if (which == 0) {
            CHECK(near_value(0, 0, -1) && near_value(0, 1, -2) && near_value(0, 2, -3) &&
                  near_value(0, 3, -1));
            CHECK(face(0, 0, 1, 2) && face(11, 22, 23, 20) && links[0] == 6 && links[1] == 9);
        } else if (which == 1) {
            CHECK(near_value(1, 0, 1.41421356f) && near_value(1, 5, 1) && face(3, 0, 4, 1));
        } else if (which == 2) {
            CHECK(near_value(0, 2, 2) && near_value(9, 2, -2) && near_value(1, 1, 1.7320508f));
            CHECK(face(0, 0, 2, 1) && face(15, 8, 5, 9));
        } else if (which == 3) {
            CHECK(near_value(0, 2, -2) && near_value(21, 2, 2) && near_value(1, 1, 3) &&
                  near_value(17, 1, 2));
            CHECK(near_value(5, 5, 0.24253563f) && face(4, 5, 9, 6) && face(23, 20, 21, 17));
        } else {
            CHECK(near_value(0, 0, 4) && near_value(1, 2, 1) && face(23, 3, 8, 0));
        }
        CHECK(neighbors->lpVtbl->Release(neighbors) == 0);
        CHECK(mesh->lpVtbl->Release(mesh) == 0);
        CHECK(idle());
    }
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_primitives");
    return 0;
}
