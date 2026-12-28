// Strictly offline. Every OpenUrl carries FROM_CACHE and the test never
// calls HttpSendRequest. Only the guest-created cache file is modified.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
#include <stddef.h>

_Static_assert(sizeof(INTERNET_BUFFERSA) == 56 && sizeof(INTERNET_BUFFERSW) == 56, "Win64 byte buffers");
_Static_assert(offsetof(INTERNET_BUFFERSA, lpvBuffer) == 32, "buffer pointer");
_Static_assert(offsetof(INTERNET_BUFFERSW, dwBufferLength) == 40, "byte count");
_Static_assert(IRF_USE_CONTEXT == IRF_NO_WAIT, "synchronous buffered reads share this flag bit");

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(InternetOpenA);
    BIND(InternetOpenUrlA);
    BIND(InternetOpenUrlW);
    BIND(InternetCloseHandle);
    BIND(InternetQueryOptionA);
    BIND(InternetQueryDataAvailable);
    BIND(HttpQueryInfoA);
    BIND(InternetReadFile);
    BIND(InternetReadFileExA);
    BIND(InternetReadFileExW);
    BIND(InternetSetFilePointer);
    BIND(InternetLockRequestFile);
    BIND(InternetUnlockRequestFile);
    BIND(CreateUrlCacheEntryA);
    BIND(CommitUrlCacheEntryA);
    BIND(DeleteUrlCacheEntryA);

    const CHAR url[] = "http://cache.invalid/offline";
    const WCHAR wide_url[] = L"http://cache.invalid/offline";
    HINTERNET session = p_InternetOpenA("cache-test", INTERNET_OPEN_TYPE_DIRECT, NULL, NULL, 0);
    CHECK(session);
    HANDLE initial = (HANDLE)1234;
    CHECK(!p_InternetLockRequestFile(NULL, &initial));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && initial == (HANDLE)1234);
    CHECK(!p_InternetLockRequestFile(session, &initial));
    CHECK(GetLastError() == ERROR_INTERNET_INCORRECT_HANDLE_TYPE && !initial);
    CHECK(!p_InternetOpenUrlA(session, url, NULL, 0, INTERNET_FLAG_FROM_CACHE, 0));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHAR filename[MAX_PATH];
    CHECK(p_CreateUrlCacheEntryA(url, 4, "txt", filename, 0));
    HANDLE file = CreateFileA(filename, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD bytes;
    CHECK(WriteFile(file, "A\0BC", 4, &bytes, NULL) && bytes == 4);
    CHECK(CloseHandle(file));

    const FILETIME zero = {0, 0};
    BYTE malformed[] = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n";
    CHECK(p_CommitUrlCacheEntryA(url, filename, zero, zero, NORMAL_CACHE_ENTRY, malformed,
                                 sizeof(malformed) - 1, "txt", NULL));
    SetLastError(0);
    CHECK(!p_InternetOpenUrlA(session, url, NULL, 0, INTERNET_FLAG_FROM_CACHE, 0));
    CHECK(GetLastError() == ERROR_HTTP_INVALID_SERVER_RESPONSE);
    BYTE header[] =
        "HTTP/1.1 203 Non-Authoritative Information\r\nContent-Length: 4\r\nContent-Type: text/plain\r\n\r\n";
    CHECK(p_CommitUrlCacheEntryA(url, filename, zero, zero, NORMAL_CACHE_ENTRY, header, sizeof(header) - 1,
                                 "txt", NULL));
    const DWORD_PTR request_context = 0x1122334455667788u;
    HINTERNET request =
        p_InternetOpenUrlW(session, wide_url, NULL, 0, INTERNET_FLAG_FROM_CACHE, request_context);
    CHECK(request);
    CHAR path[MAX_PATH];
    bytes = sizeof(path);
    CHECK(p_InternetQueryOptionA(request, INTERNET_OPTION_DATAFILE_NAME, path, &bytes));
    CHECK(!strcmp(path, filename) && bytes == strlen(path) + 1);
    DWORD flags = 0;
    bytes = sizeof(flags);
    CHECK(p_InternetQueryOptionA(request, INTERNET_OPTION_REQUEST_FLAGS, &flags, &bytes));
    CHECK(bytes == sizeof(flags) && (flags & INTERNET_REQFLAG_FROM_CACHE));
    DWORD code = 0;
    bytes = sizeof(code);
    CHECK(p_HttpQueryInfoA(request, HTTP_QUERY_STATUS_CODE | HTTP_QUERY_FLAG_NUMBER, &code, &bytes, NULL));
    CHECK(bytes == sizeof(code) && code == 203);
    CHECK(p_InternetQueryDataAvailable(request, &bytes, 0, 0) && bytes == 4);
    BYTE body[6] = {0xa5, 1, 2, 3, 4, 0xa6};
    CHECK(p_InternetReadFile(request, body + 1, 4, &bytes) && bytes == 4);
    CHECK(!memcmp(body + 1, "A\0BC", 4) && body[0] == 0xa5 && body[5] == 0xa6);
    CHECK(p_InternetSetFilePointer(request, -2, NULL, FILE_END, 0) == 2);
    CHECK(p_InternetReadFile(request, body + 1, 4, &bytes) && bytes == 2 && !memcmp(body + 1, "BC", 2));

    // The low DWORD can equal INVALID_SET_FILE_POINTER on success.
    BYTE high_bytes[sizeof(LONG) + 2];
    LONG high = 1;
    memset(high_bytes, 0x9c, sizeof(high_bytes));
    memcpy(high_bytes + 1, &high, sizeof(high));
    SetLastError(123);
    CHECK(p_InternetSetFilePointer(request, -1, high_bytes + 1, FILE_BEGIN, 0) == 0xffffffffu);
    CHECK(GetLastError() == ERROR_SUCCESS);
    memcpy(&high, high_bytes + 1, sizeof(high));
    CHECK(high == 1 && high_bytes[0] == 0x9c && high_bytes[sizeof(high_bytes) - 1] == 0x9c);
    CHECK(p_InternetQueryDataAvailable(request, &bytes, 0, 0) && !bytes);
    CHECK(p_InternetSetFilePointer(request, 0, NULL, FILE_CURRENT, 0) == 0xffffffffu);
    CHECK(GetLastError() == ERROR_ARITHMETIC_OVERFLOW);

    INTERNET_BUFFERSA fields;
    memset(&fields, 0x73, sizeof(fields));
    fields.dwStructSize = sizeof(fields);
    fields.lpvBuffer = body + 1;
    fields.dwBufferLength = 4;
    BYTE wire[sizeof(fields) + 2];
    memset(wire, 0x64, sizeof(wire));
    memcpy(wire + 1, &fields, sizeof(fields));
    CHECK(!p_InternetReadFileExA(request, (void *)(wire + 1), IRF_SYNC | IRF_ASYNC, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && !memcmp(wire + 1, &fields, sizeof(fields)));
    CHECK(p_InternetReadFileExW(request, (void *)(wire + 1), IRF_NO_WAIT, 0));
    fields.dwBufferLength = 0;
    CHECK(!memcmp(wire + 1, &fields, sizeof(fields)));
    CHECK(p_InternetSetFilePointer(request, -5, NULL, FILE_END, 0) == 0xffffffffu);
    CHECK(GetLastError() == ERROR_NEGATIVE_SEEK);
    CHECK(p_InternetSetFilePointer(request, -3, NULL, FILE_END, 0) == 1);
    fields.dwBufferLength = 4;
    memcpy(wire + 1, &fields, sizeof(fields));
    CHECK(p_InternetReadFileExA(request, (void *)(wire + 1), IRF_ASYNC | IRF_USE_CONTEXT, 0x55));
    fields.dwBufferLength = 3;
    CHECK(!memcmp(wire + 1, &fields, sizeof(fields)) && !memcmp(body + 1, "\0BC", 3));
    CHECK(wire[0] == 0x64 && wire[sizeof(wire) - 1] == 0x64);
    DWORD_PTR context = 0;
    bytes = sizeof(context);
    CHECK(p_InternetQueryOptionA(request, INTERNET_OPTION_CONTEXT_VALUE, &context, &bytes));
    CHECK(bytes == sizeof(context) && context == request_context);
    CHECK(p_InternetSetFilePointer(request, -4, NULL, FILE_CURRENT, 0) == 0);
    CHECK(p_InternetReadFileExW(request, (void *)(wire + 1), IRF_SYNC, 0));
    CHECK(!memcmp(body + 1, "A\0B", 3) && body[0] == 0xa5 && body[5] == 0xa6);

    BYTE raw[sizeof(HANDLE) + 2];
    memset(raw, 0x47, sizeof(raw));
    HANDLE first, second;
    CHECK(p_InternetLockRequestFile(request, (void *)(raw + 1)));
    memcpy(&first, raw + 1, sizeof(first));
    CHECK(first && raw[0] == 0x47 && raw[sizeof(raw) - 1] == 0x47);
    CHECK(p_InternetLockRequestFile(request, &second) && first == second);
    CHECK(p_InternetUnlockRequestFile(second));
    CHECK(!DeleteFileA(filename) && GetLastError() == ERROR_SHARING_VIOLATION);
    CHECK(p_InternetCloseHandle(request));
    CHECK(!DeleteFileA(filename) && GetLastError() == ERROR_SHARING_VIOLATION);
    CHECK(!p_DeleteUrlCacheEntryA(url) && GetLastError() == ERROR_SHARING_VIOLATION);
    CHECK(!p_InternetOpenUrlA(session, url, NULL, 0, INTERNET_FLAG_FROM_CACHE, 0));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(p_InternetUnlockRequestFile(first));
    CHECK(GetFileAttributesA(filename) == INVALID_FILE_ATTRIBUTES);
    CHECK(!p_InternetUnlockRequestFile(first) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(p_InternetCloseHandle(session));
    puts("PASS wininet_cache_request");
    return 0;
}
