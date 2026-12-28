// Thread-local WinINet error codes from URL, cache and invalid read paths.
// No server or transport. These paths carry no FTP response text.
#define SECURITY_WIN32
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
#include <winineti.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(InternetGetLastResponseInfoA);
    BIND(InternetGetLastResponseInfoW);
    BIND(InternetCreateUrlW);
    BIND(GetUrlCacheConfigInfoA);
    BIND(InternetOpenA);
    BIND(InternetReadFile);
    BIND(InternetCloseHandle);

    URL_COMPONENTSW url = {0};
    url.dwStructSize = sizeof(url);
    url.nScheme = INTERNET_SCHEME_HTTP;
    url.lpszHostName = L"test.invalid";
    DWORD size = 0, error = 98;
    CHECK(!p_InternetCreateUrlW(&url, 0, NULL, &size));
    CHECK(size == sizeof(L"http://test.invalid") && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    SetLastError(199);
    CHAR text[4] = {1, 2, 3, 4};
    size = 4;
    CHECK(p_InternetGetLastResponseInfoA(&error, text, &size));
    CHECK(error == ERROR_INSUFFICIENT_BUFFER && !size && !text[0] && text[1] == 2);

    CHECK(!p_GetUrlCacheConfigInfoA(NULL, NULL, CACHE_CONFIG_CONTENT_PATHS_FC));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    error = 123;
    CHECK(!p_InternetGetLastResponseInfoW(&error, NULL, &size));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && !size && error == 123);
    BYTE unaligned[4] = {1, 2, 3, 4};
    size = 1;
    CHECK(p_InternetGetLastResponseInfoW(&error, (void *)(unaligned + 1), &size));
    CHECK(error == ERROR_INVALID_PARAMETER && size == 1);
    CHECK(unaligned[0] == 1 && !unaligned[1] && !unaligned[2] && unaligned[3] == 4);

    HINTERNET session = p_InternetOpenA("response-test", INTERNET_OPEN_TYPE_DIRECT, NULL, NULL, 0);
    CHECK(session);
    CHECK(p_InternetGetLastResponseInfoA(&error, text, &size));
    CHECK(!error && !size);
    DWORD bytes;
    CHECK(!p_InternetReadFile(NULL, text, 1, &bytes));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!p_InternetGetLastResponseInfoA(NULL, text, &size));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!p_InternetGetLastResponseInfoA(&error, text, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(p_InternetGetLastResponseInfoA(&error, text, &size));
    CHECK(error == ERROR_INVALID_HANDLE && !size);
    CHECK(p_InternetCloseHandle(session));
    puts("PASS wininet_response");
    return 0;
}
