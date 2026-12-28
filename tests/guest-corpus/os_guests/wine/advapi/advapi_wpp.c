// Guest-only WPP event record delivery. The direct call crosses 12 Win64 slots.
#undef _WIN32_WINNT
#include "check.h"
#include <stdarg.h>
#include <evntprov.h>
#include <evntrace.h>
#include <evntcons.h>
#define LOAD(module, name, prototype, slot)                              \
    __typeof__(&prototype) slot = (void *)GetProcAddress(module, #name); \
    CHECK(slot)
#define ADV(name) LOAD(adv, name, name, p##name)
static __typeof__(&GetTraceLoggerHandle) logger;
static TRACEHANDLE destination;
static ULONG seen, wrong;
static GUID provider = {0x35aebf52, 0x1234, 0x5678, {0x80, 1, 4, 5, 6, 7, 8, 9}};
static GUID message = {0xd7bb0a31, 0x5456, 0x1111, {0x80, 4, 5, 6, 7, 8, 9, 0}};
static ULONG WINAPI enable(WMIDPREQUESTCODE code, PVOID ctx, ULONG *size, PVOID buffer) {
    if (!size || !buffer || ctx != &provider)
        return ERROR_INVALID_PARAMETER;
    if (code == WMI_ENABLE_EVENTS)
        destination = logger(buffer);
    return ERROR_SUCCESS;
}
static void WINAPI collect(PEVENT_RECORD e) {
    PEVENT_HEADER h = &e->EventHeader;
    if (!(h->Flags & EVENT_HEADER_FLAG_TRACE_MESSAGE) || !(h->Flags & EVENT_HEADER_FLAG_CLASSIC_HEADER) ||
        h->EventDescriptor.Opcode || memcmp(&h->ProviderId, &message, sizeof(message)))
        wrong++;
    switch (h->EventDescriptor.Id) {
    case 0x9137:
        if (e->UserDataLength != 6 || memcmp(e->UserData, "abcdef", 6) || !h->TimeStamp.QuadPart ||
            !h->ThreadId || !h->ProcessId)
            wrong++;
        seen |= 1;
        break;
    case 0x2a:
        if (e->UserDataLength != 3 || memcmp(e->UserData, "XYZ", 3) || h->TimeStamp.QuadPart || h->ThreadId ||
            h->ProcessId)
            wrong++;
        seen |= 2;
        break;
    case 0x100:
        if (e->UserDataLength != 1 || *(unsigned char *)e->UserData != 'q')
            wrong++;
        seen |= 4;
        break;
    default:
        wrong++;
    }
}
static ULONG send_va(__typeof__(&TraceMessageVa) send, unsigned number, ...) {
    va_list arguments;
    va_start(arguments, number);
    ULONG result = send(destination, TRACE_MESSAGE_GUID, &message, (USHORT)number, arguments);
    va_end(arguments);
    return result;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll"), nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE kb = LoadLibraryW(L"kernelbase.dll");
    CHECK(adv && nt && kb);
    ADV(StartTraceA);
    ADV(StopTraceA);
    ADV(OpenTraceA);
    ADV(ProcessTrace);
    ADV(CloseTrace);
    ADV(EnableTraceEx2);
    ADV(RegisterTraceGuidsA);
    ADV(TraceMessage);
    ADV(TraceMessageVa);
    logger = (void *)GetProcAddress(adv, "GetTraceLoggerHandle");
    CHECK(logger);
    LOAD(nt, EtwUnregisterTraceGuids, UnregisterTraceGuids, release);
    LOAD(nt, EtwTraceMessage, TraceMessage, nt_send);
    LOAD(nt, EtwTraceMessageVa, TraceMessageVa, nt_send_va);
    LOAD(kb, TraceMessage, TraceMessage, kernel_send);
    LOAD(kb, TraceMessageVa, TraceMessageVa, kernel_send_va);
    BYTE data[512] = {0};
    EVENT_TRACE_PROPERTIES *props = (void *)data;
    props->Wnode.BufferSize = sizeof(data);
    props->Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props->LoggerNameOffset = sizeof(*props);
    props->LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    char title[] = "guest-wpp-record-info";
    TRACEHANDLE session = 0, reg = 0;
    CHECK(!pStartTraceA(&session, title, props));
    CHECK(!pEnableTraceEx2(session, &provider, 1, 0, 0, 0, 30000, NULL));
    TRACE_GUID_REGISTRATION types[] = {{&message, NULL}};
    CHECK(!pRegisterTraceGuidsA(enable, &provider, &provider, 1, types, NULL, NULL, &reg));
    CHECK(destination && destination != INVALID_PROCESSTRACE_HANDLE);
    EVENT_TRACE_LOGFILEA file = {0};
    file.LoggerName = title;
    file.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    file.EventRecordCallback = collect;
    TRACEHANDLE reader = pOpenTraceA(&file);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);
    char bytes[] = "abcdef";
    CHECK(pTraceMessage(0, 2, &message, 5, NULL, (size_t)0) == ERROR_INVALID_HANDLE);
    CHECK(kernel_send(0, 2, &message, 5, NULL, (size_t)0) == ERROR_INVALID_HANDLE);
    CHECK(send_va(kernel_send_va, 5, NULL, (size_t)1) == ERROR_INVALID_PARAMETER);
    CHECK(pTraceMessage(destination, 6, &message, 5, NULL, (size_t)0) == ERROR_INVALID_PARAMETER);
    CHECK(send_va(pTraceMessageVa, 5, NULL, (size_t)2) == ERROR_INVALID_PARAMETER);
    CHECK(send_va(nt_send_va, 5, bytes, (size_t)0x10000, NULL, (size_t)0) == ERROR_MORE_DATA);
    CHECK(!pTraceMessage(destination, TRACE_MESSAGE_GUID | TRACE_MESSAGE_TIMESTAMP | TRACE_MESSAGE_SYSTEMINFO,
                         &message, 0x9137, bytes, (size_t)1, bytes + 1, (size_t)1, bytes + 2, (size_t)1,
                         bytes + 3, (size_t)1, bytes + 4, (size_t)1, bytes + 5, (size_t)1, NULL, (size_t)0));
    bytes[5] = 0;
    CHECK(!send_va(pTraceMessageVa, 0x2a, "XY", (size_t)2, "Z", (size_t)1, NULL, (size_t)0));
    CHECK(!nt_send(destination, 2, &message, 0x100, "q", (size_t)1, NULL, (size_t)0));
    CHECK(!pStopTraceA(session, NULL, props) && props->BuffersWritten == 3 && !props->EventsLost);
    CHECK(!release(reg));
    CHECK(!pProcessTrace(&reader, 1, NULL, NULL));
    CHECK(!pCloseTrace(reader) && seen == 7 && !wrong);
    puts("PASS advapi_wpp");
    return 0;
}
