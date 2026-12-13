// Pure byte and security-string probes. No activation, URL access or loading
// of a resource DLL is required to locate a synthetic guest module.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>
#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

int main(void) {
    HMODULE url = LoadLibraryW(L"urlmon.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(url && ole);
    BIND(url, FindMimeFromData);
    BIND(url, CoInternetParseUrl);
    BIND(ole, CoTaskMemFree);

    BYTE raw[132];
    memset(raw, 0x4b, sizeof(raw));
    LPWSTR *mime = (LPWSTR *)(raw + 1), result = (LPWSTR)(uintptr_t)42;
    memcpy(mime, &result, sizeof(result));
    BYTE data[] = "MZ<html>";
    CHECK(pFindMimeFromData(NULL, L"test.htm", data, 0, NULL, 0, mime, 0) == E_FAIL);
    memcpy(&result, mime, sizeof(result));
    CHECK(result == (LPWSTR)(uintptr_t)42 && raw[0] == 0x4b && raw[9] == 0x4b);
    static const struct {
        LPCWSTR hint, expected;
    } cases[] = {
        {NULL, L"text/html"},
        {L"text/plain", L"text/html"},
        {L"image/pjpeg", L"application/x-msdownload"},
        {L"application/x-guest; name=x", L"application/x-guest"},
    };
    for (unsigned i = 0; i < sizeof(cases) / sizeof(cases[0]); ++i) {
        CHECK(pFindMimeFromData(NULL, NULL, data, sizeof(data) - 1, cases[i].hint, 0, mime, 0) == S_OK);
        memcpy(&result, mime, sizeof(result));
        CHECK(result && !wcscmp(result, cases[i].expected));
        pCoTaskMemFree(result);
        CHECK(raw[0] == 0x4b && raw[9] == 0x4b);
    }

    LPWSTR output = (LPWSTR)(raw + 1);
    DWORD n = 0;
    const WCHAR expected[] = L"file://C:\\Windows\\system32\\mshtml.dll";
    const DWORD count = (DWORD)(sizeof(expected) / sizeof(expected[0]));
    memset(raw, 0x4b, sizeof(raw));
    CHECK(pCoInternetParseUrl(L"about:blank", PARSE_SECURITY_URL, 0, output, 11, &n, 0) == S_FALSE);
    CHECK(n == 12 && raw[1] == 0x4b);
    CHECK(pCoInternetParseUrl(L"about:blank", PARSE_SECURITY_URL, 0, output, n, &n, 0) == S_OK);
    CHECK(n == 12 && !memcmp(output, L"about:blank", 2 * n));
    CHECK(pCoInternetParseUrl(L"res://MSHTML.dll/blank.htm", PARSE_SECURITY_URL, 0, output, count, &n, 0) ==
          S_OK);
    CHECK(n == count && !memcmp(output, expected, sizeof(expected)));
    CHECK(raw[0] == 0x4b && raw[sizeof(expected) + 1] == 0x4b);
    CHECK(pCoInternetParseUrl(L"res://..\\mshtml.dll/1", PARSE_SECURITY_URL, 0, output, count, &n, 0) ==
          MK_E_SYNTAX);
    CHECK(pCoInternetParseUrl(L"res://missing-guest-urlmon.dll/1", PARSE_SECURITY_URL, 0, output, count, &n,
                              0) == MK_E_SYNTAX);
    CHECK(!memcmp(output, expected, sizeof(expected)));
    CHECK(FreeLibrary(ole) && FreeLibrary(url));
    puts("PASS urlmon_mime");
    return 0;
}
