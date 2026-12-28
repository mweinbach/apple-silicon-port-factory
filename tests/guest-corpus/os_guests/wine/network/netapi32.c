// Win64 netapi32 guest. Check ABI shapes against the SDK declarations and
// exercise the generated exports, including stack parameters and PDWORD_PTR.
#undef _WIN32_WINNT
#include "check.h"
#include <lm.h>

#define NET_BIND(name)                                              \
    __typeof__(&name) p##name = (void *)GetProcAddress(net, #name); \
    CHECK(p##name != NULL)

int main(void) {
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    CHECK(net);
    NET_BIND(NetApiBufferAllocate);
    NET_BIND(NetApiBufferReallocate);
    NET_BIND(NetApiBufferSize);
    NET_BIND(NetApiBufferFree);
    NET_BIND(NetServerDiskEnum);
    NET_BIND(NetShareCheck);
    NET_BIND(NetRemoteComputerSupports);
    NET_BIND(NetGetDisplayInformationIndex);
    NET_BIND(NetQueryDisplayInformation);
    NET_BIND(NetGroupGetInfo);
    NET_BIND(NetGroupEnum);
    NET_BIND(NetGroupGetUsers);

    BYTE slot[10], narrow[6], *buf = NULL;
    memset(slot, 0x4c, sizeof(slot));
    memset(narrow, 0x5d, sizeof(narrow));
    DWORD bytes = 0;
    SetLastError(0x12345678);
    CHECK(pNetApiBufferAllocate(13, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x12345678);
    CHECK(!pNetApiBufferReallocate(NULL, 13, (LPVOID *)(slot + 1)));
    memcpy(&buf, slot + 1, sizeof(buf));
    CHECK(buf != NULL);
    buf[12] = 0x73;
    CHECK(!pNetApiBufferReallocate(buf, 101, (LPVOID *)(slot + 1)));
    memcpy(&buf, slot + 1, sizeof(buf));
    CHECK(buf && buf[12] == 0x73);
    CHECK(!pNetApiBufferSize(buf, (DWORD *)(narrow + 1)));
    memcpy(&bytes, narrow + 1, sizeof(bytes));
    CHECK(bytes >= 101 && narrow[0] == 0x5d && narrow[5] == 0x5d);
    CHECK(!pNetApiBufferReallocate(buf, 0, (LPVOID *)(slot + 1)));
    memcpy(&buf, slot + 1, sizeof(buf));
    CHECK(!buf && slot[0] == 0x4c && slot[9] == 0x4c);

    DWORD count = 0, total = 0, position = 0;
    CHECK(!pNetServerDiskEnum(NULL, 0, &buf, MAX_PREFERRED_LENGTH, &count, &total, &position));
    CHECK(buf && count && total == count && position == 0);
    CHECK(!pNetApiBufferSize(buf, &bytes) && bytes >= count * 6);
    DWORD mask = 0;
    for (DWORD i = 0; i < count; i++) {
        WCHAR *entry = (WCHAR *)buf + i * 3;
        CHECK(entry[0] >= L'A' && entry[0] <= L'Z' && entry[1] == L':' && !entry[2]);
        mask |= 1ul << (entry[0] - L'A');
    }
    CHECK(mask == GetLogicalDrives());
    CHECK(!pNetApiBufferFree(buf));
    CHECK(pNetServerDiskEnum(NULL, 2, &buf, 0, &count, &total, NULL) == ERROR_INVALID_LEVEL);
    DWORD flags = 0;
    CHECK(!pNetShareCheck(NULL, L"c:", &flags) && flags == (STYPE_DISKTREE | STYPE_SPECIAL));
    CHECK(pNetShareCheck(NULL, L"not-a-device", &flags) == NERR_DeviceNotShared);
    CHECK(flags == STYPE_SPECIAL);
    CHECK(!pNetRemoteComputerSupports(NULL, SUPPORTS_UNICODE, &flags) && flags == SUPPORTS_UNICODE);
    CHECK(pNetRemoteComputerSupports(NULL, 0, &flags) == ERROR_INVALID_PARAMETER);

    DWORD_PTR resume = (DWORD_PTR)1 << 32;
    CHECK(!pNetGroupEnum(NULL, 0, &buf, MAX_PREFERRED_LENGTH, &count, &total, &resume));
    CHECK(!count && !total && !resume && !buf);
    CHECK(!pNetGroupGetInfo(NULL, L"nOnE", 3, &buf));
    GROUP_INFO_3 *info = (GROUP_INFO_3 *)buf;
    CHECK(info && !wcscmp(info->grpi3_name, L"None") && info->grpi3_group_sid);
    DWORD rid = 0;
    memcpy(&rid, (BYTE *)info->grpi3_group_sid + 24, sizeof(rid));
    CHECK(rid == DOMAIN_GROUP_RID_USERS && info->grpi3_attributes == 7);
    CHECK(!pNetApiBufferFree(buf));
    CHECK(!pNetGetDisplayInformationIndex(NULL, 3, L"noN", &position));
    LPVOID page = NULL;
    DWORD status = pNetQueryDisplayInformation(NULL, 3, position, 1, MAX_PREFERRED_LENGTH, &count, &page);
    CHECK((!status || status == ERROR_MORE_DATA) && count == 1 && page);
    NET_DISPLAY_GROUP *g = page;
    CHECK(g->grpi3_group_id == rid && !wcscmp(g->grpi3_name, L"None"));
    CHECK(!pNetApiBufferFree(page));
    CHECK(!pNetGroupGetUsers(NULL, L"None", 1, &buf, MAX_PREFERRED_LENGTH, &count, &total, &resume));
    CHECK(count >= 2 && count == total && !resume && buf);
    GROUP_USERS_INFO_1 *members = (GROUP_USERS_INFO_1 *)buf;
    CHECK(members[0].grui1_attributes == 7 && members[0].grui1_name[0]);
    CHECK(!pNetApiBufferFree(buf));
    CHECK(FreeLibrary(net));
    puts("PASS netapi32");
    return 0;
}
