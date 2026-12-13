#undef _WIN32_WINNT
#define UNICODE
#include "check.h"
#define LOAD(m, f)                                                         \
    __typeof__(&f) p##f = (__typeof__(&f))(void *)GetProcAddress((m), #f); \
    CHECK(p##f != NULL)
int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(u && g);
    LOAD(u, CopyImage);
    LOAD(u, LoadImageW);
    LOAD(u, GetIconInfo);
    LOAD(u, DestroyIcon);
    LOAD(u, CreateCursor);
    LOAD(u, DestroyCursor);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateBitmap);
    LOAD(g, GetBitmapBits);
    LOAD(g, GetObjectW);
    LOAD(g, GetObjectType);
    LOAD(g, SelectObject);
    LOAD(g, DeleteDC);
    LOAD(g, DeleteObject);
    DWORD samples[] = {0x80402010, 0x7f304060, 0xaabbccdd, 0x00808080};
    DWORD data[8];
    HBITMAP source = pCreateBitmap(2, 2, 1, 32, samples);
    HDC dc = pCreateCompatibleDC(NULL);
    CHECK(source && dc);
    HGDIOBJ previous = pSelectObject(dc, source);
    CHECK(previous);
    CHECK(pCopyImage(source, IMAGE_BITMAP, 0, 0, LR_COPYRETURNORG | LR_COPYDELETEORG) == source);
    HBITMAP dib = pCopyImage(source, IMAGE_BITMAP, 0, 0, LR_CREATEDIBSECTION | LR_MONOCHROME);
    CHECK(dib && dib != source);
    DIBSECTION desc;
    CHECK(pGetObjectW(dib, sizeof(desc), &desc) == sizeof(desc));
    CHECK(desc.dsBm.bmBits && desc.dsBm.bmBitsPixel == 32 && desc.dsBm.bmWidth == 2 &&
          desc.dsBm.bmHeight == 2);
    CHECK(pGetBitmapBits(dib, sizeof(samples), data) == sizeof(samples));
    CHECK(!memcmp(samples, data, sizeof(samples)));
    CHECK(pSelectObject(dc, previous) == source);
    CHECK(pDeleteDC(dc));
    CHECK(!pCopyImage(source, IMAGE_BITMAP, -1, 2, LR_COPYDELETEORG));
    CHECK(pGetObjectType(source) == OBJ_BITMAP);
    HBITMAP scaled = pCopyImage(source, IMAGE_BITMAP, 4, 0, LR_COPYDELETEORG);
    CHECK(scaled && !pGetObjectType(source));
    CHECK(pGetObjectW(scaled, sizeof(desc), &desc) == sizeof(BITMAP));
    CHECK(!desc.dsBm.bmBits && desc.dsBm.bmWidth == 4 && desc.dsBm.bmHeight == 2);
    CHECK(pGetBitmapBits(scaled, sizeof(data), data) == sizeof(data));
    CHECK(data[0] == samples[0] && data[3] == samples[1] && data[4] == samples[2] && data[7] == samples[3]);
    CHECK(pDeleteObject(scaled));
    CHECK(pDeleteObject(dib));

    BYTE mask[] = {0xc0, 0, 0, 0}, xorbits[] = {0x40, 0, 0x40, 0};
    HCURSOR cur = pCreateCursor(NULL, 1, 1, 2, 2, mask, xorbits);
    CHECK(cur);
    HCURSOR next = pCopyImage(cur, IMAGE_CURSOR, 4, 6, LR_COPYDELETEORG);
    CHECK(next && next != cur);
    ICONINFO info;
    CHECK(!pGetIconInfo(cur, &info));
    CHECK(pGetIconInfo(next, &info) && !info.fIcon && !info.hbmColor && info.hbmMask);
    CHECK(info.xHotspot == 2 && info.yHotspot == 3);
    CHECK(pGetObjectW(info.hbmMask, sizeof(desc), &desc) == sizeof(BITMAP));
    CHECK(desc.dsBm.bmWidth == 4 && desc.dsBm.bmHeight == 12 && desc.dsBm.bmBitsPixel == 1);
    BYTE planes[24];
    CHECK(pGetBitmapBits(info.hbmMask, sizeof(planes), planes) == sizeof(planes));
    for (int row = 0; row < 6; row++) {
        CHECK(planes[row * 2] == (row < 3 ? 0xf0 : 0));
        CHECK(planes[12 + row * 2] == 0x30);
    }
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pDestroyCursor(next));

    HICON shared = pLoadImageW(NULL, IDI_QUESTION, IMAGE_ICON, 4, 4, LR_SHARED);
    CHECK(shared);
    HICON fresh = pCopyImage(shared, IMAGE_ICON, 32, 32, LR_COPYFROMRESOURCE | LR_COPYDELETEORG);
    CHECK(fresh && fresh != shared);
    CHECK(pGetIconInfo(fresh, &info));
    CHECK(info.fIcon && info.xHotspot == 16 && info.yHotspot == 16);
    CHECK(pGetObjectW(info.hbmColor, sizeof(desc), &desc) == sizeof(BITMAP));
    CHECK(!desc.dsBm.bmBits && desc.dsBm.bmWidth == 32 && desc.dsBm.bmBitsPixel == 32);
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pDeleteObject(info.hbmColor));
    CHECK(pDestroyIcon(fresh));
    CHECK(pGetIconInfo(shared, &info));
    CHECK(info.xHotspot == 2 && info.yHotspot == 2);
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pDeleteObject(info.hbmColor));
    puts("PASS user32_copy");
    return 0;
}
