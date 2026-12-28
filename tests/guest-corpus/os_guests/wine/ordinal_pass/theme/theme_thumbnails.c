// Exercise thumbnail ownership, copied DIBs and the guest PrintWindow compositor.
#undef _WIN32_WINNT
#include "check.h"
#include <dwmapi.h>

#define LOAD(module, name) \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)
#define PRIVATE(n, name) CHECK(!GetProcAddress(dwm, "#" #n) && !GetProcAddress(dwm, #name))

typedef HRESULT(WINAPI *kind_fn)(HTHUMBNAIL, UINT *);
typedef HRESULT(WINAPI *size_fn)(HWND, BOOL, SIZE *);
typedef HRESULT(WINAPI *peek_fn)(BOOL, HWND, HWND, UINT, UINT_PTR);
_Static_assert(sizeof(DWM_THUMBNAIL_PROPERTIES) == 45, "packed thumbnail");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll"), u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(dwm && u && g);
    LOAD(dwm, DwmRegisterThumbnail);
    LOAD(dwm, DwmUnregisterThumbnail);
    LOAD(dwm, DwmQueryThumbnailSourceSize);
    LOAD(dwm, DwmUpdateThumbnailProperties);
    LOAD(dwm, DwmSetWindowAttribute);
    LOAD(dwm, DwmSetIconicThumbnail);
    LOAD(dwm, DwmSetIconicLivePreviewBitmap);
    LOAD(dwm, DwmInvalidateIconicBitmaps);
    __typeof__(&DwmInvalidateIconicBitmaps) invalidate146 =
        (void *)GetProcAddress(dwm, MAKEINTRESOURCEA(146));
    CHECK(invalidate146 && !GetProcAddress(dwm, "#146"));
    LOAD(u, PrintWindow);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateDIBSection);
    LOAD(g, DeleteObject);
    LOAD(g, GetPixel);
    LOAD(g, SelectObject);
    LOAD(g, DeleteDC);
    kind_fn kind = (void *)GetProcAddress(dwm, MAKEINTRESOURCEA(114));
    size_fn size = (void *)GetProcAddress(dwm, MAKEINTRESOURCEA(162));
    peek_fn peek = (void *)GetProcAddress(dwm, MAKEINTRESOURCEA(113));
    CHECK(kind && size && peek);
    PRIVATE(113, DwmpActivateLivePreview);
    PRIVATE(114, DwmpQueryThumbnailType);
    PRIVATE(162, DwmpQueryWindowThumbnailSourceSize);

    HWND dest = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE, 0, 0, 80, 60, NULL, NULL, NULL, NULL);
    HWND src = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP | WS_VISIBLE, 90, 0, 80, 60, NULL, NULL, NULL, NULL);
    HWND child = CreateWindowExW(0, L"STATIC", NULL, WS_CHILD, 0, 0, 10, 10, src, NULL, NULL, NULL);
    CHECK(dest && src && child);
    HTHUMBNAIL handle = (HTHUMBNAIL)(uintptr_t)123;
    CHECK(pDwmRegisterThumbnail(dest, child, &handle) == E_INVALIDARG && (uintptr_t)handle == 123);
    CHECK(pDwmRegisterThumbnail(dest, src, &handle) == S_OK && handle);
    BYTE odd[10];
    memset(odd, 0x5a, sizeof(odd));
    CHECK(pDwmQueryThumbnailSourceSize(handle, (SIZE *)(odd + 1)) == S_OK);
    SIZE expected, actual;
    memcpy(&actual, odd + 1, sizeof(actual));
    CHECK(size(src, FALSE, &expected) == S_OK && !memcmp(&actual, &expected, sizeof(actual)));
    CHECK(actual.cx == 80 && actual.cy == 60 && odd[0] == 0x5a && odd[9] == 0x5a);
    UINT type = 99;
    CHECK(kind(handle, &type) == S_OK && type == 0);

    BOOL yes = TRUE;
    CHECK(pDwmSetWindowAttribute(src, DWMWA_FORCE_ICONIC_REPRESENTATION, &yes, sizeof(yes)) == S_OK);
    CHECK(pDwmSetWindowAttribute(src, DWMWA_HAS_ICONIC_BITMAP, &yes, sizeof(yes)) == S_OK);
    DWM_THUMBNAIL_PROPERTIES props = {0};
    props.dwFlags = DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION;
    props.fVisible = TRUE;
    props.rcDestination = (RECT){3, 2, 11, 8};
    CHECK(pDwmUpdateThumbnailProperties(handle, &props) == S_OK);
    MSG msg;
    CHECK(PeekMessageW(&msg, src, WM_DWMSENDICONICTHUMBNAIL, WM_DWMSENDICONICTHUMBNAIL, PM_REMOVE));
    CHECK(HIWORD(msg.lParam) == 8 && LOWORD(msg.lParam) == 6 && kind(handle, &type) == S_OK && type == 3);
    props.dwFlags = 0x40000000;
    CHECK(pDwmUpdateThumbnailProperties(handle, &props) == E_INVALIDARG);

    HDC dc = pCreateCompatibleDC(NULL);
    BITMAPINFO info = {0};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biWidth = 80;
    info.bmiHeader.biHeight = -60;
    void *bits;
    HBITMAP result = pCreateDIBSection(dc, &info, DIB_RGB_COLORS, &bits, NULL, 0);
    CHECK(dc && result);
    HGDIOBJ old = pSelectObject(dc, result);
    info.bmiHeader.biWidth = 2;
    info.bmiHeader.biHeight = -1;
    HBITMAP icon = pCreateDIBSection(dc, &info, DIB_RGB_COLORS, &bits, NULL, 0);
    CHECK(icon && bits);
    const DWORD colors[2] = {0xff112233, 0xff4499aa};
    memcpy(bits, colors, sizeof(colors));
    CHECK(pDwmSetIconicThumbnail(src, icon, 2) == E_INVALIDARG);
    CHECK(pDwmSetIconicThumbnail(src, icon, 0) == S_OK && kind(handle, &type) == S_OK && type == 4);
    CHECK(invalidate146(NULL) == E_HANDLE);
    CHECK(invalidate146(src) == S_OK && kind(handle, &type) == S_OK && type == 3);
    CHECK(pDwmSetIconicThumbnail(src, icon, 0) == S_OK && kind(handle, &type) == S_OK && type == 4);
    POINT offset = {2, 5};
    CHECK(pDwmSetIconicLivePreviewBitmap(src, icon, &offset, 0) == S_OK);
    CHECK(pDeleteObject(icon));
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY));
    CHECK(pGetPixel(dc, 3, 2) == RGB(0x11, 0x22, 0x33) && pGetPixel(dc, 10, 7) == RGB(0x44, 0x99, 0xaa));
    CHECK(peek(TRUE, src, NULL, 1, 0) == S_OK);
    CHECK(pPrintWindow(src, dc, PW_CLIENTONLY) && pGetPixel(dc, 2, 5) == RGB(0x11, 0x22, 0x33));
    CHECK(peek(FALSE, src, NULL, 1, 0) == S_OK);
    CHECK(pDwmInvalidateIconicBitmaps(src) == S_OK && kind(handle, &type) == S_OK && type == 3);
    CHECK(pDwmUnregisterThumbnail(handle) == S_OK && pDwmUnregisterThumbnail(handle) == E_INVALIDARG);
    type = 99;
    CHECK(kind(handle, &type) == E_INVALIDARG && type == 99);
    CHECK(pSelectObject(dc, old) && pDeleteObject(result) && pDeleteDC(dc));
    CHECK(DestroyWindow(src) && DestroyWindow(dest));
    puts("PASS theme_thumbnails");
    return 0;
}
