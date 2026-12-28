// For the headless guest desktop only. Private touch input remains inside USER32.
#undef _WIN32_WINNT
#include "check.h"
#include <dwmapi.h>

#define LOAD(module, name) \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)
#define RETIRED ((HRESULT)0x80263001)
_Static_assert(sizeof(DWM_BLURBEHIND) == 20, "DWM_BLURBEHIND");
_Static_assert(sizeof(DWM_PRESENT_PARAMETERS) == 40, "DWM_PRESENT_PARAMETERS");
_Static_assert(sizeof(MilMatrix3x2D) == 48, "MilMatrix3x2D");
static LRESULT(WINAPI *defproc)(HWND, UINT, WPARAM, LPARAM);
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_NCHITTEST) return HTCLIENT;
    if (m == WM_ERASEBKGND) return 1;
    return defproc(h, m, w, l);
}

static int check_pacing(HMODULE dwm, HWND hwnd) {
    LOAD(dwm, DwmAttachMilContent);
    LOAD(dwm, DwmDetachMilContent);
    LOAD(dwm, DwmGetGraphicsStreamClient);
    LOAD(dwm, DwmGetGraphicsStreamTransformHint);
    LOAD(dwm, DwmSetPresentParameters);
    LOAD(dwm, DwmSetDxFrameDuration);
    LOAD(dwm, DwmModifyPreviousDxFrameDuration);
    LOAD(dwm, DwmEnableMMCSS);
    LOAD(dwm, DwmFlush);
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    CHECK(dcomp);
    __typeof__(&DwmEnableMMCSS) schedule = (void *)GetProcAddress(dcomp, "DwmEnableMMCSS");
    __typeof__(&DwmFlush) flush = (void *)GetProcAddress(dcomp, "DwmFlush");
    CHECK(schedule && flush);
    BYTE sentinel[50], before[50];
    memset(sentinel, 0x5a, sizeof(sentinel));
    memcpy(before, sentinel, sizeof(sentinel));
    SetLastError(0x12345678);
    CHECK(pDwmAttachMilContent(hwnd) == RETIRED && pDwmDetachMilContent(hwnd) == RETIRED);
    CHECK(pDwmGetGraphicsStreamClient(1, (void *)(sentinel + 1)) == RETIRED);
    CHECK(pDwmGetGraphicsStreamTransformHint(0, (void *)(sentinel + 1)) == RETIRED);
    CHECK(pDwmSetPresentParameters(hwnd, (void *)(sentinel + 1)) == E_NOTIMPL);
    CHECK(!memcmp(sentinel, before, sizeof(before)));
    CHECK(pDwmSetDxFrameDuration(hwnd, 1) == E_NOTIMPL);
    CHECK(pDwmModifyPreviousDxFrameDuration(hwnd, -1, TRUE) == E_NOTIMPL);
    CHECK(GetLastError() == 0x12345678);
    CHECK(pDwmEnableMMCSS(TRUE) == S_OK && flush() == S_OK);
    CHECK(schedule(FALSE) == S_OK && pDwmFlush() == S_OK);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll"), u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(dwm && u && g);
    LOAD(dwm, DwmSetWindowAttribute);
    LOAD(dwm, DwmEnableBlurBehindWindow);
    LOAD(dwm, DwmExtendFrameIntoClientArea);
    LOAD(dwm, DwmShowContact);
    LOAD(u, PrintWindow);
    LOAD(u, InitializeTouchInjection);
    LOAD(u, InjectTouchInput);
    LOAD(g, CreateRectRgn);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateDIBSection);
    LOAD(g, DeleteObject);
    LOAD(g, GetPixel);
    LOAD(g, DeleteDC);
    LOAD(g, SelectObject);
    defproc = (void *)GetProcAddress(u, "DefWindowProcW");
    WNDCLASSW cls = {0};
    cls.lpfnWndProc = proc;
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpszClassName = L"ThemeGuestComposition";
    CHECK(defproc && RegisterClassW(&cls));
    HWND h = CreateWindowExW(0, cls.lpszClassName, NULL, WS_VISIBLE | WS_POPUP, 20, 20, 120, 90, NULL, NULL,
                             cls.hInstance, NULL);
    CHECK(h && !check_pacing(dwm, h));
    CHECK(pDwmShowContact(0, DWMSC_DOWN) == E_INVALIDARG);
    CHECK(pDwmEnableBlurBehindWindow(h, NULL) == E_INVALIDARG);
    CHECK(pDwmExtendFrameIntoClientArea(h, NULL) == E_INVALIDARG);
    DWORD color = RGB(160, 80, 40);
    CHECK(pDwmSetWindowAttribute(h, 35, &color, sizeof(color)) == S_OK);
    MARGINS margins = {1, 0, 0, 0};
    CHECK(pDwmExtendFrameIntoClientArea(h, &margins) == S_OK);
    HRGN rgn = pCreateRectRgn(6, 6, 10, 10);
    DWM_BLURBEHIND blur = {DWM_BB_ENABLE | DWM_BB_BLURREGION, TRUE, rgn, FALSE};
    BYTE bytes[sizeof(blur) + 2];
    memset(bytes, 0x72, sizeof(bytes));
    memcpy(bytes + 1, &blur, sizeof(blur));
    CHECK(rgn && pDwmEnableBlurBehindWindow(h, (void *)(bytes + 1)) == S_OK);
    CHECK(bytes[0] == 0x72 && bytes[sizeof(bytes) - 1] == 0x72 && pDeleteObject(rgn));
    CHECK(pDwmEnableBlurBehindWindow(h, &blur) == E_INVALIDARG);
    HDC dc = pCreateCompatibleDC(NULL);
    BITMAPINFO info = {0};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biWidth = 120;
    info.bmiHeader.biHeight = -90;
    void *bits;
    HBITMAP bitmap = pCreateDIBSection(dc, &info, DIB_RGB_COLORS, &bits, NULL, 0);
    CHECK(dc && bitmap && bits);
    HGDIOBJ old = pSelectObject(dc, bitmap);
    CHECK(pPrintWindow(h, dc, PW_CLIENTONLY));
    CHECK(pGetPixel(dc, 0, 20) == color && pGetPixel(dc, 8, 8) == color);
    CHECK(pGetPixel(dc, 1, 20) != color && pGetPixel(dc, 10, 10) != color);
    margins.cxLeftWidth = -1;
    CHECK(pDwmExtendFrameIntoClientArea(h, &margins) == S_OK && pPrintWindow(h, dc, PW_CLIENTONLY));
    CHECK(pGetPixel(dc, 35, 45) == color);

    CHECK(pInitializeTouchInjection(1, TOUCH_FEEDBACK_NONE));
    POINTER_TOUCH_INFO t = {0};
    t.pointerInfo.pointerType = PT_TOUCH;
    t.pointerInfo.pointerFlags = POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
    t.pointerInfo.ptPixelLocation = (POINT){55, 65};
    t.rcContact = (RECT){52, 61, 58, 69};
    t.touchMask = TOUCH_MASK_CONTACTAREA;
    CHECK(pInjectTouchInput(1, &t));
    MSG msg;
    CHECK(PeekMessageW(&msg, h, WM_POINTERDOWN, WM_POINTERDOWN, PM_REMOVE));
    DWORD id = GET_POINTERID_WPARAM(msg.wParam);
    CHECK(id > 1 && pDwmShowContact(id, DWMSC_DOWN) == S_OK);
    CHECK(pPrintWindow(h, dc, PW_CLIENTONLY) && pGetPixel(dc, 35, 45) != color);
    CHECK(pDwmShowContact(id, DWMSC_NONE) == S_OK);
    CHECK(pPrintWindow(h, dc, PW_CLIENTONLY) && pGetPixel(dc, 35, 45) == color);
    t.pointerInfo.pointerFlags = POINTER_FLAG_UP;
    CHECK(pInjectTouchInput(1, &t));
    CHECK(pSelectObject(dc, old) && pDeleteObject(bitmap) && pDeleteDC(dc));
    CHECK(DestroyWindow(h) && UnregisterClassW(cls.lpszClassName, cls.hInstance));
    puts("PASS theme_composition");
    return 0;
}
