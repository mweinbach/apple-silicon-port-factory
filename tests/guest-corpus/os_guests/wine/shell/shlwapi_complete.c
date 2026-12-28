/* Guest-only SHLWAPI AutoAppend on a message-only system edit. The only
 * entries used here are an empty file and a directory in a fresh temp dir. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <objbase.h>
#include <shlwapi.h>

#define BIND(module, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(module, #fn); \
    CHECK(p##fn)

int main(void) {
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(shell && user && ole);
    BIND(shell, SHAutoComplete);
    BIND(ole, CoInitialize);
    BIND(ole, CoUninitialize);
    BIND(user, CreateWindowExW);
    BIND(user, DestroyWindow);
    BIND(user, SendMessageW);
    BIND(user, GetWindowTextW);
    BIND(user, SetWindowTextW);

    const DWORD append = SHACF_AUTOAPPEND_FORCE_ON | SHACF_AUTOSUGGEST_FORCE_OFF;
    const DWORD all = SHACF_FILESYS_ONLY | append;
    const DWORD dirs = SHACF_FILESYS_DIRS | append;
    const DWORD off = SHACF_FILESYS_ONLY | SHACF_AUTOAPPEND_FORCE_OFF | SHACF_AUTOSUGGEST_FORCE_OFF;
    CHECK(SUCCEEDED(pCoInitialize(NULL)));
    HWND edit = pCreateWindowExW(0, L"EDIT", L"", 0, 0, 0, 240, 24, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(edit);
    CHECK(pSHAutoComplete(NULL, all) == E_INVALIDARG);
    CHECK(pSHAutoComplete(edit, append) == E_INVALIDARG);
    CHECK(pSHAutoComplete(edit, all) == S_OK);
    CHECK(pSHAutoComplete(edit, all | SHACF_URLALL) == E_NOTIMPL);
    WCHAR temp[MAX_PATH], dir[MAX_PATH], file[MAX_PATH], sub[MAX_PATH], base[MAX_PATH], text[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH - 28 && temp[1] == ':' && temp[0] != 'Z' && temp[0] != 'z');
    CHECK(GetTempFileNameW(temp, L"shc", 0, dir));
    CHECK(DeleteFileW(dir));
    CHECK(CreateDirectoryW(dir, NULL));
    wcscpy(base, dir);
    wcscat(base, L"\\");
    wcscpy(file, base);
    wcscat(file, L"Aardvark.txt");
    wcscpy(sub, base);
    wcscat(sub, L"Alpine");
    HANDLE f = CreateFileW(file, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE && CloseHandle(f));
    CHECK(CreateDirectoryW(sub, NULL));

    DWORD start = 0, end = 0;
    size_t offset = wcslen(base);
#define TYPE(ch)                                    \
    do {                                            \
        CHECK(pSetWindowTextW(edit, base));         \
        pSendMessageW(edit, EM_SETSEL, offset, -1); \
        pSendMessageW(edit, WM_CHAR, (ch), 0);      \
    } while (0)
#define VERIFY(value, typed)                                                    \
    do {                                                                        \
        size_t count = offset + wcslen(value);                                  \
        CHECK((size_t)pGetWindowTextW(edit, text, MAX_PATH) == count);          \
        CHECK(!wcsncmp(text, base, offset) && !wcscmp(text + offset, (value))); \
        pSendMessageW(edit, EM_GETSEL, (WPARAM) & start, (LPARAM) & end);       \
        CHECK(start == offset + (typed) && end == count);                       \
    } while (0)
    TYPE('a');
    VERIFY(L"aardvark.txt", 1);
    pSendMessageW(edit, WM_CHAR, 'L', 0);
    VERIFY(L"aLpine", 2);
    pSendMessageW(edit, WM_CHAR, 8, 0);
    VERIFY(L"aL", 2);
    CHECK(pSHAutoComplete(edit, dirs) == S_OK);
    TYPE('a');
    VERIFY(L"alpine", 1);
    pSendMessageW(edit, EM_LIMITTEXT, offset + 2, 0);
    TYPE('a');
    VERIFY(L"a", 1);
    pSendMessageW(edit, EM_LIMITTEXT, MAX_PATH, 0);
    CHECK(pSHAutoComplete(edit, off) == S_OK);
    TYPE('A');
    VERIFY(L"A", 1);
    CHECK(pDestroyWindow(edit));
    pCoUninitialize();
    CHECK(DeleteFileW(file));
    CHECK(RemoveDirectoryW(sub));
    CHECK(RemoveDirectoryW(dir));
    CHECK(FreeLibrary(ole) && FreeLibrary(user) && FreeLibrary(shell));
    puts("PASS shlwapi_complete");
    return 0;
}
