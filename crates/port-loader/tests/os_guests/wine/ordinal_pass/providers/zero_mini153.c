// Dynamic Win64 guest test for retail-verified setupapi.dll mini-icon exports:
//   pSetupAddMiniIconToList and AddMiniIconToList (Windows 2000 unprefixed alias).
// Exercises positive 16x16 & stretched bitmap registration, immediate caller
// deletion, SetupDiDrawMiniIcon rendering (opaque, DMI_BKCOLOR, DMI_MASK, and
// default centered draw), slot preservation, and negative handle rejections.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type)                                   \
    type p##name = (type)(void *)GetProcAddress((mod), #name);  \
    CHECK(p##name != NULL)

#ifndef DMI_MASK
#define DMI_MASK 0x00000001u
#endif
#ifndef DMI_BKCOLOR
#define DMI_BKCOLOR 0x00000002u
#endif
#ifndef DMI_USERECT
#define DMI_USERECT 0x00000004u
#endif
#ifndef COLOR_WINDOW
#define COLOR_WINDOW 5
#endif
#ifndef COLOR_HIGHLIGHT
#define COLOR_HIGHLIGHT 13
#endif

typedef INT      (WINAPI *AddMiniIconToListFn)(HBITMAP, HBITMAP);
typedef INT      (WINAPI *SetupDiDrawMiniIconFn)(HDC, RECT, INT, DWORD);
typedef HDC      (WINAPI *CreateCompatibleDCFn)(HDC);
typedef HBITMAP  (WINAPI *CreateBitmapFn)(int, int, UINT, UINT, const void *);
typedef HBRUSH   (WINAPI *CreateSolidBrushFn)(COLORREF);
typedef HGDIOBJ  (WINAPI *SelectObjectFn)(HDC, HGDIOBJ);
typedef COLORREF (WINAPI *GetPixelFn)(HDC, int, int);
typedef BOOL     (WINAPI *DeleteObjectFn)(HGDIOBJ);
typedef BOOL     (WINAPI *DeleteDCFn)(HDC);
typedef DWORD    (WINAPI *GetSysColorFn)(int);

_Static_assert(sizeof(HBITMAP) == 8, "Win64 HBITMAP size");
_Static_assert(sizeof(INT) == 4, "Win64 INT size");
_Static_assert(sizeof(RECT) == 16, "Win64 RECT size");

int main(void) {
    HMODULE setupapi = LoadLibraryA("setupapi.dll");
    CHECK(setupapi != NULL);
    BIND(setupapi, pSetupAddMiniIconToList, AddMiniIconToListFn);
    BIND(setupapi, AddMiniIconToList, AddMiniIconToListFn);
    BIND(setupapi, SetupDiDrawMiniIcon, SetupDiDrawMiniIconFn);

    // Probe candidate exports with NULL handles first.
    CHECK(ppSetupAddMiniIconToList(NULL, NULL) == -1);
    CHECK(pAddMiniIconToList(NULL, NULL) == -1);

    HMODULE gdi32 = LoadLibraryA("gdi32.dll");
    CHECK(gdi32 != NULL);
    BIND(gdi32, CreateCompatibleDC, CreateCompatibleDCFn);
    BIND(gdi32, CreateBitmap, CreateBitmapFn);
    BIND(gdi32, CreateSolidBrush, CreateSolidBrushFn);
    BIND(gdi32, SelectObject, SelectObjectFn);
    BIND(gdi32, GetPixel, GetPixelFn);
    BIND(gdi32, DeleteObject, DeleteObjectFn);
    BIND(gdi32, DeleteDC, DeleteDCFn);

    HMODULE user32 = LoadLibraryA("user32.dll");
    CHECK(user32 != NULL);
    BIND(user32, GetSysColor, GetSysColorFn);

    // 1. Positive: 16x16 32-bpp color bitmap (left half RGB(0xE0, 0x20, 0x10)
    //    with alpha=0xFF, right half black) + 16x16 1-bpp mask (left opaque 0,
    //    right transparent 1) via pSetupAddMiniIconToList.
    BYTE color16[16 * 16 * 4];
    memset(color16, 0, sizeof(color16));
    for (int y = 0; y < 16; ++y) {
        for (int x = 0; x < 8; ++x) {
            size_t off = (size_t)(y * 16 + x) * 4u;
            color16[off + 0] = 0x10u; // B
            color16[off + 1] = 0x20u; // G
            color16[off + 2] = 0xE0u; // R
            color16[off + 3] = 0xFFu; // non-zero alpha must not disable mask
        }
    }
    BYTE mask16[16 * 2];
    for (int y = 0; y < 16; ++y) {
        mask16[y * 2 + 0] = 0x00u; // x = 0..7 opaque
        mask16[y * 2 + 1] = 0xFFu; // x = 8..15 transparent
    }

    HBITMAP hbm_color1 = pCreateBitmap(16, 16, 1, 32, color16);
    HBITMAP hbm_mask1 = pCreateBitmap(16, 16, 1, 1, mask16);
    CHECK(hbm_color1 != NULL);
    CHECK(hbm_mask1 != NULL);

    INT idx1 = ppSetupAddMiniIconToList(hbm_color1, hbm_mask1);
    CHECK(idx1 >= 19);

    // Caller retains ownership and can delete both bitmaps right after adding.
    CHECK(pDeleteObject(hbm_color1) == TRUE);
    CHECK(pDeleteObject(hbm_mask1) == TRUE);

    // Verify rendering into a 24x24 guest bitmap DC via SetupDiDrawMiniIcon.
    BYTE surface_bits[24 * 24 * 4];
    memset(surface_bits, 0, sizeof(surface_bits));
    HDC dc = pCreateCompatibleDC(NULL);
    HBITMAP surface = pCreateBitmap(24, 24, 1, 32, surface_bits);
    CHECK(dc != NULL);
    CHECK(surface != NULL);
    HGDIOBJ old_surface = pSelectObject(dc, surface);
    CHECK(old_surface != NULL);

    const COLORREF expected_red = RGB(0xE0, 0x20, 0x10);
    const COLORREF expected_win = (COLORREF)pGetSysColor(COLOR_WINDOW);
    const COLORREF expected_hi = (COLORREF)pGetSysColor(COLOR_HIGHLIGHT);

    RECT rc = { 2, 2, 18, 18 };
    CHECK(pSetupDiDrawMiniIcon(dc, rc, idx1, DMI_USERECT) == 16);
    CHECK(pGetPixel(dc, 0, 0) == 0u);
    CHECK(pGetPixel(dc, 4, 6) == expected_red);
    CHECK(pGetPixel(dc, 14, 6) == expected_win);

    DWORD bk_flags = DMI_USERECT | DMI_BKCOLOR | ((DWORD)COLOR_HIGHLIGHT << 16);
    CHECK(pSetupDiDrawMiniIcon(dc, rc, idx1, bk_flags) == 16);
    CHECK(pGetPixel(dc, 4, 6) == expected_red);
    CHECK(pGetPixel(dc, 14, 6) == expected_hi);

    CHECK(pSetupDiDrawMiniIcon(dc, rc, idx1, DMI_USERECT | DMI_MASK) == 16);
    CHECK(pGetPixel(dc, 4, 6) == RGB(0, 0, 0));
    CHECK(pGetPixel(dc, 14, 6) == RGB(0xFF, 0xFF, 0xFF));

    RECT full_rc = { 0, 0, 24, 24 };
    CHECK(pSetupDiDrawMiniIcon(dc, full_rc, idx1, 0u) == 16);
    CHECK(pGetPixel(dc, 3, 8) == expected_red);
    CHECK(pGetPixel(dc, 12, 8) == expected_win);

    // 2. Positive: non-16x16 inputs (32x32 color + 8x8 mask) stretched via
    //    unprefixed AddMiniIconToList alias.
    BYTE color32[32 * 32 * 4];
    memset(color32, 0, sizeof(color32));
    for (int y = 0; y < 16; ++y) {
        for (int x = 0; x < 32; ++x) {
            size_t off = (size_t)(y * 32 + x) * 4u;
            color32[off + 0] = 0x30u; // B
            color32[off + 1] = 0xC0u; // G
            color32[off + 2] = 0x10u; // R
            color32[off + 3] = 0xFFu;
        }
    }
    BYTE mask8[8 * 2];
    memset(mask8, 0, sizeof(mask8));
    for (int y = 0; y < 4; ++y) {
        mask8[y * 2] = 0x00u; // top half opaque
    }
    for (int y = 4; y < 8; ++y) {
        mask8[y * 2] = 0xFFu; // bottom half transparent
    }

    HBITMAP hbm_big = pCreateBitmap(32, 32, 1, 32, color32);
    HBITMAP hbm_small_mask = pCreateBitmap(8, 8, 1, 1, mask8);
    CHECK(hbm_big != NULL);
    CHECK(hbm_small_mask != NULL);

    INT idx2 = pAddMiniIconToList(hbm_big, hbm_small_mask);
    CHECK(idx2 > idx1);
    CHECK(pDeleteObject(hbm_big) == TRUE);
    CHECK(pDeleteObject(hbm_small_mask) == TRUE);

    RECT rc16 = { 0, 0, 16, 16 };
    CHECK(pSetupDiDrawMiniIcon(dc, rc16, idx2, DMI_USERECT) == 16);
    CHECK(pGetPixel(dc, 8, 2) == RGB(0x10, 0xC0, 0x30));
    CHECK(pGetPixel(dc, 8, 12) == expected_win);

    // Earlier slot remains intact after adding another mini-icon.
    CHECK(pSetupDiDrawMiniIcon(dc, rc16, idx1, DMI_USERECT) == 16);
    CHECK(pGetPixel(dc, 2, 8) == expected_red);

    // 3. Positive: same 1-bpp bitmap for both arguments succeeds cleanly.
    HBITMAP mono = pCreateBitmap(16, 16, 1, 1, mask16);
    CHECK(mono != NULL);
    INT idx3 = ppSetupAddMiniIconToList(mono, mono);
    CHECK(idx3 > idx2);
    CHECK(pDeleteObject(mono) == TRUE);

    // 4. Negative: NULL, bogus, wrong GDI type, selected-in-DC, and deleted handles.
    BYTE color24[16 * 16 * 3];
    memset(color24, 0, sizeof(color24));
    HBITMAP valid_img = pCreateBitmap(16, 16, 1, 24, color24);
    HBITMAP valid_msk = pCreateBitmap(16, 16, 1, 1, mask16);
    HBRUSH brush = pCreateSolidBrush(RGB(0x11, 0x22, 0x33));
    HDC aux_dc = pCreateCompatibleDC(NULL);
    CHECK(valid_img != NULL);
    CHECK(valid_msk != NULL);
    CHECK(brush != NULL);
    CHECK(aux_dc != NULL);

    CHECK(ppSetupAddMiniIconToList(NULL, valid_msk) == -1);
    CHECK(ppSetupAddMiniIconToList(valid_img, NULL) == -1);
    CHECK(pAddMiniIconToList(NULL, valid_msk) == -1);
    CHECK(pAddMiniIconToList(valid_img, NULL) == -1);

    HBITMAP bogus = (HBITMAP)(uintptr_t)0xDEADBEEFu;
    CHECK(ppSetupAddMiniIconToList(bogus, valid_msk) == -1);
    CHECK(ppSetupAddMiniIconToList(valid_img, bogus) == -1);
    CHECK(ppSetupAddMiniIconToList((HBITMAP)brush, valid_msk) == -1);
    CHECK(ppSetupAddMiniIconToList(valid_img, (HBITMAP)brush) == -1);
    CHECK(ppSetupAddMiniIconToList((HBITMAP)aux_dc, valid_msk) == -1);
    CHECK(pAddMiniIconToList(valid_img, (HBITMAP)aux_dc) == -1);

    // Currently selected into another memory DC -> rejected until unselected.
    HGDIOBJ prev_aux = pSelectObject(aux_dc, valid_img);
    CHECK(prev_aux != NULL);
    CHECK(ppSetupAddMiniIconToList(valid_img, valid_msk) == -1);
    CHECK(pAddMiniIconToList(valid_img, valid_msk) == -1);
    CHECK(pSelectObject(aux_dc, prev_aux) == valid_img);

    INT idx4 = pAddMiniIconToList(valid_img, valid_msk);
    CHECK(idx4 > idx3);

    // Deleted handles fail cleanly.
    CHECK(pDeleteObject(valid_img) == TRUE);
    CHECK(ppSetupAddMiniIconToList(valid_img, valid_msk) == -1);
    CHECK(pDeleteObject(valid_msk) == TRUE);
    CHECK(pAddMiniIconToList(valid_img, valid_msk) == -1);

    CHECK(pDeleteObject(brush) == TRUE);
    CHECK(pDeleteDC(aux_dc) == TRUE);
    CHECK(pSelectObject(dc, old_surface) == surface);
    CHECK(pDeleteObject(surface) == TRUE);
    CHECK(pDeleteDC(dc) == TRUE);

    puts("PASS zero_mini153");
    return 0;
}
