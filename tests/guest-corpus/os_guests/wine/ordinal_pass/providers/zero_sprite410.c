// Verified Win64 dynamic guest test for DirectDraw fullscreen sprite syscalls
// in win32u.dll and live desktop composition via win32u!NtDesktopCaptureBits:
//   - win32u!NtGdiDdCreateFullscreenSprite(HDC, COLORREF, HANDLE *, HDC *) -> NTSTATUS
//   - win32u!NtGdiDdNotifyFullscreenSpriteUpdate(HDC, HANDLE) -> NTSTATUS
//   - win32u!NtGdiDdDestroyFullscreenSprite(HDC, HANDLE) -> NTSTATUS
//
// Retail Win64 ABI evidence (static PE + PDB inspection):
// - win32u.dll (10.0.26100.863): exports NtGdiDdCreateFullscreenSprite (ord 188,
//   RVA 0x47d0), NtGdiDdDestroyFullscreenSprite (ord 380, RVA 0x5fd0),
//   NtGdiDdNotifyFullscreenSpriteUpdate (ord 381, RVA 0x5ff0).
// - win32kfull.sys (10.0.26100.863):
//   - NtGdiDdCreateFullscreenSprite (0x316080) -> APIDCOBJ(hdc) (NULL/invalid ->
//     STATUS_INVALID_PARAMETER 0xC000000D) -> SpDdCreateFullscreenSprite (0x31184c):
//     requires active DWM, creates fullscreen sprite initially hidden
//     (vSpDwmUpdateSpriteVisibility(sprite, FALSE)), fills logical surface with
//     crColorKey & 0x00FFFFFF, configures ULW_COLORKEY (0x20400001) with crColorKey,
//     creates independent memory DC (GreCreateDisplayDC(hdev, 1, 0)) selecting
//     the sprite surface bitmap, and copies out 8-byte HANDLE + HDC under SEH
//     probe (fault -> STATUS_INVALID_PARAMETER 0xC000000D).
//   - NtGdiDdNotifyFullscreenSpriteUpdate (0x316330) -> APIDCOBJ(hdc) (invalid ->
//     0xC000000D) -> SpDdNotifyFullscreenSpriteUpdate (0x311ecc): resolves live
//     sprite via DWMSPRITEREF (missing/stale/DWM inactive -> STATUS_INVALID_HANDLE
//     0xC0000008), sets visibility TRUE, updates dirty region, returns 0.
//   - NtGdiDdDestroyFullscreenSprite (0x3162e0) -> APIDCOBJ(hdc) (invalid ->
//     0xC000000D) -> SpDdDestroyFullscreenSprite (0x311e18): deletes sprite while
//     leaving caller-owned memory DC lifetime independent; invalid/stale sprite
//     returns STATUS_INVALID_PARAMETER (0xC000000D).
// - ddraw.dll (LockPrimaryShadow 0x4e9a4, UnlockPrimaryShadow 0x50fcc,
//   CleanupPrimaryShadowAndSprite 0x47d3c): creates with display DC + COLORREF
//   color key, BitBlts shadow surface into returned sprite DC, calls Notify and
//   Destroy with a live memory DC, and tears down sprite + DC independently.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_INVALID_HANDLE    ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)

#ifndef S_OK
#define S_OK ((HRESULT)0)
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef COLOR_DESKTOP
#define COLOR_DESKTOP 1
#endif
#ifndef SM_CXSCREEN
#define SM_CXSCREEN 0
#endif
#ifndef SM_CYSCREEN
#define SM_CYSCREEN 1
#endif
#ifndef OBJ_DC
#define OBJ_DC 3u
#endif
#ifndef OBJ_BITMAP
#define OBJ_BITMAP 7u
#endif
#ifndef OBJ_MEMDC
#define OBJ_MEMDC 10u
#endif
#ifndef DIB_RGB_COLORS
#define DIB_RGB_COLORS 0u
#endif
#ifndef SRCCOPY
#define SRCCOPY 0x00CC0020u
#endif
#ifndef PATCOPY
#define PATCOPY 0x00F00021u
#endif
#ifndef CLR_INVALID
#define CLR_INVALID 0xFFFFFFFFu
#endif

#define DXGI_FORMAT_B8G8R8A8_UNORM 87u
#define CAP_W                      64u
#define CAP_H                      64u
#define CAP_BYTES                  (CAP_W * CAP_H * 4u)
#define PAGE_STRIDE                0x4000u

typedef NTSTATUS (WINAPI *PFN_NtGdiDdCreateFullscreenSprite)(
    HDC, DWORD, HANDLE *, HDC *);
typedef NTSTATUS (WINAPI *PFN_NtGdiDdNotifyFullscreenSpriteUpdate)(
    HDC, HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtGdiDdDestroyFullscreenSprite)(
    HDC, HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtDesktopCaptureBits)(
    const uint64_t *, int, int, UINT, UINT, UINT, HANDLE, HANDLE);

typedef HRESULT  (WINAPI *PFN_DwmIsCompositionEnabled)(BOOL *);
typedef HDC      (WINAPI *PFN_GetDC)(HWND);
typedef int      (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef DWORD    (WINAPI *PFN_GetSysColor)(int);
typedef int      (WINAPI *PFN_GetSystemMetrics)(int);

typedef HDC      (WINAPI *PFN_CreateCompatibleDC)(HDC);
typedef BOOL     (WINAPI *PFN_DeleteDC)(HDC);
typedef HBITMAP  (WINAPI *PFN_CreateDIBSection)(
    HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ  (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL     (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef BOOL     (WINAPI *PFN_BitBlt)(
    HDC, int, int, int, int, HDC, int, int, DWORD);
typedef COLORREF (WINAPI *PFN_SetPixel)(HDC, int, int, COLORREF);
typedef COLORREF (WINAPI *PFN_GetPixel)(HDC, int, int);
typedef BOOL     (WINAPI *PFN_PatBlt)(HDC, int, int, int, int, DWORD);
typedef HBRUSH   (WINAPI *PFN_CreateSolidBrush)(COLORREF);
typedef DWORD    (WINAPI *PFN_GetObjectType)(HGDIOBJ);
typedef HGDIOBJ  (WINAPI *PFN_GetCurrentObject)(HDC, UINT);
typedef int      (WINAPI *PFN_GetObjectW)(HANDLE, int, LPVOID);

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static uintptr_t rd_ptr(const unsigned char *p, size_t off) {
    uintptr_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_ptr(unsigned char *p, size_t off, uintptr_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static COLORREF pick_distinct_color(
    COLORREF base,
    COLORREF avoid0,
    COLORREF avoid1,
    COLORREF avoid2
) {
    COLORREF c = base & 0x00FFFFFFu;
    while (c == (avoid0 & 0x00FFFFFFu) ||
           c == (avoid1 & 0x00FFFFFFu) ||
           c == (avoid2 & 0x00FFFFFFu)) {
        c = ((c + 0x00132537u) & 0x00FFFFFFu);
    }
    return c;
}

static int bgra_eq_colorref(
    const uint8_t *buf,
    UINT stride_px,
    UINT x,
    UINT y,
    COLORREF cr
) {
    size_t off = ((size_t)y * (size_t)stride_px + (size_t)x) * 4u;
    uint8_t expect_r = (uint8_t)(cr & 0xFFu);
    uint8_t expect_g = (uint8_t)((cr >> 8) & 0xFFu);
    uint8_t expect_b = (uint8_t)((cr >> 16) & 0xFFu);
    return buf[off + 0u] == expect_b &&
           buf[off + 1u] == expect_g &&
           buf[off + 2u] == expect_r &&
           buf[off + 3u] == 0xFFu;
}

static int capture_desktop_bgra(
    PFN_NtDesktopCaptureBits pCapture,
    HANDLE ev,
    HANDLE sec,
    int x,
    int y,
    UINT w,
    UINT h,
    uint8_t *out_buf
) {
    size_t bytes = (size_t)w * (size_t)h * 4u;
    void *wview = MapViewOfFile(sec, FILE_MAP_WRITE, 0, 0, bytes);
    if (!wview) return 0;
    memset(wview, 0x5A, bytes);
    if (!UnmapViewOfFile(wview)) return 0;

    if (!ResetEvent(ev)) return 0;
    if (pCapture(NULL, x, y, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec) != NT_STATUS_SUCCESS) {
        return 0;
    }
    if (WaitForSingleObject(ev, 5000) != WAIT_OBJECT_0) {
        return 0;
    }

    const void *rview = MapViewOfFile(sec, FILE_MAP_READ, 0, 0, bytes);
    if (!rview) return 0;
    memcpy(out_buf, rview, bytes);
    if (!UnmapViewOfFile(rview)) return 0;
    return 1;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE g32  = LoadLibraryA("gdi32.dll");
    HMODULE dwm  = LoadLibraryA("dwmapi.dll");
    CHECK(w32u != NULL && u32 != NULL && g32 != NULL && dwm != NULL);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32) &&
          is_port_builtin(g32) && is_port_builtin(dwm));

    BIND(w32u, NtGdiDdCreateFullscreenSprite, PFN_NtGdiDdCreateFullscreenSprite);
    BIND(w32u, NtGdiDdNotifyFullscreenSpriteUpdate, PFN_NtGdiDdNotifyFullscreenSpriteUpdate);
    BIND(w32u, NtGdiDdDestroyFullscreenSprite, PFN_NtGdiDdDestroyFullscreenSprite);
    BIND(w32u, NtDesktopCaptureBits, PFN_NtDesktopCaptureBits);

    BIND(dwm, DwmIsCompositionEnabled, PFN_DwmIsCompositionEnabled);
    BIND(u32, GetDC, PFN_GetDC);
    BIND(u32, ReleaseDC, PFN_ReleaseDC);
    BIND(u32, GetSysColor, PFN_GetSysColor);
    BIND(u32, GetSystemMetrics, PFN_GetSystemMetrics);

    BIND(g32, CreateCompatibleDC, PFN_CreateCompatibleDC);
    BIND(g32, DeleteDC, PFN_DeleteDC);
    BIND(g32, CreateDIBSection, PFN_CreateDIBSection);
    BIND(g32, SelectObject, PFN_SelectObject);
    BIND(g32, DeleteObject, PFN_DeleteObject);
    BIND(g32, BitBlt, PFN_BitBlt);
    BIND(g32, SetPixel, PFN_SetPixel);
    BIND(g32, GetPixel, PFN_GetPixel);
    BIND(g32, PatBlt, PFN_PatBlt);
    BIND(g32, CreateSolidBrush, PFN_CreateSolidBrush);
    BIND(g32, GetObjectType, PFN_GetObjectType);
    BIND(g32, GetCurrentObject, PFN_GetCurrentObject);
    BIND(g32, GetObjectW, PFN_GetObjectW);

    BOOL dwm_on = FALSE;
    CHECK(pDwmIsCompositionEnabled(&dwm_on) == S_OK && dwm_on != FALSE);

    int scr_w = pGetSystemMetrics(SM_CXSCREEN);
    int scr_h = pGetSystemMetrics(SM_CYSCREEN);
    CHECK(scr_w >= (int)CAP_W && scr_h >= (int)CAP_H);

    COLORREF desk_cr = pGetSysColor(COLOR_DESKTOP) & 0x00FFFFFFu;
    COLORREF cr_key  = pick_distinct_color(RGB(0x12, 0x34, 0x56), desk_cr, 0u, 0u);
    COLORREF cr_pix  = pick_distinct_color(RGB(0xE8, 0x3C, 0x24), desk_cr, cr_key, 0u);
    COLORREF cr_blt  = pick_distinct_color(RGB(0x28, 0xD4, 0x60), desk_cr, cr_key, cr_pix);
    COLORREF cr_upd  = pick_distinct_color(RGB(0x30, 0x70, 0xF0), desk_cr, cr_key, cr_blt);
    COLORREF cr_key2 = pick_distinct_color(RGB(0x64, 0x22, 0x88), desk_cr, cr_pix, cr_upd);

    HANDLE cap_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE cap_sec = CreateFileMappingW(
        INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, CAP_BYTES, NULL);
    CHECK(cap_ev != NULL && cap_sec != NULL);

    uint8_t cap_buf[CAP_BYTES];

    // ------------------------------------------------------------------
    // 1. Guest-owned GetDC(NULL) + baseline NtDesktopCaptureBits
    // ------------------------------------------------------------------
    HDC screen_dc = pGetDC(NULL);
    CHECK(screen_dc != NULL);
    CHECK(pGetObjectType(screen_dc) == OBJ_DC);

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 0u, 0u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 5u, 7u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 16u, 20u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 24u, 28u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 40u, 40u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 63u, 63u, desk_cr));

    // Helper brush and deleted memory DC for invalid-handle checks.
    HBRUSH tmp_brush = pCreateSolidBrush(cr_blt);
    CHECK(tmp_brush != NULL);
    HDC dead_dc = pCreateCompatibleDC(NULL);
    CHECK(dead_dc != NULL && pDeleteDC(dead_dc));
    CHECK(pGetObjectType(dead_dc) == 0u);

    // ------------------------------------------------------------------
    // 2. Invalid DC / bogus handle checks before any live sprite exists
    // ------------------------------------------------------------------
    {
        const HDC bad_dcs[4] = {
            NULL,
            (HDC)(uintptr_t)0xDEADBEEFULL,
            (HDC)tmp_brush,
            dead_dc,
        };
        const HANDLE sent_sp = (HANDLE)(uintptr_t)0x1122334455667788ULL;
        const HDC sent_dc    = (HDC)(uintptr_t)0x8877665544332211ULL;

        for (size_t i = 0; i < 4; ++i) {
            HANDLE h_out = sent_sp;
            HDC dc_out = sent_dc;
            CHECK(pNtGdiDdCreateFullscreenSprite(bad_dcs[i], cr_key, &h_out, &dc_out) ==
                  NT_STATUS_INVALID_PARAMETER);
            CHECK(h_out == sent_sp && dc_out == sent_dc);
            CHECK(pNtGdiDdCreateFullscreenSprite(bad_dcs[i], cr_key, NULL, NULL) ==
                  NT_STATUS_INVALID_PARAMETER);

            CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(bad_dcs[i], NULL) ==
                  NT_STATUS_INVALID_PARAMETER);
            CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(bad_dcs[i], (HANDLE)(uintptr_t)0xBAD0F00DULL) ==
                  NT_STATUS_INVALID_PARAMETER);
            CHECK(pNtGdiDdDestroyFullscreenSprite(bad_dcs[i], NULL) ==
                  NT_STATUS_INVALID_PARAMETER);
            CHECK(pNtGdiDdDestroyFullscreenSprite(bad_dcs[i], (HANDLE)(uintptr_t)0xBAD0F00DULL) ==
                  NT_STATUS_INVALID_PARAMETER);
        }

        const HANDLE bad_sprites[3] = {
            NULL,
            (HANDLE)(uintptr_t)0xBAD0F00DULL,
            cap_ev,
        };
        for (size_t i = 0; i < 3; ++i) {
            CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, bad_sprites[i]) ==
                  NT_STATUS_INVALID_HANDLE);
            CHECK(pNtGdiDdDestroyFullscreenSprite(screen_dc, bad_sprites[i]) ==
                  NT_STATUS_INVALID_PARAMETER);
        }
    }

    // ------------------------------------------------------------------
    // 3. Real sound path: Create (unaligned out ptrs), independent memory
    //    DC color fill, SetPixel + BitBlt, pre-Notify hidden, Notify ->
    //    live NtDesktopCaptureBits BGRA changed pixels + color-key cutout
    // ------------------------------------------------------------------
    HDC src_dc = pCreateCompatibleDC(NULL);
    CHECK(src_dc != NULL);
    BITMAPINFO src_bmi;
    memset(&src_bmi, 0, sizeof(src_bmi));
    src_bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    src_bmi.bmiHeader.biWidth = 16;
    src_bmi.bmiHeader.biHeight = -16;
    src_bmi.bmiHeader.biPlanes = 1;
    src_bmi.bmiHeader.biBitCount = 32;
    void *src_bits = NULL;
    HBITMAP src_dib = pCreateDIBSection(
        src_dc, &src_bmi, DIB_RGB_COLORS, &src_bits, NULL, 0);
    CHECK(src_dib != NULL && src_bits != NULL);
    HGDIOBJ src_old_bm = pSelectObject(src_dc, src_dib);
    HGDIOBJ src_old_br = pSelectObject(src_dc, tmp_brush);
    CHECK(pPatBlt(src_dc, 0, 0, 16, 16, PATCOPY));
    CHECK(pGetPixel(src_dc, 0, 0) == cr_blt);
    CHECK(pGetPixel(src_dc, 15, 15) == cr_blt);

    unsigned char sp_guard[10], dc_guard[10];
    memset(sp_guard, 0xA5, sizeof(sp_guard));
    memset(dc_guard, 0x5A, sizeof(dc_guard));
    wr_ptr(sp_guard, 1, 0x1111111111111111ULL);
    wr_ptr(dc_guard, 1, 0x2222222222222222ULL);

    CHECK(pNtGdiDdCreateFullscreenSprite(
              screen_dc,
              cr_key,
              (HANDLE *)(void *)(sp_guard + 1),
              (HDC *)(void *)(dc_guard + 1)) == NT_STATUS_SUCCESS);
    CHECK(sp_guard[0] == 0xA5 && sp_guard[9] == 0xA5);
    CHECK(dc_guard[0] == 0x5A && dc_guard[9] == 0x5A);

    HANDLE h_sprite = (HANDLE)rd_ptr(sp_guard, 1);
    HDC hdc_sprite  = (HDC)rd_ptr(dc_guard, 1);
    CHECK(h_sprite != NULL);
    CHECK(hdc_sprite != NULL && hdc_sprite != screen_dc);
    CHECK(pGetObjectType(hdc_sprite) == OBJ_MEMDC);
    CHECK(pGetObjectType(screen_dc) == OBJ_DC);

    HGDIOBJ sprite_bm = pGetCurrentObject(hdc_sprite, OBJ_BITMAP);
    CHECK(sprite_bm != NULL && pGetObjectType(sprite_bm) == OBJ_BITMAP);
    BITMAP bm_info;
    memset(&bm_info, 0, sizeof(bm_info));
    CHECK(pGetObjectW(sprite_bm, (int)sizeof(bm_info), &bm_info) == (int)sizeof(bm_info));
    CHECK(bm_info.bmWidth >= scr_w && bm_info.bmHeight >= scr_h);

    // Returned independent memory DC is pre-filled with cr_key (24-bit RGB).
    CHECK(pGetPixel(hdc_sprite, 0, 0) == cr_key);
    CHECK(pGetPixel(hdc_sprite, 5, 7) == cr_key);
    CHECK(pGetPixel(hdc_sprite, 24, 28) == cr_key);
    CHECK(pGetPixel(hdc_sprite, 63, 63) == cr_key);

    // Draw changed pixels via SetPixel and BitBlt (ddraw.dll pattern).
    CHECK(pSetPixel(hdc_sprite, 5, 7, cr_pix) == cr_pix);
    CHECK(pGetPixel(hdc_sprite, 5, 7) == cr_pix);
    CHECK(pBitBlt(hdc_sprite, 16, 20, 16, 16, src_dc, 0, 0, SRCCOPY));
    CHECK(pGetPixel(hdc_sprite, 16, 20) == cr_blt);
    CHECK(pGetPixel(hdc_sprite, 24, 28) == cr_blt);
    CHECK(pGetPixel(hdc_sprite, 31, 35) == cr_blt);
    CHECK(pGetPixel(hdc_sprite, 0, 0) == cr_key);
    CHECK(pGetPixel(hdc_sprite, 48, 48) == cr_key);

    // Before first Notify, SpDdCreateFullscreenSprite keeps visibility FALSE.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 5u, 7u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 24u, 28u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 0u, 0u, desk_cr));

    // Notify reveals sprite; live NtDesktopCaptureBits observes BGRA pixels
    // while cr_key pixels remain transparent over desktop.
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, h_sprite) == NT_STATUS_SUCCESS);
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 5u, 7u, cr_pix));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 16u, 20u, cr_blt));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 24u, 28u, cr_blt));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 31u, 35u, cr_blt));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 0u, 0u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 15u, 20u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 32u, 35u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 48u, 48u, desk_cr));

    // Second update: overwrite (24,28), restore (5,7) to color key, and notify
    // via a live memory DC (mirroring ddraw.dll!UnlockPrimaryShadow).
    CHECK(pSetPixel(hdc_sprite, 24, 28, cr_upd) == cr_upd);
    CHECK(pSetPixel(hdc_sprite, 5, 7, cr_key) == cr_key);
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(src_dc, h_sprite) == NT_STATUS_SUCCESS);
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 24u, 28u, cr_upd));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 5u, 7u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 16u, 20u, cr_blt));

    // ------------------------------------------------------------------
    // 4. Destroy first, then use & DeleteDC independently + stale handle
    // ------------------------------------------------------------------
    CHECK(pNtGdiDdDestroyFullscreenSprite(screen_dc, h_sprite) == NT_STATUS_SUCCESS);

    // Sprite disappears from live desktop capture immediately.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 16u, 20u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 24u, 28u, desk_cr));

    // Stale sprite handle fails with exact retail statuses.
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, h_sprite) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtGdiDdDestroyFullscreenSprite(screen_dc, h_sprite) == NT_STATUS_INVALID_PARAMETER);

    // hdc_sprite remains a live independent memory DC until DeleteDC.
    CHECK(pGetObjectType(hdc_sprite) == OBJ_MEMDC);
    CHECK(pGetPixel(hdc_sprite, 24, 28) == cr_upd);
    CHECK(pSetPixel(hdc_sprite, 10, 10, cr_pix) == cr_pix);
    CHECK(pGetPixel(hdc_sprite, 10, 10) == cr_pix);

    // Mutating the detached DC does not resurrect destroyed sprite pixels.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 10u, 10u, desk_cr));

    CHECK(pDeleteDC(hdc_sprite));
    CHECK(pGetObjectType(hdc_sprite) == 0u);
    CHECK(pGetObjectType(screen_dc) == OBJ_DC);

    // ------------------------------------------------------------------
    // 5. DeleteDC first, then Notify & Destroy independently +
    //    multi-sprite isolation + 24-bit crColorKey high-byte mask
    // ------------------------------------------------------------------
    HANDLE h_sp2 = NULL, h_sp3 = NULL;
    HDC hdc_sp2 = NULL, hdc_sp3 = NULL;
    CHECK(pNtGdiDdCreateFullscreenSprite(
              screen_dc, 0xAA000000u | cr_key2, &h_sp2, &hdc_sp2) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdCreateFullscreenSprite(
              screen_dc, cr_key, &h_sp3, &hdc_sp3) == NT_STATUS_SUCCESS);
    CHECK(h_sp2 != NULL && h_sp3 != NULL && h_sp2 != h_sp3);
    CHECK(hdc_sp2 != NULL && hdc_sp3 != NULL && hdc_sp2 != hdc_sp3);
    CHECK(hdc_sp2 != screen_dc && hdc_sp3 != screen_dc);
    CHECK(pGetObjectType(hdc_sp2) == OBJ_MEMDC && pGetObjectType(hdc_sp3) == OBJ_MEMDC);
    CHECK(pGetPixel(hdc_sp2, 4, 4) == cr_key2);
    CHECK(pGetPixel(hdc_sp3, 4, 4) == cr_key);

    CHECK(pSetPixel(hdc_sp2, 8, 8, cr_pix) == cr_pix);
    CHECK(pSetPixel(hdc_sp3, 40, 40, cr_upd) == cr_upd);
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, h_sp2) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, h_sp3) == NT_STATUS_SUCCESS);

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 8u, 8u, cr_pix));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 40u, 40u, cr_upd));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 4u, 4u, desk_cr));

    // Delete hdc_sp2 BEFORE destroying h_sp2: sprite stays live and visible.
    CHECK(pDeleteDC(hdc_sp2));
    CHECK(pGetObjectType(hdc_sp2) == 0u);
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 8u, 8u, cr_pix));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 40u, 40u, cr_upd));
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, h_sp2) == NT_STATUS_SUCCESS);

    // Passing the now-deleted hdc_sp2 fails without disturbing h_sp2.
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(hdc_sp2, h_sp2) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDestroyFullscreenSprite(hdc_sp2, h_sp2) == NT_STATUS_INVALID_PARAMETER);
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 8u, 8u, cr_pix));

    // Destroy h_sp2 using a live memory DC (ddraw.dll!CleanupPrimaryShadowAndSprite).
    CHECK(pNtGdiDdDestroyFullscreenSprite(src_dc, h_sp2) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, h_sp2) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtGdiDdDestroyFullscreenSprite(screen_dc, h_sp2) == NT_STATUS_INVALID_PARAMETER);

    // Sibling sprite h_sp3 remains intact.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 8u, 8u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 40u, 40u, cr_upd));
    CHECK(pNtGdiDdNotifyFullscreenSpriteUpdate(screen_dc, h_sp3) == NT_STATUS_SUCCESS);

    CHECK(pNtGdiDdDestroyFullscreenSprite(screen_dc, h_sp3) == NT_STATUS_SUCCESS);
    CHECK(pDeleteDC(hdc_sp3));
    CHECK(pGetObjectType(hdc_sp3) == 0u);

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 40u, 40u, desk_cr));

    // ------------------------------------------------------------------
    // 6. NULL out pointers & guard pages (PAGE_READONLY, PAGE_NOACCESS,
    //    RW->guard straddle, and flush RW boundary)
    // ------------------------------------------------------------------
    {
        const HANDLE sent_sp = (HANDLE)(uintptr_t)0x33445566778899AAULL;
        const HDC sent_dc    = (HDC)(uintptr_t)0xAA99887766554433ULL;
        HANDLE out_sp = sent_sp;
        HDC out_dc    = sent_dc;

        CHECK(pNtGdiDdCreateFullscreenSprite(screen_dc, cr_key, NULL, &out_dc) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(out_dc == sent_dc);

        CHECK(pNtGdiDdCreateFullscreenSprite(screen_dc, cr_key, &out_sp, NULL) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(out_sp == sent_sp || out_sp == NULL);

        CHECK(pNtGdiDdCreateFullscreenSprite(screen_dc, cr_key, NULL, NULL) ==
              NT_STATUS_INVALID_PARAMETER);

        unsigned char *pages = (unsigned char *)VirtualAlloc(
            NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        unsigned char *guard = pages + PAGE_STRIDE;
        DWORD old_prot = 0;

        // PAGE_READONLY and RW->RO 4-byte straddle.
        CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        wr_u32(guard - 4, 0, 0xCAFEBABEu);
        out_sp = sent_sp;
        out_dc = sent_dc;
        CHECK(pNtGdiDdCreateFullscreenSprite(
                  screen_dc, cr_key, (HANDLE *)(void *)guard, &out_dc) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(out_dc == sent_dc);
        CHECK(pNtGdiDdCreateFullscreenSprite(
                  screen_dc, cr_key, (HANDLE *)(void *)(guard - 4), &out_dc) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(rd_u32(guard - 4, 0) == 0xCAFEBABEu && out_dc == sent_dc);

        out_sp = sent_sp;
        CHECK(pNtGdiDdCreateFullscreenSprite(
                  screen_dc, cr_key, &out_sp, (HDC *)(void *)guard) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(out_sp == sent_sp || out_sp == NULL);
        out_sp = sent_sp;
        CHECK(pNtGdiDdCreateFullscreenSprite(
                  screen_dc, cr_key, &out_sp, (HDC *)(void *)(guard - 4)) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(rd_u32(guard - 4, 0) == 0xCAFEBABEu);
        CHECK(out_sp == sent_sp || out_sp == NULL);

        // PAGE_NOACCESS and RW->NOACCESS 4-byte straddle.
        CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
        wr_u32(guard - 4, 0, 0xCAFEBABEu);
        out_dc = sent_dc;
        CHECK(pNtGdiDdCreateFullscreenSprite(
                  screen_dc, cr_key, (HANDLE *)(void *)guard, &out_dc) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(out_dc == sent_dc);
        CHECK(pNtGdiDdCreateFullscreenSprite(
                  screen_dc, cr_key, (HANDLE *)(void *)(guard - 4), &out_dc) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(rd_u32(guard - 4, 0) == 0xCAFEBABEu && out_dc == sent_dc);

        out_sp = sent_sp;
        CHECK(pNtGdiDdCreateFullscreenSprite(
                  screen_dc, cr_key, &out_sp, (HDC *)(void *)guard) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(out_sp == sent_sp || out_sp == NULL);
        out_sp = sent_sp;
        CHECK(pNtGdiDdCreateFullscreenSprite(
                  screen_dc, cr_key, &out_sp, (HDC *)(void *)(guard - 4)) ==
              NT_STATUS_INVALID_PARAMETER);
        CHECK(rd_u32(guard - 4, 0) == 0xCAFEBABEu);
        CHECK(out_sp == sent_sp || out_sp == NULL);

        // Flush RW slots right up to the PAGE_NOACCESS boundary succeed cleanly.
        HANDLE *flush_sp = (HANDLE *)(void *)(guard - 16);
        HDC    *flush_dc = (HDC *)(void *)(guard - 8);
        *flush_sp = NULL;
        *flush_dc = NULL;
        CHECK(pNtGdiDdCreateFullscreenSprite(screen_dc, cr_key, flush_sp, flush_dc) ==
              NT_STATUS_SUCCESS);
        HANDLE h_flush = *flush_sp;
        HDC    dc_flush = *flush_dc;
        CHECK(h_flush != NULL && dc_flush != NULL && dc_flush != screen_dc);
        CHECK(pGetObjectType(dc_flush) == OBJ_MEMDC);
        CHECK(pGetPixel(dc_flush, 2, 2) == cr_key);
        CHECK(pNtGdiDdDestroyFullscreenSprite(screen_dc, h_flush) == NT_STATUS_SUCCESS);
        CHECK(pDeleteDC(dc_flush));

        CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    }

    // No leaked sprite artifacts remain in desktop capture.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec, 0, 0, CAP_W, CAP_H, cap_buf));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 0u, 0u, desk_cr));
    CHECK(bgra_eq_colorref(cap_buf, CAP_W, 24u, 28u, desk_cr));

    // Final cleanup.
    if (src_old_br) pSelectObject(src_dc, src_old_br);
    if (src_old_bm) pSelectObject(src_dc, src_old_bm);
    CHECK(pDeleteObject(tmp_brush));
    CHECK(pDeleteObject(src_dib));
    CHECK(pDeleteDC(src_dc));
    CHECK(CloseHandle(cap_sec));
    CHECK(CloseHandle(cap_ev));
    CHECK(pReleaseDC(NULL, screen_dc) == 1);

    puts("PASS zero_sprite410");
    return 0;
}
