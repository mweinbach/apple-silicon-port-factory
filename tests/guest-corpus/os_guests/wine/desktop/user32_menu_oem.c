#undef _WIN32_WINNT
#define UNICODE
#include "check.h"
#define LOAD(m, f)                                                         \
    __typeof__(&f) p##f = (__typeof__(&f))(void *)GetProcAddress((m), #f); \
    CHECK(p##f)
#define COOKIE ((ULONG_PTR)0x4050607021413151ULL)
typedef UINT(WINAPI *DrawBar)(HWND, HDC, RECT *, HMENU, HFONT);
static DrawBar draw;
static __typeof__(&DefWindowProcW) defproc;
static __typeof__(&FillRect) fill;
static __typeof__(&GetMenuItemCount) items;
static HBRUSH brush;
static unsigned measured, drawn;
static LRESULT CALLBACK proc(HWND window, UINT message, WPARAM wp, LPARAM lp) {
    if (message == WM_MEASUREITEM) {
        MEASUREITEMSTRUCT *m = (MEASUREITEMSTRUCT *)lp;
        if (!m || wp || m->CtlType != ODT_MENU || m->CtlID || m->itemID != 71 || m->itemData != COOKIE ||
            m->itemWidth || m->itemHeight)
            return FALSE;
        m->itemWidth = 13;
        m->itemHeight = 7;
        measured++;
        return TRUE;
    }
    if (message == WM_DRAWITEM) {
        DRAWITEMSTRUCT *d = (DRAWITEMSTRUCT *)lp;
        if (!d || wp || d->CtlType != ODT_MENU || d->itemID != 71 || d->itemAction != ODA_DRAWENTIRE ||
            d->itemData != COOKIE ||
            d->itemState != (ODS_DEFAULT | ODS_GRAYED | ODS_DISABLED | ODS_CHECKED | ODS_SELECTED) ||
            d->rcItem.left != 3 || d->rcItem.right != 16 || d->rcItem.bottom - d->rcItem.top != 7 ||
            items((HMENU)d->hwndItem) != 1)
            return FALSE;
        RECT nested = d->rcItem;
        if (draw(window, d->hDC, &nested, (HMENU)d->hwndItem, NULL))
            return FALSE;
        drawn++;
        return fill(d->hDC, &d->rcItem, brush) != 0;
    }
    return defproc(window, message, wp, lp);
}
int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(u && g);
    LOAD(u, DefWindowProcW);
    LOAD(u, RegisterClassW);
    LOAD(u, CreateWindowExW);
    LOAD(u, DestroyWindow);
    LOAD(u, UnregisterClassW);
    LOAD(u, GetMenuItemCount);
    LOAD(u, FillRect);
    LOAD(u, InsertMenuItemW);
    LOAD(u, AppendMenuW);
    LOAD(u, CreateMenu);
    LOAD(u, DestroyMenu);
    LOAD(u, GetSysColor);
    LOAD(u, GetSystemMetrics);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateBitmap);
    LOAD(g, SelectObject);
    LOAD(g, GetPixel);
    LOAD(g, CreateSolidBrush);
    LOAD(g, DeleteObject);
    LOAD(g, DeleteDC);
    draw = (DrawBar)(void *)GetProcAddress(u, "DrawMenuBarTemp");
    CHECK(draw);
    defproc = pDefWindowProcW;
    fill = pFillRect;
    items = pGetMenuItemCount;
    HDC dc = pCreateCompatibleDC(NULL);
    HBITMAP bm = pCreateBitmap(256, 48, 1, 32, NULL);
    HGDIOBJ old = pSelectObject(dc, bm);
    CHECK(dc && bm && old);
    HMENU menu = pCreateMenu();
    CHECK(menu);
    HBITMAP special[] = {HBMMENU_SYSTEM,        HBMMENU_MBAR_RESTORE,  HBMMENU_MBAR_MINIMIZE,
                         HBMMENU_MBAR_CLOSE,    HBMMENU_MBAR_CLOSE_D,  HBMMENU_MBAR_MINIMIZE_D,
                         HBMMENU_POPUP_CLOSE,   HBMMENU_POPUP_RESTORE, HBMMENU_POPUP_MAXIMIZE,
                         HBMMENU_POPUP_MINIMIZE};
    for (unsigned i = 0; i < sizeof(special) / sizeof(special[0]); i++)
        CHECK(pAppendMenuW(menu, MF_BITMAP, i + 1, (LPCWSTR)special[i]));
    BYTE unaligned[sizeof(RECT) + 2];
    memset(unaligned, 0xa5, sizeof(unaligned));
    RECT box = {3, 4, 227, 40};
    memcpy(unaligned + 1, &box, sizeof(box));
    CHECK(draw(NULL, dc, (RECT *)(unaligned + 1), menu, NULL) == (UINT)pGetSystemMetrics(SM_CYMENU));
    CHECK(unaligned[0] == 0xa5 && unaligned[sizeof(unaligned) - 1] == 0xa5);
    unsigned x = 3;
    for (unsigned i = 0; i < 10; i++) {
        unsigned width =
            i < 6 ? (unsigned)pGetSystemMetrics(SM_CYMENU) - 4 : (unsigned)pGetSystemMetrics(SM_CXMENUSIZE);
        unsigned painted = 0;
        for (unsigned y = 5; y < 5 + width; y++)
            for (unsigned dx = 0; dx < width; dx++)
                painted += pGetPixel(dc, x + dx, y) != pGetSysColor(COLOR_MENU);
        CHECK(painted);
        x += width;
    }
    CHECK(pDestroyMenu(menu));
    HINSTANCE module = GetModuleHandleW(NULL);
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = proc;
    wc.hInstance = module;
    wc.lpszClassName = L"CallbackMenuBar";
    CHECK(pRegisterClassW(&wc));
    HWND window =
        pCreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 20, 30, HWND_MESSAGE, NULL, module, NULL);
    CHECK(window);
    menu = pCreateMenu();
    CHECK(menu);
    MENUITEMINFOW info = {0};
    info.cbSize = sizeof(info);
    info.fMask = MIIM_ID | MIIM_STATE | MIIM_BITMAP | MIIM_DATA;
    info.fState = MFS_DEFAULT | MFS_HILITE | MFS_CHECKED | MFS_DISABLED;
    info.wID = 71;
    info.dwItemData = COOKIE;
    info.hbmpItem = HBMMENU_CALLBACK;
    CHECK(pInsertMenuItemW(menu, 0, TRUE, &info));
    brush = pCreateSolidBrush(0x335577);
    CHECK(brush);
    CHECK(!draw(NULL, dc, &box, menu, NULL));
    CHECK(!measured && !drawn);
    CHECK(draw(window, dc, &box, menu, NULL));
    CHECK(measured == 1 && drawn == 1);
    CHECK(pGetPixel(dc, 8, 14) == 0x335577);
    CHECK(pGetPixel(dc, 18, 14) == pGetSysColor(COLOR_MENU));
    CHECK(pDestroyMenu(menu));
    CHECK(pDestroyWindow(window));
    CHECK(pUnregisterClassW(wc.lpszClassName, module));
    CHECK(pSelectObject(dc, old) == bm);
    CHECK(pDeleteObject(brush));
    CHECK(pDeleteObject(bm));
    CHECK(pDeleteDC(dc));
    puts("PASS user32_menu_oem");
    return 0;
}
