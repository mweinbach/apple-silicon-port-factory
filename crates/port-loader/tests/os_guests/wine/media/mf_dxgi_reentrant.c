#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <d3d11.h>
#include <mfapi.h>
#include <mferror.h>

/* Requires the two-phase DXGI lock reservation. All objects are CPU-only. */
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID texture_iid = {
    0x6f15aaf2, 0xd208, 0x4e89, {0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c}};
static const GUID surface_iid = {
    0xcafcb56c, 0x6ac3, 0x4889, {0xbf, 0x47, 0x9e, 0x23, 0xbb, 0xd2, 0x60, 0xec}};
static const GUID image_iid = {0x33ae5ea6, 0x4316, 0x436f, {0x8d, 0xdd, 0xd7, 0x3d, 0x22, 0xf8, 0x29, 0xec}};
static IMFMediaBuffer *buffer;
static IMF2DBuffer2 *image;
static ID3D11Texture2D texture;
static IDXGISurface surface;
static ULONG refs = 1;
static UINT probes, mapped, locks;
static BYTE pixels[24], dest[24];
static LONG pitch = 12;
static DWORD span = sizeof(dest);
static HRESULT unmap_error = S_OK;
static void reenter(void) {
    DWORD maximum = 0;
    BYTE *line = NULL;
    LONG stride = 0;
    if (IMFMediaBuffer_GetMaxLength(buffer, &maximum) == S_OK && (maximum == 16 || maximum == 24) &&
        IMFMediaBuffer_Lock(buffer, &line, NULL, NULL) == MF_E_INVALIDREQUEST && !line &&
        IMFMediaBuffer_Unlock(buffer) == MF_E_INVALIDREQUEST &&
        IMF2DBuffer2_GetScanline0AndPitch(image, &line, &stride) == MF_E_INVALIDREQUEST)
        ++probes;
}
static HRESULT WINAPI texture_qi(ID3D11Texture2D *self, REFIID iid, void **out) {
    *out = NULL;
    if (!memcmp(iid, &texture_iid, 16) || !memcmp(iid, &unknown_iid, 16))
        *out = self;
    else if (!memcmp(iid, &surface_iid, 16))
        *out = &surface;
    else
        return E_NOINTERFACE;
    ++refs;
    return S_OK;
}
static HRESULT WINAPI surface_qi(IDXGISurface *self, REFIID iid, void **out) {
    (void)self;
    return texture_qi(&texture, iid, out);
}
#define REFS(type, prefix)                             \
    static ULONG WINAPI prefix##_add(type *self) {     \
        (void)self;                                    \
        return ++refs;                                 \
    }                                                  \
    static ULONG WINAPI prefix##_release(type *self) { \
        (void)self;                                    \
        return --refs;                                 \
    }
REFS(ID3D11Texture2D, texture)
REFS(IDXGISurface, surface)
static HRESULT WINAPI describe(IDXGISurface *self, DXGI_SURFACE_DESC *out) {
    (void)self;
    *out = (DXGI_SURFACE_DESC){2, 2, DXGI_FORMAT_B8G8R8X8_UNORM, {1, 0}};
    return S_OK;
}
static HRESULT WINAPI map(IDXGISurface *self, DXGI_MAPPED_RECT *out, UINT flags) {
    (void)self;
    if (mapped || flags != (DXGI_MAP_READ | DXGI_MAP_WRITE))
        return E_FAIL;
    ++mapped;
    reenter();
    out->Pitch = pitch;
    out->pBits = pixels;
    return S_OK;
}
static HRESULT WINAPI unmap(IDXGISurface *self) {
    (void)self;
    if (!mapped)
        return E_FAIL;
    reenter();
    --mapped;
    return unmap_error;
}
static HRESULT WINAPI write_lock(IMF2DBuffer2 *self, MF2DBuffer_LockFlags flags, BYTE **first, LONG *stride,
                                 BYTE **base, DWORD *length) {
    (void)self;
    if (locks || flags != MF2DBuffer_LockFlags_Write || !base || !length)
        return E_FAIL;
    ++locks;
    reenter();
    *base = dest;
    *first = dest + 12;
    *stride = -12;
    *length = span;
    return S_OK;
}
static HRESULT WINAPI write_unlock(IMF2DBuffer2 *self) {
    (void)self;
    if (!locks)
        return E_FAIL;
    reenter();
    --locks;
    return S_OK;
}
static ID3D11Texture2DVtbl tv = {
    .QueryInterface = texture_qi, .AddRef = texture_add, .Release = texture_release};
static IDXGISurfaceVtbl sv = {.QueryInterface = surface_qi,
                              .AddRef = surface_add,
                              .Release = surface_release,
                              .GetDesc = describe,
                              .Map = map,
                              .Unmap = unmap};
static IMF2DBuffer2Vtbl dv = {.Lock2DSize = write_lock, .Unlock2D = write_unlock};
typedef HRESULT(WINAPI *CreateBuffer)(REFIID, IUnknown *, UINT, BOOL, IMFMediaBuffer **);
int main(void) {
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    CHECK(mf);
    CreateBuffer create = (CreateBuffer)GetProcAddress(mf, "MFCreateDXGISurfaceBuffer");
    CHECK(create);
    texture.lpVtbl = &tv;
    surface.lpVtbl = &sv;
    IMF2DBuffer2 target = {&dv};
    CHECK(create(&texture_iid, (IUnknown *)&texture, 0, FALSE, &buffer) == S_OK && buffer);
    CHECK(IMFMediaBuffer_QueryInterface(buffer, &image_iid, (void **)&image) == S_OK && image);
    memset(dest, 0xcc, sizeof(dest));
    for (UINT i = 0; i < sizeof(pixels); ++i)
        pixels[i] = (BYTE)(i + 1);
    CHECK(IMF2DBuffer2_Copy2DTo(image, &target) == S_OK && probes == 4 && !mapped && !locks);
    CHECK(!memcmp(dest + 12, pixels, 8) && !memcmp(dest, pixels + 12, 8));
    CHECK(dest[8] == 0xcc && dest[20] == 0xcc);
    span = 19;
    memset(dest, 0x55, sizeof(dest));
    CHECK(IMF2DBuffer2_Copy2DTo(image, &target) == E_INVALIDARG && probes == 8 && !mapped && !locks);
    for (UINT i = 0; i < sizeof(dest); ++i)
        CHECK(dest[i] == 0x55);
    pitch = 7;
    CHECK(IMF2DBuffer2_Copy2DTo(image, &target) == E_INVALIDARG && probes == 10 && !mapped && !locks);
    pitch = 8;
    BYTE *line = NULL;
    LONG stride = 0;
    CHECK(IMF2DBuffer2_Lock2D(image, &line, &stride) == S_OK && line == pixels && stride == 8);
    unmap_error = E_FAIL;
    CHECK(IMF2DBuffer2_Unlock2D(image) == E_FAIL && probes == 12 && !mapped);
    unmap_error = S_OK;
    CHECK(IMF2DBuffer2_Unlock2D(image) == HRESULT_FROM_WIN32(ERROR_WAS_UNLOCKED));
    DWORD maximum = 0;
    CHECK(IMFMediaBuffer_Lock(buffer, &line, &maximum, NULL) == S_OK && maximum == 16 && line == pixels);
    CHECK(IMFMediaBuffer_Unlock(buffer) == S_OK && probes == 14 && !mapped);
    IMF2DBuffer2_Release(image);
    CHECK(IMFMediaBuffer_Release(buffer) == 0 && refs == 1);
    puts("PASS mf_dxgi_reentrant");
    return 0;
}
