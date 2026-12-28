#undef _WIN32_WINNT
#include "check.h"

/* Exercise the user32 exports through the guest x64 ABI and an actual
 * DLGPROC callback. No writes to the filesystem, dialogs end on WM_INITDIALOG. */
#define LOAD(name)                                                                      \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(user, #name); \
    CHECK(p##name != NULL)

typedef HWND(WINAPI *create_indirect_fn)(HINSTANCE, const void *, HWND, DLGPROC, LPARAM, DWORD);
typedef INT_PTR(WINAPI *modal_indirect_fn)(HINSTANCE, const void *, HWND, DLGPROC, LPARAM, DWORD);
typedef LRESULT(WINAPI *edit_proc_fn)(HWND, UINT, WPARAM, LPARAM);
static BOOL(WINAPI *end_dialog)(HWND, INT_PTR);
static LPARAM seen;
static int modal;
static WORD first_word;

static INT_PTR CALLBACK on_init(HWND wnd, UINT msg, WPARAM wp, LPARAM lp) {
    (void)wp;
    if (msg == WM_SETTEXT && lp)
        memcpy(&first_word, (const void *)lp, sizeof(first_word));
    if (msg != WM_INITDIALOG)
        return FALSE;
    seen = lp;
    if (modal)
        end_dialog(wnd, lp);
    return TRUE;
}

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user);
    LOAD(CreateWindowExW);
    LOAD(DestroyWindow);
    LOAD(SendMessageW);
    LOAD(SendMessageA);
    LOAD(IsWindowUnicode);
    LOAD(GetWindowLongPtrW);
    LOAD(GetWindowLongPtrA);
    LOAD(SetWindowLongPtrA);
    LOAD(CallWindowProcW);
    LOAD(CallWindowProcA);
    LOAD(GetComboBoxInfo);
    LOAD(GetListBoxInfo);
    LOAD(SetScrollInfo);
    LOAD(GetScrollInfo);
    LOAD(GetScrollBarInfo);
    LOAD(GetScrollPos);
    LOAD(SetScrollPos);
    LOAD(SetScrollRange);
    LOAD(GetScrollRange);
    LOAD(ShowScrollBar);
    LOAD(EnableScrollBar);
    LOAD(DlgDirSelectExW);
    LOAD(DlgDirSelectComboBoxExA);
    LOAD(CreateCaret);
    LOAD(SetCaretPos);
    LOAD(GetCaretPos);
    LOAD(ShowCaret);
    LOAD(HideCaret);
    LOAD(DestroyCaret);
    LOAD(GetGUIThreadInfo);
    LOAD(EndDialog);
    end_dialog = pEndDialog;
    create_indirect_fn indirect =
        (create_indirect_fn)(void *)GetProcAddress(user, "CreateDialogIndirectParamAorW");
    modal_indirect_fn modal_indirect =
        (modal_indirect_fn)(void *)GetProcAddress(user, "DialogBoxIndirectParamAorW");
    edit_proc_fn edit_proc = (edit_proc_fn)(void *)GetProcAddress(user, "EditWndProc");
    CHECK(indirect && modal_indirect && edit_proc);
    const LPARAM token = (LPARAM)UINT64_C(0x22446688aabbccdd);

    HWND parent = pCreateWindowExW(0, L"Static", L"Hidden", WS_POPUP, 3, 4, 240, 180, NULL, NULL, NULL, NULL);
    CHECK(parent != NULL);
    HWND scroll = pCreateWindowExW(0, L"ScrollBar", NULL, WS_CHILD | WS_VISIBLE, 1, 2, 176, 17, parent,
                                   (HMENU)1, NULL, NULL);
    HWND list =
        pCreateWindowExW(0, L"ListBox", NULL, WS_CHILD, 10, 35, 140, 80, parent, (HMENU)2, NULL, NULL);
    HWND combo = pCreateWindowExW(0, L"ComboBox", NULL, WS_CHILD | CBS_DROPDOWN, 12, 125, 140, 70, parent,
                                  (HMENU)3, NULL, NULL);
    CHECK(scroll && list && combo);
    CHECK(pSetScrollRange(scroll, SB_CTL, -5, 15, FALSE));
    int minimum = 0, maximum = 0;
    CHECK(pGetScrollRange(scroll, SB_CTL, &minimum, &maximum) && minimum == -5 && maximum == 15);
    CHECK(pSetScrollPos(scroll, SB_CTL, 7, FALSE) == 0);
    CHECK(pGetScrollPos(scroll, SB_CTL) == 7);
    SCROLLINFO info = {sizeof(info), SIF_RANGE | SIF_PAGE | SIF_POS, -5, 15, 5, 100, 0};
    BYTE raw[sizeof(info) + 2];
    memset(raw, 0xab, sizeof(raw));
    memcpy(raw + 1, &info, sizeof(info));
    CHECK(pSetScrollInfo(scroll, SB_CTL, (const SCROLLINFO *)(raw + 1), FALSE) == 11);
    CHECK(pGetScrollInfo(scroll, SB_CTL, (SCROLLINFO *)(raw + 1)));
    memcpy(&info, raw + 1, sizeof(info));
    CHECK(info.nPos == 11 && info.nPage == 5 && raw[0] == 0xab && raw[sizeof(raw) - 1] == 0xab);
    SCROLLBARINFO bar = {0};
    bar.cbSize = sizeof(bar);
    CHECK(pGetScrollBarInfo(scroll, OBJID_CLIENT, &bar));
    CHECK(bar.rcScrollBar.right - bar.rcScrollBar.left == 176);
    CHECK(pEnableScrollBar(scroll, SB_CTL, ESB_DISABLE_BOTH));
    CHECK(pEnableScrollBar(scroll, SB_CTL, ESB_ENABLE_BOTH));
    CHECK(pShowScrollBar(parent, SB_BOTH, TRUE));
    CHECK(pShowScrollBar(parent, SB_BOTH, FALSE));

    CHECK(pGetListBoxInfo(list) > 0);
    CHECK(pSendMessageW(list, LB_ADDSTRING, 0, (LPARAM)L"[folder]") == 0);
    CHECK(pSendMessageW(list, LB_SETITEMDATA, 0, token) == TRUE); /* Wine listbox.c:2791 */
    CHECK(pSendMessageW(list, LB_GETITEMDATA, 0, 0) == token);
    CHECK(pSendMessageW(list, LB_SETCURSEL, 0, 0) == 0);
    WCHAR selected[16] = {0};
    CHECK(pDlgDirSelectExW(parent, selected, 16, 2) && wcscmp(selected, L"folder\\") == 0);
    COMBOBOXINFO ci = {0};
    CHECK(!pGetComboBoxInfo(combo, &ci));
    ci.cbSize = sizeof(ci);
    CHECK(pGetComboBoxInfo(combo, &ci));
    CHECK(ci.hwndCombo == combo && ci.hwndList && ci.hwndItem && ci.hwndList != ci.hwndItem);
    CHECK(pSendMessageA(combo, CB_ADDSTRING, 0, (LPARAM) "[-q-]") == 0);
    CHECK(pSendMessageW(combo, CB_SETCURSEL, 0, 0) == 0);
    CHECK(pSendMessageW(ci.hwndList, LB_GETCOUNT, 0, 0) == 1);
    char bytes[32] = {0};
    CHECK(pDlgDirSelectComboBoxExA(parent, bytes, sizeof(bytes), 3) && strcmp(bytes, "q:") == 0);
    CHECK(edit_proc(ci.hwndItem, WM_SETTEXT, 0, (LPARAM) "hello"));
    edit_proc(ci.hwndItem, EM_SETSEL, 1, 4);
    CHECK(edit_proc(ci.hwndItem, EM_REPLACESEL, 0, (LPARAM) "i"));
    CHECK(edit_proc(ci.hwndItem, WM_GETTEXT, sizeof(bytes), (LPARAM)bytes) == 3);
    CHECK(strcmp(bytes, "hio") == 0);

    CHECK(pCreateCaret(parent, NULL, 2, 9));
    CHECK(pSetCaretPos(-2, 37));
    POINT pos = {0};
    CHECK(pGetCaretPos(&pos) && pos.x == -2 && pos.y == 37);
    CHECK(pShowCaret(parent));
    GUITHREADINFO gui = {0};
    gui.cbSize = sizeof(gui);
    CHECK(pGetGUIThreadInfo(GetCurrentThreadId(), &gui));
    CHECK(gui.hwndCaret == parent && gui.rcCaret.right == 0 && gui.rcCaret.bottom == 46);
    CHECK(pHideCaret(NULL));
    CHECK(pDestroyCaret());
    CHECK(!pSetCaretPos(0, 0));
    CHECK(pDestroyWindow(parent));
    CHECK(!pGetComboBoxInfo(combo, &ci));

    const WORD words[] = {0, 0x8000, 0, 0, 0, 0, 0, 80, 40, 0, 0, 0};
    BYTE templ[sizeof(words) + 1];
    memcpy(templ + 1, words, sizeof(words));
    HWND dialog = indirect(NULL, templ + 1, NULL, on_init, token, 0);
    CHECK(dialog && seen == token && pIsWindowUnicode(dialog));
    CHECK(pSendMessageA(dialog, WM_SETTEXT, 0, (LPARAM) "AB"));
    CHECK(first_word == L'A');
    CHECK(pGetWindowLongPtrW(dialog, DWLP_DLGPROC) == (LONG_PTR)on_init);
    LONG_PTR wa = pGetWindowLongPtrA(dialog, DWLP_DLGPROC);
    CHECK(wa && wa != (LONG_PTR)on_init);
    first_word = 0;
    pCallWindowProcA((WNDPROC)wa, dialog, WM_SETTEXT, 0, (LPARAM) "AB");
    CHECK(first_word == 0x0041);
    CHECK(pSetWindowLongPtrA(dialog, DWLP_DLGPROC, (LONG_PTR)on_init) == wa);
    CHECK(pIsWindowUnicode(dialog));
    LONG_PTR aw = pGetWindowLongPtrW(dialog, DWLP_DLGPROC);
    CHECK(aw && aw != (LONG_PTR)on_init && aw != wa);
    first_word = 0;
    pCallWindowProcW((WNDPROC)aw, dialog, WM_SETTEXT, 0, (LPARAM)L"AB");
    CHECK(first_word == 0x4241);
    CHECK(pSetWindowLongPtrA(dialog, DWLP_DLGPROC, wa) == (LONG_PTR)on_init);
    CHECK(pGetWindowLongPtrW(dialog, DWLP_DLGPROC) == (LONG_PTR)on_init);
    CHECK(pDestroyWindow(dialog));
    first_word = 0;
    SetLastError(0);
    CHECK(!pCallWindowProcA((WNDPROC)wa, dialog, WM_SETTEXT, 0, (LPARAM) "AB"));
    CHECK(first_word == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
    dialog = indirect(NULL, templ + 1, NULL, on_init, token, 2);
    CHECK(dialog && seen == token && !pIsWindowUnicode(dialog));
    CHECK(pSendMessageW(dialog, WM_SETTEXT, 0, (LPARAM)L"AB"));
    CHECK(first_word == 0x4241);
    WCHAR retrieved[8] = {0};
    CHECK(pSendMessageW(dialog, WM_GETTEXT, 8, (LPARAM)retrieved) == 2);
    CHECK(!wcscmp(retrieved, L"AB"));
    CHECK(pDestroyWindow(dialog));
    modal = 1;
    seen = 0;
    CHECK(modal_indirect(NULL, templ + 1, NULL, on_init, token, 1) == token);
    CHECK(seen == token);
    puts("USER32 controls: ok");
    puts("PASS user32_controls");
    return 0;
}
