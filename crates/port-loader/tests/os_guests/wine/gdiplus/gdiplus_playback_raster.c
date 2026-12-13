// End-to-end EMR logical, mask and parallelogram transfers through GDI+.
// Payloads use opposite mask/source row directions and local memory streams.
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
#define IDENTITY XY1, 0, 0, XY1, 0, 0
#define TRANSFER_PLANES(fixed)                                                                             \
    0, 0, (fixed), 40, (fixed) + 40, 16, 0, 0, 0, (fixed) + 56, 48, (fixed) + 104, 8, 40, 2, ~1u,          \
        0x00200001, 0, 16, 0, 0, 0, 0, RED, GREEN, BLUE, WHITE, 40, 2, 2, 0x00010001, 0, 8, 0, 0, 0, 0, 0, \
        0xffffff, 0x40, 0x80

static UINT draw[] = {EMF_HEADER(22),
                      15,
                      20,
                      3,
                      3,
                      0xff0000,
                      78,
                      240,
                      2,
                      3,
                      4,
                      5,
                      2,
                      3,
                      2,
                      2,
                      0xaacc0020,
                      0,
                      0,
                      IDENTITY,
                      TRANSFER_PLANES(128),
                      79,
                      252,
                      8,
                      8,
                      12,
                      10,
                      8,
                      8,
                      10,
                      8,
                      10,
                      10,
                      0,
                      0,
                      2,
                      2,
                      IDENTITY,
                      TRANSFER_PLANES(140),
                      15,
                      20,
                      13,
                      2,
                      0xff,
                      15,
                      20,
                      14,
                      2,
                      0xff00,
                      81,
                      128,
                      13,
                      2,
                      15,
                      3,
                      13,
                      2,
                      0,
                      0,
                      2,
                      1,
                      80,
                      40,
                      120,
                      8,
                      0,
                      0x00660046,
                      2,
                      1,
                      40,
                      2,
                      ~0u,
                      0x00200001,
                      0,
                      8,
                      0,
                      0,
                      0,
                      0,
                      BLUE,
                      RED,
                      39,
                      24,
                      1,
                      0,
                      0xff00,
                      0,
                      37,
                      12,
                      1,
                      76,
                      100,
                      14,
                      2,
                      15,
                      3,
                      14,
                      2,
                      1,
                      1,
                      0x005a0049,
                      0,
                      0,
                      IDENTITY,
                      0,
                      0,
                      0,
                      0,
                      0,
                      0,
                      33,
                      8,
                      30,
                      24,
                      3,
                      12,
                      7,
                      16,
                      15,
                      20,
                      4,
                      13,
                      0xff,
                      53,
                      24,
                      3,
                      12,
                      0,
                      1,
                      34,
                      12,
                      ~0u,
                      33,
                      8,
                      115,
                      12,
                      1,
                      15,
                      20,
                      2,
                      17,
                      0xff,
                      34,
                      12,
                      ~0u,
                      37,
                      12,
                      0x80000005,
                      40,
                      12,
                      1,
                      EMF_EOF};

static UINT invalid[] = {EMF_HEADER(4),
                         78,
                         240,
                         2,
                         3,
                         4,
                         5,
                         2,
                         3,
                         2,
                         2,
                         0xaacc0020,
                         0,
                         0,
                         IDENTITY,
                         TRANSFER_PLANES(128),
                         15,
                         20,
                         1,
                         21,
                         0xff, // skipped after bad mask offsets
                         EMF_EOF};

static UINT unsupported[] = {EMF_HEADER(4),
                             115,
                             12,
                             2, // vertical layout
                             15,
                             20,
                             1,
                             21,
                             0xff,
                             EMF_EOF};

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
    invalid[22 + 2 + 26] = 168; // mask header aliases source pixels
    unsupported[12] = sizeof(unsupported);
    UINT *records[] = {draw, invalid, unsupported};
    int expected[] = {0, 2, 6};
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
    PIXEL(2, 3, RED);
    PIXEL(3, 3, BLUE);
    PIXEL(2, 4, 0);
    PIXEL(3, 4, WHITE);
    PIXEL(8, 8, RED);
    PIXEL(9, 8, 0);
    PIXEL(9, 9, 0);
    PIXEL(10, 9, WHITE);
    PIXEL(13, 2, 0xffff00ffu);
    PIXEL(14, 2, RED);
    PIXEL(3, 12, GREEN);
    PIXEL(4, 13, RED);
    PIXEL(6, 15, GREEN);
    PIXEL(7, 15, 0);
    PIXEL(21, 17, RED);
    PIXEL(2, 17, 0);
    PIXEL(1, 21, 0);
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(image));
    GdiplusShutdown(token);
    puts("PASS gdiplus_playback_raster");
    return 0;
}
