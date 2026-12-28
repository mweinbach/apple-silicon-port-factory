// X PatchMesh9 seven-argument export and allocator rollback via a CPU-only guest device.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>

#define GET(sym)                                                 \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(lib, #sym); \
    CHECK(p##sym)
#define REJECT(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
#define FVF (D3DFVF_XYZ | D3DFVF_NORMAL | D3DFVF_TEX1)
_Static_assert(sizeof(D3DRECTPATCH_INFO) == 28, "rectangle ABI");
_Static_assert(sizeof(D3DTRIPATCH_INFO) == 16, "triangle ABI");
_Static_assert(offsetof(IDirect3DVertexBuffer9Vtbl, GetDesc) == 13 * 8, "VB descriptor");

typedef struct {
    void *table;
    ULONG refs;
    UINT bytes;
    BOOL locked;
    BYTE data[1026];
} Resource;
typedef struct {
    float x, y, z, nx, ny, nz, u, v;
} Vertex;
static Resource objects[12];
static UINT live, bad, fail;
static ULONG refs = 1;
static IDirect3DDevice9 device;
static ULONG WINAPI add(IDirect3DDevice9 *p) {
    REJECT(p != &device);
    return ++refs;
}
static ULONG WINAPI drop(IDirect3DDevice9 *p) {
    REJECT(p != &device || refs < 2);
    return --refs;
}
static HRESULT make(void *table, UINT n, void **out) {
    REJECT(!table || !n || n > 1024 || !out);
    for (UINT i = 0; i < 12; i++)
        if (!objects[i].refs) {
            Resource *r = objects + i;
            *r = (Resource){.table = table, .refs = 1, .bytes = n};
            memset(r->data, 0xa5, sizeof r->data);
            *out = r;
            ++live;
            return S_OK;
        }
    return E_OUTOFMEMORY;
}
#define REF(T, f)                                                        \
    static ULONG WINAPI f##_add(T *p) {                                  \
        Resource *r = (Resource *)p;                                     \
        REJECT(!r || !r->refs);                                          \
        return ++r->refs;                                                \
    }                                                                    \
    static ULONG WINAPI f##_drop(T *p) {                                 \
        Resource *r = (Resource *)p;                                     \
        REJECT(!r || !r->refs || r->locked);                             \
        if (!--r->refs) {                                                \
            REJECT(r->data[0] != 0xa5 || r->data[r->bytes + 1] != 0xa5); \
            --live;                                                      \
        }                                                                \
        return r->refs;                                                  \
    }
#define LOCK(T, f)                                                                                     \
    static HRESULT WINAPI f##_lock(T *p, UINT o, UINT n, void **out, DWORD flags) {                    \
        Resource *r = (Resource *)p;                                                                   \
        REJECT(!r || !r->refs || r->locked || o || n || !out || (flags && flags != D3DLOCK_READONLY)); \
        r->locked = TRUE;                                                                              \
        *out = r->data + 1;                                                                            \
        return S_OK;                                                                                   \
    }                                                                                                  \
    static HRESULT WINAPI f##_unlock(T *p) {                                                           \
        Resource *r = (Resource *)p;                                                                   \
        REJECT(!r || !r->locked);                                                                      \
        r->locked = FALSE;                                                                             \
        return S_OK;                                                                                   \
    }
REF(IDirect3DVertexDeclaration9, d)
REF(IDirect3DVertexBuffer9, v)
REF(IDirect3DIndexBuffer9, i)
LOCK(IDirect3DVertexBuffer9, v)
LOCK(IDirect3DIndexBuffer9, i)
static HRESULT WINAPI declaration(IDirect3DDevice9 *p, const D3DVERTEXELEMENT9 *e,
                                  IDirect3DVertexDeclaration9 **out) {
    static IDirect3DVertexDeclaration9Vtbl vt = {.AddRef = d_add, .Release = d_drop};
    REJECT(p != &device || !e || e[1].Usage != D3DDECLUSAGE_NORMAL || e[2].Offset != 24 ||
           e[3].Stream != 255);
    return make(&vt, 1, (void **)out);
}
static HRESULT WINAPI vb(IDirect3DDevice9 *p, UINT n, DWORD usage, DWORD fvf, D3DPOOL pool,
                         IDirect3DVertexBuffer9 **out, HANDLE *s) {
    static IDirect3DVertexBuffer9Vtbl vt = {
        .AddRef = v_add, .Release = v_drop, .Lock = v_lock, .Unlock = v_unlock};
    REJECT(p != &device || usage || (fvf != FVF && fvf != D3DFVF_XYZ) || pool != D3DPOOL_SYSTEMMEM || s);
    return make(&vt, n, (void **)out);
}
static HRESULT WINAPI ib(IDirect3DDevice9 *p, UINT n, DWORD usage, D3DFORMAT fmt, D3DPOOL pool,
                         IDirect3DIndexBuffer9 **out, HANDLE *s) {
    static IDirect3DIndexBuffer9Vtbl vt = {
        .AddRef = i_add, .Release = i_drop, .Lock = i_lock, .Unlock = i_unlock};
    REJECT(p != &device || usage || fmt != D3DFMT_INDEX16 || pool != D3DPOOL_SYSTEMMEM || s);
    return fail ? E_FAIL : make(&vt, n, (void **)out);
}

// The SDK declaration and native x86 import (@28) have seven parameters.
// Wine-derived headers include an extra adjacency output.
typedef HRESULT(WINAPI *LoadPatch)(ID3DXFileData *, DWORD, IDirect3DDevice9 *, ID3DXBuffer **, ID3DXBuffer **,
                                   DWORD *, ID3DXPatchMesh **);
static const char templates[] =
    "xof 0303txt 0032 "
    "template Vector { <3d82ab5e-62da-11cf-ab39-0020af71e433> FLOAT x; FLOAT y; FLOAT z; } "
    "template Patch { <a3eb5d44-fc22-429d-9afb-3221cb9719a6> DWORD count; array DWORD control[count]; } "
    "template PatchMesh9 { <b9ec94e1-b9a6-4251-ba18-94893f02c0ea> DWORD type; DWORD degree; DWORD basis; "
    "DWORD n; array Vector v[n]; DWORD m; array Patch faces[m]; [...] } "
    "template TextureFilename { <a42790e1-7810-11cf-8f52-0040333594a3> STRING texture; } "
    "template Material { <3d82ab4d-62da-11cf-ab39-0020af71e433> array FLOAT values[11]; [...] } "
    "template MeshMaterialList { <f6f23f42-7686-11cf-8f52-0040333594a3> DWORD materials; DWORD n; array "
    "DWORD attributes[n]; [Material] }";
static const char document[] = "xof 0303txt 0032 PatchMesh9 Bowl {2;3;0;"
                               "10;0;0;0;,1;0;0;,0;1;0;,2;0;0;,1;1;1;,0;2;0;,3;0;0;,2;1;0;,1;2;0;,0;3;0;;"
                               "1;10;0,1,3,6,7,8,9,5,2,4;;"
                               "MeshMaterialList {1;1;0;;Material {0.,1.,0.,1.,4.,0.,0.,0.,0.,0.,0.;; "
                               "TextureFilename {\"fabric.png\";} } } }";

int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    GET(D3DXFileCreate);
    LoadPatch load = (void *)GetProcAddress(lib, "D3DXLoadPatchMeshFromXof");
    CHECK(load);
    static IDirect3DDevice9Vtbl vt = {.AddRef = add,
                                      .Release = drop,
                                      .CreateVertexBuffer = vb,
                                      .CreateIndexBuffer = ib,
                                      .CreateVertexDeclaration = declaration};
    device.lpVtbl = &vt;
    ID3DXFile *file = NULL;
    ID3DXFileEnumObject *tree = NULL;
    ID3DXFileData *node = NULL;
    D3DXF_FILELOADMEMORY input = {document, sizeof document - 1};
    CHECK(pD3DXFileCreate(&file) == S_OK && file);
    CHECK(file->lpVtbl->RegisterTemplates(file, templates, sizeof templates - 1) == S_OK);
    CHECK(file->lpVtbl->CreateEnumObject(file, &input, D3DXF_FILELOAD_FROMMEMORY, &tree) == S_OK && tree);
    CHECK(tree->lpVtbl->GetChild(tree, 0, &node) == S_OK && node);
    tree->lpVtbl->Release(tree);
    file->lpVtbl->Release(file);
    BYTE slots[30];
    memset(slots, 0x5c, sizeof slots);
    for (unsigned pass = 0; pass < 3; pass++) {
        fail = pass == 1;
        HRESULT hr =
            load(node, D3DXMESH_SYSTEMMEM | (pass ? 0 : D3DXMESH_32BIT), &device, (ID3DXBuffer **)(slots + 1),
                 (ID3DXBuffer **)(slots + 9), (DWORD *)(slots + 17), (ID3DXPatchMesh **)(slots + 21));
        if (pass == 2) {
            CHECK(hr == S_OK);
            break;
        }
        CHECK(hr == (pass ? E_FAIL : D3DERR_INVALIDCALL) && !bad && !live && refs == 1);
        for (unsigned i = 0; i < sizeof slots; i++)
            CHECK(slots[i] == 0x5c);
    }
    CHECK(!node->lpVtbl->Release(node));
    ID3DXBuffer *mat, *fx;
    DWORD count;
    ID3DXPatchMesh *patch;
    memcpy(&mat, slots + 1, 8);
    memcpy(&fx, slots + 9, 8);
    memcpy(&count, slots + 17, 4);
    memcpy(&patch, slots + 21, 8);
    CHECK(slots[0] == 0x5c && slots[29] == 0x5c && mat && fx && count == 1 && patch && !bad);
    ID3DXPatchMeshVtbl *vtable = patch->lpVtbl;
    CHECK(vtable->GetNumPatches(patch) == 1 && vtable->GetNumVertices(patch) == 10 &&
          vtable->GetControlVerticesPerPatch(patch) == 10);
    D3DXPATCHINFO info;
    CHECK(vtable->GetPatchInfo(patch, &info) == S_OK && info.PatchType == D3DXPATCHMESH_TRI &&
          info.Degree == D3DDEGREE_CUBIC && info.Basis == D3DBASIS_BEZIER);
    WORD expect[10] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9};
    void *indices = NULL;
    CHECK(vtable->LockIndexBuffer(patch, D3DLOCK_READONLY, &indices) == S_OK && indices);
    CHECK(!memcmp(indices, expect, sizeof expect) && vtable->UnlockIndexBuffer(patch) == S_OK);
    D3DXMATERIAL *m = mat->lpVtbl->GetBufferPointer(mat);
    CHECK(m && m->MatD3D.Power == 4.f && !strcmp(m->pTextureFilename, "fabric.png"));
    D3DXEFFECTINSTANCE *e = fx->lpVtbl->GetBufferPointer(fx);
    CHECK(e && e->NumDefaults == 6 && !strcmp(e->pDefaults[5].pParamName, "Texture0@Name") &&
          !strcmp(e->pDefaults[5].pValue, "fabric.png"));
    CHECK(!fx->lpVtbl->Release(fx) && !mat->lpVtbl->Release(mat));
    CHECK(!vtable->Release(patch) && !bad && !live && refs == 1);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_xpatch");
    return 0;
}
