// Open/closed EMR path snapshots, transformed text outlines and bounds.
// Draw from private memory streams without a display or font-file dependency.
#undef _WIN32_WINNT
#include "check.h"

#define SLOT(ret, name, slot, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(gdip, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(gdip, MAKEINTRESOURCEA(slot)))

#define RED 0xffff0000u
#define BLUE 0xff0000ffu
#define GREEN 0xff00ff00u
#define WHITE 0xffffffffu
#define EMF_HEADER(count) \
    1, 88, 0, 0, 95, 95, 0, 0, 2540, 2540, 0x464d4520, 0x10000, 0, (count), 8, 0, 0, 0, 960, 960, 254, 254
#define EMF_EOF 14, 20, 0, 16, 20

#define XY1 0x3f800000

#define ARIAL(width)                                                                                         \
    82, 104, 3, ~13u, (width), 0, 900, 400, 0x01000000, 0, 0x00720041, 0x00610069, 0x006c, 0, 0, 0, 0, 0, 0, \
        0, 0, 0, 0, 0, 0, 0

static UINT draw[] = {EMF_HEADER(39), 39, 24, 1, 0, 0xff, 0, 39, 24, 2, 0, 0xff00, 0, 37, 12, 1, 59, 8, 27,
                      16, 2, 3, 33, 8, 12, 16, 6, 0, 54, 16, 5, 3, 54, 16, 5, 7, 54, 16, ~3u, 7, 61, 8, 60, 8,
                      33, 8, 68, 8, 34, 12, ~0u, 12, 16, 0, 0, 62, 24, 0, 0, 23, 23, 34, 12, ~0u, 54, 16, 5,
                      3, 54, 16, 5, 7, 54, 16, 2, 7, 60, 8, 37, 12, 2, 62, 24, 0, 0, 23, 23, ARIAL(~5u), 37,
                      12, 3, 22, 12, 24, // TA_BASELINE
                      24, 12, 0xff, 25, 12, 0xff0000, 59, 8,
                      // GM_ADVANCED with a vertical glyph and horizontal baseline.
                      // ETO_CLIPPED | ETO_OPAQUE cannot paint the box in an open path.
                      108, 56, 20, 20, 1, 6, 2, XY1, XY1, 0, 0, 1, 1, 72, 60, 8, 12, 16, 12, 0, 62, 24, 0, 0,
                      23, 23, 40, 12, 3, 40, 12, 2, 40, 12, 1, EMF_EOF};

static UINT invalid[] = {EMF_HEADER(4), ARIAL(0x80000000), 15, 20, 1, 22, 0xff, EMF_EOF};

static UINT singular[] = {EMF_HEADER(6), 59,     8, 27, 16, 2, 2, 35, 32, 0, 0, 0, 0, 0, 0, 15, 20, 1, 22,
                          0xff,          EMF_EOF};

int main(void) {
    HMODULE gdip = LoadLibraryW(L"gdiplus.dll"), sh = LoadLibraryW(L"shcore.dll");
    CHECK(gdip && sh);
    void *(WINAPI * stream)(const BYTE *, UINT) = (void *)GetProcAddress(sh, "SHCreateMemStream");
    void(WINAPI * release)(void **) = (void *)GetProcAddress(sh, "IUnknown_AtomicRelease");
    CHECK(stream && release);
    SLOT(int, GdiplusStartup, 609, ULONG_PTR *, const void *, void *);
    SLOT(void, GdiplusShutdown, 608, ULONG_PTR);
    SLOT(int, GdipCreateBitmapFromScan0, 73, int, int, int, int, BYTE *, void **);
    SLOT(int, GdipCreateMetafileFromStream, 104, void *, void **);
    SLOT(int, GdipGetImageGraphicsContext, 275, void *, void **);
    SLOT(int, GdipDrawImageRectRectI, 176, void *, void *, int, int, int, int, int, int, int, int, UINT,
         const void *, const void *, void *);
    SLOT(int, GdipBitmapGetPixel, 38, void *, int, int, UINT *);
    SLOT(int, GdipGetInterpolationMode, 286, void *, int *);
    SLOT(int, GdipDeleteGraphics, 135, void *);
    SLOT(int, GdipDisposeImage, 143, void *);
    ULONG_PTR token = 0;
    UINT64 startup[] = {1, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL) && token);
    void *image = NULL, *g = NULL;
    CHECK(!GdipCreateBitmapFromScan0(24, 24, 0, 0x26200a, NULL, &image));
    CHECK(!GdipGetImageGraphicsContext(image, &g));
    draw[12] = sizeof(draw);
    invalid[12] = sizeof(invalid);
    singular[12] = sizeof(singular);
    UINT *records[] = {draw, invalid, singular};
    int expected[] = {0, 2, 2};
    for (int i = 0; i < 3; i++) {
        UINT *p = records[i], count = 0;
        for (UINT offset = 0; offset < p[12];) {
            CHECK(p[12] - offset >= 8 && offset % 4 == 0);
            UINT size = p[offset / 4 + 1];
            CHECK(size >= 8 && size % 4 == 0 && size <= p[12] - offset);
            offset += size;
            ++count;
        }
        CHECK(count == p[13]);
        void *s = stream((const BYTE *)p, p[12]), *file = NULL;
        CHECK(s && !GdipCreateMetafileFromStream(s, &file) && file);
        release(&s);
        CHECK(!s);
        int status = GdipDrawImageRectRectI(g, file, 0, 0, 24, 24, 0, 0, 24, 24, 2, NULL, NULL, NULL);
        CHECK(status == expected[i]);
        int mode;
        CHECK(!GdipGetInterpolationMode(g, &mode) && mode == 3);
        CHECK(!GdipDisposeImage(file));
    }
    UINT pixel;
#define PIXEL(x, y, c) CHECK(!GdipBitmapGetPixel(image, (x), (y), &pixel) && pixel == (c))
    PIXEL(3, 5, GREEN);
    PIXEL(9, 5, RED);
    PIXEL(13, 5, 0);
    PIXEL(0, 0, 0);
    PIXEL(1, 22, 0);
    int seen = 0;
    for (int y = 8; y < 24; y++) {
        for (int x = 0; x < 24; x++) {
            CHECK(!GdipBitmapGetPixel(image, x, y, &pixel));
            CHECK(!pixel || ((pixel & 0xffffffu) == 0xff00u && x <= 20));
            if (pixel == GREEN && x < 18)
                ++seen;
        }
    }
    CHECK(seen > 0);
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(image));
    GdiplusShutdown(token);
    puts("PASS gdiplus_playback_paths");
    return 0;
}
