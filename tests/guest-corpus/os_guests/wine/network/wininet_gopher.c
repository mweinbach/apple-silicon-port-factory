// Independent ASCII vectors from RFC 1436 p.4 and the Gopher+ descriptor
// grammar. Exercises locator string APIs only. No name lookups or connections.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(GopherCreateLocatorA);
    BIND(GopherCreateLocatorW);
    BIND(GopherGetLocatorTypeA);
    BIND(GopherGetLocatorTypeW);

    const CHAR item[] = "1Courses, Schedules, Calendars\t\tevents.ais.umn.edu\t9120\r\n";
    const CHAR host[] = "events.ais.umn.edu", name[] = "Courses, Schedules, Calendars";
    DWORD type = 0, count = 0;
    CHECK(p_GopherGetLocatorTypeA(item, &type));
    CHECK(type == GOPHER_TYPE_DIRECTORY);
    CHECK(p_GopherCreateLocatorA(host, 9120, name, NULL, 0, NULL, &count));
    CHECK(count == sizeof(item));
    CHAR ansi[sizeof(item) + 1];
    memset(ansi, '!', sizeof(ansi));
    --count;
    CHECK(!p_GopherCreateLocatorA(host, 9120, name, NULL, 0, ansi, &count));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(count == sizeof(item) && ansi[0] == '!');
    CHECK(p_GopherCreateLocatorA(host, 9120, name, NULL, 0, ansi, &count));
    CHECK(count == sizeof(item) - 1 && !memcmp(ansi, item, sizeof(item)));
    CHECK(ansi[sizeof(item)] == '!');

    const WCHAR expected[] = L"0Text\tfile\thost\t70\t+\r\n";
    BYTE unaligned[sizeof(expected) + 2];
    memset(unaligned, 0x67, sizeof(unaligned));
    count = sizeof(expected) / sizeof(WCHAR);
    CHECK(p_GopherCreateLocatorW(L"host", 0, L"Text", L"file",
                                 GOPHER_TYPE_TEXT_FILE | GOPHER_TYPE_GOPHER_PLUS, (void *)(unaligned + 1),
                                 &count));
    CHECK(count + 1 == sizeof(expected) / sizeof(WCHAR));
    CHECK(!memcmp(unaligned + 1, expected, sizeof(expected)));
    CHECK(unaligned[0] == 0x67 && unaligned[1 + sizeof(expected)] == 0x67);
    CHECK(p_GopherGetLocatorTypeW((void *)(unaligned + 1), &type));
    CHECK(type == (GOPHER_TYPE_TEXT_FILE | GOPHER_TYPE_GOPHER_PLUS));
    type = 123;
    CHECK(!p_GopherGetLocatorTypeW(L"1Bad\t\thost\t65536\r\n", &type));
    CHECK(type == 123 && GetLastError() == ERROR_GOPHER_INVALID_LOCATOR);
    CHECK(!p_GopherCreateLocatorA(host, 0, "tab\tinjected", NULL, 0, NULL, &count));
    CHECK(GetLastError() == ERROR_GOPHER_INVALID_LOCATOR);
    puts("PASS wininet_gopher");
    return 0;
}
