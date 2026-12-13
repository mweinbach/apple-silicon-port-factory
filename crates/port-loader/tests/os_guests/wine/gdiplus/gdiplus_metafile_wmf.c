#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    UINT version;
    void *debug;
    BOOL suppress_background, suppress_codecs;
} startup_input;
typedef struct {
    UINT kind, size, version, flags;
    float dx, dy;
    int x, y, width, height;
    BYTE raw[88];
    int plus_size, logical_x, logical_y;
} meta_header;
_Static_assert(sizeof(meta_header) == 140, "GDI+ metafile header ABI");

#define ENTRY(name, ordinal, args)                                 \
    int(WINAPI * name) args = (void *)GetProcAddress(gdip, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(gdip, MAKEINTRESOURCEA(ordinal)))

int main(void) {
    HMODULE gdip = LoadLibraryA("gdiplus.dll"), gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdip && gdi);
    HMETAFILE(WINAPI * make)(UINT, const BYTE *) = (void *)GetProcAddress(gdi, "SetMetaFileBitsEx");
    UINT(WINAPI * bits)(HMETAFILE, UINT, void *) = (void *)GetProcAddress(gdi, "GetMetaFileBitsEx");
    BOOL(WINAPI * drop)(HMETAFILE) = (void *)GetProcAddress(gdi, "DeleteMetaFile");
    int(WINAPI * start)(ULONG_PTR *, const startup_input *, void *) =
        (void *)GetProcAddress(gdip, "GdiplusStartup");
    void(WINAPI * stop)(ULONG_PTR) = (void *)GetProcAddress(gdip, "GdiplusShutdown");
    startup_input input = {1, NULL, 0, 0};
    ULONG_PTR token = 0;
    CHECK(make && bits && drop && start && stop && !start(&token, &input, NULL) && token);
    ENTRY(GdipCreateMetafileFromWmf, 105, (HMETAFILE, BOOL, const void *, void **));
    ENTRY(GdipGetMetafileHeaderFromWmf, 306, (HMETAFILE, const void *, void *));
    ENTRY(GdipGetMetafileHeaderFromMetafile, 304, (void *, void *));
    ENTRY(GdipCloneImage, 50, (void *, void **));
    ENTRY(GdipCreateBitmapFromScan0, 73, (int, int, int, UINT, BYTE *, void **));
    ENTRY(GdipGetImageGraphicsContext, 275, (void *, void **));
    ENTRY(GdipGraphicsClear, 390, (void *, DWORD));
    ENTRY(GdipDrawImageRectI, 174, (void *, void *, int, int, int, int));
    ENTRY(GdipBitmapGetPixel, 38, (void *, int, int, DWORD *));
    ENTRY(GdipDisposeImage, 143, (void *));
    ENTRY(GdipDeleteGraphics, 135, (void *));

    WORD placeable[11] = {0xcdd7, 0x9ac6, 0, 0, 0, 16, 16, 1440, 0, 0, 0};
    for (int i = 0; i < 10; ++i)
        placeable[10] ^= placeable[i];
    BYTE packed[23];
    memcpy(packed + 1, placeable, sizeof(placeable));
    WORD file[] = {1, 9, 0x300,  0, 0, 2,      8,      0,  0,  8,      0, 0x02fa, 5,    0,
                   0, 0, 0,      4, 0, 0x012d, 0,      7,  0,  0x02fc, 0, 0x30d4, 0x11, 0,
                   4, 0, 0x012d, 1, 7, 0,      0x041b, 13, 12, 3,      2, 3,      0,    0};
    file[3] = (WORD)(sizeof(file) / sizeof(WORD));
    CHECK(!make(sizeof(file) - 2, (const BYTE *)file));
    BYTE out[142];
    memset(out, 0xac, sizeof(out));
    CHECK(GdipGetMetafileHeaderFromWmf(NULL, packed + 1, out + 1) == 2);
    for (unsigned i = 0; i < sizeof(out); ++i)
        CHECK(out[i] == 0xac);
    void *bitmap = NULL, *graphics = NULL;
    CHECK(!GdipCreateBitmapFromScan0(16, 16, 0, 0x26200a, NULL, &bitmap) && bitmap);
    CHECK(!GdipGetImageGraphicsContext(bitmap, &graphics) && graphics);
    for (int owned = 0; owned < 2; ++owned) {
        HMETAFILE h = make(sizeof(file), (const BYTE *)file);
        CHECK(h && bits(h, 0, NULL) == sizeof(file));
        meta_header header;
        CHECK(!GdipGetMetafileHeaderFromWmf(h, NULL, &header));
        CHECK(header.kind == 1 && header.size == sizeof(file) && header.version == 0x300);
        CHECK(!GdipGetMetafileHeaderFromWmf(h, packed + 1, out + 1));
        CHECK(out[0] == 0xac && out[141] == 0xac);
        memcpy(&header, out + 1, sizeof(header));
        CHECK(header.kind == 2 && header.dx == 1440 && header.dy == 1440);
        CHECK(header.width == 16 && header.height == 16 && !memcmp(header.raw, file, 18));
        void *image = NULL, *clone = NULL;
        CHECK(!GdipCreateMetafileFromWmf(h, owned, packed + 1, &image) && image);
        CHECK(!GdipCloneImage(image, &clone) && clone && clone != image);
        CHECK(!GdipDisposeImage(image));
        if (!owned)
            CHECK(bits(h, 0, NULL) == sizeof(file) && drop(h));
        CHECK(!bits(h, 0, NULL));
        CHECK(!GdipGetMetafileHeaderFromMetafile(clone, &header));
        CHECK(!memcmp(&header, out + 1, sizeof(header)));
        CHECK(!GdipGraphicsClear(graphics, 0xff234567));
        CHECK(!GdipDrawImageRectI(graphics, clone, 0, 0, 16, 16));
        DWORD pixel = 0;
        CHECK(!GdipBitmapGetPixel(bitmap, 8, 8, &pixel) && pixel == 0xffd43011);
        CHECK(!GdipBitmapGetPixel(bitmap, 0, 0, &pixel) && pixel == 0xff234567);
        CHECK(!GdipDisposeImage(clone));
    }
    HMETAFILE h = make(sizeof(file), (const BYTE *)file);
    packed[15] = packed[16] = 0;
    void *image = (void *)(ULONG_PTR)1;
    CHECK(h && GdipCreateMetafileFromWmf(h, TRUE, packed + 1, &image) == 1);
    CHECK(!image && drop(h));
    CHECK(!GdipDeleteGraphics(graphics) && !GdipDisposeImage(bitmap));
    stop(token);
    FreeLibrary(gdi);
    FreeLibrary(gdip);
    puts("PASS gdiplus_metafile_wmf");
    return 0;
}
