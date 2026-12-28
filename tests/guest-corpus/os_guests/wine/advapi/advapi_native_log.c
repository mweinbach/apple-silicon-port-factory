// Guest-only counted event records and metadata. No host services or event logs.
#undef _WIN32_WINNT
#include "check.h"
#include <winternl.h>
#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
typedef NTSTATUS(NTAPI *elf_register_fn)(PUNICODE_STRING, PUNICODE_STRING, PHANDLE);
typedef NTSTATUS(NTAPI *elf_report_fn)(HANDLE, USHORT, USHORT, ULONG, PSID, USHORT, ULONG, PUNICODE_STRING *,
                                       PVOID, USHORT, PULONG, PULONG);
typedef NTSTATUS(NTAPI *elf_close_fn)(HANDLE);
typedef BOOL(WINAPI *group_fn)(SC_HANDLE, DWORD, DWORD, LPENUM_SERVICE_STATUSW, DWORD, LPDWORD, LPDWORD,
                               LPDWORD, LPCWSTR);
typedef DWORD(WINAPI *msi_command_fn)(LPCWSTR, LPWSTR, LPDWORD);
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    elf_register_fn start = (void *)GetProcAddress(adv, "ElfRegisterEventSourceW");
    elf_report_fn report = (void *)GetProcAddress(adv, "ElfReportEventW");
    elf_close_fn finish = (void *)GetProcAddress(adv, "ElfDeregisterEventSource");
    group_fn list = (void *)GetProcAddress(adv, "EnumServiceGroupW");
    msi_command_fn command = (void *)GetProcAddress(adv, "CommandLineFromMsiDescriptor");
    CHECK(start && report && finish && list && command);
    BIND(GetNumberOfEventLogRecords);
    BIND(ReadEventLogW);
    BIND(CloseEventLog);
    BIND(OpenEventLogW);
    BIND(OpenSCManagerW);
    BIND(CloseServiceHandle);
    BIND(RegCreateKeyExW);
    BIND(RegQueryInfoKeyW);
    BIND(RegQueryInfoKeyA);
    BIND(RegCloseKey);
    BIND(RegDeleteKeyW);
    HANDLE log = pOpenEventLogW(NULL, L"Application");
    DWORD count = 0, old_count = 0;
    CHECK(log && pGetNumberOfEventLogRecords(log, &old_count));
    WCHAR name[] = L"Native!";
    WCHAR text[] = L"\x03a9!";
    UNICODE_STRING source = {12, 12, name}, insert = {2, 2, text};
    UNICODE_STRING *strings[] = {&insert};
    HANDLE writer = NULL;
    SetLastError(0xace);
    CHECK((ULONG)start(NULL, NULL, &writer) == 0xc000000dUL && !writer);
    CHECK(!start(NULL, &source, &writer) && writer && GetLastError() == 0xace);
    ULONG number = 123, when = 456;
    BYTE binary[] = {11, 22, 33};
    insert.Length = 1;
    CHECK((ULONG)report(writer, 4, 1, 0x1357, NULL, 1, 3, strings, binary, 0, &number, &when) ==
          0xc000000dUL);
    insert.Length = 2;
    CHECK(!report(writer, 4, 1, 0x1357, NULL, 1, 3, strings, binary, 0, &number, &when));
    CHECK(number == 123 && when == 456 && GetLastError() == 0xace);
    name[0] = text[0] = binary[0] = 0;
    CHECK(!finish(writer));
    CHECK((ULONG)finish(writer) == 0xc0000008UL);
    CHECK((ULONG)report(writer, 4, 1, 0x1357, NULL, 1, 3, strings, binary, 0, &number, &when) ==
          0xc0000008UL);
    CHECK(pGetNumberOfEventLogRecords(log, &count) && count == old_count + 1);
    BYTE area[1024];
    DWORD used = 0, needed = 0;
    CHECK(pReadEventLogW(log, EVENTLOG_BACKWARDS_READ | EVENTLOG_SEQUENTIAL_READ, 0, area, sizeof(area),
                         &used, &needed));
    EVENTLOGRECORD *r = (void *)area;
    CHECK(r->Length <= used && r->EventID == 0x1357 && r->NumStrings == 1 && r->EventCategory == 1);
    CHECK(!wcscmp((WCHAR *)(r + 1), L"Native"));
    CHECK(!wcscmp((WCHAR *)(area + r->StringOffset), L"\x03a9"));
    CHECK(r->DataLength == 3 && area[r->DataOffset] == 11 && area[r->DataOffset + 2] == 33);
    CHECK(pCloseEventLog(log));
    SC_HANDLE scm = pOpenSCManagerW(NULL, NULL, SC_MANAGER_ENUMERATE_SERVICE);
    DWORD cursor = 0, n = 9;
    CHECK(scm);
    CHECK(!list(scm, SERVICE_WIN32, SERVICE_STATE_ALL, NULL, 0, &needed, &n, &cursor,
                L"MissingGuestFixtureGroup"));
    CHECK(GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST && !n && !needed && !cursor);
    CHECK(pCloseServiceHandle(scm));
    WCHAR path[16] = {L'!'};
    n = 16;
    CHECK(command(L"invalid", path, &n) == ERROR_INVALID_PARAMETER && path[0] == L'!' && n == 16);
    HKEY key = NULL;
    WCHAR cls[] = L"GuestClass";
    DWORD disposition = 0;
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER, L"NativeLogClassFixture", 0, cls, REG_OPTION_VOLATILE,
                            KEY_READ, NULL, &key, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    FILETIME ft = {0};
    n = 10;
    CHECK(pRegQueryInfoKeyW(key, path, &n, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, &ft) ==
          ERROR_MORE_DATA);
    CHECK(n == 10 && path[0] == L'!' && ft.dwHighDateTime);
    n = 11;
    CHECK(!pRegQueryInfoKeyW(key, path, &n, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL));
    CHECK(n == 10 && !wcscmp(path, cls));
    n = 11;
    CHECK(!pRegQueryInfoKeyA(key, (char *)area, &n, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL));
    CHECK(n == 10 && !strcmp((char *)area, "GuestClass"));
    CHECK(!pRegCloseKey(key));
    CHECK(!pRegDeleteKeyW(HKEY_CURRENT_USER, L"NativeLogClassFixture"));
    puts("PASS advapi_native_log");
    return 0;
}
