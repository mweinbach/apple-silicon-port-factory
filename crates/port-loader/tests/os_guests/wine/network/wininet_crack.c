// Syntax and borrowed-component checks only. No network or file I/O.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
#include <stddef.h>

_Static_assert(sizeof(URL_COMPONENTSA) == 104, "Win64 URL_COMPONENTSA");
_Static_assert(sizeof(URL_COMPONENTSW) == 104, "Win64 URL_COMPONENTSW");
_Static_assert(offsetof(URL_COMPONENTSW, nPort) == 36, "Win64 port");
_Static_assert(offsetof(URL_COMPONENTSA, dwExtraInfoLength) == 96, "Win64 extra count");

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(InternetCrackUrlA);
    BIND(InternetCrackUrlW);
    BIND(InternetCreateUrlA);
    BIND(InternetSetCookieA);

    BYTE raw[106];
    memset(raw, 0x88, sizeof(raw));
    URL_COMPONENTSA a = {0};
    a.dwStructSize = sizeof(a);
    a.dwSchemeLength = a.dwHostNameLength = a.dwUserNameLength = 1;
    a.dwPasswordLength = a.dwUrlPathLength = a.dwExtraInfoLength = 1;
    memcpy(raw + 1, &a, sizeof(a));
    const CHAR link[] = "FtP://guest:tag@archive.invalid:2121/a?x#end";
    const CHAR counted[] = "FtP://guest:tag@archive.invalid:2121/a?x#endignore";
    CHECK(p_InternetCrackUrlA(counted, sizeof(link) - 1, 0, (void *)(raw + 1)));
    memcpy(&a, raw + 1, sizeof(a));
    CHECK(a.nScheme == INTERNET_SCHEME_FTP && a.nPort == 2121);
    CHECK(a.lpszScheme == counted && a.dwSchemeLength == 3);
    CHECK(a.lpszUserName == counted + 6 && a.dwUserNameLength == 5);
    CHECK(a.lpszPassword == counted + 12 && a.dwPasswordLength == 3);
    CHECK(a.lpszHostName == counted + 16 && a.dwHostNameLength == 15);
    CHECK(a.lpszUrlPath == strstr(counted, "/a?") && a.dwUrlPathLength == 2);
    CHECK(a.lpszExtraInfo == strchr(counted, '?') && a.dwExtraInfoLength == 6);
    CHECK(raw[0] == 0x88 && raw[105] == 0x88);
    CHAR out[80];
    DWORD size = sizeof(out);
    CHECK(p_InternetCreateUrlA((void *)(raw + 1), 0, out, &size));
    CHECK(size == sizeof(link) - 1 && !strcmp(link, out));

    // Wine InternetCreateUrlA_test CREATE_URL3 and CREATE_URL5. Reusing
    // a counted field after clearing its text keeps the sizing result.
    CHAR empty[] = "";
    a.lpszPassword = empty;
    memcpy(raw + 1, &a, sizeof(a));
    memset(out, '#', sizeof(out));
    CHECK(!p_InternetCreateUrlA((void *)(raw + 1), 0, out, &size));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size == sizeof(link));
    CHECK(out[0] == '#' && out[sizeof(link) - 1] == '#');
    CHECK(p_InternetCreateUrlA((void *)(raw + 1), 0, out, &size));
    CHECK(size == sizeof(link) - 1 && !strcmp(out, "FtP://guest:"));
    CHECK(out[sizeof("FtP://guest:")] == '#');
    a.lpszUserName = empty;
    memcpy(raw + 1, &a, sizeof(a));
    size = sizeof(out);
    memset(out, '#', sizeof(out));
    CHECK(p_InternetCreateUrlA((void *)(raw + 1), 0, out, &size));
    CHECK(size == sizeof(link) - 1 && !strcmp(out, "FtP://"));
    CHECK(out[sizeof("FtP://")] == '#');
    CHECK(raw[0] == 0x88 && raw[105] == 0x88);

    CHECK(!p_InternetSetCookieA("ftp://archive.invalid/", NULL, "x=1"));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    URL_COMPONENTSW w = {0};
    w.dwStructSize = sizeof(w);
    w.dwHostNameLength = w.dwUrlPathLength = w.dwExtraInfoLength = 1;
    const WCHAR file[] = L"file:///C:/A%20B/..#id";
    CHECK(p_InternetCrackUrlW(file, 0, 0, &w));
    CHECK(w.nScheme == INTERNET_SCHEME_FILE && !w.lpszHostName);
    CHECK(w.lpszUrlPath == file + 7 && w.dwUrlPathLength == 12);
    CHECK(w.lpszExtraInfo == file + 19 && w.dwExtraInfoLength == 3);

    BYTE data[130];
    memset(data, 0x99, sizeof(data));
    WCHAR info[8];
    w.lpszExtraInfo = info;
    w.dwExtraInfoLength = 8;
    w.lpszUrlPath = (WCHAR *)(data + 1);
    w.dwUrlPathLength = 64;
    CHECK(p_InternetCrackUrlW(file, 0, 0, &w));
    const WCHAR expected[] = L"C:\\A B\\..\\";
    CHECK(w.dwUrlPathLength == sizeof(expected) / sizeof(WCHAR) - 1);
    CHECK(!memcmp(data + 1, expected, sizeof(expected)));
    CHECK(!memcmp(info, L"#id", sizeof(L"#id")));
    CHECK(data[0] == 0x99 && data[129] == 0x99);

    memset(&a, 0, sizeof(a));
    a.dwStructSize = sizeof(a);
    a.dwHostNameLength = a.dwUrlPathLength = 1;
    CHECK(p_InternetCrackUrlA("gopher://list.invalid/item", 0, 0, &a));
    CHECK(a.nScheme == INTERNET_SCHEME_GOPHER && a.nPort == 0);
    CHECK(a.dwHostNameLength == 12 && a.dwUrlPathLength == 5);
    memset(&a, 0, sizeof(a));
    a.dwStructSize = sizeof(a);
    a.lpszUrlPath = out;
    a.dwUrlPathLength = 6;
    memset(out, '#', sizeof(out));
    CHECK(!p_InternetCrackUrlA("ftp://host.invalid/a%20b?x", 0, ICU_DECODE, &a));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && out[0] == '#');
    a.dwUrlPathLength = 7;
    CHECK(p_InternetCrackUrlA("ftp://host.invalid/a%20b?x", 0, ICU_DECODE, &a));
    CHECK(!strcmp(out, "/a b?x") && a.nPort == 21);
    CHECK(!p_InternetCrackUrlA("ftp://host.invalid:65536", 0, 0, &a));
    CHECK(GetLastError() == ERROR_INTERNET_INVALID_URL);
    puts("PASS wininet_crack");
    return 0;
}
