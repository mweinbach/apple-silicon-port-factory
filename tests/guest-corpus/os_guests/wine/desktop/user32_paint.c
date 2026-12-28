#undef _WIN32_WINNT
#define UNICODE
#include "check.h"
#include <uxtheme.h>
#define LOAD(m, f)                                                         \
    __typeof__(&f) p##f = (__typeof__(&f))(void *)GetProcAddress((m), #f); \
    CHECK(p##f != NULL)
#define COOKIE ((LPARAM)0x12abcdef76543210ULL)
#define INFO ((WPARAM)0x31415abc77def123ULL)
typedef BOOL(WINAPI *CaptionTempW)(HWND, HDC, const RECT *, HFONT, HICON, LPCWSTR, UINT);
typedef BOOL(WINAPI *CaptionTempA)(HWND, HDC, const RECT *, HFONT, HICON, LPCSTR, UINT);
typedef HRESULT(WINAPI *WindowAttr)(HWND, INT, void *, DWORD);
static __typeof__(&PatBlt) fill;
static __typeof__(&GetCurrentObject) selected;
static __typeof__(&GetObjectW) object;
static int hits;
static BOOL CALLBACK paint(HDC dc, LPARAM data, WPARAM info, int w, int h) {
    if (data != COOKIE || info != INFO || w != 4 || h != 3)
        return FALSE;
    hits++;
    return fill(dc, 0, 0, w, h, BLACKNESS);
}
static BOOL CALLBACK gray(HDC dc, LPARAM data, int count) {
    BITMAP bm;
    if (data != COOKIE || object(selected(dc, OBJ_BITMAP), sizeof(bm), &bm) != sizeof(bm) ||
        bm.bmBitsPixel != 1 || bm.bmWidth != 4 || bm.bmHeight != 4)
        return FALSE;
    hits++;
    return fill(dc, 0, 0, 4, 4, WHITENESS) && count == 3;
}
int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    HMODULE t = LoadLibraryW(L"uxtheme.dll"), n = LoadLibraryW(L"win32u.dll");
    CHECK(u && g && t && n);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateCompatibleBitmap);
    LOAD(g, SelectObject);
    LOAD(g, GetObjectW);
    LOAD(g, GetCurrentObject);
    LOAD(g, GetPixel);
    LOAD(g, GetViewportOrgEx);
    LOAD(g, CreateSolidBrush);
    LOAD(g, GetStockObject);
    LOAD(g, DeleteDC);
    LOAD(g, DeleteObject);
    LOAD(g, PatBlt);
    LOAD(u, DrawCaption);
    LOAD(u, DrawStateA);
    LOAD(u, DrawStateW);
    LOAD(u, GrayStringA);
    LOAD(u, GrayStringW);
    LOAD(u, GetSysColor);
    LOAD(u, CreateWindowExW);
    LOAD(u, DestroyWindow);
    CaptionTempA captionA = (CaptionTempA)(void *)GetProcAddress(u, "DrawCaptionTempA");
    CaptionTempW captionW = (CaptionTempW)(void *)GetProcAddress(u, "DrawCaptionTempW");
    CaptionTempW low = (CaptionTempW)(void *)GetProcAddress(n, "NtUserDrawCaptionTemp");
    WindowAttr setAttr = (WindowAttr)(void *)GetProcAddress(t, "SetWindowThemeAttribute");
    CHECK(captionA && captionW && low && setAttr);
    selected = pGetCurrentObject;
    object = pGetObjectW;
    fill = pPatBlt;
    HDC dc = pCreateCompatibleDC(NULL);
    CHECK(dc);
    HBITMAP bmp = pCreateCompatibleBitmap(dc, 160, 32);
    CHECK(bmp && pSelectObject(dc, bmp));
    HBRUSH brush = pCreateSolidBrush(0x123456);
    CHECK(brush && fill(dc, 0, 0, 160, 32, WHITENESS));
    CHECK(!pDrawStateA(dc, NULL, NULL, 0, 0, 0, 0, 4, 3, DST_COMPLEX));
    CHECK(!pDrawStateW(dc, NULL, paint, COOKIE, INFO, 1, 1, 0, 3, DST_COMPLEX));
    CHECK(pDrawStateA(dc, brush, paint, COOKIE, INFO, 1, 2, 4, 3, DST_COMPLEX));
    CHECK(hits == 1 && pGetPixel(dc, 1, 2) == 0 && pGetPixel(dc, 0, 2) == 0xffffff);
    POINT pt;
    CHECK(pGetViewportOrgEx(dc, &pt) && pt.x == 0 && pt.y == 0);
    CHECK(pDrawStateW(dc, brush, paint, COOKIE, INFO, 8, 3, 4, 3, DSS_MONO | DST_COMPLEX));
    CHECK(hits == 2 && pGetPixel(dc, 9, 4) == 0x123456);
    CHECK(pDrawStateW(dc, brush, paint, COOKIE, INFO, 15, 2, 4, 3, DSS_DISABLED | DST_COMPLEX));
    CHECK(hits == 3 && pGetPixel(dc, 15, 2) == pGetSysColor(COLOR_3DSHADOW));
    CHECK(pGetPixel(dc, 19, 5) == pGetSysColor(COLOR_3DHILIGHT));
    CHECK(pGrayStringA(dc, brush, gray, COOKIE, 3, 2, 9, 4, 4));
    int colored = 0;
    for (int y = 9; y < 13; ++y)
        for (int x = 2; x < 6; ++x)
            colored += (pGetPixel(dc, x, y) == 0x123456);
    CHECK(hits == 4 && colored == 8);
    CHECK(!pGrayStringW(dc, brush, gray, COOKIE, -1, 10, 9, 4, 4));
    CHECK(hits == 5 && pGetPixel(dc, 10, 9) == 0x123456 && pGetPixel(dc, 11, 9) == 0x123456);
    CHECK(pDrawStateW(dc, NULL, NULL, (LPARAM)L"Hello", 0, 32, 2, 0, 0, DST_TEXT));
    CHECK(pDrawStateA(dc, NULL, NULL, (LPARAM) "&W", 0, 72, 1, 0, 0, DST_PREFIXTEXT | DSS_PREFIXONLY));
    CHECK(pGrayStringW(dc, (HBRUSH)pGetStockObject(BLACK_BRUSH), NULL, (LPARAM)L"word", 0, 100, 1, 0, 0));
    HWND hwnd = pCreateWindowExW(0, L"STATIC", L"Title", 0, 0, 0, 160, 32, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(hwnd);
    RECT rect = {2, 2, 158, 30};
    CHECK(pDrawCaption(hwnd, dc, &rect, DC_ACTIVE | DC_GRADIENT));
    CHECK(pGetPixel(dc, 2, 4) == pGetSysColor(COLOR_ACTIVECAPTION));
    CHECK(pGetPixel(dc, 157, 4) == pGetSysColor(COLOR_GRADIENTACTIVECAPTION));
    CHECK(captionA(hwnd, dc, &rect, NULL, NULL, "Sample", DC_TEXT));
    CHECK(captionW(hwnd, dc, &rect, NULL, NULL, L"Sample", DC_TEXT | DC_ACTIVE));
    CHECK(low(hwnd, dc, &rect, NULL, NULL, NULL, DC_TEXT | DC_ICON));
    BOOL (WINAPI *register_lpk)(DWORD) = (void *)GetProcAddress(n, "NtUserRegisterLPK");
    CHECK(register_lpk);
    DWORD masks[] = {0, 1, 0x80000008, 0xfffffff0};
    DWORD digest[4];
    for (int k = 0; k < 4; ++k) {
        CHECK(register_lpk(masks[k]));
        CHECK(low(hwnd, dc, &rect, NULL, NULL, L"\u202eWiZ\u202c", DC_TEXT));
        DWORD hash = 2166136261u;
        for (int y = 2; y < 30; ++y)
            for (int x = 2; x < 64; ++x)
                hash = (hash ^ pGetPixel(dc, x, y)) * 16777619u;
        digest[k] = hash;
    }
    CHECK(register_lpk(0));
    CHECK(digest[0] != digest[1] && digest[1] == digest[2] && digest[3] == digest[0]);
    DWORD flags[2] = {3, 3};
    CHECK(FAILED(setAttr(hwnd, 1, flags, 7)));
    CHECK(setAttr(hwnd, 1, flags, 8) == S_OK);
    CHECK(pDrawCaption(hwnd, dc, &rect, DC_TEXT | DC_ICON));
    CHECK(pGetPixel(dc, 12, 15) == pGetSysColor(COLOR_INACTIVECAPTION));
    CHECK(pDestroyWindow(hwnd));
    CHECK(FAILED(setAttr(hwnd, 1, flags, 8)));
    CHECK(pDeleteObject(brush));
    CHECK(pDeleteDC(dc));
    CHECK(pDeleteObject(bmp));
    puts("PASS user32_paint");
    return 0;
}
