#undef _WIN32_WINNT
#include "check.h"

#define LOAD(name)                                                                      \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(user, #name); \
    CHECK(p##name != NULL)

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(user && gdi);
    LOAD(CreateWindowExW);
    LOAD(ShowWindow);
    LOAD(DestroyWindow);
    LOAD(GetComboBoxInfo);
    LOAD(SendMessageW);
    LOAD(PostMessageA);
    LOAD(PeekMessageW);
    LOAD(DispatchMessageW);
    LOAD(DispatchMessageA);
    LOAD(DlgDirListW);
    LOAD(GetCapture);
    LOAD(GetWindowRect);
    LOAD(GetClientRect);
    LOAD(ClientToScreen);
    LOAD(WindowFromPoint);
    LOAD(GetDC);
    LOAD(ReleaseDC);
    LOAD(GetSysColor);
    __typeof__(&GetPixel) read_pixel = (__typeof__(&GetPixel))(void *)GetProcAddress(gdi, "GetPixel");
    CHECK(read_pixel);
    HWND parent = pCreateWindowExW(0, L"Static", NULL, WS_POPUP, 20, 20, 360, 240, NULL, NULL, NULL, NULL);
    CHECK(parent);
    HWND list =
        pCreateWindowExW(0, L"ListBox", NULL, WS_CHILD, 20, 10, 180, 120, parent, (HMENU)1, NULL, NULL);
    CHECK(list);
    WCHAR mask[MAX_PATH] = L"*.*";
    CHECK(pDlgDirListW(parent, mask, 1, 0, DDL_DRIVES | DDL_POSTMSGS));
    mask[0] = 0;
    MSG msg = {0};
    CHECK(pPeekMessageW(&msg, list, LB_RESETCONTENT, LB_DIR, PM_REMOVE));
    CHECK(msg.message == LB_RESETCONTENT);
    pDispatchMessageW(&msg);
    CHECK(pPeekMessageW(&msg, list, LB_DIR, LB_DIR, PM_NOREMOVE));
    CHECK(msg.message == LB_DIR && msg.lParam);
    CHECK(wcscmp((LPCWSTR)msg.lParam, L"*.*") == 0);
    CHECK(pSendMessageW(list, LB_GETCOUNT, 0, 0) == 0);
    pDispatchMessageW(&msg);
    LRESULT drives = pSendMessageW(list, LB_GETCOUNT, 0, 0);
    CHECK(drives > 0);
    CHECK(pPeekMessageW(&msg, list, LB_DIR, LB_DIR, PM_REMOVE));
    CHECK(wcscmp((LPCWSTR)msg.lParam, L"*.*") == 0);
    CHECK(pPostMessageA(list, LB_DIR, msg.wParam, msg.lParam));
    pDispatchMessageW(&msg);
    CHECK(pPeekMessageW(&msg, list, LB_DIR, LB_DIR, PM_REMOVE));
    CHECK(wcscmp((LPCWSTR)msg.lParam, L"*.*") == 0);
    pDispatchMessageA(&msg);
    CHECK(pSendMessageW(list, LB_GETCOUNT, 0, 0) == 3 * drives);

    HWND combo = pCreateWindowExW(0, L"ComboBox", NULL, WS_CHILD | CBS_DROPDOWNLIST, 12, 14, 180, 120, parent,
                                  (HMENU)2, NULL, NULL);
    CHECK(combo);
    pShowWindow(parent, SW_SHOWNOACTIVATE);
    pShowWindow(combo, SW_SHOWNA);
    COMBOBOXINFO info = {0};
    info.cbSize = sizeof(info);
    CHECK(pGetComboBoxInfo(combo, &info) && info.hwndList);
    HWND dropdown = info.hwndList;
    CHECK(pSendMessageW(combo, CB_ADDSTRING, 0, (LPARAM)L"First") == 0);
    CHECK(pSendMessageW(combo, CB_ADDSTRING, 0, (LPARAM)L"Second") == 1);
    CHECK(pSendMessageW(combo, CB_SETCURSEL, 0, 0) == 0);
    CHECK(pSendMessageW(combo, CB_SHOWDROPDOWN, TRUE, 0));
    CHECK(pGetCapture() == dropdown);
    int row = (int)pSendMessageW(dropdown, LB_GETITEMHEIGHT, 0, 0);
    CHECK(row > 4);
    POINT point = {8, row + 4};
    RECT field, client;
    CHECK(pGetWindowRect(combo, &field) && pGetClientRect(dropdown, &client));
    CHECK(pClientToScreen(dropdown, &point));
    CHECK(point.y >= field.bottom && pWindowFromPoint(point) == dropdown);
    HDC dc = pGetDC(dropdown);
    CHECK(dc);
    pSendMessageW(dropdown, WM_PRINTCLIENT, (WPARAM)dc, PRF_CLIENT);
    CHECK(read_pixel(dc, client.right - 5, 4) == pGetSysColor(COLOR_HIGHLIGHT));
    CHECK(read_pixel(dc, client.right - 5, row + 4) == pGetSysColor(COLOR_WINDOW));
    pReleaseDC(dropdown, dc);
    LPARAM second = MAKELPARAM(8, row + 4);
    pSendMessageW(dropdown, WM_MOUSEMOVE, 0, second);
    CHECK(pSendMessageW(combo, CB_GETCURSEL, 0, 0) == 1);
    pSendMessageW(dropdown, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(-4, -4));
    CHECK(!pGetCapture() && !pSendMessageW(combo, CB_GETDROPPEDSTATE, 0, 0));
    CHECK(pSendMessageW(combo, CB_GETCURSEL, 0, 0) == 0);
    CHECK(pSendMessageW(combo, CB_SHOWDROPDOWN, TRUE, 0));
    pSendMessageW(dropdown, WM_LBUTTONDOWN, MK_LBUTTON, second);
    pSendMessageW(dropdown, WM_LBUTTONUP, 0, second);
    CHECK(!pGetCapture() && !pSendMessageW(combo, CB_GETDROPPEDSTATE, 0, 0));
    CHECK(pSendMessageW(combo, CB_GETCURSEL, 0, 0) == 1);
    CHECK(pDestroyWindow(parent));
    puts("USER32 list input: ok");
    puts("PASS user32_list_input");
    return 0;
}
