#undef _WIN32_WINNT
#include "check.h"
#include <winsvc.h>
#include <ntsecapi.h>
#include <evntrace.h>
#include <evntcons.h>
#include <stddef.h>

typedef struct {
    DWORD length;
    DWORD maximum_length;
    unsigned char *buffer;
} ustring_t;

typedef BOOL (WINAPI *enum_group_a_fn)(
    SC_HANDLE, DWORD, DWORD, LPBYTE, DWORD, LPDWORD, LPDWORD, LPDWORD, LPCSTR);
typedef LONG (WINAPI *sysfn032_fn)(ustring_t *, const ustring_t *);
typedef BOOL (WINAPI *query_dyn_fn)(SERVICE_STATUS_HANDLE, DWORD, PVOID *);
typedef DWORD (WINAPI *get_svc_dir_fn)(SERVICE_STATUS_HANDLE, DWORD, LPWSTR, DWORD, LPDWORD);
typedef DWORD (WINAPI *get_svc_reg_fn)(SERVICE_STATUS_HANDLE, DWORD, DWORD, PHKEY);
typedef VOID (CALLBACK *sc_notify_cb)(DWORD, PVOID);
typedef DWORD (WINAPI *sub_sc_fn)(SC_HANDLE, DWORD, sc_notify_cb, PVOID, PVOID *);
typedef VOID (WINAPI *unsub_sc_fn)(PVOID);
typedef LONG (WINAPI *lsa_open_local_fn)(PLSA_OBJECT_ATTRIBUTES, ACCESS_MASK, HANDLE *);
typedef LONG (WINAPI *lsa_close_fn)(HANDLE);
typedef LONG (WINAPI *lsa_free_fn)(PVOID);
typedef LONG (WINAPI *lsa_domain_fn)(HANDLE, DWORD, PVOID *);
typedef LONG (WINAPI *lsa_names_fn)(HANDLE, ULONG, ULONG, PLSA_UNICODE_STRING, PLSA_REFERENCED_DOMAIN_LIST *, PLSA_TRANSLATED_SID2 *);
typedef LONG (WINAPI *lsa_sids_fn)(HANDLE, ULONG, PSID *, PLSA_REFERENCED_DOMAIN_LIST *, PLSA_TRANSLATED_NAME *);

_Static_assert(sizeof(SERVICE_CONTROL_STATUS_REASON_PARAMSA) == 56, "Win64 reason params A size");
_Static_assert(sizeof(SERVICE_CONTROL_STATUS_REASON_PARAMSW) == 56, "Win64 reason params W size");
_Static_assert(offsetof(SERVICE_CONTROL_STATUS_REASON_PARAMSW, ServiceStatus) == 16, "ServiceStatus offset");
_Static_assert(sizeof(ETW_TRACE_PARTITION_INFORMATION) == 48, "ETW partition info size");
_Static_assert(sizeof(TRACE_VERSION_INFO) == 8, "TRACE_VERSION_INFO size");

static volatile LONG g_ctrl_seen = 0;
static volatile LONG g_notify_mask = 0;
static HANDLE g_notify_event = NULL;

static DWORD WINAPI svc_ctrl_ex(DWORD ctrl, DWORD ev, LPVOID data, LPVOID ctx) {
    (void)ev;
    (void)data;
    (void)ctx;
    InterlockedExchange(&g_ctrl_seen, (LONG)ctrl);
    return NO_ERROR;
}

static VOID CALLBACK sc_change_cb(DWORD notify, PVOID ctx) {
    (void)ctx;
    InterlockedOr(&g_notify_mask, (LONG)notify);
    if (g_notify_event) SetEvent(g_notify_event);
}

static ULONG WINAPI etw_buf_cb(PEVENT_TRACE_LOGFILEA log) {
    (void)log;
    return 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE adv = LoadLibraryA("advapi32.dll");
    HMODULE sec = LoadLibraryA("sechost.dll");
    CHECK(adv && sec);

    /* 1. advapi32: EnumServiceGroupA & SystemFunction033 */
    enum_group_a_fn pEnumServiceGroupA = (void *)GetProcAddress(adv, "EnumServiceGroupA");
    sysfn032_fn pSysFn032 = (void *)GetProcAddress(adv, "SystemFunction032");
    sysfn032_fn pSysFn033 = (void *)GetProcAddress(adv, "SystemFunction033");
    CHECK(pEnumServiceGroupA && pSysFn032 && pSysFn033);

    unsigned char payload[16] = "GuestLocalRC4!!";
    unsigned char key_bytes[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    ustring_t data = {15, 16, payload};
    ustring_t key = {8, 8, key_bytes};
    CHECK(pSysFn032(&data, &key) == 0);
    CHECK(memcmp(payload, "GuestLocalRC4!!", 15) != 0);
    CHECK(pSysFn033(&data, &key) == 0);
    CHECK(memcmp(payload, "GuestLocalRC4!!", 15) == 0);

    /* 2. sechost: ControlServiceExA/W, QueryServiceDynamicInformation,
       GetServiceDirectory, GetServiceRegistryStateKey,
       Subscribe/UnsubscribeServiceChangeNotifications */
    __typeof__(&OpenSCManagerA) pOpenSCM = (void *)GetProcAddress(adv, "OpenSCManagerA");
    __typeof__(&CreateServiceA) pCreateSvc = (void *)GetProcAddress(adv, "CreateServiceA");
    __typeof__(&DeleteService) pDeleteSvc = (void *)GetProcAddress(adv, "DeleteService");
    __typeof__(&CloseServiceHandle) pCloseSvc = (void *)GetProcAddress(adv, "CloseServiceHandle");
    __typeof__(&RegisterServiceCtrlHandlerExA) pRegCtrl = (void *)GetProcAddress(adv, "RegisterServiceCtrlHandlerExA");
    __typeof__(&SetServiceStatus) pSetStatus = (void *)GetProcAddress(adv, "SetServiceStatus");
    __typeof__(&ControlServiceExA) pCtrlExA = (void *)GetProcAddress(sec, "ControlServiceExA");
    __typeof__(&ControlServiceExW) pCtrlExW = (void *)GetProcAddress(sec, "ControlServiceExW");
    query_dyn_fn pQueryDyn = (void *)GetProcAddress(sec, "QueryServiceDynamicInformation");
    get_svc_dir_fn pGetSvcDir = (void *)GetProcAddress(sec, "GetServiceDirectory");
    get_svc_reg_fn pGetSvcReg = (void *)GetProcAddress(sec, "GetServiceRegistryStateKey");
    sub_sc_fn pSubSc = (void *)GetProcAddress(sec, "SubscribeServiceChangeNotifications");
    unsub_sc_fn pUnsubSc = (void *)GetProcAddress(sec, "UnsubscribeServiceChangeNotifications");
    __typeof__(&RegCloseKey) pRegClose = (void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(pOpenSCM && pCreateSvc && pDeleteSvc && pCloseSvc && pRegCtrl && pSetStatus);
    CHECK(pCtrlExA && pCtrlExW && pQueryDyn && pGetSvcDir && pGetSvcReg && pSubSc && pUnsubSc && pRegClose);

    SC_HANDLE scm = pOpenSCM(NULL, NULL, SC_MANAGER_ALL_ACCESS);
    CHECK(scm);
    SC_HANDLE svc = pCreateSvc(
        scm, "WineLocalSvc", "Wine Local Svc", SERVICE_ALL_ACCESS,
        SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL,
        "C:\\Local\\svc.exe", "WineGrp", NULL, NULL, NULL, NULL);
    CHECK(svc);

    DWORD needed = 0, returned = 0;
    CHECK(!pEnumServiceGroupA(scm, SERVICE_WIN32, SERVICE_STATE_ALL, NULL, 0, &needed, &returned, NULL, "WineGrp"));
    CHECK(GetLastError() == ERROR_MORE_DATA && needed >= sizeof(ENUM_SERVICE_STATUSA));
    unsigned char enum_raw[512];
    memset(enum_raw, 0xa5, sizeof(enum_raw));
    CHECK(needed + 2 < sizeof(enum_raw));
    CHECK(pEnumServiceGroupA(scm, SERVICE_WIN32, SERVICE_STATE_ALL, enum_raw + 1, needed, &needed, &returned, NULL, "WineGrp"));
    CHECK(returned == 1 && enum_raw[needed + 1] == 0xa5);
    ENUM_SERVICE_STATUSA st_row;
    memcpy(&st_row, enum_raw + 1, sizeof(st_row));
    CHECK(strcmp(st_row.lpServiceName, "WineLocalSvc") == 0);
    CHECK(!pEnumServiceGroupA(scm, SERVICE_WIN32, SERVICE_STATE_ALL, enum_raw + 1, needed, &needed, &returned, NULL, "NoSuchGrp"));
    CHECK(GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST);

    SERVICE_STATUS_HANDLE sh = pRegCtrl("WineLocalSvc", svc_ctrl_ex, NULL);
    CHECK(sh);
    g_notify_event = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(g_notify_event);
    PVOID sc_sub = NULL;
    CHECK(pSubSc(svc, 2, sc_change_cb, NULL, &sc_sub) == ERROR_SUCCESS && sc_sub);

    SERVICE_STATUS running;
    memset(&running, 0, sizeof(running));
    running.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    running.dwCurrentState = SERVICE_RUNNING;
    running.dwControlsAccepted = SERVICE_ACCEPT_STOP;
    CHECK(pSetStatus(sh, &running));
    CHECK(WaitForSingleObject(g_notify_event, 5000) == WAIT_OBJECT_0);
    CHECK((g_notify_mask & SERVICE_NOTIFY_RUNNING) != 0);

    unsigned char ctrl_raw[64];
    memset(ctrl_raw, 0, sizeof(ctrl_raw));
    SERVICE_CONTROL_STATUS_REASON_PARAMSA pa;
    memset(&pa, 0, sizeof(pa));
    pa.dwReason = SERVICE_STOP_REASON_FLAG_PLANNED | SERVICE_STOP_REASON_MAJOR_APPLICATION;
    pa.pszComment = "guest planned check";
    memcpy(ctrl_raw + 1, &pa, sizeof(pa));
    CHECK(pCtrlExA(svc, SERVICE_CONTROL_STOP, SERVICE_CONTROL_STATUS_REASON_INFO, ctrl_raw + 1));
    CHECK(g_ctrl_seen == SERVICE_CONTROL_STOP);
    memcpy(&pa, ctrl_raw + 1, sizeof(pa));
    CHECK(pa.ServiceStatus.dwCurrentState == SERVICE_RUNNING);

    SERVICE_CONTROL_STATUS_REASON_PARAMSW pw;
    memset(&pw, 0, sizeof(pw));
    pw.pszComment = L"wide check";
    CHECK(pCtrlExW(svc, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_STATUS_REASON_INFO, &pw));
    CHECK(g_ctrl_seen == SERVICE_CONTROL_INTERROGATE);
    CHECK(!pCtrlExW(svc, SERVICE_CONTROL_INTERROGATE, 99, &pw) && GetLastError() == ERROR_INVALID_LEVEL);

    PVOID dyn_buf = NULL;
    CHECK(pQueryDyn(sh, SERVICE_DYNAMIC_INFORMATION_LEVEL_START_REASON, &dyn_buf) && dyn_buf);
    CHECK(*(DWORD *)dyn_buf == SERVICE_START_REASON_AUTO);
    CHECK(LocalFree(dyn_buf) == NULL);
    CHECK(!pQueryDyn(sh, 99, &dyn_buf) && GetLastError() == ERROR_INVALID_PARAMETER);

    DWORD dir_chars = 0;
    CHECK(pGetSvcDir(sh, 0, NULL, 0, &dir_chars) == ERROR_INSUFFICIENT_BUFFER && dir_chars > 10 && dir_chars < 260);
    WCHAR dir_buf[260];
    CHECK(pGetSvcDir(sh, 0, dir_buf, dir_chars, &dir_chars) == ERROR_SUCCESS);
    CHECK(wcsstr(dir_buf, L"WineLocalSvc") != NULL);
    CHECK(pGetSvcDir(sh, 1, dir_buf, 260, &dir_chars) == ERROR_INVALID_PARAMETER);

    HKEY state_key = NULL;
    CHECK(pGetSvcReg(sh, 1, KEY_READ | KEY_WRITE, &state_key) == ERROR_SUCCESS && state_key);
    CHECK(pRegClose(state_key) == ERROR_SUCCESS);
    CHECK(pGetSvcReg(sh, 2, KEY_READ, &state_key) == ERROR_INVALID_PARAMETER);

    pUnsubSc(sc_sub);
    CloseHandle(g_notify_event);
    CHECK(pDeleteSvc(svc) && pCloseSvc(svc) && pCloseSvc(scm));

    /* 3. sechost: Audit catalog metadata & AuditFree */
    __typeof__(&AuditEnumerateCategories) pAuditCats = (void *)GetProcAddress(sec, "AuditEnumerateCategories");
    __typeof__(&AuditEnumerateSubCategories) pAuditSubs = (void *)GetProcAddress(sec, "AuditEnumerateSubCategories");
    __typeof__(&AuditLookupCategoryNameW) pAuditCatName = (void *)GetProcAddress(sec, "AuditLookupCategoryNameW");
    __typeof__(&AuditLookupSubCategoryNameW) pAuditSubName = (void *)GetProcAddress(sec, "AuditLookupSubCategoryNameW");
    __typeof__(&AuditFree) pAuditFree = (void *)GetProcAddress(sec, "AuditFree");
    CHECK(pAuditCats && pAuditSubs && pAuditCatName && pAuditSubName && pAuditFree);

    GUID *cats = NULL;
    ULONG cat_count = 0;
    CHECK(pAuditCats(&cats, &cat_count) && cat_count == 9 && cats);
    LPWSTR cat_name = NULL;
    CHECK(pAuditCatName(&cats[0], &cat_name) && cat_name && wcscmp(cat_name, L"System") == 0);
    pAuditFree(cat_name);

    GUID *subs = NULL;
    ULONG sub_count = 0;
    CHECK(pAuditSubs(&cats[0], FALSE, &subs, &sub_count) && sub_count == 5 && subs);
    LPWSTR sub_name = NULL;
    CHECK(pAuditSubName(&subs[0], &sub_name) && sub_name && wcscmp(sub_name, L"Security State Change") == 0);
    pAuditFree(sub_name);
    pAuditFree(subs);

    GUID *all_subs = NULL;
    ULONG all_count = 0;
    CHECK(pAuditSubs(NULL, TRUE, &all_subs, &all_count) && all_count == 59 && all_subs);
    pAuditFree(all_subs);
    pAuditFree(cats);
    pAuditFree(NULL);

    GUID bogus = {0xffffffffu, 0xffff, 0xffff, {1, 2, 3, 4, 5, 6, 7, 8}};
    CHECK(!pAuditCatName(&bogus, &cat_name) && GetLastError() == ERROR_FILE_NOT_FOUND);

    /* 4. sechost: EventAccessControl / EventAccessQuery / EventAccessRemove */
    __typeof__(&EventAccessControl) pEvtCtrl = (void *)GetProcAddress(sec, "EventAccessControl");
    __typeof__(&EventAccessQuery) pEvtQuery = (void *)GetProcAddress(sec, "EventAccessQuery");
    __typeof__(&EventAccessRemove) pEvtRemove = (void *)GetProcAddress(sec, "EventAccessRemove");
    __typeof__(&IsValidSecurityDescriptor) pValidSd = (void *)GetProcAddress(adv, "IsValidSecurityDescriptor");
    CHECK(pEvtCtrl && pEvtQuery && pEvtRemove && pValidSd);

    GUID etw_guid = {0x11223344u, 0x5566, 0x7788, {1, 2, 3, 4, 5, 6, 7, 8}};
    ULONG sd_len = 0;
    CHECK(pEvtQuery(&etw_guid, NULL, &sd_len) == ERROR_MORE_DATA && sd_len >= 20 && sd_len < 512);
    unsigned char sd_buf[512];
    ULONG sd_cap = sd_len;
    CHECK(pEvtQuery(&etw_guid, sd_buf + 1, &sd_cap) == ERROR_SUCCESS && pValidSd(sd_buf + 1));

    unsigned char world_sid[12] = {1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0};
    CHECK(pEvtCtrl(&etw_guid, EventSecuritySetDACL, (PSID)world_sid, 0x0800, TRUE) == ERROR_SUCCESS);
    CHECK(pEvtCtrl(&etw_guid, EventSecurityAddDACL, (PSID)world_sid, 0x0001, FALSE) == ERROR_SUCCESS);
    sd_len = 0;
    CHECK(pEvtQuery(&etw_guid, NULL, &sd_len) == ERROR_MORE_DATA && sd_len < 512);
    CHECK(pEvtQuery(&etw_guid, sd_buf, &sd_len) == ERROR_SUCCESS && pValidSd(sd_buf));
    CHECK(pEvtRemove(&etw_guid) == ERROR_SUCCESS);
    CHECK(pEvtCtrl(&etw_guid, 99, (PSID)world_sid, 1, TRUE) == ERROR_INVALID_PARAMETER);

    /* 5. sechost: TraceQueryInformation & QueryTraceProcessingHandle */
    __typeof__(&StartTraceA) pStartTrace = (void *)GetProcAddress(adv, "StartTraceA");
    __typeof__(&StopTraceA) pStopTrace = (void *)GetProcAddress(adv, "StopTraceA");
    __typeof__(&TraceSetInformation) pTraceSet = (void *)GetProcAddress(adv, "TraceSetInformation");
    __typeof__(&TraceQueryInformation) pTraceQuery = (void *)GetProcAddress(sec, "TraceQueryInformation");
    __typeof__(&OpenTraceA) pOpenTrace = (void *)GetProcAddress(adv, "OpenTraceA");
    __typeof__(&CloseTrace) pCloseTrace = (void *)GetProcAddress(adv, "CloseTrace");
    __typeof__(&QueryTraceProcessingHandle) pQueryProc = (void *)GetProcAddress(sec, "QueryTraceProcessingHandle");
    CHECK(pStartTrace && pStopTrace && pTraceSet && pTraceQuery && pOpenTrace && pCloseTrace && pQueryProc);

    unsigned char props_buf[sizeof(EVENT_TRACE_PROPERTIES) + 128];
    memset(props_buf, 0, sizeof(props_buf));
    EVENT_TRACE_PROPERTIES *props = (void *)props_buf;
    props->Wnode.BufferSize = sizeof(props_buf);
    props->Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props->LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    props->LoggerNameOffset = sizeof(EVENT_TRACE_PROPERTIES);
    TRACEHANDLE sess = 0;
    CHECK(pStartTrace(&sess, "WineTraceQuerySess", props) == ERROR_SUCCESS);

    TRACE_VERSION_INFO tvi = {0, 0};
    ULONG ret_len = 0;
    CHECK(pTraceQuery(0, TraceVersionInfo, &tvi, 4, &ret_len) == ERROR_BAD_LENGTH && ret_len == 8);
    CHECK(pTraceQuery(0, TraceVersionInfo, &tvi, sizeof(tvi), &ret_len) == ERROR_SUCCESS && tvi.EtwTraceProcessingVersion == 1);
    CHECK(pTraceSet(sess, TraceSetDisallowList, &etw_guid, sizeof(etw_guid)) == ERROR_SUCCESS);
    GUID out_guid;
    memset(&out_guid, 0, sizeof(out_guid));
    CHECK(pTraceQuery(sess, TraceDisallowListQuery, &out_guid, sizeof(out_guid), &ret_len) == ERROR_SUCCESS);
    CHECK(ret_len == sizeof(GUID) && memcmp(&out_guid, &etw_guid, sizeof(GUID)) == 0);

    EVENT_TRACE_LOGFILEA logf;
    memset(&logf, 0, sizeof(logf));
    logf.LoggerName = "WineTraceQuerySess";
    logf.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME;
    logf.BufferCallback = etw_buf_cb;
    TRACEHANDLE proc_h = pOpenTrace(&logf);
    CHECK(proc_h != INVALID_PROCESSTRACE_HANDLE);
    ETW_TRACE_PARTITION_INFORMATION part;
    memset(&part, 0, sizeof(part));
    CHECK(pQueryProc(proc_h, EtwQueryPartitionInformation, NULL, 0, &part, 8, &ret_len) == ERROR_BAD_LENGTH && ret_len == 48);
    CHECK(pQueryProc(proc_h, EtwQueryPartitionInformation, NULL, 0, &part, sizeof(part), &ret_len) == ERROR_SUCCESS);
    CHECK(part.PartitionType == 1 && ret_len == 48);
    CHECK(pCloseTrace(proc_h) == ERROR_SUCCESS);
    CHECK(pStopTrace(sess, NULL, props) == ERROR_SUCCESS);

    /* 6. sechost: LsaLookup* local policy/domain/name/SID helpers */
    lsa_open_local_fn pLsaOpen = (void *)GetProcAddress(sec, "LsaLookupOpenLocalPolicy");
    lsa_close_fn pLsaClose = (void *)GetProcAddress(sec, "LsaLookupClose");
    lsa_free_fn pLsaFree = (void *)GetProcAddress(sec, "LsaLookupFreeMemory");
    lsa_domain_fn pLsaDom = (void *)GetProcAddress(sec, "LsaLookupGetDomainInfo");
    lsa_names_fn pLsaNames = (void *)GetProcAddress(sec, "LsaLookupTranslateNames");
    lsa_sids_fn pLsaSids = (void *)GetProcAddress(sec, "LsaLookupTranslateSids");
    CHECK(pLsaOpen && pLsaClose && pLsaFree && pLsaDom && pLsaNames && pLsaSids);

    LSA_OBJECT_ATTRIBUTES lsa_attrs;
    memset(&lsa_attrs, 0, sizeof(lsa_attrs));
    HANDLE pol = NULL;
    CHECK(pLsaOpen(&lsa_attrs, POLICY_VIEW_LOCAL_INFORMATION | POLICY_LOOKUP_NAMES, &pol) == 0 && pol);
    PVOID dom_info = NULL;
    CHECK(pLsaDom(pol, 5, &dom_info) == 0 && dom_info);
    CHECK(pLsaFree(dom_info) == 0);
    CHECK(pLsaDom(pol, 99, &dom_info) != 0);

    WCHAR acct_buf[] = L"Everyone";
    LSA_UNICODE_STRING uname = {16, 18, acct_buf};
    PLSA_REFERENCED_DOMAIN_LIST ref_dom = NULL;
    PLSA_TRANSLATED_SID2 tsids = NULL;
    CHECK(pLsaNames(pol, 0, 1, &uname, &ref_dom, &tsids) == 0 && ref_dom && tsids && tsids[0].Sid);
    PSID sid_arr[1] = {tsids[0].Sid};
    PLSA_REFERENCED_DOMAIN_LIST ref_dom2 = NULL;
    PLSA_TRANSLATED_NAME tnames = NULL;
    CHECK(pLsaSids(pol, 1, sid_arr, &ref_dom2, &tnames) == 0 && ref_dom2 && tnames);
    CHECK(pLsaFree(ref_dom2) == 0 && pLsaFree(tnames) == 0);
    CHECK(pLsaFree(ref_dom) == 0 && pLsaFree(tsids) == 0);
    CHECK(pLsaClose(pol) == 0);

    puts("PASS services");
    return 0;
}
