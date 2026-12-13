/* Local Windows Resource Protection inventory. No file or registry writes. */
#undef _WIN32_WINNT
#include "check.h"
#include <sfc.h>
#include <stddef.h>

typedef BOOL(WINAPI *NextFile)(HANDLE, PPROTECTED_FILE_DATA);
typedef BOOL(WINAPI *FileProtected)(HANDLE, LPCWSTR);
typedef BOOL(WINAPI *KeyProtected)(HKEY, LPCWSTR, REGSAM);

_Static_assert(sizeof(PROTECTED_FILE_DATA) == 524, "PROTECTED_FILE_DATA size");
_Static_assert(offsetof(PROTECTED_FILE_DATA, FileNumber) == 520, "FileNumber offset");

int main(void) {
    const char *providers[] = {"sfc.dll", "sfc_os.dll", "ext-ms-win-wrp-sfc-l1-1-0.dll"};
    for (size_t i = 0; i < sizeof(providers) / sizeof(*providers); ++i) {
        HMODULE dll = LoadLibraryA(providers[i]);
        CHECK(dll);
        NextFile next = (void *)GetProcAddress(dll, "SfcGetNextProtectedFile");
        FileProtected file = (void *)GetProcAddress(dll, "SfcIsFileProtected");
        KeyProtected key = (void *)GetProcAddress(dll, "SfcIsKeyProtected");
        CHECK(next && file && key);
        CHECK(!GetProcAddress(dll, "WinVerifyTrust"));
        CHECK(!GetProcAddress(dll, "SfcConnectToServer"));
        CHECK(!GetProcAddress(dll, MAKEINTRESOURCEA(3)));

        PROTECTED_FILE_DATA data, before;
        memset(&data, 0x5a, sizeof(data));
        data.FileNumber = 0;
        before = data;
        SetLastError(0x11223344);
        CHECK(!next(NULL, &data) && GetLastError() == ERROR_NO_MORE_FILES);
        CHECK(!memcmp(&before, &data, sizeof(data)));
        CHECK(!next(NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!next((HANDLE)1, &data) && GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(!file(NULL, L"C:\\Windows\\System32\\kernel32.dll") && GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(!file(NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!file(NULL, L"") && GetLastError() == ERROR_INVALID_NAME);

        CHECK(!key(HKEY_CURRENT_USER, NULL, 0) && GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(!key(HKEY_LOCAL_MACHINE, L"Software\\Example", KEY_WOW64_64KEY) &&
              GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(!key(HKEY_USERS, NULL, KEY_WOW64_32KEY) && GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(!key(HKEY_CLASSES_ROOT, L"", 0) && GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(!key(HKEY_CURRENT_CONFIG, NULL, 0) && GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(!key(HKEY_USERS, NULL, KEY_WOW64_64KEY | KEY_WOW64_32KEY) &&
              GetLastError() == ERROR_INVALID_PARAMETER);
    }
    HMODULE trust = LoadLibraryA("wintrust.dll");
    CHECK(trust && !GetProcAddress(trust, "SfcIsFileProtected"));
    puts("sfc local inventory passed");
    puts("PASS sfc_local");
    return 0;
}
