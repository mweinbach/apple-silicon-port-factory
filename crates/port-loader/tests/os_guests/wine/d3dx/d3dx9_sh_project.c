#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>

static unsigned char face[8 * 35 + 1];
static unsigned held, unlocks;
static HRESULT WINAPI get_desc(IDirect3DCubeTexture9 *self, UINT level, D3DSURFACE_DESC *out) {
    (void)self;
    if (level)
        return E_FAIL;
    memset(out, 0, sizeof(*out));
    out->Format = D3DFMT_A8R8G8B8;
    out->Type = D3DRTYPE_SURFACE;
    out->Width = out->Height = 8;
    return S_OK;
}
static HRESULT WINAPI lock(IDirect3DCubeTexture9 *self, D3DCUBEMAP_FACES side, UINT level,
                           D3DLOCKED_RECT *out, const RECT *r, DWORD flags) {
    (void)self;
    if (held || level || r || flags != D3DLOCK_READONLY || side > 5)
        return E_FAIL;
    held = side + 1;
    for (unsigned y = 0; y < 8; ++y)
        for (unsigned x = 0; x < 35; ++x)
            face[1 + y * 35 + x] = side * 111 + y * 39 + x * 7;
    out->Pitch = 35;
    out->pBits = face + 1;
    return S_OK;
}
static HRESULT WINAPI unlock(IDirect3DCubeTexture9 *self, D3DCUBEMAP_FACES side, UINT level) {
    (void)self;
    if (level || held != side + 1)
        return E_FAIL;
    held = 0;
    ++unlocks;
    return S_OK;
}
static IDirect3DCubeTexture9Vtbl table = {.GetLevelDesc = get_desc, .LockRect = lock, .UnlockRect = unlock};
static int near_coeff(float a, float b) {
    return a - b < 0.000005f && b - a < 0.000005f;
}

int main(void) {
    HMODULE dll = LoadLibraryA("d3dx9_43.dll");
    CHECK(dll);
    __typeof__(&D3DXSHProjectCubeMap) project = (void *)GetProcAddress(dll, "D3DXSHProjectCubeMap");
    CHECK(project);
    IDirect3DCubeTexture9 texture = {&table};
    static const float expected[12] = {1.77656245f, -0.0111197047f, 0.0208763797f, -0.0210229922f,
                                       1.75811982f, -0.0482511893f, 0.0167397819f, -0.0171497762f,
                                       1.75515056f, -0.0407523997f, 0.0105397226f, -0.0246812664f};
    float colors[12];
    CHECK(project(1, &texture, colors, NULL, NULL) == D3DERR_INVALIDCALL);
    CHECK(project(7, &texture, colors, NULL, NULL) == D3DERR_INVALIDCALL);
    CHECK(project(2, &texture, NULL, colors, NULL) == D3DERR_INVALIDCALL);
    CHECK(!unlocks);
    CHECK(project(2, &texture, colors, colors + 4, colors + 8) == S_OK);
    CHECK(!held && unlocks == 6);
    for (unsigned i = 0; i < 12; ++i)
        CHECK(near_coeff(colors[i], expected[i]));
    float red[36];
    CHECK(project(6, &texture, red, NULL, NULL) == S_OK);
    CHECK(!held && unlocks == 12);
    for (unsigned i = 0; i < 4; ++i)
        CHECK(near_coeff(red[i], colors[i]));
    CHECK(FreeLibrary(dll));
    puts("D3DX cube SH projection OK");
    puts("PASS d3dx9_sh_project");
    return 0;
}
