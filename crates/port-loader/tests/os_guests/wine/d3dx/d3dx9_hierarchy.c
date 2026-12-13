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
static int bad, fail, live;
static ULONG refs = 1;
static IDirect3DDevice9 device;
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
_Static_assert(sizeof(D3DXFRAME) == 96 && offsetof(D3DXFRAME, pFrameFirstChild) == 88, "frame ABI");
_Static_assert(sizeof(D3DXMESHCONTAINER) == 72 && offsetof(D3DXMESHCONTAINER, pNextMeshContainer) == 64,
               "container ABI");
_Static_assert(sizeof(D3DXMESHDATA) == 16 && offsetof(D3DXMESHDATA, pMesh) == 8, "mesh data ABI");
_Static_assert(sizeof(ID3DXAllocateHierarchyVtbl) == 4 * sizeof(void *), "allocator ABI");
_Static_assert(sizeof(ID3DXLoadUserDataVtbl) == 3 * sizeof(void *), "user callback ABI");
static ID3DXAllocateHierarchy allocator;
static ID3DXLoadUserData loader;
static UINT made, containers, released, freed, abort_at, events, fail_frame;
static D3DXFRAME frames[12];
static char names[12][32];
static D3DXMESHCONTAINER mc;
static ID3DXFileData *saved;
static void reset(void) {
    made = containers = released = freed = abort_at = events = 0;
    fail_frame = ~0u;
    memset(frames, 0, sizeof(frames));
    memset(&mc, 0, sizeof(mc));
}
static HRESULT WINAPI create_frame(ID3DXAllocateHierarchy *self, const char *name, D3DXFRAME **out) {
    REJECT(self != &allocator || !out || made >= 12 || (name && strlen(name) >= sizeof names[0]));
    if (made == fail_frame)
        return E_OUTOFMEMORY;
    D3DXFRAME *f = &frames[made];
    if (name) {
        strcpy(names[made], name);
        f->Name = names[made];
    }
    made++;
    *out = f;
    return S_OK;
}
static HRESULT WINAPI create_mesh(ID3DXAllocateHierarchy *self, const char *name, const D3DXMESHDATA *data,
                                  const D3DXMATERIAL *mat, const D3DXEFFECTINSTANCE *effect, DWORD count,
                                  const DWORD *adj, ID3DXSkinInfo *info, D3DXMESHCONTAINER **out) {
    REJECT(self != &allocator || !name || strcmp(name, "Tri") || !data || data->Type != D3DXMESHTYPE_MESH);
    REJECT(mat || effect || count || !adj || !info || !out || containers);
    REJECT(adj[0] != ~0u || adj[1] != ~0u || adj[2] != ~0u || info->lpVtbl->GetNumBones(info) != 0);
    ID3DXMesh *mesh = data->pMesh;
    REJECT(!mesh || mesh->lpVtbl->GetNumFaces(mesh) != 1 || mesh->lpVtbl->GetNumVertices(mesh) != 3);
    mesh->lpVtbl->AddRef(mesh);
    info->lpVtbl->AddRef(info);
    mc.MeshData = *data;
    mc.pSkinInfo = info;
    containers++;
    *out = &mc;
    return S_OK;
}
static HRESULT WINAPI destroy_frame(ID3DXAllocateHierarchy *self, D3DXFRAME *f) {
    REJECT(self != &allocator || f < frames || f >= frames + made || released & (1u << (f - frames)));
    released |= 1u << (f - frames);
    return S_OK;
}
static HRESULT WINAPI destroy_mesh(ID3DXAllocateHierarchy *self, D3DXMESHCONTAINER *p) {
    REJECT(self != &allocator || p != &mc || !p->MeshData.pMesh || !p->pSkinInfo || freed);
    p->MeshData.pMesh->lpVtbl->Release(p->MeshData.pMesh);
    p->pSkinInfo->lpVtbl->Release(p->pSkinInfo);
    freed++;
    return S_OK;
}
static HRESULT event(ID3DXLoadUserData *self, ID3DXFileData *data, DWORD expected) {
    REJECT(self != &loader || !data || ++events != expected);
    const void *ptr = NULL;
    SIZE_T size = 0;
    GUID guid = {0};
    REJECT(data->lpVtbl->GetType(data, &guid) != S_OK || guid.Data1 != 0xc1234567);
    REJECT(data->lpVtbl->Lock(data, &size, &ptr) != S_OK || size != 4 || !ptr ||
           *(const DWORD *)ptr != expected);
    REJECT(data->lpVtbl->Unlock(data) != S_OK);
    if (expected == 1) {
        REJECT(saved);
        data->lpVtbl->AddRef(data);
        saved = data;
    }
    return abort_at == expected ? E_ABORT : S_OK;
}
static HRESULT WINAPI top_data(ID3DXLoadUserData *self, ID3DXFileData *data) {
    REJECT(made || containers);
    return event(self, data, 1);
}
static HRESULT WINAPI frame_data(ID3DXLoadUserData *self, D3DXFRAME *owner, ID3DXFileData *data) {
    REJECT(owner != frames || !owner->Name || strcmp(owner->Name, "Root"));
    if (events == 1) {
        REJECT(owner->pMeshContainer || owner->pFrameFirstChild);
        return event(self, data, 2);
    }
    REJECT(owner->pMeshContainer != &mc || owner->pFrameFirstChild != &frames[1]);
    return event(self, data, 4);
}
static HRESULT WINAPI mesh_data(ID3DXLoadUserData *self, D3DXMESHCONTAINER *owner, ID3DXFileData *data) {
    REJECT(owner != &mc || !owner->MeshData.pMesh);
    return event(self, data, 3);
}
#define DONE() CHECK(!bad && !live && refs == 1 && released == (1u << made) - 1 && containers == freed)
static const char geometry[] =
    "!xof 0303txt 0032\n"
    "template ProbeTag { <C1234567-ABCD-4000-8000-123456789ABC> DWORD code; }\n"
    "ProbeTag {1;}\n"
    "Frame Root { ProbeTag {2;} Mesh Tri { 3; 0.0;0.0;0.0;,1.0;0.0;0.0;,0.0;1.0;0.0;; "
    "1;3;0,1,2;; ProbeTag {3;} } Frame Leaf {} ProbeTag {4;} }\n";
static const char tree[] =
    "xof 0303txt 0032\n"
    "Frame First { Frame Left {} Frame Right {} "
    "FrameTransformMatrix {1.0,0.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,7.0,1.0;;} } "
    "Frame Second {}\n";
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXLoadMeshHierarchyFromXA);
    BIND(D3DXLoadMeshHierarchyFromXW);
    BIND(D3DXLoadMeshHierarchyFromXInMemory);
    BIND(D3DXFrameFind);
    BIND(D3DXFrameDestroy);
    static IDirect3DDevice9Vtbl vt = {.AddRef = device_add,
                                      .Release = device_drop,
                                      .CreateVertexDeclaration = declaration,
                                      .CreateVertexBuffer = create_vb,
                                      .CreateIndexBuffer = create_ib};
    static ID3DXAllocateHierarchyVtbl a = {create_frame, create_mesh, destroy_frame, destroy_mesh};
    static ID3DXLoadUserDataVtbl u = {top_data, frame_data, mesh_data};
    device.lpVtbl = &vt;
    allocator.lpVtbl = &a;
    loader.lpVtbl = &u;
    ID3DXAnimationController *controller = (void *)1;
    D3DXFRAME *root = (void *)1;
    reset();
    CHECK(fn_D3DXLoadMeshHierarchyFromXInMemory(NULL, 1, 0, &device, &allocator, NULL, &root, NULL) ==
          D3DERR_INVALIDCALL);
    CHECK(root == (void *)1 && !made);
    for (UINT i = 0; i <= 4; i++) {
        reset();
        fail_frame = i;
        HRESULT hr = fn_D3DXLoadMeshHierarchyFromXInMemory(tree, sizeof(tree) - 1, D3DXMESH_MANAGED, &device,
                                                           &allocator, NULL, &root, &controller);
        CHECK(hr == E_FAIL && root == (void *)1 && controller == (void *)1 && made == i);
        DONE();
    }
    reset();
    BYTE out[10];
    memset(out, 0x5a, sizeof(out));
    CHECK(fn_D3DXLoadMeshHierarchyFromXInMemory(tree, sizeof(tree) - 1, D3DXMESH_MANAGED, &device, &allocator,
                                                NULL, (D3DXFRAME **)(out + 1), &controller) == S_OK);
    memcpy(&root, out + 1, sizeof(root));
    CHECK(out[0] == 0x5a && out[9] == 0x5a && !controller && made == 5 && root == &frames[4] && !root->Name);
    CHECK(root->pFrameFirstChild == frames && frames[0].pFrameSibling == &frames[3]);
    CHECK(frames[0].TransformationMatrix._43 == 7.0f && frames[1].TransformationMatrix._11 == 1.0f);
    CHECK(fn_D3DXFrameFind(root, "Right") == &frames[2] && fn_D3DXFrameFind(root, "Second") == &frames[3]);
    CHECK(fn_D3DXFrameDestroy(root, &allocator) == S_OK);
    DONE();
    for (UINT i = 0; i <= 4; i++) {
        reset();
        abort_at = i;
        root = (void *)1;
        HRESULT hr = fn_D3DXLoadMeshHierarchyFromXInMemory(
            geometry + 1, sizeof(geometry) - 2, D3DXMESH_MANAGED, &device, &allocator, &loader, &root, NULL);
        if (i) {
            CHECK(hr == E_ABORT && events == i && root == (void *)1 && !bad);
        } else {
            CHECK(hr == S_OK && events == 4 && made == 2 && !bad && root == frames &&
                  root->pMeshContainer == &mc);
            CHECK(fn_D3DXFrameFind(root, "Leaf") == &frames[1] &&
                  mc.MeshData.pMesh->lpVtbl->GetNumFaces(mc.MeshData.pMesh) == 1);
            CHECK(fn_D3DXFrameDestroy(root, &allocator) == S_OK);
        }
        CHECK(saved);
        SIZE_T len = 0;
        const void *data = NULL;
        CHECK(saved->lpVtbl->Lock(saved, &len, &data) == S_OK && len == 4 && data &&
              *(const DWORD *)data == 1);
        CHECK(saved->lpVtbl->Unlock(saved) == S_OK);
        saved->lpVtbl->Release(saved);
        saved = NULL;
        DONE();
    }
    char tmp[MAX_PATH], file[MAX_PATH];
    WCHAR wide[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, tmp);
    CHECK(n > 0 && n < MAX_PATH && GetTempFileNameA(tmp, "xht", 0, file));
    HANDLE h = CreateFileA(file, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, tree, sizeof(tree) - 1, &n, NULL) && n == sizeof(tree) - 1 && CloseHandle(h));
    CHECK(MultiByteToWideChar(CP_ACP, 0, file, -1, wide, MAX_PATH) > 0);
    for (UINT i = 0; i < 2; i++) {
        reset();
        root = NULL;
        HRESULT hr = i ? fn_D3DXLoadMeshHierarchyFromXW(wide, 0, &device, &allocator, NULL, &root, NULL)
                       : fn_D3DXLoadMeshHierarchyFromXA(file, 0, &device, &allocator, NULL, &root, NULL);
        CHECK(hr == S_OK && made == 5 && root && fn_D3DXFrameFind(root, "Left") == &frames[1]);
        CHECK(fn_D3DXFrameDestroy(root, &allocator) == S_OK);
        DONE();
    }
    CHECK(DeleteFileA(file));
    reset();
    root = (void *)1;
    CHECK(fn_D3DXLoadMeshHierarchyFromXA(file, 0, &device, &allocator, NULL, &root, NULL) ==
          D3DXERR_INVALIDDATA);
    CHECK(root == (void *)1 && !made);
    DONE();
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_hierarchy");
    return 0;
}
