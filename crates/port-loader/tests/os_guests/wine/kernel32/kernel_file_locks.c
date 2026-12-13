// One exclusive CREATE_NEW under the guest's private temporary mount.
// The last owner closes with FILE_FLAG_DELETE_ON_CLOSE. No host locks.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(result, name, ...)                                                   \
    result(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #name); \
    CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel);
    BIND(BOOL, LockFile, HANDLE, DWORD, DWORD, DWORD, DWORD);
    BIND(BOOL, UnlockFile, HANDLE, DWORD, DWORD, DWORD, DWORD);
    BIND(BOOL, LockFileEx, HANDLE, DWORD, DWORD, DWORD, DWORD, LPOVERLAPPED);
    BIND(BOOL, UnlockFileEx, HANDLE, DWORD, DWORD, DWORD, LPOVERLAPPED);
    BIND(BOOL, GetThreadIOPendingFlag, HANDLE, PBOOL);
    WCHAR temp[MAX_PATH], name[MAX_PATH];
    DWORD len = GetTempPathW(MAX_PATH, temp);
    CHECK(len && len < MAX_PATH && GetTempFileNameW(temp, L"lkr", 0x41ca, name));
    HANDLE owner = CreateFileW(name, GENERIC_READ | GENERIC_WRITE | DELETE, 7, NULL, CREATE_NEW,
                               FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE, NULL);
    CHECK(owner != INVALID_HANDLE_VALUE);
    DWORD n = 0;
    CHECK(WriteFile(owner, "abcdefgh", 8, &n, NULL) && n == 8);
    CHECK(FlushFileBuffers(owner));
    HANDLE other = CreateFileW(name, GENERIC_READ, 7, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(other != INVALID_HANDLE_VALUE);
    CHECK(!FlushFileBuffers(other) && GetLastError() == ERROR_ACCESS_DENIED);
    HANDLE duplicate = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), owner, GetCurrentProcess(), &duplicate, 0, FALSE,
                          DUPLICATE_SAME_ACCESS));
    CHECK(pLockFile(owner, 2, 0, 4, 0));
    CHECK(!pLockFile(other, 3, 0, 1, 0) && GetLastError() == ERROR_LOCK_VIOLATION);
    CHECK(!pUnlockFile(owner, 2, 0, 1, 0) && GetLastError() == ERROR_NOT_LOCKED);
    CHECK(CloseHandle(owner));
    char data[9] = {0};
    CHECK(!ReadFile(other, data, 8, &n, NULL));
    CHECK(GetLastError() == ERROR_LOCK_VIOLATION && !n && !data[0]);
    CHECK(ReadFile(other, data, 2, &n, NULL) && n == 2 && !memcmp(data, "ab", 2));

    HANDLE pending =
        CreateFileW(name, GENERIC_READ | GENERIC_WRITE, 7, NULL, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
    CHECK(pending != INVALID_HANDLE_VALUE);
    HANDLE port = CreateIoCompletionPort(pending, NULL, 0x44a, 1);
    CHECK(port);
    OVERLAPPED request = {0}, *done = NULL;
    request.Offset = 2;
    ULONG_PTR key = 0;
    BOOL flag = FALSE;
    CHECK(!pLockFileEx(pending, LOCKFILE_EXCLUSIVE_LOCK, 0, 4, 0, &request));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(pGetThreadIOPendingFlag(GetCurrentThread(), &flag) && flag);
    CHECK(CancelIoEx(pending, &request));
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 1000));
    CHECK(GetLastError() == ERROR_OPERATION_ABORTED && key == 0x44a && done == &request && !n);
    CHECK(pGetThreadIOPendingFlag(GetCurrentThread(), &flag) && !flag);
    CHECK(!pLockFileEx(pending, LOCKFILE_EXCLUSIVE_LOCK, 0, 4, 0, &request));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(pUnlockFile(duplicate, 2, 0, 4, 0));
    CHECK(GetQueuedCompletionStatus(port, &n, &key, &done, 1000));
    CHECK(key == 0x44a && done == &request && !n);
    CHECK(!ReadFile(other, data + 2, 4, &n, NULL) && GetLastError() == ERROR_LOCK_VIOLATION);
    CHECK(pUnlockFileEx(pending, 0, 4, 0, &request));
    CHECK(ReadFile(other, data + 2, 6, &n, NULL) && n == 6 && !memcmp(data, "abcdefgh", 8));
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 0) && GetLastError() == WAIT_TIMEOUT);
    CHECK(CloseHandle(port) && CloseHandle(pending) && CloseHandle(other) && CloseHandle(duplicate));
    CHECK(GetFileAttributesW(name) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND);
    puts("PASS kernel_file_locks");
    return 0;
}
