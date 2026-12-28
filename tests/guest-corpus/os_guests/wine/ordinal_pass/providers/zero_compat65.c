#include "check.h"
#include <wchar.h>

int main(void) {
    HMODULE sh = LoadLibraryW(L"shcore.dll");
    CHECK(sh && is_port_builtin(sh));
    typedef int (WINAPI *CreateFn)(HWND, LPCWSTR, SECURITY_ATTRIBUTES *, BOOL);
    typedef BOOL (WINAPI *ModeFn)(DWORD);
    CreateFn create = (CreateFn)(void *)GetProcAddress(sh, MAKEINTRESOURCEA(280));
    ModeFn mode = (ModeFn)(void *)GetProcAddress(sh, MAKEINTRESOURCEA(192));
    CHECK(create && mode);
    CHECK(create(NULL, L"relative", NULL, FALSE) == ERROR_BAD_PATHNAME);
    CHECK(GetLastError() == ERROR_BAD_PATHNAME);
    WCHAR temp[MAX_PATH], dir[MAX_PATH];
    DWORD len = GetTempPathW(MAX_PATH, temp);
    CHECK(len && len < MAX_PATH - 32);
    CHECK(GetTempFileNameW(temp, L"cmp", 0, dir));
    CHECK(DeleteFileW(dir));
    CHECK(create(NULL, dir, NULL, FALSE) == 0);
    CHECK(create(NULL, dir, NULL, FALSE) == ERROR_ALREADY_EXISTS);
    CHECK(RemoveDirectoryW(dir));

    WCHAR image[128], key[260] = L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\ShellCompatibility\\Applications\\";
    len = GetModuleFileNameW(NULL, image, 128);
    CHECK(len && len < 128);
    const WCHAR *base = wcsrchr(image, L'\\');
    wcscat(key, base ? base + 1 : image);
    HKEY h = NULL;
    DWORD disposition = 0, zero = 0;
    CHECK(RegCreateKeyExW(HKEY_LOCAL_MACHINE, key, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, &disposition) == 0);
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(RegSetValueExW(h, L"NOvalidateFSIDs", 0, REG_DWORD, (BYTE *)&zero, 4) == 0);
    CHECK(RegCloseKey(h) == 0);
    BOOL active = mode(12);
    CHECK(RegDeleteKeyW(HKEY_LOCAL_MACHINE, key) == 0);
    CHECK(active && !mode(11) && !mode(0xffffffff));
    puts("PASS zero_compat65");
    return 0;
}
