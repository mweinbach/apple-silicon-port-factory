#include "check.h"

int main(void) {
    HMODULE mod = LoadLibraryW(L"shdocvw.dll");
    CHECK(mod != NULL);
    BOOL (WINAPI *query)(void) = (void *)GetProcAddress(mod, MAKEINTRESOURCEA(167));
    CHECK(query && !GetProcAddress(mod, "IsIEDefaultBrowser"));
    const WCHAR sandbox[] = L"Software\\PortTests\\Browser167";
    const WCHAR install[] = L"Software\\Clients\\StartMenuInternet\\IEXPLORE.EXE\\InstallInfo";
    const WCHAR choice[] = L"Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\http\\UserChoice";
    HKEY key = NULL;
    CHECK(!RegCreateKeyExW(HKEY_CURRENT_USER, sandbox, 0, NULL, REG_OPTION_VOLATILE,
                           KEY_ALL_ACCESS, NULL, &key, NULL));
    CHECK(!RegOverridePredefKey(HKEY_CURRENT_USER, key));
    CHECK(!RegOverridePredefKey(HKEY_LOCAL_MACHINE, key));
    DWORD visible = 1;
    CHECK(!RegSetKeyValueW(key, choice, L"ProgId", REG_SZ, L"IE.HTTP", sizeof(L"IE.HTTP")));
    CHECK(!query());
    CHECK(!RegSetKeyValueW(key, install, L"IconsVisible", REG_DWORD, &visible, sizeof(visible)));
    CHECK(query());
    CHECK(!RegSetKeyValueW(key, choice, L"ProgId", REG_SZ, L"Other", sizeof(L"Other")));
    CHECK(!query());
    CHECK(!RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL));
    CHECK(!RegOverridePredefKey(HKEY_CURRENT_USER, NULL));
    CHECK(!RegCloseKey(key));
    CHECK(!RegDeleteTreeW(HKEY_CURRENT_USER, sandbox));
    puts("PASS zero_shdocvw_browser");
    return 0;
}
