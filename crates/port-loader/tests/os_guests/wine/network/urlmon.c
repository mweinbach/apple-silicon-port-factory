// No URL is opened. Check Win64 COM layouts, borrowed buffers, guest
// resolution and negative cases using the SDK declarations.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>
#include <winhttp.h>
#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

int main(void) {
    HMODULE url = LoadLibraryW(L"urlmon.dll"), http = LoadLibraryW(L"winhttp.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(url && http && ole);
    BIND(url, CreateUri);
    BIND(url, CreateIUriBuilder);
    BIND(url, CoInternetQueryInfo);
    BIND(url, CoInternetGetSecurityUrl);
    BIND(ole, CoTaskMemFree);
    BIND(http, WinHttpSetDefaultProxyConfiguration);
    BIND(http, WinHttpTimeToSystemTime);
    CHECK(GetProcAddress(url, MAKEINTRESOURCEA(108)) && GetProcAddress(url, MAKEINTRESOURCEA(363)));
    CHECK(!GetProcAddress(url, "IsInternetESCEnabledLocal"));
    ULONG(WINAPI * convert)(const VARIANT *, ULONG) = (void *)GetProcAddress(url, MAKEINTRESOURCEA(387));
    VARIANT number = {0};
    V_VT(&number) = VT_UI4;
    V_UI4(&number) = 742;
    CHECK(convert && convert(&number, 5) == 742);
    CHECK(!pWinHttpSetDefaultProxyConfiguration(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    SYSTEMTIME time = {0};
    CHECK(pWinHttpTimeToSystemTime(L"Sun, 06 Nov 1994 08:49:37 GMT", &time));
    CHECK(time.wYear == 1994 && time.wMonth == 11 && time.wDay == 6 && time.wSecond == 37);

    const WCHAR *text = L"https://example.test:8443/dir/index.txt?old#fragment";
    BYTE bytes[7];
    memset(bytes, 0x5a, sizeof(bytes));
    DWORD count = 99, used = 99;
    CHECK(pCoInternetQueryInfo(text, QUERY_USES_NETWORK, 0, bytes + 1, 3, &count, 0) == E_FAIL);
    CHECK(bytes[1] == 0x5a);
    CHECK(pCoInternetQueryInfo(text, QUERY_USES_NETWORK, 0, bytes + 1, 4, &count, 0) == S_OK);
    memcpy(&used, bytes + 1, sizeof(used));
    CHECK(count == 4 && !used && bytes[0] == 0x5a && bytes[5] == 0x5a);
    WCHAR *sec = NULL;
    CHECK(pCoInternetGetSecurityUrl(text, &sec, PSU_DEFAULT, 0) == S_OK);
    CHECK(sec && !wcscmp(sec, L"https:example.test"));
    pCoTaskMemFree(sec);

    IUri *base = NULL, *result = NULL;
    IUriBuilder *builder = NULL;
    CHECK(pCreateUri(text, 0, 0, &base) == S_OK && base);
    CHECK(pCreateIUriBuilder(base, 0, 0, &builder) == S_OK && builder);
    CHECK(IUriBuilder_CreateUriSimple(builder, 0, 0, &result) == S_OK && result == base);
    IUri_Release(result);
    IUri_Release(base);
    CHECK(IUriBuilder_SetHost(builder, NULL) == E_INVALIDARG);
    CHECK(IUriBuilder_SetQuery(builder, L"x=9") == S_OK);
    CHECK(IUriBuilder_RemoveProperties(builder, Uri_HAS_FRAGMENT) == S_OK);
    LPCWSTR query = NULL;
    CHECK(IUriBuilder_GetQuery(builder, &count, &query) == S_OK && count == 4);
    CHECK(query && !wcscmp(query, L"?x=9"));
    CHECK(IUriBuilder_CreateUriWithFlags(builder, 0, 0, 0, 0, &result) == S_OK && result);
    CHECK(IUriBuilder_Release(builder) == 0);
    DWORD port = 0;
    CHECK(IUri_GetPort(result, &port) == S_OK && port == 8443);
    CHECK(IUri_GetPropertyLength(result, Uri_PROPERTY_PATH_AND_QUERY, &count, 0) == S_OK);
    CHECK(count == wcslen(L"/dir/index.txt?x=9"));
    CHECK(IUri_Release(result) == 0);
    CHECK(FreeLibrary(ole) && FreeLibrary(http) && FreeLibrary(url));
    puts("PASS urlmon");
    return 0;
}
