// Typed X EffectInstance storage and implicit defaults through guest-owned COM buffers.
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
    REJECT(p != &device || !e || e[0].Usage != D3DDECLUSAGE_POSITION || e[0].Type != D3DDECLTYPE_FLOAT3 ||
           e[1].Stream != 255);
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

_Static_assert(sizeof(D3DXEFFECTINSTANCE) == 24 && offsetof(D3DXEFFECTINSTANCE, pDefaults) == 16,
               "instance ABI");
_Static_assert(sizeof(D3DXEFFECTDEFAULT) == 24 && offsetof(D3DXEFFECTDEFAULT, pValue) == 16, "parameter ABI");
#define HEADER "xof 0303txt 0032 Mesh {3;0;0;0;,1;0;0;,0;1;0;;1;3;0,1,2;;"
#define MATERIAL "Material {0;1;0;1;;4;1;1;1;;0;0;0;;"
static const char valid[] =
    "!" HEADER "MeshMaterialList {3;1;0;;" MATERIAL
    "TextureFilename {\"albedo.png\";} EffectInstance {\"paint.fx\";"
    "EffectParamFloats {\"Tint\";3;0.25,0.5,-1;;}"
    "EffectParamString {\"Layer@Name\";\"coating.png\";}"
    "EffectParamDWord {\"Flags\";4294967295;}"
    "}}" MATERIAL "TextureFilename {\"wood.png\";}}" MATERIAL "EffectInstance {\"empty.fx\";}}"
    "}}";
static const char invalid[] =
    HEADER "MeshMaterialList {1;1;0;;" MATERIAL "EffectInstance {\"a.fx\";} EffectInstance {\"b.fx\";} }}}";
static int inside(ID3DXBuffer *blob, const void *addr, UINT n) {
    UINT_PTR base = (UINT_PTR)blob->lpVtbl->GetBufferPointer(blob);
    UINT_PTR at = (UINT_PTR)addr;
    UINT len = blob->lpVtbl->GetBufferSize(blob);
    return n <= len && at >= base && at - base <= len - n;
}
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    GET(D3DXLoadMeshFromXInMemory);
    static IDirect3DDevice9Vtbl vt = {.AddRef = add,
                                      .Release = drop,
                                      .CreateVertexBuffer = vb,
                                      .CreateIndexBuffer = ib,
                                      .CreateVertexDeclaration = declaration};
    device.lpVtbl = &vt;
    BYTE slots[30];
    memset(slots, 0x5c, sizeof slots);
    for (unsigned pass = 0; pass < 3; pass++) {
        fail = pass == 1;
        HRESULT hr = pD3DXLoadMeshFromXInMemory(
            pass ? valid + 1 : invalid, pass ? sizeof valid - 2 : sizeof invalid - 1, D3DXMESH_SYSTEMMEM,
            &device, NULL, (ID3DXBuffer **)(slots + 1), (ID3DXBuffer **)(slots + 9), (DWORD *)(slots + 17),
            (ID3DXMesh **)(slots + 21));
        if (pass == 2) {
            CHECK(hr == S_OK);
            break;
        }
        CHECK(FAILED(hr) && !bad && !live && refs == 1);
        for (UINT i = 0; i < sizeof slots; i++)
            CHECK(slots[i] == 0x5c);
    }
    ID3DXBuffer *mat, *fx;
    DWORD count;
    ID3DXMesh *mesh;
    memcpy(&mat, slots + 1, 8);
    memcpy(&fx, slots + 9, 8);
    memcpy(&count, slots + 17, 4);
    memcpy(&mesh, slots + 21, 8);
    CHECK(slots[0] == 0x5c && slots[29] == 0x5c && mat && fx && count == 3 && mesh && !bad);
    D3DXMATERIAL *m = mat->lpVtbl->GetBufferPointer(mat);
    CHECK(m && !strcmp(m[0].pTextureFilename, "albedo.png"));
    CHECK(!mat->lpVtbl->Release(mat) && !mesh->lpVtbl->Release(mesh));
    CHECK(!bad && !live && refs == 1);
    D3DXEFFECTINSTANCE *e = fx->lpVtbl->GetBufferPointer(fx);
    CHECK(e && inside(fx, e, 3 * sizeof *e));
    CHECK(e[0].NumDefaults == 3 && inside(fx, e[0].pEffectFilename, 9) &&
          !strcmp(e[0].pEffectFilename, "paint.fx"));
    CHECK(!e[1].pEffectFilename && e[1].NumDefaults == 6);
    CHECK(e[2].NumDefaults == 0 && !e[2].pDefaults && inside(fx, e[2].pEffectFilename, 9) &&
          !strcmp(e[2].pEffectFilename, "empty.fx"));
    D3DXEFFECTDEFAULT p[3], tex;
    CHECK(inside(fx, e[0].pDefaults, sizeof p) && inside(fx, e[1].pDefaults, 6 * sizeof tex));
    memcpy(p, e[0].pDefaults, sizeof p);
    memcpy(&tex, (const BYTE *)e[1].pDefaults + 5 * sizeof tex, sizeof tex);
    const float expected[] = {.25f, .5f, -1.f};
    CHECK(p[0].Type == D3DXEDT_FLOATS && p[0].NumBytes == sizeof expected &&
          !strcmp(p[0].pParamName, "Tint"));
    CHECK(inside(fx, p[0].pValue, sizeof expected) && !memcmp(p[0].pValue, expected, sizeof expected));
    CHECK(p[1].Type == D3DXEDT_STRING && p[1].NumBytes == 12 && !strcmp(p[1].pParamName, "Layer@Name"));
    CHECK(inside(fx, p[1].pValue, 12) && !strcmp(p[1].pValue, "coating.png"));
    DWORD flags = 0;
    CHECK(p[2].Type == D3DXEDT_DWORD && p[2].NumBytes == 4 && !strcmp(p[2].pParamName, "Flags"));
    CHECK(inside(fx, p[2].pValue, 4));
    memcpy(&flags, p[2].pValue, 4);
    CHECK(flags == 0xffffffff);
    CHECK(tex.Type == D3DXEDT_STRING && tex.NumBytes == 9 && !strcmp(tex.pParamName, "Texture0@Name") &&
          !strcmp(tex.pValue, "wood.png"));
    CHECK(!fx->lpVtbl->Release(fx));
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_xeffects");
    return 0;
}
