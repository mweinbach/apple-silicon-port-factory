#include "check.h"
#include <lm.h>

int main(void) {
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    CHECK(net && is_port_builtin(net));
    __typeof__(&NetEnumerateTrustedDomains) enumerate =
        (void *)GetProcAddress(net, "NetEnumerateTrustedDomains");
    __typeof__(&NetApiBufferFree) release = (void *)GetProcAddress(net, "NetApiBufferFree");
    __typeof__(&NetApiBufferSize) size = (void *)GetProcAddress(net, "NetApiBufferSize");
    CHECK(enumerate && release && size);
    CHECK((DWORD)enumerate(NULL, NULL) == 0xc000000d);
    WCHAR remote[] = L"\\\\other.invalid";
    LPWSTR names = (LPWSTR)1;
    CHECK((DWORD)enumerate(remote, &names) == 0xc0000122 && !names);
    BYTE slot[10];
    memset(slot, 0xcc, sizeof(slot));
    CHECK(enumerate(NULL, (LPWSTR *)(slot + 1)) == 0);
    memcpy(&names, slot + 1, sizeof(names));
    CHECK(names && slot[0] == 0xcc && slot[9] == 0xcc);
    DWORD bytes = 0;
    CHECK(!size(names, &bytes) && bytes == 4);
    CHECK(!names[0] && !names[1] && !release(names));
    puts("PASS zero_nettrust");
    return 0;
}
