#undef _WIN32_WINNT
#include "check.h"

#define RESOLVE(name)                                                             \
    __typeof__(&name) use_##name = (__typeof__(&name))GetProcAddress(gdi, #name); \
    CHECK(use_##name != NULL)

static BITMAPINFOHEADER bitmap_header(LONG width, LONG height, WORD depth) {
    BITMAPINFOHEADER value = {0};
    value.biSize = sizeof(value);
    value.biWidth = width;
    value.biHeight = height;
    value.biPlanes = 1;
    value.biBitCount = depth;
    return value;
}

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);
    RESOLVE(CreateCompatibleDC);
    RESOLVE(CreateDIBSection);
    RESOLVE(CreateDIBitmap);
    RESOLVE(CreateDIBPatternBrush);
    RESOLVE(CreateDIBPatternBrushPt);
    RESOLVE(CreatePatternBrush);
    RESOLVE(SelectObject);
    RESOLVE(SetDIBitsToDevice);
    RESOLVE(StretchDIBits);
    RESOLVE(GetDIBits);
    RESOLVE(GetObjectW);
    RESOLVE(SetBrushOrgEx);
    RESOLVE(PatBlt);
    RESOLVE(GetPixel);
    RESOLVE(SetPixel);
    RESOLVE(DeleteObject);
    RESOLVE(DeleteDC);

    HDC dc = use_CreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    HANDLE mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 0x10200, NULL);
    CHECK(mapping != NULL);
    BYTE *view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0x10200);
    CHECK(view != NULL);
    BITMAPINFO info = {0};
    info.bmiHeader = bitmap_header(8, -8, 32);
    void *pixels = NULL;
    CHECK(!use_CreateDIBSection(dc, &info, DIB_RGB_COLORS, &pixels, mapping, 3));
    CHECK(pixels == NULL);
    HBITMAP bitmap = use_CreateDIBSection(dc, &info, DIB_RGB_COLORS, &pixels, mapping, 0x1000c);
    CHECK(bitmap && pixels);
    HGDIOBJ original = use_SelectObject(dc, bitmap);
    CHECK(original && original != HGDI_ERROR);
    DIBSECTION ds;
    CHECK(use_GetObjectW(bitmap, sizeof(ds), &ds) == sizeof(ds));
    CHECK(ds.dsBm.bmBits == pixels && ds.dshSection == mapping && ds.dsOffset == 0x1000c);
    CHECK(use_SetPixel(dc, 1, 2, 0x123456) == 0x123456);
    BYTE *shared = view + 0x1000c;
    CHECK(shared[68] == 0x12 && shared[69] == 0x34 && shared[70] == 0x56);
    shared[0] = 12;
    CHECK(use_GetPixel(dc, 0, 0) == RGB(0, 0, 12));
    CHECK(CloseHandle(mapping));

    struct {
        BITMAPINFOHEADER header;
        BYTE rows[16];
    } packed = {0};
    const BYTE source[] = {1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12, 0, 0};
    packed.header = bitmap_header(2, -2, 24);
    memcpy(packed.rows, source, sizeof(source));
    const BITMAPINFO *src = (const BITMAPINFO *)&packed;
    CHECK(use_SetDIBitsToDevice(dc, 0, 0, 2, 2, 0, 0, 0, 2, source, src, 0) == 2);
    CHECK(use_GetPixel(dc, 0, 0) == 0x010203);
    CHECK(use_GetPixel(dc, 1, 1) == 0x0a0b0c);
    CHECK(use_StretchDIBits(dc, 0, 0, 8, 8, 0, 0, 2, 2, source, src, 0, SRCCOPY) == 2);
    CHECK(use_GetPixel(dc, 3, 3) == 0x010203);
    CHECK(use_GetPixel(dc, 5, 3) == 0x040506);
    CHECK(use_GetPixel(dc, 2, 7) == 0x070809);
    CHECK(use_GetPixel(dc, 7, 7) == 0x0a0b0c);
    HBITMAP b = use_CreateDIBitmap(dc, &packed.header, CBM_INIT, source, src, DIB_RGB_COLORS);
    CHECK(b != NULL);
    BITMAPINFO query = {0};
    query.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    CHECK(use_GetDIBits(dc, b, 0, 0, NULL, &query, DIB_RGB_COLORS) == 2);
    CHECK(query.bmiHeader.biWidth == 2 && query.bmiHeader.biHeight == 2);
    HBRUSH direct = use_CreatePatternBrush(b);
    CHECK(direct && use_DeleteObject(b));
    HBRUSH ptr = use_CreateDIBPatternBrushPt(&packed, DIB_RGB_COLORS);
    CHECK(ptr);
    HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, sizeof(packed));
    CHECK(memory);
    BYTE *data = GlobalLock(memory);
    CHECK(data);
    memcpy(data, &packed, sizeof(packed));
    GlobalUnlock(memory);
    HBRUSH movable = use_CreateDIBPatternBrush(memory, DIB_RGB_COLORS);
    CHECK(movable && !GlobalFree(memory));
    memset(&packed, 0, sizeof(packed));

    HBRUSH brushes[] = {direct, ptr, movable};
    for (size_t i = 0; i < sizeof(brushes) / sizeof(brushes[0]); ++i) {
        HGDIOBJ selected = use_SelectObject(dc, brushes[i]);
        CHECK(selected != NULL && selected != HGDI_ERROR);
        CHECK(use_SetBrushOrgEx(dc, 1, 1, NULL));
        CHECK(use_PatBlt(dc, 0, 0, 8, 8, PATCOPY));
        CHECK(use_GetPixel(dc, 0, 0) == 0x0a0b0c);
        CHECK(use_GetPixel(dc, 5, 5) == 0x010203);
        CHECK(use_GetPixel(dc, 4, 5) == 0x040506);
        CHECK(use_GetPixel(dc, 7, 6) == 0x070809);
        CHECK(use_SelectObject(dc, selected) == brushes[i]);
        CHECK(use_DeleteObject(brushes[i]));
    }
    CHECK(use_SelectObject(dc, original) == bitmap);
    CHECK(use_DeleteObject(bitmap));
    CHECK(shared[0] == 10 && shared[1] == 11 && shared[2] == 12);
    CHECK(UnmapViewOfFile(view));
    CHECK(use_DeleteDC(dc));
    puts("gdi dib mapping, transfers and brush snapshots passed");
    puts("PASS gdi_dib");
    return 0;
}
