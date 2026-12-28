// Private shell popup slots calling guest USER32 callbacks.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *track_fn)(HMENU, UINT, int, int, int, HWND, const RECT *);
typedef BOOL (WINAPI *track_ex_fn)(HMENU, UINT, int, int, HWND, LPTPMPARAMS);
typedef BOOL (WINAPI *end_fn)(void);
typedef HWND (WINAPI *parent_fn)(HWND, HWND);
typedef HRESULT (WINAPI *font_fn)(HWND, int);
typedef HANDLE (WINAPI *drop_fn)(HWND);
typedef BOOL (WINAPI *load_popup_fn)(HINSTANCE, LPCWSTR);

static unsigned seen;
static end_fn end_menu;
static WNDPROC previous;
static LRESULT CALLBACK owner_proc(HWND window, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
    case WM_ENTERMENULOOP: if (wp == 1) seen |= 1; break;
    case WM_INITMENU: seen |= 2; break;
    case WM_INITMENUPOPUP: seen |= 4; break;
    case WM_ENTERIDLE: if (wp == MSGF_MENU && lp && end_menu()) seen |= 8; break;
    case WM_UNINITMENUPOPUP: seen |= 16; break;
    case WM_EXITMENULOOP: if (wp == 1) seen |= 32; break;
    }
    return CallWindowProcW(previous, window, msg, wp, lp);
}

#define SLOT(n, type) ((type)(void *)GetProcAddress(shell, MAKEINTRESOURCEA(n)))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(shell && user);
    track_fn track = SLOT(427, track_fn);
    track_ex_fn track_ex = SLOT(428, track_ex_fn);
    end_menu = (end_fn)(void *)GetProcAddress(user, "EndMenu");
    parent_fn parent = SLOT(167, parent_fn);
    font_fn font = SLOT(220, font_fn);
    drop_fn drop = SLOT(221, drop_fn);
    load_popup_fn load = SLOT(177, load_popup_fn);
    CHECK(track && track_ex && end_menu && parent && font && drop && load);
    CHECK(!GetProcAddress(shell, "#427") && !GetProcAddress(shell, "TrackPopupMenuWrap"));
    CHECK(!GetProcAddress(shell, "#428") && !GetProcAddress(shell, "TrackPopupMenuExWrap"));
    CHECK(!load(NULL, NULL));
    HWND owner = CreateWindowExW(0, L"STATIC", NULL, 0, 0, 0, 140, 100, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(owner);
    HWND child = CreateWindowExW(0, L"BUTTON", NULL, WS_CHILD, 0, 0, 20, 10, owner, (HMENU)31, NULL, NULL);
    CHECK(child && GetParent(child) == owner);
    CHECK(parent(child, NULL) == NULL && GetParent(child) == NULL);
    CHECK((GetWindowLongW(child, GWL_STYLE) & (WS_CHILD | WS_POPUP)) == WS_POPUP);
    CHECK(parent(child, owner) == NULL && GetParent(child) == owner);
    CHECK(font(owner, 31) == S_OK);
    HANDLE handle = (HANDLE)SendMessageW(child, WM_GETFONT, 0, 0);
    CHECK(handle && GetPropA(owner, "PropDlgFont") == handle);
    SendMessageW(child, WM_SETFONT, 0, 0);
    CHECK(drop(owner) == handle && !drop(owner));
    previous = (WNDPROC)SetWindowLongPtrW(owner, GWLP_WNDPROC, (LONG_PTR)owner_proc);
    CHECK(previous && !end_menu());
    HMENU menu = CreatePopupMenu();
    CHECK(menu && AppendMenuW(menu, MF_STRING, 54, L"&Select"));
    CHECK(!track(NULL, TPM_RETURNCMD, 10, 10, 0, owner, NULL));
    CHECK(GetLastError() == ERROR_INVALID_MENU_HANDLE && !seen);
    unsigned char buffer[22] = {0};
    LPTPMPARAMS params = (LPTPMPARAMS)(void *)(buffer + 1);
    CHECK(!track_ex(menu, TPM_RETURNCMD, 10, 10, owner, params));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && !seen);
    buffer[1] = sizeof(TPMPARAMS);
    CHECK(!track_ex(menu, TPM_RETURNCMD, 10, 10, owner, params));
    CHECK(seen == 63 && !end_menu());
    seen = 0;
    CHECK(PostMessageW(owner, WM_KEYDOWN, VK_DOWN, 0));
    CHECK(PostMessageW(owner, WM_KEYDOWN, VK_RETURN, 0));
    CHECK(track(menu, TPM_RETURNCMD | TPM_NONOTIFY, 10, 10, 0, owner, NULL) == 54);
    MSG msg;
    CHECK(!seen && !PeekMessageW(&msg, owner, WM_COMMAND, WM_COMMAND, PM_REMOVE));
    CHECK(PostMessageW(owner, WM_CHAR, 's', 0));
    CHECK(track_ex(menu, 0, 10, 10, owner, NULL));
    CHECK(PeekMessageW(&msg, owner, WM_COMMAND, WM_COMMAND, PM_REMOVE));
    CHECK(msg.wParam == 54 && !msg.lParam);
    CHECK(DestroyMenu(menu) && DestroyWindow(owner));
    puts("PASS light_popup");
    return 0;
}
