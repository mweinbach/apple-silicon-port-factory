// CPU-only D3DX9 tangent computation through a guest-owned ID3DXMesh.
// Both typed FLOAT and deliberately dirty upper DWORD stack arguments.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>

_Static_assert(offsetof(ID3DXMeshVtbl, CloneMesh) == 12 * 8, "mesh clone slot");
_Static_assert(offsetof(ID3DXMeshVtbl, LockVertexBuffer) == 15 * 8, "vertex lock slot");
_Static_assert(offsetof(ID3DXMeshVtbl, ConvertAdjacencyToPointReps) == 21 * 8, "adjacency slot");

#define WIDE(n) (UINT64_C(0xdeadbeef00000000) | (UINT)(n))
#define REJECT(expr)             \
    do {                         \
        if (expr) {              \
            bad = __LINE__;      \
            return E_UNEXPECTED; \
        }                        \
    } while (0)
#define INPLACE (D3DXTANGENT_GENERATE_IN_PLACE | D3DXTANGENT_CALCULATE_NORMALS)
typedef HRESULT(WINAPI *frame_t)(ID3DXMesh *, DWORD);
typedef HRESULT(WINAPI *ex_dirty_t)(ID3DXMesh *, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, UINT64,
                                    UINT64, const DWORD *, UINT64, UINT64, UINT64, ID3DXMesh **,
                                    ID3DXBuffer **);

typedef struct {
    float x, y, z;
} V3;
typedef struct {
    V3 p, n;
    float u, v;
    V3 tangent, binormal;
    DWORD guard;
} Vertex;
typedef struct {
    ID3DXMesh object;
    ULONG refs;
    DWORD locks, reads;
    BYTE vb[3 * sizeof(Vertex) + 2], ib[3 * sizeof(WORD) + 2];
} Fixture;
_Static_assert(sizeof(Vertex) == 60, "stride");
static Fixture source, target;
static IDirect3DDevice9 device;
static DWORD device_refs, bad, links, clones;
static const D3DVERTEXELEMENT9 decl[] = {{0, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0},
                                         {0, 12, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_NORMAL, 0},
                                         {0, 24, D3DDECLTYPE_FLOAT2, 0, D3DDECLUSAGE_TEXCOORD, 0},
                                         {0, 32, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_TANGENT, 0},
                                         {0, 44, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_BINORMAL, 0},
                                         {0, 56, D3DDECLTYPE_D3DCOLOR, 0, D3DDECLUSAGE_COLOR, 0},
                                         D3DDECL_END()};
static DWORD WINAPI faces(ID3DXMesh *self) {
    (void)self;
    return 1;
}
static DWORD WINAPI vertices(ID3DXMesh *self) {
    (void)self;
    return 3;
}
static DWORD WINAPI stride(ID3DXMesh *self) {
    (void)self;
    return sizeof(Vertex);
}
static DWORD WINAPI options(ID3DXMesh *self) {
    (void)self;
    return 0;
}
static ULONG WINAPI release(ID3DXMesh *self) {
    Fixture *f = (Fixture *)self;
    REJECT(f != &target || f->refs != 1 || f->locks);
    return --f->refs;
}
static HRESULT WINAPI declaration(ID3DXMesh *self, D3DVERTEXELEMENT9 *out) {
    REJECT(!((Fixture *)self)->refs || !out);
    memcpy(out, decl, sizeof decl);
    return S_OK;
}
static ULONG WINAPI release_device(IDirect3DDevice9 *self) {
    REJECT(self != &device || device_refs != 1);
    return --device_refs;
}
static HRESULT WINAPI get_device(ID3DXMesh *self, IDirect3DDevice9 **out) {
    REJECT(self != &source.object || !out || source.locks || device_refs);
    *out = &device;
    ++device_refs;
    return S_OK;
}
static HRESULT WINAPI clone(ID3DXMesh *self, DWORD flags, const D3DVERTEXELEMENT9 *elements,
                            IDirect3DDevice9 *dev, ID3DXMesh **out) {
    REJECT(self != &source.object || source.locks || target.refs || !out || flags || !elements ||
           memcmp(elements, decl, sizeof decl) || dev != &device || device_refs != 1);
    ++clones;
    target = source;
    *out = &target.object;
    return S_OK;
}
static HRESULT WINAPI point_reps(ID3DXMesh *self, const DWORD *adj, DWORD *reps) {
    REJECT(self != &source.object || !adj || !reps || adj[0] != ~0u || adj[1] != ~0u || adj[2] != ~0u);
    ++links;
    for (DWORD i = 0; i < 3; ++i)
        reps[i] = i;
    return S_OK;
}
static HRESULT WINAPI lock_v(ID3DXMesh *self, DWORD flags, void **out) {
    Fixture *f = (Fixture *)self;
    REJECT(!out || !f->refs || f->locks || (flags & ~D3DLOCK_READONLY));
    f->locks = 1;
    ++f->reads;
    *out = f->vb + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_v(ID3DXMesh *self) {
    Fixture *f = (Fixture *)self;
    REJECT(f->locks != 1);
    f->locks = 0;
    return S_OK;
}
static HRESULT WINAPI lock_i(ID3DXMesh *self, DWORD flags, void **out) {
    Fixture *f = (Fixture *)self;
    REJECT(!out || !f->refs || f->locks || (flags & ~D3DLOCK_READONLY));
    f->locks = 2;
    *out = f->ib + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_i(ID3DXMesh *self) {
    Fixture *f = (Fixture *)self;
    REJECT(f->locks != 2);
    f->locks = 0;
    return S_OK;
}
static int verify(Fixture *f, V3 n, V3 tangent, V3 binormal) {
    CHECK(!bad && !f->locks && f->refs == 1 && f->reads);
    CHECK(f->vb[0] == 0xa5 && f->vb[sizeof f->vb - 1] == 0xa5 && f->ib[0] == 0x3c &&
          f->ib[sizeof f->ib - 1] == 0x3c);
    Vertex data[3];
    memcpy(data, f->vb + 1, sizeof data);
    for (int i = 0; i < 3; ++i) {
        Vertex a = data[i];
        CHECK(a.p.x == 2 * (i == 1) && a.p.y == 3 * (i == 2) && a.p.z == 0);
        CHECK(a.u == (i == 1) && a.v == (i == 2) && a.guard == 0x753159);
        CHECK(a.n.x == n.x && a.n.y == n.y && a.n.z == n.z);
        CHECK(a.tangent.x == tangent.x && a.tangent.y == tangent.y && a.tangent.z == tangent.z);
        CHECK(a.binormal.x == binormal.x && a.binormal.y == binormal.y && a.binormal.z == binormal.z);
    }
    return 0;
}
static int identity(ID3DXBuffer *mapping) {
    const DWORD expected[] = {0, 1, 2};
    CHECK(mapping && ID3DXBuffer_GetBufferSize(mapping) == sizeof expected);
    CHECK(ID3DXBuffer_GetBufferPointer(mapping) &&
          !memcmp(ID3DXBuffer_GetBufferPointer(mapping), expected, sizeof expected));
    CHECK(!ID3DXBuffer_Release(mapping));
    return 0;
}

int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXComputeTangent) tangent = (void *)GetProcAddress(lib, "D3DXComputeTangent");
    frame_t frame = (void *)GetProcAddress(lib, "D3DXComputeTangentFrame");
    __typeof__(&D3DXComputeTangentFrameEx) ex = (void *)GetProcAddress(lib, "D3DXComputeTangentFrameEx");
    ex_dirty_t dirty = (void *)ex;
    CHECK(tangent && frame && ex);
    IDirect3DDevice9Vtbl dv = {.Release = release_device};
    device.lpVtbl = &dv;
    ID3DXMeshVtbl mv = {.Release = release,
                        .GetNumFaces = faces,
                        .GetNumVertices = vertices,
                        .GetNumBytesPerVertex = stride,
                        .GetOptions = options,
                        .GetDeclaration = declaration,
                        .GetDevice = get_device,
                        .CloneMesh = clone,
                        .ConvertAdjacencyToPointReps = point_reps,
                        .LockVertexBuffer = lock_v,
                        .UnlockVertexBuffer = unlock_v,
                        .LockIndexBuffer = lock_i,
                        .UnlockIndexBuffer = unlock_i};
    source.object.lpVtbl = &mv;
    source.refs = 1;
    const Vertex points[] = {{{0, 0, 0}, {0, 0, 1}, 0, 0, {8, 8, 8}, {9, 9, 9}, 0x753159},
                             {{2, 0, 0}, {0, 0, 1}, 1, 0, {8, 8, 8}, {9, 9, 9}, 0x753159},
                             {{0, 3, 0}, {0, 0, 1}, 0, 1, {8, 8, 8}, {9, 9, 9}, 0x753159}};
    const WORD indices[] = {0, 1, 2};
    memset(source.vb, 0xa5, sizeof source.vb);
    memset(source.ib, 0x3c, sizeof source.ib);
    memcpy(source.vb + 1, points, sizeof points);
    memcpy(source.ib + 1, indices, sizeof indices);
    const DWORD adj[] = {~0u, ~0u, ~0u};
    const V3 x = {1, 0, 0}, y = {0, 1, 0}, z = {0, 0, 1}, unchanged = {9, 9, 9};
    CHECK(tangent(&source.object, 0, 0, D3DX_DEFAULT, 0, adj) == S_OK && links == 1);
    CHECK(!verify(&source, z, y, unchanged));
    CHECK(frame(&source.object, D3DXTANGENT_CALCULATE_NORMALS) == S_OK);
    CHECK(!verify(&source, z, y, x));
    ID3DXMesh *out = (void *)(UINT_PTR)0x13579;
    ID3DXBuffer *map = NULL;
    CHECK(dirty(&source.object, 5, 0, 6, 0, 7, 0, 3, WIDE(0),
                WIDE(INPLACE | D3DXTANGENT_DONT_NORMALIZE_PARTIALS), adj, WIDE(0xbf8147ae), WIDE(0x3e800000),
                WIDE(0x3c23d70a), &out, &map) == S_OK);
    CHECK(out == (void *)(UINT_PTR)0x13579 && links == 2 && !identity(map));
    V3 dx = {2, 0, 0}, dy = {0, 3, 0};
    CHECK(!verify(&source, z, dx, dy));
    map = NULL;
    CHECK(ex(&source.object, 5, 0, 6, 0, 7, 0, 3, 0, D3DXTANGENT_CALCULATE_NORMALS, NULL, 0.01f, 0.25f, 0.01f,
             &out, &map) == S_OK);
    CHECK(out == &target.object && !identity(map) && clones == 1 && !device_refs);
    CHECK(!verify(&target, z, x, y) && !verify(&source, z, dx, dy));
    CHECK(!out->lpVtbl->Release(out) && !target.refs);
    DWORD before = source.reads;
    CHECK(dirty(&source.object, 5, 0, 6, 0, 7, 0, 3, WIDE(0), WIDE(INPLACE), NULL, WIDE(0), WIDE(0),
                WIDE(0x7fc00000), NULL, NULL) == D3DERR_INVALIDCALL);
    CHECK(frame(&source.object, D3DXTANGENT_WEIGHT_BY_AREA | D3DXTANGENT_WEIGHT_EQUAL) == D3DERR_INVALIDCALL);
    CHECK(tangent(&source.object, 0, D3DX_DEFAULT, D3DX_DEFAULT, 0, NULL) == D3DERR_INVALIDCALL);
    CHECK(source.reads == before && !verify(&source, z, dx, dy));
    source.ib[1] = 3;
    CHECK(frame(&source.object, 0) == D3DERR_INVALIDCALL);
    CHECK(!verify(&source, z, dx, dy) && !bad);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_tangent");
    return 0;
}
