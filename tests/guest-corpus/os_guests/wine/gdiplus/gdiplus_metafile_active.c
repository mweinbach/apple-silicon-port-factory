// A conversion snapshots an active EmfOnly recording without finalizing it
// or writing the caller's destination stream. Reopen the final bytes as well.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

typedef struct {
    UINT version;
    void *debug;
    BOOL suppress_background, suppress_codecs;
} startup_input;
typedef struct {
    int x, y, width, height;
} rect;
#define ENTRY(name, ordinal, args)                                 \
    int(WINAPI * name) args = (void *)GetProcAddress(gdip, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(gdip, MAKEINTRESOURCEA(ordinal)))

int main(void) {
    HMODULE gdip = LoadLibraryA("gdiplus.dll"), gdi = LoadLibraryA("gdi32.dll"),
            ole = LoadLibraryA("ole32.dll");
    CHECK(gdip && gdi && ole);
    HDC(WINAPI * newdc)(HDC) = (void *)GetProcAddress(gdi, "CreateCompatibleDC");
    BOOL(WINAPI * freedc)(HDC) = (void *)GetProcAddress(gdi, "DeleteDC");
    HRESULT(WINAPI * make)(HGLOBAL, BOOL, void **) = (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    int(WINAPI * start)(ULONG_PTR *, const startup_input *, void *) =
        (void *)GetProcAddress(gdip, "GdiplusStartup");
    void(WINAPI * stop)(ULONG_PTR) = (void *)GetProcAddress(gdip, "GdiplusShutdown");
    startup_input input = {1, NULL, 0, 0};
    ULONG_PTR token = 0;
    CHECK(newdc && freedc && make && start && stop && !start(&token, &input, NULL) && token);
    ENTRY(GdipRecordMetafileStreamI, 454, (void *, HDC, UINT, const rect *, UINT, LPCWSTR, void **));
    ENTRY(GdipCreateMetafileFromStream, 104, (void *, void **));
    ENTRY(GdipGetMetafileHeaderFromMetafile, 304, (void *, void *));
    ENTRY(GdipGetMetafileDownLevelRasterizationLimit, 301, (void *, UINT *));
    ENTRY(GdipSetMetafileDownLevelRasterizationLimit, 526, (void *, UINT));
    ENTRY(GdipConvertToEmfPlus, 627, (void *, void *, BOOL *, UINT, LPCWSTR, void **));
    ENTRY(GdipCreateBitmapFromScan0, 73, (int, int, int, UINT, BYTE *, void **));
    ENTRY(GdipGetImageGraphicsContext, 275, (void *, void **));
    ENTRY(GdipCreateSolidFill, 122, (DWORD, void **));
    ENTRY(GdipFillRectangleI, 219, (void *, void *, int, int, int, int));
    ENTRY(GdipDeleteBrush, 130, (void *));
    ENTRY(GdipGraphicsClear, 390, (void *, DWORD));
    ENTRY(GdipDrawImageRectI, 174, (void *, void *, int, int, int, int));
    ENTRY(GdipBitmapGetPixel, 38, (void *, int, int, DWORD *));
    ENTRY(GdipDisposeImage, 143, (void *));
    ENTRY(GdipDeleteGraphics, 135, (void *));

    HDC dc = newdc(NULL);
    void *stream = NULL, *source = NULL, *context = NULL, *brush = NULL;
    CHECK(dc && !make(NULL, TRUE, &stream) && stream);
    void **vtable = *(void ***)stream;
    HRESULT(WINAPI * seek)(void *, LONGLONG, DWORD, ULONGLONG *) = vtable[5];
    ULONG(WINAPI * release)(void *) = vtable[2];
    rect frame = {0, 0, 16, 16};
    CHECK(!GdipRecordMetafileStreamI(stream, dc, 3, &frame, 2, L"snapshot", &source) && source);
    CHECK(freedc(dc));
    CHECK(!GdipGetImageGraphicsContext(source, &context) && context);
    CHECK(!GdipCreateSolidFill(0xffd43011, &brush) && brush);
    UINT limit = 0;
    CHECK(!GdipGetMetafileDownLevelRasterizationLimit(source, &limit) && limit == 96);
    CHECK(GdipSetMetafileDownLevelRasterizationLimit(source, 9) == 2);
    CHECK(!GdipSetMetafileDownLevelRasterizationLimit(source, 144));
    void *empty = NULL, *filled = NULL, *reopened = NULL;
    CHECK(!GdipConvertToEmfPlus(context, source, NULL, 4, NULL, &empty) && empty);
    CHECK(!GdipFillRectangleI(context, brush, 2, 3, 10, 10));
    BOOL success = FALSE;
    CHECK(!GdipConvertToEmfPlus(context, source, &success, 5, L"partial", &filled) && filled &&
          success == TRUE);
    CHECK(!GdipGetMetafileDownLevelRasterizationLimit(source, &limit) && limit == 144);
    ULONGLONG length = (ULONGLONG)-1;
    CHECK(!seek(stream, 0, 2, &length) && length == 0);
    CHECK(!GdipFillRectangleI(context, brush, 0, 0, 16, 16));
    CHECK(!GdipDeleteBrush(brush) && !GdipDeleteGraphics(context));
    CHECK(GdipGetMetafileDownLevelRasterizationLimit(source, &limit) == 8);
    CHECK(!seek(stream, 0, 2, &length) && length > 108);
    CHECK(!GdipCreateMetafileFromStream(stream, &reopened) && reopened && !release(stream));

    void *bitmap = NULL, *graphics = NULL;
    CHECK(!GdipCreateBitmapFromScan0(16, 16, 0, 0x26200a, NULL, &bitmap) && bitmap);
    CHECK(!GdipGetImageGraphicsContext(bitmap, &graphics) && graphics);
    void *images[] = {empty, filled, source, reopened};
    const UINT kinds[] = {4, 5, 3, 3};
    for (unsigned i = 0; i < 4; ++i) {
        DWORD header[35], pixel = 0;
        CHECK(!GdipGetMetafileHeaderFromMetafile(images[i], header) && header[0] == kinds[i]);
        if (i >= 2)
            CHECK(header[1] == length);
        CHECK(!GdipGraphicsClear(graphics, 0xff234567));
        CHECK(!GdipDrawImageRectI(graphics, images[i], 0, 0, 16, 16));
        CHECK(!GdipBitmapGetPixel(bitmap, 8, 8, &pixel) && pixel == (i ? 0xffd43011 : 0xff234567));
        CHECK(!GdipBitmapGetPixel(bitmap, 1, 1, &pixel) && pixel == (i >= 2 ? 0xffd43011 : 0xff234567));
        CHECK(!GdipDisposeImage(images[i]));
    }
    CHECK(!GdipDeleteGraphics(graphics) && !GdipDisposeImage(bitmap));
    stop(token);
    FreeLibrary(ole);
    FreeLibrary(gdi);
    FreeLibrary(gdip);
    puts("PASS gdiplus_metafile_active");
    return 0;
}
