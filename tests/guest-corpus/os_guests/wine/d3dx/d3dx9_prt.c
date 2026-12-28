#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>

typedef HRESULT(WINAPI *new_prt_fn)(UINT, UINT, UINT, ID3DXPRTBuffer **);
typedef HRESULT(WINAPI *new_tex_fn)(UINT, UINT, UINT, UINT, ID3DXPRTBuffer **);

static ULONG helper_refs = 1;
static ULONG WINAPI helper_add(ID3DXTextureGutterHelper *self) {
    (void)self;
    return ++helper_refs;
}
static ULONG WINAPI helper_release(ID3DXTextureGutterHelper *self) {
    (void)self;
    return --helper_refs;
}
static UINT WINAPI helper_dimension(ID3DXTextureGutterHelper *self) {
    (void)self;
    return 2;
}
static HRESULT WINAPI helper_apply(ID3DXTextureGutterHelper *self, float *data, UINT stride, UINT width,
                                   UINT height) {
    (void)self;
    if (!data || stride != 12 || width != 2 || height != 2)
        return E_FAIL;
    data[47] += 3.25f;
    return S_OK;
}
static ID3DXTextureGutterHelperVtbl helper_vtbl = {.AddRef = helper_add,
                                                   .Release = helper_release,
                                                   .GetWidth = helper_dimension,
                                                   .GetHeight = helper_dimension,
                                                   .ApplyGuttersFloat = helper_apply};

static float rows[2][5];
static int unlocked;
static HRESULT WINAPI describe(IDirect3DTexture9 *self, UINT level, D3DSURFACE_DESC *out) {
    (void)self;
    if (level)
        return E_FAIL;
    memset(out, 0, sizeof(*out));
    out->Format = D3DFMT_G32R32F;
    out->Width = out->Height = 2;
    return S_OK;
}
static HRESULT WINAPI map(IDirect3DTexture9 *self, UINT level, D3DLOCKED_RECT *out, const RECT *rect,
                          DWORD flags) {
    (void)self;
    if (level || rect || flags)
        return E_FAIL;
    out->pBits = rows;
    out->Pitch = sizeof(rows[0]);
    return S_OK;
}
static HRESULT WINAPI unmap(IDirect3DTexture9 *self, UINT level) {
    (void)self;
    if (level)
        return E_FAIL;
    ++unlocked;
    return S_OK;
}
static IDirect3DTexture9Vtbl texture_vtbl = {.GetLevelDesc = describe, .LockRect = map, .UnlockRect = unmap};

int main(void) {
    HMODULE dll = LoadLibraryA("d3dx9_43.dll");
    CHECK(dll);
    new_prt_fn make = (void *)GetProcAddress(dll, "D3DXCreatePRTBuffer");
    new_tex_fn tex = (void *)GetProcAddress(dll, "D3DXCreatePRTBufferTex");
    ID3DXPRTBuffer *a = NULL, *b = NULL, *t = NULL;
    ID3DXTextureGutterHelper helper = {&helper_vtbl};
    IDirect3DTexture9 texture = {&texture_vtbl};
    float *p = NULL;
    CHECK(make && tex);
    CHECK(make(2, 4, 1, &a) == S_OK && a);
    CHECK(make(2, 4, 1, &b) == S_OK && b);
    CHECK(!a->lpVtbl->IsTexture(a));
    CHECK(a->lpVtbl->LockBuffer(a, 1, 1, &p) == S_OK && p && p[0] == 0 && p[3] == 0);
    p[3] = 2.0f;
    CHECK(a->lpVtbl->UnlockBuffer(a) == S_OK);
    CHECK(a->lpVtbl->ScaleBuffer(a, -1.25f) == S_OK);
    CHECK(b->lpVtbl->AddBuffer(b, a) == S_OK);
    CHECK(b->lpVtbl->LockBuffer(b, 0, 2, &p) == S_OK && p[7] == -2.5f && p[3] == 0);
    CHECK(b->lpVtbl->UnlockBuffer(b) == S_OK);
    CHECK(b->lpVtbl->Resize(b, 3) == S_OK && b->lpVtbl->GetNumSamples(b) == 3);
    CHECK(FAILED(b->lpVtbl->AddBuffer(b, a)));
    CHECK(tex(2, 2, 4, 3, &t) == S_OK && t);
    CHECK(t->lpVtbl->IsTexture(t) && t->lpVtbl->GetWidth(t) == 2 && t->lpVtbl->GetHeight(t) == 2);
    CHECK(t->lpVtbl->GetNumSamples(t) == 4 && t->lpVtbl->GetNumChannels(t) == 3 &&
          t->lpVtbl->GetNumCoeffs(t) == 4);
    CHECK(t->lpVtbl->LockBuffer(t, 0, 4, &p) == S_OK && p);
    for (UINT i = 0; i < 48; ++i)
        p[i] = (float)i;
    CHECK(t->lpVtbl->UnlockBuffer(t) == S_OK);
    CHECK(t->lpVtbl->AttachGH(t, &helper) == S_OK && helper_refs == 2);
    CHECK(t->lpVtbl->EvalGH(t) == S_OK);
    CHECK(t->lpVtbl->ReleaseGH(t) == S_OK && helper_refs == 1);
    rows[0][4] = rows[1][4] = 99;
    CHECK(t->lpVtbl->ExtractTexture(t, 2, 2, 2, &texture) == S_OK && unlocked == 1);
    CHECK(rows[0][0] == 10 && rows[0][1] == 11 && rows[0][2] == 22 && rows[0][3] == 23 && rows[0][4] == 99);
    CHECK(rows[1][0] == 34 && rows[1][1] == 35 && rows[1][2] == 46 && rows[1][3] == 50.25f &&
          rows[1][4] == 99);
    CHECK(a->lpVtbl->Release(a) == 0 && b->lpVtbl->Release(b) == 0 && t->lpVtbl->Release(t) == 0);
    CHECK(FreeLibrary(dll));
    puts("PRT buffer OK");
    puts("PASS d3dx9_prt");
    return 0;
}
