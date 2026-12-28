// Group sessions: Win64 guest test for rtutils wait timers/events/work items/MPR
// protocol enum, winsta synthetic guest-local metadata helpers, and mstask AT conversion.
#undef _WIN32_WINNT
#include "check.h"
#include <rtutils.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress(lib, #name); CHECK(p##name)

_Static_assert(sizeof(WT_TIMER_ENTRY) == 88, "Win64 WT_TIMER_ENTRY size");
_Static_assert(sizeof(WT_WORK_ITEM) == 64, "Win64 WT_WORK_ITEM size");
_Static_assert(sizeof(WT_EVENT_ENTRY) == 120, "Win64 WT_EVENT_ENTRY size");
_Static_assert(sizeof(MPR_PROTOCOL_0) == 184, "Win64 MPR_PROTOCOL_0 size");

typedef struct {
    ULONG CounterID;
    BOOLEAN Result;
} TS_COUNTER_HEADER_W64;

typedef struct {
    TS_COUNTER_HEADER_W64 CounterHead;
    ULONG Value;
    LARGE_INTEGER StartTime;
} TS_COUNTER_W64;

_Static_assert(sizeof(TS_COUNTER_HEADER_W64) == 8, "Win64 TS_COUNTER_HEADER size");
_Static_assert(sizeof(TS_COUNTER_W64) == 24, "Win64 TS_COUNTER size");

typedef struct {
    ULONG NextEntryOffset;
    ULONG NumberOfThreads;
    LARGE_INTEGER SpareLi1;
    LARGE_INTEGER SpareLi2;
    LARGE_INTEGER SpareLi3;
    LARGE_INTEGER CreateTime;
    LARGE_INTEGER UserTime;
    LARGE_INTEGER KernelTime;
    WORD ImageNameLen;
    WORD ImageNameMaxLen;
    WORD _pad0;
    WORD _pad1;
    LPWSTR ImageNameBuf;
    LONG BasePriority;
    ULONG UniqueProcessId;
    ULONG InheritedFromUniqueProcessId;
    ULONG HandleCount;
    ULONG SessionId;
} TS_SYS_PROC_HEAD;

typedef PWT_TIMER_ENTRY (WINAPI *fn_CreateWaitTimer)(WORKERFUNCTION, PVOID, DWORD, BOOL);
typedef DWORD (WINAPI *fn_UpdateWaitTimer)(PWT_TIMER_ENTRY, LONGLONG *);
typedef VOID (WINAPI *fn_WTFreeTimer)(PWT_TIMER_ENTRY);
typedef PWT_EVENT_ENTRY (WINAPI *fn_CreateWaitEvent)(
    HANDLE, LPSECURITY_ATTRIBUTES, BOOL, BOOL, LPCSTR, BOOL, WORKERFUNCTION, PVOID, DWORD, BOOL);
typedef PWT_EVENT_BINDING (WINAPI *fn_CreateWaitEventBinding)(
    PWT_EVENT_ENTRY, WORKERFUNCTION, PVOID, DWORD, BOOL);
typedef DWORD (WINAPI *fn_RegisterWaitEventBinding)(PWT_EVENT_BINDING);
typedef DWORD (WINAPI *fn_DeRegisterWaitEventBinding)(PWT_EVENT_BINDING);
typedef DWORD (WINAPI *fn_DeRegisterWaitEventBindingSelf)(PWT_EVENT_BINDING);
typedef VOID (WINAPI *fn_WTFreeEvent)(PWT_EVENT_ENTRY);
typedef DWORD (WINAPI *fn_RegisterWaitEventsTimers)(PLIST_ENTRY, PLIST_ENTRY);
typedef DWORD (WINAPI *fn_DeRegisterWaitEventsTimers)(PLIST_ENTRY, PLIST_ENTRY);
typedef DWORD (WINAPI *fn_DeRegisterWaitEventsTimersSelf)(PLIST_ENTRY, PLIST_ENTRY);
typedef VOID (WINAPI *fn_DebugPrintWaitWorkerThreads)(DWORD);
typedef DWORD (WINAPI *fn_QueueWorkItem)(WORKERFUNCTION, PVOID, BOOL);
typedef DWORD (WINAPI *fn_SetIoCompletionProc)(HANDLE, LPOVERLAPPED_COMPLETION_ROUTINE);
typedef DWORD (WINAPI *fn_MprSetupProtocolEnum)(DWORD, LPBYTE *, LPDWORD);
typedef DWORD (WINAPI *fn_MprSetupProtocolFree)(LPVOID);

typedef BOOL (WINAPI *fn_WinStationEnumerateProcesses)(HANDLE, PVOID *);
typedef BOOL (WINAPI *fn_WinStationFreeMemory)(PVOID);
typedef BOOL (WINAPI *fn_WinStationGetTermSrvCountersValue)(HANDLE, ULONG, TS_COUNTER_W64 *);

typedef struct {
    DWORD_PTR JobTime;
    DWORD DaysOfMonth;
    UCHAR DaysOfWeek;
    UCHAR Flags;
    LPWSTR Command;
} AT_INFO_W64;

typedef DWORD (WINAPI *fn_NetrJobAdd)(LPCWSTR, const AT_INFO_W64 *, LPDWORD);
typedef DWORD (WINAPI *fn_NetrJobDel)(LPCWSTR, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_ConvertAtJobsToTasks)(void);

static volatile LONG g_timer_hits = 0;
static volatile LONG g_timer_ctx = 0;
static volatile LONG g_event_hits = 0;
static volatile LONG g_work_hits = 0;
static PWT_TIMER_ENTRY g_self_timer = NULL;
static fn_DeRegisterWaitEventsTimersSelf g_dereg_self = NULL;

static VOID WINAPI guest_timer_cb(PVOID ctx) {
    if (ctx) {
        DWORD v = 0;
        memcpy(&v, ctx, sizeof(v));
        InterlockedExchange(&g_timer_ctx, (LONG)v);
    }
    InterlockedIncrement(&g_timer_hits);
}

static VOID WINAPI guest_self_dereg_cb(PVOID ctx) {
    (void)ctx;
    if (g_self_timer && g_dereg_self) {
        LIST_ENTRY head;
        head.Flink = &g_self_timer->te_Links;
        head.Blink = &g_self_timer->te_Links;
        g_self_timer->te_Links.Flink = &head;
        g_self_timer->te_Links.Blink = &head;
        g_dereg_self(NULL, &head);
    }
    InterlockedIncrement(&g_timer_hits);
}

static VOID WINAPI guest_event_cb(PVOID ctx) {
    DWORD delta = 1;
    if (ctx) memcpy(&delta, ctx, sizeof(delta));
    InterlockedExchangeAdd(&g_event_hits, (LONG)delta);
}

static VOID WINAPI guest_work_cb(PVOID ctx) {
    InterlockedExchangeAdd(&g_work_hits, (LONG)(uintptr_t)ctx);
}

static VOID WINAPI guest_iocp_cb(DWORD err, DWORD bytes, LPOVERLAPPED ov) {
    (void)err;
    (void)bytes;
    (void)ov;
}

static void link_single(PLIST_ENTRY head, PLIST_ENTRY node) {
    head->Flink = node;
    head->Blink = node;
    node->Flink = head;
    node->Blink = head;
}

static int wait_for_ge(volatile LONG *counter, LONG target) {
    for (int i = 0; i < 400; i++) {
        if (InterlockedCompareExchange(counter, 0, 0) >= target) return 1;
        Sleep(5);
    }
    return InterlockedCompareExchange(counter, 0, 0) >= target;
}

int main(void) {
    HMODULE rt = LoadLibraryW(L"rtutils.dll");
    HMODULE ws = LoadLibraryW(L"winsta.dll");
    HMODULE mt = LoadLibraryW(L"mstask.dll");
    CHECK(rt && ws && mt);

    // 1. rtutils.dll (all 17 exports).
    GET(rt, fn_CreateWaitTimer, CreateWaitTimer);
    GET(rt, fn_UpdateWaitTimer, UpdateWaitTimer);
    GET(rt, fn_WTFreeTimer, WTFreeTimer);
    GET(rt, fn_CreateWaitEvent, CreateWaitEvent);
    GET(rt, fn_CreateWaitEventBinding, CreateWaitEventBinding);
    GET(rt, fn_RegisterWaitEventBinding, RegisterWaitEventBinding);
    GET(rt, fn_DeRegisterWaitEventBinding, DeRegisterWaitEventBinding);
    GET(rt, fn_DeRegisterWaitEventBindingSelf, DeRegisterWaitEventBindingSelf);
    GET(rt, fn_WTFreeEvent, WTFreeEvent);
    GET(rt, fn_RegisterWaitEventsTimers, RegisterWaitEventsTimers);
    GET(rt, fn_DeRegisterWaitEventsTimers, DeRegisterWaitEventsTimers);
    GET(rt, fn_DeRegisterWaitEventsTimersSelf, DeRegisterWaitEventsTimersSelf);
    GET(rt, fn_DebugPrintWaitWorkerThreads, DebugPrintWaitWorkerThreads);
    GET(rt, fn_QueueWorkItem, QueueWorkItem);
    GET(rt, fn_SetIoCompletionProc, SetIoCompletionProc);
    GET(rt, fn_MprSetupProtocolEnum, MprSetupProtocolEnum);
    GET(rt, fn_MprSetupProtocolFree, MprSetupProtocolFree);

    CHECK(pCreateWaitTimer(NULL, NULL, 0, FALSE) == NULL);
    CHECK(pUpdateWaitTimer(NULL, NULL) == ERROR_INVALID_PARAMETER);

    DWORD t_payload = 0x11223344;
    PWT_TIMER_ENTRY t = pCreateWaitTimer(guest_timer_cb, &t_payload, sizeof(t_payload), FALSE);
    CHECK(t != NULL);
    t_payload = 0;

    LIST_ENTRY tlist;
    link_single(&tlist, &t->te_Links);
    CHECK(pRegisterWaitEventsTimers(NULL, &tlist) == ERROR_SUCCESS);

    BYTE due_raw[16];
    LONGLONG due_val = -50000; // 5 ms relative
    memcpy(due_raw + 1, &due_val, sizeof(due_val));
    CHECK(pUpdateWaitTimer(t, (LONGLONG *)(due_raw + 1)) == ERROR_SUCCESS);
    CHECK(wait_for_ge(&g_timer_hits, 1));
    CHECK(InterlockedCompareExchange(&g_timer_ctx, 0, 0) == 0x11223344);
    pDebugPrintWaitWorkerThreads(DEBUGPRINT_FILTER_TIMERS | DEBUGPRINT_FILTER_EVENTS);
    CHECK(pDeRegisterWaitEventsTimers(NULL, &tlist) == ERROR_SUCCESS);
    pWTFreeTimer(t);

    // Self-deregister timer from inside callback.
    g_dereg_self = pDeRegisterWaitEventsTimersSelf;
    g_self_timer = pCreateWaitTimer(guest_self_dereg_cb, NULL, 0, FALSE);
    CHECK(g_self_timer != NULL);
    LIST_ENTRY tlist2;
    link_single(&tlist2, &g_self_timer->te_Links);
    CHECK(pRegisterWaitEventsTimers(NULL, &tlist2) == ERROR_SUCCESS);
    LONGLONG imm_due = 0;
    CHECK(pUpdateWaitTimer(g_self_timer, &imm_due) == ERROR_SUCCESS);
    CHECK(wait_for_ge(&g_timer_hits, 2));
    pWTFreeTimer(g_self_timer);
    g_self_timer = NULL;

    // Wait event (10-arg Win64 bridge) + extra binding.
    DWORD d1 = 4, d2 = 6;
    PWT_EVENT_ENTRY ev = pCreateWaitEvent(
        NULL, NULL, FALSE, FALSE, NULL, FALSE, guest_event_cb, &d1, sizeof(d1), FALSE);
    CHECK(ev != NULL && ev->ee_Event != NULL && ev->ee_bDeleteEvent == TRUE);
    PWT_EVENT_BINDING b2 = pCreateWaitEventBinding(ev, guest_event_cb, &d2, sizeof(d2), FALSE);
    CHECK(b2 != NULL);
    CHECK(pRegisterWaitEventBinding(b2) == ERROR_SUCCESS);
    LIST_ENTRY elist;
    link_single(&elist, &ev->ee_Links);
    CHECK(pRegisterWaitEventsTimers(&elist, NULL) == ERROR_SUCCESS);
    CHECK(SetEvent(ev->ee_Event));
    CHECK(wait_for_ge(&g_event_hits, 10));
    CHECK(pDeRegisterWaitEventBinding(b2) == ERROR_SUCCESS);
    CHECK(pDeRegisterWaitEventBindingSelf(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pDeRegisterWaitEventsTimers(&elist, NULL) == ERROR_SUCCESS);
    pWTFreeEvent(ev);

    // QueueWorkItem, SetIoCompletionProc, MprSetupProtocolEnum/Free.
    CHECK(pQueueWorkItem(NULL, NULL, FALSE) == ERROR_INVALID_PARAMETER);
    CHECK(pQueueWorkItem(guest_work_cb, (PVOID)(uintptr_t)7, TRUE) == ERROR_SUCCESS);
    CHECK(wait_for_ge(&g_work_hits, 7));

    CHECK(pSetIoCompletionProc(NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pSetIoCompletionProc(INVALID_HANDLE_VALUE, guest_iocp_cb) == ERROR_INVALID_PARAMETER);

    BYTE mpr_raw[24];
    CHECK(pMprSetupProtocolEnum(0x21, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pMprSetupProtocolEnum(0x9999, (LPBYTE *)(mpr_raw + 1), (LPDWORD)(mpr_raw + 11)) == ERROR_NO_MORE_ITEMS);
    CHECK(pMprSetupProtocolEnum(0x21, (LPBYTE *)(mpr_raw + 1), (LPDWORD)(mpr_raw + 11)) == ERROR_SUCCESS);
    LPBYTE mpr_buf = NULL;
    memcpy(&mpr_buf, mpr_raw + 1, sizeof(mpr_buf));
    CHECK(pMprSetupProtocolFree(mpr_buf) == ERROR_SUCCESS);
    CHECK(pMprSetupProtocolFree(NULL) == ERROR_SUCCESS);

    // 2. winsta.dll synthetic guest-local metadata helpers.
    GET(ws, fn_WinStationEnumerateProcesses, WinStationEnumerateProcesses);
    GET(ws, fn_WinStationFreeMemory, WinStationFreeMemory);
    GET(ws, fn_WinStationGetTermSrvCountersValue, WinStationGetTermSrvCountersValue);

    CHECK(!pWinStationEnumerateProcesses(NULL, NULL));
    BYTE proc_out_raw[16];
    CHECK(pWinStationEnumerateProcesses(NULL, (PVOID *)(proc_out_raw + 1)));
    PVOID proc_ptr = NULL;
    memcpy(&proc_ptr, proc_out_raw + 1, sizeof(proc_ptr));
    CHECK(proc_ptr != NULL);
    TS_SYS_PROC_HEAD ph;
    memcpy(&ph, proc_ptr, sizeof(ph));
    CHECK(ph.NextEntryOffset == 0 && ph.UniqueProcessId == GetCurrentProcessId());
    CHECK(pWinStationFreeMemory(proc_ptr));

    CHECK(!pWinStationGetTermSrvCountersValue(NULL, 1, NULL));
    CHECK(pWinStationGetTermSrvCountersValue(NULL, 0, NULL));
    BYTE cnt_raw[3 * sizeof(TS_COUNTER_W64) + 4];
    memset(cnt_raw, 0, sizeof(cnt_raw));
    TS_COUNTER_W64 c[3];
    memset(c, 0, sizeof(c));
    c[0].CounterHead.CounterID = 1; // TERMSRV_TOTAL_SESSIONS
    c[1].CounterHead.CounterID = 4; // TERMSRV_CURRENT_ACTIVE_SESSIONS
    c[2].CounterHead.CounterID = 999; // unknown
    memcpy(cnt_raw + 1, c, sizeof(c));
    CHECK(pWinStationGetTermSrvCountersValue(NULL, 3, (TS_COUNTER_W64 *)(cnt_raw + 1)));
    memcpy(c, cnt_raw + 1, sizeof(c));
    CHECK(c[0].CounterHead.Result == 1 && c[0].Value >= 1 && c[0].StartTime.QuadPart > 0);
    CHECK(c[1].CounterHead.Result == 1 && c[1].Value == 1);
    CHECK(c[2].CounterHead.Result == 0 && c[2].Value == 0);

    // 3. mstask.dll _ConvertAtJobsToTasks@0 (guest-local AT job migration).
    fn_NetrJobAdd add_job = (fn_NetrJobAdd)(void *)GetProcAddress(mt, "_NetrJobAdd@12");
    fn_NetrJobDel del_job = (fn_NetrJobDel)(void *)GetProcAddress(mt, "_NetrJobDel@12");
    fn_ConvertAtJobsToTasks convert = (fn_ConvertAtJobsToTasks)(void *)GetProcAddress(mt, "_ConvertAtJobsToTasks@0");
    CHECK(add_job && del_job && convert);

    AT_INFO_W64 ati;
    memset(&ati, 0, sizeof(ati));
    ati.JobTime = 600000;
    ati.Command = (LPWSTR)L"C:\\Guest\\helper.exe";
    DWORD jid = 0;
    CHECK(add_job(NULL, &ati, &jid) == ERROR_SUCCESS && jid >= 1);
    CHECK(convert() == S_OK);
    CHECK(del_job(NULL, jid, jid) == ERROR_SUCCESS);

    puts("PASS sessions");
    return 0;
}
