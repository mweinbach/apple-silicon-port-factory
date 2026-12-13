#undef _WIN32_WINNT
#include "check.h"

#define LOAD(name)                                                                      \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(user, #name); \
    CHECK(p##name != NULL)

typedef void(WINAPI *calc_scroll_fn)(HWND, int);
typedef void(WINAPI *scroll_children_fn)(HWND, UINT, WPARAM, LPARAM);
static WNDPROC default_child;
static LPARAM param_seen;
static DWORD style_seen;

static LRESULT CALLBACK document(HWND wnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NCCREATE && lp) {
        const CREATESTRUCTW *cs = (const CREATESTRUCTW *)lp;
        const MDICREATESTRUCTW *args = (const MDICREATESTRUCTW *)cs->lpCreateParams;
        if (args) {
            param_seen = args->lParam;
            style_seen = args->style;
        }
    }
    return default_child(wnd, msg, wp, lp);
}

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user);
    LOAD(CreateWindowExW);
    LOAD(CreateMDIWindowA);
    LOAD(CreateMDIWindowW);
    LOAD(DefMDIChildProcA);
    LOAD(DefMDIChildProcW);
    LOAD(DefFrameProcA);
    LOAD(DefFrameProcW);
    LOAD(TranslateMDISysAccel);
    LOAD(SendMessageA);
    LOAD(SendMessageW);
    LOAD(RegisterClassExW);
    LOAD(UnregisterClassW);
    LOAD(GetWindowTextW);
    LOAD(GetParent);
    LOAD(GetDlgCtrlID);
    LOAD(IsWindow);
    LOAD(DestroyWindow);
    LOAD(GetScrollRange);
    LOAD(GetScrollPos);
    LOAD(CreateMenu);
    LOAD(SetMenu);
    LOAD(GetSubMenu);
    LOAD(GetSystemMenu);
    LOAD(GetMenuItemInfoW);
    LOAD(CreatePopupMenu);
    LOAD(DestroyMenu);
    LOAD(GetMenuItemCount);
    LOAD(GetMenuItemID);
    calc_scroll_fn calculate = (calc_scroll_fn)(void *)GetProcAddress(user, "CalcChildScroll");
    scroll_children_fn scroll = (scroll_children_fn)(void *)GetProcAddress(user, "ScrollChildren");
    CHECK(calculate && scroll);
    default_child = pDefMDIChildProcW;

    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = document;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"MdiProbeDocument";
    CHECK(pRegisterClassExW(&wc));
    HWND frame = pCreateWindowExW(0, L"Static", L"Frame", WS_POPUP, 0, 0, 400, 300, NULL, NULL, NULL, NULL);
    CHECK(frame);
    HMENU bar = pCreateMenu();
    CHECK(bar && pSetMenu(frame, bar));
    CLIENTCREATESTRUCT ccs = {pCreatePopupMenu(), 700};
    CHECK(ccs.hWindowMenu);
    HWND client = pCreateWindowExW(0, L"MDICLIENT", NULL, WS_CHILD | WS_VISIBLE | WS_HSCROLL | WS_VSCROLL, 0,
                                   0, 400, 300, frame, (HMENU)10, wc.hInstance, &ccs);
    CHECK(client);
    const LPARAM token = (LPARAM)UINT64_C(0x2468ace0f00dfeed);
    CHECK(!pCreateMDIWindowW(wc.lpszClassName, L"Invalid", 0, 0, 0, 0, 0, frame, wc.hInstance, token));
    HWND one = pCreateMDIWindowW(wc.lpszClassName, L"First", WS_THICKFRAME, CW_USEDEFAULT, CW_USEDEFAULT, 640,
                                 540, client, wc.hInstance, token);
    CHECK(one && pGetParent(one) == client);
    CHECK(param_seen == token && style_seen == WS_THICKFRAME);
    CHECK(pGetDlgCtrlID(one) == 700);
    CHECK(pSendMessageW(client, WM_MDIGETACTIVE, 0, 0) == (LRESULT)one);
    calculate(client, SB_BOTH);
    int low = -1, high = -1;
    CHECK(pGetScrollRange(client, SB_HORZ, &low, &high));
    CHECK(low == 0 && high >= 240);
    scroll(client, WM_HSCROLL, SB_THUMBPOSITION, 14);
    CHECK(pGetScrollPos(client, SB_HORZ) == 14);

    MDICREATESTRUCTA extra = {"MdiProbeDocument", "Second", wc.hInstance, 2, 4, 120, 100, 0, token + 1};
    BYTE raw[sizeof(extra) + 2];
    memset(raw, 0x5a, sizeof(raw));
    memcpy(raw + 1, &extra, sizeof(extra));
    HWND two = (HWND)pSendMessageA(client, WM_MDICREATE, 0, (LPARAM)(raw + 1));
    CHECK(two && param_seen == token + 1 && style_seen == 0);
    CHECK(raw[0] == 0x5a && raw[sizeof(raw) - 1] == 0x5a);
    CHECK(pGetDlgCtrlID(two) == 701);
    CHECK(pGetMenuItemCount(ccs.hWindowMenu) == 3);
    CHECK(pGetMenuItemID(ccs.hWindowMenu, 2) == 701);
    CHECK(pSendMessageW(client, WM_MDIGETACTIVE, 0, 0) == (LRESULT)two);
    pDefFrameProcA(frame, client, WM_COMMAND, 700, 0);
    CHECK(pSendMessageA(client, WM_MDIGETACTIVE, 0, 0) == (LRESULT)one);
    pSendMessageW(client, WM_MDINEXT, (WPARAM)one, 0);
    CHECK(pSendMessageW(client, WM_MDIGETACTIVE, 0, 0) == (LRESULT)two);
    pSendMessageW(client, WM_MDIMAXIMIZE, (WPARAM)two, 0);
    BOOL maximized = FALSE;
    CHECK(pSendMessageW(client, WM_MDIGETACTIVE, 0, (LPARAM)&maximized) == (LRESULT)two && maximized);
    CHECK(pGetMenuItemCount(bar) == 4);
    CHECK(pGetSubMenu(bar, 0) == pGetSystemMenu(two, FALSE));
    CHECK(pGetMenuItemID(bar, 1) == SC_MINIMIZE);
    CHECK(pGetMenuItemID(bar, 2) == SC_RESTORE);
    CHECK(pGetMenuItemID(bar, 3) == SC_CLOSE);
    MENUITEMINFOW menuinfo = {0};
    menuinfo.cbSize = sizeof(menuinfo);
    menuinfo.fMask = MIIM_BITMAP;
    CHECK(pGetMenuItemInfoW(bar, 2, TRUE, &menuinfo));
    CHECK(menuinfo.hbmpItem == HBMMENU_MBAR_RESTORE);
    CHECK(pDefFrameProcW(frame, client, WM_SETTEXT, 0, (LPARAM)L"Editor"));
    CHECK(pDefMDIChildProcA(two, WM_SETTEXT, 0, (LPARAM) "Renamed"));
    WCHAR title[64] = {0};
    CHECK(pGetWindowTextW(frame, title, 64) > 0 && wcscmp(title, L"Editor - [Renamed]") == 0);
    pSendMessageW(client, WM_MDIRESTORE, (WPARAM)two, 0);
    CHECK(pGetMenuItemCount(bar) == 0);
    CHECK(pGetWindowTextW(frame, title, 64) == 6 && wcscmp(title, L"Editor") == 0);
    MSG msg = {0};
    msg.message = WM_MOUSEMOVE;
    CHECK(!pTranslateMDISysAccel(client, &msg));
    HWND three =
        pCreateMDIWindowA("MdiProbeDocument", "Third", 0, 1, 1, 100, 90, client, wc.hInstance, token + 2);
    CHECK(three && param_seen == token + 2);
    pSendMessageW(three, WM_CLOSE, 0, 0);
    CHECK(!pIsWindow(three));
    pSendMessageA(client, WM_MDIDESTROY, (WPARAM)one, 0);
    CHECK(!pIsWindow(one));
    CHECK(pDestroyWindow(frame));
    CHECK(!pIsWindow(two) && !pIsWindow(client));
    CHECK(pDestroyMenu(ccs.hWindowMenu));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    puts("USER32 MDI: ok");
    puts("PASS user32_mdi");
    return 0;
}
