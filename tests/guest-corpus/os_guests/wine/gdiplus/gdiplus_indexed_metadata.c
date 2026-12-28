// Win64 GDI+ indexed GIF, TIFF and PNG metadata and palette aliases over IStream.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define API(ord, name, ...)                                               \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))

typedef struct {
    UINT id, length;
    WORD type;
    void *value;
} Item;
_Static_assert(sizeof(Item) == 24 && offsetof(Item, value) == 16, "Win64 PropertyItem");

static ULONG release_stream(void *s) {
    ULONG(WINAPI * release)(void *) = (*(void ***)s)[2];
    return release(s);
}

int main(void) {
    HMODULE lib = LoadLibraryW(L"gdiplus.dll");
    HMODULE sh = LoadLibraryW(L"shlwapi.dll");
    CHECK(lib && sh);
    void *(WINAPI * stream)(const BYTE *, UINT) = (void *)GetProcAddress(sh, "SHCreateMemStream");
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(stream && shutdown_gp);
    API(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    API(38, GdipBitmapGetPixel, void *, int, int, UINT *);
    API(41, GdipBitmapSetResolution, void *, float, float);
    API(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    API(143, GdipDisposeImage, void *);
    API(277, GdipGetImageHorizontalResolution, void *, float *);
    API(278, GdipGetImagePalette, void *, void *, int);
    API(279, GdipGetImagePaletteSize, void *, int *);
    API(280, GdipGetImagePixelFormat, void *, int *);
    API(284, GdipGetImageVerticalResolution, void *, float *);
    API(359, GdipGetPropertyItem, void *, UINT, UINT, void *);
    API(421, GdipLoadImageFromStream, void *, void **);
    API(456, GdipRemovePropertyItem, void *, UINT);
    API(478, GdipSaveImageToStream, void *, void *, const GUID *, const void *);
    API(514, GdipSetImagePalette, void *, const void *);
    API(563, GdipSetPropertyItem, void *, const void *);

    ULONG_PTR token = 0;
    uint64_t input[3] = {1, 0, 0};
    CHECK(!GdiplusStartup(&token, input, NULL));
    const GUID codecs[] = {
        {0x557cf405, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}}, // TIFF
        {0x557cf406, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}}, // PNG
        {0x557cf402, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}}  // GIF
    };
    BYTE scan[4] = {0x10, 0x10, 0xad, 0xad};
    UINT colors[4] = {0, 2, 0xff123456, 0xff123456};
    const UINT changed[4] = {0, 2, 0xff123456, 0xffabcdef};
    void *image = NULL;
    CHECK(!GdipCreateBitmapFromScan0(3, 1, 4, 0x30402, scan, &image));
    CHECK(!GdipSetImagePalette(image, colors));
    CHECK(!GdipBitmapSetResolution(image, 150.5f, 125.25f));

    char text[] = "source";
    WORD freq[2] = {100, 200};
    UINT delay = 19;
    Item properties[] = {{0x010e, sizeof(text), 2, text}, {0x5113, 4, 3, freq}, {0x5100, 4, 4, &delay}};
    for (int i = 0; i < 3; i++) {
        void *s = stream(NULL, 0), *decoded = NULL;
        CHECK(s);
        Item p = properties[i];
        if (i == 1) {
            freq[1] = 0; // Invalid hIST, index one is in use.
            CHECK(!GdipSetPropertyItem(image, &p));
            CHECK(GdipSaveImageToStream(image, s, &codecs[i], NULL) == 2);
            freq[1] = 200;
        } else if (i == 2) {
            colors[0] = 1;
            colors[3] = 0x00123456;
            CHECK(!GdipSetImagePalette(image, colors));
        }
        CHECK(!GdipSetPropertyItem(image, &p));
        CHECK(!GdipSaveImageToStream(image, s, &codecs[i], NULL));
        CHECK(!GdipRemovePropertyItem(image, p.id));
        CHECK(!GdipLoadImageFromStream(s, &decoded));
        CHECK(release_stream(s) == 0);
        int size = 0, fmt = 0;
        UINT table[18] = {0};
        CHECK(!GdipGetImagePixelFormat(decoded, &fmt) && fmt == (i == 2 ? 0x30803 : 0x30402));
        CHECK(!GdipGetImagePaletteSize(decoded, &size) && size == (i == 0 ? 72 : 16));
        CHECK(!GdipGetImagePalette(decoded, table, size));
        CHECK(table[0] == colors[0] && table[1] == (i == 0 ? 16u : 2u));
        CHECK(table[2] == colors[2] && table[3] == colors[3]);
        BYTE bytes[40];
        memset(bytes, 0xce, sizeof(bytes));
        CHECK(!GdipGetPropertyItem(decoded, p.id, 24 + p.length, bytes + 1));
        Item readback;
        memcpy(&readback, bytes + 1, sizeof(readback));
        CHECK(readback.id == p.id && readback.type == p.type && readback.length == p.length);
        CHECK(readback.value == bytes + 25 && !memcmp(bytes + 25, p.value, p.length));
        CHECK(bytes[0] == 0xce && bytes[25 + p.length] == 0xce);
        if (i == 0) {
            float x = 0, y = 0;
            CHECK(!GdipGetImageHorizontalResolution(decoded, &x) && x == 150.5f);
            CHECK(!GdipGetImageVerticalResolution(decoded, &y) && y == 125.25f);
        }
        if (i == 2) {
            CHECK(!GdipGetPropertyItem(decoded, 0x5104, 25, bytes + 1) && bytes[25] == 1);
        }
        CHECK(!GdipSetImagePalette(decoded, changed));
        for (int x = 0; x < 3; x++) {
            UINT pixel = 0;
            CHECK(!GdipBitmapGetPixel(decoded, x, 0, &pixel));
            CHECK(pixel == changed[3 - (x & 1)]);
        }
        CHECK(!GdipDisposeImage(decoded));
    }
    CHECK(!GdipDisposeImage(image));
    shutdown_gp(token);
    CHECK(FreeLibrary(sh) && FreeLibrary(lib));
    puts("gdiplus_indexed_metadata: OK");
    puts("PASS gdiplus_indexed_metadata");
    return 0;
}
