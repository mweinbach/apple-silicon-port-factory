#define PROBE_MESH_DEVICE 1
// SPDX-License-Identifier: LGPL-2.1-or-later
// Win64 declarations checked against Wine 12.0-rc2 include/d3dx10mesh.h
// (C) 2021 Nikolay Sivov for CodeWeavers and Microsoft Learn's D3DX10
// method signatures. The Microsoft IntersectSubset takes pFaceIndex.
// No graphics hardware, window or runtime D3D10 device is required.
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
static int table(ID3DX10Mesh *mesh, const D3DX10_ATTRIBUTE_RANGE *ranges) {
    UINT n = 0;
    CHECK(mesh->lpVtbl->GetAttributeTable(mesh, NULL, &n) == S_OK && n == 2);
    BYTE area[2 * sizeof(*ranges) + 2];
    memset(area, 0xa5, sizeof area);
    CHECK(mesh->lpVtbl->GetAttributeTable(mesh, (D3DX10_ATTRIBUTE_RANGE *)(area + 1), &n) == S_OK && n == 2);
    CHECK(area[0] == 0xa5 && area[sizeof(area) - 1] == 0xa5 &&
          !memcmp(area + 1, ranges, n * sizeof(*ranges)));
    return 0;
}

#ifdef PROBE_MESH_DEVICE
_Static_assert(offsetof(ID3D10DeviceVtbl, CreateBuffer) == 71 * 8, "CreateBuffer");
_Static_assert(offsetof(ID3D10DeviceVtbl, IASetVertexBuffers) == 12 * 8, "IASetVertexBuffers");
_Static_assert(offsetof(ID3D10DeviceVtbl, IASetIndexBuffer) == 13 * 8, "IASetIndexBuffer");
_Static_assert(offsetof(ID3D10DeviceVtbl, IASetPrimitiveTopology) == 18 * 8, "IASetPrimitiveTopology");
_Static_assert(offsetof(ID3D10DeviceVtbl, DrawIndexed) == 8 * 8, "DrawIndexed");
_Static_assert(offsetof(ID3D10DeviceVtbl, DrawIndexedInstanced) == 14 * 8, "DrawIndexedInstanced");
_Static_assert(sizeof(D3D10_BUFFER_DESC) == 20 && sizeof(D3D10_SUBRESOURCE_DATA) == 16, "upload ABI");
typedef struct {
    ID3D10Buffer object;
    UINT refs;
    D3D10_BUFFER_DESC desc;
    BYTE bytes[48];
} TestBuffer;
static TestBuffer slots[6];
static ID3D10Buffer *bound_vertex, *bound_index;
static UINT live, uploads, draws, binds, fail_index, per_face;
#define INVALID()       \
    do {                \
        bad = __LINE__; \
        return E_FAIL;  \
    } while (0)
#define VERIFY(test)        \
    do {                    \
        if (!(test)) {      \
            bad = __LINE__; \
            return;         \
        }                   \
    } while (0)
static ULONG WINAPI buffer_add(ID3D10Buffer *obj) {
    TestBuffer *s = (TestBuffer *)obj;
    if (!s || !s->refs) {
        bad = __LINE__;
        return 0;
    }
    return ++s->refs;
}
static ULONG WINAPI buffer_drop(ID3D10Buffer *obj) {
    TestBuffer *s = (TestBuffer *)obj;
    if (!s || !s->refs || !live) {
        bad = __LINE__;
        return 0;
    }
    if (!--s->refs)
        live--;
    return s->refs;
}
static HRESULT WINAPI buffer_query(ID3D10Buffer *obj, REFIID iid, void **out) {
    if (!out || !iid || !obj)
        return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &iid_unknown, 16) &&
        (iid->Data1 < 0x9b7e4c00 || iid->Data1 > 0x9b7e4c02 || memcmp(&iid->Data2, &iid_device.Data2, 12)))
        return E_NOINTERFACE;
    buffer_add(obj);
    *out = obj;
    return S_OK;
}
static void WINAPI buffer_desc(ID3D10Buffer *obj, D3D10_BUFFER_DESC *desc) {
    VERIFY(obj && desc && ((TestBuffer *)obj)->refs);
    *desc = ((TestBuffer *)obj)->desc;
}
static HRESULT WINAPI upload(ID3D10Device *self, const D3D10_BUFFER_DESC *desc,
                             const D3D10_SUBRESOURCE_DATA *data, ID3D10Buffer **out) {
    static ID3D10BufferVtbl vt = {
        .QueryInterface = buffer_query, .AddRef = buffer_add, .Release = buffer_drop, .GetDesc = buffer_desc};
    if (self != &device || !out || !desc || !data || !data->pSysMem || data->SysMemPitch ||
        data->SysMemSlicePitch)
        INVALID();
    if (desc->Usage != D3D10_USAGE_DEFAULT || desc->CPUAccessFlags || desc->MiscFlags)
        INVALID();
    UINT kind = (uploads++ & 1) ? D3D10_BIND_INDEX_BUFFER : D3D10_BIND_VERTEX_BUFFER;
    if (desc->BindFlags != kind || desc->ByteWidth != (kind == D3D10_BIND_VERTEX_BUFFER ? 48u : 8 * per_face))
        INVALID();
    if (!desc->ByteWidth || desc->ByteWidth > sizeof(slots[0].bytes))
        INVALID();
    *out = NULL;
    if (fail_index && kind == D3D10_BIND_INDEX_BUFFER)
        return E_OUTOFMEMORY;
    for (size_t i = 0; i < sizeof slots / sizeof slots[0]; i++) {
        TestBuffer *s = &slots[i];
        if (s->refs)
            continue;
        s->object.lpVtbl = &vt;
        s->refs = 1;
        s->desc = *desc;
        live++;
        memcpy(s->bytes, data->pSysMem, desc->ByteWidth);
        *out = &s->object;
        return S_OK;
    }
    return E_OUTOFMEMORY;
}
static void WINAPI bind_vertices(ID3D10Device *self, UINT start, UINT count, ID3D10Buffer *const *buffers,
                                 const UINT *strides, const UINT *offsets) {
    VERIFY(self == &device && start == 0 && count == 1 && buffers && strides && offsets);
    VERIFY(binds == 0 && buffers[0] == bound_vertex && strides[0] == 12 && offsets[0] == 0);
    binds++;
}
static void WINAPI bind_index(ID3D10Device *self, ID3D10Buffer *index, DXGI_FORMAT fmt, UINT offset) {
    VERIFY(self == &device && binds == 1 && index == bound_index && fmt == DXGI_FORMAT_R32_UINT && !offset);
    binds++;
}
static void WINAPI topology(ID3D10Device *self, D3D10_PRIMITIVE_TOPOLOGY kind) {
    VERIFY(self == &device && binds == 2);
    VERIFY(kind == (per_face == 6 ? D3D10_PRIMITIVE_TOPOLOGY_TRIANGLELIST_ADJ
                                  : D3D10_PRIMITIVE_TOPOLOGY_TRIANGLELIST));
    binds++;
}
static void WINAPI indexed(ID3D10Device *self, UINT count, UINT start, INT base) {
    VERIFY(self == &device && binds == 3 && draws == 0 && count == per_face && start == 0 && base == 0);
    binds = 0;
    draws++;
}
static void WINAPI indexed_instances(ID3D10Device *self, UINT count, UINT instances, UINT start, INT base,
                                     UINT first) {
    VERIFY(self == &device && binds == 3 && draws == 1 && count == per_face && start == per_face &&
           base == 0);
    VERIFY(instances == 5 && first == 9);
    binds = 0;
    draws++;
}
static int device_buffers(ID3DX10Mesh *mesh, const void *vertices, const void *indices, UINT width) {
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    CHECK(!live && !binds && !bad);
    per_face = width;
    uploads = draws = 0;
    fail_index = 1;
    CHECK(v->CommitToDevice(mesh) == E_OUTOFMEMORY && uploads == 2 && !live && !bad);
    fail_index = 0;
    CHECK(v->CommitToDevice(mesh) == S_OK && uploads == 4 && live == 2 && !bad);
    CHECK(v->GetDeviceVertexBuffer(mesh, 0, &bound_vertex) == S_OK && bound_vertex);
    CHECK(v->GetDeviceIndexBuffer(mesh, &bound_index) == S_OK && bound_index && bound_index != bound_vertex);
    TestBuffer *vb = (TestBuffer *)bound_vertex, *ib = (TestBuffer *)bound_index;
    CHECK(vb->refs == 2 && ib->refs == 2 && vb->desc.ByteWidth == 48 && ib->desc.ByteWidth == width * 8);
    CHECK(!memcmp(vertices, vb->bytes, 48) && !memcmp(indices, ib->bytes, width * 8));
    CHECK(v->DrawSubset(mesh, 3) == S_OK && draws == 1 && !bad);
    CHECK(v->DrawSubsetInstanced(mesh, 7, 5, 9) == S_OK && draws == 2 && !binds && !bad);
    CHECK(v->Discard(mesh, 0x10) == S_OK && live == 2 && vb->refs == 1 && ib->refs == 1);
    CHECK(!memcmp(vertices, vb->bytes, 48) && !memcmp(indices, ib->bytes, width * 8));
    CHECK(bound_vertex->lpVtbl->Release(bound_vertex) == 0 && live == 1);
    CHECK(bound_index->lpVtbl->Release(bound_index) == 0 && !live && !bad);
    bound_vertex = bound_index = NULL;
    return 0;
}
#endif
static int intersect(ID3DX10Mesh *mesh) {
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    D3DXVECTOR3 ray = {.25f, .125f, 2.f}, dir = {0.f, 0.f, -1.f};
    UINT hits = ~0u, face = ~0u;
    float u = -1.f, b = -1.f, dist = -1.f;
    ID3D10Blob *all = NULL;
    CHECK(v->Intersect(mesh, &ray, &dir, &hits, &face, &u, &b, &dist, &all) == S_OK);
    CHECK(hits == 1 && face == 0 && u == .25f && b == .125f && dist == 2.f);
    CHECK(all && all->lpVtbl->GetBufferSize(all) == sizeof(D3DX10_INTERSECT_INFO));
    D3DX10_INTERSECT_INFO point;
    memcpy(&point, all->lpVtbl->GetBufferPointer(all), sizeof point);
    CHECK(point.FaceIndex == face && point.U == u && point.V == b && point.Dist == dist);
    all->lpVtbl->Release(all);
    all = NULL;
    ray.x = .75f;
    ray.y = .875f;
    hits = ~0u;
    face = ~0u;
    CHECK(v->IntersectSubset(mesh, 7, &ray, &dir, &hits, &face, &u, &b, &dist, &all) == S_OK);
    CHECK(hits == 1 && face == 1 && u == .125f && b == .625f && dist == 2.f);
    CHECK(all && all->lpVtbl->GetBufferSize(all) == sizeof point);
    memcpy(&point, all->lpVtbl->GetBufferPointer(all), sizeof point);
    CHECK(point.FaceIndex == 1 && point.U == u && point.V == b && point.Dist == dist);
    all->lpVtbl->Release(all);
    hits = ~0u;
    CHECK(v->IntersectSubset(mesh, 3, &ray, &dir, &hits, &face, &u, &b, &dist, NULL) == S_OK && hits == 0);
    ray.x = 8.f;
    hits = ~0u;
    CHECK(v->Intersect(mesh, &ray, &dir, &hits, &face, &u, &b, &dist, NULL) == S_OK && hits == 0);
    return 0;
}
static int adjacency(ID3DX10Mesh *mesh) {
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    const UINT adj[] = {~0u, 1, ~0u, 0, ~0u, ~0u}, reps[] = {0, 1, 2, 3};
    ID3DX10MeshBuffer *ab = NULL, *pb = NULL;
    CHECK(v->GenerateAdjacencyAndPointReps(mesh, .001f) == S_OK);
    CHECK(v->GetAdjacencyBuffer(mesh, &ab) == S_OK && !contents(ab, adj, sizeof adj));
    CHECK(v->GetPointRepBuffer(mesh, &pb) == S_OK && !contents(pb, reps, sizeof reps));
    CHECK(v->Discard(mesh, DISCARD_REPS | DISCARD_ADJACENCY) == S_OK);
    // Independently retained CPU buffers remain usable after Discard.
    CHECK(!contents(ab, adj, sizeof adj) && !contents(pb, reps, sizeof reps));
    ab->lpVtbl->Release(ab);
    pb->lpVtbl->Release(pb);
    CHECK(v->SetPointRepData(mesh, reps) == S_OK);
    CHECK(v->SetAdjacencyData(mesh, adj) == S_OK);
    CHECK(v->GetAdjacencyBuffer(mesh, &ab) == S_OK && !contents(ab, adj, sizeof adj));
    CHECK(v->GetPointRepBuffer(mesh, &pb) == S_OK && !contents(pb, reps, sizeof reps));
    ab->lpVtbl->Release(ab);
    pb->lpVtbl->Release(pb);
    return 0;
}
static int geometry_indices(ID3DX10Mesh *mesh) {
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    const UINT base[] = {0, 1, 2, 2, 1, 3};
    CHECK(v->GenerateAdjacencyAndPointReps(mesh, 0.f) == S_OK);
    CHECK(v->GenerateGSAdjacency(mesh) == S_OK);
    CHECK((v->GetFlags(mesh) & 4) != 0);
    ID3DX10MeshBuffer *ib = NULL;
    CHECK(v->GetIndexBuffer(mesh, &ib) == S_OK && ib && ib->lpVtbl->GetSize(ib) == 12 * 4);
    void *data = NULL;
    SIZE_T size = 0;
    CHECK(ib->lpVtbl->Map(ib, &data, &size) == S_OK && data && size == 12 * 4);
    UINT expanded[12];
    memcpy(expanded, data, sizeof expanded);
    for (UINT i = 0; i < 6; i++)
        CHECK(expanded[i * 2] == base[i] && expanded[i * 2 + 1] < 4);
    // Shared edge (1,2) has vertex 3 opposite it in face 1, and vice versa.
    CHECK(expanded[3] == 3 && expanded[7] == 0);
    CHECK(ib->lpVtbl->Unmap(ib) == S_OK);
    ib->lpVtbl->Release(ib);
    return 0;
}
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx10_43.dll");
    CHECK(lib);
    PFN_CREATE create = (void *)GetProcAddress(lib, "D3DX10CreateMesh");
    CHECK(create);
    static ID3D10DeviceVtbl table_device = {
        .QueryInterface = query,
        .AddRef = add,
        .Release = drop,
#ifdef PROBE_MESH_DEVICE
        .CreateBuffer = upload,
        .IASetVertexBuffers = bind_vertices,
        .IASetIndexBuffer = bind_index,
        .IASetPrimitiveTopology = topology,
        .DrawIndexed = indexed,
        .DrawIndexedInstanced = indexed_instances,
#endif
    };
    device.lpVtbl = &table_device;
    char semantic[] = "POSITION";
    D3D10_INPUT_ELEMENT_DESC desc = {
        semantic, 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D10_INPUT_PER_VERTEX_DATA, 0};
    BYTE odd[sizeof(desc) + 2];
    memcpy(odd + 1, &desc, sizeof desc);
    const D3DXVECTOR3 vertices[] = {{0, 0, 0}, {1, 0, 0}, {0, 1, 0}, {1, 1, 0}};
    const UINT indices[] = {0, 1, 2, 2, 1, 3}, attributes[] = {3, 7};
    const D3DX10_ATTRIBUTE_RANGE ranges[] = {{3, 0, 1, 0, 3}, {7, 1, 1, 1, 3}};
    ID3DX10Mesh *mesh = NULL;
    CHECK(FAILED(create(NULL, &desc, 1, semantic, 4, 2, MESH_32BIT, &mesh)) && !mesh);
    CHECK(FAILED(create(&device, &desc, 0, semantic, 4, 2, MESH_32BIT, &mesh)) && !mesh);
    CHECK(refs == 1 && !bad);
    BYTE out[10];
    memset(out, 0x55, sizeof out);
    CHECK(create(&device, (const D3D10_INPUT_ELEMENT_DESC *)(odd + 1), 1, semantic, 4, 2, MESH_32BIT,
                 (ID3DX10Mesh **)(out + 1)) == S_OK);
    memcpy(&mesh, out + 1, 8);
    CHECK(out[0] == 0x55 && out[9] == 0x55 && mesh && refs > 1 && !bad);
    const ID3DX10MeshVtbl *v = mesh->lpVtbl;
    CHECK(v && v->GetVertexCount(mesh) == 4 && v->GetFaceCount(mesh) == 2 &&
          v->GetVertexBufferCount(mesh) == 1);
    CHECK(v->GetFlags(mesh) == MESH_32BIT);
    ID3DX10Mesh *alias = NULL;
    CHECK(v->QueryInterface(mesh, &iid_mesh, (void **)&alias) == S_OK && alias == mesh);
    CHECK(v->Release(alias) > 0);
    alias = NULL;
    CHECK(v->QueryInterface(mesh, &iid_buffer, (void **)&alias) == E_NOINTERFACE && !alias);
    const D3D10_INPUT_ELEMENT_DESC *copy = NULL;
    UINT count = 0;
    semantic[0] = 'X';
    memset(odd, 0xee, sizeof odd);
    CHECK(v->GetVertexDescription(mesh, &copy, &count) == S_OK && copy && count == 1);
    CHECK(!strcmp(copy->SemanticName, "POSITION") && !copy->SemanticIndex &&
          copy->Format == DXGI_FORMAT_R32G32B32_FLOAT);
    CHECK(copy->InputSlot == 0 && copy->AlignedByteOffset == 0 &&
          copy->InputSlotClass == D3D10_INPUT_PER_VERTEX_DATA);
    semantic[0] = 'P';
    BYTE raw[sizeof(vertices) + 2];
    memcpy(raw + 1, vertices, sizeof vertices);
    CHECK(FAILED(v->SetVertexData(mesh, 1, raw + 1)));
    CHECK(v->SetVertexData(mesh, 0, raw + 1) == S_OK);
    memset(raw, 0xcd, sizeof raw);
    CHECK(v->SetIndexData(mesh, indices, 6) == S_OK);
    CHECK(v->SetAttributeData(mesh, attributes) == S_OK);
    ID3DX10MeshBuffer *vb = NULL, *ib = NULL, *ab = NULL;
    CHECK(v->GetVertexBuffer(mesh, 0, &vb) == S_OK && !contents(vb, vertices, sizeof vertices));
    CHECK(v->GetIndexBuffer(mesh, &ib) == S_OK && !contents(ib, indices, sizeof indices));
    CHECK(v->GetAttributeBuffer(mesh, &ab) == S_OK && !contents(ab, attributes, sizeof attributes));
    ib->lpVtbl->Release(ib);
    CHECK(v->SetAttributeTable(mesh, ranges, 2) == S_OK && !table(mesh, ranges));
    CHECK(v->Discard(mesh, DISCARD_ATTRIBUTES) == S_OK);
    CHECK(v->GenerateAttributeBufferFromTable(mesh) == S_OK);
    CHECK(!contents(ab, attributes, sizeof attributes));
    ab->lpVtbl->Release(ab);
    CHECK(v->GetAttributeBuffer(mesh, &ab) == S_OK && !contents(ab, attributes, sizeof attributes));
    ab->lpVtbl->Release(ab);
    CHECK(!adjacency(mesh) && !intersect(mesh));
#ifdef PROBE_MESH_DEVICE
    CHECK(!device_buffers(mesh, vertices, indices, 3));
#endif
    ID3DX10Mesh *clone = NULL;
    CHECK(v->CloneMesh(mesh, MESH_32BIT, semantic, &desc, 1, &clone) == S_OK && clone && clone != mesh);
    CHECK(clone->lpVtbl->GetFaceCount(clone) == 2 && clone->lpVtbl->GetVertexCount(clone) == 4);
    // Modify the original after cloning and inspect both buffers again.
    SIZE_T n = 0;
    void *mapped = NULL;
    CHECK(vb->lpVtbl->Map(vb, &mapped, &n) == S_OK && mapped && n == sizeof(vertices));
    D3DXVECTOR3 changed[4];
    memcpy(changed, vertices, sizeof vertices);
    changed[0].x = -1.f;
    memcpy(mapped, changed, sizeof changed);
    CHECK(vb->lpVtbl->Unmap(vb) == S_OK && !contents(vb, changed, sizeof changed));
    CHECK(v->Discard(mesh, DISCARD_TABLE) == S_OK);
    count = ~0u;
    CHECK(FAILED(v->GetAttributeTable(mesh, NULL, &count)) || count == 0);
    CHECK(v->Release(mesh) == 0);
    CHECK(!contents(vb, changed, sizeof changed));
    vb->lpVtbl->Release(vb);
    CHECK(clone->lpVtbl->GetVertexBuffer(clone, 0, &vb) == S_OK && !contents(vb, vertices, sizeof vertices));
    CHECK(clone->lpVtbl->GetIndexBuffer(clone, &ib) == S_OK && !contents(ib, indices, sizeof indices));
    vb->lpVtbl->Release(vb);
    ib->lpVtbl->Release(ib);
    CHECK(!intersect(clone) && !geometry_indices(clone));
#ifdef PROBE_MESH_DEVICE
    CHECK(clone->lpVtbl->GetIndexBuffer(clone, &ib) == S_OK && ib);
    CHECK(ib->lpVtbl->Map(ib, &mapped, &n) == S_OK && mapped && n == 48);
    UINT expanded[12];
    memcpy(expanded, mapped, n);
    CHECK(ib->lpVtbl->Unmap(ib) == S_OK);
    ib->lpVtbl->Release(ib);
    CHECK(!device_buffers(clone, vertices, expanded, 6));
#endif
    CHECK(clone->lpVtbl->Release(clone) == 0);
    CHECK(refs == 1 && adds == drops && adds && !bad);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx10_mesh");
    return 0;
}
