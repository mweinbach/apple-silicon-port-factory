// Win64 GDI+ EMF+ recording, stream reopen and nested playback callback.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    int x, y, w, h;
} Rect;
typedef BOOL(CALLBACK *Visit)(UINT, UINT, UINT, const BYTE *, void *);
typedef int(WINAPI *Play)(void *, UINT, UINT, UINT, const BYTE *);
typedef struct {
    void *image;
    Play play;
    UINT count, comments, fills, clears, errors, plus, alpha_blends;
} State;

#define BIND(symbol, ordinal, ...)                                            \
    int(WINAPI * symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol && (void *)symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

static BOOL CALLBACK visit(UINT kind, UINT flags, UINT size, const BYTE *data, void *cookie) {
    State *s = cookie;
    ++s->count;
    if (kind == 0x4003) {
        const BYTE expected[] = {7, 9, 1, 5, 3};
        ++s->comments;
        if (size != sizeof(expected) || memcmp(data, expected, sizeof(expected)))
            ++s->errors;
    }
    if (kind == 0x4001)
        ++s->plus;
    if (kind == 70) {
        const BYTE expected[] = {5, 0, 0, 0, 7, 9, 1, 5, 3};
        ++s->comments;
        if (size < sizeof(expected) || memcmp(data, expected, sizeof(expected)))
            ++s->errors;
    }
    if (kind == 114)
        ++s->alpha_blends;
    if (kind == 0x4009)
        ++s->clears;
    if (kind == 0x400a || kind == 0x4014)
        ++s->fills;
    if (s->play(s->image, kind, flags, size, data) != 0)
        ++s->errors;
    return TRUE;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"gdiplus.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(dll && gdi && ole);
    HDC(WINAPI * newdc)(HDC) = (void *)GetProcAddress(gdi, "CreateCompatibleDC");
    BOOL(WINAPI * freedc)(HDC) = (void *)GetProcAddress(gdi, "DeleteDC");
    HRESULT(WINAPI * stream_on_global)(HGLOBAL, BOOL, void **) =
        (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    CHECK(newdc && freedc && stream_on_global);
    BIND(GdiplusStartup, 609, ULONG_PTR *, const void *, void *);
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(dll, "GdiplusShutdown");
    CHECK(shutdown_gp);
    BIND(GdipRecordMetafileStreamI, 454, void *, HDC, UINT, const Rect *, UINT, const WCHAR *, void **);
    BIND(GdipCreateMetafileFromStream, 104, void *, void **);
    BIND(GdipGetMetafileHeaderFromMetafile, 304, void *, void *);
    BIND(GdipGetImageGraphicsContext, 275, void *, void **);
    BIND(GdipSetMetafileDownLevelRasterizationLimit, 526, void *, UINT);
    BIND(GdipComment, 63, void *, UINT, const BYTE *);
    BIND(GdipGraphicsClear, 390, void *, UINT);
    BIND(GdipCreateSolidFill, 122, UINT, void **);
    BIND(GdipSetClipRectI, 493, void *, int, int, int, int, int);
    BIND(GdipFillRectangleI, 219, void *, void *, int, int, int, int);
    BIND(GdipDeleteBrush, 130, void *);
    BIND(GdipDeleteGraphics, 135, void *);
    BIND(GdipDisposeImage, 143, void *);
    BIND(GdipCreateBitmapFromScan0, 73, int, int, int, UINT, BYTE *, void **);
    BIND(GdipBitmapGetPixel, 38, void *, int, int, UINT *);
    BIND(GdipEnumerateMetafileDestRectI, 198, void *, void *, const Rect *, Visit, void *, void *);
    BIND(GdipPlayMetafileRecord, 446, void *, UINT, UINT, UINT, const BYTE *);

    struct {
        UINT version;
        void *debug;
        BOOL suppress_thread, suppress_codecs;
    } input = {1, NULL, 0, 0};
    ULONG_PTR token;
    CHECK(!GdiplusStartup(&token, &input, NULL));
    HDC dc = newdc(NULL);
    CHECK(dc);
    void *stream = NULL, *image = NULL, *g = NULL, *other = NULL, *brush = NULL;
    CHECK(!stream_on_global(NULL, TRUE, &stream));
    CHECK(stream);
    Rect frame = {0, 0, 48, 32};
    CHECK(GdipRecordMetafileStreamI(NULL, dc, 4, &frame, 2, NULL, &image) == 2);
    CHECK(!GdipRecordMetafileStreamI(stream, dc, 4, &frame, 2, L"record-test", &image));
    CHECK(freedc(dc));
    CHECK(!GdipGetImageGraphicsContext(image, &g));
    CHECK(GdipGetImageGraphicsContext(image, &other) == 2);
    BYTE marker[] = {7, 9, 1, 5, 3};
    CHECK(GdipComment(g, 5, NULL) == 2);
    CHECK(!GdipComment(g, sizeof(marker), marker));
    memset(marker, 0, sizeof(marker));
    CHECK(!GdipGraphicsClear(g, 0xff112233));
    CHECK(!GdipCreateSolidFill(0xffabcdef, &brush));
    CHECK(!GdipSetClipRectI(g, 8, 8, 16, 16, 0));
    CHECK(!GdipFillRectangleI(g, brush, 0, 0, 48, 32));
    CHECK(!GdipDeleteBrush(brush));
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(image));
    image = NULL;

    CHECK(!GdipCreateMetafileFromStream(stream, &image));
    ULONG(WINAPI * release)(void *) = (void *)(*(void ***)stream)[2];
    CHECK(!release(stream));
    BYTE header[142];
    memset(header, 0x5a, sizeof(header));
    CHECK(!GdipGetMetafileHeaderFromMetafile(image, header + 1));
    UINT fields[35];
    memcpy(fields, header + 1, sizeof(fields));
    CHECK(header[0] == 0x5a && header[141] == 0x5a);
    CHECK(fields[0] == 4 && fields[2] >> 12 == 0xdbc01 && fields[8] == 48 && fields[9] == 32);
    CHECK(fields[20] == 0x464d4520 && fields[22] == fields[1] && fields[32] == 28);
    void *bitmap = NULL;
    CHECK(!GdipCreateBitmapFromScan0(48, 32, 0, 0x26200a, NULL, &bitmap));
    CHECK(!GdipGetImageGraphicsContext(bitmap, &g));
    CHECK(GdipComment(g, 1, marker) == 2);
    CHECK(GdipPlayMetafileRecord(image, 0x4002, 0, 0, NULL) == 2);
    State s = {.image = image, .play = GdipPlayMetafileRecord};
    CHECK(!GdipEnumerateMetafileDestRectI(g, image, &frame, visit, &s, NULL));
    CHECK(s.count >= 8 && s.comments == 1 && s.clears == 1 && s.fills == 1 && !s.errors);
    UINT pixel = 0;
    CHECK(!GdipBitmapGetPixel(bitmap, 12, 12, &pixel) && pixel == 0xffabcdef);
    CHECK(!GdipBitmapGetPixel(bitmap, 5, 5, &pixel) && pixel == 0xff112233);
    CHECK(!GdipBitmapGetPixel(bitmap, 31, 12, &pixel) && pixel == 0xff112233);
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(bitmap));
    CHECK(!GdipDisposeImage(image));
    // Exercise actual native fallback records with guest IStream::Write and
    // the nested GdipPlayMetafileRecord callback. If the dual player also
    // executes its ALPHABLEND, center alpha becomes 192 instead of 128.
    dc = newdc(NULL);
    CHECK(dc);
    for (UINT kind = 3; kind <= 5; kind += 2) {
        CHECK(!stream_on_global(NULL, TRUE, &stream));
        CHECK(!GdipRecordMetafileStreamI(stream, dc, kind, &frame, 2, L"native", &image));
        CHECK(!GdipSetMetafileDownLevelRasterizationLimit(image, 96));
        CHECK(!GdipGetImageGraphicsContext(image, &g));
        CHECK(!GdipCreateSolidFill(0x80ff0000, &brush));
        BYTE tag[] = {7, 9, 1, 5, 3};
        CHECK(!GdipComment(g, sizeof(tag), tag));
        CHECK(!GdipSetClipRectI(g, 8, 8, 16, 16, 0));
        CHECK(!GdipFillRectangleI(g, brush, 0, 0, 48, 32));
        CHECK(!GdipDeleteBrush(brush));
        CHECK(!GdipDeleteGraphics(g));
        CHECK(!GdipDisposeImage(image));
        CHECK(!GdipCreateMetafileFromStream(stream, &image));
        release = (void *)(*(void ***)stream)[2];
        CHECK(!release(stream));
        CHECK(!GdipGetMetafileHeaderFromMetafile(image, fields));
        CHECK(fields[0] == kind && fields[8] == 48 && fields[9] == 32);
        CHECK(!GdipCreateBitmapFromScan0(48, 32, 0, 0x26200a, NULL, &bitmap));
        CHECK(!GdipGetImageGraphicsContext(bitmap, &g));
        State roundtrip = {.image = image, .play = GdipPlayMetafileRecord};
        CHECK(!GdipEnumerateMetafileDestRectI(g, image, &frame, visit, &roundtrip, NULL));
        CHECK(roundtrip.comments == 1 && roundtrip.alpha_blends == 1 && !roundtrip.errors);
        CHECK(roundtrip.plus == (kind == 5) && roundtrip.fills == (kind == 5));
        CHECK(!GdipBitmapGetPixel(bitmap, 12, 12, &pixel) && pixel == 0x80ff0000);
        CHECK(!GdipBitmapGetPixel(bitmap, 5, 5, &pixel) && pixel == 0);
        CHECK(!GdipDeleteGraphics(g));
        CHECK(!GdipDisposeImage(bitmap));
        CHECK(!GdipDisposeImage(image));
    }
    CHECK(freedc(dc));
    shutdown_gp(token);
    puts("gdiplus_record ok");
    puts("PASS gdiplus_record");
    return 0;
}
