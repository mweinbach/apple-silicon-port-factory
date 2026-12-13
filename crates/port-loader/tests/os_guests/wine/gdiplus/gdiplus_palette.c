// GDI+ palette and GDI ownership checks through the actual Win64 loader.
#undef _WIN32_WINNT
#include "check.h"

#define API(ord, name, ...)                                               \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))

int main(void) {
    HMODULE lib = LoadLibraryW(L"gdiplus.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(lib && gdi);
    API(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    API(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    API(38, GdipBitmapGetPixel, void *, int, int, UINT *);
    API(143, GdipDisposeImage, void *);
    API(278, GdipGetImagePalette, void *, void *, int);
    API(279, GdipGetImagePaletteSize, void *, int *);
    API(514, GdipSetImagePalette, void *, const void *);
    API(618, GdipInitializePalette, void *, int, int, BOOL, void *);
    HPALETTE(WINAPI * halftone)(void) = (void *)GetProcAddress(lib, "GdipCreateHalftonePalette");
    CHECK(halftone && (void *)halftone == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(89)));
    UINT(WINAPI * entries)(HPALETTE, UINT, UINT, PALETTEENTRY *) =
        (void *)GetProcAddress(gdi, "GetPaletteEntries");
    BOOL(WINAPI * delete_object)(HGDIOBJ) = (void *)GetProcAddress(gdi, "DeleteObject");
    CHECK(entries && delete_object && shutdown_gp);

    ULONG_PTR token = 0;
    uint64_t input[3] = {2, 0, 0};
    CHECK(!GdiplusStartup(&token, input, NULL));

    BYTE raw[4] = {0x01, 0x20, 0, 0};
    void *image = NULL;
    CHECK(!GdipCreateBitmapFromScan0(3, 1, 4, 0x30402, raw, &image));
    int size = -1;
    CHECK(!GdipGetImagePaletteSize(image, &size) && size == 72);
    UINT custom[5] = {1, 3, 0xff000000, 0x80102030, 0xffffffff};
    BYTE storage[22];
    memset(storage, 0xc3, sizeof(storage));
    memcpy(storage + 1, custom, sizeof(custom));
    CHECK(!GdipSetImagePalette(image, storage + 1));
    memset(storage + 1, 0, sizeof(custom));
    CHECK(!GdipGetImagePaletteSize(image, &size) && size == 20);
    CHECK(GdipGetImagePalette(image, storage + 1, 19) == 5 && !storage[1]);
    CHECK(!GdipGetImagePalette(image, storage + 1, 20));
    CHECK(storage[0] == 0xc3 && storage[21] == 0xc3 && !memcmp(storage + 1, custom, 20));
    UINT pixel = 0;
    CHECK(!GdipBitmapGetPixel(image, 1, 0, &pixel) && pixel == 0x80102030);
    CHECK(!GdipBitmapGetPixel(image, 2, 0, &pixel) && pixel == 0xffffffff);
    UINT table[258] = {0, 256};
    CHECK(!GdipInitializePalette(table, 5, 1, TRUE, NULL));
    CHECK(table[0] == 0x500 && table[1] == 73 && table[10] == 0xff00aa00 && table[74] == 0);
    table[1] = 2;
    CHECK(GdipInitializePalette(table, 1, 3, FALSE, image) == 1);
    CHECK(!GdipInitializePalette(table, 1, 2, TRUE, image));
    CHECK(table[0] == 0 && table[1] == 2 && table[3] == 0);
    CHECK(!GdipDisposeImage(image));

    HPALETTE pal = halftone();
    CHECK(pal);
    shutdown_gp(token);
    CHECK(entries(pal, 0, 0, NULL) == 256);
    PALETTEENTRY last;
    CHECK(entries(pal, 255, 1, &last) == 1 && last.peRed == 255 && last.peGreen == 255 && last.peBlue == 255);
    CHECK(delete_object(pal));
    CHECK(FreeLibrary(lib) && FreeLibrary(gdi));
    puts("gdiplus_palette: OK");
    puts("PASS gdiplus_palette");
    return 0;
}
