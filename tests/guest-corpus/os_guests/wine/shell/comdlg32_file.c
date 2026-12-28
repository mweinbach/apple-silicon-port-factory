/* Headless Open/Save through a synchronous old-style common-dialog hook.
 * Only the test fixture creates a file. Neither a desktop nor UI input is used. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <commdlg.h>
#include <cderr.h>
#include <dlgs.h>
#include <stddef.h>

_Static_assert(sizeof(OPENFILENAMEW) == 152, "modern Win64 OPENFILENAME");
_Static_assert(offsetof(OPENFILENAMEA, pvReserved) == 136, "OPENFILENAME_SIZE_VERSION_400A");
_Static_assert(offsetof(OPENFILENAMEW, Flags) == 96 && offsetof(OPENFILENAMEA, lpfnHook) == 120,
               "Win64 field offsets");

#define BIND(module, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(module, #fn); \
    CHECK(p##fn)

static __typeof__(&SendMessageW) send_message;
static __typeof__(&SendDlgItemMessageW) control;
static __typeof__(&SetDlgItemTextW) set_text;
static __typeof__(&IsWindowVisible) visible;
static UINT id_fileok, id_list;
static LPARAM init_param, ok_param;
static WPARAM selection;
static LRESULT file_count;
static BOOL was_visible, veto;
static UINT ok_count;
enum action { OPEN, SAVE, SHORT_OUTPUT, MISSING, CANCEL };
static enum action action;

static UINT_PTR CALLBACK hook(HWND dlg, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_INITDIALOG) {
        init_param = lp;
        was_visible = visible(dlg);
        file_count = control(dlg, lst1, LB_GETCOUNT, 0, 0);
        switch (action) {
        case OPEN:
            control(dlg, lst1, LB_SETCURSEL, 0, 0);
            send_message(dlg, WM_COMMAND, MAKEWPARAM(lst1, LBN_SELCHANGE), 0);
            veto = TRUE;
            send_message(dlg, WM_COMMAND, IDOK, 0);
            send_message(dlg, WM_COMMAND, IDOK, 0);
            break;
        case SAVE:
            control(dlg, cmb1, CB_SETCURSEL, 1, 0);
            send_message(dlg, WM_COMMAND, MAKEWPARAM(cmb1, CBN_SELCHANGE), 0);
            set_text(dlg, edt1, L"New");
            send_message(dlg, WM_COMMAND, IDOK, 0);
            break;
        case SHORT_OUTPUT:
            set_text(dlg, edt1, L"small.txt");
            send_message(dlg, WM_COMMAND, IDOK, 0);
            break;
        case MISSING:
            set_text(dlg, edt1, L"missing.txt");
            send_message(dlg, WM_COMMAND, IDOK, 0);
            send_message(dlg, WM_COMMAND, IDCANCEL, 0);
            break;
        case CANCEL:
            send_message(dlg, WM_COMMAND, IDCANCEL, 0);
            break;
        }
    } else if (msg == id_list) {
        selection = wp;
    } else if (msg == id_fileok) {
        ok_param = lp;
        ok_count++;
        if (veto) {
            veto = FALSE;
            return TRUE;
        }
    }
    return FALSE;
}

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll"), common = LoadLibraryW(L"comdlg32.dll");
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    CHECK(user && common && shell);
    BIND(common, GetOpenFileNameA);
    BIND(common, GetOpenFileNameW);
    BIND(common, GetSaveFileNameA);
    BIND(common, GetSaveFileNameW);
    BIND(common, CommDlgExtendedError);
    BIND(user, SendMessageW);
    BIND(user, SendDlgItemMessageW);
    BIND(user, SetDlgItemTextW);
    BIND(user, RegisterWindowMessageW);
    BIND(user, IsWindowVisible);
    send_message = pSendMessageW;
    control = pSendDlgItemMessageW;
    set_text = pSetDlgItemTextW;
    visible = pIsWindowVisible;
    id_fileok = pRegisterWindowMessageW(FILEOKSTRINGW);
    id_list = pRegisterWindowMessageW(LBSELCHSTRINGW);
    CHECK(id_fileok && id_list && id_fileok != id_list);
    __typeof__(&GetOpenFileNameW) open_wrap = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(403));
    __typeof__(&GetSaveFileNameW) save_wrap = (void *)GetProcAddress(shell, MAKEINTRESOURCEA(389));
    CHECK(open_wrap && save_wrap);
    CHECK(!GetProcAddress(shell, "GetOpenFileNameWrapW"));
    CHECK(!GetProcAddress(shell, "GetSaveFileNameWrapW"));
    OPENFILENAMEA ansi = {0};
    CHECK(!pGetOpenFileNameA(&ansi) && pCommDlgExtendedError() == CDERR_STRUCTSIZE);
    ansi.lStructSize = sizeof(ansi);
    ansi.Flags = OFN_ENABLEHOOK;
    CHECK(!pGetSaveFileNameA(&ansi) && pCommDlgExtendedError() == CDERR_NOHOOK);

    WCHAR temp[MAX_PATH], folder[MAX_PATH], original[MAX_PATH], name[MAX_PATH] = {0}, title[32] = {0};
    DWORD length = GetTempPathW(MAX_PATH, temp);
    CHECK(length && length < MAX_PATH - 32 && temp[1] == ':' && temp[0] != 'Z' && temp[0] != 'z');
    CHECK(GetTempFileNameW(temp, L"ofn", 0, folder));
    CHECK(DeleteFileW(folder) && CreateDirectoryW(folder, NULL));
    wcscpy(original, folder);
    wcscat(original, L"\\First.txt");
    HANDLE f = CreateFileW(original, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE && CloseHandle(f));

    OPENFILENAMEW wide = {0};
    wide.lStructSize = sizeof(wide);
    wide.Flags = OFN_ENABLEHOOK | OFN_NOCHANGEDIR | OFN_FILEMUSTEXIST;
    wide.lpfnHook = hook;
    wide.lpstrInitialDir = folder;
    wide.lpstrFilter = L"Text\0*.txt\0Data\0*.dat\0";
    wide.nFilterIndex = 1;
    wide.lpstrDefExt = L"txt";
    wide.lpstrFile = name;
    wide.nMaxFile = MAX_PATH;
    wide.lpstrFileTitle = title;
    wide.nMaxFileTitle = 32;
    action = OPEN;
    CHECK(open_wrap(&wide) && !pCommDlgExtendedError());
    CHECK(init_param == (LPARAM)&wide && !was_visible && file_count == 1 && selection == lst1);
    CHECK(ok_param == (LPARAM)&wide && ok_count == 2);
    CHECK(!wcscmp(name, original) && !wcscmp(title, L"First.txt"));
    CHECK(wide.nFileOffset == wcslen(folder) + 1 && wide.nFileExtension == wide.nFileOffset + 6);
    CHECK(!(wide.Flags & OFN_EXTENSIONDIFFERENT));

    char folder_a[MAX_PATH * 4], name_a[MAX_PATH * 4] = {0}, title_a[32] = {0};
    CHECK(WideCharToMultiByte(CP_ACP, 0, folder, -1, folder_a, sizeof(folder_a), NULL, NULL));
    ansi.lStructSize = offsetof(OPENFILENAMEA, pvReserved);
    ansi.Flags = OFN_ENABLEHOOK | OFN_NOCHANGEDIR;
    ansi.lpfnHook = hook;
    ansi.lpstrInitialDir = folder_a;
    ansi.lpstrFilter = "Text\0*.txt\0Data\0*.dat\0";
    ansi.nFilterIndex = 1;
    ansi.lpstrDefExt = "txt";
    ansi.lpstrFile = name_a;
    ansi.nMaxFile = sizeof(name_a);
    ansi.lpstrFileTitle = title_a;
    ansi.nMaxFileTitle = sizeof(title_a);
    action = SAVE;
    ok_count = 0;
    CHECK(pGetSaveFileNameA(&ansi) && !pCommDlgExtendedError());
    CHECK(init_param == (LPARAM)&ansi && !was_visible && selection == cmb1);
    CHECK(ok_param == (LPARAM)&ansi && ok_count == 1 && ansi.nFilterIndex == 2);
    CHECK(ansi.nFileOffset == strlen(folder_a) + 1 && ansi.nFileExtension == ansi.nFileOffset + 4);
    CHECK(!strcmp(name_a + ansi.nFileOffset, "New.dat") && !strcmp(title_a, "New.dat"));
    CHECK((ansi.Flags & OFN_EXTENSIONDIFFERENT) != 0);
    CHECK(GetFileAttributesA(name_a) == INVALID_FILE_ATTRIBUTES);

    name[0] = 0;
    action = MISSING;
    ok_count = 0;
    CHECK(!pGetOpenFileNameW(&wide) && !pCommDlgExtendedError() && !ok_count && !*name);
    action = CANCEL;
    CHECK(!pGetSaveFileNameW(&wide) && !pCommDlgExtendedError() && !ok_count);
    action = SHORT_OUTPUT;
    wide.nMaxFile = 2;
    wide.Flags &= ~OFN_FILEMUSTEXIST;
    CHECK(!save_wrap(&wide) && pCommDlgExtendedError() == FNERR_BUFFERTOOSMALL);
    CHECK(name[0] == wcslen(folder) + 1 + wcslen(L"small.txt") + 1);
    CHECK(DeleteFileW(original) && RemoveDirectoryW(folder));
    CHECK(FreeLibrary(user) && FreeLibrary(common) && FreeLibrary(shell));
    puts("PASS comdlg32_file");
    return 0;
}
