// CPU D3DXFill calls over caller-owned interfaces and deliberately unaligned
// padded storage. The only callback arguments are Win64 pointers.
#undef _WIN32_WINNT
#include "check.h"
#include <d3d9.h>
#define BIND(sym, ...)                                                     \
    HRESULT(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(lib, #sym); \
    CHECK(sym)
#define BAD_IF(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
typedef struct {
    float x, y;
} Float2;
typedef struct {
    float x, y, z;
} Float3;
typedef struct {
    float x, y, z, w;
} Float4;
typedef void(WINAPI *Generate2)(Float4 *, const Float2 *, const Float2 *, void *);
typedef void(WINAPI *Generate3)(Float4 *, const Float3 *, const Float3 *, void *);
static IDirect3DTexture9 texture;
static IDirect3DCubeTexture9 cube;
static IDirect3DVolumeTexture9 volume;
static IDirect3DSurface9 surface;
static BYTE data[6][128];
static UINT level, face, locks, unlocks, refs, releases, calls, bad;
static BOOL fail_unlock, short_slice, unsupported;
static DWORD WINAPI level_count(IDirect3DTexture9 *self) {
    return self == &texture ? 2 : 0;
}
static DWORD WINAPI cube_count(IDirect3DCubeTexture9 *self) {
    return self == &cube ? 1 : 0;
}
static DWORD WINAPI volume_count(IDirect3DVolumeTexture9 *self) {
    return self == &volume ? 1 : 0;
}
static HRESULT WINAPI surface_desc(IDirect3DTexture9 *self, UINT m, D3DSURFACE_DESC *desc) {
    BAD_IF(self != &texture || m > 1 || !desc || refs);
    *desc = (D3DSURFACE_DESC){
        .Format = unsupported ? D3DFMT_DXT1 : D3DFMT_A8R8G8B8, .Width = 2 >> m, .Height = 2 >> m};
    return S_OK;
}
static HRESULT WINAPI get_surface(IDirect3DTexture9 *self, UINT m, IDirect3DSurface9 **out) {
    BAD_IF(self != &texture || m > 1 || refs || !out);
    level = m;
    *out = &surface;
    ++refs;
    return S_OK;
}
static ULONG WINAPI release_surface(IDirect3DSurface9 *self) {
    BAD_IF(self != &surface || refs != 1 || locks != unlocks);
    ++releases;
    return --refs;
}
static HRESULT WINAPI surface_lock(IDirect3DSurface9 *self, D3DLOCKED_RECT *out, const RECT *rect,
                                   DWORD flags) {
    BAD_IF(self != &surface || !out || rect || flags || refs != 1 || locks != unlocks);
    *out = (D3DLOCKED_RECT){.Pitch = 11, .pBits = data[level] + 1};
    ++locks;
    return S_OK;
}
static HRESULT WINAPI surface_unlock(IDirect3DSurface9 *self) {
    BAD_IF(self != &surface || refs != 1 || locks != unlocks + 1);
    ++unlocks;
    return fail_unlock ? E_FAIL : S_OK;
}
static HRESULT WINAPI cube_desc(IDirect3DCubeTexture9 *self, UINT m, D3DSURFACE_DESC *desc) {
    BAD_IF(self != &cube || m || !desc);
    *desc = (D3DSURFACE_DESC){.Format = D3DFMT_A32B32G32R32F, .Width = 2, .Height = 2};
    return S_OK;
}
static HRESULT WINAPI cube_lock(IDirect3DCubeTexture9 *self, D3DCUBEMAP_FACES f, UINT m, D3DLOCKED_RECT *out,
                                const RECT *rect, DWORD flags) {
    BAD_IF(self != &cube || f >= 6 || m || !out || rect || flags != D3DLOCK_DISCARD || locks != unlocks);
    face = f;
    *out = (D3DLOCKED_RECT){.Pitch = 35, .pBits = data[f] + 1};
    ++locks;
    return S_OK;
}
static HRESULT WINAPI cube_unlock(IDirect3DCubeTexture9 *self, D3DCUBEMAP_FACES f, UINT m) {
    BAD_IF(self != &cube || m || (UINT)f != face || locks != unlocks + 1);
    ++unlocks;
    return S_OK;
}
static HRESULT WINAPI volume_desc(IDirect3DVolumeTexture9 *self, UINT m, D3DVOLUME_DESC *desc) {
    BAD_IF(self != &volume || m || !desc);
    *desc = (D3DVOLUME_DESC){.Format = D3DFMT_A8R8G8B8, .Width = 2, .Height = 2, .Depth = 2};
    return S_OK;
}
static HRESULT WINAPI volume_lock(IDirect3DVolumeTexture9 *self, UINT m, D3DLOCKED_BOX *out,
                                  const D3DBOX *box, DWORD flags) {
    BAD_IF(self != &volume || m || !out || box || flags != D3DLOCK_DISCARD || locks != unlocks);
    *out = (D3DLOCKED_BOX){.RowPitch = 11, .SlicePitch = short_slice ? 18 : 27, .pBits = data[0] + 1};
    ++locks;
    return S_OK;
}
static HRESULT WINAPI volume_unlock(IDirect3DVolumeTexture9 *self, UINT m) {
    BAD_IF(self != &volume || m || locks != unlocks + 1);
    ++unlocks;
    return S_OK;
}
static void WINAPI generate2(Float4 *out, const Float2 *c, const Float2 *s, void *context) {
    if (context != &calls || !out || !c || !s || locks != unlocks + 1) {
        bad = __LINE__;
        return;
    }
    ++calls;
    *out = (Float4){c->x, c->y, s->x, 1.0f};
}
static void WINAPI generate3(Float4 *out, const Float3 *c, const Float3 *s, void *context) {
    if (context != &calls || !out || !c || !s || locks != unlocks + 1) {
        bad = __LINE__;
        return;
    }
    ++calls;
    *out = (Float4){c->x, c->y, c->z, s->x};
}
static DWORD word_at(const BYTE *p) {
    DWORD w;
    memcpy(&w, p, sizeof w);
    return w;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXFillTexture, IDirect3DTexture9 *, Generate2, void *);
    BIND(D3DXFillCubeTexture, IDirect3DCubeTexture9 *, Generate3, void *);
    BIND(D3DXFillVolumeTexture, IDirect3DVolumeTexture9 *, Generate3, void *);
    IDirect3DTexture9Vtbl tvt = {
        .GetLevelCount = level_count, .GetLevelDesc = surface_desc, .GetSurfaceLevel = get_surface};
    IDirect3DSurface9Vtbl svt = {
        .Release = release_surface, .LockRect = surface_lock, .UnlockRect = surface_unlock};
    IDirect3DCubeTexture9Vtbl cvt = {.GetLevelCount = cube_count,
                                     .GetLevelDesc = cube_desc,
                                     .LockRect = cube_lock,
                                     .UnlockRect = cube_unlock};
    IDirect3DVolumeTexture9Vtbl vvt = {.GetLevelCount = volume_count,
                                       .GetLevelDesc = volume_desc,
                                       .LockBox = volume_lock,
                                       .UnlockBox = volume_unlock};
    texture.lpVtbl = &tvt;
    surface.lpVtbl = &svt;
    cube.lpVtbl = &cvt;
    volume.lpVtbl = &vvt;
    memset(data, 0xcd, sizeof data);
    CHECK(D3DXFillTexture(NULL, generate2, &calls) == D3DERR_INVALIDCALL);
    CHECK(D3DXFillTexture(&texture, NULL, &calls) == D3DERR_INVALIDCALL);
    CHECK(D3DXFillTexture(&texture, generate2, &calls) == S_OK);
    CHECK(!bad && !refs && calls == 5 && locks == 2 && unlocks == 2 && releases == 2);
    CHECK(data[0][0] == 0xcd && data[0][9] == 0xcd && word_at(data[0] + 1) == 0xff404080);
    CHECK(word_at(data[0] + 16) == 0xffbfbf80 && word_at(data[1] + 1) == 0xff8080ff);
    unsupported = TRUE;
    CHECK(D3DXFillTexture(&texture, generate2, &calls) == D3DERR_INVALIDCALL);
    CHECK(!bad && calls == 5 && locks == 2);
    unsupported = FALSE;
    fail_unlock = TRUE;
    CHECK(D3DXFillTexture(&texture, generate2, &calls) == E_FAIL);
    CHECK(!bad && !refs && calls == 9 && locks == 3 && unlocks == 3 && releases == 3);

    memset(data, 0xcd, sizeof data);
    calls = 0;
    CHECK(D3DXFillCubeTexture(&cube, generate3, &calls) == S_OK);
    CHECK(!bad && calls == 24 && locks == 9 && unlocks == 9);
    const Float4 expected[] = {{1, .5, .5, 0},   {-1, .5, -.5, 0}, {-.5, 1, -.5, 1},
                               {-.5, -1, .5, 1}, {-.5, .5, 1, 1},  {.5, .5, -1, 1}};
    for (UINT i = 0; i < 6; i++) {
        CHECK(!memcmp(data[i] + 1, &expected[i], sizeof(Float4)));
        CHECK(data[i][0] == 0xcd && data[i][33] == 0xcd && data[i][35] == 0xcd);
    }
    memset(data, 0xcd, sizeof data);
    calls = 0;
    short_slice = TRUE;
    CHECK(D3DXFillVolumeTexture(&volume, generate3, &calls) == D3DERR_INVALIDCALL);
    CHECK(!bad && !calls && locks == 10 && unlocks == 10 && data[0][1] == 0xcd);
    short_slice = FALSE;
    CHECK(D3DXFillVolumeTexture(&volume, generate3, &calls) == S_OK);
    CHECK(!bad && calls == 8 && locks == 11 && unlocks == 11 && data[0][0] == 0xcd && data[0][20] == 0xcd);
    CHECK(word_at(data[0] + 1) == 0x80404040 && word_at(data[0] + 43) == 0x80bfbfbf);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_fill");
    return 0;
}
