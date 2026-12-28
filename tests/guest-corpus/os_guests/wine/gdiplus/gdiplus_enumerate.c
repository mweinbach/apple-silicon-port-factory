// Standalone Windows x64 GDI+ EMF+ traversal and callback round trip.
#undef _WIN32_WINNT
#include "check.h"
#define ATTACH(result, name, slot, ...)                                     \
    result(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(slot)))

#define ORIGINAL 0xff1266aaU
#define EDITED 0xff876543U
typedef BOOL(CALLBACK *Visitor)(UINT, UINT, UINT, const BYTE *, void *);
typedef int(WINAPI *PlayRecord)(void *, UINT, UINT, UINT, const BYTE *);
typedef int(WINAPI *VisitPoint)(void *, void *, const POINT *, Visitor, void *, const void *);
typedef struct {
    int x, y, width, height;
} RectI;

static const DWORD emf[] = {
    1,          88,     0,  0,          95, 95,  0,   0,          2540, 2540, 0x464d4520, 0x10000, 192,
    3,          1,      0,  0,          0,  960, 960, 254,        254,  70,   84,         72,      0x2b464d45,
    0x4001,     28,     16, 0xdbc01002, 1,  96,  96,  0xc000400a, 28,   16,   ORIGINAL,   1,       0,
    0x00600060, 0x4002, 12, 0,          14, 20,  0,   16,         20,
};

struct Capture {
    void *graphics, *image;
    VisitPoint visit;
    PlayRecord play;
    int(WINAPI *set_origin)(void *, int, int);
    UINT count, stop, error;
};

static BOOL CALLBACK capture(UINT kind, UINT flags, UINT size, const BYTE *data, void *ctx) {
    static const UINT types[] = {1, 0x4001, 0x400a, 0x4002, 14};
    static const UINT lengths[] = {80, 16, 16, 0, 12};
    struct Capture *c = ctx;
    if (!c)
        return FALSE;
    UINT i = c->count++;
    if (i >= 5 || kind != types[i] || size != lengths[i] || (!!size != !!data) ||
        flags != (i == 2 ? 0xc000U : 0)) {
        c->error = 1;
        return FALSE;
    }
    if (!i) {
        POINT pt = {0, 0};
        if (c->visit(c->graphics, c->image, &pt, capture, c, NULL) != 4 ||
            c->set_origin(c->graphics, 9, 10)) {
            c->error = 2;
            return FALSE;
        }
    }
    if (c->stop)
        return c->count != c->stop;
    DWORD changed[4];
    if (i == 2) {
        memcpy(changed, data, sizeof(changed));
        if (changed[0] != ORIGINAL || changed[1] != 1) {
            c->error = 3;
            return FALSE;
        }
        changed[0] = EDITED;
        data = (const BYTE *)changed;
    }
    if (c->play(c->image, kind, flags, size, data)) {
        c->error = 4;
        return FALSE;
    }
    return TRUE;
}

int main(void) {
    HMODULE lib = LoadLibraryW(L"gdiplus.dll"), shell = LoadLibraryW(L"shcore.dll");
    CHECK(lib && shell);
    void *(WINAPI * memory_stream)(const BYTE *, UINT) = (void *)GetProcAddress(shell, "SHCreateMemStream");
    void(WINAPI * release)(void **) = (void *)GetProcAddress(shell, "IUnknown_AtomicRelease");
    CHECK(memory_stream && release);
    ATTACH(int, GdiplusStartup, 609, ULONG_PTR *, const void *, void *);
    ATTACH(void, GdiplusShutdown, 608, ULONG_PTR);
    ATTACH(int, GdipCreateBitmapFromScan0, 73, int, int, int, int, BYTE *, void **);
    ATTACH(int, GdipCreateMetafileFromStream, 104, void *, void **);
    ATTACH(int, GdipGetImageGraphicsContext, 275, void *, void **);
    ATTACH(int, GdipCreateImageAttributes, 91, void **);
    ATTACH(int, GdipTranslateWorldTransform, 600, void *, float, float, UINT);
    ATTACH(int, GdipSetRenderingOrigin, 564, void *, int, int);
    ATTACH(int, GdipGetRenderingOrigin, 370, void *, int *, int *);
    ATTACH(int, GdipEnumerateMetafileDestPointI, 194, void *, void *, const POINT *, Visitor, void *,
           const void *);
    ATTACH(int, GdipEnumerateMetafileSrcRectDestPointsI, 202, void *, void *, const POINT *, int,
           const RectI *, UINT, Visitor, void *, const void *);
    ATTACH(int, GdipPlayMetafileRecord, 446, void *, UINT, UINT, UINT, const BYTE *);
    ATTACH(int, GdipDrawImageRectI, 174, void *, void *, int, int, int, int);
    ATTACH(int, GdipBitmapGetPixel, 38, void *, int, int, DWORD *);
    ATTACH(int, GdipDisposeImageAttributes, 144, void *);
    ATTACH(int, GdipDeleteGraphics, 135, void *);
    ATTACH(int, GdipDisposeImage, 143, void *);

    ULONG_PTR token = 0;
    ULONGLONG startup[3] = {1, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL) && token);
    void *bitmap = NULL, *g = NULL, *image = NULL, *attr = NULL;
    CHECK(!GdipCreateBitmapFromScan0(8, 8, 0, 0x26200a, NULL, &bitmap) && bitmap);
    CHECK(!GdipGetImageGraphicsContext(bitmap, &g) && g);
    void *stream = memory_stream((const BYTE *)emf, sizeof(emf));
    CHECK(stream && !GdipCreateMetafileFromStream(stream, &image) && image);
    release(&stream);
    CHECK(!stream);
    CHECK(!GdipCreateImageAttributes(&attr) && attr);
    CHECK(!GdipTranslateWorldTransform(g, 1.0f, 1.0f, 1));
    CHECK(!GdipSetRenderingOrigin(g, 3, 4));
    struct Capture c = {
        g, image, GdipEnumerateMetafileDestPointI, GdipPlayMetafileRecord, GdipSetRenderingOrigin, 0, 2, 0};
    POINT points[3] = {{2, 1}, {6, 1}, {2, 4}};
    BYTE raw[1 + sizeof(points)];
    memcpy(raw + 1, points, sizeof(points));
    const POINT *dest = (const POINT *)(raw + 1);
    RectI src = {0, 0, 1, 1};
    // Slots 5 through 9 contain the source, unit, callback, context and attributes.
    CHECK(GdipEnumerateMetafileSrcRectDestPointsI(g, image, dest, 2, &src, 4, capture, &c, attr) == 2);
    CHECK(GdipEnumerateMetafileSrcRectDestPointsI(g, image, dest, 3, &src, 4, capture, &c, bitmap) == 2);
    CHECK(!c.count);
    CHECK(!GdipEnumerateMetafileSrcRectDestPointsI(g, image, dest, 3, &src, 4, capture, &c, attr));
    CHECK(!c.error && c.count == 2);
    int x = -1, y = -1;
    CHECK(!GdipGetRenderingOrigin(g, &x, &y) && x == 3 && y == 4);
    DWORD color = 1;
    CHECK(!GdipBitmapGetPixel(bitmap, 4, 3, &color) && !color);
    c.count = c.stop = 0;
    CHECK(!GdipEnumerateMetafileSrcRectDestPointsI(g, image, dest, 3, &src, 4, capture, &c, attr));
    CHECK(!c.error && c.count == 5);
    CHECK(!GdipBitmapGetPixel(bitmap, 4, 3, &color) && color == EDITED);
    CHECK(!GdipBitmapGetPixel(bitmap, 2, 3, &color) && !color);
    CHECK(GdipPlayMetafileRecord(image, 0x4002, 0, 0, NULL) == 2);
    CHECK(!GdipDrawImageRectI(g, image, 2, 1, 4, 3));
    CHECK(!GdipBitmapGetPixel(bitmap, 4, 3, &color) && color == ORIGINAL);
    CHECK(!GdipBitmapGetPixel(bitmap, 2, 3, &color) && !color);
    CHECK(!GdipDisposeImageAttributes(attr));
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(image));
    CHECK(!GdipDisposeImage(bitmap));
    GdiplusShutdown(token);
    CHECK(FreeLibrary(shell) && FreeLibrary(lib));
    puts("gdiplus_enumerate OK");
    puts("PASS gdiplus_enumerate");
    return 0;
}
