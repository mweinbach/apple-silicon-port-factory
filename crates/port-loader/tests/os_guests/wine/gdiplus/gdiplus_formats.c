// Win64 GDI+ native channels, signed stride, DDB and DIB snapshots, and image sampling.
#undef _WIN32_WINNT
#include "check.h"
#define GP(ord, name, ...)                                                \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))
typedef struct {
    UINT width, height;
    int pitch, format;
    BYTE *bits;
    ULONG_PTR reserved;
} Locked;
_Static_assert(sizeof(Locked) == 32, "Win64 BitmapData layout");
enum {
    GRAY16 = 0x101004,
    CMYK = 0x200f,
    ARGB = 0x26200a,
    PARGB = 0xe200b,
    INDEXED8 = 0x30803,
    MONO = 0x30101
};

int main(void) {
    HMODULE lib = LoadLibraryA("gdiplus.dll");
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(lib && gdi);
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    HBITMAP(WINAPI * new_ddb)(int, int, UINT, UINT, const void *) =
        (void *)GetProcAddress(gdi, "CreateBitmap");
    HBITMAP(WINAPI * new_dib)(HDC, const void *, UINT, void **, HANDLE, DWORD) =
        (void *)GetProcAddress(gdi, "CreateDIBSection");
    BOOL(WINAPI * release)(HGDIOBJ) = (void *)GetProcAddress(gdi, "DeleteObject");
    CHECK(shutdown_gp && new_ddb && new_dib && release);
    GP(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    GP(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    GP(70, GdipCreateBitmapFromHBITMAP, HBITMAP, HPALETTE, void **);
    GP(87, GdipCreateHBITMAPFromBitmap, void *, HBITMAP *, UINT);
    GP(38, GdipBitmapGetPixel, void *, int, int, UINT *);
    GP(40, GdipBitmapSetPixel, void *, int, int, UINT);
    GP(39, GdipBitmapLockBits, void *, const void *, UINT, int, Locked *);
    GP(42, GdipBitmapUnlockBits, void *, Locked *);
    GP(623, GdipBitmapConvertFormat, void *, int, UINT, UINT, const void *, float);
    GP(280, GdipGetImagePixelFormat, void *, int *);
    GP(282, GdipGetImageThumbnail, void *, UINT, UINT, void **, void *, void *);
    GP(275, GdipGetImageGraphicsContext, void *, void **);
    GP(516, GdipSetInterpolationMode, void *, int);
    GP(174, GdipDrawImageRectI, void *, void *, int, int, int, int);
    GP(127, GdipCreateTexture, void *, int, void **);
    GP(483, GdipScaleTextureTransform, void *, float, float, int);
    GP(390, GdipGraphicsClear, void *, UINT);
    GP(219, GdipFillRectangleI, void *, void *, int, int, int, int);
    GP(130, GdipDeleteBrush, void *);
    GP(135, GdipDeleteGraphics, void *);
    GP(143, GdipDisposeImage, void *);
    ULONG_PTR token = 0;
    uint64_t startup[3] = {2, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL));
    int format = 0;
    UINT color = 0;
    void *image = NULL, *other = NULL, *dc = NULL;
    BYTE raw[34];
    memset(raw, 0xa5, sizeof(raw));
    raw[19] = 0x23;
    raw[20] = 0x71;
    CHECK(!GdipCreateBitmapFromScan0(10, 2, -12, GRAY16, raw + 13, &image));
    CHECK(!GdipGetImagePixelFormat(image, &format) && format == GRAY16);
    Locked lock = {0};
    CHECK(GdipBitmapLockBits(image, NULL, 1, PARGB, &lock) == 2);
    CHECK(!GdipBitmapLockBits(image, NULL, 1, GRAY16, &lock));
    CHECK(lock.pitch == -12 && lock.bits == raw + 13 && lock.width == 10 && lock.height == 2);
    CHECK(!GdipBitmapUnlockBits(image, &lock));
    CHECK(!GdipBitmapGetPixel(image, 9, 1, &color) && color == 0xff717171);
    CHECK(!GdipBitmapSetPixel(image, 9, 1, 0x01ff0000));
    CHECK(raw[19] == 0xab && raw[20] == 0x54 && raw[0] == 0xa5 && raw[33] == 0xa5);
    CHECK(GdipGetImageGraphicsContext(image, &dc) == 3 && !dc);
    CHECK(GdipGetImageThumbnail(image, 0, 0, &other, NULL, NULL) == 3 && !other);
    CHECK(!GdipDisposeImage(image));

    BYTE inks[] = {0xa5, 0, 128, 255, 127, 255, 70, 5, 255, 0x5a};
    CHECK(!GdipCreateBitmapFromScan0(2, 1, 8, CMYK, inks + 1, &image));
    CHECK(!GdipBitmapGetPixel(image, 0, 0, &color) && color == 0xff804000);
    HBITMAP hb = NULL;
    CHECK(GdipCreateHBITMAPFromBitmap(image, &hb, 0) == 2 && !hb);
    CHECK(!GdipBitmapConvertFormat(image, ARGB, 0, 0, NULL, 0.f));
    CHECK(!GdipBitmapSetPixel(image, 0, 0, 0x11800040));
    CHECK(!GdipBitmapConvertFormat(image, CMYK, 0, 0, NULL, 0.f));
    CHECK(!GdipBitmapLockBits(image, NULL, 1, CMYK, &lock));
    BYTE expected[] = {0, 255, 128, 127, 0, 0, 0, 255};
    CHECK(!memcmp(lock.bits, expected, 8) && lock.bits != inks + 1);
    CHECK(!GdipBitmapUnlockBits(image, &lock));
    CHECK(!GdipDisposeImage(image));

    // Duplicate palette colors must keep distinct indices after deleting the original.
    DWORD hdr[] = {40, 2, 2, 0x80001, 0, 0, 0, 0, 4, 0, 0, 0x332211, 0x332211, 0xf00102};
    BYTE rows[] = {1, 0, 0, 0, 2, 3, 0, 0};
    void *bits = NULL;
    hb = new_dib(NULL, hdr, 0, &bits, NULL, 0);
    CHECK(hb && bits);
    memcpy(bits, rows, sizeof(rows));
    CHECK(!GdipCreateBitmapFromHBITMAP(hb, NULL, &image) && release(hb));
    CHECK(!GdipGetImagePixelFormat(image, &format) && format == INDEXED8);
    CHECK(!GdipBitmapLockBits(image, NULL, 1, INDEXED8, &lock));
    CHECK(lock.bits[0] == 2 && lock.bits[1] == 3 && lock.bits[lock.pitch] == 1);
    CHECK(!GdipBitmapUnlockBits(image, &lock));
    CHECK(!GdipBitmapGetPixel(image, 1, 0, &color) && color == 0xfff00102);
    CHECK(!GdipDisposeImage(image));
    BYTE mask[] = {0xa0, 0};
    hb = new_ddb(3, 1, 1, 1, mask);
    CHECK(hb && !GdipCreateBitmapFromHBITMAP(hb, NULL, &image) && release(hb));
    CHECK(!GdipGetImagePixelFormat(image, &format) && format == MONO);
    CHECK(!GdipBitmapGetPixel(image, 0, 0, &color) && color == 0xffffffff);
    CHECK(!GdipBitmapGetPixel(image, 1, 0, &color) && color == 0xff000000);
    CHECK(!GdipDisposeImage(image));

    UINT pixels[] = {0xff000000, 0xffffffff, 0xff000000, 0xff000000};
    CHECK(!GdipCreateBitmapFromScan0(4, 1, 16, ARGB, pixels, &image));
    CHECK(!GdipCreateBitmapFromScan0(1, 1, 0, ARGB, NULL, &other));
    CHECK(!GdipGetImageGraphicsContext(other, &dc));
    UINT modes[] = {0xff808080, 0xff8f8f8f, 0xff000000, 0xff404040, 0xff404040};
    for (int mode = 3; mode <= 7; ++mode) {
        CHECK(!GdipSetInterpolationMode(dc, mode));
        CHECK(!GdipDrawImageRectI(dc, image, 0, 0, 1, 1));
        CHECK(!GdipBitmapGetPixel(other, 0, 0, &color) && color == modes[mode - 3]);
    }
    void *brush = NULL;
    CHECK(!GdipCreateTexture(image, 0, &brush));
    CHECK(!GdipScaleTextureTransform(brush, 0.25f, 1.f, 0));
    CHECK(!GdipGraphicsClear(dc, 0xff000000));
    CHECK(!GdipFillRectangleI(dc, brush, 0, 0, 1, 1));
    CHECK(!GdipBitmapGetPixel(other, 0, 0, &color) && color == 0xff404040);
    CHECK(!GdipDeleteBrush(brush));
    CHECK(!GdipDeleteGraphics(dc));
    CHECK(!GdipDisposeImage(image));
    CHECK(!GdipDisposeImage(other));
    shutdown_gp(token);
    puts("verified raw Gray16/CMYK, DDB/DIB palette snapshots, and five image filters");
    puts("PASS gdiplus_formats");
    return 0;
}
