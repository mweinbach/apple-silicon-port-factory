// WinINet's eight implemented Wine 12 local aliases share their A target.
// Time conversion and invalid-argument checks do not start a transport.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>

#define ALIAS(symbol)                                                          \
    __typeof__(&symbol##A) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol &&p_##symbol == (__typeof__(&symbol##A))GetProcAddress(inet, #symbol "A"))

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    ALIAS(InternetConfirmZoneCrossing);
    __typeof__(&InternetConfirmZoneCrossingW) zone_w =
        (void *)GetProcAddress(inet, "InternetConfirmZoneCrossingW");
    CHECK(zone_w);
    CHAR secure[] = "https://one.invalid:80/file";
    CHAR safe[] = "HTTPS://other.invalid:443/a%20b";
    CHAR plain[] = "http://one.invalid/";
    CHAR malformed[] = "http://host:65536";
    CHECK(!p_InternetConfirmZoneCrossing(NULL, secure, safe, TRUE));
    CHECK(p_InternetConfirmZoneCrossing(NULL, plain, secure, FALSE) == ERROR_CANCELLED);
    CHECK(p_InternetConfirmZoneCrossing(NULL, secure, plain, TRUE) == ERROR_CANCELLED);
    CHECK(p_InternetConfirmZoneCrossing(NULL, malformed, malformed, FALSE) == ERROR_CANCELLED);
    WCHAR site[] = L"http://[::1]:81/";
    WCHAR other[] = L"HTTP://other.invalid:443/";
    CHECK(!zone_w(NULL, site, other, FALSE));
    CHECK(zone_w(NULL, NULL, other, TRUE) == ERROR_CANCELLED);

    ALIAS(InternetGetConnectedStateEx);
    ALIAS(InternetTimeFromSystemTime);
    ALIAS(InternetTimeToSystemTime);
    ALIAS(InternetSetStatusCallback);
    ALIAS(DeleteUrlCacheEntry);
    ALIAS(UnlockUrlCacheEntryFile);
    ALIAS(SetUrlCacheEntryGroup);

    DWORD state = 99;
    CHAR name[] = "preserved";
    CHECK(!p_InternetGetConnectedStateEx(&state, name, sizeof(name), 1));
    CHECK(state == 99 && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!strcmp(name, "preserved"));

    BYTE raw[sizeof(SYSTEMTIME) + 2];
    memset(raw, 0xcc, sizeof(raw));
    const CHAR date[] = "Sun, 06 Nov 1994 08:49:37 GMT";
    CHECK(p_InternetTimeToSystemTime(date, (void *)(raw + 1), 0));
    SYSTEMTIME value;
    memcpy(&value, raw + 1, sizeof(value));
    CHECK(value.wYear == 1994 && value.wMonth == 11 && value.wDay == 6);
    CHECK(value.wHour == 8 && value.wMinute == 49 && value.wSecond == 37);
    CHECK(raw[0] == 0xcc && raw[sizeof(raw) - 1] == 0xcc);
    CHAR text[64] = {0};
    CHECK(p_InternetTimeFromSystemTime((void *)(raw + 1), INTERNET_RFC1123_FORMAT, text, sizeof(text)));
    CHECK(!strcmp(text, date));
    puts("PASS wininet_aliases");
    return 0;
}
