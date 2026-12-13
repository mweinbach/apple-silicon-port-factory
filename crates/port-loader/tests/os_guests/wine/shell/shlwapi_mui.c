/* Isolated Win64 guest probe for localized shell helpers. Only use the
 * runtime's emulated HKCU and virtual Windows filesystem. For the indirect
 * RT_STRING test link shlwapi_strings.rc and define WITH_STRING_TABLE. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define SLOT(ret, name, ordinal, ...)                                                               \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(helpers, MAKEINTRESOURCEA(ordinal)); \
    CHECK(p##name && !GetProcAddress(helpers, #name))
#define BIND(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE helpers = LoadLibraryW(L"shlwapi.dll");
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    HMODULE reg = LoadLibraryW(L"advapi32.dll");
    CHECK(helpers && shell && reg);
    SLOT(HRESULT, SHLoadRegUIStringW, 439, HKEY, LPCWSTR, LPWSTR, DWORD);
    SLOT(HRESULT, SHGetWebFolderFilePathA, 440, LPCSTR, LPSTR, DWORD);
    SLOT(HRESULT, SHGetWebFolderFilePathW, 441, LPCWSTR, LPWSTR, DWORD);
    SLOT(DWORD, GetUIVersion, 542, void);
    BIND(reg, RegCreateKeyExW);
    BIND(reg, RegSetValueExW);
    BIND(reg, RegDeleteValueW);
    BIND(reg, RegCloseKey);
    BIND(reg, RegDeleteKeyW);

    HRESULT(WINAPI * version)(void *) = (void *)GetProcAddress(shell, "DllGetVersion");
    DWORD info[5] = {sizeof(info), 0, 0, 0, 0};
    CHECK(version && version(info) == S_OK && info[1] > 0);
    CHECK(pGetUIVersion() == info[1]);

    const WCHAR subkey[] = L"Software\\{83473855-6386-478a-a145-aabdb1d553cc}";
    HKEY key = NULL;
    CHECK(pRegCreateKeyExW(HKEY_CURRENT_USER, subkey, 0, NULL, 0, KEY_SET_VALUE | KEY_QUERY_VALUE, NULL, &key,
                           NULL) == ERROR_SUCCESS);
    const WCHAR label[] = L"UI string";
    BYTE guarded[128];
    memset(guarded, 0xdd, sizeof(guarded));
    WCHAR *odd = (WCHAR *)(void *)(guarded + 1);
    CHECK(pRegSetValueExW(key, NULL, 0, REG_SZ, (const BYTE *)label, sizeof(label)) == ERROR_SUCCESS);
    CHECK(pSHLoadRegUIStringW(key, NULL, odd, 9) == E_FAIL);
    CHECK(pSHLoadRegUIStringW(key, NULL, odd, 10) == S_OK);
    CHECK(!memcmp(guarded + 1, label, sizeof(label)) && guarded[0] == 0xdd && guarded[21] == 0xdd);
    CHECK(pRegSetValueExW(key, NULL, 0, REG_SZ, (const BYTE *)label, sizeof(label) - 2) == ERROR_SUCCESS);
    CHECK(pSHLoadRegUIStringW(key, NULL, odd, 9) == E_FAIL);
    CHECK(pSHLoadRegUIStringW(key, NULL, odd, 10) == S_OK);
    WCHAR wide[520];
#ifdef WITH_STRING_TABLE
    wide[0] = '@';
    DWORD n = GetModuleFileNameW(NULL, wide + 1, 480);
    CHECK(n && n < 480);
    memcpy(wide + 1 + n, L",-701;v2", sizeof(L",-701;v2"));
    DWORD bytes = (DWORD)((wcslen(wide) + 1) * sizeof(WCHAR));
    CHECK(pRegSetValueExW(key, NULL, 0, REG_SZ, (const BYTE *)wide, bytes) == ERROR_SUCCESS);
    CHECK(pSHLoadRegUIStringW(key, NULL, wide, 520) == S_OK);
    CHECK(!wcscmp(wide, L"Test resource"));
#endif
    CHECK(pRegDeleteValueW(key, NULL) == ERROR_SUCCESS);
    CHECK(pSHLoadRegUIStringW(key, NULL, wide, 520) == E_FAIL);
    CHECK(pRegCloseKey(key) == ERROR_SUCCESS);
    CHECK(pRegDeleteKeyW(HKEY_CURRENT_USER, subkey) == ERROR_SUCCESS);

    char narrow[200];
    const char leaf[] = "web-test-{c3dca5f1-67cb-4cbd-91df-5055396032d9}.htm";
    const WCHAR leaf_w[] = L"web-test-{c3dca5f1-67cb-4cbd-91df-5055396032d9}.htm";
    CHECK(pSHGetWebFolderFilePathA(leaf, narrow, 200) == E_FAIL);
    CHECK(!strncmp(narrow, "C:\\Windows\\Web\\", 15) && !strcmp(narrow + 15, leaf));
    CHECK(pSHGetWebFolderFilePathW(leaf_w, wide, 520) == E_FAIL);
    CHECK(!wcsncmp(wide, L"C:\\Windows\\Web\\", 15) && !wcscmp(wide + 15, leaf_w));
    CHECK(FreeLibrary(reg) && FreeLibrary(shell) && FreeLibrary(helpers));
    puts("PASS shlwapi_mui");
    return 0;
}
