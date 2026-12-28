// Guest-level playback of logical palettes, pattern brushes, GradientFill,
// sparse RLE transfers and serialized EMF+ effects. All input is local.
#undef _WIN32_WINNT
#include "check.h"

#define SLOT(ret, name, slot, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(gdip, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(gdip, MAKEINTRESOURCEA(slot)))

#define VERSION 0xdbc01002u
#define RED 0xffff0000u
#define BLUE 0xff0000ffu
#define GREEN 0xff00ff00u
#define WHITE 0xffffffffu
#define XY(x, y) ((x) | ((y) << 16))
#define EMF_HEADER(count) \
    1, 88, 0, 0, 95, 95, 0, 0, 2540, 2540, 0x464d4520, 0x10000, 0, (count), 8, 0, 0, 0, 960, 960, 254, 254
#define EMF_EOF 14, 20, 0, 16, 20
#define PLUS(kind, flags, bytes) XY((kind), (UINT)(flags)), (bytes) + 12, (bytes)

static UINT draw[] = {EMF_HEADER(20),
                      49,
                      28,
                      1,
                      0x00030300,
                      0x010000ff,
                      0xff00,
                      0xff0000,
                      48,
                      12,
                      1,
                      52,
                      8,
                      94,
                      84,
                      2,
                      1,
                      32,
                      48,
                      80,
                      4,
                      40,
                      3,
                      ~0u,
                      0x00080001,
                      0,
                      4,
                      0,
                      0,
                      3,
                      0,
                      2,
                      0x7f7f0001,
                      0x00020100,
                      37,
                      12,
                      0x80000008,
                      37,
                      12,
                      2,
                      13,
                      16,
                      1,
                      0,
                      43,
                      24,
                      1,
                      1,
                      7,
                      2,
                      50,
                      24,
                      1,
                      2,
                      1,
                      0xffffff,
                      43,
                      24,
                      1,
                      3,
                      7,
                      4,
                      118,
                      76,
                      10,
                      1,
                      18,
                      5,
                      2,
                      1,
                      0,
                      10,
                      1,
                      0xff00,
                      0,
                      18,
                      5,
                      0,
                      0xff00,
                      0,
                      1,
                      73,
                      76,
                      2,
                      1,
                      3,
                      2,
                      48,
                      32,
                      1,
                      1,
                      16,
                      2,
                      1,
                      3,
                      2,
                      2,
                      1,
                      3,
                      2,
                      15,
                      20,
                      4,
                      10,
                      0xffffff,
                      81,
                      140,
                      3,
                      10,
                      6,
                      11,
                      3,
                      10,
                      0,
                      0,
                      3,
                      1,
                      80,
                      48,
                      128,
                      10,
                      0,
                      0x00cc0020,
                      3,
                      1,
                      40,
                      3,
                      1,
                      0x00080001,
                      1,
                      10,
                      0,
                      0,
                      2,
                      0,
                      RED,
                      GREEN,
                      0x02000001,
                      0x01010001,
                      0x00000100,
                      48,
                      12,
                      0x8000000f,
                      37,
                      12,
                      0x80000005,
                      40,
                      12,
                      2,
                      40,
                      12,
                      1,
                      EMF_EOF};

static UINT effect[] = {EMF_HEADER(3),
                        70,
                        0,
                        0,
                        0x2b464d45,
                        PLUS(0x4001, 0, 16),
                        VERSION,
                        1,
                        96,
                        96,
                        PLUS(0x4008, 0x0502, 36),
                        VERSION,
                        1,
                        2,
                        1,
                        8,
                        0x26200a,
                        0,
                        RED,
                        BLUE,
                        PLUS(0x4021, 5, 0),
                        PLUS(0x4038, 0, 28),
                        0xd3a1dbe1,
                        0x4c178ec4,
                        0x97ea4c9f,
                        0x3d341cad,
                        8,
                        32,
                        0,
                        PLUS(0x401b, 0x6002, 40),
                        ~0u,
                        2,
                        0,
                        0,
                        0x40000000,
                        0x3f800000,
                        3,
                        XY(5, 15),
                        XY(7, 15),
                        XY(5, 16),
                        PLUS(0x401b, 0x4002, 40),
                        ~0u,
                        2,
                        0,
                        0,
                        0x40000000,
                        0x3f800000,
                        3,
                        XY(5, 17),
                        XY(7, 17),
                        XY(5, 18),
                        PLUS(0x4002, 0, 0),
                        EMF_EOF};

static UINT explicit_palette[] = {EMF_HEADER(4), 49, 20, 1, 0x00010300, 0x0200000a, 15, 20, 4, 10,
                                  0xff, // must not run after an unsupported palette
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
    effect[12] = sizeof(effect);
    effect[23] = sizeof(effect) - 88 - 20;
    effect[24] = effect[23] - 12;
    explicit_palette[12] = sizeof(explicit_palette);
    UINT *records[] = {draw, effect, explicit_palette};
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
        CHECK(status == (i == 2 ? 6 : 0));
        int mode;
        CHECK(!GdipGetInterpolationMode(g, &mode) && mode == 3);
        CHECK(!GdipDisposeImage(file));
    }
    UINT pixel;
#define PIXEL(x, y, c) CHECK(!GdipBitmapGetPixel(image, (x), (y), &pixel) && pixel == (c))
    PIXEL(1, 1, BLUE);
    PIXEL(2, 1, 0xff00ffffu);
    PIXEL(3, 1, GREEN);
    PIXEL(1, 3, WHITE);
    PIXEL(14, 2, 0xff7f007fu);
    PIXEL(3, 10, RED);
    PIXEL(4, 10, WHITE);
    PIXEL(5, 10, GREEN);
    PIXEL(5, 15, 0xffff2020u);
    PIXEL(6, 15, 0xff2020ffu);
    PIXEL(5, 17, RED);
    PIXEL(6, 17, BLUE);
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(image));
    GdiplusShutdown(token);
    puts("PASS gdiplus_playback_data");
    return 0;
}
