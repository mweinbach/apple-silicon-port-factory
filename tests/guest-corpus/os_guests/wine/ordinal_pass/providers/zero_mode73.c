// Win64 guest verification for retail dwmapi.dll #160 (DwmpSetIconicThumbnail,
// ordinal-only) backed by live guest SetShellWindow, GDI DIB composition,
// DwmSetIconicThumbnail, and PrintWindow compositing.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define DWMWA_FORCE_ICONIC_REPRESENTATION_LOCAL 7u
#define DWMWA_HAS_ICONIC_BITMAP_LOCAL           10u
#define PW_CLIENTONLY_LOCAL                     0x00000001u
#define DWM_TNP_DEST_OPACITY_VIS_CLIENT_LOCAL   0x0000001du

#pragma pack(push, 1)
typedef struct {
    DWORD dwFlags;
    RECT rcDestination;
    RECT rcSource;
    BYTE opacity;
    BOOL fVisible;
    BOOL fSourceClientAreaOnly;
} DwmThumbPropsLocal;
#pragma pack(pop)

_Static_assert(sizeof(DwmThumbPropsLocal) == 45, "DWM_THUMBNAIL_PROPERTIES must be 45 bytes");

typedef HRESULT (WINAPI *DwmpSetIconicThumbnailFn)(HWND, HBITMAP, DWORD, INT);
typedef HRESULT (WINAPI *DwmSetWindowAttributeFn)(HWND, DWORD, const void *, DWORD);
typedef HRESULT (WINAPI *DwmRegisterThumbnailFn)(HWND, HWND, size_t *);
typedef HRESULT (WINAPI *DwmUnregisterThumbnailFn)(size_t);
typedef HRESULT (WINAPI *DwmUpdateThumbnailPropertiesFn)(size_t, const void *);
typedef HRESULT (WINAPI *DwmInvalidateIconicBitmapsFn)(HWND);
typedef HRESULT (WINAPI *DwmpQueryThumbnailTypeFn)(size_t, UINT32 *);

typedef HWND (WINAPI *CreateWindowExWFn)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int,
    HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *DestroyWindowFn)(HWND);
typedef HWND (WINAPI *GetShellWindowFn)(void);
typedef BOOL (WINAPI *SetShellWindowFn)(HWND);
typedef BOOL (WINAPI *PrintWindowFn)(HWND, HDC, UINT);

typedef HDC (WINAPI *CreateCompatibleDCFn)(HDC);
typedef BOOL (WINAPI *DeleteDCFn)(HDC);
typedef HBITMAP (WINAPI *CreateCompatibleBitmapFn)(HDC, int, int);
typedef HBITMAP (WINAPI *CreateDIBSectionFn)(
    HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ (WINAPI *SelectObjectFn)(HDC, HGDIOBJ);
typedef BOOL (WINAPI *DeleteObjectFn)(HGDIOBJ);
typedef COLORREF (WINAPI *GetPixelFn)(HDC, int, int);

static HBITMAP make_dib(
    CreateDIBSectionFn pCreateDIB,
    int width,
    int height,
    WORD bpp,
    void **out_bits
) {
    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = width;
    bmi.bmiHeader.biHeight = -height;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = bpp;
    bmi.bmiHeader.biCompression = BI_RGB;
    void *bits = NULL;
    HBITMAP hbm = pCreateDIB(NULL, &bmi, DIB_RGB_COLORS, &bits, NULL, 0);
    if (out_bits) {
        *out_bits = bits;
    }
    return hbm;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(k32 && dwm && u32 && gdi);
    CHECK(is_port_builtin(k32) && is_port_builtin(dwm)
          && is_port_builtin(u32) && is_port_builtin(gdi));

    // #160 must resolve by ordinal only, never by its private symbol name.
    DwmpSetIconicThumbnailFn pSetShellIconic =
        (DwmpSetIconicThumbnailFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(160));
    CHECK(pSetShellIconic != NULL);
    CHECK(GetProcAddress(dwm, "DwmpSetIconicThumbnail") == NULL);

    DwmSetWindowAttributeFn pSetAttr =
        (DwmSetWindowAttributeFn)(void *)GetProcAddress(dwm, "DwmSetWindowAttribute");
    DwmRegisterThumbnailFn pRegThumb =
        (DwmRegisterThumbnailFn)(void *)GetProcAddress(dwm, "DwmRegisterThumbnail");
    DwmUnregisterThumbnailFn pUnregThumb =
        (DwmUnregisterThumbnailFn)(void *)GetProcAddress(dwm, "DwmUnregisterThumbnail");
    DwmUpdateThumbnailPropertiesFn pUpdThumb =
        (DwmUpdateThumbnailPropertiesFn)(void *)GetProcAddress(dwm, "DwmUpdateThumbnailProperties");
    DwmInvalidateIconicBitmapsFn pInvalIconic =
        (DwmInvalidateIconicBitmapsFn)(void *)GetProcAddress(dwm, "DwmInvalidateIconicBitmaps");
    DwmpQueryThumbnailTypeFn pQueryType =
        (DwmpQueryThumbnailTypeFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(114));
    CHECK(pSetAttr && pRegThumb && pUnregThumb && pUpdThumb && pInvalIconic && pQueryType);

    CreateWindowExWFn pCreateWin =
        (CreateWindowExWFn)(void *)GetProcAddress(u32, "CreateWindowExW");
    DestroyWindowFn pDestroyWin =
        (DestroyWindowFn)(void *)GetProcAddress(u32, "DestroyWindow");
    GetShellWindowFn pGetShell =
        (GetShellWindowFn)(void *)GetProcAddress(u32, "GetShellWindow");
    SetShellWindowFn pSetShell =
        (SetShellWindowFn)(void *)GetProcAddress(u32, "SetShellWindow");
    PrintWindowFn pPrintWin =
        (PrintWindowFn)(void *)GetProcAddress(u32, "PrintWindow");
    CHECK(pCreateWin && pDestroyWin && pGetShell && pSetShell && pPrintWin);

    CreateCompatibleDCFn pCreateDC =
        (CreateCompatibleDCFn)(void *)GetProcAddress(gdi, "CreateCompatibleDC");
    DeleteDCFn pDeleteDC =
        (DeleteDCFn)(void *)GetProcAddress(gdi, "DeleteDC");
    CreateCompatibleBitmapFn pCreateDDB =
        (CreateCompatibleBitmapFn)(void *)GetProcAddress(gdi, "CreateCompatibleBitmap");
    CreateDIBSectionFn pCreateDIB =
        (CreateDIBSectionFn)(void *)GetProcAddress(gdi, "CreateDIBSection");
    SelectObjectFn pSelectObj =
        (SelectObjectFn)(void *)GetProcAddress(gdi, "SelectObject");
    DeleteObjectFn pDeleteObj =
        (DeleteObjectFn)(void *)GetProcAddress(gdi, "DeleteObject");
    GetPixelFn pGetPixel =
        (GetPixelFn)(void *)GetProcAddress(gdi, "GetPixel");
    CHECK(pCreateDC && pDeleteDC && pCreateDDB && pCreateDIB
          && pSelectObj && pDeleteObj && pGetPixel);

    HWND win_dest = pCreateWin(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE,
                               10, 10, 16, 16, NULL, NULL, NULL, NULL);
    HWND win_src = pCreateWin(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE,
                              40, 10, 16, 16, NULL, NULL, NULL, NULL);
    HWND win_plain = pCreateWin(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE,
                                70, 10, 16, 16, NULL, NULL, NULL, NULL);
    HWND win_shell = pCreateWin(0, L"STATIC", NULL, WS_POPUP,
                                100, 10, 16, 16, NULL, NULL, NULL, NULL);
    CHECK(win_dest && win_src && win_plain && win_shell);

    DWORD one = 1u;
    CHECK(pSetAttr(win_src, DWMWA_FORCE_ICONIC_REPRESENTATION_LOCAL, &one, sizeof(one)) == S_OK);
    CHECK(pSetAttr(win_src, DWMWA_HAS_ICONIC_BITMAP_LOCAL, &one, sizeof(one)) == S_OK);

    // 4x4 premultiplied BGRA source DIB:
    // (0,0) = transparent, (1,0) = opaque BGR 0x00AA5511,
    // (2,0) = 50% alpha premultiplied BGRA [0x10, 0x20, 0x30, 0x80].
    void *icon_bits_raw = NULL;
    HBITMAP icon_dib = make_dib(pCreateDIB, 4, 4, 32, &icon_bits_raw);
    CHECK(icon_dib && icon_bits_raw);
    uint32_t *icon_bits = (uint32_t *)icon_bits_raw;
    memset(icon_bits, 0, 4u * 4u * sizeof(uint32_t));
    icon_bits[1] = 0xFF1155AAu;
    icon_bits[2] = 0x80302010u;

    HBITMAP dib24 = make_dib(pCreateDIB, 4, 4, 24, NULL);
    HBITMAP ddb = pCreateDDB(NULL, 4, 4);
    CHECK(dib24 && ddb);

    const DWORD bg_color = 0x00604020u; // R=0x20, G=0x40, B=0x60
    const DWORD sentinel_err = 0x13579BDFu;

    // 1. Without shell ownership, #160 rejects with E_INVALIDARG and preserves LastError.
    CHECK(pGetShell() == NULL);
    SetLastError(sentinel_err);
    CHECK(pSetShellIconic(win_src, icon_dib, bg_color, 0) == E_INVALIDARG);
    CHECK(GetLastError() == sentinel_err);

    // 2. Acquire live shell window ownership in this guest process.
    CHECK(pSetShell(win_shell) == TRUE);
    CHECK(pGetShell() == win_shell);

    // 3. Negative checks under active shell ownership.
    SetLastError(sentinel_err);
    CHECK(pSetShellIconic(NULL, icon_dib, bg_color, 0) == E_INVALIDARG);
    CHECK(pSetShellIconic((HWND)(uintptr_t)0xdeadbeefu, NULL, bg_color, 0) == E_HANDLE);
    CHECK(pSetShellIconic(win_src, NULL, bg_color, 0) == E_NOTIMPL);
    CHECK(pSetShellIconic(win_src, (HBITMAP)(uintptr_t)0xdeadbeefu, bg_color, 0) == E_INVALIDARG);
    CHECK(pSetShellIconic(win_src, ddb, bg_color, 0) == E_INVALIDARG);
    CHECK(pSetShellIconic(win_src, dib24, bg_color, 0) == E_INVALIDARG);
    CHECK(pSetShellIconic(win_plain, icon_dib, bg_color, 0) == E_INVALIDARG);
    CHECK(pSetShellIconic((HWND)(uintptr_t)0xdeadbeefu, icon_dib, bg_color, 0) == E_HANDLE);
    CHECK(GetLastError() == sentinel_err);

    // A source DIB currently selected into another memory DC is rejected cleanly.
    HDC busy_dc = pCreateDC(NULL);
    CHECK(busy_dc != NULL);
    HGDIOBJ old_busy = pSelectObj(busy_dc, icon_dib);
    CHECK(old_busy != NULL);
    CHECK(pSetShellIconic(win_src, icon_dib, bg_color, 0) == E_INVALIDARG);
    CHECK(pSelectObj(busy_dc, old_busy) == (HGDIOBJ)icon_dib);
    CHECK(pDeleteDC(busy_dc) == TRUE);
    CHECK(GetLastError() == sentinel_err);

    // 4. Positive path: register thumbnail (6x6), verify requested-size bound, then compose 6x6.
    size_t thumb = 0;
    CHECK(pRegThumb(win_dest, win_src, &thumb) == S_OK && thumb != 0);

    DwmThumbPropsLocal props;
    memset(&props, 0, sizeof(props));
    props.dwFlags = DWM_TNP_DEST_OPACITY_VIS_CLIENT_LOCAL;
    props.rcDestination.left = 0;
    props.rcDestination.top = 0;
    props.rcDestination.right = 6;
    props.rcDestination.bottom = 6;
    props.opacity = 255;
    props.fVisible = TRUE;
    props.fSourceClientAreaOnly = TRUE;
    CHECK(pUpdThumb(thumb, &props) == S_OK);

    UINT32 thumb_type = 0xffffffffu;
    CHECK(pQueryType(thumb, &thumb_type) == S_OK && thumb_type == 3u);

    // min_width=8 produces 10x10 which exceeds requested 6x6 -> E_INVALIDARG.
    CHECK(pSetShellIconic(win_src, icon_dib, bg_color, 8) == E_INVALIDARG);
    CHECK(pQueryType(thumb, &thumb_type) == S_OK && thumb_type == 3u);

    // min_width=0 produces 6x6 (4+2 x 4+2) with 1px solid border and centered 4x4 blend.
    SetLastError(sentinel_err);
    CHECK(pSetShellIconic(win_src, icon_dib, bg_color, 0) == S_OK);
    CHECK(GetLastError() == sentinel_err);
    CHECK(pQueryType(thumb, &thumb_type) == S_OK && thumb_type == 4u);

    HDC target_dc = pCreateDC(NULL);
    void *target_bits_raw = NULL;
    HBITMAP target_dib = make_dib(pCreateDIB, 16, 16, 32, &target_bits_raw);
    CHECK(target_dc && target_dib && target_bits_raw);
    HGDIOBJ old_target = pSelectObj(target_dc, target_dib);
    CHECK(old_target != NULL);

    CHECK(pPrintWin(win_dest, target_dc, PW_CLIENTONLY_LOCAL) == TRUE);
    CHECK(pGetPixel(target_dc, 0, 0) == bg_color);
    CHECK(pGetPixel(target_dc, 5, 0) == bg_color);
    CHECK(pGetPixel(target_dc, 0, 5) == bg_color);
    CHECK(pGetPixel(target_dc, 5, 5) == bg_color);
    CHECK(pGetPixel(target_dc, 1, 1) == bg_color);
    CHECK(pGetPixel(target_dc, 2, 1) == 0x00AA5511u);
    CHECK(pGetPixel(target_dc, 3, 1) == 0x00404040u);

    // 5. Positive path: min_width=8 produces 10x10 tile with 4x4 icon centered at (3,3).
    props.rcDestination.right = 10;
    props.rcDestination.bottom = 10;
    CHECK(pUpdThumb(thumb, &props) == S_OK);
    CHECK(pInvalIconic(win_src) == S_OK);
    CHECK(pQueryType(thumb, &thumb_type) == S_OK && thumb_type == 3u);

    SetLastError(sentinel_err);
    CHECK(pSetShellIconic(win_src, icon_dib, bg_color, 8) == S_OK);
    CHECK(GetLastError() == sentinel_err);
    CHECK(pQueryType(thumb, &thumb_type) == S_OK && thumb_type == 4u);

    CHECK(pPrintWin(win_dest, target_dc, PW_CLIENTONLY_LOCAL) == TRUE);
    CHECK(pGetPixel(target_dc, 0, 0) == bg_color);
    CHECK(pGetPixel(target_dc, 2, 2) == bg_color);
    CHECK(pGetPixel(target_dc, 7, 7) == bg_color);
    CHECK(pGetPixel(target_dc, 9, 9) == bg_color);
    CHECK(pGetPixel(target_dc, 3, 3) == bg_color);
    CHECK(pGetPixel(target_dc, 4, 3) == 0x00AA5511u);
    CHECK(pGetPixel(target_dc, 5, 3) == 0x00404040u);

    // 6. Teardown of shell window revokes shell ownership.
    CHECK(pDestroyWin(win_shell) == TRUE);
    CHECK(pGetShell() == NULL);
    SetLastError(sentinel_err);
    CHECK(pSetShellIconic(win_src, icon_dib, bg_color, 0) == E_INVALIDARG);
    CHECK(GetLastError() == sentinel_err);

    CHECK(pUnregThumb(thumb) == S_OK);
    CHECK(pSelectObj(target_dc, old_target) == (HGDIOBJ)target_dib);
    CHECK(pDeleteObj(target_dib) == TRUE);
    CHECK(pDeleteDC(target_dc) == TRUE);
    CHECK(pDeleteObj(ddb) == TRUE);
    CHECK(pDeleteObj(dib24) == TRUE);
    CHECK(pDeleteObj(icon_dib) == TRUE);
    CHECK(pDestroyWin(win_plain) == TRUE);
    CHECK(pDestroyWin(win_src) == TRUE);
    CHECK(pDestroyWin(win_dest) == TRUE);
    CHECK(FreeLibrary(gdi) == TRUE);
    CHECK(FreeLibrary(u32) == TRUE);
    CHECK(FreeLibrary(dwm) == TRUE);

    puts("PASS zero_mode73");
    return 0;
}
