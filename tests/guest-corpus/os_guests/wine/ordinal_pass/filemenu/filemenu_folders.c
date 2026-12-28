// Exercise folder-backed menus and a guest callback in a fresh temporary tree.
#undef _WIN32_WINNT
#include "check.h"
#include <shlobj.h>

#define SLOT(n, name, result, ...) \
    result(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(n)); \
    CHECK(p##name && !GetProcAddress(shell, "FileMenu_" #name) && !GetProcAddress(shell, "#" #n))
#define LOAD(module, name) \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

typedef void(CALLBACK *notify_fn)(LPCITEMIDLIST, LPCITEMIDLIST);
static void(WINAPI *cancel_init)(void);
static BOOL(WINAPI *init_popup)(HMENU);
static __typeof__(&ILIsEqual) equal_pidl;
static HMENU active;
static LPITEMIDLIST expected;
static int calls;
static HMENU nested;
static int on_close;
static int(WINAPI *replace_rows)(HMENU, UINT, LPCITEMIDLIST, UINT, notify_fn);
static unsigned events;
static __typeof__(&DefWindowProcW) defproc;
static void(WINAPI *invalidate)(HMENU);
static LRESULT(WINAPI *measure_item)(HWND, MEASUREITEMSTRUCT *);
static LRESULT(WINAPI *draw_item)(HWND, DRAWITEMSTRUCT *);

static LRESULT CALLBACK owner_proc(HWND hwnd, UINT message, WPARAM wp, LPARAM lp) {
    if (message == WM_INITMENUPOPUP) {
        BOOL ok = init_popup((HMENU)wp);
        if (ok && (HMENU)wp == nested) events |= 1;
        return ok;
    }
    if (message == WM_MEASUREITEM) {
        MEASUREITEMSTRUCT *item = (void *)lp;
        measure_item(hwnd, item);
        if (item->itemWidth && item->itemHeight) events |= 2;
        return TRUE;
    }
    if (message == WM_DRAWITEM) {
        LRESULT ok = draw_item(hwnd, (void *)lp);
        if (ok) events |= 4;
        return ok;
    }
    if (message == WM_UNINITMENUPOPUP && (HMENU)wp == nested) {
        if (on_close == 1) invalidate(nested);
        if (on_close == 2)
            replace_rows(nested, 71, expected, SHCONTF_NONFOLDERS, NULL);
        events |= 8;
        return 0;
    }
    return defproc(hwnd, message, wp, lp);
}

static void CALLBACK first(LPCITEMIDLIST folder, LPCITEMIDLIST child) {
    if (folder && child && child->mkid.cb && equal_pidl(folder, expected) && !init_popup(active))
        calls++;
    cancel_init();
}

static int exercise(LPCWSTR path, LPCWSTR branch, LPCWSTR leaf) {
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(shell && user);
    SLOT(105, DrawItem, LRESULT, HWND, DRAWITEMSTRUCT *);
    SLOT(106, FindSubMenuByPidl, HMENU, HMENU, LPCITEMIDLIST);
    SLOT(107, GetLastSelectedItemPidls, BOOL, UINT, LPITEMIDLIST *, LPITEMIDLIST *);
    SLOT(108, HandleMenuChar, LRESULT, HMENU, WPARAM);
    SLOT(109, InitMenuPopup, BOOL, HMENU);
    SLOT(110, InsertUsingPidl, int, HMENU, UINT, LPCITEMIDLIST, UINT, UINT, notify_fn);
    SLOT(111, Invalidate, void, HMENU);
    SLOT(112, MeasureItem, LRESULT, HWND, MEASUREITEMSTRUCT *);
    SLOT(113, ReplaceUsingPidl, int, HMENU, UINT, LPCITEMIDLIST, UINT, notify_fn);
    SLOT(114, Create, HMENU, COLORREF, int, HBITMAP, int, UINT);
    SLOT(116, TrackPopupMenuEx, BOOL, HMENU, UINT, int, int, HWND, LPTPMPARAMS);
    SLOT(118, Destroy, void, HMENU);
    SLOT(120, AbortInitMenu, void, void);
    SLOT(124, AppendFilesForPidl, int, HMENU, LPCITEMIDLIST, BOOL);
    SLOT(125, AddFilesForPidl, int, HMENU, UINT, UINT, LPCITEMIDLIST, UINT, UINT, notify_fn);
    LOAD(shell, ILCreateFromPathW);
    LOAD(shell, ILCombine);
    LOAD(shell, ILFree);
    LOAD(shell, ILIsEqual);
    LOAD(shell, SHGetPathFromIDListW);
    LOAD(user, GetMenuItemCount);
    LOAD(user, GetMenuItemID);
    LOAD(user, GetMenuState);
    LOAD(user, IsMenu);
    LOAD(user, RegisterClassW);
    LOAD(user, UnregisterClassW);
    LOAD(user, DefWindowProcW);
    LOAD(user, CreateWindowExW);
    LOAD(user, PostMessageW);
    LOAD(user, DestroyWindow);
    defproc = pDefWindowProcW;
    invalidate = pInvalidate;
    replace_rows = pReplaceUsingPidl;
    measure_item = pMeasureItem;
    draw_item = pDrawItem;
    cancel_init = pAbortInitMenu;
    init_popup = pInitMenuPopup;
    equal_pidl = pILIsEqual;
    active = pCreate(CLR_INVALID, 0, NULL, 0, 0);
    expected = pILCreateFromPathW(path);
    LPITEMIDLIST sub = pILCreateFromPathW(branch);
    CHECK(active && expected && sub);
    UINT filter = SHCONTF_FOLDERS | SHCONTF_NONFOLDERS;
    CHECK(!pInsertUsingPidl(active, 11, NULL, 0, filter, NULL));
    CHECK(pAddFilesForPidl(active, 0, 11, expected, 0, filter, first) == 1);
    CHECK(calls == 1 && pGetMenuItemCount(active) == 1);
    CHECK(pReplaceUsingPidl(active, 12, expected, filter, NULL) == 2);
    CHECK(pGetMenuItemCount(active) == 2);
    nested = pFindSubMenuByPidl(active, sub);
    CHECK(nested && !pGetMenuItemCount(nested));
    CHECK(pInitMenuPopup(nested) && pGetMenuItemCount(nested) == 1);
    CHECK(pInitMenuPopup(nested) && pGetMenuItemCount(nested) == 1);
    CHECK(pHandleMenuChar(nested, 'l') == MAKELRESULT(0, MNC_EXECUTE));
    LPITEMIDLIST folder = (void *)1, file = (void *)2;
    CHECK(!pGetLastSelectedItemPidls(0, &folder, &folder) && folder == (void *)1);
    CHECK(pGetLastSelectedItemPidls(0, &folder, &file));
    pInvalidate(active);
    CHECK(!pIsMenu(nested) && pGetMenuItemCount(active) == 0);
    CHECK(folder && file && pILIsEqual(folder, sub));
    LPITEMIDLIST absolute = pILCombine(folder, file);
    WCHAR actual[MAX_PATH];
    CHECK(absolute && pSHGetPathFromIDListW(absolute, actual) && !lstrcmpiW(actual, leaf));
    pILFree(absolute);
    pILFree(folder);
    pILFree(file);
    folder = (void *)1;
    file = (void *)2;
    CHECK(!pGetLastSelectedItemPidls(0, &folder, &file));
    CHECK(folder == (void *)1 && file == (void *)2);
    CHECK(pInsertUsingPidl(active, 13, sub, 0, SHCONTF_NONFOLDERS, NULL) == 1);
    CHECK(pGetMenuItemID(active, 0) == 13);
    CHECK(pAppendFilesForPidl(active, expected, TRUE) == 0);
    CHECK(pGetMenuItemCount(active) == 3);
    CHECK(pGetMenuState(active, 2, MF_BYPOSITION) & MF_SEPARATOR);
    // Two rows in different folders share command 13. Selecting the last
    // file must retain the root folder, even with a trailing separator.
    CHECK(pGetMenuItemID(active, 1) == 13);
    WNDCLASSW wc = {.lpfnWndProc = owner_proc, .hInstance = GetModuleHandleW(NULL),
                    .lpszClassName = L"FileMenuGuestOwner"};
    CHECK(pRegisterClassW(&wc));
    HWND owner = pCreateWindowExW(0, wc.lpszClassName, NULL, 0, 0, 0, 120, 100, HWND_MESSAGE,
                                  NULL, wc.hInstance, NULL);
    CHECK(owner);
    CHECK(pPostMessageW(owner, WM_KEYDOWN, VK_END, 0));
    CHECK(pPostMessageW(owner, WM_KEYDOWN, VK_RETURN, 0));
    UINT flags = TPM_NONOTIFY | TPM_RETURNCMD;
    CHECK(pTrackPopupMenuEx(active, flags, 10, 10, owner, NULL) == 13);
    CHECK(pGetLastSelectedItemPidls(0, &folder, &file));
    CHECK(pILIsEqual(folder, expected));
    pILFree(folder);
    pILFree(file);
    CHECK(pPostMessageW(owner, WM_KEYDOWN, VK_ESCAPE, 0));
    CHECK(!pTrackPopupMenuEx(active, flags, 10, 10, owner, NULL));
    folder = (void *)1;
    file = (void *)2;
    CHECK(!pGetLastSelectedItemPidls(0, &folder, &file));
    CHECK(folder == (void *)1 && file == (void *)2);
    // WM_INITMENUPOPUP populates a lazy child whose first file has ID zero.
    // A zero return alone cannot distinguish this selection from cancellation.
    CHECK(pReplaceUsingPidl(active, 19, expected, SHCONTF_FOLDERS, NULL) == 1);
    nested = pFindSubMenuByPidl(active, sub);
    CHECK(nested && pGetMenuItemCount(nested) == 0);
    // Teardown can also replace the item with a same-sized row from a
    // different folder. A recycled itemData address must not select it.
    for (on_close = 0; on_close != 3; ++on_close) {
        events = 0;
        CHECK(pPostMessageW(owner, WM_KEYDOWN, VK_HOME, 0));
        CHECK(pPostMessageW(owner, WM_KEYDOWN, VK_RIGHT, 0));
        CHECK(pPostMessageW(owner, WM_KEYDOWN, VK_RETURN, 0));
        CHECK(!pTrackPopupMenuEx(active, TPM_RETURNCMD, 10, 10, owner, NULL));
        CHECK(!GetLastError() && events == 15);
        folder = file = NULL;
        BOOL selected = pGetLastSelectedItemPidls(0, &folder, &file);
        if (on_close) {
            CHECK(!selected && !folder && !file);
            if (on_close == 1) CHECK(!pGetMenuItemCount(nested));
            else CHECK(pGetMenuItemCount(nested) == 1 && pGetMenuItemID(nested, 0) == 71);
        } else {
            CHECK(selected && folder && file && pGetMenuItemID(nested, 0) == 0);
            CHECK(pILIsEqual(folder, sub));
            absolute = pILCombine(folder, file);
            CHECK(absolute && pSHGetPathFromIDListW(absolute, actual) && !lstrcmpiW(actual, leaf));
            pILFree(absolute);
            pILFree(folder);
            pILFree(file);
        }
    }
    CHECK(pDestroyWindow(owner) && pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    pInvalidate(active);
    CHECK(pGetMenuItemCount(active) == 0);
    pILFree(expected);
    pILFree(sub);
    pDestroy(active);
    CHECK(!pIsMenu(active));
    return 0;
}

static BOOL make_file(LPCWSTR path) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    return h != INVALID_HANDLE_VALUE && CloseHandle(h);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    WCHAR tmp[MAX_PATH], root[MAX_PATH], child[MAX_PATH], file[MAX_PATH], leaf[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, tmp);
    CHECK(n && n + 36 < MAX_PATH);
    CHECK(GetTempFileNameW(tmp, L"pfm", 0, root) && DeleteFileW(root));
    CHECK(CreateDirectoryW(root, NULL));
    lstrcatW(lstrcpyW(child, root), L"\\Branch");
    lstrcatW(lstrcpyW(file, root), L"\\Root.txt");
    lstrcatW(lstrcpyW(leaf, child), L"\\Leaf.dat");
    BOOL has_child = CreateDirectoryW(child, NULL);
    BOOL has_file = has_child && make_file(file);
    BOOL made = has_file && make_file(leaf);
    int status = made ? exercise(root, child, leaf) : 1;
    BOOL cleaned = !made || DeleteFileW(leaf);
    if (has_file) cleaned &= DeleteFileW(file);
    if (has_child) cleaned &= RemoveDirectoryW(child);
    cleaned &= RemoveDirectoryW(root);
    CHECK(made && cleaned && !status);
    puts("PASS filemenu_folders");
    return 0;
}
