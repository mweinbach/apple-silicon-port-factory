// Win64 ABI probe for D3DX9 frame traversal and caller-owned callbacks.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>

_Static_assert(sizeof(D3DXFRAME) == 96, "frame size");
_Static_assert(offsetof(D3DXFRAME, TransformationMatrix) == 8, "matrix offset");
_Static_assert(offsetof(D3DXFRAME, pMeshContainer) == 72, "mesh offset");
_Static_assert(offsetof(D3DXFRAME, pFrameSibling) == 80, "sibling offset");
_Static_assert(offsetof(D3DXFRAME, pFrameFirstChild) == 88, "child offset");
_Static_assert(sizeof(D3DXMESHCONTAINER) == 72, "container size");
_Static_assert(offsetof(D3DXMESHCONTAINER, MeshData.pMesh) == 16, "mesh object offset");
_Static_assert(offsetof(D3DXMESHCONTAINER, pNextMeshContainer) == 64, "mesh next offset");
_Static_assert(offsetof(ID3DXAllocateHierarchyVtbl, DestroyFrame) == 2 * 8, "frame slot");
_Static_assert(offsetof(ID3DXAllocateHierarchyVtbl, DestroyMeshContainer) == 3 * 8, "container slot");
_Static_assert(offsetof(ID3DXAnimationControllerVtbl, RegisterAnimationOutput) == 7 * 8, "output slot");
_Static_assert(offsetof(ID3DXMeshVtbl, LockVertexBuffer) == 15 * 8, "mesh lock slot");
_Static_assert(offsetof(ID3DXPatchMeshVtbl, GetNumVertices) == 4 * 8, "patch count slot");
_Static_assert(offsetof(ID3DXPatchMeshVtbl, LockVertexBuffer) == 12 * 8, "patch lock slot");

#define BIND(symbol)                                                      \
    __typeof__(&symbol) p##symbol = (void *)GetProcAddress(lib, #symbol); \
    CHECK(p##symbol)
static D3DXFRAME root, first, second, nested;
static D3DXMESHCONTAINER container;
static unsigned registered, disposed, locked, unlocked;
static void *order[5];

static HRESULT WINAPI output(ID3DXAnimationController *self, const char *name, D3DXMATRIX *m, D3DXVECTOR3 *s,
                             D3DXQUATERNION *r, D3DXVECTOR3 *t) {
    if (!self || !name || !m || s || r || t)
        return E_FAIL;
    if (m == &first.TransformationMatrix && name == first.Name)
        registered |= 1;
    else if (m == &second.TransformationMatrix && name == second.Name)
        registered |= 2;
    else if (m == &nested.TransformationMatrix && name == nested.Name)
        registered |= 4;
    else
        return E_FAIL;
    return S_OK;
}

static HRESULT WINAPI dispose_frame(ID3DXAllocateHierarchy *self, D3DXFRAME *f) {
    if (!self || f->pFrameFirstChild || f->pFrameSibling || disposed >= 5)
        return E_FAIL;
    order[disposed++] = f;
    return S_OK;
}

static HRESULT WINAPI dispose_container(ID3DXAllocateHierarchy *self, D3DXMESHCONTAINER *c) {
    if (!self || disposed >= 5)
        return E_FAIL;
    order[disposed++] = c;
    return S_OK;
}

static DWORD WINAPI vertices(ID3DXMesh *self) {
    return self ? 2 : 0;
}
static DWORD WINAPI stride(ID3DXMesh *self) {
    return self ? 12 : 0;
}

static HRESULT WINAPI declaration(ID3DXMesh *self, D3DVERTEXELEMENT9 *out) {
    if (!self || !out)
        return E_FAIL;
    D3DVERTEXELEMENT9 decl[] = {{0, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0}, D3DDECL_END()};
    memcpy(out, decl, sizeof(decl));
    return S_OK;
}

static HRESULT WINAPI lock_vertices(ID3DXMesh *self, DWORD flags, void **out) {
    static float points[][3] = {{-1, 0, 0}, {3, 0, 0}};
    if (!self || !out || flags != D3DLOCK_READONLY || locked != unlocked)
        return E_FAIL;
    ++locked;
    *out = points;
    return S_OK;
}

static HRESULT WINAPI unlock_vertices(ID3DXMesh *self) {
    if (!self || locked != unlocked + 1)
        return E_FAIL;
    ++unlocked;
    return S_OK;
}

int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXFrameAppendChild);
    BIND(D3DXFrameFind);
    BIND(D3DXFrameNumNamedMatrices);
    BIND(D3DXFrameRegisterNamedMatrices);
    BIND(D3DXFrameCalculateBoundingSphere);
    BIND(D3DXFrameDestroy);
    D3DXMATRIX id = {._11 = 1, ._22 = 1, ._33 = 1, ._44 = 1};
    root.TransformationMatrix = first.TransformationMatrix = second.TransformationMatrix =
        nested.TransformationMatrix = id;
    root.TransformationMatrix._41 = 10;
    first.TransformationMatrix._11 = 2;
    first.Name = "one";
    second.Name = nested.Name = "match";
    CHECK(pD3DXFrameAppendChild(&root, &first) == S_OK);
    CHECK(pD3DXFrameAppendChild(&root, &second) == S_OK);
    CHECK(pD3DXFrameAppendChild(&first, &nested) == S_OK);
    CHECK(pD3DXFrameFind(&root, "match") == &second);
    CHECK(pD3DXFrameFind(&root, NULL) == &root);
    CHECK(pD3DXFrameFind(&root, "ONE") == NULL);
    CHECK(pD3DXFrameNumNamedMatrices(&root) == 3);
    CHECK(pD3DXFrameAppendChild(&nested, &root) == D3DERR_INVALIDCALL);
    ID3DXAnimationControllerVtbl cv = {.RegisterAnimationOutput = output};
    ID3DXAnimationController controller = {&cv};
    CHECK(pD3DXFrameRegisterNamedMatrices(&root, &controller) == S_OK);
    CHECK(registered == 7);
    ID3DXMeshVtbl mv = {.GetNumVertices = vertices,
                        .GetNumBytesPerVertex = stride,
                        .GetDeclaration = declaration,
                        .LockVertexBuffer = lock_vertices,
                        .UnlockVertexBuffer = unlock_vertices};
    ID3DXMesh mesh = {&mv};
    container.MeshData.Type = D3DXMESHTYPE_MESH;
    container.MeshData.pMesh = &mesh;
    first.pMeshContainer = &container;
    D3DXVECTOR3 center;
    float radius = -1;
    CHECK(pD3DXFrameCalculateBoundingSphere(&root, &center, &radius) == S_OK);
    CHECK(center.x == 12 && center.y == 0 && center.z == 0 && radius == 4);
    CHECK(locked == 1 && unlocked == 1);
    ID3DXAllocateHierarchyVtbl av = {.DestroyFrame = dispose_frame,
                                     .DestroyMeshContainer = dispose_container};
    ID3DXAllocateHierarchy allocator = {&av};
    CHECK(pD3DXFrameDestroy(&root, &allocator) == S_OK);
    CHECK(disposed == 5 && order[0] == &second && order[1] == &nested && order[2] == &container &&
          order[3] == &first && order[4] == &root);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_frames");
    return 0;
}
