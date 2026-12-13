// x86-64 WinINet explicit in-memory metadata probe. No HTTP or disk access.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
#include <stddef.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

_Static_assert(sizeof(INTERNET_CACHE_ENTRY_INFOA) == 112, "Win64 ANSI layout");
_Static_assert(sizeof(INTERNET_CACHE_ENTRY_INFOW) == 112, "Win64 wide layout");
_Static_assert(offsetof(INTERNET_CACHE_ENTRY_INFOA, LastModifiedTime) == 44, "FILETIME");
_Static_assert(offsetof(INTERNET_CACHE_ENTRY_INFOA, lpHeaderInfo) == 80, "headers");
_Static_assert(offsetof(INTERNET_CACHE_ENTRY_INFOA, lpszFileExtension) == 96, "extension");

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(CommitUrlCacheEntryA);
    BIND(CommitUrlCacheEntryW);
    BIND(GetUrlCacheEntryInfoA);
    BIND(GetUrlCacheEntryInfoW);
    BIND(GetUrlCacheEntryInfoExA);
    BIND(GetUrlCacheEntryInfoExW);
    BIND(SetUrlCacheEntryInfoA);
    BIND(SetUrlCacheEntryInfoW);
    BIND(FindFirstUrlCacheEntryA);
    BIND(FindFirstUrlCacheEntryW);
    BIND(FindNextUrlCacheEntryA);
    BIND(FindNextUrlCacheEntryW);
    BIND(FindCloseUrlCache);
    BIND(DeleteUrlCacheEntryA);
    BIND(DeleteUrlCacheEntryW);
    // The PE builder coalesces identical targets within a DLL.
    __typeof__(&DeleteUrlCacheEntryA) alias_DeleteUrlCacheEntry =
        (void *)GetProcAddress(inet, "DeleteUrlCacheEntry");
    CHECK(alias_DeleteUrlCacheEntry != NULL);
    CHECK(alias_DeleteUrlCacheEntry == p_DeleteUrlCacheEntryA);
    BOOL(WINAPI * expired_a)(LPCSTR, DWORD, FILETIME *) =
        (void *)GetProcAddress(inet, "IsUrlCacheEntryExpiredA");
    BOOL(WINAPI * expired_w)(LPCWSTR, DWORD, FILETIME *) =
        (void *)GetProcAddress(inet, "IsUrlCacheEntryExpiredW");
    CHECK(expired_a && expired_w);
    const CHAR first[] = "Visited: https://metadata.invalid/1";
    const WCHAR second[] = L"Visited: https://metadata.invalid/2";
    const FILETIME zero = {0, 0}, stamp = {0x12345678, 0x01daefef};
    BYTE header[] = {'T', 0, 'Y', '!'};
    WCHAR w_header[] = {L'X', L'=', 0xd83d, 0xdea2, 0};
    CHECK(p_CommitUrlCacheEntryA(first, NULL, zero, stamp, NORMAL_CACHE_ENTRY, header, 4, "html", NULL));
    CHECK(p_CommitUrlCacheEntryW(second, NULL, zero, stamp, NORMAL_CACHE_ENTRY, w_header, 0, L"txt", NULL));
    DWORD size = 0;
    CHECK(!p_GetUrlCacheEntryInfoA(first, NULL, &size));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size > 112 && size < 512);
    BYTE raw[514] = {0};
    INTERNET_CACHE_ENTRY_INFOA *info = (void *)(raw + 1);
    CHECK(p_GetUrlCacheEntryInfoA(first, info, &size));
    INTERNET_CACHE_ENTRY_INFOA value;
    memcpy(&value, raw + 1, sizeof(value));
    CHECK(value.dwStructSize == 112 && !strcmp(value.lpszSourceUrlName, first));
    CHECK(value.CacheEntryType == (NORMAL_CACHE_ENTRY | URLHISTORY_CACHE_ENTRY));
    CHECK(value.dwHeaderInfoSize == 4 && !memcmp(value.lpHeaderInfo, header, 4));
    CHECK(!strcmp(value.lpszFileExtension, "html"));
    CHECK(!memcmp(&value.LastModifiedTime, &stamp, sizeof(stamp)));
    CHECK(!p_GetUrlCacheEntryInfoExA(first, NULL, NULL, NULL, NULL, NULL, 0x200));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    value.CacheEntryType |= 0x10000000;
    memcpy(raw + 1, &value, sizeof(value));
    CHECK(p_SetUrlCacheEntryInfoA(first, info, CACHE_ENTRY_ATTRIBUTE_FC));
    CHECK(p_GetUrlCacheEntryInfoExA(first, NULL, NULL, NULL, NULL, NULL, 0x200));
    CHECK(p_GetUrlCacheEntryInfoExW(second, NULL, NULL, NULL, NULL, NULL, 0x200));

    FILETIME actual;
    CHECK(!expired_a(first, 0, &actual));
    CHECK(!memcmp(&stamp, &actual, sizeof(stamp)));
    size = 512;
    INTERNET_CACHE_ENTRY_INFOW *w_info = (void *)(raw + 1);
    CHECK(p_GetUrlCacheEntryInfoW(second, w_info, &size));
    INTERNET_CACHE_ENTRY_INFOW w_value;
    memcpy(&w_value, raw + 1, sizeof(w_value));
    CHECK(w_value.dwHeaderInfoSize == 4);
    CHECK(!memcmp(w_value.lpHeaderInfo, w_header, 4 * sizeof(WCHAR)));
    CHECK(!memcmp(w_value.lpszFileExtension, L"txt", sizeof(L"txt")));
    w_value.LastModifiedTime = zero;
    memcpy(raw + 1, &w_value, sizeof(w_value));
    CHECK(p_SetUrlCacheEntryInfoW(second, w_info, CACHE_ENTRY_MODTIME_FC));
    CHECK(!expired_w(second, 0, &actual));
    CHECK(!memcmp(&zero, &actual, sizeof(zero)));
    size = 512;
    HANDLE cursor = p_FindFirstUrlCacheEntryA("Visited:", info, &size);
    CHECK(cursor);
    size = 0;
    CHECK(!p_FindNextUrlCacheEntryW(cursor, NULL, &size));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size > 112 && size < 512);
    CHECK(p_FindNextUrlCacheEntryW(cursor, w_info, &size));
    CHECK(!p_FindNextUrlCacheEntryA(cursor, info, &size));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(p_FindCloseUrlCache(cursor));
    CHECK(!p_FindCloseUrlCache(cursor));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(alias_DeleteUrlCacheEntry(first));
    CHECK(!p_DeleteUrlCacheEntryA(first));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(p_DeleteUrlCacheEntryW(second));
    size = 512;
    CHECK(!p_FindFirstUrlCacheEntryW(L"Visited:", w_info, &size));
    CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(expired_a(first, 0, &actual));
    CHECK(!memcmp(&zero, &actual, sizeof(zero)));
    puts("PASS wininet_cache");
    return 0;
}
