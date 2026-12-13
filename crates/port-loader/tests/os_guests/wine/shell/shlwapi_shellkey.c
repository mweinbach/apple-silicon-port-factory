#undef _WIN32_WINNT
#include "check.h"

#define SHELL_NAME L"ShellKey-{240b20af-2407-4d43-a87f-443b3ca18e63}"
#define SHELL_FLAGS 0x31u

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"shlwapi.dll");
    CHECK(dll);
#define ORD(n) ((void *)GetProcAddress(dll, MAKEINTRESOURCEA(n)))
    HKEY(WINAPI * get_key)(DWORD, LPCWSTR, BOOL) = ORD(491);
    HRESULT(WINAPI * get)(DWORD, LPCWSTR, LPCWSTR, DWORD *, void *, DWORD *) = ORD(516);
    HRESULT(WINAPI * set)(DWORD, LPCWSTR, LPCWSTR, DWORD, const void *, DWORD) = ORD(517);
    HRESULT(WINAPI * del)(DWORD, LPCWSTR, LPCWSTR) = ORD(518);
    HRESULT(WINAPI * alloc)(DWORD, LPCWSTR, LPCWSTR, DWORD *, void **, DWORD *) = ORD(519);
    CHECK(get_key && get && set && del && alloc && !GetProcAddress(dll, "SKGetValueW"));
    CHECK(!get_key(0x41, SHELL_NAME, TRUE));
    const WCHAR *bases[] = {L"Software", L"Software\\Classes"};
    DWORD dispositions[2] = {0};
    HKEY key = NULL;
    for (int i = 0; i < 2; i++) {
        CHECK(!RegCreateKeyExW(HKEY_CURRENT_USER, bases[i], 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS,
                               NULL, &key, &dispositions[i]));
        CHECK(!RegCloseKey(key));
    }
    CHECK(!get_key(SHELL_FLAGS, SHELL_NAME, FALSE));
    DWORD size = 0, type = 0, value = 0x1234abcdu;
    CHECK(get(SHELL_FLAGS, SHELL_NAME, NULL, NULL, NULL, &size) == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
    CHECK(set(SHELL_FLAGS, SHELL_NAME, NULL, REG_DWORD, &value, 4) == S_OK);
    key = get_key(SHELL_FLAGS, SHELL_NAME, FALSE);
    CHECK(key && get(SHELL_FLAGS, SHELL_NAME, NULL, &type, NULL, &size) == S_OK);
    CHECK(type == REG_DWORD && size == 4);
    BYTE out[10];
    memset(out, 0xcc, sizeof(out));
    size = 3;
    CHECK(get(SHELL_FLAGS, SHELL_NAME, NULL, &type, out + 1, &size) == HRESULT_FROM_WIN32(ERROR_MORE_DATA));
    CHECK(size == 4 && out[1] == 0xcc);
    CHECK(get(SHELL_FLAGS, SHELL_NAME, NULL, &type, out + 1, &size) == S_OK);
    CHECK(!memcmp(out + 1, &value, 4) && out[0] == 0xcc && out[5] == 0xcc);
    CHECK(alloc(SHELL_FLAGS, SHELL_NAME, NULL, &type, (void **)(out + 1), &size) == S_OK);
    void *data = NULL;
    memcpy(&data, out + 1, sizeof(data));
    CHECK(size == 4 && data && !memcmp(data, &value, 4) && out[9] == 0xcc);
    CHECK(!LocalFree(data));
    CHECK(del(SHELL_FLAGS, SHELL_NAME, NULL) == S_OK);
    CHECK(del(SHELL_FLAGS, SHELL_NAME, NULL) == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
    CHECK(RegQueryValueExW(key, NULL, NULL, &type, NULL, &size) == ERROR_FILE_NOT_FOUND);
    CHECK(!RegCloseKey(key));
    CHECK(!RegDeleteTreeW(HKEY_CURRENT_USER, L"Software\\Classes\\" SHELL_NAME));
    for (int i = 1; i >= 0; i--) {
        if (dispositions[i] == REG_CREATED_NEW_KEY)
            CHECK(!RegDeleteKeyW(HKEY_CURRENT_USER, bases[i]));
    }
    puts("PASS shlwapi_shellkey");
    return 0;
}
