// Read-only ETW and Perflib registration validation. The invalid addresses
// point at a writable data buffer, never an invoked callback.
#undef _WIN32_WINNT
#include "check.h"
#include <evntprov.h>
#include <evntrace.h>
#include <evntcons.h>
#include <perflib.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
static GUID provider = {0xdb31c748, 0x1042, 0x7700, {7, 1, 2, 3, 4, 5, 6, 7}};
static volatile ULONG called;

static VOID NTAPI enable(LPCGUID id, ULONG action, UCHAR level, ULONGLONG any, ULONGLONG all,
                         PEVENT_FILTER_DESCRIPTOR f, PVOID context) {
    (void)id;
    (void)action;
    (void)level;
    (void)any;
    (void)all;
    (void)f;
    (void)context;
    ++called;
}
static ULONG WINAPI control(ULONG code, PVOID data, ULONG n) {
    (void)code;
    (void)data;
    (void)n;
    ++called;
    return ERROR_SUCCESS;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(EventRegister);
    BIND(EventUnregister);
    BIND(RegisterTraceGuidsA);
    BIND(OpenTraceW);
    BIND(PerfStartProvider);
    BIND(PerfStopProvider);
    BYTE data[16] = {1, 2, 3, 4, 5};
    REGHANDLE reg = 0x1111;
    CHECK(pEventRegister(&provider, (PENABLECALLBACK)(void *)data, NULL, &reg) == ERROR_INVALID_PARAMETER);
    CHECK(!reg);
    CHECK(!pEventRegister(&provider, enable, NULL, &reg) && reg);
    CHECK(!pEventUnregister(reg) && !called);
    TRACEHANDLE classic = 0x2222;
    CHECK(pRegisterTraceGuidsA((WMIDPREQUEST)(void *)data, NULL, &provider, 0, NULL, NULL, NULL, &classic) ==
          ERROR_INVALID_PARAMETER);
    CHECK(classic == 0x2222);
    EVENT_TRACE_LOGFILEW log = {0};
    WCHAR name[] = L"no-guest-status-session";
    log.LoggerName = name;
    log.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    log.EventRecordCallback = (PEVENT_RECORD_CALLBACK)(void *)data;
    CHECK(pOpenTraceW(&log) == INVALID_PROCESSTRACE_HANDLE && GetLastError() == ERROR_INVALID_PARAMETER);
    log.EventRecordCallback = NULL;
    log.BufferCallback = (PEVENT_TRACE_BUFFER_CALLBACKW)(void *)data;
    CHECK(pOpenTraceW(&log) == INVALID_PROCESSTRACE_HANDLE && GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE perf = (HANDLE)0x3333;
    CHECK(pPerfStartProvider(&provider, (PERFLIBREQUEST)(void *)data, &perf) == ERROR_INVALID_PARAMETER);
    CHECK(perf == (HANDLE)0x3333);
    CHECK(!pPerfStartProvider(&provider, control, &perf) && perf);
    CHECK(!pPerfStopProvider(perf) && !called);
    CHECK(data[0] == 1 && data[4] == 5 && !data[15]);
    puts("PASS advapi_callback_rejection");
    return 0;
}
