// CPU-only skinning, XMM1/XMM3, indexed guest callbacks and ownership.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>
_Static_assert(sizeof(ID3DXSkinInfoVtbl) == 27 * 8, "skin slots");
_Static_assert(offsetof(ID3DXSkinInfoVtbl, UpdateSkinnedMesh) == 24 * 8, "skin slot");
_Static_assert(offsetof(IDirect3DIndexBuffer9Vtbl, Lock) == 11 * 8, "lock slot");
static ID3DXSkinInfo *skin;
static WORD indices[3] = {0, 1, 1};
static int locked, unlocked;
static HRESULT WINAPI desc(IDirect3DIndexBuffer9 *ib, D3DINDEXBUFFER_DESC *d) {
    (void)ib;
    if (skin->lpVtbl->GetNumBones(skin) != 2)
        return E_FAIL;
    *d = (D3DINDEXBUFFER_DESC){D3DFMT_INDEX16, D3DRTYPE_INDEXBUFFER, 0, D3DPOOL_MANAGED, 6};
    return S_OK;
}
static HRESULT WINAPI lock_buffer(IDirect3DIndexBuffer9 *ib, UINT start, UINT size, void **out, DWORD flags) {
    (void)ib;
    if (start || size != 6 || flags != D3DLOCK_READONLY || locked != unlocked)
        return E_FAIL;
    locked++;
    *out = indices;
    return S_OK;
}
static HRESULT WINAPI unlock_buffer(IDirect3DIndexBuffer9 *ib) {
    (void)ib;
    unlocked++;
    return S_OK;
}
int main(void) {
    HMODULE dll = LoadLibraryA("d3dx9_43.dll");
    CHECK(dll);
    __typeof__(&D3DXCreateSkinInfo) by_decl = (void *)GetProcAddress(dll, "D3DXCreateSkinInfo");
    __typeof__(&D3DXCreateSkinInfoFVF) by_fvf = (void *)GetProcAddress(dll, "D3DXCreateSkinInfoFVF");
    CHECK(by_decl && by_fvf);
    D3DVERTEXELEMENT9 layout[65] = {{1, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0}, D3DDECL_END()};
    CHECK(by_decl(1, layout, 0, &skin) == D3DERR_INVALIDCALL);
    CHECK(by_decl(0, layout + 1, 0, &skin) == S_OK && skin);
    CHECK(skin->lpVtbl->Release(skin) == 0);
    CHECK(by_fvf(2, D3DFVF_XYZ | D3DFVF_NORMAL | D3DFVF_TEX1, 2, &skin) == S_OK && skin);
    ID3DXSkinInfoVtbl *v = skin->lpVtbl;
    const GUID iid = {0x11eaa540, 0xf9a6, 0x4d49, {0xae, 0x6a, 0xe1, 0x92, 0x21, 0xf7, 0x0c, 0xc4}};
    void *result = NULL;
    CHECK(v->QueryInterface(skin, &iid, &result) == S_OK && result == skin);
    CHECK(v->Release(skin) == 1 && v->GetNumBones(skin) == 2);
    CHECK(v->GetDeclaration(skin, layout) == S_OK && layout[3].Stream == 0xff);
    CHECK(v->GetFVF(skin) == 0x112 && v->GetMinBoneInfluence(skin) == 0);
    CHECK(v->SetBoneName(skin, 1, "primary") == S_OK);
    DWORD id = 1, n = 44;
    float w = 0.25f;
    CHECK(v->SetBoneInfluence(skin, 0, 1, &id, &w) == S_OK);
    CHECK(v->SetBoneInfluence(skin, 1, 1, &id, &w) == S_OK);
    CHECK(v->SetBoneVertexInfluence(skin, 1, 0, 0.75f) == S_OK);
    CHECK(v->GetBoneVertexInfluence(skin, 1, 0, &w, &id) == S_OK && w == 0.75f && id == 1);
    CHECK(v->GetNumBoneInfluences(skin, 0) == 1 && v->GetNumBoneInfluences(skin, 2) == 0);
    CHECK(v->FindBoneVertexInfluenceIndex(skin, 1, 0, &n) == S_FALSE);
    CHECK(v->FindBoneVertexInfluenceIndex(skin, 1, 1, &n) == S_OK && n == 0);
    CHECK(v->SetMinBoneInfluence(skin, 0.5f) == S_OK && v->GetMinBoneInfluence(skin) == 0.5f);
    CHECK(v->GetMaxVertexInfluences(skin, &n) == S_OK && n == 1);
    CHECK(v->SetMinBoneInfluence(skin, 0.25f) == S_OK && v->GetMinBoneInfluence(skin) == 0.25f);
    CHECK(v->GetMaxVertexInfluences(skin, &n) == S_OK && n == 2);
    IDirect3DIndexBuffer9Vtbl table = {.GetDesc = desc, .Lock = lock_buffer, .Unlock = unlock_buffer};
    IDirect3DIndexBuffer9 ib = {&table};
    CHECK(v->GetMaxFaceInfluences(skin, &ib, 1, &n) == S_OK && n == 2);
    indices[2] = 2;
    CHECK(v->GetMaxFaceInfluences(skin, &ib, 1, &n) == D3DERR_INVALIDCALL);
    CHECK(locked == 2 && unlocked == 2);
    D3DXMATRIX matrix[2] = {0}, normals[2] = {0};
    for (int i = 0; i < 2; i++)
        for (int j = 0; j < 4; j++)
            matrix[i].m[j][j] = normals[i].m[j][j] = 1;
    matrix[0].m[3][1] = 8;
    matrix[1].m[0][0] = 2;
    matrix[1].m[3][2] = -4;
    normals[1].m[0][0] = 0.5f;
    CHECK(v->SetBoneOffsetMatrix(skin, 1, &matrix[0]) == S_OK);
    float input[16] = {2, 3, 4, 1, 0, 0, 0.25f, 0.5f, 2, 3, 4, 1, 0, 0, 0.25f, 0.5f};
    float expect[16] = {0, 0, 0, 0, 0, 0, 0.25f, 0.5f, 3.5f, 5, 1, 0.625f, 0, 0, 0.25f, 0.5f};
    BYTE bytes[66];
    memset(bytes, 0x55, sizeof(bytes));
    memcpy(bytes + 1, input, sizeof(input));
    CHECK(v->UpdateSkinnedMesh(skin, matrix, normals, bytes + 1, bytes + 1) == S_OK);
    CHECK(bytes[0] == 0x55 && bytes[65] == 0x55 && !memcmp(bytes + 1, expect, 64));
    ID3DXSkinInfo *other = NULL;
    CHECK(v->Clone(skin, &other) == S_OK && other && other != skin);
    CHECK(v->Release(skin) == 0);
    CHECK(!strcmp(other->lpVtbl->GetBoneName(other, 1), "primary"));
    CHECK(other->lpVtbl->GetBoneOffsetMatrix(other, 1)->m[3][1] == 8);
    DWORD remap[] = {1, 0, 1};
    CHECK(other->lpVtbl->Remap(other, 3, remap) == S_OK);
    CHECK(other->lpVtbl->GetNumBoneInfluences(other, 1) == 2);
    CHECK(other->lpVtbl->GetBoneVertexInfluence(other, 1, 1, &w, &id) == S_OK && id == 2 && w == 0.75f);
    CHECK(other->lpVtbl->Release(other) == 0);
    puts("PASS d3dx9_skin");
    return 0;
}
