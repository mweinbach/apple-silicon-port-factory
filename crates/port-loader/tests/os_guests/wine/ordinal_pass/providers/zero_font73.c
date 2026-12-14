// Verified Win64 dynamic guest test for win32u::font73:
// - win32u!NtGdiEnsureDpiDepDefaultGuiFontForPlateau
// - win32u!NtGdiGetGammaRampCapability
// - win32u!NtGdiSetPrivateDeviceGammaRamp
// - win32u!NtGdiGetAppliedDeviceGammaRamp
// - win32u!NtGdiConvertMetafileRect
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef GR_GDIOBJECTS
#define GR_GDIOBJECTS 0u
#endif
#ifndef DEFAULT_GUI_FONT
#define DEFAULT_GUI_FONT 17
#endif
#ifndef OBJ_FONT
#define OBJ_FONT 6u
#endif
#ifndef MM_TEXT
#define MM_TEXT 1
#endif
#ifndef MM_ANISOTROPIC
#define MM_ANISOTROPIC 8
#endif
#ifndef GM_ADVANCED
#define GM_ADVANCED 2
#endif
#ifndef ERROR_CANTWRITE
#define ERROR_CANTWRITE 1013u
#endif

typedef INT    (WINAPI *EnsurePlateauFontFn)(INT);
typedef BOOL   (WINAPI *GetGammaCapFn)(HDC);
typedef BOOL   (WINAPI *SetPrivateGammaFn)(HDC, const WORD *, BOOL);
typedef BOOL   (WINAPI *GetAppliedGammaFn)(HDC, WORD *);
typedef INT    (WINAPI *ConvertMetafileRectFn)(HDC, RECT *);

typedef HDC     (WINAPI *CreateDcWFn)(LPCWSTR, LPCWSTR, LPCWSTR, const void *);
typedef HDC     (WINAPI *CreateCompatDcFn)(HDC);
typedef BOOL    (WINAPI *DeleteDcFn)(HDC);
typedef HGDIOBJ (WINAPI *GetStockObjFn)(INT);
typedef DWORD   (WINAPI *GetObjTypeFn)(HGDIOBJ);
typedef INT     (WINAPI *GetObjWFn)(HGDIOBJ, INT, LPVOID);
typedef BOOL    (WINAPI *DeleteObjFn)(HGDIOBJ);
typedef BOOL    (WINAPI *SetDevGammaFn)(HDC, const void *);
typedef INT     (WINAPI *SetMapModeFn)(HDC, INT);
typedef BOOL    (WINAPI *SetWinExtExFn)(HDC, INT, INT, SIZE *);
typedef BOOL    (WINAPI *SetVportExtExFn)(HDC, INT, INT, SIZE *);
typedef INT     (WINAPI *SetGfxModeFn)(HDC, INT);
typedef BOOL    (WINAPI *SetWorldXformFn)(HDC, const XFORM *);

typedef HDC     (WINAPI *GetDcFn)(HWND);
typedef INT     (WINAPI *ReleaseDcFn)(HWND, HDC);
typedef DWORD   (WINAPI *GetGuiResFn)(HANDLE, DWORD);
typedef UINT    (WINAPI *GetDpiForSysFn)(void);
typedef void *  (WINAPI *SetThreadDpiCtxFn)(void *);

static void fill_identity_ramp(WORD ramp[768]) {
    for (int ch = 0; ch < 3; ch++) {
        for (int i = 0; i < 256; i++) {
            ramp[ch * 256 + i] = (WORD)(i << 8);
        }
    }
}

static int test_plateau_default_gui_font(HMODULE win32u, HMODULE gdi32, HMODULE user32) {
    BIND(win32u, NtGdiEnsureDpiDepDefaultGuiFontForPlateau, EnsurePlateauFontFn);
    BIND(gdi32, GetStockObject, GetStockObjFn);
    BIND(gdi32, GetObjectType, GetObjTypeFn);
    BIND(gdi32, GetObjectW, GetObjWFn);
    BIND(gdi32, DeleteObject, DeleteObjFn);
    BIND(user32, GetGuiResources, GetGuiResFn);
    BIND(user32, GetDpiForSystem, GetDpiForSysFn);
    BIND(user32, SetThreadDpiAwarenessContext, SetThreadDpiCtxFn);

    HANDLE self = GetCurrentProcess();
    UINT sys_dpi = GetDpiForSystem();
    INT fresh_plateau = (sys_dpi == 264u) ? 288 : 264;
    INT second_plateau = (sys_dpi == 312u) ? 336 : 312;

    DWORD gdi_before = GetGuiResources(self, GR_GDIOBJECTS);

    // Invalid and 96-DPI inputs return 0, preserve LastError, and allocate no GDI font.
    const INT invalid_dpis[] = { 0, -24, 72, 96, 100, 121, 143, 481, 504 };
    SetLastError(0x13572468u);
    for (size_t i = 0; i < sizeof(invalid_dpis) / sizeof(invalid_dpis[0]); i++) {
        CHECK(NtGdiEnsureDpiDepDefaultGuiFontForPlateau(invalid_dpis[i]) == 0);
        CHECK(GetLastError() == 0x13572468u);
    }
    CHECK(GetGuiResources(self, GR_GDIOBJECTS) == gdi_before);

    // First call on a fresh valid plateau allocates exactly 1 live HFONT; repeat is idempotent.
    SetLastError(0x13572468u);
    CHECK(NtGdiEnsureDpiDepDefaultGuiFontForPlateau(fresh_plateau) == 0);
    CHECK(GetLastError() == 0x13572468u);
    DWORD gdi_after_one = GetGuiResources(self, GR_GDIOBJECTS);
    CHECK(gdi_after_one == gdi_before + 1u);

    SetLastError(0x13572468u);
    CHECK(NtGdiEnsureDpiDepDefaultGuiFontForPlateau(fresh_plateau) == 0);
    CHECK(GetLastError() == 0x13572468u);
    CHECK(GetGuiResources(self, GR_GDIOBJECTS) == gdi_after_one);

    // Second distinct valid plateau allocates its own cached HFONT.
    CHECK(NtGdiEnsureDpiDepDefaultGuiFontForPlateau(second_plateau) == 0);
    CHECK(GetGuiResources(self, GR_GDIOBJECTS) == gdi_after_one + 1u);
    CHECK(NtGdiEnsureDpiDepDefaultGuiFontForPlateau(second_plateau) == 0);
    CHECK(GetGuiResources(self, GR_GDIOBJECTS) == gdi_after_one + 1u);

    // Exercise GetStockObject(DEFAULT_GUI_FONT) across UNAWARE (-1) and SYSTEM_AWARE (-2).
    void *saved_ctx = SetThreadDpiAwarenessContext((void *)(intptr_t)-1);
    CHECK(saved_ctx != NULL);
    HGDIOBJ unaware_font = GetStockObject(DEFAULT_GUI_FONT);
    CHECK(unaware_font != NULL);
    CHECK(GetObjectType(unaware_font) == OBJ_FONT);

    CHECK(SetThreadDpiAwarenessContext((void *)(intptr_t)-2) != NULL);
    HGDIOBJ aware_font = GetStockObject(DEFAULT_GUI_FONT);
    CHECK(aware_font != NULL);
    CHECK(GetObjectType(aware_font) == OBJ_FONT);
    if (sys_dpi >= 120u && sys_dpi <= 480u && (sys_dpi % 24u) == 0u) {
        CHECK(aware_font != unaware_font);
        LOGFONTW lf;
        memset(&lf, 0, sizeof(lf));
        CHECK(GetObjectW(aware_font, (INT)sizeof(lf), &lf) == (INT)sizeof(lf));
        CHECK(lf.lfHeight == -((8 * (INT)sys_dpi + 36) / 72));
        CHECK(lf.lfWeight == 400);
        // Cached plateau stock font survives DeleteObject like a stock handle.
        CHECK(DeleteObject(aware_font) == TRUE);
        CHECK(GetObjectType(aware_font) == OBJ_FONT);
    }

    CHECK(SetThreadDpiAwarenessContext(saved_ctx) != NULL);
    return 0;
}

static int test_gamma_ramps(HMODULE win32u, HMODULE gdi32, HMODULE user32) {
    BIND(win32u, NtGdiGetGammaRampCapability, GetGammaCapFn);
    BIND(win32u, NtGdiSetPrivateDeviceGammaRamp, SetPrivateGammaFn);
    BIND(win32u, NtGdiGetAppliedDeviceGammaRamp, GetAppliedGammaFn);
    BIND(gdi32, CreateDCW, CreateDcWFn);
    BIND(gdi32, CreateCompatibleDC, CreateCompatDcFn);
    BIND(gdi32, DeleteDC, DeleteDcFn);
    BIND(gdi32, GetStockObject, GetStockObjFn);
    BIND(gdi32, SetDeviceGammaRamp, SetDevGammaFn);
    BIND(user32, GetDC, GetDcFn);
    BIND(user32, ReleaseDC, ReleaseDcFn);

    HDC disp_dc = CreateDCW(L"DISPLAY", NULL, NULL, NULL);
    CHECK(disp_dc != NULL);
    HDC mem_dc = CreateCompatibleDC(NULL);
    CHECK(mem_dc != NULL);
    HDC screen_dc = GetDC(NULL);
    CHECK(screen_dc != NULL);
    HGDIOBJ stock_font = GetStockObject(DEFAULT_GUI_FONT);
    CHECK(stock_font != NULL);

    // NtGdiGetGammaRampCapability: negative and positive checks preserve LastError.
    SetLastError(0x24681357u);
    CHECK(NtGdiGetGammaRampCapability(NULL) == FALSE);
    CHECK(NtGdiGetGammaRampCapability((HDC)(uintptr_t)0xDEADBEEFULL) == FALSE);
    CHECK(NtGdiGetGammaRampCapability((HDC)stock_font) == FALSE);
    CHECK(NtGdiGetGammaRampCapability(mem_dc) == FALSE);
    CHECK(NtGdiGetGammaRampCapability(disp_dc) == TRUE);
    CHECK(NtGdiGetGammaRampCapability(screen_dc) == TRUE);
    CHECK(GetLastError() == 0x24681357u);
    CHECK(ReleaseDC(NULL, screen_dc) == 1);

    // Negative parameter checks for NtGdiGetAppliedDeviceGammaRamp.
    WORD out[768];
    memset(out, 0, sizeof(out));
    SetLastError(0);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(NULL, out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(mem_dc, out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, (WORD *)(uintptr_t)1) == FALSE);
    CHECK(GetLastError() == ERROR_CANTWRITE);

    // Negative checks for NtGdiSetPrivateDeviceGammaRamp preserve LastError.
    WORD identity[768];
    fill_identity_ramp(identity);
    SetLastError(0x55AA3311u);
    CHECK(NtGdiSetPrivateDeviceGammaRamp(disp_dc, NULL, TRUE) == FALSE);
    CHECK(NtGdiSetPrivateDeviceGammaRamp(disp_dc, (const WORD *)(uintptr_t)1, TRUE) == FALSE);
    CHECK(NtGdiSetPrivateDeviceGammaRamp(NULL, identity, TRUE) == FALSE);
    CHECK(NtGdiSetPrivateDeviceGammaRamp(mem_dc, identity, TRUE) == FALSE);
    CHECK(GetLastError() == 0x55AA3311u);

    // Default applied ramp is exact identity.
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, out) == TRUE);
    CHECK(GetLastError() == 0x55AA3311u);
    CHECK(memcmp(out, identity, sizeof(identity)) == 0);

    // Public monotonic ramp via SetDeviceGammaRamp is visible through NtGdiGetAppliedDeviceGammaRamp.
    WORD pub_ramp[768];
    for (int ch = 0; ch < 3; ch++) {
        for (int i = 0; i < 256; i++) {
            pub_ramp[ch * 256 + i] = (WORD)((i / 2) << 8);
        }
    }
    CHECK(SetDeviceGammaRamp(disp_dc, pub_ramp) == TRUE);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, out) == TRUE);
    CHECK(memcmp(out, pub_ramp, sizeof(pub_ramp)) == 0);

    // Out-of-range private ramp rejected when check_range == TRUE, leaving applied ramp intact.
    WORD bad_priv[768];
    memcpy(bad_priv, identity, sizeof(identity));
    bad_priv[0] = 0x8001u;
    CHECK(NtGdiSetPrivateDeviceGammaRamp(disp_dc, bad_priv, TRUE) == FALSE);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, out) == TRUE);
    CHECK(memcmp(out, pub_ramp, sizeof(pub_ramp)) == 0);

    // Valid in-range private ramp through unaligned buffers composes as priv[c][pub[c][i] >> 8].
    WORD priv_ramp[768];
    for (int ch = 0; ch < 3; ch++) {
        uint32_t offset = (uint32_t)(ch + 1) * 0x0400u;
        for (int i = 0; i < 256; i++) {
            uint32_t v = ((uint32_t)i << 8) + offset;
            if (v > 0xFFFFu) v = 0xFFFFu;
            priv_ramp[ch * 256 + i] = (WORD)v;
        }
    }
    BYTE *unaligned_in = (BYTE *)malloc(1536 + 2);
    BYTE *unaligned_out = (BYTE *)malloc(1536 + 2);
    CHECK(unaligned_in && unaligned_out);
    unaligned_in[0] = 0xA5;
    unaligned_in[1537] = 0xA5;
    memcpy(unaligned_in + 1, priv_ramp, 1536);
    memset(unaligned_out, 0x5A, 1536 + 2);

    CHECK(NtGdiSetPrivateDeviceGammaRamp(disp_dc, (const WORD *)(unaligned_in + 1), TRUE) == TRUE);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, (WORD *)(unaligned_out + 1)) == TRUE);
    CHECK(unaligned_out[0] == 0x5A && unaligned_out[1537] == 0x5A);
    memcpy(out, unaligned_out + 1, 1536);
    for (int ch = 0; ch < 3; ch++) {
        for (int i = 0; i < 256; i++) {
            int idx = pub_ramp[ch * 256 + i] >> 8;
            CHECK(out[ch * 256 + i] == priv_ramp[ch * 256 + idx]);
        }
    }
    free(unaligned_out);
    free(unaligned_in);

    // check_range == FALSE permits inverted calibration ramp.
    WORD inverted[768];
    for (int ch = 0; ch < 3; ch++) {
        for (int i = 0; i < 256; i++) {
            inverted[ch * 256 + i] = (WORD)(0xFFFFu - (uint32_t)(i << 8));
        }
    }
    CHECK(NtGdiSetPrivateDeviceGammaRamp(disp_dc, inverted, FALSE) == TRUE);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, out) == TRUE);
    for (int ch = 0; ch < 3; ch++) {
        for (int i = 0; i < 256; i++) {
            int idx = pub_ramp[ch * 256 + i] >> 8;
            CHECK(out[ch * 256 + i] == inverted[ch * 256 + idx]);
        }
    }

    // Identity clears private ramp so applied returns to public ramp.
    CHECK(NtGdiSetPrivateDeviceGammaRamp(disp_dc, identity, TRUE) == TRUE);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, out) == TRUE);
    CHECK(memcmp(out, pub_ramp, sizeof(pub_ramp)) == 0);

    // Deleted display DC is retired and rejected by all three syscalls.
    CHECK(NtGdiSetPrivateDeviceGammaRamp(disp_dc, priv_ramp, TRUE) == TRUE);
    CHECK(DeleteDC(disp_dc) == TRUE);
    CHECK(NtGdiGetGammaRampCapability(disp_dc) == FALSE);
    CHECK(NtGdiSetPrivateDeviceGammaRamp(disp_dc, priv_ramp, TRUE) == FALSE);
    SetLastError(0);
    CHECK(NtGdiGetAppliedDeviceGammaRamp(disp_dc, out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(DeleteDC(mem_dc) == TRUE);
    return 0;
}

static int test_convert_metafile_rect(HMODULE win32u, HMODULE gdi32) {
    BIND(win32u, NtGdiConvertMetafileRect, ConvertMetafileRectFn);
    BIND(gdi32, CreateCompatibleDC, CreateCompatDcFn);
    BIND(gdi32, DeleteDC, DeleteDcFn);
    BIND(gdi32, SetMapMode, SetMapModeFn);
    BIND(gdi32, SetWindowExtEx, SetWinExtExFn);
    BIND(gdi32, SetViewportExtEx, SetVportExtExFn);
    BIND(gdi32, SetGraphicsMode, SetGfxModeFn);
    BIND(gdi32, SetWorldTransform, SetWorldXformFn);

    HDC dc = CreateCompatibleDC(NULL);
    CHECK(dc != NULL);

    // Negative checks set ERROR_INVALID_PARAMETER.
    SetLastError(0);
    CHECK(NtGdiConvertMetafileRect(dc, NULL) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(NtGdiConvertMetafileRect(dc, (RECT *)(uintptr_t)1) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    RECT r = { 10, 20, 30, 50 };
    SetLastError(0);
    CHECK(NtGdiConvertMetafileRect(NULL, &r) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(r.right == 30 && r.bottom == 50);

    // MM_TEXT identity: normal, reversed, 1-px, collapsed empty.
    SetLastError(0x76543210u);
    CHECK(NtGdiConvertMetafileRect(dc, &r) == 2);
    CHECK(GetLastError() == 0x76543210u);
    CHECK(r.left == 10 && r.top == 20 && r.right == 29 && r.bottom == 49);

    RECT rev = { 30, 50, 10, 20 };
    CHECK(NtGdiConvertMetafileRect(dc, &rev) == 2);
    CHECK(rev.left == 10 && rev.top == 20 && rev.right == 29 && rev.bottom == 49);

    RECT one_px = { 10, 20, 11, 21 };
    CHECK(NtGdiConvertMetafileRect(dc, &one_px) == 2);
    CHECK(one_px.left == 10 && one_px.top == 20 && one_px.right == 10 && one_px.bottom == 20);

    RECT empty_w = { 10, 20, 10, 50 };
    CHECK(NtGdiConvertMetafileRect(dc, &empty_w) == 1);
    CHECK(empty_w.left == 10 && empty_w.top == 20 && empty_w.right == 9 && empty_w.bottom == 49);

    // Unaligned guest buffer with guard bytes.
    BYTE raw[sizeof(RECT) + 2];
    raw[0] = 0xC3;
    raw[sizeof(RECT) + 1] = 0xC3;
    RECT src = { 10, 20, 30, 50 };
    memcpy(raw + 1, &src, sizeof(RECT));
    CHECK(NtGdiConvertMetafileRect(dc, (RECT *)(raw + 1)) == 2);
    CHECK(raw[0] == 0xC3 && raw[sizeof(RECT) + 1] == 0xC3);
    RECT dst;
    memcpy(&dst, raw + 1, sizeof(RECT));
    CHECK(dst.left == 10 && dst.top == 20 && dst.right == 29 && dst.bottom == 49);

    // MM_ANISOTROPIC 1:2 scale (2 logical units = 1 device pixel).
    CHECK(SetMapMode(dc, MM_ANISOTROPIC) != 0);
    CHECK(SetWindowExtEx(dc, 2, 2, NULL) == TRUE);
    CHECK(SetViewportExtEx(dc, 1, 1, NULL) == TRUE);

    RECT scaled = { 10, 20, 30, 50 };
    CHECK(NtGdiConvertMetafileRect(dc, &scaled) == 2);
    CHECK(scaled.left == 10 && scaled.top == 20 && scaled.right == 28 && scaled.bottom == 48);

    RECT sub_px = { 10, 20, 11, 50 };
    CHECK(NtGdiConvertMetafileRect(dc, &sub_px) == 1);

    // GM_ADVANCED world transform (0.5x scale + offset).
    CHECK(SetMapMode(dc, MM_TEXT) != 0);
    CHECK(SetGraphicsMode(dc, GM_ADVANCED) != 0);
    XFORM xf;
    xf.eM11 = 0.5f;
    xf.eM12 = 0.0f;
    xf.eM21 = 0.0f;
    xf.eM22 = 0.5f;
    xf.eDx = 10.0f;
    xf.eDy = 20.0f;
    CHECK(SetWorldTransform(dc, &xf) == TRUE);

    RECT wt_rect = { 0, 0, 20, 40 };
    CHECK(NtGdiConvertMetafileRect(dc, &wt_rect) == 2);
    CHECK(wt_rect.left == 0 && wt_rect.top == 0 && wt_rect.right == 18 && wt_rect.bottom == 38);

    // Deleted DC fails cleanly.
    CHECK(DeleteDC(dc) == TRUE);
    SetLastError(0);
    CHECK(NtGdiConvertMetafileRect(dc, &wt_rect) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE gdi32 = LoadLibraryW(L"gdi32.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(win32u && gdi32 && user32);

    if (test_plateau_default_gui_font(win32u, gdi32, user32) != 0) return 1;
    if (test_gamma_ramps(win32u, gdi32, user32) != 0) return 1;
    if (test_convert_metafile_rect(win32u, gdi32) != 0) return 1;
    puts("PASS zero_font73");
    return 0;
}
