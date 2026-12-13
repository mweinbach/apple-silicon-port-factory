// Win64 guest: substitute hand-authored EMF/EMF+ programs for external files.
// Verify actual pixels, per-kind color adjustments and restoration of state.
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

static UINT plus[] = {EMF_HEADER(3),
                      70,
                      0,
                      0,
                      0x2b464d45,
                      PLUS(0x4001, 0, 16),
                      VERSION,
                      1,
                      96,
                      96,
                      PLUS(0x4009, 0, 4),
                      GREEN,
                      PLUS(0x4025, 0, 4),
                      9,
                      PLUS(0x402d, 0, 8),
                      0x40000000,
                      0x40000000, // translate by (2,2)
                      PLUS(0x4008, 0x0102, 12),
                      VERSION,
                      0,
                      RED,
                      PLUS(0x4008, 0x0301, 32),
                      VERSION,
                      4,
                      0x4000,
                      XY(1, 1),
                      XY(9, 1),
                      XY(9, 9),
                      XY(1, 9),
                      0x81010100,
                      PLUS(0x4014, 1, 4),
                      2,
                      PLUS(0x4026, 0, 4),
                      9,
                      PLUS(0x4008, 0x0504, 36),
                      VERSION,
                      1,
                      2,
                      1,
                      8,
                      0x26200a,
                      0,
                      BLUE,
                      WHITE,
                      PLUS(0x4021, 5, 0),
                      PLUS(0x401b, 0x4004, 40),
                      ~0u,
                      2,
                      0,
                      0,
                      0x40000000,
                      0x3f800000,
                      3,
                      XY(12, 12),
                      XY(14, 12),
                      XY(12, 13),
                      PLUS(0x4002, 0, 0),
                      EMF_EOF};

static UINT plain[] = {EMF_HEADER(15),
                       17,
                       12,
                       8,
                       11,
                       16,
                       2,
                       2,
                       12,
                       16,
                       2,
                       1,
                       9,
                       16,
                       1,
                       1,
                       39,
                       24,
                       1,
                       0,
                       0xff,
                       0,
                       37,
                       12,
                       1,
                       37,
                       12,
                       0x80000008,
                       33,
                       8,
                       30,
                       24,
                       1,
                       1,
                       3,
                       3,
                       43,
                       24,
                       0,
                       0,
                       5,
                       5,
                       34,
                       12,
                       ~0u,
                       40,
                       12,
                       1,
                       15,
                       20,
                       9,
                       10,
                       0xff0000,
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
    SLOT(int, GdipCreateImageAttributes, 91, void **);
    SLOT(int, GdipSetImageAttributesRemapTable, 510, void *, UINT, BOOL, UINT, const UINT *);
    SLOT(int, GdipDrawImageRectRectI, 176, void *, void *, int, int, int, int, int, int, int, int, UINT,
         const void *, const void *, void *);
    SLOT(int, GdipBitmapGetPixel, 38, void *, int, int, UINT *);
    SLOT(int, GdipGetInterpolationMode, 286, void *, int *);
    SLOT(int, GdipDisposeImageAttributes, 144, void *);
    SLOT(int, GdipDeleteGraphics, 135, void *);
    SLOT(int, GdipDisposeImage, 143, void *);
    ULONG_PTR token = 0;
    UINT64 startup[] = {1, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL) && token);
    void *bitmap = NULL, *g = NULL, *file = NULL, *attrs = NULL;
    CHECK(!GdipCreateBitmapFromScan0(24, 24, 0, 0x26200a, NULL, &bitmap));
    CHECK(!GdipGetImageGraphicsContext(bitmap, &g));
    CHECK(!GdipCreateImageAttributes(&attrs));
    const UINT remap[] = {RED, 0xff80abcd};
    CHECK(!GdipSetImageAttributesRemapTable(attrs, 2, TRUE, 1, remap));
    plus[12] = sizeof(plus);
    plus[23] = sizeof(plus) - 88 - 20;
    plus[24] = plus[23] - 12;
    plain[12] = sizeof(plain);
    UINT pixel;
    int mode;
#define PIXEL(x, y, c) CHECK(!GdipBitmapGetPixel(bitmap, (x), (y), &pixel) && pixel == (c))
    for (int i = 0; i < 2; ++i) {
        void *s = i ? stream((const BYTE *)plain, sizeof(plain)) : stream((const BYTE *)plus, sizeof(plus));
        CHECK(s && !GdipCreateMetafileFromStream(s, &file) && file);
        release(&s);
        CHECK(!s);
        CHECK(!GdipDrawImageRectRectI(g, file, 0, 0, 24, 24, 0, 0, 24, 24, 2, i ? NULL : attrs, NULL, NULL));
        CHECK(!GdipGetInterpolationMode(g, &mode) && mode == 3);
        if (!i) {
            PIXEL(2, 2, GREEN);
            PIXEL(4, 4, remap[1]);
            PIXEL(12, 12, BLUE);
            PIXEL(13, 12, WHITE);
        } else {
            PIXEL(3, 4, remap[1]);
            PIXEL(5, 4, RED);
            PIXEL(9, 5, remap[1]);
            PIXEL(20, 21, BLUE);
        }
        CHECK(!GdipDisposeImage(file));
    }
    CHECK(!GdipDisposeImageAttributes(attrs));
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(bitmap));
    GdiplusShutdown(token);
    puts("PASS gdiplus_playback");
    return 0;
}
