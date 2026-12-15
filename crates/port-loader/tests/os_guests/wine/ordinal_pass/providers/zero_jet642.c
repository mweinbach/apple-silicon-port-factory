// Dynamic Win64 guest test for retail-verified vssapi.dll CVssJetWriter::On*
// virtual hooks and process-local classic ETW trace delivery (vsstrace):
// - Provider GUID: {9138500e-3648-4edb-aa4c-859e9f7b7c38}
// - Event class GUID: {77d8f687-8130-4a14-b8a6-3b922e05b99c}, level 160 (0xa0),
//   class Type 0, Version 0, module 4 (flag bit 0x10).
// - Active only while at least one successful regular CVssWriter::Initialize
//   is alive; emits ordered ENTER/EXIT classic events with packed UTF-16Z/DWORD
//   payloads.
// - Strictly process-local ETW; no host VSS service calls, no extra link libs.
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

#define BIND_RAW(mod, var, sym, type) \
    type var = (type)(void *)GetProcAddress((mod), (sym)); \
    CHECK((var) != NULL)

#ifndef EVENT_CONTROL_CODE_DISABLE_PROVIDER
#define EVENT_CONTROL_CODE_DISABLE_PROVIDER 0u
#endif
#ifndef EVENT_CONTROL_CODE_ENABLE_PROVIDER
#define EVENT_CONTROL_CODE_ENABLE_PROVIDER 1u
#endif

#define MAX_CAPTURED_EVENTS          64u
#define MAX_PAYLOAD_BYTES            512u
#define VSS_TRACE_LEVEL              0xa0u
#define VSS_TRACE_LEVEL_LOW          0x9fu
#define VSS_TRACE_LEVEL_HIGH         0xffu
#define VSS_TRACE_FLAG_WRITER        0x10ULL
#define VSS_TRACE_FLAG_WRONG         0x08ULL
#define VSS_TRACE_FLAG_EXTRA         0x20ULL
#define VSS_TRACE_FLAG_HIGH_ONLY     0x0000001000000000ULL
#define VSS_TRACE_MODULE_WRITER      4u

#define VSS_UT_USERDATA              3u
#define VSS_ST_OTHER                 3u
#define VSS_APP_FRONT_END            3u
#define VSS_AWS_NO_ALTERNATE_WRITER  1u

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

typedef void *(WINAPI *PFN_VssWriterCtor)(void *writer);
typedef void (WINAPI *PFN_VssWriterDtor)(void *writer);
typedef HRESULT (WINAPI *PFN_VssWriterInit)(
    void *writer,
    GUID idWriter,
    LPCWSTR wszWriterName,
    DWORD ut,
    DWORD st,
    DWORD nLevel,
    DWORD dwTimeoutFreeze,
    DWORD aws,
    BYTE bIOThrottlingOnly,
    LPCWSTR wszWriterInstanceName);

typedef void (WINAPI *PFN_JetVoid)(void *this_);
typedef BYTE (WINAPI *PFN_JetBool0)(void *this_);
typedef BYTE (WINAPI *PFN_JetBool1)(void *this_, void *obj);
typedef BYTE (WINAPI *PFN_JetBool1Flag)(void *this_, BYTE succeeded);
typedef BYTE (WINAPI *PFN_JetBool2Flag)(void *this_, void *components, BYTE succeeded);

// VssTracingProviderGuid: {9138500e-3648-4edb-aa4c-859e9f7b7c38}.
static const GUID GUID_VSS_TRACE_PROVIDER = {
    0x9138500eu, 0x3648u, 0x4edbu,
    {0xaau, 0x4cu, 0x85u, 0x9eu, 0x9fu, 0x7bu, 0x7cu, 0x38u}
};

// VssTracingEventGuid: {77d8f687-8130-4a14-b8a6-3b922e05b99c}.
static const GUID GUID_VSS_TRACE_EVENT = {
    0x77d8f687u, 0x8130u, 0x4a14u,
    {0xb8u, 0xa6u, 0x3bu, 0x92u, 0x2eu, 0x05u, 0xb9u, 0x9cu}
};

static const uint8_t EXPECTED_EVENT_GUID_BYTES[16] = {
    0x87u, 0xf6u, 0xd8u, 0x77u, 0x30u, 0x81u, 0x14u, 0x4au,
    0xb8u, 0xa6u, 0x3bu, 0x92u, 0x2eu, 0x05u, 0xb9u, 0x9cu
};

typedef struct {
    EVENT_TRACE_PROPERTIES props;
    WCHAR logger_name[128];
} TRACE_PROPS_STORAGE;

typedef struct {
    uint16_t flags;
    uint16_t event_id;
    uint8_t version;
    uint8_t level;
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

static TRACE_CAPTURE g_cap;

typedef struct {
    uint32_t line;
    const WCHAR *func_name;
} EXPECTED_HOOK;

static const EXPECTED_HOOK EXPECTED_HOOKS[18] = {
    {188u, L"CVssJetWriter::OnIdentify"},
    {196u, L"CVssJetWriter::OnPrepareBackupBegin"},
    {205u, L"CVssJetWriter::OnPrepareBackupEnd"},
    {211u, L"CVssJetWriter::OnPrepareSnapshotBegin"},
    {218u, L"CVssJetWriter::OnPrepareSnapshotEnd"},
    {224u, L"CVssJetWriter::OnFreezeBegin"},
    {231u, L"CVssJetWriter::OnFreezeEnd"},
    {237u, L"CVssJetWriter::OnThawBegin"},
    {244u, L"CVssJetWriter::OnThawEnd"},
    {252u, L"CVssJetWriter::OnPostSnapshot"},
    {259u, L"CVssJetWriter::OnAbortBegin"},
    {264u, L"CVssJetWriter::OnAbortEnd"},
    {271u, L"CVssJetWriter::OnBackupCompleteBegin"},
    {281u, L"CVssJetWriter::OnBackupCompleteEnd"},
    {289u, L"CVssJetWriter::OnPreRestoreBegin"},
    {299u, L"CVssJetWriter::OnPreRestoreEnd"},
    {308u, L"CVssJetWriter::OnPostRestoreBegin"},
    {318u, L"CVssJetWriter::OnPostRestoreEnd"},
};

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
    slot->version = ev->EventHeader.EventDescriptor.Version;
    slot->level = ev->EventHeader.EventDescriptor.Level;
    slot->opcode = ev->EventHeader.EventDescriptor.Opcode;
    slot->pid = ev->EventHeader.ProcessId;
    slot->tid = ev->EventHeader.ThreadId;
    memcpy(slot->provider_bytes, &ev->EventHeader.ProviderId, sizeof(slot->provider_bytes));
    slot->data_len = ev->UserDataLength;
    if (ev->UserDataLength != 0u) {
        memcpy(slot->data, ev->UserData, ev->UserDataLength);
    }
}

static int read_utf16z(
    const uint8_t *buf,
    size_t len,
    size_t *pos,
    WCHAR *out,
    size_t out_cap
) {
    size_t n = 0u;
    while (*pos + 2u <= len) {
        uint16_t ch = 0u;
        memcpy(&ch, buf + *pos, sizeof(ch));
        *pos += 2u;
        if (n >= out_cap) {
            return 0;
        }
        out[n++] = (WCHAR)ch;
        if (ch == 0u) {
            return 1;
        }
    }
    return 0;
}

static int read_u32(const uint8_t *buf, size_t len, size_t *pos, uint32_t *out) {
    if (*pos + sizeof(uint32_t) > len) {
        return 0;
    }
    memcpy(out, buf + *pos, sizeof(uint32_t));
    *pos += sizeof(uint32_t);
    return 1;
}

static int parse_dec_fixed(const WCHAR *p, size_t n, uint32_t *out) {
    uint32_t v = 0u;
    for (size_t i = 0u; i < n; ++i) {
        if (p[i] < L'0' || p[i] > L'9') {
            return 0;
        }
        v = v * 10u + (uint32_t)(p[i] - L'0');
    }
    *out = v;
    return 1;
}

static void format_alt_hex_u32(uint32_t val, WCHAR *out) {
    static const WCHAR HEX[] = L"0123456789abcdef";
    if (val == 0u) {
        out[0] = L'0';
        out[1] = L'\0';
        return;
    }
    out[0] = L'0';
    out[1] = L'x';
    WCHAR rev[8];
    size_t n = 0u;
    while (val != 0u) {
        rev[n++] = HEX[val & 0xfu];
        val >>= 4;
    }
    for (size_t i = 0u; i < n; ++i) {
        out[2u + i] = rev[n - 1u - i];
    }
    out[2u + n] = L'\0';
}

static int verify_exit_msg(const WCHAR *msg) {
    static const WCHAR PREFIX[] = L"Time spent: ";
    static const WCHAR MID[] = L"; total: ";
    if (wcsncmp(msg, PREFIX, 12u) != 0) {
        return 0;
    }
    const WCHAR *p = msg + 12u;
    uint32_t hh = 0u, mm = 0u, ss = 0u, ms = 0u;
    if (!parse_dec_fixed(p, 2u, &hh) || p[2] != L':' ||
        !parse_dec_fixed(p + 3u, 2u, &mm) || p[5] != L':' ||
        !parse_dec_fixed(p + 6u, 2u, &ss) || p[8] != L'-' ||
        !parse_dec_fixed(p + 9u, 4u, &ms)) {
        return 0;
    }
    if (hh >= 60u || mm >= 60u || ss >= 60u || ms >= 1000u) {
        return 0;
    }
    p += 13u;
    if (wcsncmp(p, MID, 9u) != 0) {
        return 0;
    }
    p += 9u;
    uint32_t total = ((hh * 60u + mm) * 60u + ss) * 1000u + ms;
    WCHAR hexbuf[16];
    format_alt_hex_u32(total, hexbuf);
    size_t hlen = wcslen(hexbuf);
    if (wcsncmp(p, hexbuf, hlen) != 0) {
        return 0;
    }
    p += hlen;
    return wcscmp(p, L"; HRESULT: 0") == 0;
}

static int verify_jet_event(
    const CAPTURED_EVENT *ev,
    uint32_t expected_pid,
    uint32_t expected_tid,
    uint32_t expected_line,
    const WCHAR *expected_func,
    int is_exit
) {
    if ((ev->flags & EVENT_HEADER_FLAG_CLASSIC_HEADER) == 0u ||
        (ev->flags & EVENT_HEADER_FLAG_64_BIT_HEADER) == 0u ||
        (ev->flags & EVENT_HEADER_FLAG_TRACE_MESSAGE) != 0u) {
        return 0;
    }
    if (ev->event_id != 0u || ev->version != 0u ||
        ev->level != VSS_TRACE_LEVEL || ev->opcode != 0u) {
        return 0;
    }
    if (memcmp(ev->provider_bytes, EXPECTED_EVENT_GUID_BYTES, sizeof(EXPECTED_EVENT_GUID_BYTES)) != 0) {
        return 0;
    }
    if (ev->pid != expected_pid || ev->tid != expected_tid) {
        return 0;
    }

    size_t pos = 0u;
    WCHAR text[128];
    uint32_t line = 0u, indent = 0u, module = 0u;

    if (!read_utf16z(ev->data, ev->data_len, &pos, text, 128u) ||
        wcscmp(text, L"base\\stor\\vss\\modules\\vssapi\\jetwriter.cpp") != 0) {
        return 0;
    }
    if (!read_utf16z(ev->data, ev->data_len, &pos, text, 128u) ||
        wcscmp(text, L"WSHJTWRC") != 0) {
        return 0;
    }
    if (!read_u32(ev->data, ev->data_len, &pos, &line) ||
        !read_u32(ev->data, ev->data_len, &pos, &indent) ||
        !read_u32(ev->data, ev->data_len, &pos, &module)) {
        return 0;
    }
    if (line != expected_line || indent != 0u || module != VSS_TRACE_MODULE_WRITER) {
        return 0;
    }
    if (!read_utf16z(ev->data, ev->data_len, &pos, text, 128u) ||
        wcscmp(text, expected_func) != 0) {
        return 0;
    }
    if (!read_utf16z(ev->data, ev->data_len, &pos, text, 128u) ||
        wcscmp(text, is_exit ? L"EXIT" : L"ENTER") != 0) {
        return 0;
    }
    if (!read_utf16z(ev->data, ev->data_len, &pos, text, 128u) || pos != ev->data_len) {
        return 0;
    }
    if (!is_exit) {
        return text[0] == L'\0';
    }
    return verify_exit_msg(text);
}

static ULONG configure_vss(
    const ETW_API *etw,
    TRACEHANDLE session,
    ULONG control,
    UCHAR level,
    ULONGLONG keyword
) {
    return etw->EnableTraceEx2(
        session,
        &GUID_VSS_TRACE_PROVIDER,
        control,
        level,
        keyword,
        0ULL,
        INFINITE,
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
    CHECK(memcmp(&GUID_VSS_TRACE_EVENT, EXPECTED_EVENT_GUID_BYTES, sizeof(EXPECTED_EVENT_GUID_BYTES)) == 0);
    CHECK(memcmp(&GUID_VSS_TRACE_PROVIDER, &GUID_VSS_TRACE_EVENT, sizeof(GUID)) != 0);

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE vss = LoadLibraryW(L"vssapi.dll");
    CHECK(k32 != NULL && adv != NULL && vss != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(vss));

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

    BIND_RAW(vss, pWriterCtor, "??0CVssWriter@@QEAA@XZ", PFN_VssWriterCtor);
    BIND_RAW(vss, pWriterDtor, "??1CVssWriter@@UEAA@XZ", PFN_VssWriterDtor);
    BIND_RAW(vss, pWriterInit,
        "?Initialize@CVssWriter@@QEAAJU_GUID@@PEBGW4VSS_USAGE_TYPE@@W4VSS_SOURCE_TYPE@@W4_VSS_APPLICATION_LEVEL@@KW4VSS_ALTERNATE_WRITER_STATE@@_N1@Z",
        PFN_VssWriterInit);

    BIND_RAW(vss, pOnIdentify, "?OnIdentify@CVssJetWriter@@UEAA_NPEAVIVssCreateWriterMetadata@@@Z", PFN_JetBool1);
    BIND_RAW(vss, pOnPrepareBackupBegin, "?OnPrepareBackupBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z", PFN_JetBool1);
    BIND_RAW(vss, pOnPrepareBackupEnd, "?OnPrepareBackupEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z", PFN_JetBool2Flag);
    BIND_RAW(vss, pOnPrepareSnapshotBegin, "?OnPrepareSnapshotBegin@CVssJetWriter@@UEAA_NXZ", PFN_JetBool0);
    BIND_RAW(vss, pOnPrepareSnapshotEnd, "?OnPrepareSnapshotEnd@CVssJetWriter@@UEAA_N_N@Z", PFN_JetBool1Flag);
    BIND_RAW(vss, pOnFreezeBegin, "?OnFreezeBegin@CVssJetWriter@@UEAA_NXZ", PFN_JetBool0);
    BIND_RAW(vss, pOnFreezeEnd, "?OnFreezeEnd@CVssJetWriter@@UEAA_N_N@Z", PFN_JetBool1Flag);
    BIND_RAW(vss, pOnThawBegin, "?OnThawBegin@CVssJetWriter@@UEAA_NXZ", PFN_JetBool0);
    BIND_RAW(vss, pOnThawEnd, "?OnThawEnd@CVssJetWriter@@UEAA_N_N@Z", PFN_JetBool1Flag);
    BIND_RAW(vss, pOnPostSnapshot, "?OnPostSnapshot@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z", PFN_JetBool1);
    BIND_RAW(vss, pOnAbortBegin, "?OnAbortBegin@CVssJetWriter@@UEAAXXZ", PFN_JetVoid);
    BIND_RAW(vss, pOnAbortEnd, "?OnAbortEnd@CVssJetWriter@@UEAAXXZ", PFN_JetVoid);
    BIND_RAW(vss, pOnBackupCompleteBegin, "?OnBackupCompleteBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z", PFN_JetBool1);
    BIND_RAW(vss, pOnBackupCompleteEnd, "?OnBackupCompleteEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z", PFN_JetBool2Flag);
    BIND_RAW(vss, pOnPreRestoreBegin, "?OnPreRestoreBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z", PFN_JetBool1);
    BIND_RAW(vss, pOnPreRestoreEnd, "?OnPreRestoreEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z", PFN_JetBool2Flag);
    BIND_RAW(vss, pOnPostRestoreBegin, "?OnPostRestoreBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z", PFN_JetBool1);
    BIND_RAW(vss, pOnPostRestoreEnd, "?OnPostRestoreEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z", PFN_JetBool2Flag);

    uint32_t pid = (uint32_t)GetCurrentProcessId();
    uint32_t tid = (uint32_t)GetCurrentThreadId();
    CHECK(pid != 0u && tid != 0u);

    // Opaque pointers: unaligned non-constructed `this` sentinel + non-dereferenced
    // metadata/components pointers.
    BYTE jet_buf[34];
    BYTE jet_before[34];
    memset(jet_buf, 0x67, sizeof(jet_buf));
    memcpy(jet_before, jet_buf, sizeof(jet_buf));
    void *jet = jet_buf + 1;
    void *opaque_meta = (void *)(uintptr_t)0xdeadbeef01234567ULL;
    void *opaque_comp = (void *)(uintptr_t)0xbaadf00d89abcdefULL;

    uint64_t writer1[8];
    uint64_t writer2[8];
    memset(writer1, 0, sizeof(writer1));
    memset(writer2, 0, sizeof(writer2));
    GUID guid_zero;
    memset(&guid_zero, 0, sizeof(guid_zero));
    static const GUID wid1 = {
        0x64200001u, 0x1111u, 0x2222u,
        {0x33u, 0x44u, 0x55u, 0x66u, 0x77u, 0x88u, 0x99u, 0x01u}
    };
    static const GUID wid2 = {
        0x64200002u, 0x1111u, 0x2222u,
        {0x33u, 0x44u, 0x55u, 0x66u, 0x77u, 0x88u, 0x99u, 0x02u}
    };

    TRACE_PROPS_STORAGE storage;
    TRACEHANDLE session = 0u;
    TRACEHANDLE reader = INVALID_PROCESSTRACE_HANDLE;

    // 1. Pre-enabled before CVssWriter::Initialize:
    //    - Before any successful CVssWriter::Initialize, calls emit 0 events,
    //      including after ctor-only and after a failed Initialize.
    //    - Verify return semantics (4 pass-throughs per aux_vss.c, 2 void aborts,
    //      12 true hooks including the 3 always-true *End hooks).
    //    - Once writer1 succeeds CVssWriter::Initialize, all 18 hooks emit 36
    //      ordered ENTER/EXIT classic events.
    WCHAR sess1[] = L"zero-jet642-preenable";
    init_props(&storage);
    session = 0u;
    CHECK(etw.StartTraceW(&session, sess1, &storage.props) == ERROR_SUCCESS && session != 0u);
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        VSS_TRACE_LEVEL, VSS_TRACE_FLAG_WRITER) == ERROR_SUCCESS);

    memset(&g_cap, 0, sizeof(g_cap));
    reader = open_realtime_consumer(&etw, sess1, &g_cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    // Inactive before any CVssWriter::Initialize succeeds: also check both 0/1
    // branches for pass-through and always-true *End hooks.
    CHECK(pOnPrepareBackupEnd(jet, opaque_comp, 1u) == 1u);
    CHECK(pOnPrepareBackupEnd(jet, opaque_comp, 0u) == 0u);
    CHECK(pOnPrepareSnapshotEnd(jet, 1u) == 1u);
    CHECK(pOnPrepareSnapshotEnd(jet, 0u) == 0u);
    CHECK(pOnFreezeEnd(jet, 1u) == 1u);
    CHECK(pOnFreezeEnd(jet, 0u) == 0u);
    CHECK(pOnThawEnd(jet, 1u) == 1u);
    CHECK(pOnThawEnd(jet, 0u) == 0u);
    CHECK(pOnBackupCompleteEnd(jet, opaque_comp, 1u) == 1u);
    CHECK(pOnBackupCompleteEnd(jet, opaque_comp, 0u) == 1u);
    CHECK(pOnPreRestoreEnd(jet, opaque_comp, 1u) == 1u);
    CHECK(pOnPreRestoreEnd(jet, opaque_comp, 0u) == 1u);
    CHECK(pOnPostRestoreEnd(jet, opaque_comp, 1u) == 1u);
    CHECK(pOnPostRestoreEnd(jet, opaque_comp, 0u) == 1u);

    // Constructed but not yet initialized, plus failed Initialize -> still inactive.
    CHECK(pWriterCtor(writer1) == writer1);
    CHECK(pOnIdentify(jet, opaque_meta) == 1u);
    CHECK(pWriterInit(writer1, guid_zero, L"ZeroJet642Fail",
                      VSS_UT_USERDATA, VSS_ST_OTHER, VSS_APP_FRONT_END,
                      60000u, VSS_AWS_NO_ALTERNATE_WRITER, 0u, NULL) == E_INVALIDARG);
    pOnAbortBegin(jet);

    // Succeed CVssWriter::Initialize while provider is already pre-enabled.
    CHECK(pWriterInit(writer1, wid1, L"ZeroJet642Writer1",
                      VSS_UT_USERDATA, VSS_ST_OTHER, VSS_APP_FRONT_END,
                      60000u, VSS_AWS_NO_ALTERNATE_WRITER, 0u, NULL) == S_OK);

    // Invoke all 18 hooks in EXPECTED_HOOKS order -> 36 ordered ENTER/EXIT events.
    CHECK(pOnIdentify(jet, opaque_meta) == 1u);
    CHECK(pOnPrepareBackupBegin(jet, opaque_comp) == 1u);
    CHECK(pOnPrepareBackupEnd(jet, opaque_comp, 0u) == 0u);
    CHECK(pOnPrepareSnapshotBegin(jet) == 1u);
    CHECK(pOnPrepareSnapshotEnd(jet, 1u) == 1u);
    CHECK(pOnFreezeBegin(jet) == 1u);
    CHECK(pOnFreezeEnd(jet, 0u) == 0u);
    CHECK(pOnThawBegin(jet) == 1u);
    CHECK(pOnThawEnd(jet, 1u) == 1u);
    CHECK(pOnPostSnapshot(jet, opaque_comp) == 1u);
    pOnAbortBegin(jet);
    pOnAbortEnd(jet);
    CHECK(pOnBackupCompleteBegin(jet, opaque_comp) == 1u);
    CHECK(pOnBackupCompleteEnd(jet, opaque_comp, 0u) == 1u);
    CHECK(pOnPreRestoreBegin(jet, opaque_comp) == 1u);
    CHECK(pOnPreRestoreEnd(jet, opaque_comp, 0u) == 1u);
    CHECK(pOnPostRestoreBegin(jet, opaque_comp) == 1u);
    CHECK(pOnPostRestoreEnd(jet, opaque_comp, 0u) == 1u);
    CHECK(memcmp(jet_before, jet_buf, sizeof(jet_buf)) == 0);

    CHECK(etw.StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw.ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw.CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(g_cap.overflow == 0u && g_cap.count == 36u);
    for (size_t i = 0u; i < 18u; ++i) {
        CHECK(verify_jet_event(&g_cap.events[i * 2u], pid, tid,
                               EXPECTED_HOOKS[i].line, EXPECTED_HOOKS[i].func_name, 0));
        CHECK(verify_jet_event(&g_cap.events[i * 2u + 1u], pid, tid,
                               EXPECTED_HOOKS[i].line, EXPECTED_HOOKS[i].func_name, 1));
    }

    // 2. Filtering (with writer1 alive):
    //    vsstrace ControlCallback rejects re-enable while active, so disable before
    //    each re-enable: enable correct -> disable -> wrong level -> disable ->
    //    wrong flag -> disable -> high-32-bit-only flag -> disable -> correct.
    WCHAR sess2[] = L"zero-jet642-filter";
    init_props(&storage);
    session = 0u;
    CHECK(etw.StartTraceW(&session, sess2, &storage.props) == ERROR_SUCCESS && session != 0u);

    memset(&g_cap, 0, sizeof(g_cap));
    reader = open_realtime_consumer(&etw, sess2, &g_cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    // Not enabled yet -> suppressed.
    CHECK(pOnPrepareSnapshotBegin(jet) == 1u);

    // Enable correct -> delivered (events 0, 1).
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        VSS_TRACE_LEVEL, VSS_TRACE_FLAG_WRITER) == ERROR_SUCCESS);
    CHECK(pOnFreezeBegin(jet) == 1u);

    // Disable -> suppressed.
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_DISABLE_PROVIDER,
                        0u, 0ULL) == ERROR_SUCCESS);
    CHECK(pOnFreezeEnd(jet, 1u) == 1u);

    // Enable wrong level (0x9f < 0xa0) with right flag -> suppressed.
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        VSS_TRACE_LEVEL_LOW, VSS_TRACE_FLAG_WRITER) == ERROR_SUCCESS);
    CHECK(pOnThawBegin(jet) == 1u);

    // Disable then enable right level (0xa0) with wrong flag (0x08, no bit 4) -> suppressed.
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_DISABLE_PROVIDER,
                        0u, 0ULL) == ERROR_SUCCESS);
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        VSS_TRACE_LEVEL, VSS_TRACE_FLAG_WRONG) == ERROR_SUCCESS);
    CHECK(pOnThawEnd(jet, 0u) == 0u);

    // Disable then enable high-32-bit-only keyword (classic flags == 0) -> suppressed.
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_DISABLE_PROVIDER,
                        0u, 0ULL) == ERROR_SUCCESS);
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        VSS_TRACE_LEVEL, VSS_TRACE_FLAG_HIGH_ONLY) == ERROR_SUCCESS);
    CHECK(pOnPostSnapshot(jet, opaque_comp) == 1u);

    // Disable then enable correct (level >= 0xa0 and bit 4 set) -> delivered (events 2, 3).
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_DISABLE_PROVIDER,
                        0u, 0ULL) == ERROR_SUCCESS);
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        VSS_TRACE_LEVEL_HIGH,
                        VSS_TRACE_FLAG_WRITER | VSS_TRACE_FLAG_EXTRA) == ERROR_SUCCESS);
    CHECK(pOnIdentify(jet, opaque_meta) == 1u);

    CHECK(etw.StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw.ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw.CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(g_cap.overflow == 0u && g_cap.count == 4u);
    CHECK(verify_jet_event(&g_cap.events[0], pid, tid, 224u, L"CVssJetWriter::OnFreezeBegin", 0));
    CHECK(verify_jet_event(&g_cap.events[1], pid, tid, 224u, L"CVssJetWriter::OnFreezeBegin", 1));
    CHECK(verify_jet_event(&g_cap.events[2], pid, tid, 188u, L"CVssJetWriter::OnIdentify", 0));
    CHECK(verify_jet_event(&g_cap.events[3], pid, tid, 188u, L"CVssJetWriter::OnIdentify", 1));

    // 3. Two-writer lifetime and none after last dtor:
    //    Initialize writer2 alongside writer1; verify active with 2 writers, still
    //    active after destroying writer1, and completely inactive after destroying writer2.
    CHECK(pWriterCtor(writer2) == writer2);
    CHECK(pWriterInit(writer2, wid2, L"ZeroJet642Writer2",
                      VSS_UT_USERDATA, VSS_ST_OTHER, VSS_APP_FRONT_END,
                      60000u, VSS_AWS_NO_ALTERNATE_WRITER, 0u, NULL) == S_OK);

    WCHAR sess3[] = L"zero-jet642-lifetime";
    init_props(&storage);
    session = 0u;
    CHECK(etw.StartTraceW(&session, sess3, &storage.props) == ERROR_SUCCESS && session != 0u);
    CHECK(configure_vss(&etw, session, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        VSS_TRACE_LEVEL, VSS_TRACE_FLAG_WRITER) == ERROR_SUCCESS);

    memset(&g_cap, 0, sizeof(g_cap));
    reader = open_realtime_consumer(&etw, sess3, &g_cap);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    // Two writers alive -> delivered (events 0, 1).
    pOnAbortBegin(jet);

    // Destroy writer1 (writer2 still alive) -> still delivered (events 2, 3).
    pWriterDtor(writer1);
    pOnAbortEnd(jet);

    // Destroy writer2 (zero initialized writers left) -> no further events.
    pWriterDtor(writer2);
    CHECK(pOnPrepareSnapshotBegin(jet) == 1u);
    CHECK(pOnPrepareBackupEnd(jet, opaque_comp, 1u) == 1u);
    CHECK(pOnPrepareBackupEnd(jet, opaque_comp, 0u) == 0u);
    CHECK(memcmp(jet_before, jet_buf, sizeof(jet_buf)) == 0);

    CHECK(etw.StopTraceW(session, NULL, &storage.props) == ERROR_SUCCESS);
    CHECK(etw.ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(etw.CloseTrace(reader) == ERROR_SUCCESS);
    CHECK(g_cap.overflow == 0u && g_cap.count == 4u);
    CHECK(verify_jet_event(&g_cap.events[0], pid, tid, 259u, L"CVssJetWriter::OnAbortBegin", 0));
    CHECK(verify_jet_event(&g_cap.events[1], pid, tid, 259u, L"CVssJetWriter::OnAbortBegin", 1));
    CHECK(verify_jet_event(&g_cap.events[2], pid, tid, 264u, L"CVssJetWriter::OnAbortEnd", 0));
    CHECK(verify_jet_event(&g_cap.events[3], pid, tid, 264u, L"CVssJetWriter::OnAbortEnd", 1));

    CHECK(FreeLibrary(vss));
    CHECK(FreeLibrary(adv));
    puts("PASS zero_jet642");
    return 0;
}
