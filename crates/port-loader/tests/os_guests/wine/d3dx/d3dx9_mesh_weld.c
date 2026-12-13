// Win64 D3DXWeldVertices over a caller-owned pair of triangles.
// The GenerateAdjacency callback consumes epsilon through XMM1.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#define REJECT(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
static ID3DXMesh mesh;
static ID3DXBuffer buffer;
static BYTE vb[2 + 144], ib[2 + 24], ab[2 + 8];
static const float original[6][6] = {{0, 1, 0, 0, 0, 1},     {1, 1, 0, 0, 0, 1}, {0, 0, 0, 0, 0, 1},
                                     {1, 1, 0, 0, .5f, .5f}, {1, 0, 0, 0, 0, 1}, {0, 0, 0, .2f, .4f, .4f}};
static const DWORD neighbors[6] = {~0u, 1, ~0u, ~0u, ~0u, 0};
static DWORD remap[6], bad, fail_at, locked, generated, optimized, refs, nv;
static DWORD WINAPI faces(ID3DXMesh *p) {
    return p == &mesh ? 2 : 0;
}
static DWORD WINAPI vertices(ID3DXMesh *p) {
    return p == &mesh ? nv : 0;
}
static DWORD WINAPI stride(ID3DXMesh *p) {
    return p == &mesh ? 24 : 0;
}
static DWORD WINAPI options(ID3DXMesh *p) {
    return p == &mesh ? D3DXMESH_32BIT : 0;
}
static HRESULT WINAPI decl(ID3DXMesh *p, D3DVERTEXELEMENT9 *out) {
    REJECT(p != &mesh || !out);
    const D3DVERTEXELEMENT9 elements[] = {
        {0, 0, D3DDECLTYPE_FLOAT3, D3DDECLMETHOD_DEFAULT, D3DDECLUSAGE_POSITION, 0},
        {0, 12, D3DDECLTYPE_FLOAT3, D3DDECLMETHOD_DEFAULT, D3DDECLUSAGE_NORMAL, 0},
        D3DDECL_END()};
    memcpy(out, elements, sizeof elements);
    return S_OK;
}
static HRESULT WINAPI generate(ID3DXMesh *p, float epsilon, DWORD *out) {
    REJECT(p != &mesh || !out || epsilon != 1.e-6f || locked);
    if (fail_at == 22)
        return E_FAIL;
    memcpy(out, neighbors, sizeof neighbors);
    generated++;
    return S_OK;
}
static HRESULT WINAPI reps(ID3DXMesh *p, const DWORD *input, DWORD *out) {
    REJECT(p != &mesh || !input || !out || memcmp(input, neighbors, sizeof neighbors));
    DWORD value[6] = {0, 1, 2, 1, 4, 2};
    if (fail_at == 21)
        value[3] = 9;
    memcpy(out, value, sizeof value);
    return S_OK;
}
static HRESULT WINAPI lock_v(ID3DXMesh *p, DWORD flags, void **out) {
    REJECT(p != &mesh || !out || flags || (locked & 1));
    if (fail_at == 15)
        return E_FAIL;
    locked |= 1;
    *out = vb + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_v(ID3DXMesh *p) {
    REJECT(p != &mesh || !(locked & 1));
    locked &= ~1u;
    return S_OK;
}
static HRESULT WINAPI lock_i(ID3DXMesh *p, DWORD flags, void **out) {
    REJECT(p != &mesh || !out || flags || (locked & 2));
    locked |= 2;
    *out = ib + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_i(ID3DXMesh *p) {
    REJECT(p != &mesh || !(locked & 2));
    locked &= ~2u;
    return S_OK;
}
static HRESULT WINAPI lock_a(ID3DXMesh *p, DWORD flags, DWORD **out) {
    REJECT(p != &mesh || !out || (flags && flags != D3DLOCK_READONLY) || (locked & 4));
    if (fail_at == 24)
        return E_FAIL;
    locked |= 4;
    *out = (DWORD *)(ab + 1);
    return S_OK;
}
static HRESULT WINAPI unlock_a(ID3DXMesh *p) {
    REJECT(p != &mesh || !(locked & 4));
    locked &= ~4u;
    return S_OK;
}
static ULONG WINAPI release(ID3DXBuffer *p) {
    REJECT(p != &buffer || !refs);
    return --refs;
}
static void *WINAPI data(ID3DXBuffer *p) {
    return p == &buffer ? remap : NULL;
}
static DWORD WINAPI size(ID3DXBuffer *p) {
    return p == &buffer ? sizeof remap : 0;
}
static HRESULT WINAPI optimize(ID3DXMesh *p, DWORD flags, const DWORD *input, DWORD *out, DWORD *faces_out,
                               ID3DXBuffer **map) {
    REJECT(p != &mesh || flags != D3DXMESHOPT_COMPACT || !input || locked || refs || nv != 6);
    REJECT(memcmp(input, neighbors, sizeof neighbors));
    if (fail_at == 27)
        return E_FAIL;
    DWORD idx[6], inverse[6] = {0}, identity[2] = {0, 1};
    memcpy(idx, ib + 1, sizeof idx);
    for (UINT i = 0; i < 6; i++) {
        REJECT(idx[i] >= nv);
        inverse[idx[i]] = 1;
    }
    memset(remap, 255, sizeof remap);
    nv = 0;
    for (UINT i = 0; i < 6; i++)
        if (inverse[i]) {
            memmove(vb + 1 + 24 * nv, vb + 1 + 24 * i, 24);
            remap[nv] = i;
            inverse[i] = nv++;
        }
    for (UINT i = 0; i < 6; i++)
        idx[i] = inverse[idx[i]];
    memcpy(ib + 1, idx, sizeof idx);
    if (out)
        memcpy(out, input, sizeof neighbors);
    if (faces_out)
        memcpy(faces_out, identity, sizeof identity);
    if (map) {
        ID3DXBuffer *q = &buffer;
        memcpy(map, &q, sizeof q);
        refs++;
    }
    optimized++;
    return S_OK;
}
static void reset(void) {
    memset(vb, 0xcc, sizeof vb);
    memset(ib, 0xdd, sizeof ib);
    memcpy(vb + 1, original, sizeof original);
    DWORD indices[] = {0, 1, 2, 3, 4, 5};
    memcpy(ib + 1, indices, sizeof indices);
    memset(ab, 0, sizeof ab);
    nv = 6;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXWeldVertices) weld = (void *)GetProcAddress(lib, "D3DXWeldVertices");
    CHECK(weld);
    ID3DXMeshVtbl vt = {.GetNumFaces = faces,
                        .GetNumVertices = vertices,
                        .GetNumBytesPerVertex = stride,
                        .GetOptions = options,
                        .GetDeclaration = decl,
                        .GenerateAdjacency = generate,
                        .ConvertAdjacencyToPointReps = reps,
                        .LockVertexBuffer = lock_v,
                        .UnlockVertexBuffer = unlock_v,
                        .LockIndexBuffer = lock_i,
                        .UnlockIndexBuffer = unlock_i,
                        .LockAttributeBuffer = lock_a,
                        .UnlockAttributeBuffer = unlock_a,
                        .OptimizeInplace = optimize};
    ID3DXBufferVtbl bt = {.Release = release, .GetBufferPointer = data, .GetBufferSize = size};
    mesh.lpVtbl = &vt;
    buffer.lpVtbl = &bt;
    const DWORD partial = D3DXWELDEPSILONS_WELDPARTIALMATCHES;
    const D3DXWELDEPSILONS eps = {.Normals = .5f};
    BYTE raw[42], tolerance[1 + sizeof eps];
    memcpy(tolerance + 1, &eps, sizeof eps);
    const D3DXWELDEPSILONS *e = (const D3DXWELDEPSILONS *)(tolerance + 1);
    memset(raw, 0xcd, sizeof raw);
    reset();
    CHECK(weld(NULL, partial, e, NULL, NULL, NULL, NULL) == D3DERR_INVALIDCALL);
    CHECK(weld(&mesh, 0x100, e, NULL, NULL, NULL, NULL) == D3DERR_INVALIDCALL);
    DWORD failures[] = {22, 21, 24, 15, 27};
    for (UINT i = 0; i < 5; i++) {
        fail_at = failures[i];
        reset();
        CHECK(weld(&mesh, partial, e, NULL, (DWORD *)(raw + 1), NULL, NULL) ==
              (fail_at == 21 ? D3DERR_INVALIDCALL : E_FAIL));
        CHECK(!locked && !optimized && !refs && !bad && raw[1] == 0xcd);
    }
    fail_at = generated = 0;
    reset();
    CHECK(weld(&mesh, partial, e, NULL, (DWORD *)(raw + 1), (DWORD *)(raw + 25),
               (ID3DXBuffer **)(raw + 33)) == S_OK);
    CHECK(!bad && !locked && optimized == 1 && generated == 1 && refs == 1 && nv == 5);
    const DWORD expected[] = {0, 1, 2, 1, 3, 4}, map[] = {0, 1, 2, 4, 5, ~0u}, ids[] = {0, 1};
    CHECK(!memcmp(ib + 1, expected, sizeof expected) && !memcmp(vb + 1 + 72, original[4], 24));
    CHECK(!memcmp(raw + 1, neighbors, 24) && !memcmp(raw + 25, ids, 8));
    CHECK(raw[0] == 0xcd && raw[41] == 0xcd && ib[25] == 0xdd && vb[145] == 0xcc);
    ID3DXBuffer *result;
    memcpy(&result, raw + 33, sizeof result);
    CHECK(result == &buffer && result->lpVtbl->GetBufferSize(result) == sizeof map);
    CHECK(!memcmp(result->lpVtbl->GetBufferPointer(result), map, sizeof map));
    CHECK(result->lpVtbl->Release(result) == 0);
    reset();
    CHECK(weld(&mesh, partial | D3DXWELDEPSILONS_DONOTREMOVEVERTICES, e, neighbors, NULL, NULL, NULL) ==
          S_OK);
    CHECK(nv == 6 && !memcmp(vb + 1 + 72, original[1], 24) && !memcmp(vb + 1 + 120, original[5], 24));
    reset();
    CHECK(weld(&mesh, D3DXWELDEPSILONS_WELDALL, NULL, neighbors, NULL, NULL, NULL) == S_OK);
    CHECK(nv == 4 && optimized == 3 && generated == 1 && !bad && !refs && !locked);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_mesh_weld");
    return 0;
}
