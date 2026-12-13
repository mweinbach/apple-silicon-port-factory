// Process-local ETW only, using no trace files or system providers.
#undef _WIN32_WINNT
#include "check.h"
#include <evntprov.h>
#include <evntrace.h>
#include <evntcons.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)

static GUID provider = {0x208aab11, 0x12, 0x83, {7, 1, 2, 3, 4, 5, 6, 7}};
static GUID activity = {0x17345, 0x22, 0x11, {4, 2, 3, 2, 3, 5, 9, 3}};
static GUID related = {0x23124, 0x71, 0x52, {1, 2, 1, 4, 5, 3, 2, 1}};
static volatile LONG changes;
static int total;
static int context = 808;
static void NTAPI changed(LPCGUID source, ULONG enabled, UCHAR level, ULONGLONG any, ULONGLONG all,
                          PEVENT_FILTER_DESCRIPTOR filter, PVOID ctx) {
    if (!source || ctx != &context || filter != NULL)
        return;
    if (enabled == 1 && level == 4 && any == 7 && all == 2 && !memcmp(source, &related, sizeof(GUID)))
        InterlockedOr(&changes, 1);
    if (enabled == 2)
        InterlockedOr(&changes, 2);
    if (enabled == 0)
        InterlockedOr(&changes, 4);
}
static void WINAPI collected(PEVENT_RECORD ev) {
    if (ev->UserContext != &context || memcmp(&ev->EventHeader.ProviderId, &provider, sizeof(GUID)) ||
        memcmp(&ev->EventHeader.ActivityId, &activity, sizeof(GUID)))
        return;
    if (ev->UserDataLength == 12 && !memcmp(ev->UserData, L"Hello", 12) &&
        (ev->EventHeader.Flags & EVENT_HEADER_FLAG_STRING_ONLY))
        total |= 1;
    if (ev->EventHeader.EventDescriptor.Id == 42 && ev->UserDataLength == 4 &&
        !memcmp(ev->UserData, "wxyz", 4) && ev->ExtendedDataCount == 1 && ev->ExtendedData[0].ExtType == 1 &&
        ev->ExtendedData[0].DataSize == 16 &&
        !memcmp((const void *)(uintptr_t)ev->ExtendedData[0].DataPtr, &related, 16))
        total |= 2;
}
int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(EventActivityIdControl);
    BIND(EventProviderEnabled);
    BIND(EventRegister);
    BIND(EventSetInformation);
    BIND(EventUnregister);
    BIND(EventWriteTransfer);
    BIND(EventWriteEx);
    BIND(EventWriteString);
    BIND(EventEnabled);
    BIND(StartTraceA);
    BIND(QueryTraceW);
    BIND(QueryAllTracesA);
    BIND(EnableTraceEx2);
    BIND(EnableTraceEx);
    BIND(EnumerateTraceGuidsEx);
    BIND(FlushTraceW);
    BIND(StopTraceW);
    BIND(OpenTraceW);
    BIND(ProcessTrace);
    BIND(CloseTrace);

    GUID previous, next;
    CHECK(pEventActivityIdControl(1, &previous) == 0);
    CHECK(pEventActivityIdControl(2, &activity) == 0);
    CHECK(pEventActivityIdControl(1, &next) == 0 && !memcmp(&next, &activity, 16));
    CHECK(pEventActivityIdControl(6, &next) == ERROR_INVALID_PARAMETER);

    BYTE propBytes[512] = {0}, slot[10] = {0};
    EVENT_TRACE_PROPERTIES *props = (EVENT_TRACE_PROPERTIES *)propBytes;
    props->Wnode.BufferSize = sizeof(propBytes);
    props->Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props->Wnode.ClientContext = 2;
    props->LoggerNameOffset = sizeof(*props);
    props->LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    TRACEHANDLE session = 0;
    CHECK(pStartTraceA(&session, "local-etw-probe", props) == 0);
    CHECK(session && props->Wnode.HistoricalContext == session);
    CHECK(!strcmp((const char *)propBytes + props->LoggerNameOffset, "local-etw-probe"));
    CHECK(pQueryTraceW(0, L"LOCAL-ETW-PROBE", props) == 0);
    CHECK(!wcscmp((const WCHAR *)(propBytes + props->LoggerNameOffset), L"local-etw-probe"));
    EVENT_TRACE_PROPERTIES *list[] = {props};
    ULONG count = 0;
    CHECK(pQueryAllTracesA(list, 1, &count) == 0 && count == 1);
    CHECK(pEventRegister(&provider, changed, &context, (PREGHANDLE)(slot + 1)) == 0);
    REGHANDLE handle;
    memcpy(&handle, slot + 1, 8);
    CHECK(handle && !slot[0] && !slot[9]);
    CHECK(!pEventProviderEnabled(handle, 1, 0));
    CHECK(pEventSetInformation(handle, (EVENT_INFO_CLASS)3, NULL, 0) == 0);
    ENABLE_TRACE_PARAMETERS params = {0};
    params.Version = 2;
    params.SourceId = related;
    CHECK(pEnableTraceEx2(session, &provider, 1, 4, 7, 2, 30000, &params) == 0);
    CHECK(changes == 1 && pEventProviderEnabled(handle, 3, 2));
    CHECK(!pEventProviderEnabled(handle, 5, 2) && !pEventProviderEnabled(handle, 3, 1));
    CHECK(pEnableTraceEx2(session, &provider, 2, 4, 7, 2, 30000, &params) == 0);
    CHECK(changes == 3);
    EVENT_FILTER_DESCRIPTOR unsupported = {0};
    CHECK(pEnableTraceEx(&provider, &related, session, 1, 4, 7, 2, 0, &unsupported) == ERROR_NOT_SUPPORTED);
    ULONG need = 0;
    CHECK(pEnumerateTraceGuidsEx(TraceGuidQueryInfo, &provider, 16, NULL, 0, &need) ==
          ERROR_INSUFFICIENT_BUFFER);
    CHECK(need == 56);
    BYTE info[58] = {0};
    CHECK(pEnumerateTraceGuidsEx(TraceGuidQueryInfo, &provider, 16, info + 1, 56, &need) == 0);
    CHECK(info[1] == 1 && info[13] == 1 && info[29] == 4 && info[41] == 7 && info[49] == 2);

    EVENT_TRACE_LOGFILEW file = {0};
    file.LoggerName = L"local-etw-probe";
    file.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    file.EventRecordCallback = collected;
    file.Context = &context;
    TRACEHANDLE reader = pOpenTraceW(&file);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);
    CHECK(file.LogfileHeader.PointerSize == 8 &&
          file.LogfileHeader.LogFileMode == EVENT_TRACE_REAL_TIME_MODE);
    EVENT_DESCRIPTOR desc = {0};
    desc.Id = 42;
    desc.Level = 3;
    desc.Keyword = 2;
    CHECK(pEventEnabled(handle, &desc));
    CHECK(pEventWriteString(handle, 3, 2, L"Hello") == 0);
    BYTE bytes[4] = {'w', 'x', 'y', 'z'};
    EVENT_DATA_DESCRIPTOR data[2] = {{0}};
    data[0].Ptr = (uintptr_t)bytes;
    data[0].Size = 2;
    data[1].Ptr = (uintptr_t)(bytes + 2);
    data[1].Size = 2;
    CHECK(pEventWriteEx(handle, &desc, ~0ULL, 0, NULL, NULL, 2, data) == 0);
    CHECK(pEventWriteTransfer(handle, &desc, &activity, &related, 2, data) == 0);
    memset(bytes, 0, 4);
    CHECK(pFlushTraceW(session, NULL, props) == 0 && props->BuffersWritten == 2);
    CHECK(pStopTraceW(session, NULL, props) == 0 && changes == 7);
    CHECK(!pEventEnabled(handle, &desc));
    CHECK(pEventUnregister(handle) == 0 && pEventUnregister(handle) == ERROR_INVALID_HANDLE);
    CHECK(pProcessTrace(&reader, 1, NULL, NULL) == 0 && total == 3);
    CHECK(pCloseTrace(reader) == 0 && pCloseTrace(reader) == ERROR_INVALID_HANDLE);
    CHECK(pEventActivityIdControl(2, &previous) == 0);
    puts("PASS advapi_etw");
    return 0;
}
