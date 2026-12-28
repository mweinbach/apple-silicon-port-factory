// Standalone Win64 translated-runtime probe. No file backups or log deletion.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, symbol, ...)                                               \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(adv, #symbol); \
    CHECK(symbol)

static DWORD load_dword(const BYTE *from) {
    DWORD result;
    memcpy(&result, from, sizeof result);
    return result;
}

// Win64 only defines the low WORD of ty, category and count. Preserve the
// nine-argument Win64 layout while dirtying the unused register/stack bits.
static BOOL(WINAPI *volatile report_ansi)(HANDLE, WORD, WORD, DWORD, PSID, WORD, DWORD, LPCSTR *, LPVOID)
    __attribute__((used));
__attribute__((naked)) static BOOL WINAPI dirty_report(HANDLE log, WORD type, WORD category, DWORD id,
                                                       PSID sid, WORD count, DWORD size, LPCSTR *strings,
                                                       LPVOID data) {
    __asm__("orl $0x12340000, %edx\n\t"
            "orl $0x56780000, %r8d\n\t"
            "orl $0x7abc0000, 48(%rsp)\n\t"
            "jmp *report_ansi(%rip)");
}

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(HANDLE, OpenEventLogA, LPCSTR, LPCSTR);
    BIND(HANDLE, OpenEventLogW, LPCWSTR, LPCWSTR);
    BIND(HANDLE, RegisterEventSourceA, LPCSTR, LPCSTR);
    BIND(HANDLE, RegisterEventSourceW, LPCWSTR, LPCWSTR);
    BIND(BOOL, DeregisterEventSource, HANDLE);
    BIND(BOOL, CloseEventLog, HANDLE);
    BIND(BOOL, ClearEventLogA, HANDLE, LPCSTR);
    BIND(BOOL, ClearEventLogW, HANDLE, LPCWSTR);
    BIND(BOOL, GetEventLogInformation, HANDLE, DWORD, LPVOID, DWORD, LPDWORD);
    BIND(BOOL, GetNumberOfEventLogRecords, HANDLE, PDWORD);
    BIND(BOOL, GetOldestEventLogRecord, HANDLE, PDWORD);
    BIND(BOOL, NotifyChangeEventLog, HANDLE, HANDLE);
    BIND(BOOL, ReportEventA, HANDLE, WORD, WORD, DWORD, PSID, WORD, DWORD, LPCSTR *, LPVOID);
    BIND(BOOL, ReportEventW, HANDLE, WORD, WORD, DWORD, PSID, WORD, DWORD, LPCWSTR *, LPVOID);
    BIND(BOOL, ReadEventLogA, HANDLE, DWORD, DWORD, LPVOID, DWORD, PDWORD, PDWORD);
    BIND(BOOL, ReadEventLogW, HANDLE, DWORD, DWORD, LPVOID, DWORD, PDWORD, PDWORD);

    CHECK(!ClearEventLogA(NULL, NULL) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!ClearEventLogW(NULL, NULL) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!OpenEventLogW(NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE log = OpenEventLogA(NULL, "Application");
    HANDLE writer = RegisterEventSourceW(NULL, L"GuestSource");
    HANDLE writer2 = RegisterEventSourceA(NULL, "GuestSource2");
    HANDLE changed = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(log && writer && writer2 && changed);
    CHECK(!DeregisterEventSource(changed) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(NotifyChangeEventLog(log, changed));
    DWORD size = 0, full = 0xdeadbeef, before = 0, count = 0, first = 0;
    CHECK(!GetEventLogInformation(log, 0, &full, 2, &size));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size == 4 && full == 0xdeadbeef);
    CHECK(GetEventLogInformation(log, 0, &full, sizeof full, &size) && !full);
    CHECK(GetNumberOfEventLogRecords(log, &before));

    BYTE payload[] = {0x55, 0x80, 0, 3, 0xff};
    LPCSTR args[] = {"pair", "second"};
    BYTE slots[sizeof args + 1];
    memcpy(slots + 1, args, sizeof args);
    report_ansi = ReportEventA;
    CHECK(
        dirty_report(writer, 4, 0xabcd, 0x81234567, NULL, 2, sizeof payload, (LPCSTR *)(slots + 1), payload));
    CHECK(WaitForSingleObject(changed, 0) == WAIT_OBJECT_0);
    CHECK(GetNumberOfEventLogRecords(log, &count) && count == before + 1);
    CHECK(GetOldestEventLogRecord(log, &first) && first);
    BYTE raw[1025], outputs[10];
    memset(raw, 0xcd, sizeof raw);
    memset(outputs, 0xcd, sizeof outputs);
    BYTE *record = raw + 1;
    DWORD *read = (DWORD *)(outputs + 1), *needed = (DWORD *)(outputs + 5);
    DWORD flags = EVENTLOG_SEQUENTIAL_READ | EVENTLOG_BACKWARDS_READ;
    CHECK(!ReadEventLogW(log, flags, 0, record, sizeof(EVENTLOGRECORD), read, needed));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && !load_dword(outputs + 1));
    size = load_dword(outputs + 5);
    CHECK(size > sizeof(EVENTLOGRECORD) && size <= 1023 && raw[1] == 0xcd);
    CHECK(ReadEventLogW(log, flags, 0, record, size, read, needed));
    CHECK(load_dword(outputs + 1) == size && !load_dword(outputs + 5));
    CHECK(raw[0] == 0xcd && raw[size + 1] == 0xcd && outputs[0] == 0xcd && outputs[9] == 0xcd);
    EVENTLOGRECORD hdr;
    memcpy(&hdr, record, sizeof hdr);
    CHECK(hdr.Length == size && hdr.Reserved == 0x654c664c && load_dword(record + size - 4) == size);
    CHECK(hdr.RecordNumber == first + count - 1 && hdr.EventID == 0x81234567);
    CHECK(hdr.EventType == 4 && hdr.EventCategory == 0xabcd && hdr.NumStrings == 2);
    CHECK(!memcmp(record + sizeof hdr, L"GuestSource", sizeof L"GuestSource"));
    CHECK(hdr.DataOffset <= size - sizeof payload && hdr.DataLength == sizeof payload);
    CHECK(hdr.StringOffset <= size - sizeof L"pair\0second");
    CHECK(!memcmp(record + hdr.StringOffset, L"pair\0second", sizeof L"pair\0second"));
    CHECK(!memcmp(record + hdr.DataOffset, payload, sizeof payload));

    LPCWSTR wide[] = {L"written wide"};
    CHECK(ReportEventW(writer2, 2, 3, 0x1234, NULL, 1, 0, wide, NULL));
    CHECK(WaitForSingleObject(changed, 0) == WAIT_OBJECT_0);
    CHECK(ReadEventLogA(log, EVENTLOG_SEEK_READ | EVENTLOG_FORWARDS_READ, hdr.RecordNumber + 1, record, 1024,
                        read, needed));
    memcpy(&hdr, record, sizeof hdr);
    CHECK(hdr.EventID == 0x1234 && hdr.NumStrings == 1 && hdr.DataLength == 0);
    CHECK(hdr.StringOffset <= 1024 - sizeof "written wide");
    CHECK(!memcmp(record + hdr.StringOffset, "written wide", sizeof "written wide"));
    CHECK(DeregisterEventSource(writer) && DeregisterEventSource(writer2));
    CHECK(CloseEventLog(log));
    CHECK(!CloseEventLog(log) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(changed) && FreeLibrary(adv));
    puts("PASS advapi_eventlog");
    return 0;
}
