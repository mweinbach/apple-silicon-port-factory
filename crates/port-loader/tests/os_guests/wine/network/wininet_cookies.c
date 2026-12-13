// Standalone x86-64 WinINet guest. No InternetOpen or network operations.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, symbol, ...)                                                \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(inet, #symbol); \
    CHECK(symbol != NULL)

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet != NULL);
    BIND(BOOL, InternetSetCookieA, LPCSTR, LPCSTR, LPCSTR);
    BIND(BOOL, InternetSetCookieW, LPCWSTR, LPCWSTR, LPCWSTR);
    BIND(DWORD, InternetSetCookieExA, LPCSTR, LPCSTR, LPCSTR, DWORD, DWORD_PTR);
    BIND(DWORD, InternetSetCookieExW, LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD_PTR);
    BIND(BOOL, InternetGetCookieA, LPCSTR, LPCSTR, LPSTR, LPDWORD);
    BIND(BOOL, InternetGetCookieW, LPCWSTR, LPCWSTR, LPWSTR, LPDWORD);
    BIND(BOOL, InternetGetCookieExA, LPCSTR, LPCSTR, LPSTR, LPDWORD, DWORD, LPVOID);
    BIND(BOOL, InternetGetCookieExW, LPCWSTR, LPCWSTR, LPWSTR, LPDWORD, DWORD, LPVOID);
    BIND(BOOL, InternetSetOptionW, HANDLE, DWORD, LPVOID, DWORD);

    const char url[] = "https://guest.invalid/dir/file";
    const WCHAR url_w[] = L"https://guest.invalid/dir/file";
    const DWORD allow_http_only = 0x2000;
    char a[32];
    WCHAR w[32];
    DWORD count = 77;
    CHECK(!InternetGetCookieA(url, NULL, NULL, &count));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS && count == 0);
    CHECK(InternetSetCookieA(url, NULL, "a=1; Path=/"));
    CHECK(InternetSetCookieW(url_w, L"b", L"2"));
    CHECK(InternetGetCookieW(url_w, NULL, NULL, &count) && count == 18);
    count = 8;
    w[0] = L'X';
    CHECK(!InternetGetCookieW(url_w, NULL, w, &count));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && count == 18 && w[0] == L'X');
    count = 9;
    CHECK(InternetGetCookieW(url_w, NULL, w, &count));
    CHECK(count == 9 && !wcscmp(w, L"b=2; a=1"));

    CHECK(InternetSetCookieExA(url, NULL, "c=3; HttpOnly", 0, 0) == 5);
    CHECK(GetLastError() == ERROR_INVALID_OPERATION);
    CHECK(InternetSetCookieExW(url_w, NULL, L"c=3; HttpOnly", allow_http_only, 0) == 1);
    count = 32;
    CHECK(InternetGetCookieExA(url, NULL, a, &count, 0, NULL));
    CHECK(count == 9 && !strcmp(a, "b=2; a=1"));
    count = 32;
    CHECK(InternetGetCookieExW(url_w, NULL, w, &count, allow_http_only, NULL));
    CHECK(count == 14 && !wcscmp(w, L"b=2; c=3; a=1"));
    CHECK(!InternetSetCookieA(url, NULL, "c=4"));
    CHECK(GetLastError() == ERROR_INVALID_OPERATION);
    CHECK(InternetSetOptionW(NULL, 42, NULL, 0));
    CHECK(!InternetGetCookieExA(url, NULL, a, &count, allow_http_only, NULL));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS && count == 0);
    puts("PASS wininet_cookies");
    return 0;
}
