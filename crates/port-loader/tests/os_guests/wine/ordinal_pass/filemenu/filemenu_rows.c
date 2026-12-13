// Real private USER32 menus and a memory DC. No on-screen interaction.
#undef _WIN32_WINNT
#include "check.h"

#define SLOT(n, name, result, ...) \
    result(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(n)); \
    CHECK(p##name && !GetProcAddress(shell, "FileMenu_" #name) && !GetProcAddress(shell, "#" #n))
#define LOAD(module, name) \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(shell && user && gdi);
    SLOT(104, DeleteAllItems, BOOL, HMENU);
    SLOT(105, DrawItem, LRESULT, HWND, DRAWITEMSTRUCT *);
    SLOT(108, HandleMenuChar, LRESULT, HMENU, WPARAM);
    SLOT(112, MeasureItem, LRESULT, HWND, MEASUREITEMSTRUCT *);
    SLOT(114, Create, HMENU, COLORREF, int, HBITMAP, int, UINT);
    SLOT(115, AppendItem, BOOL, HMENU, LPCWSTR, UINT, int, HMENU, int);
    SLOT(116, TrackPopupMenuEx, BOOL, HMENU, UINT, int, int, HWND, LPTPMPARAMS);
    SLOT(117, DeleteItemByCmd, BOOL, HMENU, UINT);
    SLOT(118, Destroy, void, HMENU);
    SLOT(140, DeleteItemByIndex, BOOL, HMENU, UINT);
    SLOT(141, DeleteItemByFirstID, BOOL, HMENU, UINT);
    SLOT(142, DeleteSeparator, BOOL, HMENU);
    SLOT(143, EnableItemByCmd, BOOL, HMENU, UINT, BOOL);
    SLOT(144, GetItemExtent, DWORD, HMENU, UINT);
    CHECK(!GetProcAddress(shell, "FileMenu_AppendItemAW"));
    LOAD(user, GetMenuItemInfoW);
    LOAD(user, InsertMenuItemW);
    LOAD(user, SetMenuItemInfoW);
    LOAD(user, GetMenuItemCount);
    LOAD(user, GetMenuState);
    LOAD(user, GetSubMenu);
    LOAD(user, IsMenu);
    LOAD(user, GetSysColor);
    LOAD(gdi, CreateCompatibleDC);
    LOAD(gdi, CreateBitmap);
    LOAD(gdi, SelectObject);
    LOAD(gdi, GetPixel);
    LOAD(gdi, DeleteObject);
    LOAD(gdi, DeleteDC);

    HMENU menu = pCreate(RGB(1, 2, 3), 5, NULL, -1, 0);
    HMENU child = pCreate(CLR_INVALID, 0, NULL, 0, 0);
    CHECK(menu && child && pIsMenu(menu));
    CHECK(!pAppendItem(menu, NULL, 5, -1, NULL, 0));
    CHECK(!pAppendItem(menu, L"cycle", 5, -1, menu, 0));
    CHECK(pGetMenuItemCount(menu) == 0);
    BYTE title[sizeof(L"&Open") + 1];
    memcpy(title + 1, L"&Open", sizeof(L"&Open"));
    CHECK(pAppendItem(menu, (LPCWSTR)(title + 1), 0x81234567u, -1, NULL, 27));
    memset(title, 0, sizeof(title));
    CHECK(pAppendItem(menu, MAKEINTRESOURCEW(1), 0, -1, NULL, 0));
    CHECK(pAppendItem(menu, L"Nested", 55, -1, child, 0));
    CHECK(pAppendItem(child, L"Child", 77, -1, NULL, 0));
    CHECK(pGetMenuItemCount(menu) == 3 && pGetSubMenu(menu, 2) == child);
    CHECK(pHandleMenuChar(menu, 'o') == MAKELRESULT(0, MNC_EXECUTE));
    CHECK(pEnableItemByCmd(menu, 0x81234567u, FALSE));
    CHECK(pGetMenuState(menu, 0, MF_BYPOSITION) & MF_DISABLED);
    CHECK(!pHandleMenuChar(menu, 'O') && !pEnableItemByCmd(menu, 123, TRUE));
    CHECK(pEnableItemByCmd(menu, 0x81234567u, TRUE));
    MENUITEMINFOW info = {.cbSize = sizeof(info), .fMask = MIIM_DATA | MIIM_FTYPE | MIIM_ID};
    CHECK(pGetMenuItemInfoW(menu, 0, TRUE, &info));
    CHECK(info.wID == 0x81234567u && info.fType == MFT_OWNERDRAW && info.dwItemData);

    // Copying the caller-visible itemData into another menu does not move
    // ownership or grant access to the original row's dimensions.
    CHECK(pInsertMenuItemW(child, 1, TRUE, &info));
    CHECK(!pGetItemExtent(child, 1) && !pHandleMenuChar(child, 'o'));
    CHECK(pDeleteItemByIndex(child, 1));
    // An ordinary USER32 caption can retain the old itemData address, but
    // must no longer execute the owner-drawn caption's mnemonic.
    MENUITEMINFOW plain = {.cbSize = sizeof(plain), .fMask = MIIM_FTYPE | MIIM_STRING,
                           .dwTypeData = L"Different"};
    CHECK(pSetMenuItemInfoW(menu, 0, TRUE, &plain));
    CHECK(!pGetItemExtent(menu, 0) && !pHandleMenuChar(menu, 'o'));
    CHECK(pSetMenuItemInfoW(menu, 0, TRUE, &info));
    CHECK(pHandleMenuChar(menu, 'O') == MAKELRESULT(0, MNC_EXECUTE));

    MEASUREITEMSTRUCT m = {.CtlType = ODT_MENU, .itemData = info.dwItemData};
    BYTE raw[sizeof(m) + 2];
    memset(raw, 0xee, sizeof(raw));
    memcpy(raw + 1, &m, sizeof(m));
    CHECK(!pMeasureItem(NULL, (MEASUREITEMSTRUCT *)(raw + 1)));
    memcpy(&m, raw + 1, sizeof(m));
    CHECK(raw[0] == 0xee && raw[sizeof(raw) - 1] == 0xee && m.itemWidth > 37 && m.itemHeight >= 27);
    CHECK(pGetItemExtent(menu, 0) == (DWORD)MAKELONG(m.itemHeight, m.itemWidth));
    HDC dc = pCreateCompatibleDC(NULL);
    HBITMAP bitmap = pCreateBitmap(128, 32, 1, 32, NULL);
    CHECK(dc && bitmap);
    HGDIOBJ old = pSelectObject(dc, bitmap);
    CHECK(old);
    DRAWITEMSTRUCT d = {.CtlType = ODT_MENU, .itemState = ODS_SELECTED, .hDC = dc,
                        .rcItem = {0, 0, 128, 27}, .itemData = info.dwItemData};
    CHECK(pDrawItem(NULL, &d));
    CHECK(pGetPixel(dc, 2, 3) == RGB(1, 2, 3));
    CHECK(pGetPixel(dc, 10, 3) == pGetSysColor(COLOR_HIGHLIGHT));
    CHECK(!pTrackPopupMenuEx(menu, TPM_RETURNCMD, 0, 0, NULL, NULL));
    CHECK(!pDeleteItemByIndex(menu, 3));
    CHECK(pDeleteSeparator(menu) && !pDeleteSeparator(menu));
    CHECK(pDeleteItemByCmd(menu, 77) && !pDeleteItemByCmd(menu, 77));
    CHECK(pDeleteItemByFirstID(menu, 0x81234567u) && !pDrawItem(NULL, &d));
    m.itemHeight = 1234;
    CHECK(!pMeasureItem(NULL, &m) && m.itemHeight == 1234);
    CHECK(pSelectObject(dc, old) == bitmap && pDeleteObject(bitmap) && pDeleteDC(dc));
    CHECK(pDeleteItemByIndex(menu, 0) && !pIsMenu(child));
    CHECK(pDeleteAllItems(menu) && pGetMenuItemCount(menu) == 0);
    pDestroy(menu);
    CHECK(!pIsMenu(menu) && !pDeleteAllItems(menu));
    puts("PASS filemenu_rows");
    return 0;
}
