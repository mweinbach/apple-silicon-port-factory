// x64 guest DirectDraw7 callbacks exposing tightly bounded FOURCC surfaces.
#undef _WIN32_WINNT
#include "check.h"
#include <ddraw.h>
#define GP(ord, name, ...)                                                \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))
typedef struct {
    void **methods;
    ULONG refs, locks, unlocks;
    DDSURFACEDESC2 desc;
} Source;
static ULONG WINAPI add_ref(Source *self) {
    return ++self->refs;
}
static ULONG WINAPI drop_ref(Source *self) {
    return --self->refs;
}
static HRESULT WINAPI query_interface(Source *self, const GUID *iid, void **out) {
    const GUID surface7 = {0x06675a80, 0x3b9b, 0x11d2, {0xb9, 0x2f, 0x00, 0x60, 0x97, 0x97, 0xea, 0x5b}};
    if (!iid || !out || memcmp(iid, &surface7, sizeof(*iid)))
        return E_NOINTERFACE;
    add_ref(self);
    *out = self;
    return S_OK;
}
static HRESULT WINAPI lock_source(Source *self, RECT *rect, DDSURFACEDESC2 *out, DWORD flags, HANDLE event) {
    if (rect || event || flags != (DDLOCK_WAIT | DDLOCK_READONLY) || out->dwSize != sizeof(*out))
        return E_INVALIDARG;
    ++self->locks;
    *out = self->desc;
    return S_OK;
}
static HRESULT WINAPI unlock_source(Source *self, RECT *rect) {
    if (rect || self->unlocks >= self->locks)
        return E_INVALIDARG;
    ++self->unlocks;
    return S_OK;
}
typedef struct {
    UINT width, height;
    int stride, format;
    BYTE *bits;
    ULONG_PTR reserved;
} BitmapData;
int main(void) {
    HMODULE lib = LoadLibraryA("gdiplus.dll");
    CHECK(lib);
    GP(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    GP(65, GdipCreateBitmapFromDirectDrawSurface, Source *, void **);
    GP(38, GdipBitmapGetPixel, void *, int, int, UINT *);
    GP(39, GdipBitmapLockBits, void *, const void *, UINT, int, BitmapData *);
    GP(42, GdipBitmapUnlockBits, void *, BitmapData *);
    GP(45, GdipCloneBitmapAreaI, int, int, int, int, int, void *, void **);
    GP(514, GdipSetImagePalette, void *, const UINT *);
    GP(143, GdipDisposeImage, void *);
    void(WINAPI * stop)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(stop);
    uint64_t startup[3] = {2, 0, 0};
    ULONG_PTR token = 0;
    CHECK(!GdiplusStartup(&token, startup, NULL));
    void *methods[33] = {
        [0] = query_interface, [1] = add_ref, [2] = drop_ref, [25] = lock_source, [32] = unlock_source};
    Source surface = {.methods = methods, .refs = 1};
    DDSURFACEDESC2 *d = &surface.desc;
    _Static_assert(sizeof(*d) == 136, "Win64 DDSURFACEDESC2");
    d->dwSize = sizeof(*d);
    d->dwFlags = DDSD_PIXELFORMAT | DDSD_WIDTH | DDSD_HEIGHT | DDSD_LINEARSIZE;
    d->dwWidth = 5;
    d->dwHeight = 5;
    d->ddpfPixelFormat.dwSize = sizeof(DDPIXELFORMAT);
    d->ddpfPixelFormat.dwFlags = DDPF_FOURCC;
    d->ddpfPixelFormat.dwFourCC = MAKEFOURCC('D', 'X', 'T', '1');
    BYTE payload[34] = {0};
    payload[2] = 0xf8;
    payload[9] = 0xe0;
    payload[10] = 7;
    payload[17] = 31;
    payload[29] = 3;
    d->lpSurface = payload + 1;
    d->dwLinearSize = 31;
    void *image = payload;
    CHECK(GdipCreateBitmapFromDirectDrawSurface(&surface, &image) == 2 && !image);
    CHECK(surface.locks == 1 && surface.unlocks == 1 && surface.refs == 1);
    d->dwLinearSize = 32;
    CHECK(!GdipCreateBitmapFromDirectDrawSurface(&surface, &image) && image);
    CHECK(surface.locks == 2 && surface.unlocks == 2 && surface.refs == 2);
    memset(payload, 0, sizeof(payload));
    UINT color = 0;
    CHECK(!GdipBitmapGetPixel(image, 3, 3, &color) && color == 0xffff0000);
    CHECK(!GdipBitmapGetPixel(image, 4, 3, &color) && color == 0xff00ff00);
    CHECK(!GdipBitmapGetPixel(image, 0, 4, &color) && color == 0xff0000ff);
    CHECK(!GdipBitmapGetPixel(image, 4, 4, &color) && color == 0);
    void *indexed = NULL;
    CHECK(!GdipCloneBitmapAreaI(3, 3, 2, 2, 0x30402, image, &indexed));
    CHECK(!GdipBitmapGetPixel(indexed, 0, 0, &color) && color == 0xffff0000);
    CHECK(!GdipBitmapGetPixel(indexed, 1, 0, &color) && color == 0xff00ff00);
    CHECK(!GdipDisposeImage(indexed));
    CHECK(!GdipDisposeImage(image) && surface.refs == 1);

    BYTE uv[] = {81, 81, 16, 235, 81, 81, 235, 16, 90, 240, 128, 128};
    d->dwWidth = 4;
    d->dwHeight = 2;
    d->ddpfPixelFormat.dwFourCC = MAKEFOURCC('N', 'V', '1', '2');
    d->ddpfPixelFormat.dwYUVBitCount = 12;
    d->lpSurface = uv;
    d->dwLinearSize = sizeof(uv);
    CHECK(!GdipCreateBitmapFromDirectDrawSurface(&surface, &image));
    CHECK(surface.refs == 2 && surface.locks == 3 && surface.unlocks == 3);
    CHECK(!GdipBitmapGetPixel(image, 0, 1, &color) && color == 0xffff0000);
    CHECK(!GdipBitmapGetPixel(image, 2, 0, &color) && color == 0xff000000);
    CHECK(!GdipBitmapGetPixel(image, 3, 0, &color) && color == 0xffffffff);
    // Attach an explicit palette to a direct-color bitmap. Signed user rows
    // must round-trip through 1-bit and leave surrounding bytes unchanged.
    UINT table[] = {2, 2, 0xff000000, 0xffffffff};
    CHECK(!GdipSetImagePalette(image, table));
    BYTE user[10];
    memset(user, 0x5a, sizeof(user));
    BitmapData bits = {.stride = -4, .bits = user + 5};
    CHECK(!GdipBitmapLockBits(image, NULL, 7, 0x30101, &bits));
    CHECK(bits.bits == user + 5 && bits.stride == -4 && (user[5] & 0xf0) == 0x10 && (user[1] & 0xf0) == 0x20);
    user[5] = 0xc0;
    CHECK(!GdipBitmapUnlockBits(image, &bits));
    CHECK(user[0] == 0x5a && user[2] == 0x5a && user[6] == 0x5a && user[9] == 0x5a);
    CHECK(!GdipBitmapGetPixel(image, 0, 0, &color) && color == 0xffffffff);
    CHECK(!GdipBitmapGetPixel(image, 3, 0, &color) && color == 0xff000000);
    CHECK(!GdipDisposeImage(image) && surface.refs == 1);
    d->ddpfPixelFormat.dwFourCC = MAKEFOURCC('B', 'A', 'D', '!');
    CHECK(GdipCreateBitmapFromDirectDrawSurface(&surface, &image) == 6 && !image);
    CHECK(surface.refs == 1 && surface.locks == 4 && surface.unlocks == 4);
    stop(token);
    puts("verified DirectDraw7 guest callbacks, BC1 and NV12 pixels, and indexed transfers");
    puts("PASS gdiplus_fourcc");
    return 0;
}
