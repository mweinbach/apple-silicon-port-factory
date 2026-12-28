// MSI 4.5 transaction handles, real kernel events and validation ordering.
#undef _WIN32_WINNT
#include "check.h"

typedef UINT (WINAPI *begin_w)(LPCWSTR, DWORD, DWORD *, HANDLE *);
typedef UINT (WINAPI *begin_a)(LPCSTR, DWORD, DWORD *, HANDLE *);
typedef UINT (WINAPI *join_tx)(DWORD, DWORD, HANDLE *);
typedef UINT (WINAPI *end_tx)(DWORD);
typedef UINT (WINAPI *close_msi)(DWORD);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    begin_a begin = (begin_a)(void *)GetProcAddress(msi, "MsiBeginTransactionA");
    begin_w beginw = (begin_w)(void *)GetProcAddress(msi, MAKEINTRESOURCEA(285));
    join_tx join = (join_tx)(void *)GetProcAddress(msi, "MsiJoinTransaction");
    end_tx finish = (end_tx)(void *)GetProcAddress(msi, MAKEINTRESOURCEA(286));
    close_msi close = (close_msi)(void *)GetProcAddress(msi, "MsiCloseHandle");
    CHECK(begin && beginw && join && finish && close);
    CHECK((void *)begin == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(284)));
    CHECK((void *)beginw == (void *)GetProcAddress(msi, "MsiBeginTransactionW"));
    CHECK((void *)join == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(287)));
    CHECK((void *)finish == (void *)GetProcAddress(msi, "MsiEndTransaction"));

    DWORD id = 0xa5a5a5a5, other = 0x11111111;
    HANDLE event = (HANDLE)(uintptr_t)0x4545, next = (HANDLE)(uintptr_t)0x2323;
    CHECK(begin("unit", 0x80000000, &id, &event) == ERROR_INVALID_PARAMETER);
    CHECK(id == 0xa5a5a5a5 && (uintptr_t)event == 0x4545);
    CHECK(beginw(L"unit", 0, &id, &event) == ERROR_SUCCESS && id && event);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(begin("second", 0, &other, &next) == ERROR_INSTALL_ALREADY_RUNNING);
    CHECK(other == 0x11111111 && (uintptr_t)next == 0x2323);
    CHECK(join(0, 0, &next) == ERROR_INVALID_HANDLE_STATE);
    CHECK((uintptr_t)next == 0x2323);
    CHECK(join(id, 0, &next) == ERROR_SUCCESS && next);
    CHECK(CloseHandle(event));
    CHECK(WaitForSingleObject(next, 0) == WAIT_TIMEOUT);
    CHECK(finish(0) == ERROR_SUCCESS);
    CHECK(join(id, 0, &event) == ERROR_INVALID_HANDLE_STATE);
    CHECK(close(id) == ERROR_SUCCESS && CloseHandle(next));
    CHECK(begin("second", 0, &id, &event) == ERROR_SUCCESS);
    CHECK(finish(1) == ERROR_SUCCESS && close(id) == ERROR_SUCCESS);
    CHECK(CloseHandle(event));
    puts("PASS installer_transaction");
    return 0;
}
