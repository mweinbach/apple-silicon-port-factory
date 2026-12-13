/* Modeless COMDLG32 Find/Replace, invisible WM_INITDIALOG and a message-only owner.
 * No input synthesis, active desktop, or user interaction. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stddef.h>
#include <commdlg.h>
#include <cderr.h>
#include <dlgs.h>

_Static_assert(sizeof(FINDREPLACEW) == 80 && sizeof(FINDREPLACEA) == 80, "FINDREPLACE");
_Static_assert(offsetof(FINDREPLACEW, Flags) == 24 && offsetof(FINDREPLACEW, lpfnHook) == 64,
               "FINDREPLACE layout");

#define BIND(module, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(module, #fn); \
    CHECK(p##fn)

static __typeof__(&DefWindowProcW) default_proc;
static __typeof__(&SendMessageW) send_message;
static UINT find_id, help_id;
static HWND initialized;
static LPARAM initial_parameter;
static int veto;
static UINT calls;
static UINT last_id;
static WPARAM last_wp;
static LPARAM last_lp;
static DWORD last_flags;
static HWND reenter;

static UINT_PTR CALLBACK hidden_hook(HWND dialog, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_INITDIALOG) {
        initialized = dialog;
        initial_parameter = lp;
        return FALSE;
    }
    if (msg == WM_COMMAND && LOWORD(wp) == IDOK && veto) {
        veto = FALSE;
        return TRUE;
    }
    return FALSE;
}

static LRESULT CALLBACK observe(HWND window, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg != find_id && msg != help_id)
        return default_proc(window, msg, wp, lp);
    calls++;
    last_id = msg;
    last_wp = wp;
    last_lp = lp;
    memcpy(&last_flags, (BYTE *)lp + offsetof(FINDREPLACEW, Flags), sizeof(last_flags));
    if ((last_flags & FR_DIALOGTERM) && reenter) {
        HWND dialog = reenter;
        reenter = NULL;
        send_message(dialog, WM_CLOSE, 0, 0);
    }
    return 0;
}

/* A mapped data-only PE fixture for the RT_DIALOG search and declared
 * resource bound. Neither callback nor code is loaded from this image. */
static HINSTANCE resource_image(const WORD *dialog, DWORD size) {
    static ULONGLONG words[0x3000 / 8];
    BYTE *image = (BYTE *)words;
    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;
    IMAGE_NT_HEADERS64 *nt = (IMAGE_NT_HEADERS64 *)(image + dos->e_lfanew);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics =
        IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.SizeOfInitializedData = 0x2000;
    nt->OptionalHeader.ImageBase = 0x180000000ULL;
    nt->OptionalHeader.MajorOperatingSystemVersion = 6;
    nt->OptionalHeader.MajorSubsystemVersion = 6;
    nt->OptionalHeader.Subsystem = IMAGE_SUBSYSTEM_WINDOWS_GUI;
    nt->OptionalHeader.SectionAlignment = 0x1000;
    nt->OptionalHeader.FileAlignment = 0x200;
    nt->OptionalHeader.SizeOfImage = sizeof(words);
    nt->OptionalHeader.SizeOfHeaders = 0x200;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].VirtualAddress = 0x1000;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].Size = 0x2000;
    IMAGE_SECTION_HEADER *rsrc = IMAGE_FIRST_SECTION(nt);
    memcpy(rsrc->Name, ".rsrc", 5);
    rsrc->Misc.VirtualSize = rsrc->SizeOfRawData = 0x2000;
    rsrc->VirtualAddress = 0x1000;
    rsrc->PointerToRawData = 0x1000;
    rsrc->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;
    const WORD path[] = {5, 760, 0x409}; /* RT_DIALOG, id, language */
    for (unsigned i = 0; i < 3; i++) {
        IMAGE_RESOURCE_DIRECTORY *d = (IMAGE_RESOURCE_DIRECTORY *)(image + 0x1000 + i * 0x20);
        d->NumberOfIdEntries = 1;
        IMAGE_RESOURCE_DIRECTORY_ENTRY *entry = (IMAGE_RESOURCE_DIRECTORY_ENTRY *)(d + 1);
        entry->Id = path[i];
        entry->OffsetToData = i == 2 ? 0x60 : 0x80000000u | (i + 1) * 0x20;
    }
    IMAGE_RESOURCE_DATA_ENTRY *data = (IMAGE_RESOURCE_DATA_ENTRY *)(image + 0x1060);
    data->OffsetToData = 0x1080;
    data->Size = size;
    memcpy(image + data->OffsetToData, dialog, size);
    return (HINSTANCE)image;
}

/* An active loader only accepts registered module handles. Use a fresh,
 * resource-only data file with equal section RVAs and raw offsets. */
static int register_dialog(HINSTANCE raw, DWORD size, HMODULE *module, WCHAR *file) {
    WCHAR temp[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH - 16 && temp[0] != 'Z' && temp[0] != 'z');
    CHECK(GetTempFileNameW(temp, L"dlg", 0, file));
    HANDLE stream = CreateFileW(file, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(stream != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(stream, raw, 0x3000, &written, NULL));
    CHECK(written == 0x3000 && CloseHandle(stream));
    *module = LoadLibraryExW(file, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(*module && ((UINT_PTR)*module & 3) == 1);
    HRSRC resource = FindResourceW(*module, MAKEINTRESOURCEW(760), MAKEINTRESOURCEW(5));
    CHECK(resource && SizeofResource(*module, resource) == size);
    CHECK(LoadResource(*module, resource));
    return 0;
}

int main(void) {
    HMODULE comdlg = LoadLibraryW(L"comdlg32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(comdlg && user);
    BIND(comdlg, FindTextA);
    BIND(comdlg, FindTextW);
    BIND(comdlg, ReplaceTextA);
    BIND(comdlg, ReplaceTextW);
    BIND(comdlg, CommDlgExtendedError);
    BIND(user, CreateWindowExW);
    BIND(user, DestroyWindow);
    BIND(user, RegisterClassW);
    BIND(user, UnregisterClassW);
    BIND(user, RegisterWindowMessageW);
    BIND(user, GetDlgItem);
    BIND(user, SetDlgItemTextW);
    BIND(user, GetDlgItemTextW);
    BIND(user, IsWindowEnabled);
    BIND(user, IsWindowVisible);
    BIND(user, IsWindow);
    BIND(user, CheckDlgButton);
    default_proc = (void *)GetProcAddress(user, "DefWindowProcW");
    send_message = (void *)GetProcAddress(user, "SendMessageW");
    CHECK(default_proc && send_message);
    find_id = pRegisterWindowMessageW(FINDMSGSTRINGW);
    help_id = pRegisterWindowMessageW(HELPMSGSTRINGW);
    CHECK(find_id && help_id && find_id != help_id);
    WNDCLASSW wc = {0};
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"PortFindOwner";
    wc.lpfnWndProc = observe;
    CHECK(pRegisterClassW(&wc));
    HWND owner =
        pCreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, wc.hInstance, NULL);
    CHECK(owner);
    CHECK(sizeof(FINDREPLACEW) == 80 && sizeof(FINDREPLACEA) == 80);
    CHECK(!pFindTextA(NULL) && pCommDlgExtendedError() == CDERR_INITIALIZATION);
    FINDREPLACEW w = {0};
    CHECK(!pFindTextW(&w) && pCommDlgExtendedError() == CDERR_STRUCTSIZE);
    w.lStructSize = sizeof(w);
    CHECK(!pReplaceTextW(&w) && pCommDlgExtendedError() == CDERR_DIALOGFAILURE);
    w.hwndOwner = owner;
    CHECK(!pReplaceTextW(&w) && pCommDlgExtendedError() == FRERR_BUFFERLENGTHZERO);
    WCHAR find[40] = L"before";
    WCHAR replacement[40] = L"initial";
    w.lpstrFindWhat = find;
    w.wFindWhatLen = ARRAYSIZE(find);
    w.Flags = FR_ENABLEHOOK | FR_SHOWHELP | FR_MATCHCASE;
    CHECK(!pReplaceTextW(&w) && pCommDlgExtendedError() == FRERR_BUFFERLENGTHZERO);
    w.lpstrReplaceWith = replacement;
    w.wReplaceWithLen = ARRAYSIZE(replacement);
    CHECK(!pReplaceTextW(&w) && pCommDlgExtendedError() == CDERR_NOHOOK);
    w.lpfnHook = hidden_hook;
    w.lCustData = (LPARAM)0x23456789abcdef01ULL;
    HWND dialog = pReplaceTextW(&w);
    CHECK(dialog && !pIsWindowVisible(dialog));
    CHECK(initialized == dialog && initial_parameter == (LPARAM)&w);
    CHECK(!pCommDlgExtendedError());
    WCHAR text[40];
    CHECK(pGetDlgItemTextW(dialog, edt1, text, ARRAYSIZE(text)) == 6 && !wcscmp(text, L"before"));
    CHECK(pSetDlgItemTextW(dialog, edt1, L""));
    CHECK(!pIsWindowEnabled(pGetDlgItem(dialog, IDOK)));
    CHECK(!pIsWindowEnabled(pGetDlgItem(dialog, psh2)));
    send_message(dialog, WM_COMMAND, psh1, 0);
    CHECK(!calls);
    CHECK(pSetDlgItemTextW(dialog, edt1, L"\x03bb"));
    CHECK(pSetDlgItemTextW(dialog, edt2, L"\x6771\x4eac"));
    CHECK(pCheckDlgButton(dialog, chx1, BST_CHECKED));
    CHECK(pIsWindowEnabled(pGetDlgItem(dialog, IDOK)));
    veto = TRUE;
    send_message(dialog, WM_COMMAND, IDOK, 0);
    CHECK(!calls && !veto && !wcscmp(find, L"before"));
    send_message(dialog, WM_COMMAND, IDOK, 0);
    CHECK(calls == 1 && last_id == find_id && last_lp == (LPARAM)&w && !last_wp);
    CHECK(!wcscmp(find, L"\x03bb") && !wcscmp(replacement, L"initial"));
    DWORD base = FR_ENABLEHOOK | FR_SHOWHELP | FR_MATCHCASE | FR_WHOLEWORD | FR_DOWN;
    CHECK(last_flags == (base | FR_FINDNEXT));
    send_message(dialog, WM_COMMAND, psh1, 0);
    CHECK(calls == 2 && last_flags == (base | FR_REPLACE));
    CHECK(!wcscmp(replacement, L"\x6771\x4eac"));
    send_message(dialog, WM_COMMAND, psh2, 0);
    CHECK(calls == 3 && last_flags == (base | FR_REPLACEALL));
    send_message(dialog, WM_COMMAND, pshHelp, 0);
    CHECK(calls == 4 && last_id == help_id && last_wp == (WPARAM)dialog && last_flags == base);
    reenter = dialog;
    send_message(dialog, WM_CLOSE, 0, 0);
    CHECK(calls == 5 && last_id == find_id && last_flags == (base | FR_DIALOGTERM));
    CHECK(!pIsWindow(dialog) && !reenter && w.lCustData == (LPARAM)0x23456789abcdef01ULL);

    FINDREPLACEA a = {0};
    char search[12] = "ascii";
    char untouched = 'x';
    a.lStructSize = sizeof(a);
    a.hwndOwner = owner;
    a.Flags = FR_ENABLEHOOK | FR_DOWN;
    a.lpfnHook = hidden_hook;
    a.lpstrFindWhat = search;
    a.wFindWhatLen = sizeof(search);
    a.lpstrReplaceWith = &untouched;
    a.wReplaceWithLen = 0;
    HWND first = pFindTextA(&a);
    CHECK(first && !pIsWindowVisible(first) && initialized == first);
    CHECK(pSetDlgItemTextW(first, edt1, L"edited"));
    send_message(first, WM_COMMAND, IDOK, 0);
    CHECK(calls == 6 && last_flags == (FR_ENABLEHOOK | FR_FINDNEXT | FR_DOWN));
    CHECK(last_lp == (LPARAM)&a && !strcmp(search, "edited"));
    send_message(first, WM_COMMAND, IDCANCEL, 0);
    CHECK(calls == 7 && !pIsWindow(first));
    HWND second = pReplaceTextA(&a);
    CHECK(second && !pIsWindowVisible(second) && initialized == second);
    send_message(second, WM_COMMAND, psh2, 0);
    CHECK(calls == 8 && untouched == 'x' && (last_flags & FR_REPLACEALL));
    CHECK(pDestroyWindow(second) && calls == 8);

    /* Supply a movable DLGTEMPLATE carrying just the EDIT. The built-in
     * template would have an IDOK button. The memory belongs to the caller. */
    const WORD custom_template[] = {0,      0x8000, 0, 0, 1, 0,  0,  80,   16,     0,    0, 0, 0x0080,
                                    0x5081, 0,      0, 1, 1, 78, 12, edt1, 0xffff, 0x81, 0, 0};
    HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, sizeof(custom_template));
    CHECK(memory);
    void *dst = GlobalLock(memory);
    CHECK(dst);
    memcpy(dst, custom_template, sizeof(custom_template));
    GlobalUnlock(memory);
    w.Flags = FR_ENABLEHOOK | FR_ENABLETEMPLATEHANDLE;
    w.hInstance = (HINSTANCE)memory;
    HWND by_handle = pFindTextW(&w);
    CHECK(by_handle && by_handle == initialized && !pIsWindowVisible(by_handle));
    CHECK(!(GlobalFlags(memory) & GMEM_LOCKCOUNT) && !GlobalFree(memory));
    CHECK(!pGetDlgItem(by_handle, IDOK));
    CHECK(pGetDlgItemTextW(by_handle, edt1, text, ARRAYSIZE(text)) == 1 && text[0] == 0x3bb);
    send_message(by_handle, WM_CLOSE, 0, 0);
    CHECK(calls == 9 && !pIsWindow(by_handle));

    w.Flags = FR_ENABLEHOOK | FR_ENABLETEMPLATE;
    w.lpTemplateName = MAKEINTRESOURCEW(760);
    WCHAR filename[MAX_PATH];
    HINSTANCE raw = resource_image(custom_template, 16);
    w.hInstance = raw;
    CHECK(!pFindTextW(&w) && pCommDlgExtendedError() == CDERR_FINDRESFAILURE);
    CHECK(!register_dialog(raw, 16, &w.hInstance, filename));
    CHECK(!pFindTextW(&w) && pCommDlgExtendedError() == CDERR_DIALOGFAILURE);
    CHECK(FreeLibrary(w.hInstance) && DeleteFileW(filename));
    raw = resource_image(custom_template, sizeof(custom_template));
    CHECK(!register_dialog(raw, sizeof(custom_template), &w.hInstance, filename));
    HWND by_id = pFindTextW(&w);
    CHECK(by_id && by_id == initialized && !pIsWindowVisible(by_id));
    CHECK(!pGetDlgItem(by_id, IDOK));
    send_message(by_id, WM_CLOSE, 0, 0);
    CHECK(calls == 10 && !pIsWindow(by_id));
    a.Flags = FR_ENABLEHOOK | FR_ENABLETEMPLATE;
    a.hInstance = w.hInstance;
    a.lpTemplateName = "#760";
    HWND by_name = pFindTextA(&a);
    CHECK(by_name && by_name == initialized && !pIsWindowVisible(by_name));
    CHECK(!pGetDlgItem(by_name, IDOK));
    send_message(by_name, WM_CLOSE, 0, 0);
    CHECK(calls == 11 && !pIsWindow(by_name));
    CHECK(FreeLibrary(w.hInstance) && DeleteFileW(filename));
#ifdef WITH_DIALOG_RESOURCE
    w.Flags = FR_ENABLEHOOK | FR_ENABLETEMPLATE;
    w.hInstance = wc.hInstance;
    w.lpTemplateName = MAKEINTRESOURCEW(760);
    HWND custom = pFindTextW(&w);
    CHECK(custom && initialized == custom && pGetDlgItem(custom, 764));
    CHECK(!pIsWindowVisible(custom));
    send_message(custom, WM_CLOSE, 0, 0);
    CHECK(calls == 12 && !pIsWindow(custom));
#endif
    CHECK(pDestroyWindow(owner));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(FreeLibrary(user));
    CHECK(FreeLibrary(comdlg));
    puts("PASS comdlg32_find");
    return 0;
}
