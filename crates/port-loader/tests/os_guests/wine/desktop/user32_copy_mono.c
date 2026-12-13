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
    LOAD(u, CreateIcon);
    LOAD(u, CreateIconIndirect);
    LOAD(u, GetIconInfo);
    LOAD(u, DestroyIcon);
    LOAD(u, DestroyCursor);
    LOAD(g, CreateBitmap);
    LOAD(g, GetBitmapBits);
    LOAD(g, GetObjectW);
    LOAD(g, DeleteObject);

    DWORD colors[] = {0xff000000u, 0xffffffffu, 0x7fffffffu, 0x80ffffffu};
    BYTE mask[] = {0xf0, 0}, planes[4];
    HICON icon = pCreateIcon(NULL, 4, 1, 1, 32, mask, (const BYTE *)colors);
    CHECK(icon);
    HICON mono = pCopyImage(icon, IMAGE_ICON, 0, 0, LR_COPYRETURNORG | LR_MONOCHROME);
    CHECK(mono && mono != icon);
    ICONINFO info;
    CHECK(pGetIconInfo(mono, &info));
    CHECK(info.fIcon && !info.hbmColor && info.hbmMask);
    CHECK(pGetBitmapBits(info.hbmMask, 4, planes) == 4);
    CHECK(planes[0] == 0x20 && planes[2] == 0x50);
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pCopyImage(mono, IMAGE_ICON, 0, 0, LR_MONOCHROME | LR_COPYRETURNORG | LR_COPYDELETEORG) == mono);
    CHECK(pDestroyIcon(mono));
    CHECK(pGetIconInfo(icon, &info));
    DWORD original[4];
    CHECK(pGetBitmapBits(info.hbmColor, sizeof(original), original) == sizeof(original));
    CHECK(!memcmp(colors, original, sizeof(colors)));
    CHECK(pGetBitmapBits(info.hbmMask, 2, planes) == 2 && planes[0] == mask[0]);
    CHECK(pDeleteObject(info.hbmColor));
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pDestroyIcon(icon));

    DWORD legacy[] = {0, 0xffffff, 0, 0xffffff};
    mask[0] = 0xc0;
    ICONINFO src = {FALSE, 1, 0, NULL, NULL};
    src.hbmColor = pCreateBitmap(4, 1, 1, 32, legacy);
    src.hbmMask = pCreateBitmap(4, 1, 1, 1, mask);
    CHECK(src.hbmColor && src.hbmMask);
    HCURSOR cursor = (HCURSOR)pCreateIconIndirect(&src);
    CHECK(cursor);
    CHECK(pDeleteObject(src.hbmColor));
    CHECK(pDeleteObject(src.hbmMask));
    HCURSOR converted = pCopyImage(cursor, IMAGE_CURSOR, 0, 0, LR_MONOCHROME | LR_COPYDELETEORG);
    CHECK(converted && converted != cursor);
    CHECK(!pGetIconInfo(cursor, &info));
    CHECK(pGetIconInfo(converted, &info) && !info.fIcon && !info.hbmColor && info.hbmMask);
    CHECK(info.xHotspot == 1 && !info.yHotspot);
    CHECK(pGetBitmapBits(info.hbmMask, 4, planes) == 4);
    CHECK(planes[0] == 0xc0 && planes[2] == 0x50);
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pDestroyCursor(converted));

    HICON shared = pLoadImageW(NULL, IDI_QUESTION, IMAGE_ICON, 4, 4, LR_SHARED);
    CHECK(shared);
    HICON fresh = pCopyImage(shared, IMAGE_ICON, 16, 8, LR_COPYFROMRESOURCE | LR_MONOCHROME);
    CHECK(fresh && fresh != shared);
    CHECK(pGetIconInfo(fresh, &info) && info.fIcon && !info.hbmColor && info.hbmMask);
    BITMAP desc;
    CHECK(pGetObjectW(info.hbmMask, sizeof(desc), &desc) == sizeof(desc));
    CHECK(desc.bmWidth == 16 && desc.bmHeight == 16 && desc.bmBitsPixel == 1);
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pDestroyIcon(fresh));
    CHECK(pGetIconInfo(shared, &info) && info.hbmColor);
    CHECK(pDeleteObject(info.hbmMask));
    CHECK(pDeleteObject(info.hbmColor));
    puts("PASS user32_copy_mono");
    return 0;
}
