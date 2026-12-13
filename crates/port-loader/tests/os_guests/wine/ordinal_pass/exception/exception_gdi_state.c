/* Native GDI calls and the public GDI32 APIs must use the same DC state. */
#undef _WIN32_WINNT
#include "check.h"

#define GDI(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(gdi, #fn); CHECK(p##fn)
#define NT(ret, fn, ...) ret (WINAPI *fn)(__VA_ARGS__) = (void *)GetProcAddress(u, "NtGdi" #fn); CHECK(fn)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gdi = LoadLibraryA("gdi32.dll"), u = LoadLibraryA("win32u.dll");
    CHECK(gdi && u);
    GDI(CreateCompatibleDC); GDI(CreateBitmap); GDI(CreatePatternBrush);
    GDI(SelectObject); GDI(DeleteObject); GDI(DeleteDC); GDI(GetColorSpace);
    GDI(SetBkColor); GDI(GetPixel); GDI(CreateFontW); GDI(GetTextExtentPoint32W);
    NT(HDC, GetDCforBitmap, HBITMAP);
    NT(HBITMAP, GetObjectBitmapHandle, HBRUSH, ULONG *);
    NT(ULONG, GetCharSet, HDC);
    NT(BOOL, GetTextExtent, HDC, const WCHAR *, LONG, SIZE *, ULONG);
    NT(ULONG, GetGlyphIndicesWInternal, HDC, const WCHAR *, LONG, USHORT *, ULONG, BOOL);
    NT(ULONG, GetCharacterPlacementW, HDC, const WCHAR *, LONG, LONG, GCP_RESULTSW *, ULONG);
    NT(BOOL, GetETM, HDC, void *);
    NT(BOOL, PolyTextOutW, HDC, const POLYTEXTW *, ULONG, ULONG);
    NT(LONG, DrawEscape, HDC, LONG, LONG, const char *);
    NT(HCOLORSPACE, CreateColorSpace, const void *);
    NT(BOOL, SetColorSpace, HDC, HCOLORSPACE);
    NT(BOOL, DeleteColorSpace, HCOLORSPACE);
    NT(BOOL, GetFontResourceInfoInternalW, const WCHAR *, ULONG, ULONG, ULONG, ULONG *, BYTE *, ULONG);
    NT(HANDLE, CreateServerMetaFile, ULONG, ULONG, const BYTE *, ULONG, ULONG, ULONG);
    NT(ULONG, GetServerMetaFileBits, HANDLE, ULONG, BYTE *, ULONG *, ULONG *, ULONG *, ULONG *);

    HDC dc = pCreateCompatibleDC(NULL);
    HBITMAP bm = pCreateBitmap(8, 8, 1, 32, NULL);
    HBRUSH brush = pCreatePatternBrush(bm);
    CHECK(dc && bm && brush && !GetDCforBitmap(bm));
    HGDIOBJ old = pSelectObject(dc, bm);
    CHECK(old && GetDCforBitmap(bm) == dc);
    ULONG usage = 123;
    CHECK(!GetObjectBitmapHandle((HBRUSH)bm, &usage) && usage == 123);
    CHECK(GetObjectBitmapHandle(brush, &usage) == bm && usage == DIB_RGB_COLORS);
    POLYTEXTW r = { 0 };
    r.uiFlags = ETO_OPAQUE;
    r.rcl = (RECT){ 1, 2, 4, 6 };
    pSetBkColor(dc, 0x2468ac);
    CHECK(!PolyTextOutW(dc, &r, ~0u, 0));
    CHECK(PolyTextOutW(dc, &r, 1, 0));
    CHECK(pGetPixel(dc, 1, 2) == 0x2468ac && pGetPixel(dc, 4, 6) != 0x2468ac);
    CHECK(!DrawEscape(dc, 0, -1, NULL));
    CHECK(pSelectObject(dc, old) == bm && !GetDCforBitmap(bm));
    CHECK(pDeleteObject(bm) && !GetObjectBitmapHandle(brush, &usage));
    CHECK(pDeleteObject(brush));

    HFONT font = pCreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, RUSSIAN_CHARSET, 0, 0, 0, 0, L"Arial");
    old = pSelectObject(dc, font);
    CHECK(font && old && GetCharSet(dc) == ((RUSSIAN_CHARSET << 16) | 1251));
    SIZE public_size, size = { 7, 9 };
    CHECK(!GetTextExtent(dc, L"AB", -1, &size, 0) && size.cx == 7 && size.cy == 9);
    CHECK(pGetTextExtentPoint32W(dc, L"AB", 2, &public_size));
    CHECK(GetTextExtent(dc, L"AB", 2, &size, 0));
    CHECK(size.cx > 0 && size.cx == public_size.cx && size.cy == public_size.cy);
    USHORT glyphs[3] = { 98, 99, 100 };
    CHECK(GetGlyphIndicesWInternal(dc, L"AB", 2, glyphs, 0, TRUE) == GDI_ERROR);
    CHECK(glyphs[0] == 98 && glyphs[1] == 99);
    CHECK(GetGlyphIndicesWInternal(dc, L"AB", 2, glyphs, 0, FALSE) == 2);
    CHECK(glyphs[0] != glyphs[1] && glyphs[2] == 100);
    CHECK(GetTextExtent(dc, glyphs, 2, &size, 1) && size.cx > 0);
    CHECK(GetCharacterPlacementW(dc, L"AB", 2, 0, NULL, 0));
    BYTE metrics[54] = { 0x5c };
    metrics[53] = 0x5d;
    CHECK(GetETM(dc, metrics + 1) && metrics[1] == 52 && !metrics[2]);
    CHECK(metrics[0] == 0x5c && metrics[53] == 0x5d);
    CHECK(pSelectObject(dc, old) == font && pDeleteObject(font));

    HCOLORSPACE stock = pGetColorSpace(dc);
    struct { LOGCOLORSPACEW space; DWORD flags; } ext = { 0 };
    ext.space.lcsSignature = 0x50534f43;
    ext.space.lcsVersion = 0x400;
    ext.space.lcsSize = sizeof ext.space;
    ext.space.lcsCSType = LCS_sRGB;
    ext.space.lcsIntent = LCS_GM_IMAGES;
    HCOLORSPACE space = CreateColorSpace(&ext);
    CHECK(stock && space && SetColorSpace(dc, space) == TRUE);
    CHECK(pGetColorSpace(dc) == space && !DeleteColorSpace(space));
    CHECK(SetColorSpace(dc, stock) == TRUE && DeleteColorSpace(space));
    BYTE info[4] = { 0xea };
    ULONG count = sizeof info;
    CHECK(!GetFontResourceInfoInternalW(L"ab", 2, 1, sizeof info, &count, info, 0));
    CHECK(info[0] == 0xea && count == sizeof info);
    HANDLE meta = CreateServerMetaFile(0x5f50464d, 4, info, 8, 11, 12);
    CHECK(meta && GetServerMetaFileBits(meta, 0, NULL, NULL, NULL, NULL, NULL) == 4);
    ULONG type = 99, mode = 0, x = 0, y = 0;
    info[0] = 6;
    CHECK(!GetServerMetaFileBits(meta, 3, info, &type, &mode, &x, &y));
    CHECK(type == 99 && info[0] == 6);
    CHECK(GetServerMetaFileBits(meta, 4, info, &type, &mode, &x, &y) == 4);
    CHECK(type == 0x5f50464d && info[0] == 0xea && mode == 8 && x == 11 && y == 12);
    CHECK(pDeleteObject(meta));
    CHECK(pDeleteDC(dc) && !GetCharSet(dc));
    puts("PASS exception_gdi_state");
    return 0;
}
