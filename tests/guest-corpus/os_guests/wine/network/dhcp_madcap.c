// Exercise only the local MADCAP API version and request ID helpers.
#undef _WIN32_WINNT
#include "check.h"
#include <madcapcl.h>
#include <stddef.h>

#define LOAD(name)                                                    \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dhcp, #name); \
    CHECK(p_##name)
_Static_assert(sizeof(MCAST_CLIENT_UID) == 16, "Win64 UID");
_Static_assert(offsetof(MCAST_CLIENT_UID, ClientUIDLength) == 8, "Win64 UID length");
_Static_assert(MCAST_CLIENT_ID_LEN == 17, "random lease id");

int main(void) {
    HMODULE dhcp = LoadLibraryA("dhcpcsvc.dll");
    CHECK(dhcp);
    LOAD(McastApiStartup);
    LOAD(McastApiCleanup);
    LOAD(McastGenUID);
    DWORD version = 2;
    BYTE storage[19], first[17];
    memset(storage, 0xf8, sizeof(storage));
    MCAST_CLIENT_UID uid = {storage + 1, MCAST_CLIENT_ID_LEN - 1};

    CHECK(p_McastApiStartup(&version) == ERROR_NOT_SUPPORTED);
    CHECK(version == MCAST_API_CURRENT_VERSION);
    CHECK(p_McastGenUID(&uid) == ERROR_NOT_READY);
    CHECK(!p_McastApiStartup(&version));
    version = 0;
    CHECK(!p_McastApiStartup(&version));
    CHECK(version == MCAST_API_VERSION_1);
    p_McastApiCleanup();
    CHECK(p_McastGenUID(&uid) == ERROR_INVALID_PARAMETER);
    CHECK(storage[1] == 0xf8 && uid.ClientUIDLength == 16);
    uid.ClientUIDLength = MCAST_CLIENT_ID_LEN;
    CHECK(!p_McastGenUID(&uid));
    CHECK(uid.ClientUIDLength == 17 && uid.ClientUID == storage + 1);
    CHECK(storage[0] == 0xf8 && storage[1] == 0 && storage[18] == 0xf8);
    memcpy(first, uid.ClientUID, sizeof(first));
    CHECK(!p_McastGenUID(&uid) && memcmp(first, uid.ClientUID, sizeof(first)));
    CHECK(storage[0] == 0xf8 && storage[1] == 0 && storage[18] == 0xf8);
    p_McastApiCleanup();
    CHECK(p_McastGenUID(&uid) == ERROR_NOT_READY);
    puts("PASS dhcp_madcap");
    return 0;
}
