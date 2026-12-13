// BROWSEINFO callback selection through real USER32 messages. No host UI.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef INT (CALLBACK *browse_cb)(HWND, UINT, LPARAM, LPARAM);
typedef struct {
    HWND owner;
    const void *root;
    WCHAR *display;
    LPCWSTR title;
    UINT flags;
    browse_cb callback;
    LPARAM parameter;
    INT image;
} browse_info;
_Static_assert(sizeof(browse_info) == 64 && offsetof(browse_info, image) == 56, "Win64 BROWSEINFO");
typedef void *(WINAPI *browser)(browse_info *);
typedef void *(WINAPI *make_fn)(LPCWSTR);
typedef void (WINAPI *free_fn)(void *);
typedef BOOL (WINAPI *path_fn)(const void *, LPWSTR);
static LRESULT (WINAPI *send)(HWND, UINT, WPARAM, LPARAM);
static int initialized, changed;

static INT CALLBACK choose(HWND hwnd, UINT msg, LPARAM value, LPARAM data) {
    if (msg == 1) {
        ++initialized;
        send(hwnd, WM_USER + 103, TRUE, data);
        send(hwnd, WM_USER + 101, 0, FALSE);
        send(hwnd, WM_COMMAND, IDOK, 0);
        send(hwnd, WM_USER + 101, 0, TRUE);
        send(hwnd, WM_COMMAND, IDOK, 0);
    } else if (msg == 2 && value && data) {
        ++changed;
    }
    return 0;
}

static INT CALLBACK cancel(HWND hwnd, UINT msg, LPARAM value, LPARAM data) {
    (void)value;
    (void)data;
    if (msg == 1) send(hwnd, WM_COMMAND, IDCANCEL, 0);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE sh = LoadLibraryW(L"shell32.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(sh && user);
    browser browse = (browser)GetProcAddress(sh, "SHBrowseForFolderW");
    browser ansi = (browser)GetProcAddress(sh, "SHBrowseForFolder");
    make_fn make = (make_fn)GetProcAddress(sh, "SHSimpleIDListFromPath");
    free_fn release = (free_fn)GetProcAddress(sh, "ILFree");
    path_fn getpath = (path_fn)GetProcAddress(sh, "SHGetPathFromIDListW");
    send = (void *)GetProcAddress(user, "SendMessageW");
    CHECK(browse && ansi && make && release && getpath && send);
    CHECK(!browse(NULL) && !ansi(NULL));
    WCHAR tmp[MAX_PATH], display[MAX_PATH], readback[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, tmp);
    CHECK(n > 3 && n < MAX_PATH);
    if (tmp[n - 1] == L'\\') tmp[n - 1] = 0;
    void *root = make(tmp);
    CHECK(root);
    display[0] = 0x5151;
    browse_info bi = {NULL, root, display, NULL, 1, cancel, 0, 777};
    CHECK(!ansi(&bi) && bi.image == 777 && display[0] == 0x5151);
    bi.callback = choose;
    bi.parameter = (LPARAM)tmp;
    void *selected = browse(&bi);
    CHECK(selected != NULL && selected != root && initialized == 1 && changed == 1);
    CHECK(getpath(selected, readback) && !wcscmp(readback, tmp) && !wcscmp(display, tmp));
    CHECK(bi.image != 777);
    release(selected);
    release(root);
    puts("PASS shell_browse_ordinals");
    return 0;
}
