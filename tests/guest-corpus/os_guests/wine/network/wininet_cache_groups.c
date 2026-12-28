// Win64 URL cache group and filtered enumeration probe. No HTTP or file access.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
#include <stddef.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

_Static_assert(sizeof(GROUPID) == 8, "group ID is 64-bit");
_Static_assert(sizeof(INTERNET_CACHE_GROUP_INFOA) == 156, "ANSI group layout");
_Static_assert(sizeof(INTERNET_CACHE_GROUP_INFOW) == 276, "wide group layout");
_Static_assert(offsetof(INTERNET_CACHE_GROUP_INFOW, szGroupName) == 36, "inline name");

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(CreateUrlCacheGroup);
    BIND(DeleteUrlCacheGroup);
    BIND(FindFirstUrlCacheGroup);
    BIND(FindNextUrlCacheGroup);
    BIND(GetUrlCacheGroupAttributeA);
    BIND(GetUrlCacheGroupAttributeW);
    BIND(SetUrlCacheGroupAttributeA);
    BIND(SetUrlCacheGroupAttributeW);
    BIND(SetUrlCacheEntryGroupA);
    BIND(SetUrlCacheEntryGroupW);
    BIND(FindFirstUrlCacheEntryExA);
    BIND(FindFirstUrlCacheEntryExW);
    BIND(FindNextUrlCacheEntryExA);
    BIND(FindNextUrlCacheEntryExW);
    BIND(FindCloseUrlCache);
    BIND(CommitUrlCacheEntryA);
    BIND(DeleteUrlCacheEntryA);
    // The PE builder coalesces identical targets within a DLL.
    __typeof__(&SetUrlCacheEntryGroupA) alias_SetUrlCacheEntryGroup =
        (void *)GetProcAddress(inet, "SetUrlCacheEntryGroup");
    CHECK(alias_SetUrlCacheEntryGroup != NULL);
    CHECK(alias_SetUrlCacheEntryGroup == p_SetUrlCacheEntryGroupA);

    GROUPID unique = p_CreateUrlCacheGroup(CACHEGROUP_FLAG_GIDONLY, NULL);
    GROUPID group = p_CreateUrlCacheGroup(0, NULL);
    GROUPID backup = p_CreateUrlCacheGroup(0, NULL);
    CHECK(unique && group && backup && group != backup && unique != group);
    BYTE gid[10] = {0};
    GROUPID readback;
    HANDLE groups = p_FindFirstUrlCacheGroup(0, CACHEGROUP_SEARCH_ALL, NULL, 0, (void *)(gid + 1), NULL);
    CHECK(groups);
    memcpy(&readback, gid + 1, sizeof(readback));
    CHECK(readback == group);
    CHECK(p_FindNextUrlCacheGroup(groups, (void *)(gid + 1), NULL));
    memcpy(&readback, gid + 1, sizeof(readback));
    CHECK(readback == backup && gid[0] == 0 && gid[9] == 0);
    CHECK(!p_FindNextUrlCacheGroup(groups, &readback, NULL));
    CHECK(p_FindCloseUrlCache(groups));
    CHECK(!p_FindNextUrlCacheGroup(groups, &readback, NULL));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    INTERNET_CACHE_GROUP_INFOA a = {0};
    INTERNET_CACHE_GROUP_INFOW w = {0};
    DWORD size = 0;
    CHECK(!p_GetUrlCacheGroupAttributeA(group, 0, CACHEGROUP_ATTRIBUTE_GET_ALL, NULL, &size, NULL));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size == sizeof(a));
    CHECK(p_GetUrlCacheGroupAttributeA(group, 0, CACHEGROUP_ATTRIBUTE_GET_ALL, &a, &size, NULL));
    CHECK(a.dwGroupSize == sizeof(a) && a.dwGroupType == CACHEGROUP_TYPE_INVALID);
    a.dwOwnerStorage[3] = 0x99887766;
    a.dwDiskQuota = 64;
    memcpy(a.szGroupName, "testing", 8);
    CHECK(p_SetUrlCacheGroupAttributeA(group, 0, CACHEGROUP_READWRITE_MASK, &a, NULL));
    size = sizeof(w);
    CHECK(p_GetUrlCacheGroupAttributeW(group, 0, CACHEGROUP_ATTRIBUTE_GET_ALL, &w, &size, NULL));
    CHECK(w.dwOwnerStorage[3] == 0x99887766 && w.dwDiskQuota == 64);
    CHECK(!memcmp(w.szGroupName, L"testing", sizeof(L"testing")));
    w.dwGroupFlags = CACHEGROUP_FLAG_NONPURGEABLE;
    CHECK(p_SetUrlCacheGroupAttributeW(group, 0, CACHEGROUP_ATTRIBUTE_FLAG, &w, NULL));

    const CHAR first[] = "Visited: https://entry.invalid/1";
    const CHAR second[] = "Visited: https://entry.invalid/2";
    FILETIME zero = {0, 0};
    CHECK(p_CommitUrlCacheEntryA(first, NULL, zero, zero, NORMAL_CACHE_ENTRY, NULL, 0, NULL, NULL));
    CHECK(p_CommitUrlCacheEntryA(second, NULL, zero, zero, NORMAL_CACHE_ENTRY, NULL, 0, NULL, NULL));
    CHECK(!p_SetUrlCacheEntryGroupA(first, INTERNET_CACHE_GROUP_ADD, group | (1LL << 32), NULL, 0, NULL));
    CHECK(alias_SetUrlCacheEntryGroup(first, INTERNET_CACHE_GROUP_ADD, group, NULL, 0, NULL));
    CHECK(!p_SetUrlCacheEntryGroupA(first, INTERNET_CACHE_GROUP_ADD, group, NULL, 0, NULL));
    CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(p_SetUrlCacheEntryGroupA(second, INTERNET_CACHE_GROUP_ADD, group, NULL, 0, NULL));
    CHECK(p_SetUrlCacheEntryGroupW(L"Visited: https://entry.invalid/1", INTERNET_CACHE_GROUP_ADD, backup,
                                   NULL, 0, NULL));
    BYTE raw[1026] = {0};
    INTERNET_CACHE_ENTRY_INFOA *ansi = (void *)(raw + 1);
    INTERNET_CACHE_ENTRY_INFOW *wide = (void *)(raw + 1);
    size = 1024;
    CHECK(!p_FindFirstUrlCacheEntryExA("visited:", 0, URLHISTORY_CACHE_ENTRY, group, ansi, &size, NULL, NULL,
                                       &size));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE h = p_FindFirstUrlCacheEntryExW(L"visited:", 0, URLHISTORY_CACHE_ENTRY, group, wide, &size, NULL,
                                           NULL, NULL);
    CHECK(h);
    size = 0;
    CHECK(!p_FindNextUrlCacheEntryExW(h, NULL, &size, NULL, NULL, NULL));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size > 112 && size < 1024);
    CHECK(p_FindNextUrlCacheEntryExA(h, ansi, &size, NULL, NULL, NULL));
    INTERNET_CACHE_ENTRY_INFOA item;
    memcpy(&item, raw + 1, sizeof(item));
    CHECK(!strcmp(item.lpszSourceUrlName, second));
    CHECK(p_FindCloseUrlCache(h));
    CHECK(p_DeleteUrlCacheGroup(group, CACHEGROUP_FLAG_FLUSHURL_ONDELETE, NULL));
    size = 1024;
    h = p_FindFirstUrlCacheEntryExA(NULL, 0, 0, backup, ansi, &size, NULL, NULL, NULL);
    CHECK(h);
    memcpy(&item, raw + 1, sizeof(item));
    CHECK(!strcmp(item.lpszSourceUrlName, first));
    CHECK(p_FindCloseUrlCache(h));
    CHECK(!p_DeleteUrlCacheEntryA(second));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(p_DeleteUrlCacheGroup(backup, 0, NULL));
    CHECK(p_DeleteUrlCacheEntryA(first));
    CHECK(raw[0] == 0 && raw[1025] == 0);
    puts("PASS wininet_cache_groups");
    return 0;
}
