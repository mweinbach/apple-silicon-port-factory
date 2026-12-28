// Win64 POINT-by-value and cross-library drag ownership. The list box is
// message-only. No interactive picker or visible drag is started here.
#undef _WIN32_WINNT
#include "check.h"
#include <shlobj.h>

#define BIND(m, t, n, ...)                                     \
    t(WINAPI *n)(__VA_ARGS__) = (void *)GetProcAddress(m, #n); \
    CHECK(n)
#define SLOT(m, n, o) CHECK((void *)GetProcAddress(m, MAKEINTRESOURCEA(o)) == (void *)n)
_Static_assert(sizeof(AUTO_SCROLL_DATA) == 48, "AUTO_SCROLL_DATA layout");

int main(void) {
    HMODULE s = LoadLibraryW(L"shell32.dll"), c = LoadLibraryW(L"comctl32.dll");
    HMODULE u = LoadLibraryW(L"user32.dll");
    CHECK(s && c && u);
    BIND(s, BOOL, DAD_SetDragImage, HIMAGELIST, POINT *);
    BIND(s, BOOL, DAD_DragMove, POINT);
    BIND(s, BOOL, DAD_DragEnterEx, HWND, POINT);
    BIND(s, BOOL, DAD_DragLeave, void);
    BIND(s, BOOL, DAD_ShowDragImage, BOOL);
    BIND(s, BOOL, DAD_AutoScroll, HWND, AUTO_SCROLL_DATA *, const POINT *);
    BIND(s, int, PickIconDlg, HWND, LPWSTR, UINT, int *);
    BIND(s, HRESULT, SHDefExtractIconW, PCWSTR, int, UINT, HICON *, HICON *, UINT);
    SLOT(s, DAD_AutoScroll, 129);
    SLOT(s, DAD_DragEnterEx, 131);
    SLOT(s, DAD_DragLeave, 132);
    SLOT(s, DAD_DragMove, 134);
    SLOT(s, DAD_SetDragImage, 136);
    SLOT(s, DAD_ShowDragImage, 137);
    SLOT(s, PickIconDlg, 62);
    CHECK(!PickIconDlg(NULL, NULL, 0, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    BIND(c, HIMAGELIST, ImageList_Create, int, int, UINT, int, int);
    BIND(c, int, ImageList_ReplaceIcon, HIMAGELIST, int, HICON);
    BIND(c, BOOL, ImageList_Destroy, HIMAGELIST);
    BIND(c, BOOL, ImageList_BeginDrag, HIMAGELIST, int, int, int);
    BIND(c, BOOL, ImageList_SetDragCursorImage, HIMAGELIST, int, int, int);
    BIND(c, HIMAGELIST, ImageList_GetDragImage, POINT *, POINT *);
    BIND(c, void, ImageList_EndDrag, void);
    BIND(c, int, ImageList_GetImageCount, HIMAGELIST);
    BIND(u, BOOL, DestroyIcon, HICON);
    BIND(u, HWND, CreateWindowExW, DWORD, PCWSTR, PCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE,
         LPVOID);
    BIND(u, BOOL, DestroyWindow, HWND);
    BIND(u, BOOL, GetClientRect, HWND, RECT *);
    BIND(u, LRESULT, SendMessageW, HWND, UINT, WPARAM, LPARAM);

    HICON ico = NULL;
    CHECK(SHDefExtractIconW(L"shell32.dll", -4, 0, &ico, NULL, 16) == S_OK && ico);
    HIMAGELIST list = ImageList_Create(16, 16, ILC_COLOR32 | ILC_MASK, 1, 1);
    CHECK(list && ImageList_ReplaceIcon(list, -1, ico) == 0 && DestroyIcon(ico));
    POINT hot = {2, -3}, to = {-8, 15};
    BYTE unaligned[10];
    memcpy(unaligned + 1, &hot, sizeof(hot));
    CHECK(DAD_SetDragImage(list, (POINT *)(unaligned + 1)));
    CHECK(!DAD_SetDragImage(list, NULL));
    CHECK(DAD_DragMove(to));
    POINT actual = {0}, offset = {0};
    HIMAGELIST original = ImageList_GetDragImage(&actual, &offset);
    CHECK(original && original != list && actual.x == -8 && actual.y == 15);
    CHECK(offset.x == hot.x && offset.y == hot.y);
    CHECK(!DAD_DragEnterEx((HWND)(intptr_t)-1, to));
    CHECK(!DAD_DragLeave() && !DAD_ShowDragImage(TRUE));
    IUnknown *held = (IUnknown *)original;
    CHECK(held->lpVtbl->AddRef(held) == 2);
    CHECK(ImageList_SetDragCursorImage(list, 0, 3, -1));
    CHECK(ImageList_GetDragImage(NULL, NULL) != original);
    CHECK(DAD_DragMove(hot));
    ImageList_EndDrag();
    CHECK(ImageList_GetImageCount(original) == 1);
    CHECK(ImageList_BeginDrag(list, 0, 0, 0));
    HIMAGELIST external = ImageList_GetDragImage(NULL, NULL);
    CHECK(external && external != original);
    CHECK(!DAD_DragMove(hot));
    CHECK(!DAD_SetDragImage((HIMAGELIST)(intptr_t)-1, NULL));
    CHECK(ImageList_GetDragImage(&actual, NULL) == external && !actual.x && !actual.y);
    CHECK(held->lpVtbl->Release(held) == 0);
    ImageList_EndDrag();
    CHECK(DAD_SetDragImage(list, NULL));
    CHECK(DAD_SetDragImage((HIMAGELIST)(intptr_t)-1, NULL));
    CHECK(!ImageList_GetDragImage(NULL, NULL));
    CHECK(ImageList_Destroy(list));

    HWND box = CreateWindowExW(0, L"ListBox", NULL, WS_POPUP | WS_VSCROLL, 0, 0, 160, 88, HWND_MESSAGE, NULL,
                               NULL, NULL);
    CHECK(box);
    for (int i = 0; i < 32; i++)
        CHECK(SendMessageW(box, LB_ADDSTRING, 0, (LPARAM)L"entry") == i);
    RECT area;
    CHECK(GetClientRect(box, &area) && area.right > 32 && area.bottom > 32);
    POINT end = {area.right / 2, area.bottom - 1};
    BYTE raw[sizeof(AUTO_SCROLL_DATA) + 2] = {0};
    raw[0] = raw[sizeof(raw) - 1] = 0x97;
    AUTO_SCROLL_DATA *state = (AUTO_SCROLL_DATA *)(raw + 1);
    CHECK(!DAD_AutoScroll(box, state, &end));
    CHECK(!DAD_AutoScroll(box, state, &end));
    CHECK(DAD_AutoScroll(box, state, &end));
    AUTO_SCROLL_DATA current;
    memcpy(&current, raw + 1, sizeof(current));
    CHECK(current.bFull && !current.iNextSample && current.pts[2].y == end.y);
    CHECK(current.dwTimes[2] == current.dwLastScroll && SendMessageW(box, LB_GETTOPINDEX, 0, 0) == 1);
    end.y = 0;
    CHECK(DAD_AutoScroll(box, state, &end));
    CHECK(SendMessageW(box, LB_GETTOPINDEX, 0, 0) == 0);
    CHECK(raw[0] == 0x97 && raw[sizeof(raw) - 1] == 0x97);
    CHECK(DestroyWindow(box));
    puts("shell_drag ok");
    puts("PASS shell_drag");
    return 0;
}
