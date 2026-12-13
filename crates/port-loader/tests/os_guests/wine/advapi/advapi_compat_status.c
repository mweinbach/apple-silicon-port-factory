// Read-only guest filesystem status and releasable Vista+ SCM lock tokens.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv != NULL);
    BIND(OpenSCManagerW);
    BIND(CloseServiceHandle);
    BIND(LockServiceDatabase);
    BIND(UnlockServiceDatabase);
    BIND(QueryServiceLockStatusA);
    BIND(QueryServiceLockStatusW);
    BIND(FileEncryptionStatusA);
    BIND(FileEncryptionStatusW);
    SC_HANDLE reader = pOpenSCManagerW(NULL, NULL, SC_MANAGER_QUERY_LOCK_STATUS);
    SC_HANDLE manager = pOpenSCManagerW(NULL, NULL, SC_MANAGER_LOCK);
    CHECK(reader && manager);
    CHECK(!pLockServiceDatabase(reader) && GetLastError() == ERROR_ACCESS_DENIED);
    SC_LOCK first = pLockServiceDatabase(manager), second = pLockServiceDatabase(manager);
    CHECK(first && second && first != second);
    CHECK(!pUnlockServiceDatabase(NULL) && GetLastError() == ERROR_INVALID_SERVICE_LOCK);
    DWORD needed = 0;
    QUERY_SERVICE_LOCK_STATUSW status;
    QUERY_SERVICE_LOCK_STATUSA ansi;
    CHECK(sizeof(status) == 24 && sizeof(ansi) == 24);
    CHECK(!pQueryServiceLockStatusW(manager, &status, sizeof(status), &needed));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!pQueryServiceLockStatusW(reader, NULL, 0, &needed));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && needed == sizeof(status));
    CHECK(pQueryServiceLockStatusW(reader, &status, sizeof(status), &needed));
    CHECK(!status.fIsLocked && !status.lpLockOwner && !status.dwLockDuration);
    CHECK(pQueryServiceLockStatusA(reader, &ansi, sizeof(ansi), &needed));
    CHECK(!ansi.fIsLocked && !ansi.lpLockOwner && !ansi.dwLockDuration);
    CHECK(pCloseServiceHandle(reader) && pCloseServiceHandle(manager));
    CHECK(pUnlockServiceDatabase(second));
    CHECK(!pUnlockServiceDatabase(second) && GetLastError() == ERROR_INVALID_SERVICE_LOCK);
    CHECK(pUnlockServiceDatabase(first));
    DWORD flag = 0x12345678;
    CHECK(!pFileEncryptionStatusA(NULL, &flag) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pFileEncryptionStatusW(L"\\\\offline\\share\\name", &flag) &&
          GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!pFileEncryptionStatusW(L"C:\\nonexistent-efs-folder\\absent", &flag));
    CHECK((GetLastError() == ERROR_PATH_NOT_FOUND || GetLastError() == ERROR_FILE_NOT_FOUND) &&
          flag == 0x12345678);
    CHECK(pFileEncryptionStatusA("C:\\", &flag) && flag == FILE_ROOT_DIR);
    CHECK(pFileEncryptionStatusW(L"C:\\", &flag) && flag == FILE_ROOT_DIR);
    puts("PASS advapi_compat_status");
    return 0;
}
