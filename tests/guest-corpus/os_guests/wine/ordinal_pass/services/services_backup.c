#undef _WIN32_WINNT
#include "check.h"
#define IMPORT(name) __typeof__(&name) p##name = (void *)GetProcAddress(a, #name); CHECK(p##name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE a = LoadLibraryA("advapi32.dll");
    CHECK(a);
    IMPORT(BackupEventLogA);
    IMPORT(BackupEventLogW);
    IMPORT(OpenBackupEventLogA);
    IMPORT(OpenBackupEventLogW);
    IMPORT(OpenEventLogA);
    IMPORT(CloseEventLog);
    IMPORT(GetNumberOfEventLogRecords);
    CHECK(!pOpenBackupEventLogA(NULL, "relative.evt"));
    CHECK(GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!pOpenBackupEventLogW(NULL, NULL));
    CHECK(GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!pBackupEventLogW(NULL, NULL) && GetLastError()==ERROR_INVALID_HANDLE);
    HANDLE h=pOpenEventLogA(NULL, "Application");
    CHECK(h);
    DWORD before=0, after=0;
    CHECK(pGetNumberOfEventLogRecords(h, &before));
    CHECK(!pBackupEventLogA(h, "local.evt") && GetLastError()==ERROR_PRIVILEGE_NOT_HELD);
    CHECK(pGetNumberOfEventLogRecords(h, &after) && after==before);
    CHECK(pCloseEventLog(h));
    puts("PASS services_backup");
    return 0;
}
