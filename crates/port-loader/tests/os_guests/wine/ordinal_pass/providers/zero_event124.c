// Dynamic Win64 guest test for verified guest-local ETW consumer & SCM/Svchost
// sechost.dll exports:
//   EtwQueryRealtimeConsumer              (19041 ord #98, RVA 0x4ad60; 26100 RVA 0x52af0)
//   I_RegisterSvchostNotificationCallback (26100 ord #1128, RVA 0x27340)
//   I_ScPnPGetServiceName                 (26100 ord #1131, RVA 0x26e50)
// Exercises exact Win64 ABI, live ETW consumer drop counters, live SERVICE_STATUS_HANDLE
// resolution, StartServiceCtrlDispatcherW + ControlService(0x60) svchost callback gating,
// reentrancy protection, no callbacks under locks, unaligned guest outputs, and
// 0x4000-stride PAGE_NOACCESS / PAGE_READONLY / boundary-straddling guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define Z_PAGE_STRIDE                     0x4000u
#define Z_SC_MANAGER_ALL_ACCESS           0x000F003Fu
#define Z_SERVICE_ALL_ACCESS              0x000F01FFu
#define Z_SERVICE_WIN32_OWN_PROCESS       0x00000010u
#define Z_SERVICE_DEMAND_START            0x00000003u
#define Z_SERVICE_ERROR_NORMAL            0x00000001u
#define Z_SERVICE_STOPPED                 0x00000001u
#define Z_SERVICE_RUNNING                 0x00000004u
#define Z_SERVICE_CONTROL_STOP            0x00000001u
#define Z_SERVICE_CONTROL_LOWRESOURCES    0x00000060u
#define Z_SERVICE_ACCEPT_STOP             0x00000001u
#define Z_ERROR_SERVICE_NOT_IN_EXE        1083u

#define Z_WNODE_FLAG_TRACED_GUID          0x00020000u
#define Z_TRACE_REALTIME                  0x00000100u
#define Z_TRACE_EVENT_RECORD              0x10000000u
#define Z_INVALID_PROCESSTRACE_HANDLE     (~(UINT64)0u)

typedef struct {
    DWORD dwServiceType;
    DWORD dwCurrentState;
    DWORD dwControlsAccepted;
    DWORD dwWin32ExitCode;
    DWORD dwServiceSpecificExitCode;
    DWORD dwCheckPoint;
    DWORD dwWaitHint;
} Z_SERVICE_STATUS;

typedef struct {
    LPWSTR lpServiceName;
    void (WINAPI *lpServiceProc)(DWORD, LPWSTR *);
} Z_SERVICE_TABLE_ENTRYW;

typedef struct {
    UINT64 ullAvailableMemory;
    DWORD  bForwardControl;
    DWORD  dwReserved;
} Z_SC_SVCHOST_NOTIFICATION;

typedef DWORD (WINAPI *fn_SVCHOST_NOTIFY_CB)(DWORD, LPCWSTR, Z_SC_SVCHOST_NOTIFICATION *);

typedef ULONG  (WINAPI *fn_EtwQueryRealtimeConsumer)(UINT64, ULONG *, ULONG *);
typedef DWORD  (WINAPI *fn_I_ScPnPGetServiceName)(HANDLE, LPWSTR, DWORD);
typedef DWORD  (WINAPI *fn_I_RegisterSvchostNotificationCallback)(fn_SVCHOST_NOTIFY_CB);

typedef ULONG  (WINAPI *fn_StartTraceW)(UINT64 *, LPCWSTR, void *);
typedef ULONG  (WINAPI *fn_StopTraceW)(UINT64, LPCWSTR, void *);
typedef ULONG  (WINAPI *fn_EnableTraceEx2)(UINT64, const BYTE *, ULONG, BYTE, UINT64, UINT64, ULONG, const void *);
typedef ULONG  (WINAPI *fn_EventRegister)(const BYTE *, const void *, void *, UINT64 *);
typedef ULONG  (WINAPI *fn_EventUnregister)(UINT64);
typedef ULONG  (WINAPI *fn_EventWriteTransfer)(UINT64, const void *, const BYTE *, const BYTE *, ULONG, const void *);
typedef UINT64 (WINAPI *fn_OpenTraceW)(void *);
typedef ULONG  (WINAPI *fn_ProcessTrace)(const UINT64 *, ULONG, const UINT64 *, const UINT64 *);
typedef ULONG  (WINAPI *fn_CloseTrace)(UINT64);

typedef HANDLE (WINAPI *fn_OpenSCManagerW)(LPCWSTR, LPCWSTR, DWORD);
typedef HANDLE (WINAPI *fn_CreateServiceW)(
    HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD,
    LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL   (WINAPI *fn_DeleteService)(HANDLE);
typedef BOOL   (WINAPI *fn_CloseServiceHandle)(HANDLE);
typedef HANDLE (WINAPI *fn_RegisterServiceCtrlHandlerExW)(LPCWSTR, void *, LPVOID);
typedef BOOL   (WINAPI *fn_SetServiceStatus)(HANDLE, const Z_SERVICE_STATUS *);
typedef BOOL   (WINAPI *fn_QueryServiceStatus)(HANDLE, Z_SERVICE_STATUS *);
typedef BOOL   (WINAPI *fn_ControlService)(HANDLE, DWORD, Z_SERVICE_STATUS *);
typedef BOOL   (WINAPI *fn_StartServiceCtrlDispatcherW)(const Z_SERVICE_TABLE_ENTRYW *);

static void wr32(BYTE *p, DWORD v) {
    memcpy(p, &v, sizeof(v));
}

static void wr64(BYTE *p, UINT64 v) {
    memcpy(p, &v, sizeof(v));
}

static DWORD rd32(const BYTE *p) {
    DWORD v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static WORD rd16(const BYTE *p) {
    WORD v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void init_etw_props(BYTE *buf, DWORD buf_len, DWORD buffer_kb, DWORD min_b, DWORD max_b) {
    memset(buf, 0, buf_len);
    wr32(buf + 0,   buf_len);
    wr32(buf + 44,  Z_WNODE_FLAG_TRACED_GUID);
    wr32(buf + 48,  buffer_kb);
    wr32(buf + 52,  min_b);
    wr32(buf + 56,  max_b);
    wr32(buf + 64,  Z_TRACE_REALTIME);
    wr32(buf + 116, 120u);
}

// =========================================================================
// ETW re-entrant callback state
// =========================================================================
static fn_EtwQueryRealtimeConsumer g_pEtwQuery = NULL;
static volatile UINT64 g_etw_consumer = 0;
static volatile DWORD  g_etw_cb_hits = 0;
static volatile ULONG  g_etw_cb_rc = 0xFFFFFFFFu;
static volatile ULONG  g_etw_cb_ev_lost = 0;
static volatile ULONG  g_etw_cb_buf_lost = 0;

static void WINAPI guest_etw_record_cb(void *record) {
    (void)record;
    g_etw_cb_hits = g_etw_cb_hits + 1u;
    if (g_pEtwQuery != NULL) {
        ULONG ev = 0xFFFFFFFFu;
        ULONG buf = 0xFFFFFFFFu;
        g_etw_cb_rc = g_pEtwQuery(g_etw_consumer, &ev, &buf);
        g_etw_cb_ev_lost = ev;
        g_etw_cb_buf_lost = buf;
    }
}

// =========================================================================
// Svchost notification + ServiceMain / HandlerEx state
// =========================================================================
static WCHAR g_kSvchostSvc[] = L"Zero124SvchostSvc";
static fn_RegisterServiceCtrlHandlerExW        g_pRegHandlerEx = NULL;
static fn_SetServiceStatus                     g_pSetStatus = NULL;
static fn_QueryServiceStatus                   g_pQueryStatus = NULL;
static fn_ControlService                       g_pControlService = NULL;
static fn_StartServiceCtrlDispatcherW          g_pStartDispatcher = NULL;
static fn_I_ScPnPGetServiceName                g_pPnPGetName = NULL;
static fn_I_RegisterSvchostNotificationCallback g_pRegSvchostCb = NULL;

static HANDLE g_ready_event = NULL;
static HANDLE g_stop_event = NULL;
static HANDLE g_status_handle = NULL;
static HANDLE g_svc_handle = NULL;

static volatile DWORD  g_svc_mode = 0;
static volatile DWORD  g_svc_cb_hits = 0;
static volatile DWORD  g_svc_cb_code = 0;
static volatile UINT64 g_svc_cb_avail = 0;
static volatile DWORD  g_svc_cb_name_ok = 0;
static volatile DWORD  g_svc_cb_pnp_rc = 0xFFFFFFFFu;
static volatile DWORD  g_svc_cb_rereg_rc = 0xFFFFFFFFu;
static volatile DWORD  g_svc_cb_query_ok = 0;
static volatile DWORD  g_handler_low_hits = 0;

static DWORD WINAPI guest_svchost_handler_ex(DWORD ctrl, DWORD ev, LPVOID data, LPVOID ctx) {
    (void)ev;
    (void)data;
    (void)ctx;
    if (ctrl == Z_SERVICE_CONTROL_LOWRESOURCES) {
        g_handler_low_hits = g_handler_low_hits + 1u;
    } else if (ctrl == Z_SERVICE_CONTROL_STOP) {
        if (g_stop_event != NULL) {
            SetEvent(g_stop_event);
        }
    }
    return ERROR_SUCCESS;
}

static void WINAPI guest_svchost_service_main(DWORD argc, LPWSTR *argv) {
    LPCWSTR svc_name = (argc > 0 && argv != NULL && argv[0] != NULL) ? argv[0] : g_kSvchostSvc;
    HANDLE sh = g_pRegHandlerEx(svc_name, (void *)guest_svchost_handler_ex, NULL);
    g_status_handle = sh;
    Z_SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));
    st.dwServiceType = Z_SERVICE_WIN32_OWN_PROCESS;
    st.dwCurrentState = Z_SERVICE_RUNNING;
    st.dwControlsAccepted = Z_SERVICE_ACCEPT_STOP;
    g_pSetStatus(sh, &st);
    SetEvent(g_ready_event);
    WaitForSingleObject(g_stop_event, 5000u);
    st.dwCurrentState = Z_SERVICE_STOPPED;
    st.dwControlsAccepted = 0u;
    g_pSetStatus(sh, &st);
}

static DWORD WINAPI guest_dispatcher_thread(LPVOID param) {
    (void)param;
    Z_SERVICE_TABLE_ENTRYW table[2];
    table[0].lpServiceName = g_kSvchostSvc;
    table[0].lpServiceProc = guest_svchost_service_main;
    table[1].lpServiceName = NULL;
    table[1].lpServiceProc = NULL;
    return g_pStartDispatcher(table) ? 0u : 1u;
}

static DWORD WINAPI guest_svchost_notify_cb(
    DWORD code,
    LPCWSTR service_name,
    Z_SC_SVCHOST_NOTIFICATION *notif
) {
    g_svc_cb_hits = g_svc_cb_hits + 1u;
    g_svc_cb_code = code;
    if (notif != NULL) {
        g_svc_cb_avail = notif->ullAvailableMemory;
    }
    if (service_name != NULL && wcscmp(service_name, g_kSvchostSvc) == 0) {
        g_svc_cb_name_ok = 1u;
    }

    // Re-entrantly exercise SCM + sechost APIs to prove no locks are held across callback.
    WCHAR pnp_buf[32];
    memset(pnp_buf, 0, sizeof(pnp_buf));
    g_svc_cb_pnp_rc = g_pPnPGetName(g_status_handle, pnp_buf, 32u);
    if (g_svc_cb_pnp_rc == ERROR_SUCCESS && wcscmp(pnp_buf, g_kSvchostSvc) != 0) {
        g_svc_cb_pnp_rc = ERROR_INVALID_DATA;
    }
    Z_SERVICE_STATUS qst;
    memset(&qst, 0, sizeof(qst));
    g_svc_cb_query_ok = g_pQueryStatus(g_svc_handle, &qst) ? 1u : 0u;
    g_svc_cb_rereg_rc = g_pRegSvchostCb(guest_svchost_notify_cb);

    if (g_svc_mode == 0u) {
        if (notif != NULL) {
            notif->bForwardControl = 0u;
        }
        return ERROR_SUCCESS;
    }
    if (g_svc_mode == 1u) {
        if (notif != NULL) {
            notif->bForwardControl = 1u;
        }
        return ERROR_SUCCESS;
    }
    if (g_svc_mode == 2u) {
        if (notif != NULL) {
            notif->bForwardControl = 1u;
        }
        return ERROR_NOT_SUPPORTED;
    }
    // Mode 3: recursive 0x60 dispatch must be suppressed by reentrancy protection.
    Z_SERVICE_STATUS inner_st;
    memset(&inner_st, 0, sizeof(inner_st));
    g_pControlService(g_svc_handle, Z_SERVICE_CONTROL_LOWRESOURCES, &inner_st);
    if (notif != NULL) {
        notif->bForwardControl = 0u;
    }
    return ERROR_SUCCESS;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    CHECK(k32 != NULL && adv != NULL && sec != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(sec));

    GET(sec, fn_EtwQueryRealtimeConsumer, EtwQueryRealtimeConsumer);
    GET(sec, fn_I_ScPnPGetServiceName, I_ScPnPGetServiceName);
    GET(sec, fn_I_RegisterSvchostNotificationCallback, I_RegisterSvchostNotificationCallback);

    GET(adv, fn_StartTraceW, StartTraceW);
    GET(adv, fn_StopTraceW, StopTraceW);
    GET(adv, fn_EnableTraceEx2, EnableTraceEx2);
    GET(adv, fn_EventRegister, EventRegister);
    GET(adv, fn_EventUnregister, EventUnregister);
    GET(adv, fn_EventWriteTransfer, EventWriteTransfer);
    GET(adv, fn_OpenTraceW, OpenTraceW);
    GET(adv, fn_ProcessTrace, ProcessTrace);
    GET(adv, fn_CloseTrace, CloseTrace);

    GET(adv, fn_OpenSCManagerW, OpenSCManagerW);
    GET(adv, fn_CreateServiceW, CreateServiceW);
    GET(adv, fn_DeleteService, DeleteService);
    GET(adv, fn_CloseServiceHandle, CloseServiceHandle);
    GET(adv, fn_RegisterServiceCtrlHandlerExW, RegisterServiceCtrlHandlerExW);
    GET(adv, fn_SetServiceStatus, SetServiceStatus);
    GET(adv, fn_QueryServiceStatus, QueryServiceStatus);
    GET(adv, fn_ControlService, ControlService);
    GET(adv, fn_StartServiceCtrlDispatcherW, StartServiceCtrlDispatcherW);

    g_pEtwQuery = pEtwQueryRealtimeConsumer;
    g_pRegHandlerEx = pRegisterServiceCtrlHandlerExW;
    g_pSetStatus = pSetServiceStatus;
    g_pQueryStatus = pQueryServiceStatus;
    g_pControlService = pControlService;
    g_pStartDispatcher = pStartServiceCtrlDispatcherW;
    g_pPnPGetName = pI_ScPnPGetServiceName;
    g_pRegSvchostCb = pI_RegisterSvchostNotificationCallback;

    // 0x4000-stride guard pages: NOACCESS, READONLY, and RW+NOACCESS straddle pair.
    BYTE *noaccess_page = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *straddle = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess_page != NULL && ro_page != NULL && straddle != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(straddle + Z_PAGE_STRIDE, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // =========================================================================
    // 1. EtwQueryRealtimeConsumer (live consumer drops, reentrancy, guards)
    // =========================================================================
    CHECK(pEtwQueryRealtimeConsumer(0u, NULL, NULL) == ERROR_INVALID_HANDLE);
    CHECK(pEtwQueryRealtimeConsumer(Z_INVALID_PROCESSTRACE_HANDLE, NULL, NULL) == ERROR_INVALID_HANDLE);

    ULONG ev_lost = 0xDEADBEEFu;
    ULONG buf_lost = 0xCAFEBABEu;
    CHECK(pEtwQueryRealtimeConsumer(1u, NULL, &buf_lost) == ERROR_INVALID_PARAMETER);
    CHECK(pEtwQueryRealtimeConsumer(1u, &ev_lost, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pEtwQueryRealtimeConsumer(0x1234u, &ev_lost, &buf_lost) == ERROR_INVALID_HANDLE);
    CHECK(ev_lost == 0xDEADBEEFu && buf_lost == 0xCAFEBABEu);

    BYTE props[320];
    init_etw_props(props, sizeof(props), 4u, 2u, 2u);
    WCHAR sess_name[] = L"Zero124RealtimeSession";
    UINT64 session = 0u;
    CHECK(pStartTraceW(&session, sess_name, props) == ERROR_SUCCESS && session != 0u);
    CHECK(pEtwQueryRealtimeConsumer(session, &ev_lost, &buf_lost) == ERROR_INVALID_HANDLE);

    static const BYTE kProviderGuid[16] = {
        0x24, 0x12, 0xEC, 0x5E, 0xA1, 0xB2, 0xC3, 0xD4,
        0x81, 0x92, 0xA3, 0xB4, 0xC5, 0xD6, 0xE7, 0xF8
    };
    UINT64 provider = 0u;
    CHECK(pEventRegister(kProviderGuid, NULL, NULL, &provider) == ERROR_SUCCESS && provider != 0u);
    CHECK(pEnableTraceEx2(session, kProviderGuid, 1u, 5u, 1u, 0u, 0u, NULL) == ERROR_SUCCESS);

    BYTE logfile[448];
    memset(logfile, 0, sizeof(logfile));
    wr64(logfile + 8,   (UINT64)(uintptr_t)sess_name);
    wr32(logfile + 28,  Z_TRACE_REALTIME | Z_TRACE_EVENT_RECORD);
    wr64(logfile + 424, (UINT64)(uintptr_t)guest_etw_record_cb);
    UINT64 consumer = pOpenTraceW(logfile);
    CHECK(consumer != Z_INVALID_PROCESSTRACE_HANDLE);

    // Unaligned (+1, +5) output buffers start at (0, 0).
    BYTE unaligned_u32[16];
    memset(unaligned_u32, 0xAA, sizeof(unaligned_u32));
    CHECK(pEtwQueryRealtimeConsumer(
        consumer,
        (ULONG *)(void *)(unaligned_u32 + 1),
        (ULONG *)(void *)(unaligned_u32 + 5)) == ERROR_SUCCESS);
    CHECK(rd32(unaligned_u32 + 1) == 0u && rd32(unaligned_u32 + 5) == 0u);
    CHECK(unaligned_u32[0] == 0xAAu && unaligned_u32[9] == 0xAAu);

    // Oversized event (4000 bytes > 4096 - 72 - 80) increments EventsLost only.
    BYTE desc[16];
    memset(desc, 0, sizeof(desc));
    desc[4] = 4u; // Level = Info
    desc[8] = 1u; // Keyword = 1
    static BYTE big_payload[4000];
    memset(big_payload, 0x5A, sizeof(big_payload));
    BYTE data_desc[16];
    memset(data_desc, 0, sizeof(data_desc));
    wr64(data_desc + 0, (UINT64)(uintptr_t)big_payload);
    wr32(data_desc + 8, (DWORD)sizeof(big_payload));
    CHECK(pEventWriteTransfer(provider, desc, NULL, NULL, 1u, data_desc) == ERROR_MORE_DATA);
    CHECK(pEtwQueryRealtimeConsumer(consumer, &ev_lost, &buf_lost) == ERROR_SUCCESS);
    CHECK(ev_lost == 1u && buf_lost == 0u);

    // Queue overflow: two 3000-byte events fit in 8 KiB, third overflows -> both counters advance.
    static BYTE med_payload[3000];
    memset(med_payload, 0x33, sizeof(med_payload));
    wr64(data_desc + 0, (UINT64)(uintptr_t)med_payload);
    wr32(data_desc + 8, (DWORD)sizeof(med_payload));
    CHECK(pEventWriteTransfer(provider, desc, NULL, NULL, 1u, data_desc) == ERROR_SUCCESS);
    CHECK(pEventWriteTransfer(provider, desc, NULL, NULL, 1u, data_desc) == ERROR_SUCCESS);
    CHECK(pEventWriteTransfer(provider, desc, NULL, NULL, 1u, data_desc) == ERROR_NOT_ENOUGH_MEMORY);
    CHECK(pEtwQueryRealtimeConsumer(consumer, &ev_lost, &buf_lost) == ERROR_SUCCESS);
    CHECK(ev_lost == 2u && buf_lost == 1u);

    // Aliased output pointers follow retail write order (EventsLost then BuffersLost).
    ULONG aliased = 0x77777777u;
    CHECK(pEtwQueryRealtimeConsumer(consumer, &aliased, &aliased) == ERROR_SUCCESS);
    CHECK(aliased == 1u);

    // Guard pages: bad second output must leave first output untouched.
    ULONG sentinel = 0x11223344u;
    CHECK(pEtwQueryRealtimeConsumer(consumer, (ULONG *)(void *)noaccess_page, &sentinel) == ERROR_NOACCESS);
    CHECK(pEtwQueryRealtimeConsumer(consumer, &sentinel, (ULONG *)(void *)ro_page) == ERROR_NOACCESS);
    CHECK(sentinel == 0x11223344u);
    BYTE *straddle_u32 = straddle + Z_PAGE_STRIDE - 2u;
    straddle_u32[0] = 0xEEu;
    straddle_u32[1] = 0xDDu;
    CHECK(pEtwQueryRealtimeConsumer(consumer, &sentinel, (ULONG *)(void *)straddle_u32) == ERROR_NOACCESS);
    CHECK(sentinel == 0x11223344u && straddle_u32[0] == 0xEEu && straddle_u32[1] == 0xDDu);

    // Stop session, verify counters persist, drain via ProcessTrace with re-entrant query inside callback.
    CHECK(pStopTraceW(session, NULL, props) == ERROR_SUCCESS);
    CHECK(pEtwQueryRealtimeConsumer(consumer, &ev_lost, &buf_lost) == ERROR_SUCCESS);
    CHECK(ev_lost == 2u && buf_lost == 1u);

    g_etw_consumer = consumer;
    g_etw_cb_hits = 0u;
    g_etw_cb_rc = 0xFFFFFFFFu;
    CHECK(pProcessTrace(&consumer, 1u, NULL, NULL) == ERROR_SUCCESS);
    CHECK(g_etw_cb_hits == 2u && g_etw_cb_rc == ERROR_SUCCESS);
    CHECK(g_etw_cb_ev_lost == 2u && g_etw_cb_buf_lost == 1u);

    CHECK(pCloseTrace(consumer) == ERROR_SUCCESS);
    CHECK(pEtwQueryRealtimeConsumer(consumer, &ev_lost, &buf_lost) == ERROR_INVALID_HANDLE);
    CHECK(pEventUnregister(provider) == ERROR_SUCCESS);

    // =========================================================================
    // 2. I_ScPnPGetServiceName (live status handle, truncation, unaligned, guards)
    // =========================================================================
    HANDLE scm = pOpenSCManagerW(NULL, NULL, Z_SC_MANAGER_ALL_ACCESS);
    CHECK(scm != NULL);

    const WCHAR *kPnPSvc = L"Zero124PnPSvc";
    HANDLE h_pnp = pCreateServiceW(
        scm, kPnPSvc, kPnPSvc, Z_SERVICE_ALL_ACCESS,
        Z_SERVICE_WIN32_OWN_PROCESS, Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL,
        L"C:\\Guest\\zero124_pnp.exe", NULL, NULL, NULL, NULL, NULL);
    CHECK(h_pnp != NULL);

    HANDLE sh_pnp = pRegisterServiceCtrlHandlerExW(kPnPSvc, (void *)guest_svchost_handler_ex, NULL);
    CHECK(sh_pnp != NULL);

    WCHAR pnp_probe[32];
    for (size_t i = 0; i < 32; ++i) {
        pnp_probe[i] = 0x5555u;
    }
    CHECK(pI_ScPnPGetServiceName(NULL, pnp_probe, 32u) == Z_ERROR_SERVICE_NOT_IN_EXE);
    CHECK(pI_ScPnPGetServiceName(scm, pnp_probe, 32u) == Z_ERROR_SERVICE_NOT_IN_EXE);
    CHECK(pI_ScPnPGetServiceName(h_pnp, pnp_probe, 32u) == Z_ERROR_SERVICE_NOT_IN_EXE);
    CHECK(pI_ScPnPGetServiceName((HANDLE)(uintptr_t)0xDEADBEEFu, pnp_probe, 32u) == Z_ERROR_SERVICE_NOT_IN_EXE);
    CHECK(pnp_probe[0] == 0x5555u);

    // Unaligned (+1 byte) wide copy.
    BYTE unaligned_w[64];
    memset(unaligned_w, 0xCC, sizeof(unaligned_w));
    CHECK(pI_ScPnPGetServiceName(sh_pnp, (LPWSTR)(void *)(unaligned_w + 1), 30u) == ERROR_SUCCESS);
    CHECK(unaligned_w[0] == 0xCCu);
    size_t pnp_len = wcslen(kPnPSvc);
    for (size_t i = 0; i <= pnp_len; ++i) {
        CHECK(rd16(unaligned_w + 1u + i * 2u) == (WORD)kPnPSvc[i]);
    }

    // Retail StringCchCopyW truncation & edge counts.
    for (size_t i = 0; i < 32; ++i) {
        pnp_probe[i] = 0x7777u;
    }
    CHECK(pI_ScPnPGetServiceName(sh_pnp, pnp_probe, 5u) == ERROR_SUCCESS);
    CHECK(wcscmp(pnp_probe, L"Zero") == 0 && pnp_probe[5] == 0x7777u);

    for (size_t i = 0; i < 32; ++i) {
        pnp_probe[i] = 0x7777u;
    }
    CHECK(pI_ScPnPGetServiceName(sh_pnp, pnp_probe, 1u) == ERROR_SUCCESS);
    CHECK(pnp_probe[0] == 0u && pnp_probe[1] == 0x7777u);

    CHECK(pI_ScPnPGetServiceName(sh_pnp, NULL, 0u) == ERROR_SUCCESS);
    CHECK(pI_ScPnPGetServiceName(sh_pnp, (LPWSTR)(void *)noaccess_page, 0u) == ERROR_SUCCESS);

    for (size_t i = 0; i < 32; ++i) {
        pnp_probe[i] = 0x7777u;
    }
    CHECK(pI_ScPnPGetServiceName(sh_pnp, pnp_probe, 0x80000000u) == ERROR_SUCCESS);
    CHECK(pnp_probe[0] == 0u && pnp_probe[1] == 0x7777u);
    CHECK(pI_ScPnPGetServiceName(sh_pnp, NULL, 0x80000000u) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScPnPGetServiceName(sh_pnp, (LPWSTR)(void *)ro_page, 0x80000000u) == ERROR_NOACCESS);

    // NULL and 0x4000-stride guard pages.
    CHECK(pI_ScPnPGetServiceName(sh_pnp, NULL, 16u) == ERROR_INVALID_PARAMETER);
    CHECK(pI_ScPnPGetServiceName(sh_pnp, (LPWSTR)(void *)noaccess_page, 16u) == ERROR_NOACCESS);
    CHECK(pI_ScPnPGetServiceName(sh_pnp, (LPWSTR)(void *)ro_page, 16u) == ERROR_NOACCESS);
    BYTE *edge_w = straddle + Z_PAGE_STRIDE - 4u;
    CHECK(pI_ScPnPGetServiceName(sh_pnp, (LPWSTR)(void *)edge_w, 2u) == ERROR_SUCCESS);
    CHECK(rd16(edge_w) == (WORD)L'Z' && rd16(edge_w + 2u) == 0u);
    wr32(edge_w, 0x13572468u);
    CHECK(pI_ScPnPGetServiceName(sh_pnp, (LPWSTR)(void *)edge_w, 3u) == ERROR_NOACCESS);
    CHECK(rd32(edge_w) == 0x13572468u);

    // Deleting service invalidates stale SERVICE_STATUS_HANDLE.
    CHECK(pDeleteService(h_pnp));
    CHECK(pCloseServiceHandle(h_pnp));
    CHECK(pI_ScPnPGetServiceName(sh_pnp, pnp_probe, 32u) == Z_ERROR_SERVICE_NOT_IN_EXE);

    // =========================================================================
    // 3. I_RegisterSvchostNotificationCallback (live dispatcher + 0x60 gating)
    // =========================================================================
    CHECK(pI_RegisterSvchostNotificationCallback((fn_SVCHOST_NOTIFY_CB)(void *)noaccess_page) == ERROR_INVALID_PARAMETER);
    CHECK(pI_RegisterSvchostNotificationCallback((fn_SVCHOST_NOTIFY_CB)(void *)straddle) == ERROR_INVALID_PARAMETER);
    CHECK(pI_RegisterSvchostNotificationCallback(guest_svchost_notify_cb) == ERROR_SUCCESS);
    CHECK(pI_RegisterSvchostNotificationCallback((fn_SVCHOST_NOTIFY_CB)(void *)ro_page) == ERROR_INVALID_PARAMETER);

    HANDLE h_svchost = pCreateServiceW(
        scm, g_kSvchostSvc, g_kSvchostSvc, Z_SERVICE_ALL_ACCESS,
        Z_SERVICE_WIN32_OWN_PROCESS, Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL,
        L"C:\\Guest\\zero124_svchost.exe", NULL, NULL, NULL, NULL, NULL);
    CHECK(h_svchost != NULL);
    g_svc_handle = h_svchost;

    g_ready_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    g_stop_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(g_ready_event != NULL && g_stop_event != NULL);

    HANDLE disp_thread = CreateThread(NULL, 0, guest_dispatcher_thread, NULL, 0, NULL);
    CHECK(disp_thread != NULL);
    CHECK(WaitForSingleObject(g_ready_event, 5000u) == WAIT_OBJECT_0);

    Z_SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));

    // Mode 0: callback suppresses 0x60; checks live available memory & lock-free re-entrant calls.
    g_svc_mode = 0u;
    g_svc_cb_hits = 0u;
    g_svc_cb_code = 0u;
    g_svc_cb_avail = 0u;
    g_svc_cb_name_ok = 0u;
    g_svc_cb_pnp_rc = 0xFFFFFFFFu;
    g_svc_cb_rereg_rc = 0xFFFFFFFFu;
    g_svc_cb_query_ok = 0u;
    g_handler_low_hits = 0u;
    CHECK(pControlService(h_svchost, Z_SERVICE_CONTROL_LOWRESOURCES, &st));
    CHECK(g_svc_cb_hits == 1u);
    CHECK(g_svc_cb_code == Z_SERVICE_CONTROL_LOWRESOURCES);
    CHECK(g_svc_cb_avail > 0u);
    CHECK(g_svc_cb_name_ok == 1u);
    CHECK(g_svc_cb_pnp_rc == ERROR_SUCCESS);
    CHECK(g_svc_cb_query_ok == 1u);
    CHECK(g_svc_cb_rereg_rc == ERROR_SUCCESS);
    CHECK(g_handler_low_hits == 0u);

    // Mode 1: callback sets bForwardControl = 1 and returns ERROR_SUCCESS -> HandlerEx receives 0x60.
    g_svc_mode = 1u;
    CHECK(pControlService(h_svchost, Z_SERVICE_CONTROL_LOWRESOURCES, &st));
    CHECK(g_svc_cb_hits == 2u && g_handler_low_hits == 1u);

    // Mode 2: non-zero callback return suppresses forwarding even with bForwardControl = 1.
    g_svc_mode = 2u;
    CHECK(pControlService(h_svchost, Z_SERVICE_CONTROL_LOWRESOURCES, &st));
    CHECK(g_svc_cb_hits == 3u && g_handler_low_hits == 1u);

    // Mode 3: recursive 0x60 inside callback is suppressed by reentrancy guard.
    g_svc_mode = 3u;
    CHECK(pControlService(h_svchost, Z_SERVICE_CONTROL_LOWRESOURCES, &st));
    CHECK(g_svc_cb_hits == 4u && g_handler_low_hits == 1u);

    // Clear callback -> 0x60 forwards directly to HandlerEx.
    CHECK(pI_RegisterSvchostNotificationCallback(NULL) == ERROR_SUCCESS);
    CHECK(pControlService(h_svchost, Z_SERVICE_CONTROL_LOWRESOURCES, &st));
    CHECK(g_svc_cb_hits == 4u && g_handler_low_hits == 2u);

    // Clean shutdown and fixture teardown.
    CHECK(pControlService(h_svchost, Z_SERVICE_CONTROL_STOP, &st));
    CHECK(WaitForSingleObject(disp_thread, 5000u) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(disp_thread, &exit_code) && exit_code == 0u);
    CHECK(CloseHandle(disp_thread));
    CHECK(CloseHandle(g_ready_event));
    CHECK(CloseHandle(g_stop_event));
    CHECK(pDeleteService(h_svchost));
    CHECK(pCloseServiceHandle(h_svchost));
    CHECK(pCloseServiceHandle(scm));

    CHECK(VirtualFree(straddle, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(noaccess_page, 0, MEM_RELEASE));
    CHECK(FreeLibrary(sec));
    CHECK(FreeLibrary(adv));

    puts("PASS zero_event124");
    return 0;
}
