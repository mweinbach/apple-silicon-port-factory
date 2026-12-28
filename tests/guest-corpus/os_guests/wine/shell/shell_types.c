// Additional Win64 shell probe. The caller's current user and classes roots
// point to an isolated volatile subtree. Never opens mail or executes a command.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <shlwapi.h>
#define GET(module, ret, sym, ...)                                        \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(module, #sym); \
    CHECK(sym != NULL)

static int exercise(HMODULE reg) {
    HMODULE shell = LoadLibraryA("shell32.dll");
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(shell && shlwapi && ole);
    GET(shell, HRESULT, SHGetFolderPathW, HWND, int, HANDLE, DWORD, LPWSTR);
    GET(shell, HRESULT, SHGetFolderPathA, HWND, int, HANDLE, DWORD, LPSTR);
    GET(shell, HRESULT, SHGetFolderPathAndSubDirA, HWND, int, HANDLE, DWORD, LPCSTR, LPSTR);
    GET(shell, HRESULT, SHGetKnownFolderPath, const GUID *, DWORD, HANDLE, LPWSTR *);
    GET(shell, HRESULT, SHSetUnreadMailCountW, LPCWSTR, DWORD, LPCWSTR);
    GET(shell, HRESULT, SHEnumerateUnreadMailAccountsW, HKEY, DWORD, LPWSTR, int);
    GET(shlwapi, HRESULT, AssocGetPerceivedType, LPCWSTR, int *, DWORD *, LPWSTR *);
    GET(ole, void, CoTaskMemFree, void *);
    GET(reg, LSTATUS, RegSetKeyValueW, HKEY, LPCWSTR, LPCWSTR, DWORD, LPCVOID, DWORD);
    GET(reg, LSTATUS, RegGetValueW, HKEY, LPCWSTR, LPCWSTR, DWORD, LPDWORD, PVOID, LPDWORD);

    static const WCHAR title[] = L"Probe@Example.Invalid";
    static const WCHAR account[] =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\UnreadMail\\Probe@Example.Invalid";
    BYTE data[128];
    memset(data, 0x5a, sizeof data);
    CHECK(SHSetUnreadMailCountW(title, 3, NULL) == E_INVALIDARG);
    CHECK(SHSetUnreadMailCountW(title, 3, L"opaque sample") == S_OK);
    CHECK(SHEnumerateUnreadMailAccountsW(NULL, 0, (LPWSTR)(data + 1), 3) ==
          HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(data[1] == 0x5a);
    CHECK(SHEnumerateUnreadMailAccountsW(NULL, 0, (LPWSTR)(data + 1), sizeof title / sizeof(WCHAR)) == S_OK);
    CHECK(!memcmp(data + 1, title, sizeof title));
    CHECK(data[0] == 0x5a && data[sizeof title + 1] == 0x5a);
    DWORD value = 0, bytes = sizeof value;
    CHECK(RegGetValueW(HKEY_CURRENT_USER, account, L"MessageCount", RRF_RT_REG_DWORD, NULL, &value, &bytes) ==
          0);
    CHECK(bytes == 4 && value == 3);
    CHECK(SHSetUnreadMailCountW(title, 0, L"other text") == S_OK);
    CHECK(SHEnumerateUnreadMailAccountsW(HKEY_CURRENT_USER, 1, (LPWSTR)(data + 1), 60) ==
          HRESULT_FROM_WIN32(ERROR_NO_MORE_ITEMS));
    CHECK(RegGetValueW(HKEY_CURRENT_USER, account, L"MessageCount", RRF_RT_REG_DWORD, NULL, &value, &bytes) ==
          0);
    CHECK(value == 0);

    static const WCHAR extension[] = L".shellprobe";
    static const WCHAR label[] = L"ExampleMedia";
    CHECK(RegSetKeyValueW(HKEY_CLASSES_ROOT, extension, L"PerceivedType", REG_SZ, label, sizeof label) == 0);
    memset(data, 0x55, sizeof data);
    int *kind = (int *)(data + 1);
    DWORD *flags = (DWORD *)(data + 5);
    LPWSTR *name = (LPWSTR *)(data + 9);
    CHECK(AssocGetPerceivedType(extension, kind, flags, name) == S_OK);
    int actual_kind;
    DWORD actual_flags;
    LPWSTR actual_name;
    memcpy(&actual_kind, kind, 4);
    memcpy(&actual_flags, flags, 4);
    memcpy(&actual_name, name, 8);
    CHECK(actual_kind == -3 && actual_flags == 1 && actual_name != NULL);
    CHECK(!memcmp(actual_name, label, sizeof label));
    CoTaskMemFree(actual_name);
    CHECK(AssocGetPerceivedType(L".PnG", kind, flags, NULL) == S_OK);
    memcpy(&actual_kind, kind, 4);
    memcpy(&actual_flags, flags, 4);
    CHECK(actual_kind == 2 && actual_flags == 0x16);
    CHECK(FAILED(AssocGetPerceivedType(L".shell_probe_missing", kind, flags, name)));
    memcpy(&actual_kind, kind, 4);
    memcpy(&actual_flags, flags, 4);
    memcpy(&actual_name, name, 8);
    CHECK(actual_kind == -2 && actual_flags == 0 && !actual_name);
    CHECK(data[0] == 0x55 && data[17] == 0x55);

    static const WCHAR classes[] = L"Software\\Classes\\.shellprobe";
    static const WCHAR audio[] = L"audio";
    CHECK(RegSetKeyValueW(HKEY_CURRENT_USER, classes, L"PerceivedType", REG_SZ, audio, sizeof audio) == 0);
    CHECK(AssocGetPerceivedType(extension, kind, flags, name) == S_OK);
    memcpy(&actual_kind, kind, 4);
    memcpy(&actual_flags, flags, 4);
    memcpy(&actual_name, name, 8);
    CHECK(actual_kind == 3 && actual_flags == 1 && actual_name != NULL);
    CHECK(!memcmp(actual_name, audio, sizeof audio));
    CoTaskMemFree(actual_name);

    // Exercise registry redirection without requesting filesystem changes.
    static const WCHAR roots[] =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
    static const WCHAR source[] = L"%SystemRoot%\\ShellProbe";
    static const WCHAR current[] = L"C:\\Windows\\ShellProbe";
    static const WCHAR child[] = L"C:\\Windows\\ShellProbe\\Caf\u00e9";
    static const GUID documents = {
        0xfdd39ad0, 0x238f, 0x46af, {0xad, 0xb4, 0x6c, 0x85, 0x48, 0x03, 0x69, 0xc7}};
    CHECK(RegSetKeyValueW(HKEY_CURRENT_USER, roots, L"Personal", REG_EXPAND_SZ, source, sizeof source) == 0);
    enum { personal = 5, dont_verify = 0x4000 };
    BYTE buffer[2 * MAX_PATH + 2];
    memset(buffer, 0x5a, sizeof buffer);
    CHECK(SHGetFolderPathW(NULL, personal | dont_verify, NULL, 0, (LPWSTR)(buffer + 1)) == S_OK);
    CHECK(!memcmp(buffer + 1, current, sizeof current));
    CHECK(buffer[0] == 0x5a && buffer[sizeof current + 1] == 0x5a);
    CHECK(SHGetFolderPathW(NULL, personal | dont_verify, NULL, 1, (LPWSTR)(buffer + 1)) == S_OK);
    CHECK(memcmp(buffer + 1, current, sizeof current) != 0);

    static const char ansi_current[] = "C:\\Windows\\ShellProbe";
    memset(buffer, 0x5a, sizeof buffer);
    CHECK(SHGetFolderPathA(NULL, personal | dont_verify, NULL, 0, (LPSTR)(buffer + 1)) == S_OK);
    CHECK(!memcmp(buffer + 1, ansi_current, sizeof ansi_current));
    CHECK(buffer[0] == 0x5a && buffer[sizeof ansi_current + 1] == 0x5a);
    char suffix[32], expected[MAX_PATH];
    CHECK(WideCharToMultiByte(CP_ACP, 0, L"Caf\u00e9", -1, suffix + 1, sizeof suffix - 1, NULL, NULL) > 1);
    int n = WideCharToMultiByte(CP_ACP, 0, child, -1, expected, sizeof expected, NULL, NULL);
    CHECK(n > 1 && n < MAX_PATH);
    CHECK(SHGetFolderPathAndSubDirA(NULL, personal | dont_verify, NULL, 0, suffix + 1, (LPSTR)(buffer + 1)) ==
          S_OK);
    CHECK(!memcmp(buffer + 1, expected, n));
    CHECK(buffer[0] == 0x5a && buffer[n + 1] == 0x5a);
    CHECK(SHGetFolderPathAndSubDirA(NULL, personal | dont_verify, NULL, 0, "..\\other",
                                    (LPSTR)(buffer + 1)) == E_ACCESSDENIED);
    CHECK(buffer[0] == 0x5a && buffer[1] == 0);

    memset(buffer, 0x5a, sizeof buffer);
    memcpy(buffer + 1, &documents, sizeof documents);
    CHECK(SHGetKnownFolderPath((const GUID *)(buffer + 1), dont_verify, NULL, (LPWSTR *)(buffer + 19)) ==
          S_OK);
    memcpy(&actual_name, buffer + 19, sizeof actual_name);
    CHECK(actual_name && !memcmp(actual_name, current, sizeof current));
    CHECK(buffer[18] == 0x5a && buffer[27] == 0x5a);
    CoTaskMemFree(actual_name);

    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE reg = LoadLibraryA("advapi32.dll");
    CHECK(reg != NULL);
    GET(reg, LSTATUS, RegCreateKeyExW, HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES,
        PHKEY, LPDWORD);
    GET(reg, LSTATUS, RegOverridePredefKey, HKEY, HKEY);
    GET(reg, LSTATUS, RegDeleteTreeW, HKEY, LPCWSTR);
    GET(reg, LSTATUS, RegCloseKey, HKEY);
    HKEY test = NULL;
    DWORD disposition = 0;
    const WCHAR *key = L"Software\\ShellTypesVolatileProbe";
    CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &test,
                          &disposition) == 0);
    if (disposition != REG_CREATED_NEW_KEY) {
        RegCloseKey(test);
        CHECK(disposition == REG_CREATED_NEW_KEY);
    }
    LSTATUS user = RegOverridePredefKey(HKEY_CURRENT_USER, test);
    LSTATUS classes = RegOverridePredefKey(HKEY_CLASSES_ROOT, test);
    int fail = user || classes ? 1 : exercise(reg);
    if (!classes)
        CHECK(RegOverridePredefKey(HKEY_CLASSES_ROOT, NULL) == 0);
    if (!user)
        CHECK(RegOverridePredefKey(HKEY_CURRENT_USER, NULL) == 0);
    CHECK(RegCloseKey(test) == 0);
    CHECK(RegDeleteTreeW(HKEY_CURRENT_USER, key) == 0);
    CHECK(user == 0 && classes == 0);
    if (fail)
        return fail;
    puts("shelltypes OK");
    puts("PASS shell_types");
    return 0;
}
