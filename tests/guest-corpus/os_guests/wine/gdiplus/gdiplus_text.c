// Win64 GDI+ text probe. Include crates/port-loader/tests/os_guests/check.h.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    float x, y, width, height;
} RectF;
typedef struct {
    float x, y;
} PointF;
typedef struct {
    int first, length;
} TextRange;
#define BIND(symbol, ordinal, ...)                                            \
    int(WINAPI * symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol && (void *)symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

static unsigned pixels[96][192];

static int any_ink(void) {
    for (int y = 0; y < 96; y++)
        for (int x = 0; x < 192; x++)
            if (pixels[y][x])
                return 1;
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"gdiplus.dll");
    CHECK(dll);
    BIND(GdiplusStartup, 609, ULONG_PTR *, const void *, void *);
    void(WINAPI * GdiplusShutdown)(ULONG_PTR) = (void *)GetProcAddress(dll, "GdiplusShutdown");
    CHECK(GdiplusShutdown);
    BIND(GdipCreateStringFormat, 124, int, LANGID, void **);
    BIND(GdipSetStringFormatTabStops, 573, void *, float, int, const float *);
    BIND(GdipGetStringFormatTabStops, 380, void *, int, float *, float *);
    BIND(GdipCloneStringFormat, 56, void *, void **);
    BIND(GdipDeleteStringFormat, 142, void *);
    BIND(GdipGetGenericFontFamilySansSerif, 261, void **);
    BIND(GdipCreateFont, 78, void *, float, int, int, void **);
    BIND(GdipDeleteFont, 133, void *);
    BIND(GdipDeleteFontFamily, 134, void *);
    BIND(GdipCreateBitmapFromScan0, 73, int, int, int, int, BYTE *, void **);
    BIND(GdipGetImageGraphicsContext, 275, void *, void **);
    BIND(GdipCreateSolidFill, 122, UINT, void **);
    BIND(GdipMeasureString, 425, void *, const WCHAR *, int, void *, const RectF *, void *, RectF *, int *,
         int *);
    BIND(GdipDrawString, 190, void *, const WCHAR *, int, void *, const RectF *, void *, void *);
    BIND(GdipMeasureDriverString, 424, void *, const WCHAR *, int, void *, const PointF *, int, void *,
         RectF *);
    BIND(GdipDrawDriverString, 162, void *, const WCHAR *, int, void *, void *, const PointF *, int, void *);
    BIND(GdipSetStringFormatMeasurableCharacterRanges, 572, void *, int, const TextRange *);
    BIND(GdipCreateRegion, 116, void **);
    BIND(GdipMeasureCharacterRanges, 423, void *, const WCHAR *, int, void *, const RectF *, void *, int,
         void **);
    BIND(GdipGetRegionBounds, 362, void *, void *, RectF *);
    BIND(GdipDeleteRegion, 141, void *);
    BIND(GdipCreatePath, 109, int, void **);
    BIND(GdipAddPathString, 32, void *, const WCHAR *, int, void *, int, float, const RectF *, void *);
    BIND(GdipGetPointCount, 356, void *, int *);
    BIND(GdipDeletePath, 137, void *);
    BIND(GdipDeleteBrush, 130, void *);
    BIND(GdipDeleteGraphics, 135, void *);
    BIND(GdipDisposeImage, 143, void *);

    struct {
        UINT version;
        void *debug;
        BOOL suppress_thread, suppress_codecs;
    } input = {1, NULL, 0, 0};
    ULONG_PTR token;
    CHECK(!GdiplusStartup(&token, &input, NULL));
    void *fmt = NULL, *copy = NULL, *font = NULL, *family = NULL, *bitmap = NULL, *g = NULL, *brush = NULL,
         *path = NULL, *region = NULL;
    CHECK(!GdipCreateStringFormat(0, 0, &fmt));
    float stops[] = {16.5f, 24.0f}, first = 0.f, output[2] = {0.f};
    CHECK(!GdipSetStringFormatTabStops(fmt, 3.25f, 2, stops));
    CHECK(!GdipCloneStringFormat(fmt, &copy));
    CHECK(!GdipDeleteStringFormat(fmt));
    CHECK(!GdipGetStringFormatTabStops(copy, 2, &first, output));
    CHECK(first == 3.25f && output[0] == 16.5f && output[1] == 24.f);
    CHECK(!GdipGetGenericFontFamilySansSerif(&family));
    CHECK(!GdipCreateFont(family, 24.0f, 0, 2, &font));
    CHECK(!GdipCreateBitmapFromScan0(192, 96, sizeof(pixels[0]), 0x26200a, (BYTE *)pixels, &bitmap));
    CHECK(!GdipGetImageGraphicsContext(bitmap, &g));
    CHECK(!GdipCreateSolidFill(0xff445566u, &brush));
    RectF rect = {4.f, 4.f, 180.f, 88.f}, box = {0};
    int fit = -1, lines = -1;
    CHECK(!GdipMeasureString(g, L"GO\r\nM", -1, font, &rect, copy, &box, &fit, &lines));
    CHECK(fit == 5 && lines == 2 && box.width > 0.f && box.height > 24.f);
    CHECK(GdipDrawString(g, L"GO", 2, font, &rect, copy, NULL) == 2);
    CHECK(!any_ink());
    CHECK(!GdipDrawString(g, L"GO", 2, font, &rect, copy, brush));
    CHECK(any_ink());
    PointF anchor = {7.f, 35.f};
    CHECK(!GdipMeasureDriverString(g, L"GO", 2, font, &anchor, 5, NULL, &box));
    CHECK(box.x == anchor.x && box.y < anchor.y && box.width > 0.f && box.height > 0.f);
    memset(pixels, 0, sizeof(pixels));
    CHECK(!GdipDrawDriverString(g, L"GO", 2, font, brush, &anchor, 5, NULL));
    CHECK(any_ink());
    TextRange range = {1, 1};
    CHECK(!GdipSetStringFormatMeasurableCharacterRanges(copy, 1, &range));
    CHECK(!GdipCreateRegion(&region));
    CHECK(GdipMeasureCharacterRanges(g, L"GO", 2, font, &rect, copy, 0, &region) == 2);
    CHECK(!GdipMeasureCharacterRanges(g, L"GO", 2, font, &rect, copy, 1, &region));
    CHECK(!GdipGetRegionBounds(region, g, &box));
    CHECK(box.x > rect.x && box.width > 0.f && box.height > 0.f);
    CHECK(!GdipCreatePath(0, &path));
    CHECK(!GdipAddPathString(path, L"O", -1, family, 0, 24.0f, &rect, copy));
    int count = 0;
    CHECK(!GdipGetPointCount(path, &count) && count > 6);
    CHECK(!GdipDeletePath(path));
    CHECK(!GdipDeleteRegion(region));
    CHECK(!GdipDeleteBrush(brush));
    CHECK(!GdipDeleteGraphics(g));
    CHECK(!GdipDisposeImage(bitmap));
    CHECK(!GdipDeleteFont(font));
    CHECK(!GdipDeleteFontFamily(family));
    CHECK(!GdipDeleteStringFormat(copy));
    GdiplusShutdown(token);
    CHECK(FreeLibrary(dll));
    puts("gdiplus text OK");
    puts("PASS gdiplus_text");
    return 0;
}
