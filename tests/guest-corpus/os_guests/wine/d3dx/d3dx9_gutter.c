// All 17 texture-gutter helper slots, using Win64 XMM3 at construction,
// a supplied mesh, padded texture locks, and the real D3DX PRT object.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>

static DWORD WINAPI nfaces(ID3DXMesh *m) {
    (void)m;
    return 1;
}
static DWORD WINAPI nverts(ID3DXMesh *m) {
    (void)m;
    return 3;
}
static DWORD WINAPI stride(ID3DXMesh *m) {
    (void)m;
    return 28;
}
static DWORD WINAPI options(ID3DXMesh *m) {
    (void)m;
    return 0;
}
static HRESULT WINAPI decl(ID3DXMesh *m, D3DVERTEXELEMENT9 *out) {
    (void)m;
    D3DVERTEXELEMENT9 elements[] = {{0, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0},
                                    {0, 12, D3DDECLTYPE_FLOAT2, 0, D3DDECLUSAGE_TEXCOORD, 0},
                                    {0, 20, D3DDECLTYPE_FLOAT2, 0, D3DDECLUSAGE_TEXCOORD, 1},
                                    D3DDECL_END()};
    memcpy(out, elements, sizeof elements);
    return S_OK;
}
static int held;
static HRESULT WINAPI lock_v(ID3DXMesh *m, DWORD flags, void **out) {
    (void)m;
    static float vertices[][7] = {{0, 0, 0, .25f, .25f, .75f, .25f},
                                  {1, 0, 0, .75f, .25f, .25f, .25f},
                                  {0, 1, 0, .25f, .75f, .75f, .75f}};
    if (held || flags != D3DLOCK_READONLY)
        return E_FAIL;
    *out = vertices;
    held = 1;
    return S_OK;
}
static HRESULT WINAPI lock_i(ID3DXMesh *m, DWORD flags, void **out) {
    (void)m;
    static WORD indices[] = {0, 1, 2};
    if (held || flags != D3DLOCK_READONLY)
        return E_FAIL;
    *out = indices;
    held = 2;
    return S_OK;
}
static HRESULT WINAPI unlock(ID3DXMesh *m) {
    (void)m;
    if (!held)
        return E_FAIL;
    held = 0;
    return S_OK;
}
struct Texture {
    IDirect3DTexture9 obj;
    BYTE bytes[30];
    int reads, writes, unlocks, fail;
};
static HRESULT WINAPI desc(IDirect3DTexture9 *obj, UINT level, D3DSURFACE_DESC *d) {
    (void)obj;
    if (level)
        return E_FAIL;
    *d = (D3DSURFACE_DESC){.Width = 4, .Height = 4, .Format = D3DFMT_A8};
    return S_OK;
}
static HRESULT WINAPI lock_level(IDirect3DTexture9 *obj, UINT level, D3DLOCKED_RECT *out, const RECT *rect,
                                 DWORD flags) {
    struct Texture *t = (void *)obj;
    if (level || rect || held || t->fail == 1)
        return E_FAIL;
    if (flags == D3DLOCK_READONLY)
        ++t->reads;
    else if (flags == 0)
        ++t->writes;
    else
        return E_FAIL;
    held = 3;
    out->Pitch = 7;
    out->pBits = t->bytes + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_level(IDirect3DTexture9 *obj, UINT level) {
    struct Texture *t = (void *)obj;
    if (level || held != 3)
        return E_FAIL;
    held = 0;
    ++t->unlocks;
    return t->fail == 2 ? E_FAIL : S_OK;
}
int main(void) {
    HMODULE dll = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(dll);
    __typeof__(&D3DXCreateTextureGutterHelper) create =
        (void *)GetProcAddress(dll, "D3DXCreateTextureGutterHelper");
    __typeof__(&D3DXCreatePRTBufferTex) prt = (void *)GetProcAddress(dll, "D3DXCreatePRTBufferTex");
    CHECK(create && prt);
    ID3DXMeshVtbl vt = {.GetNumFaces = nfaces,
                        .GetNumVertices = nverts,
                        .GetDeclaration = decl,
                        .GetNumBytesPerVertex = stride,
                        .GetOptions = options,
                        .LockVertexBuffer = lock_v,
                        .UnlockVertexBuffer = unlock,
                        .LockIndexBuffer = lock_i,
                        .UnlockIndexBuffer = unlock};
    ID3DXMesh mesh = {&vt};
    ID3DXTextureGutterHelper *h = (void *)(uintptr_t)1;
    CHECK(create(4, 4, &mesh, 0.75f, &h) == D3DERR_INVALIDCALL && !h && !held);
    CHECK(create(4, 4, &mesh, 1.f, &h) == S_OK && h && !held);
    GUID iid = {0x838f01ec, 0x9729, 0x4527, {0xaa, 0xdb, 0xdf, 0x70, 0xad, 0xe7, 0xfe, 0xa9}};
    void *q = NULL;
    CHECK(h->lpVtbl->QueryInterface(h, &iid, &q) == S_OK && q == h);
    CHECK(h->lpVtbl->AddRef(h) == 3 && h->lpVtbl->Release(h) == 2 && h->lpVtbl->Release(h) == 1);
    CHECK(h->lpVtbl->GetWidth(h) == 4 && h->lpVtbl->GetHeight(h) == 4);
    BYTE classes[16];
    UINT faces[16];
    D3DXVECTOR2 bary[16], points[16];
    CHECK(h->lpVtbl->GetGutterMap(h, classes) == S_OK);
    CHECK(h->lpVtbl->GetFaceMap(h, faces) == S_OK);
    CHECK(h->lpVtbl->GetTexelMap(h, points) == S_OK);
    CHECK(h->lpVtbl->GetBaryMap(h, bary) == S_OK);
    CHECK(classes[4] == 2 && classes[5] == 1 && classes[10] == 2 && classes[15] == 0);
    CHECK(faces[4] == 0 && points[4].x == 1.f && points[4].y == 1.5f);
    CHECK(bary[5].x == .5f && bary[5].y == .25f && bary[10].x == 0 && bary[10].y == .5f);
    classes[0] = 3;
    CHECK(h->lpVtbl->SetGutterMap(h, classes) == D3DERR_INVALIDCALL);
    classes[0] = 4;
    CHECK(h->lpVtbl->SetGutterMap(h, classes) == S_OK);
    CHECK(h->lpVtbl->SetFaceMap(h, faces) == S_OK);
    CHECK(h->lpVtbl->SetTexelMap(h, points) == S_OK);
    CHECK(h->lpVtbl->SetBaryMap(h, bary) == S_OK);
    float f[32];
    for (UINT i = 0; i < 32; ++i)
        f[i] = 3.f * i;
    CHECK(h->lpVtbl->ApplyGuttersFloat(h, f, 2, 3, 4) == D3DERR_INVALIDCALL);
    CHECK(h->lpVtbl->ApplyGuttersFloat(h, f, 2, 4, 4) == S_OK);
    CHECK(f[8] == 30.f && f[9] == 33.f && f[20] == 40.f && f[21] == 43.f && f[31] == 93.f);
    ID3DXPRTBuffer *b = NULL;
    CHECK(prt(4, 4, 2, 3, &b) == S_OK && b);
    float *v = NULL;
    CHECK(b->lpVtbl->LockBuffer(b, 0, 16, &v) == S_OK && v);
    for (UINT i = 0; i < 96; ++i)
        v[i] = (float)i;
    CHECK(b->lpVtbl->UnlockBuffer(b) == S_OK);
    CHECK(h->lpVtbl->ApplyGuttersPRT(h, b) == S_OK);
    CHECK(b->lpVtbl->LockBuffer(b, 0, 16, &v) == S_OK && v && v[24] == 30.f && v[65] == 45.f);
    CHECK(b->lpVtbl->UnlockBuffer(b) == S_OK);
    CHECK(b->lpVtbl->AttachGH(b, h) == S_OK && b->lpVtbl->EvalGH(b) == S_OK);
    CHECK(b->lpVtbl->ReleaseGH(b) == S_OK && b->lpVtbl->Release(b) == 0);
    IDirect3DTexture9Vtbl tt = {.GetLevelDesc = desc, .LockRect = lock_level, .UnlockRect = unlock_level};
    struct Texture src = {.obj = {&tt}}, dst = {.obj = {&tt}};
    memset(src.bytes, 0xcc, sizeof src.bytes);
    memset(dst.bytes, 0xcd, sizeof dst.bytes);
    for (UINT i = 0; i < 16; ++i)
        src.bytes[1 + i / 4 * 7 + i % 4] = (BYTE)(3 * i);
    CHECK(h->lpVtbl->ResampleTex(h, &src.obj, &mesh, D3DDECLUSAGE_TEXCOORD, 1, &dst.obj) == S_OK);
    CHECK(dst.bytes[9] == 18 && dst.bytes[10] == 15 && dst.bytes[25] == 0xcd && dst.bytes[5] == 0xcd);
    CHECK(src.reads == 1 && dst.writes == 1 && src.unlocks == 1 && dst.unlocks == 1 && !held);
    CHECK(h->lpVtbl->ApplyGuttersTex(h, &src.obj) == S_OK);
    CHECK(src.bytes[8] == 15 && src.bytes[17] == 20 && src.bytes[25] == 45 && src.bytes[5] == 0xcc);
    for (src.fail = 1; src.fail <= 2; ++src.fail)
        CHECK(h->lpVtbl->ApplyGuttersTex(h, &src.obj) == E_FAIL && !held);
    CHECK(src.unlocks == 3 && src.writes == 2);
    CHECK(h->lpVtbl->Release(h) == 0);
    CHECK(FreeLibrary(dll));
    puts("PASS d3dx9_gutter");
    return 0;
}
