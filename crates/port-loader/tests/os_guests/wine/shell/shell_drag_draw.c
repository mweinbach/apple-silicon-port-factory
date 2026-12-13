// Verify a hidden message-only target's actual GDI pixels. No host window
// is shown, no input is injected and the cursor is never moved.
#undef _WIN32_WINNT
#include "check.h"
#include <commctrl.h>
#include <shlobj.h>
#define BIND(mod, ret, sym, ...)                                       \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, #sym); \
    CHECK(sym)
int main(void) {
    HMODULE s = LoadLibraryW(L"shell32.dll"), c = LoadLibraryW(L"comctl32.dll");
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(s && c && u && g);
    BIND(s, BOOL, DAD_SetDragImage, HIMAGELIST, const POINT *);
    BIND(s, BOOL, DAD_DragEnterEx, HWND, POINT);
    BIND(s, BOOL, DAD_DragMove, POINT);
    BIND(s, BOOL, DAD_ShowDragImage, BOOL);
    BIND(s, BOOL, DAD_DragLeave, void);
    BIND(s, HRESULT, SHDefExtractIconW, PCWSTR, int, UINT, HICON *, HICON *, UINT);
    BIND(c, HIMAGELIST, ImageList_Create, int, int, UINT, int, int);
    BIND(c, int, ImageList_ReplaceIcon, HIMAGELIST, int, HICON);
    BIND(c, BOOL, ImageList_Destroy, HIMAGELIST);
    BIND(u, BOOL, DestroyIcon, HICON);
    BIND(u, HWND, CreateWindowExW, DWORD, PCWSTR, PCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE,
         LPVOID);
    BIND(u, BOOL, DestroyWindow, HWND);
    BIND(u, HDC, GetWindowDC, HWND);
    BIND(u, int, ReleaseDC, HWND, HDC);
    BIND(g, COLORREF, SetPixel, HDC, int, int, COLORREF);
    BIND(g, COLORREF, GetPixel, HDC, int, int);

    HWND target = CreateWindowExW(0, L"Static", NULL, WS_POPUP, 0, 0, 80, 40, HWND_MESSAGE, NULL, NULL, NULL);
    HDC dc = GetWindowDC(target);
    CHECK(target && dc);
    const COLORREF left = RGB(255, 0, 255), right = RGB(0, 255, 0);
    CHECK(SetPixel(dc, 12, 16, left) == left && SetPixel(dc, 48, 16, right) == right);
    HICON icon = NULL;
    CHECK(SHDefExtractIconW(L"shell32.dll", -4, 0, &icon, NULL, 16) == S_OK && icon);
    HIMAGELIST list = ImageList_Create(16, 16, ILC_COLOR32 | ILC_MASK, 1, 1);
    CHECK(list && ImageList_ReplaceIcon(list, -1, icon) == 0 && DestroyIcon(icon));
    POINT hot = {8, 8}, start = {12, 16}, to = {48, 16};
    CHECK(DAD_SetDragImage(list, &hot));
    CHECK(DAD_DragEnterEx(target, start));
    COLORREF painted = GetPixel(dc, 12, 16);
    CHECK(painted != CLR_INVALID && painted != left && GetPixel(dc, 48, 16) == right);
    CHECK(!DAD_DragEnterEx(target, to));
    CHECK(DAD_ShowDragImage(FALSE) && GetPixel(dc, 12, 16) == left);
    CHECK(DAD_ShowDragImage(TRUE) && GetPixel(dc, 12, 16) == painted);
    CHECK(DAD_DragMove(to));
    CHECK(GetPixel(dc, 12, 16) == left);
    COLORREF moved = GetPixel(dc, 48, 16);
    CHECK(moved != CLR_INVALID && moved != right);
    CHECK(DAD_DragLeave() && GetPixel(dc, 48, 16) == right);
    CHECK(!DAD_DragLeave() && !DAD_ShowDragImage(TRUE));
    CHECK(DAD_SetDragImage((HIMAGELIST)(intptr_t)-1, NULL));
    CHECK(ImageList_Destroy(list) && ReleaseDC(target, dc) && DestroyWindow(target));
    puts("shell_drag_draw ok");
    puts("PASS shell_drag_draw");
    return 0;
}
