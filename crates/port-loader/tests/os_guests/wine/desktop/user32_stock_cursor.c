/* Only run behind the runtime's process-local USER32 virtual desktop. */
#undef _WIN32_WINNT
#define OEMRESOURCE
#include "check.h"
#define USE(module, name)                                                         \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(u && g);
    USE(u, LoadCursorW);
    USE(u, LoadImageA);
    USE(u, GetIconInfo);
    USE(u, CreateCursor);
    USE(u, DestroyCursor);
    USE(u, SetSystemCursor);
    USE(u, SystemParametersInfoW);
    USE(u, GetCursorInfo);
    USE(u, GetCursor);
    USE(g, GetObjectW);
    USE(g, DeleteObject);
    USE(g, GetBitmapBits);
    HCURSOR c = pLoadCursorW(NULL, MAKEINTRESOURCEW(OCR_SIZEWE));
    HCURSOR big = pLoadImageA(NULL, MAKEINTRESOURCEA(OCR_SIZEWE), IMAGE_CURSOR, 48, 48, LR_SHARED);
    CHECK(c && big && c != big);
    ICONINFO ii;
    BITMAP bm;
    CHECK(pGetIconInfo(c, &ii) && !ii.fIcon && ii.hbmMask && ii.hbmColor);
    CHECK(pGetObjectW(ii.hbmColor, sizeof bm, &bm) == sizeof bm && !bm.bmBits && bm.bmBitsPixel == 32);
    CHECK(pDeleteObject(ii.hbmMask) && pDeleteObject(ii.hbmColor));
    BYTE a[4] = {0x80, 0, 0x40, 0}, x[4] = {0x40, 0, 0x80, 0}, bits[8];
    HCURSOR src = pCreateCursor(NULL, 1, 0, 2, 2, a, x);
    CHECK(src && !pSetSystemCursor(c, OCR_SIZEWE) && !pSetSystemCursor(src, 0));
    CHECK(pSetSystemCursor(src, OCR_SIZEWE) && !pDestroyCursor(src));
    CHECK(c == pLoadCursorW(NULL, MAKEINTRESOURCEW(OCR_SIZEWE)));
    CHECK(pGetIconInfo(c, &ii) && !ii.hbmColor && ii.xHotspot == 1 && ii.yHotspot == 0);
    CHECK(pGetBitmapBits(ii.hbmMask, 8, bits) == 8 && !memcmp(bits, a, 4) && !memcmp(bits + 4, x, 4));
    CHECK(pDeleteObject(ii.hbmMask));
    CHECK(pGetIconInfo(big, &ii) && !ii.hbmColor && ii.xHotspot == 24);
    CHECK(pDeleteObject(ii.hbmMask));
    CHECK(pSystemParametersInfoW(SPI_SETCURSORS, 0, NULL, 0));
    CHECK(pGetIconInfo(c, &ii) && ii.hbmColor && ii.xHotspot == 16);
    CHECK(pDeleteObject(ii.hbmMask) && pDeleteObject(ii.hbmColor));
    BYTE cursor[sizeof(CURSORINFO) + 2];
    memset(cursor, 0xab, sizeof cursor);
    CURSORINFO ci = {0};
    CHECK(!pGetCursorInfo((CURSORINFO *)(cursor + 1)));
    ci.cbSize = sizeof ci;
    memcpy(cursor + 1, &ci, sizeof ci);
    CHECK(pGetCursorInfo((CURSORINFO *)(cursor + 1)));
    memcpy(&ci, cursor + 1, sizeof ci);
    CHECK(cursor[0] == 0xab && cursor[sizeof cursor - 1] == 0xab && ci.hCursor == pGetCursor());
    puts("PASS user32_stock_cursor");
    return 0;
}
