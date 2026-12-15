// Dynamic Win64 guest test for retail-verified combase!UpdateProcessTracing
// (guest current PID only, no external RPC or foreign PID control).
//
// Retail AMD64 combase.dll 10.0.22621.317 evidence:
// - RVA 0x1c0fc0: UpdateProcessTracing(ULONG pid, BOOL enabled)
// - RVA 0xfdd60:  _ControlTracing -> writes gfEnableTracing, returns S_OK
// - RVA 0x185ecf: _CoInitializeEx re-init trace site (double-gated on
//                 gfEnableTracing != 0 && (WPP_GLOBAL_Control->Flags & 0x8)),
//                 TraceLevel 3 -> WPP message id 0xd, prefix "(%S):(%S):(%d) "
//                 + "Not the first call in thread. Flags:%d TLS->Flags %d %!HRESULT!"
//                 (file "onecore\\com\\combase\\class\\compobj.cxx",
//                 func "_CoInitializeEx", line 0xe76 = 3702, %!HRESULT! -> %#x)
// - RVA 0x152ea4: WPP_SF_S -> EtwTraceMessage with message GUID
//                 WPP_84f1380310ea3d015412c78a33c6777b_Traceguids
//                 ({84f13803-10ea-3d01-5412-c78a33c6777b}) and NUL-terminated
//                 UTF-16LE byte count (wcslen(s) + 1) * 2.
// - Classic WPP control GUID WPP_ThisDir_CTLGUID_OLE32 (RVA 0x2e5ec8):
//   {bda92ae8-9f11-4d49-ba1d-a4c2abca692e}.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <evntprov.h>
#include <evntrace.h>
#include <evntcons.h>
#include <stddef.h>

#define MAX_CAPTURED_EVENTS 8u
#define MAX_PAYLOAD_BYTES   512u
#define WPP_FLAG_LEVEL3     0x8u
#define WPP_FLAG_OTHER      0x4u
#define WPP_MSG_ID_LEVEL3   0xdu

typedef HRESULT (WINAPI *PFN_UpdateProcessTracing)(ULONG pid, BOOL enabled);

// WPP_ThisDir_CTLGUID_OLE32: {bda92ae8-9f11-4d49-ba1d-a4c2abca692e}.
static const GUID GUID_COMBASE_WPP_CONTROL = {
    0xbda92ae8u, 0x9f11u, 0x4d49u,
    {0xba, 0x1d, 0xa4, 0xc2, 0xab, 0xca, 0x69, 0x2e}
};

// WPP_84f1380310ea3d015412c78a33c6777b_Traceguids (combase.dll 22621.317 RVA 0x2ccee8).
static const GUID GUID_COMBASE_WPP_MSG = {
    0x84f13803u, 0x10eau, 0x3d01u,
    {0x54, 0x12, 0xc7, 0x8a, 0x33, 0xc6, 0x77, 0x7b}
};

static const uint8_t EXPECTED_MSG_GUID_BYTES[16] = {
    0x03u, 0x38u, 0xf1u, 0x84u, 0xeau, 0x10u, 0x01u, 0x3du,
    0x54u, 0x12u, 0xc7u, 0x8au, 0x33u, 0xc6u, 0x77u, 0x7bu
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
    CAPTURED_EVENT *slot = &cap->events[cap->count++];
    memset(slot, 0, sizeof(*slot));
    slot->flags = ev->EventHeader.Flags;
    slot->event_id = ev->EventHeader.EventDescriptor.Id;
    slot->opcode = ev->EventHeader.EventDescriptor.Opcode;
    slot->pid = ev->EventHeader.ProcessId;
    slot->tid = ev->EventHeader.ThreadId;
    memcpy(slot->provider_bytes, &ev->EventHeader.ProviderId, sizeof(slot->provider_bytes));
    slot->data_len = ev->UserDataLength;
    if (ev->UserDataLength != 0u && ev->UserData != NULL) {
        memcpy(slot->data, ev->UserData, ev->UserDataLength);
    }
}

static int parse_u32_dec(const WCHAR **p, uint32_t *out) {
    const WCHAR *s = *p;
    if (*s < L'0' || *s > L'9') {
        return 0;
    }
    uint64_t val = 0u;
    while (*s >= L'0' && *s <= L'9') {
        val = val * 10u + (uint64_t)(*s - L'0');
        if (val > 0xffffffffULL) {
            return 0;
        }
        s++;
    }
    *p = s;
    *out = (uint32_t)val;
    return 1;
}

static int verify_reinit_event(
    const CAPTURED_EVENT *ev,
    uint32_t expected_pid,
    uint32_t expected_tid,
    uint32_t expected_coinit,
    uint32_t required_tls_bit,
    uint32_t allowed_tls_mask
) {
    if ((ev->flags & EVENT_HEADER_FLAG_TRACE_MESSAGE) == 0u ||
        (ev->flags & EVENT_HEADER_FLAG_CLASSIC_HEADER) == 0u ||
        (ev->flags & EVENT_HEADER_FLAG_64_BIT_HEADER) == 0u) {
        return 0;
    }
    if (ev->event_id != WPP_MSG_ID_LEVEL3 || ev->opcode != 0u) {
        return 0;
    }
    if (memcmp(ev->provider_bytes, EXPECTED_MSG_GUID_BYTES, sizeof(EXPECTED_MSG_GUID_BYTES)) != 0) {
        return 0;
    }
    if (ev->pid != expected_pid || ev->tid != expected_tid) {
        return 0;
    }
    if (ev->data_len < 2u || (ev->data_len & 1u) != 0u || ev->data_len > MAX_PAYLOAD_BYTES) {
        return 0;
    }
    WCHAR wbuf[MAX_PAYLOAD_BYTES / 2u];
    memset(wbuf, 0, sizeof(wbuf));
    memcpy(wbuf, ev->data, ev->data_len);
    size_t nchars = (size_t)(ev->data_len / 2u);
    if (wbuf[nchars - 1u] != L'\0' || wcslen(wbuf) != nchars - 1u) {
        return 0;
    }

    static const WCHAR PREFIX[] =
        L"(onecore\\com\\combase\\class\\compobj.cxx):(_CoInitializeEx):(3702) "
        L"Not the first call in thread. Flags:";
    static const WCHAR MIDDLE[] = L" TLS->Flags ";
    static const WCHAR SUFFIX[] = L" 0x1";

    size_t prefix_len = wcslen(PREFIX);
    size_t middle_len = wcslen(MIDDLE);
    if (wcsncmp(wbuf, PREFIX, prefix_len) != 0) {
        return 0;
    }
    const WCHAR *cur = wbuf + prefix_len;
    uint32_t coinit = 0u;
    if (!parse_u32_dec(&cur, &coinit) || coinit != expected_coinit) {
        return 0;
    }
    if (wcsncmp(cur, MIDDLE, middle_len) != 0) {
        return 0;
    }
    cur += middle_len;
    uint32_t tls_flags = 0u;
    if (!parse_u32_dec(&cur, &tls_flags)) {
        return 0;
    }
    if ((tls_flags & required_tls_bit) != required_tls_bit ||
        (tls_flags & ~allowed_tls_mask) != 0u) {
        return 0;
    }
    return wcscmp(cur, SUFFIX) == 0;
}

// EnableTrace returns before the control callback runs. Wait for the WPP
// provider to apply each change before issuing the next COM call.
static ULONG configure_wpp(TRACEHANDLE session, ULONG enable, ULONG flags) {
    return EnableTraceEx2(session, &GUID_COMBASE_WPP_CONTROL, enable,
                          enable ? 3 : 0, flags, 0, 30000, NULL);
}

static TRACEHANDLE open_realtime_consumer(WCHAR *logger_name, TRACE_CAPTURE *cap) {
    EVENT_TRACE_LOGFILEW logfile;
    memset(&logfile, 0, sizeof(logfile));
    logfile.LoggerName = logger_name;
    logfile.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.EventRecordCallback = capture_cb;
    logfile.Context = cap;
    return OpenTraceW(&logfile);
}

int main(void) {
    CHECK(memcmp(&GUID_COMBASE_WPP_MSG, EXPECTED_MSG_GUID_BYTES, sizeof(EXPECTED_MSG_GUID_BYTES)) == 0);

    HMODULE combase = LoadLibraryW(L"combase.dll");
    CHECK(combase != NULL);
    PFN_UpdateProcessTracing pUpdateProcessTracing =
        (PFN_UpdateProcessTracing)(void *)GetProcAddress(combase, "UpdateProcessTracing");
    CHECK(pUpdateProcessTracing != NULL);

    ULONG pid = GetCurrentProcessId();
    ULONG tid = GetCurrentThreadId();
    ULONG foreign_pid = (pid == 0xffffffffu) ? (pid - 1u) : (pid + 1u);
    CHECK(pid != 0u && foreign_pid != pid);

    // Establish STA apartment on this thread; subsequent CoInitializeEx calls return S_FALSE
    // and hit the retail re-init trace site (RVA 0x185ecf).
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    int init_count = 1;

    TRACE_PROPS_STORAGE storage;
    TRACE_CAPTURE cap;
    TRACEHANDLE session = 0u;
    TRACEHANDLE reader = INVALID_PROCESSTRACE_HANDLE;

    // 1. Suppressed: WPP session enabled with flags bit 8, but process gate is still OFF.
    //    Failed foreign PID calls must return failure HRESULTs and must not flip local gate.
    WCHAR sess1[] = L"zero-trace522-suppressed";
    init_props(&storage);
    session = 0u;
    CHECK(StartTraceW(&session, sess1, &storage.props) == ERROR_SUCCESS && session != 0u);
    CHECK(configure_wpp(session, TRUE, WPP_FLAG_LEVEL3) == ERROR_SUCCESS);

    memset(&cap, 0, sizeof(cap));
    reader = open_realtime_consumer(sess1, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    init_count++;

    CHECK(FAILED(pUpdateProcessTracing(foreign_pid, TRUE)));
    CHECK(FAILED(pUpdateProcessTracing(0u, TRUE)));

    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    init_count++;

    CHECK(StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(cap.overflow == 0u && cap.count == 0u);

    // 2. Double-gating transition: suppressed (no WPP / wrong flag) -> delivered (both gates ON)
    //    -> suppressed (UpdateProcessTracing(pid, FALSE)). Foreign PID FALSE must fail without
    //    disabling local tracing.
    WCHAR sess2[] = L"zero-trace522-toggle";
    init_props(&storage);
    session = 0u;
    CHECK(StartTraceW(&session, sess2, &storage.props) == ERROR_SUCCESS && session != 0u);

    memset(&cap, 0, sizeof(cap));
    reader = open_realtime_consumer(sess2, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    CHECK(pUpdateProcessTracing(pid, TRUE) == S_OK);
    CHECK(FAILED(pUpdateProcessTracing(foreign_pid, FALSE)));
    CHECK(FAILED(pUpdateProcessTracing(0u, FALSE)));

    // WPP not enabled yet -> suppressed.
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    init_count++;

    // WPP enabled without bit 8 -> suppressed.
    CHECK(configure_wpp(session, TRUE, WPP_FLAG_OTHER) == ERROR_SUCCESS);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    init_count++;

    // WPP enabled with bit 8 while process gate is ON -> delivered.
    CHECK(configure_wpp(session, TRUE, WPP_FLAG_LEVEL3) == ERROR_SUCCESS);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    init_count++;

    // Process gate turned OFF while WPP remains ON -> suppressed.
    CHECK(pUpdateProcessTracing(pid, FALSE) == S_OK);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    init_count++;

    CHECK(StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(cap.overflow == 0u && cap.count == 1u);
    CHECK(verify_reinit_event(&cap.events[0], pid, tid, COINIT_APARTMENTTHREADED, 0x80u, 0x81u));

    // 3. WPP disable gate: both gates ON (delivered) -> EnableTrace(FALSE) (suppressed).
    WCHAR sess3[] = L"zero-trace522-wpp-off";
    init_props(&storage);
    session = 0u;
    CHECK(StartTraceW(&session, sess3, &storage.props) == ERROR_SUCCESS && session != 0u);

    memset(&cap, 0, sizeof(cap));
    reader = open_realtime_consumer(sess3, &cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    CHECK(pUpdateProcessTracing(pid, TRUE) == S_OK);
    CHECK(configure_wpp(session, TRUE, WPP_FLAG_LEVEL3) == ERROR_SUCCESS);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    init_count++;

    CHECK(configure_wpp(session, FALSE, 0) == ERROR_SUCCESS);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_FALSE);
    init_count++;

    CHECK(pUpdateProcessTracing(pid, FALSE) == S_OK);
    CHECK(StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(cap.overflow == 0u && cap.count == 1u);
    CHECK(verify_reinit_event(&cap.events[0], pid, tid, COINIT_APARTMENTTHREADED, 0x80u, 0x81u));

    while (init_count-- > 0) {
        CoUninitialize();
    }
    CHECK(FreeLibrary(combase));
    puts("PASS zero_trace522");
    return 0;
}
