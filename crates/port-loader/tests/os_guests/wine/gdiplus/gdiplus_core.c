// GDI+ Win64 mixed FP, borrowed DC, HGLOBAL IStream and multi-page codec checks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GP(ord, name, ...)                                                \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))

typedef struct {
    UINT count;
    UINT pad;
    GUID guid;
    UINT values, kind;
    UINT *data;
} Params;
_Static_assert(sizeof(Params) == 40 && offsetof(Params, data) == 32, "Win64 encoder layout");

static ULONG release_stream(void *stream) {
    ULONG(WINAPI * release)(void *) = (*(void ***)stream)[2];
    return release(stream);
}

int main(void) {
    HMODULE lib = LoadLibraryA("gdiplus.dll");
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(lib && gdi && ole);
    HRESULT(WINAPI * create_stream)(HGLOBAL, BOOL, void **) =
        (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    COLORREF(WINAPI * set_pixel)(HDC, int, int, COLORREF) = (void *)GetProcAddress(gdi, "SetPixel");
    void *(WINAPI * alloc)(SIZE_T) = (void *)GetProcAddress(lib, "GdipAlloc");
    void(WINAPI * dealloc)(void *) = (void *)GetProcAddress(lib, "GdipFree");
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(create_stream && set_pixel && alloc && dealloc && shutdown_gp);
    CHECK((void *)alloc == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(34)));
    CHECK((void *)dealloc == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(225)));
    GP(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    GP(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    GP(75, GdipCreateBitmapFromStreamICM, void *, void **);
    GP(38, GdipBitmapGetPixel, void *, int, int, UINT *);
    GP(40, GdipBitmapSetPixel, void *, int, int, UINT);
    GP(143, GdipDisposeImage, void *);
    GP(275, GdipGetImageGraphicsContext, void *, void **);
    GP(135, GdipDeleteGraphics, void *);
    GP(245, GdipGetDC, void *, HDC *);
    GP(455, GdipReleaseDC, void *, HDC);
    GP(307, GdipGetNearestColor, void *, UINT *);
    GP(527, GdipSetPageScale, void *, float);
    GP(528, GdipSetPageUnit, void *, int);
    GP(308, GdipGetPageScale, void *, float *);
    GP(309, GdipGetPageUnit, void *, int *);
    GP(460, GdipResetPageTransform, void *);
    GP(391, GdipImageForceValidation, void *);
    GP(392, GdipImageGetFrameCount, void *, const GUID *, UINT *);
    GP(393, GdipImageGetFrameDimensionsCount, void *, UINT *);
    GP(394, GdipImageGetFrameDimensionsList, void *, GUID *, UINT);
    GP(396, GdipImageSelectActiveFrame, void *, const GUID *, UINT);
    GP(478, GdipSaveImageToStream, void *, void *, const GUID *, const void *);
    GP(474, GdipSaveAdd, void *, const void *);
    GP(475, GdipSaveAddImage, void *, void *, const void *);

    BYTE *mem = alloc(42);
    CHECK(mem);
    ULONG_PTR token = 0;
    uint64_t startup[3] = {2, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL));
    void *src = NULL, *graphics = NULL;
    CHECK(!GdipCreateBitmapFromScan0(2, 1, 0, 0x26200a, NULL, &src));
    CHECK(!GdipGetImageGraphicsContext(src, &graphics));
    CHECK(!GdipSetPageUnit(graphics, 4));
    CHECK(!GdipSetPageScale(graphics, 3.5f));
    float scale = 0;
    int unit = 0;
    CHECK(!GdipGetPageScale(graphics, &scale) && scale == 3.5f);
    CHECK(!GdipResetPageTransform(graphics));
    CHECK(!GdipGetPageScale(graphics, &scale) && scale == 1.0f);
    CHECK(!GdipGetPageUnit(graphics, &unit) && unit == 1);
    UINT pixel = 0x12345678;
    CHECK(!GdipGetNearestColor(graphics, &pixel) && pixel == 0x12345678);
    HDC dc = NULL;
    CHECK(!GdipGetDC(graphics, &dc) && dc);
    CHECK(GdipGetDC(graphics, &dc) == 4);
    CHECK(GdipDeleteGraphics(graphics) == 4);
    CHECK(set_pixel(dc, 1, 0, RGB(255, 0, 0)) == RGB(255, 0, 0));
    CHECK(!GdipReleaseDC(graphics, dc));
    CHECK(GdipReleaseDC(graphics, dc) == 2);
    CHECK(!GdipDeleteGraphics(graphics));
    CHECK(!GdipBitmapGetPixel(src, 1, 0, &pixel) && pixel == 0xffff0000);
    CHECK(!GdipBitmapGetPixel(src, 0, 0, &pixel) && pixel == 0);

    void *extra = NULL, *stream = NULL;
    CHECK(!GdipCreateBitmapFromScan0(2, 1, 0, 0x26200a, NULL, &extra));
    CHECK(!GdipBitmapSetPixel(extra, 1, 0, 0xff00ff00));
    CHECK(create_stream(NULL, TRUE, &stream) == S_OK && stream);
    GUID tiff = {0x557cf405, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}};
    UINT flag = 18;
    Params params = {1, 0, {0x292266fc, 0xac40, 0x47bf, {0x8c, 0xfc, 0xa8, 0x5b, 0x89, 0xa6, 0x55, 0xde}},
                     1, 4, &flag};
    memset(mem, 0xab, 42);
    memcpy(mem + 1, &params, sizeof(params));
    CHECK(GdipSaveAdd(src, mem + 1) == 7);
    CHECK(!GdipSaveImageToStream(src, stream, &tiff, mem + 1));
    CHECK(GdipSaveAdd(src, mem + 1) == 2);
    flag = 23;
    CHECK(!GdipSaveAddImage(src, extra, mem + 1));
    CHECK(!GdipDisposeImage(extra));
    CHECK(!GdipBitmapSetPixel(src, 1, 0, 0xff0000ff));
    CHECK(!GdipSaveAdd(src, mem + 1));
    flag = 20;
    CHECK(!GdipSaveAdd(src, mem + 1));
    CHECK(GdipSaveAdd(src, mem + 1) == 7);
    CHECK(mem[0] == 0xab && mem[41] == 0xab);
    CHECK(!GdipDisposeImage(src));
    void *loaded = NULL;
    CHECK(!GdipCreateBitmapFromStreamICM(stream, &loaded));
    CHECK(release_stream(stream) == 0);
    CHECK(!GdipImageForceValidation(loaded));
    UINT count = 0;
    GUID page = {0};
    CHECK(!GdipImageGetFrameDimensionsCount(loaded, &count) && count == 1);
    CHECK(!GdipImageGetFrameDimensionsList(loaded, &page, 1) && page.Data1 == 0x7462dc86);
    CHECK(!GdipImageGetFrameCount(loaded, &page, &count) && count == 3);
    static const UINT expected[] = {0xffff0000, 0xff00ff00, 0xff0000ff};
    for (UINT i = 0; i < 3; ++i) {
        CHECK(!GdipImageSelectActiveFrame(loaded, &page, i));
        CHECK(!GdipBitmapGetPixel(loaded, 1, 0, &pixel) && pixel == expected[i]);
    }
    CHECK(GdipImageSelectActiveFrame(loaded, &page, 3) == 2);
    CHECK(!GdipBitmapGetPixel(loaded, 1, 0, &pixel) && pixel == expected[2]);
    CHECK(!GdipDisposeImage(loaded));
    shutdown_gp(token);
    dealloc(mem);
    CHECK(FreeLibrary(lib) && FreeLibrary(ole) && FreeLibrary(gdi));
    puts("gdiplus_core OK");
    puts("PASS gdiplus_core");
    return 0;
}
