/* Run only under the runtime's guest-local ODBC installer. */
#undef _WIN32_WINNT
#include "check.h"
#include <sql.h>
#include <sqlext.h>
#include <odbcinst.h>

int main(void) {
    HMODULE driver = LoadLibraryW(L"odbc32.dll");
    HMODULE installer = LoadLibraryW(L"odbccp32.dll");
    CHECK(driver && installer);
    __typeof__(&ODBCGetTryWaitValue) get = (void *)GetProcAddress(driver, MAKEINTRESOURCEA(84));
    __typeof__(&ODBCSetTryWaitValue) set = (void *)GetProcAddress(driver, MAKEINTRESOURCEA(86));
    __typeof__(&SQLWritePrivateProfileStringW) write_profile =
        (void *)GetProcAddress(installer, "SQLWritePrivateProfileStringW");
    __typeof__(&SQLGetPrivateProfileString) read_profile =
        (void *)GetProcAddress(installer, "SQLGetPrivateProfileString");
    CHECK(get && set && write_profile && read_profile);
    CHECK((void *)get == (void *)GetProcAddress(driver, "ODBCGetTryWaitValue"));
    CHECK((void *)set == (void *)GetProcAddress(driver, "ODBCSetTryWaitValue"));
    CHECK((void *)set == (void *)GetProcAddress(driver, "ODBSetTryWaitValue"));
    DWORD original = get();
    CHECK(original == 120);
    CHECK(set(0xfedcba98) && get() == 0xfedcba98);
    char out[12];
    memset(out, 0x27, sizeof(out));
    CHECK(read_profile("odbc connection pooling", "RETRY WAIT", "?", out, sizeof(out), "ODBCINST.INI") == 10);
    CHECK(!memcmp(out, "4275878552", 11) && out[11] == 0x27);
    CHECK(write_profile(L"ODBC CONNECTION POOLING", L"retry wait", L"36", L"odbcinst.ini"));
    CHECK(get() == 36);
    CHECK(set(original) && get() == 120);
    puts("PASS odbc_wait");
    return 0;
}
