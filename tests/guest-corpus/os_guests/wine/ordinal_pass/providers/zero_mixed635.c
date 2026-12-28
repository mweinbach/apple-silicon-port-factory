// Dynamic Win64 guest test for retail-verified
// win32u!NtUserTraceLoggingSendMixedModeTelemetry(void) -> BOOL
// and its explicit user32!SetThreadDpiAwarenessContext caller.
//
// Retail AMD64 Win11 26100.863 win32kfull.sys (PDB AD4A432B6CF0B6268BFD5143A39F4EFA1)
// evidence:
// - RVA 0x24dce0: NtUserTraceLoggingSendMixedModeTelemetry -> calls
//                 TraceLoggingSendMixedModeTelemetry (RVA 0x24dd1c), always returns TRUE (1)
//                 without altering last error.
// - RVA 0x35754a: Win32kTraceLogging provider GUID {487d6e37-1b9d-46d3-a8fd-54ce8bdf8a53}.
// - RVA 0x35755a: Provider traits (40 bytes): "Win32kTraceLogging\0" +
//                 EtwProviderTraitTypeGroup (1) {4f50731a-89cf-4782-b3e0-dce8c90476ba}.
// - RVA 0x354a94: TraceLogging header: Channel=11, Level=5 (TRACE_LEVEL_VERBOSE),
//                 Opcode=0, Keyword=0x0000200000000000 (Id=0, Version=0, Task=0).
// - RVA 0x354a9f: TraceLogging event schema (61 bytes):
//                 "SetThreadDpiAwarenessContext_ExplicitCall\0PartA_PrivTags\0" + TlgInUINT64 (0x0a).
// - RVA 0x24dd48: Payload uint64_t PartA_PrivTags = 0x0000000001000000ULL.
//
// Retail AMD64 user32.dll (28000.1516 RVA 0x183a0, 26100.712 RVA 0xfef0):
// - SetThreadDpiAwarenessContext invokes win32u!NtUserTraceLoggingSendMixedModeTelemetry
//   once per process, guarded by gfSentMixedModeTelemetry (RVA 0xd2c78 / 0xcbbe0).
//
// Strictly process-local real-time ETW: no admin privileges, no external services.
#undef _WIN32_WINNT
#include "check.h"
#include <evntprov.h>
#include <evntrace.h>
#include <evntcons.h>
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#ifndef EVENT_CONTROL_CODE_DISABLE_PROVIDER
#define EVENT_CONTROL_CODE_DISABLE_PROVIDER 0u
#endif
#ifndef EVENT_CONTROL_CODE_ENABLE_PROVIDER
#define EVENT_CONTROL_CODE_ENABLE_PROVIDER 1u
#endif
#ifndef TRACE_LEVEL_INFORMATION
#define TRACE_LEVEL_INFORMATION 4u
#endif
#ifndef TRACE_LEVEL_VERBOSE
#define TRACE_LEVEL_VERBOSE 5u
#endif
#ifndef EVENT_ENABLE_PROPERTY_PROVIDER_GROUP
#define EVENT_ENABLE_PROPERTY_PROVIDER_GROUP 0x20u
#endif
#ifndef EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL
#define EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL 11u
#endif
#ifndef EVENT_HEADER_EXT_TYPE_PROV_TRAITS
#define EVENT_HEADER_EXT_TYPE_PROV_TRAITS 12u
#endif
#ifndef EVENT_HEADER_FLAG_EXTENDED_INFO
#define EVENT_HEADER_FLAG_EXTENDED_INFO 0x0001u
#endif
#ifndef EVENT_HEADER_FLAG_STRING_ONLY
#define EVENT_HEADER_FLAG_STRING_ONLY 0x0004u
#endif
#ifndef EVENT_HEADER_FLAG_64_BIT_HEADER
#define EVENT_HEADER_FLAG_64_BIT_HEADER 0x0040u
#endif
#ifndef EVENT_HEADER_FLAG_CLASSIC_HEADER
#define EVENT_HEADER_FLAG_CLASSIC_HEADER 0x0100u
#endif

#define MIXED_MODE_CHANNEL      11u
#define MIXED_MODE_LEVEL        5u
#define MIXED_MODE_KEYWORD      0x0000200000000000ULL
#define MIXED_MODE_PRIV_TAGS    0x0000000001000000ULL

#define MAX_CAPTURED_EVENTS     8u
#define MAX_PAYLOAD_BYTES       64u
#define MAX_EXT_BYTES           128u

typedef BOOL (WINAPI *PFN_NtUserTraceLoggingSendMixedModeTelemetry)(void);
typedef HANDLE (WINAPI *PFN_SetThreadDpiAwarenessContext)(HANDLE);

typedef ULONG (WINAPI *PFN_StartTraceW)(PTRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef ULONG (WINAPI *PFN_EnableTraceEx2)(
    TRACEHANDLE, LPCGUID, ULONG, UCHAR, ULONGLONG, ULONGLONG, ULONG, PENABLE_TRACE_PARAMETERS);
typedef ULONG (WINAPI *PFN_FlushTraceW)(TRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef ULONG (WINAPI *PFN_StopTraceW)(TRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef TRACEHANDLE (WINAPI *PFN_OpenTraceW)(PEVENT_TRACE_LOGFILEW);
typedef ULONG (WINAPI *PFN_ProcessTrace)(PTRACEHANDLE, ULONG, LPFILETIME, LPFILETIME);
typedef ULONG (WINAPI *PFN_CloseTrace)(TRACEHANDLE);

typedef struct {
    PFN_StartTraceW StartTraceW;
    PFN_EnableTraceEx2 EnableTraceEx2;
    PFN_FlushTraceW FlushTraceW;
    PFN_StopTraceW StopTraceW;
    PFN_OpenTraceW OpenTraceW;
    PFN_ProcessTrace ProcessTrace;
    PFN_CloseTrace CloseTrace;
} ETW_API;

// Win32kTraceLogging provider GUID: {487d6e37-1b9d-46d3-a8fd-54ce8bdf8a53}.
static const GUID GUID_WIN32K_TRACELOGGING = {
    0x487d6e37u, 0x1b9du, 0x46d3u,
    {0xa8u, 0xfdu, 0x54u, 0xceu, 0x8bu, 0xdfu, 0x8au, 0x53u}
};

// Microsoft Telemetry Group GUID: {4f50731a-89cf-4782-b3e0-dce8c90476ba}.
static const GUID GUID_TELEMETRY_GROUP = {
    0x4f50731au, 0x89cfu, 0x4782u,
    {0xb3u, 0xe0u, 0xdcu, 0xe8u, 0xc9u, 0x04u, 0x76u, 0xbau}
};

// Win11 win32kfull.sys RVA 0x354a9f (61 bytes = 0x003d):
//   0x003d | 0x00 | "SetThreadDpiAwarenessContext_ExplicitCall\0" | "PartA_PrivTags\0" | 0x0a
static const uint8_t EXPECTED_SCHEMA[61] = {
    0x3du, 0x00u, 0x00u,
    'S', 'e', 't', 'T', 'h', 'r', 'e', 'a', 'd', 'D', 'p', 'i',
    'A', 'w', 'a', 'r', 'e', 'n', 'e', 's', 's', 'C', 'o', 'n', 't', 'e', 'x', 't',
    '_', 'E', 'x', 'p', 'l', 'i', 'c', 'i', 't', 'C', 'a', 'l', 'l', 0x00u,
    'P', 'a', 'r', 't', 'A', '_', 'P', 'r', 'i', 'v', 'T', 'a', 'g', 's', 0x00u,
    0x0au
};
_Static_assert(sizeof(EXPECTED_SCHEMA) == 61u, "TraceLogging schema length");

// Win11 win32kfull.sys RVA 0x35755a (40 bytes = 0x0028):
//   0x0028 | "Win32kTraceLogging\0" | 0x0013 | 0x01 | {4f50731a-89cf-4782-b3e0-dce8c90476ba}
static const uint8_t EXPECTED_TRAITS[40] = {
    0x28u, 0x00u,
    'W', 'i', 'n', '3', '2', 'k', 'T', 'r', 'a', 'c', 'e', 'L', 'o', 'g', 'g', 'i', 'n', 'g', 0x00u,
    0x13u, 0x00u, 0x01u,
    0x1au, 0x73u, 0x50u, 0x4fu, 0xcfu, 0x89u, 0x82u, 0x47u,
    0xb3u, 0xe0u, 0xdcu, 0xe8u, 0xc9u, 0x04u, 0x76u, 0xbau
};
_Static_assert(sizeof(EXPECTED_TRAITS) == 40u, "TraceLogging provider traits length");

typedef struct {
    EVENT_TRACE_PROPERTIES props;
    WCHAR logger_name[128];
} TRACE_PROPS_STORAGE;

typedef struct {
    uint16_t flags;
    uint32_t pid;
    uint32_t tid;
    GUID provider;
    EVENT_DESCRIPTOR desc;
    uint16_t ext_count;
    uint16_t schema_count;
    uint16_t schema_len;
    uint8_t schema[MAX_EXT_BYTES];
    uint16_t traits_count;
    uint16_t traits_len;
    uint8_t traits[MAX_EXT_BYTES];
    uint16_t data_len;
    uint8_t data[MAX_PAYLOAD_BYTES];
} CAPTURED_EVENT;

typedef struct {
    uint32_t count;
    uint32_t overflow;
    CAPTURED_EVENT events[MAX_CAPTURED_EVENTS];
} TRACE_CAPTURE;

static void init_props(TRACE_PROPS_STORAGE *storage) {
    memset(storage, 0, sizeof(*storage));
    storage->props.Wnode.BufferSize = (ULONG)sizeof(*storage);
    storage->props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    storage->props.Wnode.ClientContext = 2u;
    storage->props.BufferSize = 64u;
    storage->props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    storage->props.LoggerNameOffset = (ULONG)offsetof(TRACE_PROPS_STORAGE, logger_name);
}

static void WINAPI capture_cb(PEVENT_RECORD ev) {
    TRACE_CAPTURE *cap = (TRACE_CAPTURE *)ev->UserContext;
    if (!cap) {
        return;
    }
    if (cap->count >= MAX_CAPTURED_EVENTS || ev->UserDataLength > MAX_PAYLOAD_BYTES) {
        cap->overflow++;
        return;
    }

    CAPTURED_EVENT *slot = &cap->events[cap->count++];
    memset(slot, 0, sizeof(*slot));
    slot->flags = ev->EventHeader.Flags;
    slot->pid = ev->EventHeader.ProcessId;
    slot->tid = ev->EventHeader.ThreadId;
    slot->provider = ev->EventHeader.ProviderId;
    slot->desc = ev->EventHeader.EventDescriptor;
    slot->ext_count = ev->ExtendedDataCount;
    slot->data_len = ev->UserDataLength;
    if (ev->UserDataLength != 0u && ev->UserData != NULL) {
        memcpy(slot->data, ev->UserData, ev->UserDataLength);
    }

    if (ev->ExtendedDataCount != 0u && ev->ExtendedData == NULL) {
        cap->overflow++;
        return;
    }
    for (USHORT i = 0u; i < ev->ExtendedDataCount; ++i) {
        const EVENT_HEADER_EXTENDED_DATA_ITEM *it = &ev->ExtendedData[i];
        if (it->ExtType == EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL) {
            slot->schema_count++;
            if (it->DataSize > MAX_EXT_BYTES || (it->DataSize != 0u && it->DataPtr == 0u)) {
                cap->overflow++;
                continue;
            }
            slot->schema_len = it->DataSize;
            if (it->DataSize != 0u) {
                memcpy(slot->schema, (const void *)(uintptr_t)it->DataPtr, it->DataSize);
            }
        } else if (it->ExtType == EVENT_HEADER_EXT_TYPE_PROV_TRAITS) {
            slot->traits_count++;
            if (it->DataSize > MAX_EXT_BYTES || (it->DataSize != 0u && it->DataPtr == 0u)) {
                cap->overflow++;
                continue;
            }
            slot->traits_len = it->DataSize;
            if (it->DataSize != 0u) {
                memcpy(slot->traits, (const void *)(uintptr_t)it->DataPtr, it->DataSize);
            }
        }
    }
}

static TRACEHANDLE open_realtime_consumer(
    const ETW_API *etw,
    WCHAR *logger_name,
    TRACE_CAPTURE *cap
) {
    EVENT_TRACE_LOGFILEW logfile;
    memset(&logfile, 0, sizeof(logfile));
    logfile.LoggerName = logger_name;
    logfile.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.EventRecordCallback = capture_cb;
    logfile.Context = cap;
    return etw->OpenTraceW(&logfile);
}

static int verify_mixed_mode_event(const CAPTURED_EVENT *ev, uint32_t pid, uint32_t tid) {
    CHECK((ev->flags & EVENT_HEADER_FLAG_64_BIT_HEADER) != 0u);
    CHECK((ev->flags & EVENT_HEADER_FLAG_EXTENDED_INFO) != 0u);
    CHECK((ev->flags & EVENT_HEADER_FLAG_STRING_ONLY) == 0u);
    CHECK((ev->flags & EVENT_HEADER_FLAG_CLASSIC_HEADER) == 0u);

    CHECK(ev->pid == pid);
    CHECK(ev->tid == tid);
    CHECK(memcmp(&ev->provider, &GUID_WIN32K_TRACELOGGING, sizeof(GUID)) == 0);

    CHECK(ev->desc.Id == 0u);
    CHECK(ev->desc.Version == 0u);
    CHECK(ev->desc.Channel == MIXED_MODE_CHANNEL);
    CHECK(ev->desc.Level == MIXED_MODE_LEVEL);
    CHECK(ev->desc.Opcode == 0u);
    CHECK(ev->desc.Task == 0u);
    CHECK(ev->desc.Keyword == MIXED_MODE_KEYWORD);

    CHECK(ev->ext_count >= 2u);
    CHECK(ev->schema_count == 1u);
    CHECK(ev->schema_len == (uint16_t)sizeof(EXPECTED_SCHEMA));
    CHECK(memcmp(ev->schema, EXPECTED_SCHEMA, sizeof(EXPECTED_SCHEMA)) == 0);

    CHECK(ev->traits_count == 1u);
    CHECK(ev->traits_len == (uint16_t)sizeof(EXPECTED_TRAITS));
    CHECK(memcmp(ev->traits, EXPECTED_TRAITS, sizeof(EXPECTED_TRAITS)) == 0);

    CHECK(ev->data_len == 8u);
    uint64_t priv_tags = 0u;
    memcpy(&priv_tags, ev->data, sizeof(priv_tags));
    CHECK(priv_tags == MIXED_MODE_PRIV_TAGS);
    return 0;
}

// 1. Direct win32u!NtUserTraceLoggingSendMixedModeTelemetry in a real ETW session:
//    disabled -> level/keyword filtered -> enabled (2 calls) -> disabled.
static int test_direct_disabled_enabled_disabled(
    const ETW_API *etw,
    PFN_NtUserTraceLoggingSendMixedModeTelemetry pSend,
    uint32_t pid,
    uint32_t tid
) {
    WCHAR sess_name[] = L"zero-mixed635-direct";
    TRACE_PROPS_STORAGE storage;
    TRACE_CAPTURE cap;
    TRACEHANDLE session = 0u;

    init_props(&storage);
    CHECK(etw->StartTraceW(&session, sess_name, &storage.props) == ERROR_SUCCESS && session != 0u);

    memset(&cap, 0, sizeof(cap));
    TRACEHANDLE reader = open_realtime_consumer(etw, sess_name, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    // Phase 1: Disabled (provider not enabled on this session).
    SetLastError(0x63500001u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500001u);
    CHECK(etw->FlushTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(storage.props.BuffersWritten == 0u);

    // Level below TRACE_LEVEL_VERBOSE (4 < 5): must not deliver.
    CHECK(etw->EnableTraceEx2(
              session,
              &GUID_WIN32K_TRACELOGGING,
              EVENT_CONTROL_CODE_ENABLE_PROVIDER,
              TRACE_LEVEL_INFORMATION,
              ~0ULL,
              0ULL,
              0u,
              NULL) == ERROR_SUCCESS);
    SetLastError(0x63500002u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500002u);

    // Level 5 with non-matching keyword (missing 0x0000200000000000): must not deliver.
    CHECK(etw->EnableTraceEx2(
              session,
              &GUID_WIN32K_TRACELOGGING,
              EVENT_CONTROL_CODE_ENABLE_PROVIDER,
              TRACE_LEVEL_VERBOSE,
              0x1ULL,
              0ULL,
              0u,
              NULL) == ERROR_SUCCESS);
    SetLastError(0x63500003u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500003u);

    // Phase 2: Enabled (level 5 + telemetry keyword 0x0000200000000000).
    // Two direct calls must produce two deliveries (no latch in the win32u syscall).
    CHECK(etw->EnableTraceEx2(
              session,
              &GUID_WIN32K_TRACELOGGING,
              EVENT_CONTROL_CODE_ENABLE_PROVIDER,
              TRACE_LEVEL_VERBOSE,
              MIXED_MODE_KEYWORD,
              0ULL,
              0u,
              NULL) == ERROR_SUCCESS);
    SetLastError(0x63500004u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500004u);

    SetLastError(0x63500005u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500005u);

    // Phase 3: Disabled again via EVENT_CONTROL_CODE_DISABLE_PROVIDER.
    CHECK(etw->EnableTraceEx2(
              session,
              &GUID_WIN32K_TRACELOGGING,
              EVENT_CONTROL_CODE_DISABLE_PROVIDER,
              0u,
              0ULL,
              0ULL,
              0u,
              NULL) == ERROR_SUCCESS);
    SetLastError(0x63500006u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500006u);

    CHECK(etw->StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw->ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw->CloseTrace(reader) == ERROR_SUCCESS);

    CHECK(cap.overflow == 0u);
    CHECK(cap.count == 2u);
    if (verify_mixed_mode_event(&cap.events[0], pid, tid) != 0) {
        return 1;
    }
    if (verify_mixed_mode_event(&cap.events[1], pid, tid) != 0) {
        return 1;
    }
    return 0;
}

// 2. Telemetry group routing ({4f50731a-89cf-4782-b3e0-dce8c90476ba} from traits RVA 0x35755a):
//    disabled -> group-enabled -> group-disabled.
static int test_telemetry_group_session(
    const ETW_API *etw,
    PFN_NtUserTraceLoggingSendMixedModeTelemetry pSend,
    uint32_t pid,
    uint32_t tid
) {
    WCHAR sess_name[] = L"zero-mixed635-group";
    TRACE_PROPS_STORAGE storage;
    TRACE_CAPTURE cap;
    TRACEHANDLE session = 0u;

    init_props(&storage);
    CHECK(etw->StartTraceW(&session, sess_name, &storage.props) == ERROR_SUCCESS && session != 0u);

    memset(&cap, 0, sizeof(cap));
    TRACEHANDLE reader = open_realtime_consumer(etw, sess_name, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    // Disabled before group enable.
    SetLastError(0x63500010u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500010u);

    ENABLE_TRACE_PARAMETERS gparams;
    memset(&gparams, 0, sizeof(gparams));
    gparams.Version = 2u;
    gparams.EnableProperty = EVENT_ENABLE_PROPERTY_PROVIDER_GROUP;

    CHECK(etw->EnableTraceEx2(
              session,
              &GUID_TELEMETRY_GROUP,
              EVENT_CONTROL_CODE_ENABLE_PROVIDER,
              TRACE_LEVEL_VERBOSE,
              MIXED_MODE_KEYWORD,
              0ULL,
              0u,
              &gparams) == ERROR_SUCCESS);
    SetLastError(0x63500011u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500011u);

    CHECK(etw->EnableTraceEx2(
              session,
              &GUID_TELEMETRY_GROUP,
              EVENT_CONTROL_CODE_DISABLE_PROVIDER,
              0u,
              0ULL,
              0ULL,
              0u,
              &gparams) == ERROR_SUCCESS);
    SetLastError(0x63500012u);
    CHECK(pSend() == TRUE);
    CHECK(GetLastError() == 0x63500012u);

    CHECK(etw->StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw->ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw->CloseTrace(reader) == ERROR_SUCCESS);

    CHECK(cap.overflow == 0u);
    CHECK(cap.count == 1u);
    if (verify_mixed_mode_event(&cap.events[0], pid, tid) != 0) {
        return 1;
    }
    return 0;
}

// 3. Separate test for retail-verified explicit user32!SetThreadDpiAwarenessContext call:
//    emits SetThreadDpiAwarenessContext_ExplicitCall once per process (gfSentMixedModeTelemetry),
//    and suppresses subsequent calls while preserving last error on valid transitions.
static int test_explicit_set_thread_dpi_awareness_context(
    const ETW_API *etw,
    PFN_SetThreadDpiAwarenessContext pSetThreadDpiAwarenessContext,
    uint32_t pid,
    uint32_t tid
) {
    WCHAR sess_name[] = L"zero-mixed635-explicit";
    TRACE_PROPS_STORAGE storage;
    TRACE_CAPTURE cap;
    TRACEHANDLE session = 0u;

    init_props(&storage);
    CHECK(etw->StartTraceW(&session, sess_name, &storage.props) == ERROR_SUCCESS && session != 0u);
    CHECK(etw->EnableTraceEx2(
              session,
              &GUID_WIN32K_TRACELOGGING,
              EVENT_CONTROL_CODE_ENABLE_PROVIDER,
              TRACE_LEVEL_VERBOSE,
              MIXED_MODE_KEYWORD,
              0ULL,
              0u,
              NULL) == ERROR_SUCCESS);

    memset(&cap, 0, sizeof(cap));
    TRACEHANDLE reader = open_realtime_consumer(etw, sess_name, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    // Internal switches must not consume the explicit-call latch.
    typedef ULONG_PTR (WINAPI *CallOne)(ULONG_PTR, UINT);
    CallOne change = (CallOne)(void *)GetProcAddress(GetModuleHandleW(L"win32u.dll"), "NtUserCallOneParam");
    CHECK(change != NULL);
    ULONG_PTR prior = change((ULONG_PTR)-4, 12);
    CHECK(prior != 0 && change(prior, 12) != 0);
    CHECK(etw->FlushTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(storage.props.BuffersWritten == 0);

    // Even an invalid first explicit call consumes the latch.
    SetLastError(0);
    CHECK(!pSetThreadDpiAwarenessContext(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(etw->FlushTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(storage.props.BuffersWritten == 1);
    SetLastError(0x63500020u);
    HANDLE prev = pSetThreadDpiAwarenessContext((HANDLE)(intptr_t)-4);
    CHECK(prev != NULL);
    CHECK(GetLastError() == 0x63500020u);

    // Second explicit call restores previous context and must not emit a second event.
    HANDLE restored = pSetThreadDpiAwarenessContext(prev);
    CHECK(restored != NULL);
    CHECK(GetLastError() == 0x63500020u);

    CHECK(etw->EnableTraceEx2(
              session,
              &GUID_WIN32K_TRACELOGGING,
              EVENT_CONTROL_CODE_DISABLE_PROVIDER,
              0u,
              0ULL,
              0ULL,
              0u,
              NULL) == ERROR_SUCCESS);
    CHECK(etw->StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw->ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw->CloseTrace(reader) == ERROR_SUCCESS);

    CHECK(cap.overflow == 0u);
    CHECK(cap.count == 1u);
    if (verify_mixed_mode_event(&cap.events[0], pid, tid) != 0) {
        return 1;
    }
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    CHECK(w32u != NULL && adv != NULL && u32 != NULL);
    CHECK(is_port_builtin(w32u) && is_port_builtin(adv) && is_port_builtin(u32));

    BIND(w32u, NtUserTraceLoggingSendMixedModeTelemetry, PFN_NtUserTraceLoggingSendMixedModeTelemetry);
    BIND(u32, SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);

    BIND(adv, StartTraceW, PFN_StartTraceW);
    BIND(adv, EnableTraceEx2, PFN_EnableTraceEx2);
    BIND(adv, FlushTraceW, PFN_FlushTraceW);
    BIND(adv, StopTraceW, PFN_StopTraceW);
    BIND(adv, OpenTraceW, PFN_OpenTraceW);
    BIND(adv, ProcessTrace, PFN_ProcessTrace);
    BIND(adv, CloseTrace, PFN_CloseTrace);

    ETW_API etw;
    etw.StartTraceW = pStartTraceW;
    etw.EnableTraceEx2 = pEnableTraceEx2;
    etw.FlushTraceW = pFlushTraceW;
    etw.StopTraceW = pStopTraceW;
    etw.OpenTraceW = pOpenTraceW;
    etw.ProcessTrace = pProcessTrace;
    etw.CloseTrace = pCloseTrace;

    uint32_t pid = (uint32_t)GetCurrentProcessId();
    uint32_t tid = (uint32_t)GetCurrentThreadId();
    CHECK(pid != 0u && tid != 0u);

    if (test_direct_disabled_enabled_disabled(
            &etw, pNtUserTraceLoggingSendMixedModeTelemetry, pid, tid) != 0) {
        return 1;
    }
    if (test_telemetry_group_session(
            &etw, pNtUserTraceLoggingSendMixedModeTelemetry, pid, tid) != 0) {
        return 1;
    }
    if (test_explicit_set_thread_dpi_awareness_context(
            &etw, pSetThreadDpiAwarenessContext, pid, tid) != 0) {
        return 1;
    }

    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(w32u));
    puts("PASS zero_mixed635");
    return 0;
}
