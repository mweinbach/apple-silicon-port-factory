// IMT integration through typed D3DX callbacks, a guest mesh and a guest
// texture. No device creation, draw calls or hardware access.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>

#define GET(name)                                                   \
    __typeof__(&name) p##name = (void *)GetProcAddress(lib, #name); \
    CHECK(p##name)
#define REJECT(expr)             \
    do {                         \
        if (expr) {              \
            bad = __LINE__;      \
            return E_UNEXPECTED; \
        }                        \
    } while (0)
_Static_assert(sizeof(D3DXVECTOR2) == 8, "UV");
_Static_assert(offsetof(IDirect3DTexture9Vtbl, GetSurfaceLevel) == 18 * 8, "level slot");
_Static_assert(offsetof(ID3DXMeshVtbl, LockVertexBuffer) == 15 * 8, "vertex lock slot");

static ID3DXMesh mesh;
static IDirect3DTexture9 tex;
static IDirect3DSurface9 surface;
static UINT bad, locked, refs, reads, signals, steps, abort_step;
static BOOL reject_sample;
static BYTE vertices[62], indices[8];
static BYTE pixels[22] = {0x55, 0, 0,   0, 255, 0, 0,   255, 255, 0xdd, 0xdd,
                          0xdd, 0, 255, 0, 255, 0, 255, 255, 255, 0xdd, 0xdd};
static DWORD WINAPI faces(ID3DXMesh *self) {
    REJECT(self != &mesh);
    return 1;
}
static DWORD WINAPI count(ID3DXMesh *self) {
    REJECT(self != &mesh);
    return 3;
}
static DWORD WINAPI options(ID3DXMesh *self) {
    REJECT(self != &mesh);
    return 0;
}
static DWORD WINAPI stride(ID3DXMesh *self) {
    REJECT(self != &mesh);
    return 20;
}
static HRESULT WINAPI declaration(ID3DXMesh *self, D3DVERTEXELEMENT9 *out) {
    REJECT(self != &mesh || !out);
    const D3DVERTEXELEMENT9 decl[] = {{0, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0},
                                      {0, 12, D3DDECLTYPE_FLOAT2, 0, D3DDECLUSAGE_TEXCOORD, 2},
                                      D3DDECL_END()};
    memcpy(out, decl, sizeof decl);
    return S_OK;
}
static HRESULT WINAPI lock_v(ID3DXMesh *self, DWORD flags, void **out) {
    REJECT(self != &mesh || locked || flags != D3DLOCK_READONLY || !out);
    locked = 1;
    *out = vertices + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_v(ID3DXMesh *self) {
    REJECT(self != &mesh || locked != 1);
    locked = 0;
    return S_OK;
}
static HRESULT WINAPI lock_i(ID3DXMesh *self, DWORD flags, void **out) {
    REJECT(self != &mesh || locked || flags != D3DLOCK_READONLY || !out);
    locked = 2;
    *out = indices + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_i(ID3DXMesh *self) {
    REJECT(self != &mesh || locked != 2);
    locked = 0;
    return S_OK;
}
static D3DRESOURCETYPE WINAPI type(IDirect3DTexture9 *self) {
    REJECT(self != &tex);
    return D3DRTYPE_TEXTURE;
}
static HRESULT WINAPI describe(IDirect3DSurface9 *self, D3DSURFACE_DESC *out) {
    REJECT(self != &surface || !out);
    *out = (D3DSURFACE_DESC){.Width = 2, .Height = 2, .Format = D3DFMT_A8R8G8B8, .Type = D3DRTYPE_SURFACE};
    return S_OK;
}
static HRESULT WINAPI desc(IDirect3DTexture9 *self, UINT i, D3DSURFACE_DESC *out) {
    REJECT(self != &tex || i);
    return describe(&surface, out);
}
static HRESULT WINAPI get(IDirect3DTexture9 *self, UINT i, IDirect3DSurface9 **out) {
    REJECT(self != &tex || i || refs || !out);
    ++refs;
    *out = &surface;
    return S_OK;
}
static ULONG WINAPI release(IDirect3DSurface9 *self) {
    REJECT(self != &surface || locked || refs != 1);
    return --refs;
}
static HRESULT WINAPI lock(IDirect3DSurface9 *self, D3DLOCKED_RECT *out, const RECT *region, DWORD flags) {
    REJECT(self != &surface || !refs || locked || !out || region || flags != D3DLOCK_READONLY);
    locked = 3;
    ++reads;
    *out = (D3DLOCKED_RECT){.pBits = pixels + 1, .Pitch = 11};
    return S_OK;
}
static HRESULT WINAPI unlock(IDirect3DSurface9 *self) {
    REJECT(self != &surface || !refs || locked != 3);
    locked = 0;
    return S_OK;
}
static HRESULT WINAPI progress(float fraction, void *ctx) {
    REJECT(ctx != &steps || refs || locked || fraction != (float)steps);
    return ++steps == abort_step ? S_FALSE : S_OK;
}
static HRESULT WINAPI signal_at(const D3DXVECTOR2 *uv, UINT face, UINT dimension, void *ctx, float *out) {
    REJECT(!uv || face || dimension != 2 || ctx != &signals || !out || refs || locked);
    REJECT(uv->x < 0 || uv->y < 0 || uv->x + uv->y > 1);
    ++signals;
    if (reject_sample)
        return E_FAIL;
    out[0] = uv->x;
    out[1] = 2 * uv->y;
    return S_OK;
}
static int tensor(ID3DXBuffer *blob, float xx, float xy, float yy) {
    CHECK(blob && ID3DXBuffer_GetBufferSize(blob) == 12);
    float values[3];
    memcpy(values, ID3DXBuffer_GetBufferPointer(blob), sizeof values);
    CHECK(values[0] == xx && values[1] == xy && values[2] == yy);
    CHECK(!ID3DXBuffer_Release(blob));
    CHECK(!refs && !locked && !bad && steps == 2);
    steps = 0;
    return 0;
}
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    GET(D3DXComputeIMTFromPerVertexSignal);
    GET(D3DXComputeIMTFromPerTexelSignal);
    GET(D3DXComputeIMTFromSignal);
    GET(D3DXComputeIMTFromTexture);
    ID3DXMeshVtbl mtab = {.GetNumVertices = count,
                          .GetNumFaces = faces,
                          .GetOptions = options,
                          .GetNumBytesPerVertex = stride,
                          .GetDeclaration = declaration,
                          .LockIndexBuffer = lock_i,
                          .UnlockIndexBuffer = unlock_i,
                          .LockVertexBuffer = lock_v,
                          .UnlockVertexBuffer = unlock_v};
    IDirect3DTexture9Vtbl ttab = {.GetType = type, .GetLevelDesc = desc, .GetSurfaceLevel = get};
    IDirect3DSurface9Vtbl stab = {
        .Release = release, .GetDesc = describe, .LockRect = lock, .UnlockRect = unlock};
    mesh.lpVtbl = &mtab;
    tex.lpVtbl = &ttab;
    surface.lpVtbl = &stab;
    const float rows[] = {1, 0, 0, 0, 0, 1, 1, 0, 1, 0, 1, 0, 1, 0, 1};
    const WORD tri[] = {0, 1, 2};
    memcpy(vertices + 1, rows, sizeof rows);
    memcpy(indices + 1, tri, sizeof tri);
    const float data[] = {0, 0, 88, 1, 0, 99, 0, 2, 77};
    ID3DXBuffer *out = NULL;
    CHECK(pD3DXComputeIMTFromPerVertexSignal(&mesh, data, 2, 12, 0, progress, &steps, &out) == S_OK);
    CHECK(!tensor(out, 4, 0, 16));
    float texels[] = {0, 0, 17, 1, 0, 19, 0, 1, 23, 1, 1, 29};
    CHECK(pD3DXComputeIMTFromPerTexelSignal(&mesh, 2, texels, 2, 2, 2, 3, 0, progress, &steps, &out) == S_OK);
    CHECK(!tensor(out, 3, 0, 3));
    CHECK(pD3DXComputeIMTFromTexture(&mesh, &tex, 2, D3DXIMT_WRAP_UV, progress, &steps, &out) == S_OK);
    CHECK(!tensor(out, 4, 0, 4) && reads == 1 && pixels[0] == 0x55 && pixels[21] == 0xdd);
    CHECK(pD3DXComputeIMTFromSignal(&mesh, 2, 2, 0.6f, 0, signal_at, &signals, progress, &steps, &out) ==
          S_OK);
    CHECK(!tensor(out, 4, 0, 16) && signals == 15);
    abort_step = 2;
    CHECK(pD3DXComputeIMTFromPerVertexSignal(&mesh, data, 2, 12, 0, progress, &steps, &out) == E_ABORT);
    CHECK(steps == 2 && !out);
    reject_sample = TRUE;
    CHECK(pD3DXComputeIMTFromSignal(&mesh, 2, 2, 1.f, 0, signal_at, &signals, NULL, NULL, &out) == E_FAIL);
    CHECK(signals == 16 && !out);
    CHECK(pD3DXComputeIMTFromPerVertexSignal(&mesh, data, 2, 4, 0, NULL, NULL, &out) == D3DERR_INVALIDCALL);
    CHECK(!out && !bad && !refs && !locked);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_imt");
    return 0;
}
