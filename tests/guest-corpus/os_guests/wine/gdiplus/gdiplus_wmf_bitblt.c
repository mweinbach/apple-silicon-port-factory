// A WMF source copy must retain opacity when drawn onto a blank bitmap or
// converted through a GDI+ recording. Test both historical META_BITBLT forms.
#undef _WIN32_WINNT
#include "check.h"

#define GP(ord, name, ...)                                                \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))

static UINT make_wmf(WORD *out, BOOL legacy) {
    static const WORD header[] = {1, 9, 0x300, 0, 0, 0, 0, 0, 0, 0, 0, 0x0922};
    static const WORD old[] = {0xcc, 0, 0, 16, 16, 0, 0, 16, 16, 48, 1, 24};
    static const WORD full[] = {0x20, 0xcc, 0, 0, 16, 16, 0, 0, 0, 16, 16, 48, 0x1801};
    static const WORD colors[2][3] = {{0x3011, 0x11d4, 0xd430}, {0x1ef1, 0xf113, 0x131e}};
    size_t n = legacy ? sizeof(old) : sizeof(full);
    memcpy(out, header, sizeof(header));
    memcpy(out + 12, legacy ? old : full, n);
    UINT pos = 12 + (UINT)n / 2;
    for (int y = 0; y < 16; ++y) {
        for (int pair = 0; pair < 8; ++pair) {
            memcpy(out + pos, colors[y >= 8], 6);
            pos += 3;
        }
    }
    out[6] = out[9] = (WORD)(pos - 9);
    out[pos++] = 3;
    out[pos++] = 0;
    out[pos++] = 0;
    out[3] = (WORD)pos;
    return pos * 2;
}

int main(void) {
    HMODULE lib = LoadLibraryA("gdiplus.dll"), gdi = LoadLibraryA("gdi32.dll");
    CHECK(lib && gdi);
    HMETAFILE(WINAPI * make)(UINT, const BYTE *) = (void *)GetProcAddress(gdi, "SetMetaFileBitsEx");
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(make && shutdown_gp);
    GP(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    GP(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    GP(105, GdipCreateMetafileFromWmf, HMETAFILE, BOOL, const void *, void **);
    GP(135, GdipDeleteGraphics, void *);
    GP(143, GdipDisposeImage, void *);
    GP(174, GdipDrawImageRectI, void *, void *, int, int, int, int);
    GP(275, GdipGetImageGraphicsContext, void *, void **);
    GP(390, GdipGraphicsClear, void *, DWORD);
    GP(516, GdipSetInterpolationMode, void *, int);
    GP(627, GdipConvertToEmfPlus, void *, void *, BOOL *, int, const WCHAR *, void **);
    GP(38, GdipBitmapGetPixel, void *, int, int, DWORD *);
    UINT64 startup[3] = {2, 0, 0};
    ULONG_PTR token = 0;
    CHECK(!GdiplusStartup(&token, startup, NULL) && token);
    void *bitmap = NULL, *graphics = NULL;
    CHECK(!GdipCreateBitmapFromScan0(16, 16, 0, 0x26200a, NULL, &bitmap));
    CHECK(!GdipGetImageGraphicsContext(bitmap, &graphics));
    CHECK(!GdipSetInterpolationMode(graphics, 5));
    WORD wmf[412];
    for (int legacy = 0; legacy <= 1; ++legacy) {
        UINT count = make_wmf(wmf, legacy);
        CHECK(count == (legacy ? 822u : 824u));
        HMETAFILE handle = make(count, (BYTE *)wmf);
        void *image[2] = {NULL, NULL};
        CHECK(handle && !GdipCreateMetafileFromWmf(handle, TRUE, NULL, &image[0]));
        BOOL success = FALSE;
        CHECK(!GdipConvertToEmfPlus(graphics, image[0], &success, 4, NULL, &image[1]) && success);
        for (int i = 0; i < 2; ++i) {
            for (int opaque = 0; opaque < 2; ++opaque) {
                CHECK(!GdipGraphicsClear(graphics, opaque ? 0xff234567 : 0));
                CHECK(!GdipDrawImageRectI(graphics, image[i], 0, 0, 16, 16));
                DWORD top = 0, bottom = 0;
                CHECK(!GdipBitmapGetPixel(bitmap, 8, 3, &top));
                CHECK(!GdipBitmapGetPixel(bitmap, 8, 12, &bottom));
                CHECK(top == 0xffd43011 && bottom == 0xff131ef1);
            }
            CHECK(!GdipDisposeImage(image[i]));
        }
    }
    CHECK(!GdipDeleteGraphics(graphics));
    CHECK(!GdipDisposeImage(bitmap));
    shutdown_gp(token);
    puts("verified source opacity in WORD and DWORD WMF BitBlt and EMF+ conversions");
    puts("PASS gdiplus_wmf_bitblt");
    return 0;
}
