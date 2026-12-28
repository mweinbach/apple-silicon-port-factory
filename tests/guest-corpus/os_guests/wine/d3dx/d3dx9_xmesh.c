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
static ID3DXMesh *reentry;
static ID3DXSkinInfo *skin;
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
    if (reentry && kind == 26) {
        ID3DXMesh *m = reentry;
        reentry = NULL;
        REJECT(m->lpVtbl->UnlockVertexBuffer(m) != D3DERR_INVALIDCALL);
        void *ignored = NULL;
        REJECT(m->lpVtbl->LockVertexBuffer(m, 0, &ignored) != D3DERR_INVALIDCALL);
    }
    if (skin)
        REJECT(skin->lpVtbl->GetNumBones(skin) != 4);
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

_Static_assert(sizeof(D3DXMATERIAL) == 80 && offsetof(D3DXMATERIAL, pTextureFilename) == 72,
               "material layout");
_Static_assert(sizeof(D3DXEFFECTINSTANCE) == 24 && sizeof(D3DXEFFECTDEFAULT) == 24, "effect layout");
#define TRI "xof 0303txt 0032 Mesh {3;0;0;0;,1;0;0;,0;1;0;;1;3;0,1,2;;}"
__asm__(".section .rsrc$01,\"dr\"\n"
        ".balign 4\n"
        ".long 0,0,0,0x10000, 10,0x80000018\n"
        ".long 0,0,0,0x10000, 404,0x80000030\n"
        ".long 0,0,0,0x10000, 0x409,0x48\n"
        ".rva sample_xmesh\n"
        ".long end_xmesh-sample_xmesh,0,0\n"
        ".section .rdata,\"dr\"\n"
        ".balign 4\n"
        "sample_xmesh:\n"
        ".ascii \"" TRI "\"\n"
        "end_xmesh:\n"
        ".text\n");

static const char doc[] = "xof 0303txt 0032 Mesh {4;0;0;0;,1;0;0;,1;1;0;,0;1;0;;1;4;0,1,2,3;;"
                          "MeshMaterialList {1;1;0;; Material {0;1;0;1;;2;1;1;1;;0;0;0;;"
                          "TextureFilename {\"cloth.png\";} } } }";
static const char templates[] =
    "xof 0303txt 0032 "
    "template Vector { <3d82ab5e-62da-11cf-ab39-0020af71e433> FLOAT x; FLOAT y; FLOAT z; } "
    "template Face { <3d82ab5f-62da-11cf-ab39-0020af71e433> DWORD n; array DWORD indices[n]; } "
    "template Mesh { <3d82ab44-62da-11cf-ab39-0020af71e433> DWORD nv; array Vector v[nv]; DWORD nf; array "
    "Face f[nf]; [...] } "
    "template XSkinMeshHeader { <3cf169ce-ff7c-44ab-93c0-f78f62d172e2> WORD v; WORD f; WORD n; } "
    "template SkinWeights { <6f0d123b-bad2-4167-a0d0-80224f25fabb> STRING bone; DWORD n; array DWORD "
    "index[n]; array FLOAT weights[n]; array FLOAT matrix[16]; } ";
static const char skinned[] =
    "xof 0303txt 0032 Mesh {3;0;0;0;,1;0;0;,0;1;0;;1;3;0,1,2;;"
    "XSkinMeshHeader {1;1;1;} SkinWeights {\"Hip\";2;0,2;1,0.75;1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1;;} }";

int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXFileCreate);
    BIND(D3DXLoadMeshFromXInMemory);
    BIND(D3DXLoadMeshFromXResource);
    BIND(D3DXLoadMeshFromXA);
    BIND(D3DXLoadMeshFromXW);
    BIND(D3DXLoadMeshFromXof);
    BIND(D3DXLoadSkinMeshFromXof);
    static IDirect3DDevice9Vtbl vtbl = {.AddRef = device_add,
                                        .Release = device_drop,
                                        .CreateVertexDeclaration = declaration,
                                        .CreateVertexBuffer = create_vb,
                                        .CreateIndexBuffer = create_ib};
    device.lpVtbl = &vtbl;
    ID3DXMesh *mesh = NULL;
    ID3DXBuffer *adj = NULL, *mat = NULL, *eff = NULL;
    DWORD count = 0;
    BYTE storage[10] = {0};
    storage[0] = storage[9] = 0x88;
    CHECK(fn_D3DXLoadMeshFromXInMemory(doc, sizeof doc - 1, D3DXMESH_MANAGED, &device, &adj, &mat, &eff,
                                       &count, (ID3DXMesh **)(storage + 1)) == S_OK);
    memcpy(&mesh, storage + 1, sizeof mesh);
    CHECK(storage[0] == 0x88 && storage[9] == 0x88 && mesh && adj && mat && eff && count == 1 && !bad);
    CHECK(mesh->lpVtbl->GetNumVertices(mesh) == 4 && mesh->lpVtbl->GetNumFaces(mesh) == 2);
    CHECK(mesh->lpVtbl->GetFVF(mesh) == D3DFVF_XYZ);
    WORD indices[] = {0, 1, 2, 0, 2, 3};
    void *data = NULL;
    CHECK(mesh->lpVtbl->LockIndexBuffer(mesh, D3DLOCK_READONLY, &data) == S_OK);
    CHECK(!memcmp(indices, data, sizeof indices) && mesh->lpVtbl->UnlockIndexBuffer(mesh) == S_OK);
    DWORD links[] = {~0u, ~0u, 1, 0, ~0u, ~0u};
    CHECK(adj->lpVtbl->GetBufferSize(adj) == sizeof links &&
          !memcmp(links, adj->lpVtbl->GetBufferPointer(adj), sizeof links));
    D3DXMATERIAL *material = mat->lpVtbl->GetBufferPointer(mat);
    CHECK(material->MatD3D.Diffuse.g == 1.f && material->MatD3D.Power == 2.f);
    CHECK(material->pTextureFilename == (char *)(material + 1) &&
          !strcmp(material->pTextureFilename, "cloth.png"));
    D3DXEFFECTINSTANCE *effect = eff->lpVtbl->GetBufferPointer(eff);
    CHECK(effect->NumDefaults == 6 && !effect->pEffectFilename);
    D3DXEFFECTDEFAULT *tex = effect->pDefaults + 5;
    CHECK(tex->Type == D3DXEDT_STRING && tex->NumBytes == 10 && !strcmp(tex->pParamName, "Texture0@Name") &&
          !strcmp(tex->pValue, "cloth.png"));
    CHECK(!eff->lpVtbl->Release(eff) && !mat->lpVtbl->Release(mat) && !adj->lpVtbl->Release(adj));
    CHECK(!mesh->lpVtbl->Release(mesh) && live == 0 && refs == 1 && !bad);
    mesh = NULL;
    fail = 27;
    count = 77;
    CHECK(fn_D3DXLoadMeshFromXInMemory(doc, sizeof doc - 1, D3DXMESH_MANAGED, &device, NULL, NULL, NULL,
                                       &count, &mesh) == E_FAIL);
    CHECK(!mesh && count == 77 && live == 0 && refs == 1 && !bad);
    fail = 0;
    CHECK(fn_D3DXLoadMeshFromXInMemory((const void *)1, 16, D3DXMESH_MANAGED, &device, NULL, NULL, NULL, NULL,
                                       &mesh) == D3DERR_INVALIDCALL);
    CHECK(fn_D3DXLoadMeshFromXResource(NULL, MAKEINTRESOURCEA(404), MAKEINTRESOURCEA(10), D3DXMESH_MANAGED,
                                       &device, NULL, NULL, NULL, &count, &mesh) == S_OK);
    CHECK(mesh && count == 1 && mesh->lpVtbl->GetNumFaces(mesh) == 1 && !mesh->lpVtbl->Release(mesh));
    mesh = NULL;
    CHECK(fn_D3DXLoadMeshFromXResource(NULL, MAKEINTRESOURCEA(405), MAKEINTRESOURCEA(10), D3DXMESH_MANAGED,
                                       &device, NULL, NULL, NULL, &count, &mesh) == D3DXERR_INVALIDDATA);
    ID3DXFile *file = NULL;
    ID3DXFileEnumObject *tree = NULL;
    ID3DXFileData *node = NULL;
    D3DXF_FILELOADMEMORY input = {skinned, sizeof skinned - 1};
    CHECK(fn_D3DXFileCreate(&file) == S_OK && file);
    CHECK(file->lpVtbl->RegisterTemplates(file, templates, sizeof templates - 1) == S_OK);
    CHECK(file->lpVtbl->CreateEnumObject(file, &input, D3DXF_FILELOAD_FROMMEMORY, &tree) == S_OK && tree);
    CHECK(tree->lpVtbl->GetChild(tree, 0, &node) == S_OK && node);
    tree->lpVtbl->Release(tree);
    file->lpVtbl->Release(file);
    CHECK(fn_D3DXLoadMeshFromXof(node, D3DXMESH_MANAGED, &device, NULL, NULL, NULL, &count, &mesh) == S_OK);
    CHECK(mesh && count == 0 && !mesh->lpVtbl->Release(mesh));
    ID3DXSkinInfo *bones = NULL;
    CHECK(fn_D3DXLoadSkinMeshFromXof(node, D3DXMESH_MANAGED, &device, NULL, NULL, NULL, &count, &bones,
                                     &mesh) == S_OK);
    CHECK(mesh && bones && count == 0 && !node->lpVtbl->Release(node));
    CHECK(bones->lpVtbl->GetNumBones(bones) == 1 && !strcmp(bones->lpVtbl->GetBoneName(bones, 0), "Hip"));
    DWORD vertices[2];
    float weights[2];
    CHECK(bones->lpVtbl->GetBoneInfluence(bones, 0, vertices, weights) == S_OK);
    CHECK(vertices[0] == 0 && vertices[1] == 2 && weights[0] == 1.f && weights[1] == .75f);
    CHECK(!bones->lpVtbl->Release(bones) && !mesh->lpVtbl->Release(mesh) && !bad && live == 0 && refs == 1);
    char tmp[MAX_PATH], filename[MAX_PATH];
    WCHAR wide[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, tmp);
    CHECK(n > 0 && n < MAX_PATH && GetTempFileNameA(tmp, "xmf", 0, filename));
    HANDLE h = CreateFileA(filename, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, doc, sizeof doc - 1, &n, NULL) && n == sizeof doc - 1 && CloseHandle(h));
    CHECK(MultiByteToWideChar(CP_ACP, 0, filename, -1, wide, MAX_PATH) > 0);
    for (UINT i = 0; i < 2; i++) {
        mesh = NULL;
        HRESULT hr =
            i ? fn_D3DXLoadMeshFromXW(wide, D3DXMESH_MANAGED, &device, NULL, NULL, NULL, &count, &mesh)
              : fn_D3DXLoadMeshFromXA(filename, D3DXMESH_MANAGED, &device, NULL, NULL, NULL, &count, &mesh);
        CHECK(hr == S_OK && mesh && mesh->lpVtbl->GetNumFaces(mesh) == 2 && count == 1);
        CHECK(!mesh->lpVtbl->Release(mesh) && !bad && !live && refs == 1);
    }
    CHECK(DeleteFileA(filename));
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_xmesh");
    return 0;
}
