// Standalone x64 guest covering GDI+ and real DirectDraw7 COM callbacks.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <ddraw.h>

typedef struct {
    UINT version;
    void *callback;
    BOOL no_thread, no_codecs;
} Startup;
typedef HRESULT(WINAPI *CreateDirectDraw)(GUID *, void **, REFIID, IUnknown *);
typedef UINT(WINAPI *FromSurface)(IDirectDrawSurface7 *, void **);
typedef UINT(WINAPI *Start)(ULONG_PTR *, const Startup *, void *);
typedef void(WINAPI *Stop)(ULONG_PTR);
typedef UINT(WINAPI *GetColor)(void *, INT, INT, UINT *);
typedef UINT(WINAPI *Dispose)(void *);

int main(void) {
    HMODULE gp = LoadLibraryW(L"gdiplus.dll"), dll = LoadLibraryW(L"ddraw.dll");
    CHECK(gp && dll);
    CreateDirectDraw create = (void *)GetProcAddress(dll, "DirectDrawCreateEx");
    Start start = (void *)GetProcAddress(gp, "GdiplusStartup");
    Stop stop = (void *)GetProcAddress(gp, "GdiplusShutdown");
    FromSurface from_surface = (void *)GetProcAddress(gp, "GdipCreateBitmapFromDirectDrawSurface");
    GetColor get_color = (void *)GetProcAddress(gp, "GdipBitmapGetPixel");
    Dispose dispose = (void *)GetProcAddress(gp, "GdipDisposeImage");
    CHECK(create && start && stop && from_surface && get_color && dispose);
    CHECK((void *)from_surface == (void *)GetProcAddress(gp, MAKEINTRESOURCEA(65)));
    const GUID dd7 = {0x15e65ec0, 0x3b9c, 0x11d2, {0xb9, 0x2f, 0, 0x60, 0x97, 0x97, 0xea, 0x5b}};
    IDirectDraw7 *dd = NULL;
    IDirectDrawSurface7 *surface = NULL;
    ULONG_PTR token = 0;
    Startup input = {2, NULL, FALSE, FALSE};
    CHECK(start(&token, &input, NULL) == 0 && token);
    CHECK(create(NULL, (void **)&dd, &dd7, NULL) == DD_OK && dd);
    CHECK(IDirectDraw7_SetCooperativeLevel(dd, NULL, DDSCL_NORMAL) == DD_OK);
    DDSURFACEDESC2 desc = {0}, locked = {0};
    _Static_assert(sizeof(desc) == 136, "Win64 DDSURFACEDESC2 layout");
    desc.dwSize = sizeof(desc);
    desc.dwFlags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT;
    desc.dwWidth = 2;
    desc.dwHeight = 1;
    desc.ddsCaps.dwCaps = DDSCAPS_OFFSCREENPLAIN | DDSCAPS_SYSTEMMEMORY;
    desc.ddpfPixelFormat.dwSize = sizeof(DDPIXELFORMAT);
    desc.ddpfPixelFormat.dwFlags = DDPF_RGB;
    desc.ddpfPixelFormat.dwRGBBitCount = 32;
    desc.ddpfPixelFormat.dwRBitMask = 0xff0000;
    desc.ddpfPixelFormat.dwGBitMask = 0xff00;
    desc.ddpfPixelFormat.dwBBitMask = 0xff;
    CHECK(IDirectDraw7_CreateSurface(dd, &desc, &surface, NULL) == DD_OK && surface);
    locked.dwSize = sizeof(locked);
    CHECK(IDirectDrawSurface7_Lock(surface, NULL, &locked, DDLOCK_WAIT | DDLOCK_WRITEONLY, NULL) == DD_OK);
    CHECK(locked.lpSurface && locked.lPitch >= 8);
    UINT pixels[] = {0x00112233u, 0x12445566u};
    memcpy(locked.lpSurface, pixels, sizeof(pixels));
    CHECK(IDirectDrawSurface7_Unlock(surface, NULL) == DD_OK);
    void *image = NULL;
    CHECK(from_surface(NULL, &image) == 2 && !image);
    BYTE output[10];
    memset(output, 0xff, sizeof(output));
    CHECK(from_surface(surface, (void **)(output + 1)) == 0);
    memcpy(&image, output + 1, sizeof(image));
    CHECK(image && output[0] == 0xff && output[9] == 0xff);
    CHECK(IDirectDrawSurface7_Release(surface) == 1);
    UINT pixel = 0;
    CHECK(get_color(image, 0, 0, &pixel) == 0 && pixel == 0xff112233u);
    CHECK(get_color(image, 1, 0, &pixel) == 0 && pixel == 0xff445566u);
    CHECK(IDirectDrawSurface7_AddRef(surface) == 2);
    CHECK(dispose(image) == 0);
    CHECK(IDirectDrawSurface7_Release(surface) == 0);
    CHECK(IDirectDraw7_Release(dd) == 0);
    stop(token);
    CHECK(FreeLibrary(dll) && FreeLibrary(gp));
    puts("gdiplus DirectDraw OK");
    puts("PASS gdiplus_directdraw");
    return 0;
}
