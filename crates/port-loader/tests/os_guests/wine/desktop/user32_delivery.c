#undef _WIN32_WINNT
#include "check.h"

#define LOAD(name)                                                                      \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(user, #name); \
    CHECK(p##name != NULL)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user);
    LOAD(CreateWindowExW);
    LOAD(DestroyWindow);
    LOAD(IsGUIThread);
    LOAD(IsHungAppWindow);
    LOAD(GetProcessDefaultLayout);
    LOAD(SetProcessDefaultLayout);
    LOAD(GetWindowLongPtrW);
    LOAD(SetDoubleClickTime);
    LOAD(GetDoubleClickTime);
    LOAD(SwapMouseButton);
    LOAD(GetSystemMetrics);
    LOAD(SendMessageTimeoutA);
    LOAD(SendNotifyMessageA);
    LOAD(BroadcastSystemMessageExW);
    LOAD(CreateMenu);
    LOAD(AppendMenuW);
    LOAD(SetMenu);
    LOAD(GetMenuBarInfo);
    LOAD(GetMenuItemRect);
    LOAD(HiliteMenuItem);
    LOAD(MenuItemFromPoint);
    LOAD(PrivateExtractIconsW);
    LOAD(LoadIconW);
    LOAD(DestroyIcon);
    CHECK(pIsGUIThread(TRUE) && pIsGUIThread(FALSE));
    DWORD old_layout;
    CHECK(pGetProcessDefaultLayout(&old_layout));
    CHECK(pSetProcessDefaultLayout(LAYOUT_RTL));
    HWND h = pCreateWindowExW(0, L"Static", L"guest", WS_POPUP, 1, 1, 360, 170, NULL, NULL, NULL, NULL);
    CHECK(h != NULL);
    CHECK(pSetProcessDefaultLayout(old_layout));
    CHECK(pGetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_LAYOUTRTL);
    CHECK(!pIsHungAppWindow(h));

    UINT old_time = pGetDoubleClickTime();
    CHECK(pSetDoubleClickTime(9999) && pGetDoubleClickTime() == 5000);
    CHECK(pSetDoubleClickTime(0) && pGetDoubleClickTime() == 500);
    CHECK(pSetDoubleClickTime(old_time));
    BOOL swap = pSwapMouseButton(TRUE);
    CHECK(pGetSystemMetrics(SM_SWAPBUTTON));
    CHECK(pSwapMouseButton(swap));

    BYTE slot[sizeof(DWORD_PTR) + 2];
    memset(slot, 0x5a, sizeof(slot));
    DWORD_PTR result = 0;
    const char *text = "new \xc3\xa9";
    CHECK(pSendMessageTimeoutA(h, WM_SETTEXT, 0, (LPARAM)text, SMTO_BLOCK, 0, (DWORD_PTR *)(slot + 1)));
    memcpy(&result, slot + 1, sizeof(result));
    CHECK(result == 1);
    CHECK(pSendMessageTimeoutA(h, WM_GETTEXTLENGTH, 0, 0, 0, 0, &result));
    CHECK(result == strlen(text));
    char buffer[32] = {0};
    CHECK(pSendMessageTimeoutA(h, WM_GETTEXT, sizeof(buffer), (LPARAM)buffer, 0, 1, (DWORD_PTR *)(slot + 1)));
    memcpy(&result, slot + 1, sizeof(result));
    CHECK(result == strlen(text) && !strcmp(buffer, text));
    CHECK(slot[0] == 0x5a && slot[sizeof(slot) - 1] == 0x5a);
    CHECK(!pSendNotifyMessageA(h, WM_SETTEXT, 0, (LPARAM) "x"));
    CHECK(GetLastError() == ERROR_MESSAGE_SYNC_ONLY);
    CHECK(pSendNotifyMessageA(h, WM_NULL, 0, 0));
    DWORD mask = BSM_APPLICATIONS;
    CHECK(pBroadcastSystemMessageExW(BSF_QUERY, &mask, WM_NULL, 0, 0, NULL) == 1);
    CHECK(!pBroadcastSystemMessageExW(0x80000000u, &mask, WM_NULL, 0, 0, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HMENU menu = pCreateMenu();
    CHECK(menu);
    CHECK(pAppendMenuW(menu, MF_STRING, 17, L"&One"));
    CHECK(pAppendMenuW(menu, MF_STRING, 18, L"&Two"));
    CHECK(pSetMenu(h, menu));
    RECT r;
    CHECK(pGetMenuItemRect(h, menu, 0, &r));
    CHECK(r.right > r.left && r.bottom > r.top);
    POINT pt = {r.left, r.top};
    CHECK(pMenuItemFromPoint(h, menu, pt) == 0);
    CHECK(pHiliteMenuItem(h, menu, 17, MF_HILITE));
    MENUBARINFO info = {0};
    info.cbSize = sizeof(info);
    CHECK(pGetMenuBarInfo(h, OBJID_MENU, 1, &info));
    CHECK(info.hMenu == menu && info.fFocused && !memcmp(&info.rcBar, &r, sizeof(r)));
    CHECK(pDestroyWindow(h));
    CHECK(!pSendMessageTimeoutA(h, WM_NULL, 0, 0, 0, 1, &result));
    CHECK(result == 0 && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(shell != NULL);
    WCHAR system_shell[MAX_PATH] = {0};
    CHECK(GetModuleFileNameW(shell, system_shell, MAX_PATH));
    CHECK(pPrivateExtractIconsW(system_shell, 0, 0, 0, NULL, NULL, 0, 0) > 0);
    HICON pair[2] = {0};
    UINT ids[2] = {0};
    CHECK(pPrivateExtractIconsW(system_shell, -4, 32 | (16 << 16), 32 | (16 << 16), pair, ids, 2, 0) == 2);
    CHECK(ids[0] == 4 && ids[1] == 4 && pair[0] && pair[1] && pair[0] != pair[1]);
    CHECK(pDestroyIcon(pair[0]) && pDestroyIcon(pair[1]));
    HICON icon = pLoadIconW(shell, MAKEINTRESOURCEW(4));
    CHECK(icon && icon == pLoadIconW(shell, MAKEINTRESOURCEW(4)));
    CHECK(!pLoadIconW(shell, MAKEINTRESOURCEW(0xfffd)));
    puts("USER32 timed messages, menus and shell icons ok");
    puts("PASS user32_delivery");
    return 0;
}
