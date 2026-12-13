// Exercise real Win64 mixed XMM/stack calls and GDI+ handle lifetimes.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define BIND(sym, ...)                                                  \
    int(WINAPI * sym)(__VA_ARGS__) = (void *)GetProcAddress(dll, #sym); \
    CHECK(sym)
#define SLOT(sym, n, ...)   \
    BIND(sym, __VA_ARGS__); \
    CHECK((void *)sym == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(n)))

int main(void) {
    HMODULE dll = LoadLibraryW(L"gdiplus.dll");
    CHECK(dll);
    BIND(GdiplusStartup, ULONG_PTR *, const void *, void *);
    void(WINAPI * shutdown)(ULONG_PTR) = (void *)GetProcAddress(dll, "GdiplusShutdown");
    CHECK(shutdown);
    BIND(GdipCreateBitmapFromScan0, INT, INT, INT, INT, BYTE *, void **);
    BIND(GdipGetImageGraphicsContext, void *, void **);
    BIND(GdipFillRectangleI, void *, void *, INT, INT, INT, INT);
    BIND(GdipBitmapGetPixel, void *, INT, INT, UINT *);
    BIND(GdipGetImageWidth, void *, UINT *);
    BIND(GdipGetImagePixelFormat, void *, INT *);
    BIND(GdipDeleteGraphics, void *);
    BIND(GdipDisposeImage, void *);
    BIND(GdipDeleteBrush, void *);
    SLOT(GdipCreateTexture2, 125, void *, UINT, float, float, float, float, void **);
    SLOT(GdipCreateTextureIA, 128, void *, void *, float, float, float, float, void **);
    SLOT(GdipGetTextureImage, 384, void *, void **);
    SLOT(GdipSetTextureWrapMode, 578, void *, UINT);
    SLOT(GdipGetTextureWrapMode, 386, void *, UINT *);
    SLOT(GdipTranslateTextureTransform, 599, void *, float, float, UINT);
    SLOT(GdipScaleTextureTransform, 483, void *, float, float, UINT);
    SLOT(GdipRotateTextureTransform, 472, void *, float, UINT);
    SLOT(GdipResetTextureTransform, 464, void *);
    SLOT(GdipCreateCachedBitmap, 76, void *, void *, void **);
    SLOT(GdipDrawCachedBitmap, 151, void *, void *, INT, INT);
    SLOT(GdipDeleteCachedBitmap, 131, void *);
    SLOT(GdipGetImageThumbnail, 282, void *, UINT, UINT, void **, void *, void *);
    SLOT(GdipCreateBitmapFromGdiDib, 68, const BITMAPINFO *, void *, void **);
    SLOT(GdipCreateBitmapFromHICON, 71, HICON, void **);
    SLOT(GdipCreateBitmapFromResource, 72, HINSTANCE, LPCWSTR, void **);
    SLOT(GdipCreateHICONFromBitmap, 88, void *, HICON *);

    ULONG_PTR token = 0;
    uint64_t input[] = {1, 0, 0};
    CHECK(!GdiplusStartup(&token, input, NULL));
    UINT pixels[] = {0, 0, 0, 0, 0xffff0000, 0xff00ff00};
    void *src = NULL, *dst = NULL, *g = NULL, *brush = NULL, *crop = NULL;
    CHECK(!GdipCreateBitmapFromScan0(3, 2, 12, 0x26200a, (BYTE *)pixels, &src));
    CHECK(!GdipCreateBitmapFromScan0(6, 3, 0, 0x26200a, NULL, &dst));
    CHECK(!GdipGetImageGraphicsContext(dst, &g));
    CHECK(!GdipCreateTexture2(src, 0, 1.0f, 1.0f, 2.0f, 1.0f, &brush));
    CHECK(!GdipGetTextureImage(brush, &crop));
    UINT n = 0;
    CHECK(!GdipGetImageWidth(crop, &n) && n == 2);
    CHECK(!GdipBitmapGetPixel(crop, 1, 0, &n) && n == 0xff00ff00);
    CHECK(!GdipSetTextureWrapMode(brush, 1));
    CHECK(!GdipGetTextureWrapMode(brush, &n) && n == 1);
    CHECK(!GdipScaleTextureTransform(brush, 1.0f, 1.0f, 1));
    CHECK(!GdipRotateTextureTransform(brush, 180.0f, 0));
    CHECK(!GdipResetTextureTransform(brush));
    CHECK(!GdipTranslateTextureTransform(brush, 1.0f, 0.0f, 1));
    memset(pixels, 0, sizeof(pixels));
    CHECK(!GdipDisposeImage(src));
    CHECK(!GdipFillRectangleI(g, brush, 0, 0, 6, 1));
    CHECK(!GdipBitmapGetPixel(dst, 1, 0, &n) && n == 0xffff0000);
    CHECK(!GdipBitmapGetPixel(dst, 3, 0, &n) && n == 0xff00ff00);
    CHECK(!GdipDeleteBrush(brush));

    void *cache = NULL, *thumb = NULL;
    CHECK(!GdipCreateTextureIA(crop, NULL, 1.0f, 0.0f, 1.0f, 1.0f, &brush));
    CHECK(!GdipFillRectangleI(g, brush, 0, 1, 6, 1));
    CHECK(!GdipBitmapGetPixel(dst, 0, 1, &n) && n == 0xff00ff00);
    CHECK(!GdipDeleteBrush(brush));
    CHECK(!GdipGetImageThumbnail(crop, 2, 1, &thumb, NULL, NULL));
    INT format = 0;
    CHECK(!GdipGetImagePixelFormat(thumb, &format) && format == 0x0e200b);
    CHECK(!GdipCreateCachedBitmap(thumb, g, &cache));
    CHECK(!GdipDisposeImage(thumb));
    CHECK(!GdipDisposeImage(crop));
    CHECK(!GdipDrawCachedBitmap(g, cache, 1, 2));
    CHECK(!GdipBitmapGetPixel(dst, 1, 2, &n) && n == 0xffff0000);
    CHECK(!GdipBitmapGetPixel(dst, 2, 2, &n) && n == 0xff00ff00);
    CHECK(!GdipDeleteCachedBitmap(cache));
    CHECK(!GdipDeleteGraphics(g));

    HICON icon = NULL;
    CHECK(!GdipCreateHICONFromBitmap(dst, &icon) && icon);
    CHECK(!GdipDisposeImage(dst));
    CHECK(!GdipCreateBitmapFromHICON(icon, &src));
    CHECK(DestroyIcon(icon));
    CHECK(!GdipBitmapGetPixel(src, 1, 2, &n) && n == 0xffff0000);
    CHECK(!GdipBitmapGetPixel(src, 0, 2, &n) && !n);
    CHECK(!GdipDisposeImage(src));

    BITMAPINFO bmi = {0};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = 3;
    bmi.bmiHeader.biHeight = 2;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    CHECK(!GdipCreateBitmapFromGdiDib(&bmi, pixels, &src));
    pixels[3] = 0x00123456;
    CHECK(!GdipBitmapGetPixel(src, 0, 0, &n) && n == 0xff123456);
    CHECK(!GdipDisposeImage(src));
    CHECK(!GdipCreateBitmapFromResource(NULL, MAKEINTRESOURCEW(32754), &src));
    CHECK(!GdipGetImageWidth(src, &n) && n);
    CHECK(!GdipDisposeImage(src));

    shutdown(token);
    CHECK(FreeLibrary(dll));
    puts("gdiplus texture, cache, thumbnail, DIB and icon checks passed");
    puts("PASS gdiplus_texture");
    return 0;
}
