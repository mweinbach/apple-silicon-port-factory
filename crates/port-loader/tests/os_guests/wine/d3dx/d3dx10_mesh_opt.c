// SPDX-License-Identifier: LGPL-2.1-or-later
// Win64 declarations checked against Wine 12.0-rc2 include/d3dx10mesh.h
// (C) 2021 Nikolay Sivov for CodeWeavers and Microsoft Learn's D3DX10
// method signatures. The Microsoft IntersectSubset takes pFaceIndex.
// No graphics hardware, window or runtime D3D10 device is required.
// Focused API probe for mesh optimization, secondary vertex streams,
// declaration conversion and independent mesh and buffer lifetimes.
#undef _WIN32_WINNT
#include "check.h"
#include <d3d10.h>
#include <stddef.h>

typedef struct {
    FLOAT x, y, z;
} D3DXVECTOR3;
typedef struct {
    UINT AttribId, FaceStart, FaceCount, VertexStart, VertexCount;
} D3DX10_ATTRIBUTE_RANGE;
typedef struct {
    UINT FaceIndex;
    FLOAT U, V, Dist;
} D3DX10_INTERSECT_INFO;
enum { MESH_32BIT = 1, DISCARD_ATTRIBUTES = 1, DISCARD_TABLE = 2, DISCARD_REPS = 4, DISCARD_ADJACENCY = 8 };
typedef struct ID3DX10Mesh ID3DX10Mesh;
typedef struct ID3DX10MeshBuffer ID3DX10MeshBuffer;
typedef struct {
    HRESULT(WINAPI *QueryInterface)(ID3DX10MeshBuffer *, REFIID, void **);
    ULONG(WINAPI *AddRef)(ID3DX10MeshBuffer *);
    ULONG(WINAPI *Release)(ID3DX10MeshBuffer *);
    HRESULT(WINAPI *Map)(ID3DX10MeshBuffer *, void **, SIZE_T *);
    HRESULT(WINAPI *Unmap)(ID3DX10MeshBuffer *);
    SIZE_T(WINAPI *GetSize)(ID3DX10MeshBuffer *);
} ID3DX10MeshBufferVtbl;
struct ID3DX10MeshBuffer {
    const ID3DX10MeshBufferVtbl *lpVtbl;
};
typedef struct {
    HRESULT(WINAPI *QueryInterface)(ID3DX10Mesh *, REFIID, void **);
    ULONG(WINAPI *AddRef)(ID3DX10Mesh *);
    ULONG(WINAPI *Release)(ID3DX10Mesh *);
    UINT(WINAPI *GetFaceCount)(ID3DX10Mesh *);
    UINT(WINAPI *GetVertexCount)(ID3DX10Mesh *);
    UINT(WINAPI *GetVertexBufferCount)(ID3DX10Mesh *);
    UINT(WINAPI *GetFlags)(ID3DX10Mesh *);
    HRESULT(WINAPI *GetVertexDescription)(ID3DX10Mesh *, const D3D10_INPUT_ELEMENT_DESC **, UINT *);
    HRESULT(WINAPI *SetVertexData)(ID3DX10Mesh *, UINT, const void *);
    HRESULT(WINAPI *GetVertexBuffer)(ID3DX10Mesh *, UINT, ID3DX10MeshBuffer **);
    HRESULT(WINAPI *SetIndexData)(ID3DX10Mesh *, const void *, UINT);
    HRESULT(WINAPI *GetIndexBuffer)(ID3DX10Mesh *, ID3DX10MeshBuffer **);
    HRESULT(WINAPI *SetAttributeData)(ID3DX10Mesh *, const UINT *);
    HRESULT(WINAPI *GetAttributeBuffer)(ID3DX10Mesh *, ID3DX10MeshBuffer **);
    HRESULT(WINAPI *SetAttributeTable)(ID3DX10Mesh *, const D3DX10_ATTRIBUTE_RANGE *, UINT);
    HRESULT(WINAPI *GetAttributeTable)(ID3DX10Mesh *, D3DX10_ATTRIBUTE_RANGE *, UINT *);
    HRESULT(WINAPI *GenerateAdjacencyAndPointReps)(ID3DX10Mesh *, FLOAT);
    HRESULT(WINAPI *GenerateGSAdjacency)(ID3DX10Mesh *);
    HRESULT(WINAPI *SetAdjacencyData)(ID3DX10Mesh *, const UINT *);
    HRESULT(WINAPI *GetAdjacencyBuffer)(ID3DX10Mesh *, ID3DX10MeshBuffer **);
    HRESULT(WINAPI *SetPointRepData)(ID3DX10Mesh *, const UINT *);
    HRESULT(WINAPI *GetPointRepBuffer)(ID3DX10Mesh *, ID3DX10MeshBuffer **);
    HRESULT(WINAPI *Discard)(ID3DX10Mesh *, UINT);
    HRESULT(WINAPI *CloneMesh)(ID3DX10Mesh *, UINT, const char *, const D3D10_INPUT_ELEMENT_DESC *, UINT,
                               ID3DX10Mesh **);
    HRESULT(WINAPI *Optimize)(ID3DX10Mesh *, UINT, UINT *, ID3D10Blob **);
    HRESULT(WINAPI *GenerateAttributeBufferFromTable)(ID3DX10Mesh *);
    HRESULT(WINAPI *Intersect)(ID3DX10Mesh *, D3DXVECTOR3 *, D3DXVECTOR3 *, UINT *, UINT *, float *, float *,
                               float *, ID3D10Blob **);
    HRESULT(WINAPI *IntersectSubset)(ID3DX10Mesh *, UINT, D3DXVECTOR3 *, D3DXVECTOR3 *, UINT *, UINT *,
                                     float *, float *, float *, ID3D10Blob **);
    HRESULT(WINAPI *CommitToDevice)(ID3DX10Mesh *);
    HRESULT(WINAPI *DrawSubset)(ID3DX10Mesh *, UINT);
    HRESULT(WINAPI *DrawSubsetInstanced)(ID3DX10Mesh *, UINT, UINT, UINT);
    HRESULT(WINAPI *GetDeviceVertexBuffer)(ID3DX10Mesh *, UINT, ID3D10Buffer **);
    HRESULT(WINAPI *GetDeviceIndexBuffer)(ID3DX10Mesh *, ID3D10Buffer **);
} ID3DX10MeshVtbl;
struct ID3DX10Mesh {
    const ID3DX10MeshVtbl *lpVtbl;
};
typedef HRESULT(WINAPI *PFN_CREATE)(ID3D10Device *, const D3D10_INPUT_ELEMENT_DESC *, UINT, const char *,
                                    UINT, UINT, UINT, ID3DX10Mesh **);
_Static_assert(sizeof(void *) == 8 && sizeof(D3D10_INPUT_ELEMENT_DESC) == 32 &&
                   offsetof(D3D10_INPUT_ELEMENT_DESC, InputSlot) == 16,
               "declaration");
_Static_assert(sizeof(D3DXVECTOR3) == 12 && sizeof(D3DX10_INTERSECT_INFO) == 16, "intersection");
_Static_assert(sizeof(D3DX10_ATTRIBUTE_RANGE) == 20, "attribute range");
_Static_assert(sizeof(ID3DX10MeshBufferVtbl) == 6 * 8 && offsetof(ID3DX10MeshBufferVtbl, GetSize) == 5 * 8,
               "buffer ABI");
_Static_assert(sizeof(ID3DX10MeshVtbl) == 33 * 8 &&
                   offsetof(ID3DX10MeshVtbl, GenerateAdjacencyAndPointReps) == 16 * 8,
               "mesh ABI");
_Static_assert(offsetof(ID3DX10MeshVtbl, Intersect) == 26 * 8 &&
                   offsetof(ID3DX10MeshVtbl, CloneMesh) == 23 * 8,
               "mesh stack arguments");

static const GUID iid_mesh = {0x4020e5c2, 0x1403, 0x4929, {0x88, 0x3f, 0xe2, 0xe8, 0x49, 0xfa, 0xc1, 0x95}};
static const GUID iid_buffer = {0x04b0d117, 0x1041, 0x46b1, {0xaa, 0x8a, 0x39, 0x52, 0x84, 0x8b, 0xa2, 0x2e}};
static const GUID iid_unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID iid_device = {0x9b7e4c0f, 0x342c, 0x4106, {0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6, 0x89, 0xf0}};
static ID3D10Device device;
static ULONG refs = 1, adds, drops, bad;
static ULONG WINAPI add(ID3D10Device *self) {
    if (self != &device || !refs) {
        bad = __LINE__;
        return 0;
    }
    adds++;
    return ++refs;
}
static ULONG WINAPI drop(ID3D10Device *self) {
    if (self != &device || refs < 2) {
        bad = __LINE__;
        return 0;
    }
    drops++;
    return --refs;
}
static HRESULT WINAPI query(ID3D10Device *self, REFIID iid, void **out) {
    if (!out || !iid || self != &device)
        return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &iid_unknown, 16) && memcmp(iid, &iid_device, 16))
        return E_NOINTERFACE;
    add(self);
    *out = self;
    return S_OK;
}
static int contents(ID3DX10MeshBuffer *buf, const void *expected, SIZE_T bytes) {
    CHECK(buf && buf->lpVtbl && buf->lpVtbl->GetSize(buf) == bytes);
    const ID3DX10MeshBufferVtbl *v = buf->lpVtbl;
    ID3DX10MeshBuffer *alias = NULL;
    CHECK(v->QueryInterface(buf, &iid_buffer, (void **)&alias) == S_OK && alias == buf);
    CHECK(v->Release(alias) > 0);
    BYTE p[10], n[10];
    memset(p, 0xa5, sizeof p);
    memset(n, 0x5a, sizeof n);
    CHECK(v->Map(buf, (void **)(p + 1), (SIZE_T *)(n + 1)) == S_OK);
    void *data;
    SIZE_T size;
    memcpy(&data, p + 1, 8);
    memcpy(&size, n + 1, 8);
    CHECK(p[0] == 0xa5 && p[9] == 0xa5 && n[0] == 0x5a && n[9] == 0x5a);
    CHECK(data && size == bytes && !memcmp(data, expected, bytes));
    CHECK(v->Unmap(buf) == S_OK);
    return 0;
}
// Microsoft Learn D3DX10_MESHOPT and ID3DX10Mesh::Optimize. The two
// remap arrays identify the old records corresponding to each new record.
enum { OPT_COMPACT = 0x01000000, OPT_ATTR_SORT = 0x02000000 };
enum { N = 7, USED = 6, FACES = 2 };
typedef struct {
    UINT color;
    FLOAT uv[2];
} Params;
typedef struct {
    D3DXVECTOR3 pos;
    FLOAT uv1[2];
} Points;
typedef struct {
    Points position;
    Params material;
} Combined;
_Static_assert(sizeof(Params) == 12 && sizeof(Points) == 20 && sizeof(Combined) == 32, "stream strides");
_Static_assert(offsetof(ID3DX10MeshVtbl, Optimize) == 24 * sizeof(void *), "optimization ABI");

static const D3D10_INPUT_ELEMENT_DESC split[] = {
    {"COLOR", 0, DXGI_FORMAT_R8G8B8A8_UNORM, 0, 0, D3D10_INPUT_PER_VERTEX_DATA, 0},
    {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 1, 0, D3D10_INPUT_PER_VERTEX_DATA, 0},
    {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, D3D10_APPEND_ALIGNED_ELEMENT, D3D10_INPUT_PER_VERTEX_DATA,
     0},
    {"TEXCOORD", 1, DXGI_FORMAT_R32G32_FLOAT, 1, D3D10_APPEND_ALIGNED_ELEMENT, D3D10_INPUT_PER_VERTEX_DATA,
     0}};
static const D3D10_INPUT_ELEMENT_DESC combined[] = {
    {"position", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D10_INPUT_PER_VERTEX_DATA, 0},
    {"texcoord", 1, DXGI_FORMAT_R32G32_FLOAT, 0, 12, D3D10_INPUT_PER_VERTEX_DATA, 0},
    {"color", 0, DXGI_FORMAT_R8G8B8A8_UNORM, 0, 20, D3D10_INPUT_PER_VERTEX_DATA, 0},
    {"texcoord", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 24, D3D10_INPUT_PER_VERTEX_DATA, 0}};
static const D3DXVECTOR3 points[N] = {{0, 0, 0}, {3, 0, 0}, {1, 0, 0}, {9, 9, 9},
                                      {4, 0, 0}, {0, 1, 0}, {3, 1, 0}};
static const WORD short_indices[] = {6, 1, 4, 5, 0, 2};
static const UINT long_indices[] = {6, 1, 4, 5, 0, 2};
static const UINT attrib[] = {29, 7};
static Params params[N];
static Points coords[N];
static Combined joined[N];

static int vertex_stream(ID3DX10Mesh *mesh, UINT slot, const void *expected, SIZE_T bytes) {
    ID3DX10MeshBuffer *b = NULL;
    CHECK(mesh->lpVtbl->GetVertexBuffer(mesh, slot, &b) == S_OK && b);
    CHECK(!contents(b, expected, bytes));
    b->lpVtbl->Release(b);
    return 0;
}
static int original_buffers(ID3DX10Mesh *mesh, UINT flags, BOOL single) {
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    CHECK(v->GetVertexCount(mesh) == N && v->GetFaceCount(mesh) == FACES);
    CHECK(v->GetFlags(mesh) == flags && v->GetVertexBufferCount(mesh) == (single ? 1u : 2u));
    ID3DX10MeshBuffer *ib = NULL, *ab = NULL;
    CHECK(v->GetIndexBuffer(mesh, &ib) == S_OK && ib);
    if (flags & MESH_32BIT)
        CHECK(!contents(ib, long_indices, sizeof long_indices));
    else
        CHECK(!contents(ib, short_indices, sizeof short_indices));
    ib->lpVtbl->Release(ib);
    CHECK(v->GetAttributeBuffer(mesh, &ab) == S_OK && ab);
    CHECK(!contents(ab, attrib, sizeof attrib));
    ab->lpVtbl->Release(ab);
    if (single)
        CHECK(!vertex_stream(mesh, 0, joined, sizeof joined));
    else {
        CHECK(!vertex_stream(mesh, 0, params, sizeof params));
        CHECK(!vertex_stream(mesh, 1, coords, sizeof coords));
    }
    return 0;
}
static int reordered_indices(ID3DX10Mesh *mesh, UINT flags, const UINT *faces, const UINT *vertices) {
    ID3DX10MeshBuffer *b = NULL;
    CHECK(mesh->lpVtbl->GetIndexBuffer(mesh, &b) == S_OK && b);
    void *p = NULL;
    SIZE_T n = 0;
    CHECK(b->lpVtbl->Map(b, &p, &n) == S_OK && p);
    UINT indices[USED] = {0};
    if (flags & MESH_32BIT) {
        CHECK(n == sizeof indices);
        memcpy(indices, p, n);
    } else {
        WORD small[USED];
        CHECK(n == sizeof small);
        memcpy(small, p, n);
        for (UINT i = 0; i < USED; i++)
            indices[i] = small[i];
    }
    CHECK(b->lpVtbl->Unmap(b) == S_OK);
    b->lpVtbl->Release(b);
    for (UINT f = 0; f < FACES; f++) {
        for (UINT j = 0; j < 3; j++) {
            UINT idx = indices[3 * f + j];
            CHECK(idx < USED && vertices[idx] == long_indices[3 * faces[f] + j]);
        }
    }
    UINT count = 0;
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    CHECK(v->GetAttributeTable(mesh, NULL, &count) == S_OK && count == FACES);
    D3DX10_ATTRIBUTE_RANGE ranges[FACES];
    CHECK(v->GetAttributeTable(mesh, ranges, &count) == S_OK && count == FACES);
    for (UINT f = 0; f < FACES; f++) {
        D3DX10_ATTRIBUTE_RANGE r = ranges[f];
        CHECK(r.AttribId == attrib[faces[f]] && r.FaceStart == f && r.FaceCount == 1);
        CHECK(r.VertexStart < USED && r.VertexCount <= USED - r.VertexStart);
        for (UINT j = 0; j < 3; j++) {
            UINT idx = indices[3 * f + j];
            CHECK(idx >= r.VertexStart && idx < r.VertexStart + r.VertexCount);
        }
    }
    return 0;
}
static int optimize(ID3DX10Mesh *mesh, UINT flags, BOOL single) {
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    CHECK(v->GenerateAdjacencyAndPointReps(mesh, 0.0f) == S_OK);
    ID3DX10MeshBuffer *held = NULL;
    CHECK(v->GetVertexBuffer(mesh, single ? 0 : 1, &held) == S_OK && held);
    void *address = NULL;
    SIZE_T size = 0;
    CHECK(held->lpVtbl->Map(held, &address, &size) == S_OK && address);
    CHECK(size == (single ? sizeof joined : sizeof coords));
    void *other = NULL;
    SIZE_T otherSize = 0;
    CHECK(FAILED(held->lpVtbl->Map(held, &other, &otherSize)));
    CHECK(FAILED(v->Optimize(mesh, OPT_COMPACT | OPT_ATTR_SORT, NULL, NULL)));
    CHECK(held->lpVtbl->Unmap(held) == S_OK);
    CHECK(FAILED(held->lpVtbl->Unmap(held)));
    CHECK(!original_buffers(mesh, flags, single));

    BYTE face_out[sizeof(UINT) * FACES + 2], vertex_out[sizeof(void *) + 2];
    memset(face_out, 0x73, sizeof face_out);
    memset(vertex_out, 0x51, sizeof vertex_out);
    CHECK(v->Optimize(mesh, OPT_COMPACT | OPT_ATTR_SORT, (UINT *)(face_out + 1),
                      (ID3D10Blob **)(vertex_out + 1)) == S_OK);
    CHECK(face_out[0] == 0x73 && face_out[sizeof face_out - 1] == 0x73);
    CHECK(vertex_out[0] == 0x51 && vertex_out[sizeof vertex_out - 1] == 0x51);
    UINT faces[FACES];
    memcpy(faces, face_out + 1, sizeof faces);
    CHECK(faces[0] == 1 && faces[1] == 0);
    CHECK(v->GetVertexCount(mesh) == USED && v->GetFaceCount(mesh) == FACES && v->GetFlags(mesh) == flags);
    ID3D10Blob *remap = NULL;
    memcpy(&remap, vertex_out + 1, sizeof remap);
    CHECK(remap && remap->lpVtbl->GetBufferSize(remap) == USED * sizeof(UINT));
    const void *ptr = remap->lpVtbl->GetBufferPointer(remap);
    CHECK(ptr);
    UINT vertices[USED], seen = 0;
    memcpy(vertices, ptr, sizeof vertices);
    Params new_params[USED];
    Points new_coords[USED];
    Combined new_joined[USED];
    for (UINT i = 0; i < USED; i++) {
        UINT old = vertices[i];
        CHECK(old < N && old != 3 && !(seen & (1u << old)));
        seen |= 1u << old;
        new_params[i] = params[old];
        new_coords[i] = coords[old];
        new_joined[i] = joined[old];
    }
    CHECK(seen == 0x77);
    CHECK(!reordered_indices(mesh, flags, faces, vertices));
    if (single)
        CHECK(!vertex_stream(mesh, 0, new_joined, sizeof new_joined));
    else {
        CHECK(!vertex_stream(mesh, 0, new_params, sizeof new_params));
        CHECK(!vertex_stream(mesh, 1, new_coords, sizeof new_coords));
    }
    const UINT sorted[] = {7, 29};
    ID3DX10MeshBuffer *ab = NULL;
    CHECK(v->GetAttributeBuffer(mesh, &ab) == S_OK && !contents(ab, sorted, sizeof sorted));
    ab->lpVtbl->Release(ab);
    CHECK(v->Release(mesh) == 0);
    // Independent references retain the original stream and remap after
    // optimization and final mesh release.
    if (single)
        CHECK(!contents(held, joined, sizeof joined));
    else
        CHECK(!contents(held, coords, sizeof coords));
    CHECK(held->lpVtbl->Release(held) == 0);
    CHECK(!memcmp(remap->lpVtbl->GetBufferPointer(remap), vertices, sizeof vertices));
    CHECK(remap->lpVtbl->Release(remap) == 0);
    return 0;
}

static int weld_buffers(ID3DX10Mesh *mesh, const UINT *representatives, BOOL paired) {
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    ID3DX10MeshBuffer *r = NULL, *a = NULL;
    const UINT boundary = ~0u;
    const UINT edges[] = {paired ? 1u : boundary, boundary, boundary,
                          paired ? 0u : boundary, boundary, boundary};
    CHECK(v->GetPointRepBuffer(mesh, &r) == S_OK && r);
    CHECK(!contents(r, representatives, N * sizeof(UINT)));
    CHECK(v->GetAdjacencyBuffer(mesh, &a) == S_OK && a);
    CHECK(!contents(a, edges, sizeof edges));
    r->lpVtbl->Release(r);
    a->lpVtbl->Release(a);
    return 0;
}

static int weld(ID3DX10Mesh *mesh) {
    // The two triangles use disjoint indices 6,1,4 and 5,0,2.
    // Join opposite directed edges and an unused vertex (3) to vertex 2.
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    const UINT identity[] = {0, 1, 2, 3, 4, 5, 6};
    const UINT exact[] = {0, 1, 2, 2, 4, 1, 0};
    const UINT welded[] = {0, 5, 3, 3, 4, 5, 0};
    const D3DXVECTOR3 seam[] = {{0, 0, 0}, {1, 0, 0}, {1, -1, 0}, {1, -1, 0},
                                {0, 1, 0}, {1, 0, 0}, {0, 0, 0}};
    Points local[N];
    memcpy(local, coords, sizeof local);
    for (UINT i = 0; i < N; i++)
        local[i].pos = seam[i];
    CHECK(v->SetVertexData(mesh, 1, local) == S_OK);
    CHECK(v->GenerateAdjacencyAndPointReps(mesh, 0.f) == S_OK);
    CHECK(!weld_buffers(mesh, exact, TRUE));
    CHECK(FAILED(v->GenerateAdjacencyAndPointReps(mesh, -1.f)));
    CHECK(!weld_buffers(mesh, exact, TRUE));

    // The distance must be strictly less than the single-precision argument.
    local[0].pos.x += 0.125f;
    local[5].pos.x += 0.125f;
    local[3].pos.x += 0.125f;
    CHECK(v->SetVertexData(mesh, 1, local) == S_OK);
    CHECK(v->GenerateAdjacencyAndPointReps(mesh, 0.125f) == S_OK);
    CHECK(!weld_buffers(mesh, identity, FALSE));
    CHECK(v->GenerateAdjacencyAndPointReps(mesh, 0.126f) == S_OK);
    CHECK(!weld_buffers(mesh, welded, TRUE));

    // Adjacent corners of a single face must stay separate even at the
    // same position. No other vertex in this layout coincides with them.
    memcpy(local, coords, sizeof local);
    local[1].pos = local[6].pos;
    CHECK(v->SetVertexData(mesh, 1, local) == S_OK);
    CHECK(v->GenerateAdjacencyAndPointReps(mesh, 0.f) == S_OK);
    CHECK(!weld_buffers(mesh, identity, FALSE));
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryA("d3dx10_43.dll");
    CHECK(dll);
    PFN_CREATE create = (void *)GetProcAddress(dll, "D3DX10CreateMesh");
    CHECK(create);
    static ID3D10DeviceVtbl vt = {.QueryInterface = query, .AddRef = add, .Release = drop};
    device.lpVtbl = &vt;
    for (UINT i = 0; i < N; i++) {
        params[i] = (Params){0xff000033u + (i << 8), {(float)i, 100.f + (float)i}};
        coords[i] = (Points){points[i], {(float)i + 200.f, (float)i + 300.f}};
        joined[i] = (Combined){coords[i], params[i]};
    }
    ID3DX10Mesh *original = NULL, *wide = NULL, *back = NULL;
    D3D10_INPUT_ELEMENT_DESC invalid[4];
    memcpy(invalid, split, sizeof invalid);
    invalid[2].AlignedByteOffset = 0; // overlaps COLOR in slot 0.
    CHECK(FAILED(create(&device, invalid, 4, "POSITION", N, FACES, 0, &original)) && !original);
    CHECK(create(&device, split, 4, "POSITION", N, FACES, 0, &original) == S_OK && original);
    const ID3DX10MeshVtbl *v = original->lpVtbl;
    ID3DX10Mesh *alias = NULL;
    CHECK(v->QueryInterface(original, &iid_mesh, (void **)&alias) == S_OK && alias == original);
    CHECK(v->Release(alias) > 0);
    BYTE odd[sizeof(short_indices) + 1];
    memcpy(odd + 1, short_indices, sizeof short_indices);
    CHECK(v->SetVertexData(original, 0, params) == S_OK);
    CHECK(v->SetVertexData(original, 1, coords) == S_OK);
    CHECK(v->SetIndexData(original, odd + 1, USED) == S_OK);
    CHECK(v->SetAttributeData(original, attrib) == S_OK);
    CHECK(!original_buffers(original, 0, FALSE));
    CHECK(v->CloneMesh(original, MESH_32BIT, "position", combined, 4, &wide) == S_OK && wide);
    CHECK(!original_buffers(wide, MESH_32BIT, TRUE));
    CHECK(wide->lpVtbl->CloneMesh(wide, 0, "POSITION", split, 4, &back) == S_OK && back);
    CHECK(!original_buffers(back, 0, FALSE));
    CHECK(!optimize(original, 0, FALSE));
    CHECK(!original_buffers(wide, MESH_32BIT, TRUE));
    CHECK(!optimize(wide, MESH_32BIT, TRUE));
    CHECK(!original_buffers(back, 0, FALSE));
    CHECK(!weld(back));
    CHECK(back->lpVtbl->Release(back) == 0);
    CHECK(refs == 1 && adds == drops && adds && !bad);
    CHECK(FreeLibrary(dll));
    puts("PASS d3dx10_mesh_opt");
    return 0;
}
