#undef _WIN32_WINNT
#include "check.h"

struct line_points {
    POINT values[6];
    int count;
};

static VOID CALLBACK point_callback(int x, int y, LPARAM param) {
    struct line_points *points = (struct line_points *)param;
    if (points->count < 6) {
        points->values[points->count].x = x;
        points->values[points->count].y = y;
    }
    points->count++;
}

#define RESOLVE(name)                                                             \
    __typeof__(&name) use_##name = (__typeof__(&name))GetProcAddress(gdi, #name); \
    CHECK(use_##name != NULL)

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);
    RESOLVE(CreateCompatibleDC);
    RESOLVE(CreateCompatibleBitmap);
    RESOLVE(DeleteDC);
    RESOLVE(DeleteObject);
    RESOLVE(SelectObject);
    RESOLVE(CreateSolidBrush);
    RESOLVE(CreateRectRgn);
    RESOLVE(FrameRgn);
    RESOLVE(FloodFill);
    RESOLVE(GetPixel);
    RESOLVE(SetMiterLimit);
    RESOLVE(GetMiterLimit);
    RESOLVE(BeginPath);
    RESOLVE(Rectangle);
    RESOLVE(EndPath);
    RESOLVE(GetPath);
    RESOLVE(PathToRegion);
    RESOLVE(PtInRegion);
    RESOLVE(CreatePalette);
    RESOLVE(GetNearestPaletteIndex);
    RESOLVE(GetPaletteEntries);
    RESOLVE(SelectPalette);
    RESOLVE(AngleArc);
    RESOLVE(ArcTo);
    RESOLVE(GetCurrentPositionEx);
    RESOLVE(LineDDA);

    HDC dc = use_CreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    HBITMAP bm = use_CreateCompatibleBitmap(dc, 32, 32);
    CHECK(bm != NULL);
    HGDIOBJ old_bm = use_SelectObject(dc, bm);
    CHECK(old_bm != NULL && old_bm != HGDI_ERROR);
    FLOAT previous = 0.f, current = 0.f;
    CHECK(use_SetMiterLimit(dc, 6.5f, &previous));
    CHECK(previous == 10.f && use_GetMiterLimit(dc, &current) && current == 6.5f);

    const COLORREF ink = RGB(5, 88, 12), inside = RGB(70, 80, 90);
    HRGN r = use_CreateRectRgn(2, 2, 14, 12);
    HBRUSH border = use_CreateSolidBrush(ink), paint = use_CreateSolidBrush(inside);
    CHECK(r && border && paint);
    HGDIOBJ old_brush = use_SelectObject(dc, paint);
    CHECK(old_brush != NULL && old_brush != HGDI_ERROR);
    CHECK(use_FrameRgn(dc, r, border, 2, 1));
    CHECK(use_FloodFill(dc, 6, 5, ink));
    CHECK(use_GetPixel(dc, 3, 5) == ink);
    CHECK(use_GetPixel(dc, 9, 5) == inside);
    CHECK(use_GetPixel(dc, 1, 5) == 0);

    CHECK(use_BeginPath(dc));
    CHECK(use_Rectangle(dc, 3, 4, 15, 16));
    CHECK(use_EndPath(dc));
    CHECK(use_GetPath(dc, NULL, NULL, 0) == 4);
    BYTE types[4] = {0};
    POINT path[4];
    CHECK(use_GetPath(dc, path, types, 3) == -1);
    CHECK(use_GetPath(dc, path, types, 4) == 4);
    CHECK(types[0] == PT_MOVETO && types[3] == (PT_LINETO | PT_CLOSEFIGURE));
    CHECK(path[0].x == 14 && path[0].y == 4);
    HRGN reg = use_PathToRegion(dc);
    CHECK(reg && use_PtInRegion(reg, 5, 6) && !use_PtInRegion(reg, 2, 4));
    CHECK(use_GetPath(dc, NULL, NULL, 0) == -1);

    struct {
        WORD version, size;
        PALETTEENTRY colors[2];
    } pal = {0x300, 2, {{2, 4, 6, 0}, {54, 114, 201, PC_RESERVED}}};
    HPALETTE hp = use_CreatePalette((LOGPALETTE *)&pal);
    CHECK(hp != NULL);
    HPALETTE old_pal = use_SelectPalette(dc, hp, FALSE);
    CHECK(old_pal != NULL);
    CHECK(use_GetNearestPaletteIndex(hp, RGB(56, 117, 198)) == 1);
    PALETTEENTRY entry = {0};
    CHECK(use_GetPaletteEntries(hp, 1, 1, &entry) == 1);
    CHECK(entry.peRed == 54 && entry.peGreen == 114 && entry.peBlue == 201);
    CHECK(use_SelectPalette(dc, old_pal, TRUE) == hp);
    CHECK(use_DeleteObject(hp));

    POINT cur;
    CHECK(use_ArcTo(dc, 2, 2, 18, 18, 18, 10, 10, -30));
    CHECK(use_GetCurrentPositionEx(dc, &cur) && cur.x == 10 && cur.y == 2);
    CHECK(use_AngleArc(dc, 12, 12, 6, 90.f, 90.f));
    CHECK(use_GetCurrentPositionEx(dc, &cur) && cur.x == 6 && cur.y == 12);
    struct line_points points = {0};
    CHECK(use_LineDDA(10, 20, 13, 26, point_callback, (LPARAM)&points));
    CHECK(points.count == 6);
    for (int i = 0; i != 6; ++i) {
        CHECK(points.values[i].x == 10 + i / 2);
        CHECK(points.values[i].y == 20 + i);
    }

    CHECK(use_SelectObject(dc, old_brush) == paint);
    CHECK(use_SelectObject(dc, old_bm) == bm);
    CHECK(use_DeleteObject(bm) && use_DeleteObject(paint) && use_DeleteObject(border));
    CHECK(use_DeleteObject(r) && use_DeleteObject(reg) && use_DeleteDC(dc));
    puts("gdi memory path and callback checks passed");
    puts("PASS gdi_memory");
    return 0;
}
