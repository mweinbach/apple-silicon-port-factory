#undef _WIN32_WINNT
#include "check.h"

/* Exercise Win64 owner-draw structures, guest callbacks and reentry from a
 * comparison, plus the edit word-break callback and undo. No host clipboard. */
#define LOAD(module, name)                                                                \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

static const ULONG_PTR payload = 0x1234567890000000ull;
static WNDPROC fallback;
static __typeof__(&SendMessageW) send;
static __typeof__(&SetPixel) pixel;
static HWND list;
static unsigned comparisons, draws, deletes, breaks;
static int failed;
static ULONG_PTR deleted[2];

static LRESULT CALLBACK parent_proc(HWND wnd, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
    case WM_MEASUREITEM: {
        MEASUREITEMSTRUCT *item = (MEASUREITEMSTRUCT *)lp;
        if (wp != 12 || item->CtlID != 12 || item->CtlType != ODT_LISTBOX)
            failed = 1;
        item->itemHeight = 23;
        return TRUE;
    }
    case WM_COMPAREITEM: {
        COMPAREITEMSTRUCT *item = (COMPAREITEMSTRUCT *)lp;
        if (wp != 12 || item->CtlID != 12 || item->CtlType != ODT_LISTBOX || item->hwndItem != list ||
            item->itemID2 != (UINT)-1 ||
            send(list, LB_GETITEMDATA, item->itemID1, 0) != (LRESULT)item->itemData1)
            failed = 2;
        comparisons++;
        if (item->itemData2 == payload + 3)
            send(list, LB_RESETCONTENT, 0, 0);
        return (item->itemData1 > item->itemData2) - (item->itemData1 < item->itemData2);
    }
    case WM_DRAWITEM: {
        const DRAWITEMSTRUCT *item = (DRAWITEMSTRUCT *)lp;
        if (wp != 12 || item->CtlID != 12 || item->CtlType != ODT_LISTBOX || item->hwndItem != list ||
            item->itemAction != ODA_DRAWENTIRE || item->itemData != payload + item->itemID + 1 ||
            item->rcItem.top != 23 * (int)item->itemID)
            failed = 3;
        if ((item->itemState & ODS_SELECTED) != 0 && item->itemID == 0) {
            if (pixel(item->hDC, 2, 2, RGB(11, 61, 86)) != RGB(11, 61, 86))
                failed = 4;
        }
        draws++;
        return TRUE;
    }
    case WM_DELETEITEM: {
        const DELETEITEMSTRUCT *item = (DELETEITEMSTRUCT *)lp;
        if (wp != 12 || item->CtlID != 12 || item->CtlType != ODT_LISTBOX || item->hwndItem != list ||
            deletes >= 2)
            failed = 5;
        else
            deleted[deletes++] = item->itemData;
        return TRUE;
    }
    default:
        return fallback(wnd, msg, wp, lp);
    }
}

static int CALLBACK word_break(LPWSTR text, int index, int count, int code) {
    if (index != 2 || count != 7 || text[0] != L'a' || text[6] != L'g')
        failed = 6;
    if (code == WB_LEFT) {
        breaks |= 1;
        return 1;
    }
    if (code == WB_RIGHT) {
        breaks |= 2;
        return 5;
    }
    failed = 7;
    return 0;
}

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll"), gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(user && gdi);
    LOAD(user, RegisterClassExW);
    LOAD(user, UnregisterClassW);
    LOAD(user, DefWindowProcW);
    LOAD(user, SendMessageW);
    LOAD(user, CreateWindowExW);
    LOAD(user, DestroyWindow);
    LOAD(user, GetWindowTextW);
    LOAD(gdi, CreateCompatibleDC);
    LOAD(gdi, CreateCompatibleBitmap);
    LOAD(gdi, SelectObject);
    LOAD(gdi, DeleteDC);
    LOAD(gdi, DeleteObject);
    LOAD(gdi, SetPixel);
    LOAD(gdi, GetPixel);
    fallback = pDefWindowProcW;
    send = pSendMessageW;
    pixel = pSetPixel;
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpfnWndProc = parent_proc;
    wc.lpszClassName = L"OwnerDrawProbe";
    CHECK(pRegisterClassExW(&wc));
    HWND parent =
        pCreateWindowExW(0, wc.lpszClassName, L"", WS_POPUP, 0, 0, 300, 250, NULL, NULL, wc.hInstance, NULL);
    CHECK(parent);
    list = pCreateWindowExW(0, L"ListBox", L"", WS_CHILD | LBS_SORT | LBS_OWNERDRAWVARIABLE, 0, 0, 180, 120,
                            parent, (HMENU)12, wc.hInstance, NULL);
    CHECK(list);
    CHECK(send(list, LB_ADDSTRING, 0, payload + 2) == 0);
    CHECK(send(list, LB_ADDSTRING, 0, payload + 1) == 0);
    CHECK(comparisons == 1 && !failed);
    CHECK(send(list, LB_GETITEMHEIGHT, 1, 0) == 23);
    CHECK(send(list, LB_FINDSTRINGEXACT, 0, payload + 2) == 1);
    CHECK(send(list, LB_SETCURSEL, 0, 0) == 0);
    /* The window tree is intentionally hidden. A child GetDC inherits its
     * hidden parent's empty clip. Print to an explicit offscreen target. */
    HDC dc = pCreateCompatibleDC(NULL);
    CHECK(dc);
    HBITMAP bitmap = pCreateCompatibleBitmap(dc, 180, 120);
    CHECK(bitmap);
    HGDIOBJ old = pSelectObject(dc, bitmap);
    CHECK(old && old != HGDI_ERROR);
    CHECK(!failed);
    send(list, WM_PRINTCLIENT, (WPARAM)dc, PRF_CLIENT);
    CHECK(draws == 2);
    CHECK(failed != 3);
    CHECK(!failed);
    CHECK(pGetPixel(dc, 2, 2) == RGB(11, 61, 86));
    CHECK(pSelectObject(dc, old) == bitmap);
    CHECK(pDeleteObject(bitmap));
    CHECK(pDeleteDC(dc));
    CHECK(send(list, LB_ADDSTRING, 0, payload + 3) == LB_ERR);
    CHECK(send(list, LB_GETCOUNT, 0, 0) == 0);
    CHECK(deletes == 2 && deleted[0] == payload + 2 && deleted[1] == payload + 1 && !failed);

    HWND edit = pCreateWindowExW(0, L"Edit", L"abcdefg", WS_CHILD | ES_AUTOHSCROLL, 0, 0, 200, 24, parent,
                                 (HMENU)15, wc.hInstance, NULL);
    CHECK(edit);
    send(edit, EM_SETWORDBREAKPROC, 0, (LPARAM)word_break);
    CHECK(send(edit, EM_GETWORDBREAKPROC, 0, 0) == (LRESULT)word_break);
    LPARAM pt = send(edit, EM_POSFROMCHAR, 2, 0);
    CHECK(pt != -1);
    send(edit, WM_LBUTTONDBLCLK, MK_LBUTTON, pt);
    send(edit, WM_LBUTTONUP, 0, pt);
    CHECK(breaks == 3 && !failed && send(edit, EM_GETSEL, 0, 0) == MAKELONG(1, 5));
    send(edit, EM_REPLACESEL, TRUE, (LPARAM)L"Z");
    WCHAR text[16];
    CHECK(pGetWindowTextW(edit, text, 16) == 4 && !wcscmp(text, L"aZfg"));
    CHECK(send(edit, EM_CANUNDO, 0, 0));
    CHECK(send(edit, WM_UNDO, 0, 0));
    CHECK(pGetWindowTextW(edit, text, 16) == 7 && !wcscmp(text, L"abcdefg"));
    CHECK(send(edit, EM_GETSEL, 0, 0) == MAKELONG(1, 5));
    CHECK(pDestroyWindow(parent));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    puts("PASS user32_owner_draw");
    return 0;
}
