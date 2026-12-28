// WinHTTP URL transforms and date formatting operate on local memory only.
#undef _WIN32_WINNT
#include "check.h"
#include <winhttp.h>
#ifndef ICU_REJECT_USERPWD
#define ICU_REJECT_USERPWD 0x00004000
#endif
#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)
int main(void) {
    HMODULE dll = LoadLibraryW(L"winhttp.dll");
    CHECK(dll);
    BIND(dll, WinHttpCrackUrl);
    BIND(dll, WinHttpCreateUrl);
    BIND(dll, WinHttpTimeToSystemTime);
    BIND(dll, WinHttpTimeFromSystemTime);
    BYTE raw[sizeof(URL_COMPONENTS) + 2];
    memset(raw, 0xa5, sizeof raw);
    URL_COMPONENTS parts = {0};
    parts.dwStructSize = sizeof(parts);
    WCHAR host[32], path[64], extra[32];
    parts.lpszHostName = host;
    parts.dwHostNameLength = 32;
    parts.lpszUrlPath = path;
    parts.dwUrlPathLength = 64;
    parts.lpszExtraInfo = extra;
    parts.dwExtraInfoLength = 32;
    memcpy(raw + 1, &parts, sizeof(parts));
    URL_COMPONENTS *odd = (URL_COMPONENTS *)(raw + 1);
    host[0] = 0xa5a5;
    CHECK(!pWinHttpCrackUrl(L"https://name%40host.invalid/p", 0, ICU_REJECT_USERPWD | ICU_DECODE, odd));
    CHECK(GetLastError() == ERROR_WINHTTP_INVALID_URL && host[0] == 0xa5a5);
    CHECK(pWinHttpCrackUrl(L"HTTPS://%68ost.invalid/%C3%A9%3Fq=1", 0, ICU_DECODE, odd));
    memcpy(&parts, raw + 1, sizeof(parts));
    CHECK(parts.nScheme == INTERNET_SCHEME_HTTPS && parts.nPort == 443);
    CHECK(!wcscmp(host, L"host.invalid") && parts.dwHostNameLength == 12);
    CHECK(parts.dwUrlPathLength == 3 && path[0] == '/' && path[1] == 0xc3 && path[2] == 0xa9 && !path[3]);
    CHECK(!wcscmp(extra, L"?q=1") && parts.dwExtraInfoLength == 4);
    DWORD count = 0;
    CHECK(!pWinHttpCreateUrl(odd, 0, NULL, &count));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && count > 1 && count <= 64);
    DWORD needed = count;
    WCHAR output[64];
    CHECK(pWinHttpCreateUrl(odd, 0, output, &count));
    CHECK(count + 1 == needed && !wcscmp(output, L"https://host.invalid/\x00c3\x00a9?q=1"));
    parts.lpszUserName = L"name";
    parts.dwUserNameLength = 4;
    memcpy(raw + 1, &parts, sizeof(parts));
    CHECK(!pWinHttpCreateUrl(odd, ICU_REJECT_USERPWD, output, &count));
    CHECK(GetLastError() == ERROR_WINHTTP_INVALID_URL);
    CHECK(raw[0] == 0xa5 && raw[sizeof(raw) - 1] == 0xa5);
    BYTE time[sizeof(SYSTEMTIME) + 2];
    memset(time, 0xa5, sizeof(time));
    SYSTEMTIME *oddtime = (SYSTEMTIME *)(time + 1);
    CHECK(pWinHttpTimeToSystemTime(L"Fri, 07 Jan 2005 12:06:35 GMT", oddtime));
    CHECK(pWinHttpTimeFromSystemTime(oddtime, output));
    CHECK(!wcscmp(output, L"Fri, 07 Jan 2005 12:06:35 GMT"));
    CHECK(time[0] == 0xa5 && time[sizeof(time) - 1] == 0xa5);
    CHECK(FreeLibrary(dll));
    puts("PASS winhttp_url");
    return 0;
}
