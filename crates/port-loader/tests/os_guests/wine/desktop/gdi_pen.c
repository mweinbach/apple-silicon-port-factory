#undef _WIN32_WINNT
#include "check.h"
#define RESOLVE(name)                                                             \
    __typeof__(&name) use_##name = (__typeof__(&name))GetProcAddress(gdi, #name); \
    CHECK(use_##name != NULL)

struct enum_state {
    unsigned count;
    BOOL fail;
};

static int CALLBACK brushes(LPVOID ptr, LPARAM data) {
    struct enum_state *state = (struct enum_state *)data;
    const LOGBRUSH *lb = ptr;
    if (state->count < 16)
        state->fail |= lb->lbStyle != BS_SOLID || lb->lbHatch != 0;
    else
        state->fail |= lb->lbStyle != BS_HATCHED || lb->lbHatch != state->count - 16;
    state->count++;
    return -13;
}
static int CALLBACK pens(LPVOID ptr, LPARAM data) {
    struct enum_state *state = (struct enum_state *)data;
    const LOGPEN *pen = ptr;
    state->fail |= pen->lopnStyle != PS_SOLID || pen->lopnWidth.x != 1;
    state->count++;
    return state->count < 3;
}

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);
    RESOLVE(CreateICA);
    RESOLVE(GetObjectType);
    RESOLVE(CreateCompatibleDC);
    RESOLVE(CreateCompatibleBitmap);
    RESOLVE(ExtCreatePen);
    RESOLVE(EnumObjects);
    RESOLVE(GetObjectW);
    RESOLVE(SelectObject);
    RESOLVE(BeginPath);
    RESOLVE(MoveToEx);
    RESOLVE(LineTo);
    RESOLVE(EndPath);
    RESOLVE(WidenPath);
    RESOLVE(PathToRegion);
    RESOLVE(GetRgnBox);
    RESOLVE(GetPixel);
    RESOLVE(DeleteObject);
    RESOLVE(DeleteDC);
    HDC display = use_CreateICA("DISPLAY", NULL, NULL, NULL);
    CHECK(display && use_GetObjectType(display) == OBJ_DC);
    HDC dc = use_CreateCompatibleDC(display);
    CHECK(dc && use_GetObjectType(dc) == OBJ_MEMDC);
    CHECK(use_DeleteDC(display));
    HBITMAP bitmap = use_CreateCompatibleBitmap(dc, 32, 16);
    HGDIOBJ old_bitmap = use_SelectObject(dc, bitmap);
    CHECK(old_bitmap && old_bitmap != HGDI_ERROR);
    struct enum_state state = {0};
    CHECK(use_EnumObjects(dc, OBJ_BRUSH, brushes, (LPARAM)&state) == -13);
    CHECK(state.count == 22 && !state.fail);
    state.count = 0;
    CHECK(use_EnumObjects(dc, OBJ_PEN, pens, (LPARAM)&state) == 0);
    CHECK(state.count == 3 && !state.fail);

    LOGBRUSH brush = {BS_SOLID, 0x123456, 0};
    DWORD style = PS_GEOMETRIC | PS_ENDCAP_FLAT;
    HPEN geometric = use_ExtCreatePen(style, 4, &brush, 0, NULL);
    CHECK(geometric && use_GetObjectType(geometric) == OBJ_EXTPEN);
    CHECK(!use_ExtCreatePen(PS_SOLID, 4, &brush, 0, NULL));
    CHECK(use_GetObjectW(geometric, 0, NULL) == 28);
    EXTLOGPEN descriptor;
    CHECK(use_GetObjectW(geometric, 27, &descriptor) == 0);
    CHECK(use_GetObjectW(geometric, sizeof(descriptor), &descriptor) == 28);
    CHECK(descriptor.elpPenStyle == style && descriptor.elpWidth == 4 && descriptor.elpColor == 0x123456);
    HGDIOBJ old_pen = use_SelectObject(dc, geometric);
    CHECK(old_pen && old_pen != HGDI_ERROR);
    CHECK(use_MoveToEx(dc, 4, 8, NULL) && use_LineTo(dc, 17, 8));
    CHECK(use_GetPixel(dc, 4, 6) == 0x123456);
    CHECK(use_GetPixel(dc, 16, 9) == 0x123456);
    CHECK(use_GetPixel(dc, 17, 9) == 0);
    CHECK(use_GetPixel(dc, 4, 10) == 0);
    CHECK(use_BeginPath(dc));
    CHECK(use_MoveToEx(dc, 4, 8, NULL) && use_LineTo(dc, 17, 8));
    CHECK(!use_WidenPath(dc));
    CHECK(use_EndPath(dc) && use_WidenPath(dc));
    HRGN outline = use_PathToRegion(dc);
    RECT rect;
    CHECK(outline && use_GetRgnBox(outline, &rect) == SIMPLEREGION);
    CHECK(rect.left == 4 && rect.top == 6 && rect.right == 17 && rect.bottom == 10);
    CHECK(use_DeleteObject(outline));
    CHECK(use_SelectObject(dc, old_pen) == geometric);
    CHECK(use_SelectObject(dc, old_bitmap) == bitmap);
    CHECK(use_DeleteObject(geometric) && use_DeleteObject(bitmap) && use_DeleteDC(dc));
    puts("gdi pen, enumeration, information context and widened outline passed");
    puts("PASS gdi_pen");
    return 0;
}
