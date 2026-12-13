#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    UINT version;
    void *debug;
    BOOL suppress_background, suppress_codecs;
} startup_input;
#define ENTRY(name, ordinal, args)                                 \
    int(WINAPI * name) args = (void *)GetProcAddress(gdip, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(gdip, MAKEINTRESOURCEA(ordinal)))

static ULONG release(void *stream) {
    void **vtable = *(void ***)stream;
    ULONG(WINAPI * drop)(void *) = vtable[2];
    return drop(stream);
}

int main(void) {
    HMODULE gdip = LoadLibraryA("gdiplus.dll");
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(gdip && shlwapi && ole);
    void *(WINAPI * memory)(const BYTE *, UINT) = (void *)GetProcAddress(shlwapi, "SHCreateMemStream");
    HRESULT(WINAPI * make)(HGLOBAL, BOOL, void **) = (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    int(WINAPI * start)(ULONG_PTR *, const startup_input *, void *) =
        (void *)GetProcAddress(gdip, "GdiplusStartup");
    void(WINAPI * stop)(ULONG_PTR) = (void *)GetProcAddress(gdip, "GdiplusShutdown");
    startup_input input = {1, NULL, 0, 0};
    ULONG_PTR token = 0;
    CHECK(memory && make && start && stop && !start(&token, &input, NULL) && token);
    ENTRY(GdipCreateMetafileFromStream, 104, (void *, void **));
    ENTRY(GdipGetMetafileHeaderFromStream, 305, (void *, void *));
    ENTRY(GdipGetMetafileHeaderFromMetafile, 304, (void *, void *));
    ENTRY(GdipConvertToEmfPlus, 627, (void *, void *, BOOL *, UINT, LPCWSTR, void **));
    ENTRY(GdipConvertToEmfPlusToStream, 629, (void *, void *, BOOL *, void *, UINT, LPCWSTR, void **));
    ENTRY(GdipCreateBitmapFromScan0, 73, (int, int, int, UINT, BYTE *, void **));
    ENTRY(GdipGetImageGraphicsContext, 275, (void *, void **));
    ENTRY(GdipSetInterpolationMode, 516, (void *, int));
    ENTRY(GdipGraphicsClear, 390, (void *, DWORD));
    ENTRY(GdipDrawImageRectI, 174, (void *, void *, int, int, int, int));
    ENTRY(GdipBitmapGetPixel, 38, (void *, int, int, DWORD *));
    ENTRY(GdipDisposeImage, 143, (void *));
    ENTRY(GdipDeleteGraphics, 135, (void *));

    const DWORD emf[] = {
        1,  108,        2,  3,  11,   12,         0,          0,   254, 254, 0x464d4520, 0x10000, 224,    8,
        2,  0,          0,  0,  1600, 1600,       254,        254, 0,   0,   0,          254000,  254000, 37,
        12, 0x80000008, 39, 24, 1,    0,          0x001130d4, 0,   37,  12,  1,          43,      24,     2,
        3,  11,         12, 37, 12,   0x80000000, 40,         12,  1,   14,  20,         0,       16,     20};
    _Static_assert(sizeof(emf) == 224, "synthetic EMF length");
    void *stream = memory((const BYTE *)emf, sizeof(emf));
    void *src = NULL, *bitmap = NULL, *graphics = NULL, *single = NULL, *dual = NULL;
    CHECK(stream && !GdipCreateMetafileFromStream(stream, &src) && src && !release(stream));
    CHECK(!GdipCreateBitmapFromScan0(16, 16, 0, 0x26200a, NULL, &bitmap) && bitmap);
    CHECK(!GdipGetImageGraphicsContext(bitmap, &graphics) && graphics);
    CHECK(!GdipSetInterpolationMode(graphics, 5));
    BOOL complete = FALSE;
    CHECK(GdipConvertToEmfPlus(graphics, src, &complete, 0, NULL, &single) == 2);
    CHECK(!GdipConvertToEmfPlus(graphics, src, &complete, 4, L"single", &single));
    CHECK(complete == TRUE && single && single != src);
    CHECK(GdipConvertToEmfPlus(graphics, single, &complete, 4, NULL, &dual) == 2);
    CHECK(!dual);
    stream = NULL;
    CHECK(!make(NULL, TRUE, &stream) && stream);
    complete = FALSE;
    CHECK(!GdipConvertToEmfPlusToStream(graphics, src, &complete, stream, 5, L"dual", &dual));
    CHECK(complete == TRUE && dual && dual != src);
    DWORD header[35], from_stream[35];
    CHECK(!GdipGetMetafileHeaderFromStream(stream, from_stream) && !release(stream));
    CHECK(!GdipGetMetafileHeaderFromMetafile(dual, header));
    CHECK(!memcmp(header, from_stream, sizeof(header)));
    CHECK(header[0] == 5 && header[8] == 16 && header[9] == 16 && header[32] == 28);
    CHECK(!GdipGetMetafileHeaderFromMetafile(single, header) && header[0] == 4);
    CHECK(!GdipGetMetafileHeaderFromMetafile(src, header) && header[0] == 3);

    void *images[] = {src, single, dual};
    for (unsigned i = 0; i < 3; ++i) {
        DWORD pixel = 0;
        CHECK(!GdipGraphicsClear(graphics, 0xff234567));
        CHECK(!GdipDrawImageRectI(graphics, images[i], 0, 0, 16, 16));
        CHECK(!GdipBitmapGetPixel(bitmap, 8, 8, &pixel) && pixel == 0xffd43011);
        CHECK(!GdipBitmapGetPixel(bitmap, 0, 0, &pixel) && pixel == 0xff234567);
        CHECK(!GdipDisposeImage(images[i]));
    }
    CHECK(!GdipDeleteGraphics(graphics) && !GdipDisposeImage(bitmap));
    stop(token);
    FreeLibrary(ole);
    FreeLibrary(shlwapi);
    FreeLibrary(gdip);
    puts("PASS gdiplus_metafile_conversion");
    return 0;
}
