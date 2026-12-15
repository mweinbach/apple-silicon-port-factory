#include "check.h"

static BOOL matches(HKEY root, LPCWSTR ext, LPCWSTR name, LPCWSTR expected) {
    WCHAR data[64];
    DWORD size = sizeof(data), type = 0;
    return !RegGetValueW(root, ext, name, RRF_RT_REG_SZ, &type, data, &size)
        && type == REG_SZ && !lstrcmpW(data, expected);
}

int main(void) {
    HMODULE mod = LoadLibraryW(L"shdocvw.dll");
    CHECK(mod);
    void (WINAPI *ensure)(void) = (void *)GetProcAddress(mod, MAKEINTRESOURCEA(176));
    CHECK(ensure && !GetProcAddress(mod, "EnsureWebViewRegSettings"));
    const WCHAR sandbox[] = L"PortTestsWebView439";
    const WCHAR temporary[] = L"PortTestsWebView439Volatile";
    HKEY key = NULL;
    CHECK(!RegCreateKeyExW(HKEY_CURRENT_USER, temporary, 0, NULL, REG_OPTION_VOLATILE,
                           KEY_ALL_ACCESS, NULL, &key, NULL));
    CHECK(!RegOverridePredefKey(HKEY_CLASSES_ROOT, key));
    ensure();
    HKEY child = NULL;
    CHECK(RegOpenKeyExW(key, L".htm", 0, KEY_READ, &child) == ERROR_FILE_NOT_FOUND);
    CHECK(!RegOverridePredefKey(HKEY_CLASSES_ROOT, NULL));
    CHECK(!RegCloseKey(key));
    CHECK(!RegDeleteTreeW(HKEY_CURRENT_USER, temporary));
    CHECK(!RegCreateKeyExW(HKEY_CURRENT_USER, sandbox, 0, NULL, REG_OPTION_NON_VOLATILE,
                           KEY_ALL_ACCESS, NULL, &key, NULL));
    CHECK(!RegOverridePredefKey(HKEY_CLASSES_ROOT, key));
    CHECK(!RegSetKeyValueW(key, L".htm", NULL, REG_SZ, L"Custom", sizeof(L"Custom")));
    CHECK(!RegSetKeyValueW(key, L".html", L"Content Type", REG_SZ, L"", sizeof(L"")));
    ensure();
    CHECK(matches(key, L".htm", NULL, L"Custom"));
    CHECK(matches(key, L".htm", L"Content Type", L"text/html"));
    CHECK(matches(key, L".html", NULL, L"htmlfile"));
    CHECK(matches(key, L".html", L"Content Type", L""));
    CHECK(!RegDeleteTreeW(key, L".htm"));
    ensure();
    CHECK(matches(key, L".htm", NULL, L"htmlfile"));
    CHECK(matches(key, L".htm", L"Content Type", L"text/html"));
    CHECK(!RegOverridePredefKey(HKEY_CLASSES_ROOT, NULL));
    CHECK(!RegCloseKey(key));
    CHECK(!RegDeleteTreeW(HKEY_CURRENT_USER, sandbox));
    puts("PASS zero_webview439");
    return 0;
}
