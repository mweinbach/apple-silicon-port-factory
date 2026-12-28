#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    UINT version;
    void *debug;
    BOOL background, codecs;
} startup_input;

#define ENTRY(name, ordinal, args)                                 \
    int(WINAPI * name) args = (void *)GetProcAddress(gdip, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(gdip, MAKEINTRESOURCEA(ordinal)))

int main(void) {
    HMODULE gdip = LoadLibraryA("gdiplus.dll"), gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdip && gdi);
    HMETAFILE(WINAPI * make)(UINT, const BYTE *) = (void *)GetProcAddress(gdi, "SetMetaFileBitsEx");
    UINT(WINAPI * bits)(HMETAFILE, UINT, void *) = (void *)GetProcAddress(gdi, "GetMetaFileBitsEx");
    int(WINAPI * start)(ULONG_PTR *, const startup_input *, void *) =
        (void *)GetProcAddress(gdip, "GdiplusStartup");
    void(WINAPI * stop)(ULONG_PTR) = (void *)GetProcAddress(gdip, "GdiplusShutdown");
    startup_input input = {1, NULL, 0, 0};
    ULONG_PTR token = 0;
    CHECK(make && bits && start && stop && !start(&token, &input, NULL) && token);
    ENTRY(GdipCreateMetafileFromWmf, 105, (HMETAFILE, BOOL, const void *, void **));
    ENTRY(GdipGetMetafileHeaderFromWmf, 306, (HMETAFILE, const void *, void *));
    ENTRY(GdipGetMetafileHeaderFromMetafile, 304, (void *, void *));
    ENTRY(GdipConvertToEmfPlus, 627, (void *, void *, BOOL *, UINT, LPCWSTR, void **));
    ENTRY(GdipCloneImage, 50, (void *, void **));
    ENTRY(GdipCreateBitmapFromScan0, 73, (int, int, int, UINT, BYTE *, void **));
    ENTRY(GdipGetImageGraphicsContext, 275, (void *, void **));
    ENTRY(GdipGraphicsClear, 390, (void *, DWORD));
    ENTRY(GdipDrawImageRectI, 174, (void *, void *, int, int, int, int));
    ENTRY(GdipBitmapGetPixel, 38, (void *, int, int, DWORD *));
    ENTRY(GdipDisposeImage, 143, (void *));
    ENTRY(GdipDeleteGraphics, 135, (void *));

    // A checksummed WMFC rendition and an ordinary fallback use different
    // colors for the same rectangle. Corrupting the checksum changes which
    // rendition plays. The original 18-byte WMF header must remain intact.
    const DWORD emf[] = {
        1,  108,        2,  3,  11,   12,         0,          0,   254, 254, 0x464d4520, 0x10000, 224,    8,
        2,  0,          0,  0,  1600, 1600,       254,        254, 0,   0,   0,          254000,  254000, 37,
        12, 0x80000008, 39, 24, 1,    0,          0x001130d4, 0,   37,  12,  1,          43,      24,     2,
        3,  11,         12, 37, 12,   0x80000000, 40,         12,  1,   14,  20,         0,       16,     20};
    const WORD outer[] = {1, 9, 0x300, 0, 0, 2, 134, 0, 0, 134, 0, 0x0626, 15, 258, 0x4d57, 0x4346,
                          1, 0, 0,     1, 0, 0, 0,   1, 0, 224, 0, 0,      0,  224, 0};
    const WORD fallback[] = {8, 0, 0x02fa, 5,      0,  0,      0,      0, 4, 0, 0x012d,
                             0, 7, 0,      0x02fc, 0,  0x3307, 0x00ee, 0, 4, 0, 0x012d,
                             1, 7, 0,      0x041b, 13, 12,     3,      2, 3, 0, 0};
    _Static_assert(sizeof(emf) == 224 && sizeof(outer) == 62, "WMFC chunk layout");
    WORD file[(sizeof(outer) + sizeof(emf) + sizeof(fallback)) / 2];
    memcpy(file, outer, sizeof(outer));
    memcpy((BYTE *)file + sizeof(outer), emf, sizeof(emf));
    memcpy((BYTE *)file + sizeof(outer) + sizeof(emf), fallback, sizeof(fallback));
    file[3] = (WORD)(sizeof(file) / 2);
    WORD checksum = 0;
    for (unsigned i = 0; i < sizeof(file) / 2; ++i)
        checksum -= file[i];
    WORD placeable[11] = {0xcdd7, 0x9ac6, 0, 0, 0, 16, 16, 1440, 0, 0, 0};
    for (int i = 0; i < 10; ++i)
        placeable[10] ^= placeable[i];

    void *bitmap = NULL, *graphics = NULL;
    CHECK(!GdipCreateBitmapFromScan0(16, 16, 0, 0x26200a, NULL, &bitmap) && bitmap);
    CHECK(!GdipGetImageGraphicsContext(bitmap, &graphics) && graphics);
    for (int corrupt = 0; corrupt < 2; ++corrupt) {
        file[20] = checksum ^ corrupt;
        HMETAFILE h = make(sizeof(file), (const BYTE *)file);
        CHECK(h && bits(h, 0, NULL) == sizeof(file));
        DWORD header[35];
        CHECK(!GdipGetMetafileHeaderFromWmf(h, NULL, header));
        CHECK(header[0] == 1 && header[1] == sizeof(file) && header[2] == 0x300);
        CHECK(!memcmp(&header[10], file, 18));
        if (!corrupt)
            CHECK(header[6] == 0 && header[7] == 0 && header[8] == 16 && header[9] == 16);
        void *source = NULL, *clone = NULL, *converted = NULL;
        CHECK(!GdipCreateMetafileFromWmf(h, TRUE, placeable, &source) && source);
        CHECK(!GdipCloneImage(source, &clone) && clone && clone != source);
        CHECK(!GdipDisposeImage(source) && !bits(h, 0, NULL));
        CHECK(!GdipGetMetafileHeaderFromMetafile(clone, header));
        CHECK(header[0] == 2 && header[8] == 16 && header[9] == 16 && !memcmp(&header[10], file, 18));
        BOOL success = FALSE;
        if (!corrupt)
            CHECK(!GdipConvertToEmfPlus(graphics, clone, &success, 5, NULL, &converted) && success &&
                  converted);
        void *images[] = {clone, converted};
        for (int i = 0; i < 2 - corrupt; ++i) {
            DWORD pixel = 0;
            CHECK(!GdipGraphicsClear(graphics, 0xff234567));
            CHECK(!GdipDrawImageRectI(graphics, images[i], 0, 0, 16, 16));
            CHECK(!GdipBitmapGetPixel(bitmap, 8, 8, &pixel) && pixel == (corrupt ? 0xff0733ee : 0xffd43011));
            CHECK(!GdipBitmapGetPixel(bitmap, 0, 0, &pixel) && pixel == 0xff234567);
            CHECK(!GdipDisposeImage(images[i]));
        }
    }
    CHECK(!GdipDeleteGraphics(graphics) && !GdipDisposeImage(bitmap));
    stop(token);
    FreeLibrary(gdi);
    FreeLibrary(gdip);
    puts("PASS gdiplus_metafile_wmfc");
    return 0;
}
