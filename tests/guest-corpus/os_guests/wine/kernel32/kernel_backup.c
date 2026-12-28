// Back up only the test's own guest PE. No file creation or native metadata.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(type, name, ...)                                                   \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #name); \
    CHECK(p##name != NULL)

static DWORD dword(const void *p) {
    DWORD v;
    memcpy(&v, p, sizeof(v));
    return v;
}
static PVOID pointer(const void *p) {
    PVOID v;
    memcpy(&v, p, sizeof(v));
    return v;
}

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    BIND(BOOL, BackupRead, HANDLE, LPBYTE, DWORD, LPDWORD, BOOL, BOOL, LPVOID *);
    BIND(BOOL, BackupSeek, HANDLE, DWORD, DWORD, LPDWORD, LPDWORD, LPVOID *);
    WCHAR image[2048];
    DWORD pathLength = GetModuleFileNameW(NULL, image, 2048);
    CHECK(pathLength && pathLength < 2048);
    HANDLE source = CreateFileW(image, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    CHECK(source != INVALID_HANDLE_VALUE);
    LARGE_INTEGER size;
    CHECK(GetFileSizeEx(source, &size) && size.QuadPart > 64 && !size.HighPart);
    BYTE data[80], output[24];
    memset(data, 0xcc, sizeof(data));
    memset(output, 0xa5, sizeof(output));
    PVOID *context = (PVOID *)(output + 1);
    LPDWORD low = (LPDWORD)(output + 11), high = (LPDWORD)(output + 17);
    memset(context, 0, sizeof(PVOID));
    CHECK(!pBackupRead(source, data + 1, 32, low, FALSE, TRUE, context));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED && !pointer(context));
    CHECK(pBackupRead(source, data + 1, 32, low, FALSE, FALSE, context));
    CHECK(dword(low) == 32 && pointer(context));
    WIN32_STREAM_ID id;
    memset(&id, 0, sizeof(id));
    memcpy(&id, data + 1, FIELD_OFFSET(WIN32_STREAM_ID, cStreamName));
    CHECK(id.dwStreamId == BACKUP_DATA && !id.dwStreamAttributes && !id.dwStreamNameSize);
    CHECK(id.Size.QuadPart == size.QuadPart && data[21] == 'M' && data[22] == 'Z');
    CHECK(data[0] == 0xcc && data[33] == 0xcc);
    HANDLE alias = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), source, GetCurrentProcess(), &alias, 0, FALSE,
                          DUPLICATE_SAME_ACCESS));
    CHECK(CloseHandle(source));
    CHECK(pBackupSeek(alias, 11, 0, low, high, context));
    CHECK(dword(low) == 11 && dword(high) == 0);
    CHECK(!pBackupSeek(alias, 0, 1, low, high, context));
    CHECK(dword(low) == size.LowPart - 23 && !dword(high));
    CHECK(pBackupRead(alias, data + 1, 64, low, FALSE, FALSE, context));
    CHECK(dword(low) == 0);
    PVOID stale = pointer(context);
    CHECK(pBackupRead(INVALID_HANDLE_VALUE, NULL, 0, NULL, TRUE, TRUE, context));
    CHECK(!pointer(context));
    CHECK(!pBackupRead(alias, data + 1, 64, low, FALSE, FALSE, &stale));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(output[0] == 0xa5 && output[9] == 0xa5 && output[15] == 0xa5 && output[21] == 0xa5);
    CHECK(CloseHandle(alias));
    puts("PASS kernel_backup");
    return 0;
}
