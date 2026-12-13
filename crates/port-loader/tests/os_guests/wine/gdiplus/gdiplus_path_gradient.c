#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    float x, y;
} pointf;
typedef struct {
    UINT version;
    void *debug;
    BOOL suppress_background, suppress_codecs;
} startup_input;
#define ENTRY(name, ordinal, args)                                 \
    int(WINAPI * name) args = (void *)GetProcAddress(gdip, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(gdip, MAKEINTRESOURCEA(ordinal)))

int main(void) {
    HMODULE gdip = LoadLibraryA("gdiplus.dll");
    CHECK(gdip);
    int(WINAPI * start)(ULONG_PTR *, const startup_input *, void *) =
        (void *)GetProcAddress(gdip, "GdiplusStartup");
    void(WINAPI * stop)(ULONG_PTR) = (void *)GetProcAddress(gdip, "GdiplusShutdown");
    startup_input input = {1, NULL, 0, 0};
    ULONG_PTR token = 0;
    CHECK(start && stop && !start(&token, &input, NULL) && token);
    ENTRY(GdipCreatePathGradient, 110, (const pointf *, int, int, void **));
    ENTRY(GdipGetPathGradientCenterPoint, 315, (void *, pointf *));
    ENTRY(GdipSetPathGradientSurroundColorsWithCount, 540, (void *, const DWORD *, int *));
    ENTRY(GdipGetPathGradientSurroundColorsWithCount, 326, (void *, DWORD *, int *));
    ENTRY(GdipSetPathGradientFocusScales, 534, (void *, float, float));
    ENTRY(GdipGetPathGradientFocusScales, 317, (void *, float *, float *));
    ENTRY(GdipSetPathGradientLinearBlend, 536, (void *, float, float));
    ENTRY(GdipGetPathGradientBlend, 312, (void *, float *, float *, int));
    ENTRY(GdipTranslatePathGradientTransform, 595, (void *, float, float, int));
    ENTRY(GdipDeleteBrush, 130, (void *));
    const pointf points[] = {{0, 0}, {16, 0}, {16, 16}, {0, 16}};
    pointf center = {0};
    void *brush = NULL;
    CHECK(GdipCreatePathGradient(points, 1, 4, &brush) == 3);
    CHECK(!GdipCreatePathGradient(points, 4, 4, &brush) && brush);
    CHECK(!GdipGetPathGradientCenterPoint(brush, &center) && center.x == 8 && center.y == 8);
    DWORD colors[5] = {0xff0000ff, 0xffff0000, 0, 0, 0xdeadbeef};
    int n = 2;
    CHECK(!GdipSetPathGradientSurroundColorsWithCount(brush, colors, &n) && n == 2);
    CHECK(GdipGetPathGradientSurroundColorsWithCount(brush, colors, &n) == 2 && n == 2);
    n = 5;
    CHECK(!GdipGetPathGradientSurroundColorsWithCount(brush, colors, &n));
    CHECK(n == 2 && colors[3] == 0xffff0000 && colors[4] == 0xdeadbeef);
    float x = 0, y = 0, factors[3] = {0}, positions[3] = {0};
    CHECK(!GdipSetPathGradientFocusScales(brush, 0.125f, 0.75f));
    CHECK(!GdipGetPathGradientFocusScales(brush, &x, &y) && x == 0.125f && y == 0.75f);
    CHECK(!GdipSetPathGradientLinearBlend(brush, 0.25f, 0.5f));
    CHECK(GdipGetPathGradientBlend(brush, factors, positions, 2) == 5);
    CHECK(!GdipGetPathGradientBlend(brush, factors, positions, 3));
    CHECK(factors[1] == 0.5f && positions[1] == 0.25f && positions[2] == 1.0f);
    CHECK(!GdipTranslatePathGradientTransform(brush, 2.0f, 3.0f, 1));
    CHECK(!GdipDeleteBrush(brush));
    stop(token);
    FreeLibrary(gdip);
    puts("PASS gdiplus_path_gradient");
    return 0;
}
