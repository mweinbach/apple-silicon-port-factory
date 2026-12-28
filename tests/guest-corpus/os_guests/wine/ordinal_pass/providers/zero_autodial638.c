// Dynamic Win64 guest test for retail-verified Win10 14393
// wininet!InternetAutodialCallback(DWORD dwFlags, void *pvParam) -> void.
//
// Strictly process-local real-time ETW/WPP capture:
// - Control GUID: {4e749b6a-667d-4c72-80ef-373ee3246b08}
// - Independent WPP message GUID: {c02de742-6e65-3816-3326-019721b6cef9}
// - Requires level >= 4 and raw classic enable flags & 8.
// - Emits WPP message id 19 with packed 4-byte DWORD + 8-byte pointer value
//   (no dereference of pvParam) followed by empty WPP message id 20.
// - No networking, no dialing, and no host identity reads.
#undef _WIN32_WINNT
#include "check.h"
#include <evntprov.h>
#include <evntrace.h>
#include <evntcons.h>
#include <limits.h>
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

#define MAX_CAPTURED_EVENTS   16u
#define MAX_PAYLOAD_BYTES     64u
#define WPP_LEVEL_LOW         3u
#define WPP_LEVEL_INFO        4u
#define WPP_LEVEL_VERBOSE     5u
#define WPP_FLAG_AUTODIAL     0x8ULL
#define WPP_FLAG_OTHER        0x4ULL
#define WPP_FLAG_EXTRA        0x10ULL
#define WPP_FLAG_HIGH_ONLY    0x0000000800000000ULL
#define WPP_MSG_ID_ENTER      19u
#define WPP_MSG_ID_LEAVE      20u
#define WPP_ENTER_PAYLOAD_LEN 12u

typedef void (WINAPI *PFN_InternetAutodialCallback)(DWORD dwFlags, void *pvParam);

typedef ULONG (WINAPI *PFN_StartTraceW)(PTRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef ULONG (WINAPI *PFN_EnableTraceEx2)(
    TRACEHANDLE, LPCGUID, ULONG, UCHAR, ULONGLONG, ULONGLONG, ULONG, PENABLE_TRACE_PARAMETERS);
typedef ULONG (WINAPI *PFN_StopTraceW)(TRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef TRACEHANDLE (WINAPI *PFN_OpenTraceW)(PEVENT_TRACE_LOGFILEW);
typedef ULONG (WINAPI *PFN_ProcessTrace)(PTRACEHANDLE, ULONG, LPFILETIME, LPFILETIME);
typedef ULONG (WINAPI *PFN_CloseTrace)(TRACEHANDLE);

typedef struct {
    PFN_StartTraceW StartTraceW;
    PFN_EnableTraceEx2 EnableTraceEx2;
    PFN_StopTraceW StopTraceW;
    PFN_OpenTraceW OpenTraceW;
    PFN_ProcessTrace ProcessTrace;
    PFN_CloseTrace CloseTrace;
} ETW_API;

// Control GUID: {4e749b6a-667d-4c72-80ef-373ee3246b08}.
static const GUID GUID_WININET_WPP_CONTROL = {
    0x4e749b6au, 0x667du, 0x4c72u,
    {0x80u, 0xefu, 0x37u, 0x3eu, 0xe3u, 0x24u, 0x6bu, 0x08u}
};

// Independent WPP message GUID: {c02de742-6e65-3816-3326-019721b6cef9}.
static const GUID GUID_WININET_AUTODIAL_MSG = {
    0xc02de742u, 0x6e65u, 0x3816u,
    {0x33u, 0x26u, 0x01u, 0x97u, 0x21u, 0xb6u, 0xceu, 0xf9u}
};

static const uint8_t EXPECTED_MSG_GUID_BYTES[16] = {
    0x42u, 0xe7u, 0x2du, 0xc0u, 0x65u, 0x6eu, 0x16u, 0x38u,
    0x33u, 0x26u, 0x01u, 0x97u, 0x21u, 0xb6u, 0xceu, 0xf9u
};

typedef struct {
    EVENT_TRACE_PROPERTIES props;
    WCHAR logger_name[128];
} TRACE_PROPS_STORAGE;

typedef struct {
    uint16_t flags;
    uint16_t event_id;
    uint8_t opcode;
    uint32_t pid;
    uint32_t tid;
    uint8_t provider_bytes[16];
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
    if (ev->UserDataLength != 0u && ev->UserData == NULL) {
        cap->overflow++;
        return;
    }
    CAPTURED_EVENT *slot = &cap->events[cap->count++];
    memset(slot, 0, sizeof(*slot));
    slot->flags = ev->EventHeader.Flags;
    slot->event_id = ev->EventHeader.EventDescriptor.Id;
    slot->opcode = ev->EventHeader.EventDescriptor.Opcode;
    slot->pid = ev->EventHeader.ProcessId;
    slot->tid = ev->EventHeader.ThreadId;
    memcpy(slot->provider_bytes, &ev->EventHeader.ProviderId, sizeof(slot->provider_bytes));
    slot->data_len = ev->UserDataLength;
    if (ev->UserDataLength != 0u) {
        memcpy(slot->data, ev->UserData, ev->UserDataLength);
    }
}

static int verify_wpp_header(
    const CAPTURED_EVENT *ev,
    uint16_t expected_id,
    uint32_t expected_pid,
    uint32_t expected_tid
) {
    if ((ev->flags & EVENT_HEADER_FLAG_TRACE_MESSAGE) == 0u ||
        (ev->flags & EVENT_HEADER_FLAG_CLASSIC_HEADER) == 0u ||
        (ev->flags & EVENT_HEADER_FLAG_64_BIT_HEADER) == 0u) {
        return 0;
    }
    if (ev->event_id != expected_id || ev->opcode != 0u) {
        return 0;
    }
    if (memcmp(ev->provider_bytes, EXPECTED_MSG_GUID_BYTES, sizeof(EXPECTED_MSG_GUID_BYTES)) != 0) {
        return 0;
    }
    return ev->pid == expected_pid && ev->tid == expected_tid;
}

static int verify_enter_event(
    const CAPTURED_EVENT *ev,
    uint32_t expected_pid,
    uint32_t expected_tid,
    uint32_t expected_flags,
    uint64_t expected_param
) {
    if (!verify_wpp_header(ev, WPP_MSG_ID_ENTER, expected_pid, expected_tid)) {
        return 0;
    }
    if (ev->data_len != WPP_ENTER_PAYLOAD_LEN) {
        return 0;
    }
    uint32_t got_flags = 0u;
    uint64_t got_param = 0u;
    memcpy(&got_flags, ev->data, sizeof(got_flags));
    memcpy(&got_param, ev->data + sizeof(got_flags), sizeof(got_param));
    return got_flags == expected_flags && got_param == expected_param;
}

static int verify_leave_event(
    const CAPTURED_EVENT *ev,
    uint32_t expected_pid,
    uint32_t expected_tid
) {
    return verify_wpp_header(ev, WPP_MSG_ID_LEAVE, expected_pid, expected_tid) &&
           ev->data_len == 0u;
}

static ULONG configure_wpp(
    const ETW_API *etw,
    TRACEHANDLE session,
    ULONG control,
    UCHAR level,
    ULONGLONG keyword
) {
    return etw->EnableTraceEx2(
        session,
        &GUID_WININET_WPP_CONTROL,
        control,
        level,
        keyword,
        0ULL,
        UINT_MAX,
        NULL);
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

int main(void) {
    CHECK(memcmp(&GUID_WININET_AUTODIAL_MSG, EXPECTED_MSG_GUID_BYTES, sizeof(EXPECTED_MSG_GUID_BYTES)) == 0);
    CHECK(memcmp(&GUID_WININET_WPP_CONTROL, &GUID_WININET_AUTODIAL_MSG, sizeof(GUID)) != 0);

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE wininet = LoadLibraryW(L"wininet.dll");
    CHECK(k32 != NULL && adv != NULL && wininet != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(wininet));

    BIND(wininet, InternetAutodialCallback, PFN_InternetAutodialCallback);
    BIND(adv, StartTraceW, PFN_StartTraceW);
    BIND(adv, EnableTraceEx2, PFN_EnableTraceEx2);
    BIND(adv, StopTraceW, PFN_StopTraceW);
    BIND(adv, OpenTraceW, PFN_OpenTraceW);
    BIND(adv, ProcessTrace, PFN_ProcessTrace);
    BIND(adv, CloseTrace, PFN_CloseTrace);

    ETW_API etw;
    etw.StartTraceW = pStartTraceW;
    etw.EnableTraceEx2 = pEnableTraceEx2;
    etw.StopTraceW = pStopTraceW;
    etw.OpenTraceW = pOpenTraceW;
    etw.ProcessTrace = pProcessTrace;
    etw.CloseTrace = pCloseTrace;

    uint32_t pid = (uint32_t)GetCurrentProcessId();
    uint32_t tid = (uint32_t)GetCurrentThreadId();
    CHECK(pid != 0u && tid != 0u);

    TRACE_PROPS_STORAGE storage;
    TRACE_CAPTURE cap;
    TRACEHANDLE session = 0u;
    TRACEHANDLE reader = INVALID_PROCESSTRACE_HANDLE;

    // 1. Pre-enabled before provider registration: enable before the very first
    //    InternetAutodialCallback call and verify that first call emits id 19 + id 20.
    static const uint32_t FLAGS_FIRST = 0x11223344u;
    static const uint64_t PARAM_FIRST = 0xdeadbeef01234567ULL;
    WCHAR sess1[] = L"zero-autodial638-preenable";
    init_props(&storage);
    session = 0u;
    CHECK(etw.StartTraceW(&session, sess1, &storage.props) == ERROR_SUCCESS && session != 0u);
    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        WPP_LEVEL_INFO, WPP_FLAG_AUTODIAL) == ERROR_SUCCESS);

    memset(&cap, 0, sizeof(cap));
    reader = open_realtime_consumer(&etw, sess1, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    SetLastError(0x63800001u);
    pInternetAutodialCallback(FLAGS_FIRST, (void *)(uintptr_t)PARAM_FIRST);
    CHECK(GetLastError() == 0x63800001u);

    CHECK(etw.StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw.ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw.CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(cap.overflow == 0u && cap.count == 2u);
    CHECK(verify_enter_event(&cap.events[0], pid, tid, FLAGS_FIRST, PARAM_FIRST));
    CHECK(verify_leave_event(&cap.events[1], pid, tid));

    // 2. Filtering: disabled session, wrong level (< 4), wrong keyword (missing bit 8),
    //    raw enable flags 0 (keyword 0 and high-32-bit-only keyword) are all suppressed;
    //    level >= 4 with bit 8 set delivers id 19 + id 20.
    static const uint32_t FLAGS_FILTER = 0x55667788u;
    static const uint64_t PARAM_FILTER = 0xbaadf00d87654321ULL;
    WCHAR sess2[] = L"zero-autodial638-filter";
    init_props(&storage);
    session = 0u;
    CHECK(etw.StartTraceW(&session, sess2, &storage.props) == ERROR_SUCCESS && session != 0u);

    memset(&cap, 0, sizeof(cap));
    reader = open_realtime_consumer(&etw, sess2, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    // Not enabled yet -> suppressed.
    pInternetAutodialCallback(0x101u, (void *)(uintptr_t)PARAM_FILTER);

    // Wrong level (3 < 4) with right flag -> suppressed.
    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        WPP_LEVEL_LOW, WPP_FLAG_AUTODIAL) == ERROR_SUCCESS);
    pInternetAutodialCallback(0x102u, (void *)(uintptr_t)PARAM_FILTER);

    // Right level (4) with wrong keyword (bit 4 instead of bit 8) -> suppressed.
    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        WPP_LEVEL_INFO, WPP_FLAG_OTHER) == ERROR_SUCCESS);
    pInternetAutodialCallback(0x103u, (void *)(uintptr_t)PARAM_FILTER);

    // Right level (5) with zero keyword (raw enable flags == 0) -> suppressed.
    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        WPP_LEVEL_VERBOSE, 0ULL) == ERROR_SUCCESS);
    pInternetAutodialCallback(0x104u, (void *)(uintptr_t)PARAM_FILTER);

    // Right level (5) with high-32-bit-only keyword (raw enable flags == 0) -> suppressed.
    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        WPP_LEVEL_VERBOSE, WPP_FLAG_HIGH_ONLY) == ERROR_SUCCESS);
    pInternetAutodialCallback(0x105u, (void *)(uintptr_t)PARAM_FILTER);

    // Level >= 4 (5) and raw enable flags & 8 != 0 -> delivered.
    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        WPP_LEVEL_VERBOSE, WPP_FLAG_AUTODIAL | WPP_FLAG_EXTRA) == ERROR_SUCCESS);
    pInternetAutodialCallback(FLAGS_FILTER, (void *)(uintptr_t)PARAM_FILTER);

    CHECK(etw.StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw.ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw.CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(cap.overflow == 0u && cap.count == 2u);
    CHECK(verify_enter_event(&cap.events[0], pid, tid, FLAGS_FILTER, PARAM_FILTER));
    CHECK(verify_leave_event(&cap.events[1], pid, tid));

    // 3. Disable / re-enable and repeated calls within a session.
    static const uint32_t FLAGS_CALL1 = 0x99aabbccu;
    static const uint64_t PARAM_CALL1 = 0xfeedface89abcdefULL;
    static const uint32_t FLAGS_CALL2 = 0x80000001u;
    static const uint64_t PARAM_CALL2 = 0xcafebabe76543210ULL;
    static const uint32_t FLAGS_CALL3 = 0x00000000u;
    static const uint64_t PARAM_CALL3 = 0xbad0c0de13579bdfULL;
    WCHAR sess3[] = L"zero-autodial638-toggle";
    init_props(&storage);
    session = 0u;
    CHECK(etw.StartTraceW(&session, sess3, &storage.props) == ERROR_SUCCESS && session != 0u);

    memset(&cap, 0, sizeof(cap));
    reader = open_realtime_consumer(&etw, sess3, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        WPP_LEVEL_INFO, WPP_FLAG_AUTODIAL) == ERROR_SUCCESS);
    pInternetAutodialCallback(FLAGS_CALL1, (void *)(uintptr_t)PARAM_CALL1);

    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_DISABLE_PROVIDER,
                        0u, 0ULL) == ERROR_SUCCESS);
    pInternetAutodialCallback(0x201u, (void *)(uintptr_t)0xdead00000000beefULL);

    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        WPP_LEVEL_INFO, WPP_FLAG_AUTODIAL) == ERROR_SUCCESS);
    pInternetAutodialCallback(FLAGS_CALL2, (void *)(uintptr_t)PARAM_CALL2);
    pInternetAutodialCallback(FLAGS_CALL3, (void *)(uintptr_t)PARAM_CALL3);

    CHECK(configure_wpp(&etw, session, EVENT_CONTROL_CODE_DISABLE_PROVIDER,
                        0u, 0ULL) == ERROR_SUCCESS);
    pInternetAutodialCallback(0x202u, (void *)(uintptr_t)0xbad000000000f00dULL);

    CHECK(etw.StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw.ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw.CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(cap.overflow == 0u && cap.count == 6u);
    CHECK(verify_enter_event(&cap.events[0], pid, tid, FLAGS_CALL1, PARAM_CALL1));
    CHECK(verify_leave_event(&cap.events[1], pid, tid));
    CHECK(verify_enter_event(&cap.events[2], pid, tid, FLAGS_CALL2, PARAM_CALL2));
    CHECK(verify_leave_event(&cap.events[3], pid, tid));
    CHECK(verify_enter_event(&cap.events[4], pid, tid, FLAGS_CALL3, PARAM_CALL3));
    CHECK(verify_leave_event(&cap.events[5], pid, tid));

    CHECK(FreeLibrary(wininet));
    CHECK(FreeLibrary(adv));
    puts("PASS zero_autodial638");
    return 0;
}
