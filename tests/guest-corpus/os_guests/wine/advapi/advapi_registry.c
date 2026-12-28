// Exercise the process-local registry through the port-runner Win64 bridge.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(symbol, ...)                                                     \
    LONG(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(adv, #symbol); \
    CHECK(symbol != NULL)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(RegOpenCurrentUser, REGSAM, PHKEY);
    BIND(RegOpenUserClassesRoot, HANDLE, DWORD, REGSAM, PHKEY);
    BIND(RegDisablePredefinedCache, void);
    BIND(RegOverridePredefKey, HKEY, HKEY);
    BIND(RegLoadMUIStringW, HKEY, LPCWSTR, LPWSTR, DWORD, LPDWORD, DWORD, LPCWSTR);
    BIND(RegCreateKeyExW, HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
    BIND(RegOpenKeyExW, HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
    BIND(RegSetValueExW, HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
    BIND(RegQueryValueExW, HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
    BIND(RegNotifyChangeKeyValue, HKEY, BOOL, DWORD, HANDLE, BOOL);
    BIND(RegCloseKey, HKEY);
    BIND(RegDeleteKeyW, HKEY, LPCWSTR);

    HANDLE token = (HANDLE)(LONG_PTR)-4;
    uint64_t storage[2] = {UINT64_MAX, UINT64_MAX};
    PHKEY out = (PHKEY)((BYTE *)storage + 1);
    CHECK(RegOpenUserClassesRoot(token, 1, KEY_READ, out) == ERROR_INVALID_PARAMETER);
    CHECK(RegOpenUserClassesRoot(token, 0, KEY_READ, out) == ERROR_SUCCESS);
    HKEY classes = NULL;
    memcpy(&classes, out, sizeof(classes));
    CHECK(classes && classes != HKEY_CLASSES_ROOT && (BYTE)storage[0] == 0xff);
    CHECK((storage[1] >> 8) == (UINT64_MAX >> 8));
    CHECK(RegCloseKey(classes) == ERROR_SUCCESS);
    CHECK(RegCloseKey(classes) == ERROR_INVALID_HANDLE);

    const WCHAR keyname[] = L"PortRegistryGuestExtra";
    const WCHAR label[] = L"Label";
    const WCHAR text[] = L"No resource reference";
    HKEY user = HKEY_CURRENT_USER, key = NULL;
    DWORD disposition = 0;
    CHECK(RegCreateKeyExW(user, keyname, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &key,
                          &disposition) == ERROR_SUCCESS);
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(RegSetValueExW(key, label, 0, REG_SZ, (const BYTE *)text, sizeof(text)) == ERROR_SUCCESS);
    CHECK(RegOverridePredefKey(user, key) == ERROR_SUCCESS);
    CHECK(RegCloseKey(key) == ERROR_SUCCESS);
    CHECK(RegOverridePredefKey(user, key) == ERROR_INVALID_HANDLE);
    WCHAR buf[48] = {0xffff};
    DWORD size = 0xfeedbeef;
    CHECK(RegLoadMUIStringW(user, label, buf, 3, &size, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(RegLoadMUIStringW(user, label, buf, sizeof(buf), &size, 0, NULL) == ERROR_INVALID_DATA);
    CHECK(size == 0xfeedbeef && buf[0] == 0xffff);

    size = sizeof(buf);
    DWORD type = 0;
    HKEY zero_extended = (HKEY)(UINT_PTR)0x80000001U;
    CHECK(RegQueryValueExW(zero_extended, label, NULL, &type, (BYTE *)buf, &size) == ERROR_SUCCESS);
    CHECK(type == REG_SZ && size == sizeof(text) && !memcmp(buf, text, sizeof(text)));
    HKEY actual = NULL;
    CHECK(RegOpenCurrentUser(KEY_READ, &actual) == ERROR_SUCCESS && actual != user);
    CHECK(RegOpenKeyExW(actual, keyname, 0, KEY_READ, &key) == ERROR_SUCCESS);
    CHECK(RegCloseKey(key) == ERROR_SUCCESS && RegCloseKey(actual) == ERROR_SUCCESS);
    HANDLE remapped = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(remapped != NULL);
    CHECK(RegNotifyChangeKeyValue(zero_extended, FALSE, REG_NOTIFY_CHANGE_NAME, remapped, TRUE) ==
          ERROR_SUCCESS);
    CHECK(WaitForSingleObject(remapped, 0) == WAIT_TIMEOUT);
    CHECK(RegDisablePredefinedCache() == ERROR_SUCCESS);
    CHECK(WaitForSingleObject(remapped, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(remapped));
    CHECK(RegOpenKeyExW(user, keyname, 0, KEY_READ, &key) == ERROR_SUCCESS);
    CHECK(RegCloseKey(key) == ERROR_SUCCESS);
    CHECK(RegDeleteKeyW(user, keyname) == ERROR_SUCCESS);
    const WCHAR zone[] =
        L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\Pacific Standard Time";
    const WCHAR expected[] = L"Pacific Standard Time";
    const WCHAR base[] = L"C:\\Windows\\System32";
    CHECK(RegOpenKeyExW(HKEY_LOCAL_MACHINE, zone, 0, KEY_READ, &key) == ERROR_SUCCESS);
    CHECK(RegLoadMUIStringW(key, L"MUI_Std", NULL, 0, &size, 0, base) == ERROR_MORE_DATA);
    CHECK(size == sizeof(expected));
    CHECK(RegLoadMUIStringW(key, L"MUI_Std", buf, 4, NULL, 1, base) == ERROR_SUCCESS);
    CHECK(buf[0] == L'P' && !buf[1]);
    CHECK(RegLoadMUIStringW(key, L"MUI_Std", buf, sizeof(buf), &size, 0, base) == ERROR_SUCCESS);
    CHECK(size == sizeof(expected) && !memcmp(buf, expected, sizeof(expected)));
    CHECK(RegCloseKey(key) == ERROR_SUCCESS);
    CHECK(FreeLibrary(adv));
    puts("registry extra ok");
    puts("PASS advapi_registry");
    return 0;
}
