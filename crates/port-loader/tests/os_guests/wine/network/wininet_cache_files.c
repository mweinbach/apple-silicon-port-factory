// x86-64 WinINet explicit cache file and stream probe. No network access.
// Writes only files created by the cache APIs under the guest's virtual drive.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(CreateUrlCacheEntryA);
    BIND(CreateUrlCacheEntryW);
    BIND(CommitUrlCacheEntryA);
    BIND(CommitUrlCacheEntryW);
    BIND(RetrieveUrlCacheEntryFileA);
    BIND(RetrieveUrlCacheEntryFileW);
    BIND(RetrieveUrlCacheEntryStreamA);
    BIND(RetrieveUrlCacheEntryStreamW);
    BIND(ReadUrlCacheEntryStream);
    BIND(UnlockUrlCacheEntryFileA);
    BIND(UnlockUrlCacheEntryFileW);
    BIND(UnlockUrlCacheEntryStream);
    BIND(DeleteUrlCacheEntryA);
    // The PE builder coalesces identical targets within a DLL.
    __typeof__(&UnlockUrlCacheEntryFileA) alias_UnlockUrlCacheEntryFile =
        (void *)GetProcAddress(inet, "UnlockUrlCacheEntryFile");
    CHECK(alias_UnlockUrlCacheEntryFile != NULL);
    CHECK(alias_UnlockUrlCacheEntryFile == p_UnlockUrlCacheEntryFileA);

    const CHAR url[] = "https://stream.invalid/probe";
    const WCHAR url_w[] = L"https://stream.invalid/probe";
    const FILETIME zero = {0, 0};
    CHAR filename[MAX_PATH];
    WCHAR filename_w[MAX_PATH];
    CHECK(!p_CreateUrlCacheEntryW(url_w, 0, L"../path", filename_w, 0));
    CHECK(GetLastError() == ERROR_INVALID_NAME);
    CHECK(p_CreateUrlCacheEntryW(url_w, 0, L"txt", filename_w, 0));
    CHECK(p_CommitUrlCacheEntryW(url_w, filename_w, zero, zero, NORMAL_CACHE_ENTRY, NULL, 0, L"txt", NULL));
    CHECK(p_CreateUrlCacheEntryA(url, 8, "txt", filename, 0));
    HANDLE file = CreateFileA(filename, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD length = 0;
    CHECK(WriteFile(file, "abcdefgh", 8, &length, NULL) && length == 8);
    CHECK(CloseHandle(file));
    CHECK(p_CommitUrlCacheEntryA(url, filename, zero, zero, STICKY_CACHE_ENTRY, NULL, 0, "txt", NULL));
    CHECK(GetFileAttributesW(filename_w) == INVALID_FILE_ATTRIBUTES);

    BYTE raw[1026] = {0};
    INTERNET_CACHE_ENTRY_INFOA *a = (void *)(raw + 1);
    INTERNET_CACHE_ENTRY_INFOW *w = (void *)(raw + 1);
    DWORD size = 0;
    CHECK(!p_RetrieveUrlCacheEntryFileA(url, NULL, &size, 0));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size > 112 && size < 1024);
    CHECK(p_RetrieveUrlCacheEntryFileA(url, a, &size, 0));
    INTERNET_CACHE_ENTRY_INFOA actual;
    memcpy(&actual, raw + 1, sizeof(actual));
    CHECK(!strcmp(filename, actual.lpszLocalFileName));
    CHECK(actual.dwUseCount == 0 && actual.dwSizeLow == 8 && actual.dwSizeHigh == 0);
    size = 1024;
    CHECK(p_RetrieveUrlCacheEntryFileW(url_w, w, &size, 0));
    CHECK(alias_UnlockUrlCacheEntryFile(url, 0));
    CHECK(p_UnlockUrlCacheEntryFileW(url_w, 0));
    CHECK(!p_UnlockUrlCacheEntryFileA(url, 0));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    size = 1024;
    HANDLE first = p_RetrieveUrlCacheEntryStreamA(url, a, &size, FALSE, 0);
    CHECK(first);
    size = 1024;
    HANDLE second = p_RetrieveUrlCacheEntryStreamW(url_w, w, &size, TRUE, 0);
    CHECK(second && second != first);
    CHECK(!p_DeleteUrlCacheEntryA(url));
    CHECK(GetLastError() == ERROR_SHARING_VIOLATION);
    BYTE data[12];
    memset(data, 0x5a, sizeof(data));
    length = 3;
    CHECK(!p_ReadUrlCacheEntryStream(first, 0, data + 1, &length, 1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(p_ReadUrlCacheEntryStream(first, 1, data + 1, &length, 0));
    CHECK(length == 3 && !memcmp(data + 1, "bcd", 3));
    length = 10;
    CHECK(p_ReadUrlCacheEntryStream(first, 2, data + 1, &length, 0));
    CHECK(length == 2 && !memcmp(data + 1, "gh", 2));
    CHECK(p_UnlockUrlCacheEntryStream(first, 0));
    CHECK(!p_UnlockUrlCacheEntryStream(first, 0));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(GetFileAttributesA(filename) != INVALID_FILE_ATTRIBUTES);
    length = 10;
    CHECK(p_ReadUrlCacheEntryStream(second, 0, data + 1, &length, 0));
    CHECK(length == 8 && !memcmp(data + 1, "abcdefgh", 8));
    CHECK(data[0] == 0x5a && data[11] == 0x5a);
    CHECK(p_ReadUrlCacheEntryStream(second, 0, data + 1, &length, 0));
    CHECK(length == 0);
    CHECK(p_UnlockUrlCacheEntryStream(second, 0));
    CHECK(GetFileAttributesA(filename) == INVALID_FILE_ATTRIBUTES);
    puts("PASS wininet_cache_files");
    return 0;
}
