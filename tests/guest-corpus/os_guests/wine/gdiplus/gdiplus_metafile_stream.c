#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    UINT version;
    void *debug;
    BOOL suppress_background, suppress_codecs;
} startup_input;
typedef struct {
    float x, y, width, height;
} rectf;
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

static ULONG release(void *stream) {
    void **vtable = *(void ***)stream;
    ULONG(WINAPI * drop)(void *) = vtable[2];
    return drop(stream);
}

int main(void) {
    HMODULE gdip = LoadLibraryA("gdiplus.dll");
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    CHECK(gdip && shlwapi);
    void *(WINAPI * memory)(const BYTE *, UINT) = (void *)GetProcAddress(shlwapi, "SHCreateMemStream");
    int(WINAPI * start)(ULONG_PTR *, const startup_input *, void *) =
        (void *)GetProcAddress(gdip, "GdiplusStartup");
    void(WINAPI * stop)(ULONG_PTR) = (void *)GetProcAddress(gdip, "GdiplusShutdown");
    startup_input input = {1, NULL, 0, 0};
    ULONG_PTR token = 0;
    CHECK(memory && start && stop && !start(&token, &input, NULL) && token);
    ENTRY(GdipCreateMetafileFromStream, 104, (void *, void **));
    ENTRY(GdipGetMetafileHeaderFromStream, 305, (void *, void *));
    ENTRY(GdipGetMetafileHeaderFromMetafile, 304, (void *, void *));
    ENTRY(GdipGetMetafileDownLevelRasterizationLimit, 301, (void *, UINT *));
    ENTRY(GdipSetMetafileDownLevelRasterizationLimit, 526, (void *, UINT));
    ENTRY(GdipGetImageBounds, 268, (void *, rectf *, UINT *));
    ENTRY(GdipGetImageType, 283, (void *, UINT *));
    ENTRY(GdipGetImageRawFormat, 281, (void *, GUID *));
    ENTRY(GdipCloneImage, 50, (void *, void **));
    ENTRY(GdipDisposeImage, 143, (void *));

    const DWORD emf[] = {1,          108,     0,   0,  95,         239,    -1270,  635, 1270,   5715,
                         0x464d4520, 0x10000, 184, 3,  1,          0,      0,      0,   960,    1200,
                         254,        254,     0,   0,  0,          254000, 254000, 70,  56,     44,
                         0x2b464d45, 0x14001, 28,  16, 0xdbc01002, 1,      72,     144, 0x4002, 12,
                         0,          14,      20,  0,  16,         20};
    _Static_assert(sizeof(emf) == 184, "synthetic EMF length");
    BYTE unaligned[142];
    memset(unaligned, 0xac, sizeof(unaligned));
    void *bad = memory((const BYTE *)emf, sizeof(emf) - 1);
    CHECK(bad && GdipGetMetafileHeaderFromStream(bad, unaligned + 1) == 1);
    CHECK(!release(bad));
    for (unsigned i = 0; i < sizeof(unaligned); ++i)
        CHECK(unaligned[i] == 0xac);
    void *stream = memory((const BYTE *)emf, sizeof(emf));
    CHECK(stream && !GdipGetMetafileHeaderFromStream(stream, unaligned + 1));
    meta_header header;
    memcpy(&header, unaligned + 1, sizeof(header));
    CHECK(unaligned[0] == 0xac && unaligned[141] == 0xac);
    CHECK(header.kind == 5 && header.size == 184 && header.version == 0xdbc01002 && header.flags == 1);
    CHECK(header.dx == 96 && header.dy == 120 && header.x == -48 && header.y == 30);
    CHECK(header.width == 96 && header.height == 240);
    CHECK(!memcmp(header.raw, emf, sizeof(header.raw)));
    CHECK(header.plus_size == 28 && header.logical_x == 72 && header.logical_y == 144);

    void *image = NULL, *clone = NULL;
    CHECK(!GdipCreateMetafileFromStream(stream, &image) && image && !release(stream));
    UINT type = 0, unit = 0, limit = 0xdeadbeef;
    GUID format;
    rectf bounds;
    CHECK(!GdipGetImageType(image, &type) && type == 2);
    CHECK(!GdipGetImageBounds(image, &bounds, &unit) && unit == 2);
    CHECK(bounds.x == -48 && bounds.y == 30 && bounds.width == 96 && bounds.height == 240);
    CHECK(!GdipGetImageRawFormat(image, &format) && format.Data1 == 0xb96b3cac);
    CHECK(GdipGetMetafileDownLevelRasterizationLimit(image, &limit) == 8 && limit == 0xdeadbeef);
    CHECK(GdipSetMetafileDownLevelRasterizationLimit(image, 9) == 2);
    CHECK(GdipSetMetafileDownLevelRasterizationLimit(image, 10) == 8);
    CHECK(!GdipCloneImage(image, &clone) && clone && clone != image);
    CHECK(!GdipDisposeImage(image));
    CHECK(GdipGetMetafileHeaderFromMetafile(image, &header) == 2);
    CHECK(!GdipGetMetafileHeaderFromMetafile(clone, &header));
    CHECK(!memcmp(&header, unaligned + 1, sizeof(header)) && !GdipDisposeImage(clone));
    stop(token);
    FreeLibrary(shlwapi);
    FreeLibrary(gdip);
    puts("PASS gdiplus_metafile_stream");
    return 0;
}
