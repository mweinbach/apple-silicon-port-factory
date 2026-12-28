// Dynamic Win64 guest test for retail-verified rpcrt4.dll!I_RpcLogEvent
// backed by the guest Microsoft-Windows-RPC ETW provider (RpcEtwGuid)
// implemented in crates/win32-rt/src/misc/rpcrt4/wmi182.rs.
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

#define RPC_ETW_DEBUG_KEYWORD 0x4000000000000000ULL
#define MAX_CAPTURED_EVENTS   16u

typedef void (WINAPI *PFN_I_RpcLogEvent)(
    uint8_t subject,
    uint8_t verb,
    const void *subject_pointer,
    const void *object_pointer,
    uint32_t data);

// Raw 5th-argument 64-bit view to verify Win64 upper-32-bit zero-extension
// (`mov eax, dword ptr [rsp+0x28]; mov qword ptr [rsp+0x28], rax`).
typedef void (WINAPI *PFN_I_RpcLogEventRaw64)(
    uint8_t subject,
    uint8_t verb,
    const void *subject_pointer,
    const void *object_pointer,
    uint64_t raw_data);

typedef ULONG (WINAPI *PFN_StartTraceW)(PTRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef ULONG (WINAPI *PFN_EnableTraceEx2)(
    TRACEHANDLE, LPCGUID, ULONG, UCHAR, ULONGLONG, ULONGLONG, ULONG, PENABLE_TRACE_PARAMETERS);
typedef ULONG (WINAPI *PFN_FlushTraceW)(TRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef ULONG (WINAPI *PFN_StopTraceW)(TRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef TRACEHANDLE (WINAPI *PFN_OpenTraceW)(PEVENT_TRACE_LOGFILEW);
typedef ULONG (WINAPI *PFN_ProcessTrace)(PTRACEHANDLE, ULONG, LPFILETIME, LPFILETIME);
typedef ULONG (WINAPI *PFN_CloseTrace)(TRACEHANDLE);
typedef ULONG (WINAPI *PFN_EventActivityIdControl)(ULONG, LPGUID);
typedef ULONG (WINAPI *PFN_EnumerateTraceGuidsEx)(
    TRACE_QUERY_INFO_CLASS, PVOID, ULONG, PVOID, ULONG, PULONG);

// Microsoft-Windows-RPC (RpcEtwGuid): {6ad52b32-d609-4be9-ae07-ce8dae937e39}.
static const GUID GUID_RPC_ETW = {
    0x6ad52b32u, 0xd609u, 0x4be9u, {0xae, 0x07, 0xce, 0x8d, 0xae, 0x93, 0x7e, 0x39}
};

static const GUID GUID_TEST_ACTIVITY = {
    0x1820aabbu, 0x1122u, 0x3344u, {0x55, 0x66, 0x77, 0x88, 0x99, 0x00, 0xee, 0xff}
};

typedef struct {
    GUID provider;
    GUID activity;
    EVENT_DESCRIPTOR desc;
    uint16_t data_len;
    uint8_t data[32];
} CAPTURED_EVENT;

typedef struct {
    uint32_t count;
    uint32_t overflow;
    int reenter_once;
    PFN_I_RpcLogEvent log_fn;
    CAPTURED_EVENT events[MAX_CAPTURED_EVENTS];
} TRACE_CAPTURE;

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint64_t rd_u64(const uint8_t *p) {
    uint64_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void init_props(uint8_t *buf, size_t buf_sz) {
    memset(buf, 0, buf_sz);
    EVENT_TRACE_PROPERTIES *p = (EVENT_TRACE_PROPERTIES *)buf;
    p->Wnode.BufferSize = (ULONG)buf_sz;
    p->Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p->Wnode.ClientContext = 2u;
    p->BufferSize = 64u;
    p->LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p->LoggerNameOffset = sizeof(EVENT_TRACE_PROPERTIES);
}

static void WINAPI capture_cb(PEVENT_RECORD ev) {
    TRACE_CAPTURE *cap = (TRACE_CAPTURE *)ev->UserContext;
    if (!cap) return;
    if (cap->count >= MAX_CAPTURED_EVENTS || ev->UserDataLength > 32u) {
        cap->overflow++;
        return;
    }
    CAPTURED_EVENT *slot = &cap->events[cap->count++];
    slot->provider = ev->EventHeader.ProviderId;
    slot->activity = ev->EventHeader.ActivityId;
    slot->desc = ev->EventHeader.EventDescriptor;
    slot->data_len = ev->UserDataLength;
    memset(slot->data, 0, sizeof(slot->data));
    if (ev->UserDataLength != 0u && ev->UserData != NULL) {
        memcpy(slot->data, ev->UserData, ev->UserDataLength);
    }
    if (cap->reenter_once && cap->log_fn != NULL) {
        cap->reenter_once = 0;
        cap->log_fn(
            (uint8_t)'R',
            (uint8_t)'e',
            (const void *)(uintptr_t)0x1820u,
            (const void *)(uintptr_t)0x1821u,
            0x18221823u);
    }
}

static int check_general_event(
    const CAPTURED_EVENT *ev,
    const GUID *expected_activity,
    uint8_t subject,
    uint8_t verb,
    uint64_t subj_ptr,
    uint64_t obj_ptr,
    uint32_t data
) {
    if (memcmp(&ev->provider, &GUID_RPC_ETW, sizeof(GUID)) != 0) return 0;
    if (expected_activity != NULL &&
        memcmp(&ev->activity, expected_activity, sizeof(GUID)) != 0) {
        return 0;
    }
    if (ev->desc.Id != 4u || ev->desc.Version != 1u || ev->desc.Channel != 17u ||
        ev->desc.Level != 5u || ev->desc.Opcode != 0u || ev->desc.Task != 3u ||
        ev->desc.Keyword != RPC_ETW_DEBUG_KEYWORD) {
        return 0;
    }
    if (ev->data_len != 26u) return 0;
    if (ev->data[0] != subject || ev->data[1] != verb) return 0;
    if (rd_u64(ev->data + 2) != subj_ptr) return 0;
    if (rd_u64(ev->data + 10) != obj_ptr) return 0;
    if (rd_u64(ev->data + 18) != (uint64_t)data) return 0;
    return 1;
}

static int check_http_event(
    const CAPTURED_EVENT *ev,
    uint16_t expected_id,
    uint8_t expected_opcode,
    uint32_t field0,
    uint32_t field1,
    uint64_t subj_ptr,
    uint32_t data
) {
    if (memcmp(&ev->provider, &GUID_RPC_ETW, sizeof(GUID)) != 0) return 0;
    if (ev->desc.Id != expected_id || ev->desc.Version != 1u || ev->desc.Channel != 17u ||
        ev->desc.Level != 5u || ev->desc.Opcode != expected_opcode || ev->desc.Task != 3u ||
        ev->desc.Keyword != RPC_ETW_DEBUG_KEYWORD) {
        return 0;
    }
    if (ev->data_len != 24u) return 0;
    if (rd_u32(ev->data + 0) != field0) return 0;
    if (rd_u32(ev->data + 4) != field1) return 0;
    if (rd_u64(ev->data + 8) != subj_ptr) return 0;
    if (rd_u64(ev->data + 16) != (uint64_t)data) return 0;
    return 1;
}

int main(void) {
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(rpc != NULL && adv != NULL);

    BIND(rpc, I_RpcLogEvent, PFN_I_RpcLogEvent);
    PFN_I_RpcLogEventRaw64 pI_RpcLogEventRaw64 =
        (PFN_I_RpcLogEventRaw64)(void *)pI_RpcLogEvent;

    BIND(adv, StartTraceW, PFN_StartTraceW);
    BIND(adv, EnableTraceEx2, PFN_EnableTraceEx2);
    BIND(adv, FlushTraceW, PFN_FlushTraceW);
    BIND(adv, StopTraceW, PFN_StopTraceW);
    BIND(adv, OpenTraceW, PFN_OpenTraceW);
    BIND(adv, ProcessTrace, PFN_ProcessTrace);
    BIND(adv, CloseTrace, PFN_CloseTrace);
    BIND(adv, EventActivityIdControl, PFN_EventActivityIdControl);
    BIND(adv, EnumerateTraceGuidsEx, PFN_EnumerateTraceGuidsEx);

    // 1. Positive: general RPCLogEvent + Win64 5th-arg u32 zero-extension +
    //    opaque PAGE_NOACCESS / sentinel pointers + ActivityId + LastError.
    GUID prev_act;
    memset(&prev_act, 0, sizeof(prev_act));
    CHECK(pEventActivityIdControl(1u, &prev_act) == 0u);
    GUID test_act = GUID_TEST_ACTIVITY;
    CHECK(pEventActivityIdControl(2u, &test_act) == 0u);

    uint8_t props_buf[512];
    init_props(props_buf, sizeof(props_buf));
    EVENT_TRACE_PROPERTIES *props = (EVENT_TRACE_PROPERTIES *)props_buf;
    TRACEHANDLE session = 0u;
    CHECK(pStartTraceW(&session, L"zero-wmi182-general", props) == 0u && session != 0u);
    CHECK(pEnableTraceEx2(
              session,
              &GUID_RPC_ETW,
              1u,
              5u,
              RPC_ETW_DEBUG_KEYWORD,
              0ULL,
              0u,
              NULL) == 0u);

    TRACE_CAPTURE cap;
    memset(&cap, 0, sizeof(cap));
    EVENT_TRACE_LOGFILEW logfile;
    memset(&logfile, 0, sizeof(logfile));
    logfile.LoggerName = L"zero-wmi182-general";
    logfile.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.EventRecordCallback = capture_cb;
    logfile.Context = &cap;
    TRACEHANDLE reader = pOpenTraceW(&logfile);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    void *noaccess = VirtualAlloc(NULL, 0x10000u, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(noaccess != NULL);

    SetLastError(0x18205A5Au);
    pI_RpcLogEvent(
        (uint8_t)'I',
        (uint8_t)'c',
        (const void *)(uintptr_t)0x0000123456789ABCULL,
        noaccess,
        0x89ABCDEFu);
    // Poison upper 32 bits of 5th stack slot: must zero-extend to 0x0000000012345678ULL.
    pI_RpcLogEventRaw64(
        (uint8_t)'h',
        (uint8_t)'o',
        NULL,
        (const void *)(uintptr_t)~(uintptr_t)0u,
        0xDEADBEEF12345678ULL);
    pI_RpcLogEvent((uint8_t)'R', (uint8_t)'x', (const void *)(uintptr_t)1u, NULL, 0xFFFFFFFFu);
    pI_RpcLogEvent(0x00u, 0xFFu, NULL, NULL, 0x42u);
    // Subject '2' with verb != 'o', and subject != '2' with verb == 'o' stay RPCLogEvent.
    pI_RpcLogEvent(
        (uint8_t)'2',
        (uint8_t)'O',
        (const void *)(uintptr_t)0x100u,
        (const void *)(uintptr_t)0x200u,
        7u);
    pI_RpcLogEvent(
        (uint8_t)'3',
        (uint8_t)'o',
        (const void *)(uintptr_t)0x300u,
        (const void *)(uintptr_t)0x400u,
        8u);
    CHECK(GetLastError() == 0x18205A5Au);

    ULONG need = 0u;
    CHECK(pEnumerateTraceGuidsEx(
              TraceGuidQueryInfo, (PVOID)&GUID_RPC_ETW, 16u, NULL, 0u, &need) ==
          ERROR_INSUFFICIENT_BUFFER);
    CHECK(need >= 24u);

    CHECK(pStopTraceW(session, NULL, props) == 0u);
    CHECK(pProcessTrace(&reader, 1u, NULL, NULL) == 0u);
    CHECK(pCloseTrace(reader) == 0u);
    CHECK(VirtualFree(noaccess, 0u, MEM_RELEASE));
    CHECK(pEventActivityIdControl(2u, &prev_act) == 0u);

    CHECK(cap.overflow == 0u && cap.count == 6u);
    CHECK(check_general_event(
        &cap.events[0], &GUID_TEST_ACTIVITY, (uint8_t)'I', (uint8_t)'c',
        0x0000123456789ABCULL, (uint64_t)(uintptr_t)noaccess, 0x89ABCDEFu));
    CHECK(check_general_event(
        &cap.events[1], &GUID_TEST_ACTIVITY, (uint8_t)'h', (uint8_t)'o',
        0ULL, (uint64_t)(uintptr_t)~(uintptr_t)0u, 0x12345678u));
    CHECK(check_general_event(
        &cap.events[2], &GUID_TEST_ACTIVITY, (uint8_t)'R', (uint8_t)'x',
        1ULL, 0ULL, 0xFFFFFFFFu));
    CHECK(check_general_event(
        &cap.events[3], &GUID_TEST_ACTIVITY, 0x00u, 0xFFu, 0ULL, 0ULL, 0x42u));
    CHECK(check_general_event(
        &cap.events[4], &GUID_TEST_ACTIVITY, (uint8_t)'2', (uint8_t)'O', 0x100ULL, 0x200ULL, 7u));
    CHECK(check_general_event(
        &cap.events[5], &GUID_TEST_ACTIVITY, (uint8_t)'3', (uint8_t)'o', 0x300ULL, 0x400ULL, 8u));

    // 2. Positive: RPC-over-HTTP ('2', 'o') Start/Stop routing & field packing.
    init_props(props_buf, sizeof(props_buf));
    session = 0u;
    CHECK(pStartTraceW(&session, L"zero-wmi182-http", props) == 0u && session != 0u);
    CHECK(pEnableTraceEx2(
              session, &GUID_RPC_ETW, 1u, 5u, RPC_ETW_DEBUG_KEYWORD, 0ULL, 0u, NULL) == 0u);

    memset(&cap, 0, sizeof(cap));
    memset(&logfile, 0, sizeof(logfile));
    logfile.LoggerName = L"zero-wmi182-http";
    logfile.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.EventRecordCallback = capture_cb;
    logfile.Context = &cap;
    reader = pOpenTraceW(&logfile);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    SetLastError(0x00182022u);
    pI_RpcLogEvent((uint8_t)'2', (uint8_t)'o', (const void *)(uintptr_t)0x1111u, NULL, 0x10u);
    pI_RpcLogEvent(
        (uint8_t)'2', (uint8_t)'o', (const void *)(uintptr_t)0x2222u,
        (const void *)(uintptr_t)0x00801234u, 0x20u);
    pI_RpcLogEvent(
        (uint8_t)'2', (uint8_t)'o', (const void *)(uintptr_t)0x3333u,
        (const void *)(uintptr_t)0x00FFFFFFu, 0x30u);
    pI_RpcLogEvent(
        (uint8_t)'2', (uint8_t)'o', (const void *)(uintptr_t)0x4444u,
        (const void *)(uintptr_t)0x01000000u, 0x40u);
    pI_RpcLogEventRaw64(
        (uint8_t)'2', (uint8_t)'o', (const void *)(uintptr_t)0x5555666677778888ULL,
        (const void *)(uintptr_t)0x8000000000ABCDEFULL, 0xCAFEBABE01020304ULL);
    CHECK(GetLastError() == 0x00182022u);

    CHECK(pStopTraceW(session, NULL, props) == 0u);
    CHECK(pProcessTrace(&reader, 1u, NULL, NULL) == 0u);
    CHECK(pCloseTrace(reader) == 0u);

    CHECK(cap.overflow == 0u && cap.count == 5u);
    CHECK(check_http_event(&cap.events[0], 13u, 2u, 0x0000u, 0x00u, 0x1111ULL, 0x10u));
    CHECK(check_http_event(&cap.events[1], 13u, 2u, 0x1234u, 0x80u, 0x2222ULL, 0x20u));
    CHECK(check_http_event(&cap.events[2], 13u, 2u, 0xFFFFu, 0xFFu, 0x3333ULL, 0x30u));
    CHECK(check_http_event(&cap.events[3], 12u, 1u, 0x0000u, 0x00u, 0x4444ULL, 0x40u));
    CHECK(check_http_event(
        &cap.events[4], 12u, 1u, 0xCDEFu, 0xABu, 0x5555666677778888ULL, 0x01020304u));

    // 3. Negative: EtwEventSubjectFilter suppresses 'H', 'b', 'B', 'r'.
    init_props(props_buf, sizeof(props_buf));
    session = 0u;
    CHECK(pStartTraceW(&session, L"zero-wmi182-filter", props) == 0u && session != 0u);
    CHECK(pEnableTraceEx2(session, &GUID_RPC_ETW, 1u, 5u, ~0ULL, 0ULL, 0u, NULL) == 0u);

    memset(&cap, 0, sizeof(cap));
    memset(&logfile, 0, sizeof(logfile));
    logfile.LoggerName = L"zero-wmi182-filter";
    logfile.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.EventRecordCallback = capture_cb;
    logfile.Context = &cap;
    reader = pOpenTraceW(&logfile);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    const uint8_t filtered[4] = { (uint8_t)'H', (uint8_t)'b', (uint8_t)'B', (uint8_t)'r' };
    SetLastError(0x77771820u);
    for (size_t i = 0; i < 4u; ++i) {
        pI_RpcLogEvent(
            filtered[i], (uint8_t)'a', (const void *)(uintptr_t)0x10u,
            (const void *)(uintptr_t)0x20u, 1u);
        pI_RpcLogEvent(
            filtered[i], (uint8_t)'o', (const void *)(uintptr_t)0x30u,
            (const void *)(uintptr_t)0x01000040u, 2u);
    }
    pI_RpcLogEvent(
        (uint8_t)'Z', (uint8_t)'z', (const void *)(uintptr_t)0x99u,
        (const void *)(uintptr_t)0x88u, 0x77u);
    CHECK(GetLastError() == 0x77771820u);

    CHECK(pStopTraceW(session, NULL, props) == 0u);
    CHECK(pProcessTrace(&reader, 1u, NULL, NULL) == 0u);
    CHECK(pCloseTrace(reader) == 0u);

    CHECK(cap.overflow == 0u && cap.count == 1u);
    CHECK(check_general_event(
        &cap.events[0], NULL, (uint8_t)'Z', (uint8_t)'z', 0x99ULL, 0x88ULL, 0x77u));

    // 4. Negative: active-listener gating, level < 5, keyword mismatch, and disable.
    init_props(props_buf, sizeof(props_buf));
    session = 0u;
    CHECK(pStartTraceW(&session, L"zero-wmi182-gate", props) == 0u && session != 0u);

    pI_RpcLogEvent((uint8_t)'C', (uint8_t)'s', NULL, NULL, 1u);
    pI_RpcLogEvent((uint8_t)'2', (uint8_t)'o', NULL, (const void *)(uintptr_t)0x01000001u, 2u);
    CHECK(pFlushTraceW(session, NULL, props) == 0u);
    CHECK(props->BuffersWritten == 0u);

    // Level 4 (INFORMATION < 5 VERBOSE) suppresses emission.
    CHECK(pEnableTraceEx2(session, &GUID_RPC_ETW, 1u, 4u, ~0ULL, 0ULL, 0u, NULL) == 0u);
    pI_RpcLogEvent((uint8_t)'C', (uint8_t)'s', NULL, NULL, 3u);
    pI_RpcLogEvent((uint8_t)'2', (uint8_t)'o', NULL, NULL, 4u);
    CHECK(pFlushTraceW(session, NULL, props) == 0u);
    CHECK(props->BuffersWritten == 0u);

    // Wrong match_any keyword bit suppresses emission.
    CHECK(pEnableTraceEx2(
              session, &GUID_RPC_ETW, 1u, 5u, 0x8000000000000000ULL, 0ULL, 0u, NULL) == 0u);
    pI_RpcLogEvent((uint8_t)'C', (uint8_t)'s', NULL, NULL, 5u);
    CHECK(pFlushTraceW(session, NULL, props) == 0u);
    CHECK(props->BuffersWritten == 0u);

    // Unmet match_all keyword bit suppresses emission.
    CHECK(pEnableTraceEx2(
              session, &GUID_RPC_ETW, 1u, 5u, RPC_ETW_DEBUG_KEYWORD,
              RPC_ETW_DEBUG_KEYWORD | 1ULL, 0u, NULL) == 0u);
    pI_RpcLogEvent((uint8_t)'C', (uint8_t)'s', NULL, NULL, 6u);
    CHECK(pFlushTraceW(session, NULL, props) == 0u);
    CHECK(props->BuffersWritten == 0u);

    // Wildcard (level=0, match_any=0) enables, then disable stops emission.
    CHECK(pEnableTraceEx2(session, &GUID_RPC_ETW, 1u, 0u, 0ULL, 0ULL, 0u, NULL) == 0u);
    pI_RpcLogEvent((uint8_t)'C', (uint8_t)'s', NULL, NULL, 7u);
    CHECK(pFlushTraceW(session, NULL, props) == 0u);
    CHECK(props->BuffersWritten == 1u);

    CHECK(pEnableTraceEx2(session, &GUID_RPC_ETW, 0u, 0u, 0ULL, 0ULL, 0u, NULL) == 0u);
    pI_RpcLogEvent((uint8_t)'C', (uint8_t)'s', NULL, NULL, 8u);
    CHECK(pFlushTraceW(session, NULL, props) == 0u);
    CHECK(props->BuffersWritten == 1u);
    CHECK(pStopTraceW(session, NULL, props) == 0u);

    // 5. Positive: re-entrant I_RpcLogEvent from ProcessTrace callback does not deadlock.
    uint8_t props1_buf[512];
    uint8_t props2_buf[512];
    init_props(props1_buf, sizeof(props1_buf));
    init_props(props2_buf, sizeof(props2_buf));
    EVENT_TRACE_PROPERTIES *props1 = (EVENT_TRACE_PROPERTIES *)props1_buf;
    EVENT_TRACE_PROPERTIES *props2 = (EVENT_TRACE_PROPERTIES *)props2_buf;
    TRACEHANDLE sess1 = 0u;
    TRACEHANDLE sess2 = 0u;
    CHECK(pStartTraceW(&sess1, L"zero-wmi182-reenter-1", props1) == 0u);
    CHECK(pEnableTraceEx2(
              sess1, &GUID_RPC_ETW, 1u, 5u, RPC_ETW_DEBUG_KEYWORD, 0ULL, 0u, NULL) == 0u);

    TRACE_CAPTURE cap1;
    TRACE_CAPTURE cap2;
    memset(&cap1, 0, sizeof(cap1));
    memset(&cap2, 0, sizeof(cap2));
    cap1.reenter_once = 1;
    cap1.log_fn = pI_RpcLogEvent;

    EVENT_TRACE_LOGFILEW lf1;
    EVENT_TRACE_LOGFILEW lf2;
    memset(&lf1, 0, sizeof(lf1));
    memset(&lf2, 0, sizeof(lf2));
    lf1.LoggerName = L"zero-wmi182-reenter-1";
    lf1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    lf1.EventRecordCallback = capture_cb;
    lf1.Context = &cap1;
    TRACEHANDLE r1 = pOpenTraceW(&lf1);
    CHECK(r1 != INVALID_PROCESSTRACE_HANDLE);

    pI_RpcLogEvent(
        (uint8_t)'P', (uint8_t)'1', (const void *)(uintptr_t)0x1001u,
        (const void *)(uintptr_t)0x1002u, 0x1003u);

    CHECK(pStartTraceW(&sess2, L"zero-wmi182-reenter-2", props2) == 0u);
    CHECK(pEnableTraceEx2(
              sess2, &GUID_RPC_ETW, 1u, 5u, RPC_ETW_DEBUG_KEYWORD, 0ULL, 0u, NULL) == 0u);
    lf2.LoggerName = L"zero-wmi182-reenter-2";
    lf2.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    lf2.EventRecordCallback = capture_cb;
    lf2.Context = &cap2;
    TRACEHANDLE r2 = pOpenTraceW(&lf2);
    CHECK(r2 != INVALID_PROCESSTRACE_HANDLE);

    CHECK(pStopTraceW(sess1, NULL, props1) == 0u);
    CHECK(pProcessTrace(&r1, 1u, NULL, NULL) == 0u);
    CHECK(pCloseTrace(r1) == 0u);

    CHECK(pStopTraceW(sess2, NULL, props2) == 0u);
    CHECK(pProcessTrace(&r2, 1u, NULL, NULL) == 0u);
    CHECK(pCloseTrace(r2) == 0u);

    CHECK(cap1.overflow == 0u && cap1.count == 1u);
    CHECK(check_general_event(
        &cap1.events[0], NULL, (uint8_t)'P', (uint8_t)'1', 0x1001ULL, 0x1002ULL, 0x1003u));
    CHECK(cap2.overflow == 0u && cap2.count == 1u);
    CHECK(check_general_event(
        &cap2.events[0], NULL, (uint8_t)'R', (uint8_t)'e', 0x1820ULL, 0x1821ULL, 0x18221823u));

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(rpc));
    puts("PASS zero_wmi182");
    return 0;
}
