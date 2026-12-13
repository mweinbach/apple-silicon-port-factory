// D3DXComputeNormalMap applies its sixth parameter (a Win64 stack float)
// to two guest-owned levels. Uneven byte pitches exercise both lock paths.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#define REJECT(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
struct Texture {
    IDirect3DTexture9 obj;
    UINT levels, reads, writes, unlocks;
    BYTE data[2][64];
};
static struct Texture src, dst;
static UINT bad, fail_at;
static IDirect3DTexture9 *locked;
static DWORD WINAPI count(IDirect3DTexture9 *self) {
    return ((struct Texture *)self)->levels;
}
static HRESULT WINAPI describe(IDirect3DTexture9 *self, UINT m, D3DSURFACE_DESC *out) {
    REJECT(!out || m >= count(self) || locked);
    *out = (D3DSURFACE_DESC){.Width = 3 >> m, .Height = 3 >> m, .Format = D3DFMT_A8B8G8R8};
    return S_OK;
}
static HRESULT WINAPI lock_level(IDirect3DTexture9 *self, UINT m, D3DLOCKED_RECT *out, const RECT *rect,
                                 DWORD flags) {
    struct Texture *t = (struct Texture *)self;
    REJECT(!out || m >= count(self) || rect || locked || (flags != 0 && flags != D3DLOCK_READONLY));
    if (flags) {
        if (fail_at == 1)
            return E_FAIL;
        t->reads++;
    } else
        t->writes++;
    *out = (D3DLOCKED_RECT){.pBits = t->data[m] + 1, .Pitch = 15};
    locked = self;
    return S_OK;
}
static HRESULT WINAPI unlock_level(IDirect3DTexture9 *self, UINT m) {
    struct Texture *t = (struct Texture *)self;
    REJECT(locked != self || m >= count(self));
    t->unlocks++;
    locked = NULL;
    return fail_at == 2 && t == &dst ? E_FAIL : S_OK;
}
static DWORD center(struct Texture *t) {
    DWORD v;
    memcpy(&v, t->data[0] + 20, sizeof v);
    return v;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXComputeNormalMap) compute = (void *)GetProcAddress(lib, "D3DXComputeNormalMap");
    CHECK(compute);
    IDirect3DTexture9Vtbl vt = {
        .GetLevelCount = count, .GetLevelDesc = describe, .LockRect = lock_level, .UnlockRect = unlock_level};
    src.obj.lpVtbl = dst.obj.lpVtbl = &vt;
    src.levels = dst.levels = 2;
    memset(src.data, 0xcc, sizeof src.data);
    memset(dst.data, 0xcd, sizeof dst.data);
    for (UINT y = 0; y < 3; ++y)
        for (UINT x = 0; x < 3; ++x) {
            BYTE *p = src.data[0] + 1 + 15 * y + 4 * x;
            p[0] = 255 * x / 2;
            p[1] = 255 * y / 2;
            p[2] = 255 - p[0];
            p[3] = 255 - p[1];
        }
    CHECK(compute(&dst.obj, &src.obj, NULL, 0, 0, 2.f) == D3DERR_INVALIDCALL);
    dst.levels = 1;
    CHECK(compute(&dst.obj, &src.obj, NULL, 0, D3DX_CHANNEL_RED, 2.f) == D3DERR_INVALIDCALL);
    CHECK(!src.reads && !dst.writes && !bad);
    dst.levels = 2;
    CHECK(compute(&dst.obj, &src.obj, NULL, 0, D3DX_CHANNEL_RED, 2.f) == S_OK);
    CHECK(center(&dst) == 0xffda8025 && dst.data[0][1] == 185 && dst.data[0][13] == 0xcd);
    CHECK(dst.data[1][1] == 128 && dst.data[1][3] == 255 && dst.data[1][5] == 0xcd);
    CHECK(src.reads == 2 && dst.writes == 2 && src.unlocks == 2 && dst.unlocks == 2 && !bad);
    CHECK(compute(&dst.obj, &src.obj, NULL, D3DX_NORMALMAP_INVERTSIGN, D3DX_CHANNEL_RED, 2.f) == S_OK);
    CHECK(center(&dst) == 0xff2580da && dst.data[1][3] == 0);
    fail_at = 1;
    CHECK(compute(&dst.obj, &src.obj, NULL, 0, D3DX_CHANNEL_RED, 2.f) == E_FAIL);
    CHECK(!locked && src.unlocks == 4 && dst.writes == 4 && !bad);
    fail_at = 2;
    CHECK(compute(&dst.obj, &src.obj, NULL, 0, D3DX_CHANNEL_RED, 2.f) == E_FAIL);
    CHECK(!locked && src.unlocks == 5 && dst.unlocks == 5 && !bad);
    fail_at = 0;
    CHECK(compute(&src.obj, &src.obj, NULL, D3DX_NORMALMAP_MIRROR_U, D3DX_CHANNEL_RED, 2.f) == S_OK);
    CHECK(center(&src) == 0xffda8025 && src.data[0][1] == 71 && src.data[0][0] == 0xcc);
    CHECK(src.unlocks == 9 && !locked && !bad);
    memset(src.data, 255, sizeof src.data);
    src.data[0][20] = 0;
    CHECK(compute(&dst.obj, &src.obj, NULL, D3DX_NORMALMAP_COMPUTE_OCCLUSION, D3DX_CHANNEL_RED, 1.f) == S_OK);
    CHECK(center(&dst) == 0x4bff8080 && !locked && !bad);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_normal_map");
    return 0;
}
