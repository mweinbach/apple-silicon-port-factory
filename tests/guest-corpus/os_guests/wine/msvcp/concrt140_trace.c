#undef _WIN32_WINNT
#include "check.h"
#include <evntrace.h>
#include <evntcons.h>

#define LOAD(type, local, symbol)                              \
    type local = (type)(uintptr_t)GetProcAddress(dll, symbol); \
    CHECK(local != NULL)

static const GUID controller = {0xf7b697a3, 0x4db5, 0x4d3b, {0xbe, 0x71, 0xc4, 0xd2, 0x84, 0xe6, 0x59, 0x2f}};
static const GUID agent_guid = {0xb9b5b78c, 0x0713, 0x4898, {0xa2, 0x1a, 0xc6, 0x79, 0x49, 0xdc, 0xed, 0x07}};
static const GUID sample = {0xc0705a8d, 0x6791, 0x4d02, {0xa2, 0, 0, 0, 0, 0, 0, 2}};
typedef struct {
    volatile uint32_t flags;
    volatile uint8_t level;
} Info;
typedef struct {
    unsigned seen;
    int bad;
} Capture;
typedef HRESULT (*Toggle)(void);
typedef const Info *(*Settings)(void);
typedef void (*AgentTrace)(int, int64_t, ...);
typedef void (*PplTrace)(const GUID *, unsigned char, int);
typedef ULONG (*Start)(TRACEHANDLE *, LPCSTR, EVENT_TRACE_PROPERTIES *);
typedef ULONG (*Stop)(TRACEHANDLE, LPCSTR, EVENT_TRACE_PROPERTIES *);
typedef ULONG (*Enable)(TRACEHANDLE, LPCGUID, ULONG, UCHAR, ULONGLONG, ULONGLONG, ULONG,
                        PENABLE_TRACE_PARAMETERS);
typedef TRACEHANDLE (*Open)(PEVENT_TRACE_LOGFILEA);
typedef ULONG (*Close)(TRACEHANDLE);
typedef ULONG (*Process)(PTRACEHANDLE, ULONG, LPFILETIME, LPFILETIME);

static VOID WINAPI receive(PEVENT_RECORD e) {
    Capture *c = e->UserContext;
    unsigned which = c->seen++;
    const unsigned char *data = e->UserData;
    if (which == 0) {
        if (e->UserDataLength != 16 || memcmp(&e->EventHeader.ProviderId, &sample, sizeof(sample)) ||
            e->EventHeader.EventDescriptor.Level != 3 || e->EventHeader.EventDescriptor.Opcode != 2)
            c->bad = 1;
        return;
    }
    if (e->UserDataLength != 72 || e->EventHeader.EventDescriptor.Level != 4 ||
        memcmp(&e->EventHeader.ProviderId, &agent_guid, sizeof(agent_guid))) {
        c->bad = 2;
        return;
    }
    uint64_t a = 0, b = 0;
    memcpy(&a, data, 8);
    memcpy(&b, data + 8, 8);
    if (a != 0x10000002bull)
        c->bad = 3;
    if (which == 1 && (b != 0x123456789abcdef0ull || e->EventHeader.EventDescriptor.Opcode != 5))
        c->bad = 4;
    if (which == 2 && (b != 0xfffffffdu || e->EventHeader.EventDescriptor.Opcode != 2))
        c->bad = 5;
    if (which == 3 && (memcmp(data + 8, L"sample", 14) || e->EventHeader.EventDescriptor.Opcode != 7))
        c->bad = 6;
}

int main(void) {
    HMODULE dll = LoadLibraryA("advapi32.dll");
    CHECK(dll);
    LOAD(Start, start, "StartTraceA");
    LOAD(Stop, stop, "StopTraceA");
    LOAD(Enable, configure, "EnableTraceEx2");
    LOAD(Open, open_log, "OpenTraceA");
    LOAD(Close, close_log, "CloseTrace");
    LOAD(Process, process, "ProcessTrace");
    dll = LoadLibraryA("concrt140.dll");
    CHECK(dll);
    LOAD(Settings, settings, "?_GetConcRTTraceInfo@Concurrency@@YAPEBU_CONCRT_TRACE_INFO@details@1@XZ");
    LOAD(Toggle, deprecated_on, "?EnableTracing@Concurrency@@YAJXZ");
    LOAD(Toggle, deprecated_off, "?DisableTracing@Concurrency@@YAJXZ");
    LOAD(AgentTrace, agent, "?_Trace_agents@Concurrency@@YAXW4Agents_EventType@1@_JZZ");
    LOAD(PplTrace, ppl, "?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z");

    char name[] = "concrt140-replay";
    struct {
        EVENT_TRACE_PROPERTIES props;
        char more[160];
    } storage = {0};
    EVENT_TRACE_PROPERTIES *p = &storage.props;
    p->Wnode.BufferSize = sizeof(storage);
    p->Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p->BufferSize = 4;
    p->LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p->LoggerNameOffset = sizeof(*p);
    TRACEHANDLE session = 0;
    CHECK(!start(&session, name, p));
    CHECK(!configure(session, &controller, 1, 0, 0, 0, INFINITE, NULL));
    const Info *info = settings();
    CHECK(info && info->flags == 0xffffffffu && info->level == 4);
    CHECK(!configure(session, &controller, 1, 3, 0x10, 0, INFINITE, NULL));
    CHECK(!deprecated_on() && !deprecated_off() && info == settings());
    CHECK(info->flags == 0x10 && info->level == 3);
    EVENT_TRACE_LOGFILEA log = {0};
    Capture capture = {0};
    log.LoggerName = name;
    log.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    log.EventRecordCallback = receive;
    log.Context = &capture;
    TRACEHANDLE consumer = open_log(&log);
    CHECK(consumer != INVALID_PROCESSTRACE_HANDLE);
    ppl(&sample, 4, 1);
    agent(1, 1);
    ppl(&sample, 3, 2);
    CHECK(!configure(session, &controller, 1, 4, 0x20, 0, INFINITE, NULL));
    agent(5, 0x10000002bll, 0x123456789abcdef0ll);
    agent(2, 0x10000002bll, -3L);
    agent(7, 0x10000002bll, L"sample");
    CHECK(!configure(session, &controller, 0, 0, 0, 0, INFINITE, NULL));
    CHECK(info->flags == 0 && info->level == 0);
    agent(1, 1);
    CHECK(!stop(session, NULL, p));
    CHECK(!process(&consumer, 1, NULL, NULL));
    CHECK(!close_log(consumer));
    CHECK(capture.seen == 4 && !capture.bad);
    puts("concrt140 trace registration, controller and payload replay passed");
    puts("PASS concrt140_trace");
    return 0;
}
