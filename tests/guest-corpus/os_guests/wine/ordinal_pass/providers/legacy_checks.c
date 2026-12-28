#undef _WIN32_WINNT
#include "check.h"

/* Exercise the payload as seen by the guest and continue at the call site. */
typedef void (WINAPI *csr_probe)(void *, ULONG, ULONG);
static volatile DWORD caught, parameters, hits;
static volatile ULONG_PTR operation, address;
static volatile PVOID origin;

static LONG CALLBACK on_probe(EXCEPTION_POINTERS *p) {
    const EXCEPTION_RECORD *rec = p->ExceptionRecord;
    if (rec->ExceptionCode != EXCEPTION_DATATYPE_MISALIGNMENT &&
        rec->ExceptionCode != EXCEPTION_ACCESS_VIOLATION)
        return EXCEPTION_CONTINUE_SEARCH;
    caught = rec->ExceptionCode;
    parameters = rec->NumberParameters;
    origin = rec->ExceptionAddress;
    operation = rec->ExceptionInformation[0];
    address = rec->ExceptionInformation[1];
    ++hits;
    return EXCEPTION_CONTINUE_EXECUTION;
}

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(is_port_builtin(kernel) && is_port_builtin(nt));

    HANDLE log = OpenEventLogA(NULL, "Application");
    HANDLE writer = RegisterEventSourceA(NULL, "Guest");
    typedef BOOL (WINAPI *query)(HANDLE, DWORD *);
    query number = (void *)GetProcAddress(kernel, "QueryNumberOfEventLogRecords");
    query oldest = (void *)GetProcAddress(kernel, "QueryOldestEventLogRecord");
    CHECK(log && writer && number && oldest);
    DWORD before, after, record, first;
    CHECK(number(log, &before));
    CHECK(ReportEventA(writer, EVENTLOG_INFORMATION_TYPE, 0, 17, NULL, 0, 0, NULL, NULL));
    CHECK(number(log, &after) && after == before + 1);
    CHECK(oldest(log, &record) && GetOldestEventLogRecord(log, &first) && first && first == record);
    CHECK(DeregisterEventSource(writer) && CloseEventLog(log));
    CHECK(!number(log, &after) && GetLastError() == ERROR_INVALID_HANDLE);

    csr_probe read_probe = (void *)GetProcAddress(nt, "CsrProbeForRead");
    csr_probe write_probe = (void *)GetProcAddress(nt, "CsrProbeForWrite");
    CHECK(read_probe && write_probe);
    PVOID handler = AddVectoredExceptionHandler(1, on_probe);
    CHECK(handler);
    ULONGLONG value = 0x0102030405060708ULL;
    read_probe(NULL, 0, 8);
    write_probe(&value, sizeof(value), 8);
    CHECK(!hits);
    read_probe((BYTE *)&value + 1, 1, 8);
    CHECK(hits == 1 && caught == EXCEPTION_DATATYPE_MISALIGNMENT && !parameters);
    CHECK(origin == (void *)read_probe);
    write_probe(NULL, 1, 1);
    CHECK(hits == 2 && caught == EXCEPTION_ACCESS_VIOLATION && parameters == 2);
    CHECK(origin == (void *)write_probe && operation == 1 && !address);
    read_probe(NULL, 1, 1);
    CHECK(hits == 3 && caught == EXCEPTION_ACCESS_VIOLATION && parameters == 2);
    CHECK(origin == (void *)read_probe && !operation && !address);
    CHECK(RemoveVectoredExceptionHandler(handler));
    CHECK(value == 0x0102030405060708ULL);
    puts("PASS legacy_checks");
    return 0;
}
