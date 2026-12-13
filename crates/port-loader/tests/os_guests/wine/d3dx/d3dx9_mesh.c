// D3DX9 CPU-only mesh remapping, tessellation sizes, declarations, normals
// and a multi-hit ray through a caller-owned ID3DXBaseMesh.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(sym, ...)                                                     \
    HRESULT(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(lib, #sym); \
    CHECK(sym)
#define INVALID ((HRESULT)0x8876086c)
typedef struct {
    WORD stream, offset;
    BYTE type, method, usage, index;
} Elem;
typedef struct {
    float x, y, z;
} Vec3;
typedef struct {
    Vec3 p, n;
} Vertex;
typedef struct {
    DWORD face;
    float u, v, distance;
} Hit;
typedef struct {
    void **vt;
    Vertex vb[6];
    WORD ib[6];
    DWORD locks;
} Mesh;
typedef struct {
    void **vt;
} Blob;

static DWORD WINAPI faces(Mesh *m) {
    (void)m;
    return 2;
}
static DWORD WINAPI vertices(Mesh *m) {
    (void)m;
    return 6;
}
static DWORD WINAPI stride(Mesh *m) {
    (void)m;
    return sizeof(Vertex);
}
static DWORD WINAPI options(Mesh *m) {
    (void)m;
    return 0;
}
static HRESULT WINAPI declaration(Mesh *m, Elem *out) {
    (void)m;
    Elem decl[] = {{0, 0, 2, 0, 0, 0}, {0, 12, 2, 0, 3, 0}, {255, 0, 17, 0, 0, 0}};
    memcpy(out, decl, sizeof decl);
    return S_OK;
}
static HRESULT WINAPI lock_v(Mesh *m, DWORD flags, void **out) {
    if ((flags & ~16u) || (m->locks & 1))
        return E_FAIL;
    *out = m->vb;
    m->locks |= 1;
    return S_OK;
}
static HRESULT WINAPI lock_i(Mesh *m, DWORD flags, void **out) {
    if ((flags & ~16u) || (m->locks & 2))
        return E_FAIL;
    *out = m->ib;
    m->locks |= 2;
    return S_OK;
}
static HRESULT WINAPI unlock_v(Mesh *m) {
    m->locks &= ~1u;
    return S_OK;
}
static HRESULT WINAPI unlock_i(Mesh *m) {
    m->locks &= ~2u;
    return S_OK;
}
static HRESULT WINAPI subsets(Mesh *m, DWORD *out, DWORD *count) {
    (void)m;
    if (out) {
        const DWORD rows[] = {7, 0, 1, 0, 3, 8, 1, 1, 3, 3};
        if (*count < 2)
            return E_FAIL;
        memcpy(out, rows, sizeof rows);
    }
    *count = 2;
    return S_OK;
}

int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXOptimizeFaces, const void *, UINT, UINT, BOOL, DWORD *);
    BIND(D3DXOptimizeVertices, const void *, UINT, UINT, BOOL, DWORD *);
    BIND(D3DXRectPatchSize, const float *, DWORD *, DWORD *);
    BIND(D3DXTriPatchSize, const float *, DWORD *, DWORD *);
    BIND(D3DXGenerateOutputDecl, Elem *, const Elem *);
    BIND(D3DXComputeNormals, Mesh *, const DWORD *);
    BIND(D3DXValidMesh, Mesh *, const DWORD *, Blob **);
    BIND(D3DXIntersect, Mesh *, const Vec3 *, const Vec3 *, BOOL *, DWORD *, float *, float *, float *,
         Blob **, DWORD *);
    BIND(D3DXIntersectSubset, Mesh *, DWORD, const Vec3 *, const Vec3 *, BOOL *, DWORD *, float *, float *,
         float *, Blob **, DWORD *);

    const WORD indices[] = {2, 0, 1, 1, 0, 3};
    DWORD remap[4] = {0};
    CHECK(D3DXOptimizeFaces(indices, 2, 4, FALSE, remap) == S_OK && remap[0] == 1 && remap[1] == 0);
    CHECK(D3DXOptimizeFaces(indices, 65536, 4, FALSE, remap) == INVALID);
    CHECK(D3DXOptimizeVertices(indices, 2, 4, FALSE, remap) == S_OK);
    CHECK(remap[0] == 2 && remap[1] == 0 && remap[2] == 1 && remap[3] == 3);
    CHECK(D3DXOptimizeVertices(indices, 0, 4, FALSE, remap) == INVALID);
    const float quads[] = {2, 4, 2, 4}, tris[] = {4, 4, 4};
    DWORD nf, nv;
    CHECK(D3DXRectPatchSize(quads, &nf, &nv) == S_OK && nf == 16 && nv == 15);
    CHECK(D3DXTriPatchSize(tris, &nf, &nv) == S_OK && nf == 16 && nv == 15);
    Elem decl[] = {{0, 0, 2, 0, 0, 0}, {0, 0, 2, 3, 3, 0}, {0, 0, 17, 4, 5, 0}, {255, 0, 17, 0, 0, 0}};
    Elem output[4];
    CHECK(D3DXGenerateOutputDecl(output, decl) == S_OK);
    CHECK(output[1].offset == 12 && output[1].type == 2 && output[1].method == 0 && output[1].usage == 3);
    CHECK(output[2].offset == 24 && output[2].type == 1 && output[2].method == 0 && output[3].stream == 255);

    void *slots[24] = {[4] = faces,   [5] = vertices,  [7] = declaration, [8] = stride,    [9] = options,
                       [15] = lock_v, [16] = unlock_v, [17] = lock_i,     [18] = unlock_i, [19] = subsets};
    Mesh m = {.vt = slots,
              .vb = {{{0, 0, 2}, {0}},
                     {{1, 0, 2}, {0}},
                     {{0, 1, 2}, {0}},
                     {{0, 0, 1}, {0}},
                     {{1, 0, 1}, {0}},
                     {{0, 1, 1}, {0}}},
              .ib = {0, 1, 2, 3, 4, 5}};
    DWORD adjacency[6] = {~0u, ~0u, ~0u, ~0u, ~0u, ~0u};
    Blob *errors = NULL;
    CHECK(D3DXValidMesh(&m, adjacency, &errors) == S_OK && !errors && !m.locks);
    m.ib[3] = 1;
    CHECK(D3DXValidMesh(&m, adjacency, &errors) == (HRESULT)0x88760b55 && errors && !m.locks);
    DWORD length = ((DWORD(WINAPI *)(Blob *))errors->vt[4])(errors);
    const char *message = ((const char *(WINAPI *)(Blob *))errors->vt[3])(errors);
    CHECK(length > 8 && message && message[length - 1] == 0 && strstr(message, "bow-tie"));
    CHECK(((DWORD(WINAPI *)(Blob *))errors->vt[2])(errors) == 0);
    m.ib[3] = 3;
    CHECK(D3DXComputeNormals(&m, NULL) == S_OK && !m.locks);
    for (int i = 0; i < 6; ++i)
        CHECK(m.vb[i].n.x == 0 && m.vb[i].n.y == 0 && m.vb[i].n.z == 1);
    Vec3 origin = {0.25f, 0.5f, 0}, dir = {0, 0, 1};
    BOOL hit = FALSE;
    DWORD face = ~0u, count = 0;
    float u, v, d;
    Blob *all = NULL;
    CHECK(D3DXIntersect(&m, &origin, &dir, &hit, &face, &u, &v, &d, &all, &count) == S_OK);
    CHECK(!m.locks && hit && face == 1 && count == 2 && u == 0.25f && v == 0.5f && d == 1 && all);
    CHECK(((DWORD(WINAPI *)(Blob *))all->vt[4])(all) == 2 * sizeof(Hit));
    Hit *records = ((Hit * (WINAPI *)(Blob *)) all->vt[3])(all);
    CHECK(records[0].face == 0 && records[0].distance == 2 && records[1].face == 1 &&
          records[1].distance == 1);
    CHECK(((DWORD(WINAPI *)(Blob *))all->vt[2])(all) == 0);
    CHECK(D3DXIntersectSubset(&m, 7, &origin, &dir, &hit, &face, &u, &v, &d, NULL, &count) == S_OK);
    CHECK(!m.locks && hit && face == 0 && count == 1 && d == 2);
    count = 77;
    CHECK(D3DXIntersectSubset(&m, 11, &origin, &dir, &hit, &face, &u, &v, &d, NULL, &count) == S_OK);
    CHECK(!m.locks && !hit && count == 77);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_mesh");
    return 0;
}
