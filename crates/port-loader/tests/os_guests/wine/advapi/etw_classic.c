// Classic controllers, class registration, queueing and release. Process-local
// guest logger only. No host providers, MOF installation or event files.
#undef _WIN32_WINNT
#include "check.h"
#include <evntprov.h>
#include <evntrace.h>
#include <evntcons.h>
#define BIND(module, publicname, prototype, slot)                              \
    __typeof__(&prototype) slot = (void *)GetProcAddress(module, #publicname); \
    CHECK(slot != NULL)
#define ADV(fn) BIND(adv, fn, fn, p##fn)
#define LOAD(module, name, slot)                  \
    slot = (void *)GetProcAddress(module, #name); \
    CHECK(slot != NULL)
static __typeof__(&GetTraceLoggerHandle) read_logger, nt_logger;
static __typeof__(&GetTraceEnableFlags) read_flags, nt_flags;
static __typeof__(&GetTraceEnableLevel) read_level, nt_level;
static TRACEHANDLE destination;
static volatile LONG callbacks;
static LONG legacy, modern;
static GUID provider = {0xcabed195, 0x1234, 0x5678, {0x80, 3, 4, 5, 6, 7, 8, 9}};
static GUID child = {0xac0c0132, 0x3333, 0x4444, {0x80, 4, 5, 6, 7, 8, 9, 0}};
static GUID parent = {0x59a9177e, 0x5555, 0x6666, {0x80, 5, 6, 7, 8, 9, 0, 1}};
static ULONG WINAPI changed(WMIDPREQUESTCODE code, PVOID context, ULONG *size, PVOID buffer) {
    if (!size || *size != sizeof(WNODE_HEADER) || context != &provider || !buffer)
        return ERROR_INVALID_DATA;
    TRACEHANDLE h = read_logger(buffer);
    if (!h || h == INVALID_PROCESSTRACE_HANDLE || nt_logger(buffer) != h || read_flags(h) != nt_flags(h) ||
        read_level(h) != nt_level(h))
        return ERROR_INVALID_HANDLE;
    if (code == WMI_ENABLE_EVENTS) {
        destination = h;
        if (read_flags(h) == 0 && read_level(h) == 0)
            InterlockedOr(&callbacks, 1);
        if (read_flags(h) == 0xdead && read_level(h) == 3)
            InterlockedOr(&callbacks, 2);
    } else if (code == WMI_DISABLE_EVENTS)
        InterlockedOr(&callbacks, 4);
    return ERROR_SUCCESS;
}
static void WINAPI consume_legacy(PEVENT_TRACE e) {
    if (!memcmp(&e->Header.Guid, &child, sizeof(GUID)) && e->Header.Class.Type == 7 &&
        e->Header.Class.Version == 0x1234 && e->MofLength == 3 && !memcmp(e->MofData, "abc", 3))
        legacy |= 1;
    if (e->Header.Class.Type == 8 && e->MofLength == 3 && !memcmp(e->MofData, "nt!", 3))
        legacy |= 8;
    if (!memcmp(&e->Header.Guid, &parent, sizeof(GUID)) && e->MofLength == 6 &&
        !memcmp(e->MofData, "onetwo", 6))
        legacy |= 2;
    if (e->InstanceId == 17 && e->ParentInstanceId == 88 && !memcmp(&e->ParentGuid, &parent, sizeof(GUID)))
        legacy |= 4;
}
static void WINAPI consume_record(PEVENT_RECORD e) {
    if (!(e->EventHeader.Flags & EVENT_HEADER_FLAG_CLASSIC_HEADER))
        return;
    if (!memcmp(&e->EventHeader.ProviderId, &child, sizeof(GUID)) &&
        e->EventHeader.EventDescriptor.Opcode == 7 && e->EventHeader.EventDescriptor.Version == 0x34 &&
        e->UserDataLength == 3 && !memcmp(e->UserData, "abc", 3))
        modern |= 1;
    if (e->EventHeader.EventDescriptor.Opcode == 8 && e->UserDataLength == 3 &&
        !memcmp(e->UserData, "nt!", 3))
        modern |= 8;
    if (!memcmp(&e->EventHeader.ProviderId, &parent, sizeof(GUID)) && e->UserDataLength == 6 &&
        !memcmp(e->UserData, "onetwo", 6))
        modern |= 2;
    if (e->ExtendedDataCount == 1 && e->ExtendedData[0].ExtType == EVENT_HEADER_EXT_TYPE_INSTANCE_INFO &&
        e->ExtendedData[0].DataSize == sizeof(EVENT_EXTENDED_ITEM_INSTANCE)) {
        EVENT_EXTENDED_ITEM_INSTANCE item;
        memcpy(&item, (void *)(uintptr_t)e->ExtendedData[0].DataPtr, sizeof(item));
        if (item.InstanceId == 17 && item.ParentInstanceId == 88 &&
            !memcmp(&item.ParentGuid, &parent, sizeof(GUID)))
            modern |= 4;
    }
}

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll"), nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(adv && nt);
    ADV(StartTraceA);
    ADV(StopTraceA);
    ADV(OpenTraceA);
    ADV(ProcessTrace);
    ADV(CloseTrace);
    ADV(EnableTraceEx2);
    ADV(RegisterTraceGuidsA);
    ADV(TraceEvent);
    ADV(TraceEventInstance);
    ADV(EnumerateTraceGuidsEx);
    LOAD(adv, GetTraceLoggerHandle, read_logger);
    LOAD(adv, GetTraceEnableFlags, read_flags);
    LOAD(adv, GetTraceEnableLevel, read_level);
    LOAD(nt, EtwGetTraceLoggerHandle, nt_logger);
    LOAD(nt, EtwGetTraceEnableFlags, nt_flags);
    LOAD(nt, EtwGetTraceEnableLevel, nt_level);
    BIND(nt, EtwLogTraceEvent, TraceEvent, nt_send);
    LONG (WINAPI *native_send)(HANDLE, ULONG, ULONG, void *);
    LOAD(nt, NtTraceEvent, native_send);
    BIND(nt, EtwRegisterTraceGuidsA, RegisterTraceGuidsA, nt_register_a);
    BIND(nt, EtwRegisterTraceGuidsW, RegisterTraceGuidsW, nt_register_w);
    BIND(nt, EtwUnregisterTraceGuids, UnregisterTraceGuids, release);
    CHECK(read_logger(NULL) == INVALID_PROCESSTRACE_HANDLE && GetLastError() == ERROR_INVALID_PARAMETER);
    TRACEHANDLE reg = 0;
    CHECK(nt_register_w(changed, &provider, &provider, 0, NULL, NULL, NULL, &reg) == 0 && reg);
    CHECK(release(reg) == 0 && release(reg) == ERROR_INVALID_PARAMETER);
    CHECK(nt_register_a(changed, &provider, &provider, 0, NULL, NULL, NULL, &reg) == 0 && reg);
    CHECK(release(reg) == 0);
    BYTE data[512] = {0};
    EVENT_TRACE_PROPERTIES *props = (EVENT_TRACE_PROPERTIES *)data;
    props->Wnode.BufferSize = sizeof(data);
    props->Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props->LoggerNameOffset = sizeof(*props);
    props->LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    char title[] = "guest-classic-etw";
    TRACEHANDLE session = 0;
    CHECK(!pStartTraceA(&session, title, props));
    CHECK(!pEnableTraceEx2(session, &provider, 1, 0, 0, 0, 30000, NULL));
    TRACE_GUID_REGISTRATION types[] = {{&child, NULL}, {&parent, NULL}};
    CHECK(!pRegisterTraceGuidsA(changed, &provider, &provider, 2, types, NULL, NULL, &reg));
    CHECK(callbacks == 1 && destination && types[0].RegHandle && types[1].RegHandle);
    CHECK(types[0].RegHandle != types[1].RegHandle);
    CHECK(!pEnableTraceEx2(session, &provider, 1, 3, 0x12340000deadULL, 0, 30000, NULL));
    CHECK(callbacks == 3 && read_flags(destination) == 0xdead && read_level(destination) == 3);
    BYTE info[128] = {0};
    ULONG needed = 0;
    CHECK(!pEnumerateTraceGuidsEx(TraceGuidQueryInfo, &provider, sizeof(provider), info, sizeof(info),
                                  &needed));
    CHECK(needed == 56 && info[20] == TRACE_PROVIDER_FLAG_LEGACY);
    EVENT_TRACE_LOGFILEA old = {0}, current = {0};
    old.LoggerName = title;
    old.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME;
    old.EventCallback = consume_legacy;
    current.LoggerName = title;
    current.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    current.EventRecordCallback = consume_record;
    TRACEHANDLE local = pOpenTraceA(&old), reader = pOpenTraceA(&current);
    CHECK(local != INVALID_PROCESSTRACE_HANDLE && reader != INVALID_PROCESSTRACE_HANDLE && reader != local);
    struct {
        EVENT_TRACE_HEADER header;
        BYTE payload[3];
    } first = {0};
    first.header.Size = sizeof(first.header) + 3;
    first.header.Class.Type = 7;
    first.header.Class.Version = 0x1234;
    first.header.Guid = child;
    memcpy(first.payload, "abc", 3);
    CHECK(pTraceEvent(destination, &first.header) == ERROR_INVALID_FLAG_NUMBER);
    first.header.Flags = WNODE_FLAG_TRACED_GUID;
    CHECK(!pTraceEvent(destination, &first.header));
    first.header.Class.Type = 8;
    memcpy(first.payload, "nt!", 3);
    HANDLE logger = (HANDLE)(uintptr_t)destination;
    CHECK(native_send(logger, 0x100, first.header.Size - 1, &first) < 0);
    CHECK(native_send(logger, 0x300, first.header.Size, &first) < 0);
    CHECK(!native_send(logger, 0x100, first.header.Size, &first));
    memset(first.payload, 0, 3);
    struct {
        EVENT_TRACE_HEADER header;
        MOF_FIELD fields[2];
    } second = {0};
    second.header.Size = sizeof(second);
    second.header.GuidPtr = (ULONG64)(uintptr_t)&parent;
    second.header.Flags = WNODE_FLAG_TRACED_GUID | WNODE_FLAG_USE_GUID_PTR | WNODE_FLAG_USE_MOF_PTR;
    char payload[] = "one;two";
    second.fields[0].Length = 3;
    second.fields[0].DataPtr = (ULONG64)(uintptr_t)payload;
    second.fields[1].Length = 3;
    second.fields[1].DataPtr = (ULONG64)(uintptr_t)(payload + 4);
    CHECK(!nt_send(destination, &second.header));
    memset(payload, 0, sizeof(payload));
    second.fields[1].Length = 0xffffffffu;
    CHECK(nt_send(destination, &second.header) == ERROR_MORE_DATA);
    EVENT_INSTANCE_HEADER linked = {0};
    EVENT_INSTANCE_INFO a = {types[0].RegHandle, 17}, b = {types[1].RegHandle, 88};
    linked.Size = sizeof(linked);
    linked.Flags = WNODE_FLAG_TRACED_GUID;
    linked.RegHandle = (ULONG64)(uintptr_t)a.RegHandle;
    linked.ParentRegHandle = (ULONG64)(uintptr_t)b.RegHandle;
    CHECK(pTraceEventInstance(destination, &linked, NULL, &b) == ERROR_INVALID_PARAMETER);
    CHECK(!pTraceEventInstance(destination, &linked, &a, &b));
    CHECK(!pStopTraceA(session, NULL, props) && callbacks == 7);
    CHECK(pTraceEvent(destination, &first.header) == ERROR_INVALID_HANDLE);
    CHECK(native_send(logger, 0x100, first.header.Size, &first) == (LONG)0xc0000008);
    CHECK(!release(reg));
    CHECK(!pProcessTrace(&local, 1, NULL, NULL) && legacy == 15);
    CHECK(!pProcessTrace(&reader, 1, NULL, NULL) && modern == 15);
    CHECK(!pCloseTrace(local) && !pCloseTrace(reader));
    puts("PASS etw_classic");
    return 0;
}
