#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef DWORD (WINAPI *PFN_WaitServiceState)(SC_HANDLE, DWORD, DWORD, HANDLE);
typedef DWORD (WINAPI *PFN_NotifyServiceStatusChange)(SC_HANDLE, DWORD, PSERVICE_NOTIFYW);
typedef DWORD (WINAPI *PFN_I_QueryTagInformation)(LPCWSTR, DWORD, PVOID);

typedef SC_HANDLE (WINAPI *PFN_OpenSCManagerW)(LPCWSTR, LPCWSTR, DWORD);
typedef SC_HANDLE (WINAPI *PFN_CreateServiceW)(
    SC_HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD,
    LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef SC_HANDLE (WINAPI *PFN_OpenServiceW)(SC_HANDLE, LPCWSTR, DWORD);
typedef BOOL (WINAPI *PFN_DeleteService)(SC_HANDLE);
typedef BOOL (WINAPI *PFN_CloseServiceHandle)(SC_HANDLE);
typedef SERVICE_STATUS_HANDLE (WINAPI *PFN_RegisterServiceCtrlHandlerW)(LPCWSTR, LPHANDLER_FUNCTION);
typedef BOOL (WINAPI *PFN_SetServiceStatus)(SERVICE_STATUS_HANDLE, LPSERVICE_STATUS);

#define TAG_LEVEL_NAME_FROM_TAG 1u
#define TAG_LEVEL_NAMES_REFERENCING_MODULE 2u
#define TAG_LEVEL_NAME_TAG_MAPPING 3u
#define TAG_TYPE_SERVICE 1u

typedef struct _TAG_NAME_FROM_TAG_IN {
    DWORD dwPid;
    DWORD dwTag;
} TAG_NAME_FROM_TAG_IN;

typedef struct _TAG_NAME_FROM_TAG_OUT {
    DWORD eTagType;
    LPWSTR pszName;
} TAG_NAME_FROM_TAG_OUT;

typedef struct _TAG_NAME_FROM_TAG {
    TAG_NAME_FROM_TAG_IN InParams;
    TAG_NAME_FROM_TAG_OUT OutParams;
} TAG_NAME_FROM_TAG;

typedef struct _TAG_NAMES_REF_MOD_IN {
    DWORD dwPid;
    LPWSTR pszModule;
} TAG_NAMES_REF_MOD_IN;

typedef struct _TAG_NAMES_REF_MOD_OUT {
    DWORD eTagType;
    LPWSTR pmszNames;
} TAG_NAMES_REF_MOD_OUT;

typedef struct _TAG_NAMES_REF_MOD {
    TAG_NAMES_REF_MOD_IN InParams;
    TAG_NAMES_REF_MOD_OUT OutParams;
} TAG_NAMES_REF_MOD;

typedef struct _TAG_MAPPING_IN {
    DWORD dwPid;
} TAG_MAPPING_IN;

typedef struct _TAG_MAPPING_ELEMENT {
    DWORD eTagType;
    DWORD dwTag;
    LPWSTR pszName;
    LPWSTR pszGroupName;
} TAG_MAPPING_ELEMENT;

typedef struct _TAG_MAPPING_OUT {
    DWORD cElements;
    TAG_MAPPING_ELEMENT *pNameTagMappingElements;
} TAG_MAPPING_OUT;

typedef struct _TAG_MAPPING {
    TAG_MAPPING_IN InParams;
    TAG_MAPPING_OUT *pOutParams;
} TAG_MAPPING;

_Static_assert(sizeof(SERVICE_NOTIFYW) == 80, "SERVICE_NOTIFYW size");
_Static_assert(sizeof(TAG_NAME_FROM_TAG) == 24, "TAG_NAME_FROM_TAG size");
_Static_assert(offsetof(TAG_NAME_FROM_TAG, OutParams) == 8, "TAG_NAME_FROM_TAG OutParams");
_Static_assert(offsetof(TAG_NAME_FROM_TAG, OutParams.pszName) == 16, "TAG_NAME_FROM_TAG pszName");
_Static_assert(sizeof(TAG_NAMES_REF_MOD) == 32, "TAG_NAMES_REF_MOD size");
_Static_assert(offsetof(TAG_NAMES_REF_MOD, InParams.pszModule) == 8, "TAG_NAMES_REF_MOD pszModule");
_Static_assert(offsetof(TAG_NAMES_REF_MOD, OutParams.pmszNames) == 24, "TAG_NAMES_REF_MOD pmszNames");
_Static_assert(sizeof(TAG_MAPPING_ELEMENT) == 24, "TAG_MAPPING_ELEMENT size");
_Static_assert(offsetof(TAG_MAPPING_ELEMENT, pszGroupName) == 16, "TAG_MAPPING_ELEMENT pszGroupName");
_Static_assert(sizeof(TAG_MAPPING_OUT) == 16, "TAG_MAPPING_OUT size");
_Static_assert(sizeof(TAG_MAPPING) == 16, "TAG_MAPPING size");
_Static_assert(offsetof(TAG_MAPPING, pOutParams) == 8, "TAG_MAPPING pOutParams");

static PFN_SetServiceStatus g_SetServiceStatus;
static PFN_DeleteService g_DeleteService;
static volatile LONG g_notify_hits;

static VOID WINAPI dummy_ctrl_handler(DWORD ctrl) {
    (void)ctrl;
}

static VOID CALLBACK on_svc_notify(PVOID param) {
    PSERVICE_NOTIFYW n = (PSERVICE_NOTIFYW)param;
    if (n && n->pContext == &g_notify_hits) {
        InterlockedIncrement(&g_notify_hits);
    }
}

typedef struct _STATE_TASK {
    SERVICE_STATUS_HANDLE status_handle;
    DWORD target_state;
} STATE_TASK;

static DWORD WINAPI set_state_worker(LPVOID arg) {
    STATE_TASK *task = (STATE_TASK *)arg;
    Sleep(20);
    SERVICE_STATUS st;
    memset(&st, 0, sizeof(st));
    st.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    st.dwCurrentState = task->target_state;
    g_SetServiceStatus(task->status_handle, &st);
    return 0;
}

static DWORD WINAPI signal_event_worker(LPVOID arg) {
    Sleep(20);
    SetEvent((HANDLE)arg);
    return 0;
}

static DWORD WINAPI delete_service_worker(LPVOID arg) {
    Sleep(20);
    g_DeleteService((SC_HANDLE)arg);
    return 0;
}

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    CHECK(adv && sec && is_port_builtin(adv) && is_port_builtin(sec));

    PFN_WaitServiceState pWaitServiceState =
        (PFN_WaitServiceState)(void *)GetProcAddress(sec, "WaitServiceState");
    PFN_NotifyServiceStatusChange pNotifyServiceStatusChange =
        (PFN_NotifyServiceStatusChange)(void *)GetProcAddress(sec, "NotifyServiceStatusChange");
    PFN_I_QueryTagInformation pI_QueryTagInformation =
        (PFN_I_QueryTagInformation)(void *)GetProcAddress(sec, "I_QueryTagInformation");
    CHECK(pWaitServiceState && pNotifyServiceStatusChange && pI_QueryTagInformation);
    CHECK(GetProcAddress(adv, "WaitServiceState"));
    CHECK(GetProcAddress(adv, "NotifyServiceStatusChange"));
    CHECK(GetProcAddress(adv, "I_QueryTagInformation"));

    PFN_OpenSCManagerW pOpenSCManagerW =
        (PFN_OpenSCManagerW)(void *)GetProcAddress(adv, "OpenSCManagerW");
    PFN_CreateServiceW pCreateServiceW =
        (PFN_CreateServiceW)(void *)GetProcAddress(adv, "CreateServiceW");
    PFN_OpenServiceW pOpenServiceW =
        (PFN_OpenServiceW)(void *)GetProcAddress(adv, "OpenServiceW");
    g_DeleteService = (PFN_DeleteService)(void *)GetProcAddress(adv, "DeleteService");
    PFN_CloseServiceHandle pCloseServiceHandle =
        (PFN_CloseServiceHandle)(void *)GetProcAddress(adv, "CloseServiceHandle");
    PFN_RegisterServiceCtrlHandlerW pRegisterServiceCtrlHandlerW =
        (PFN_RegisterServiceCtrlHandlerW)(void *)GetProcAddress(adv, "RegisterServiceCtrlHandlerW");
    g_SetServiceStatus = (PFN_SetServiceStatus)(void *)GetProcAddress(adv, "SetServiceStatus");
    CHECK(pOpenSCManagerW && pCreateServiceW && pOpenServiceW && g_DeleteService &&
          pCloseServiceHandle && pRegisterServiceCtrlHandlerW && g_SetServiceStatus);

    SC_HANDLE scm = pOpenSCManagerW(NULL, NULL, SC_MANAGER_ALL_ACCESS);
    CHECK(scm);

    LPCWSTR name1 = L"ZeroSvcMore_One";
    LPCWSTR name2 = L"ZeroSvcMore_Two";
    SC_HANDLE svc1 = pCreateServiceW(
        scm, name1, name1, SERVICE_ALL_ACCESS, SERVICE_WIN32_OWN_PROCESS,
        SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL,
        L"\"C:\\Windows\\System32\\zero_svcmore_mod.dll\" -k guest",
        L"GuestGrp", NULL, NULL, NULL, NULL);
    CHECK(svc1);
    SC_HANDLE svc2 = pCreateServiceW(
        scm, name2, name2, SERVICE_ALL_ACCESS, SERVICE_WIN32_OWN_PROCESS,
        SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL,
        L"C:\\Windows\\System32\\zero_svcmore_other.dll",
        NULL, NULL, NULL, NULL, NULL);
    CHECK(svc2);

    SERVICE_STATUS_HANDLE sh1 = pRegisterServiceCtrlHandlerW(name1, dummy_ctrl_handler);
    SERVICE_STATUS_HANDLE sh2 = pRegisterServiceCtrlHandlerW(name2, dummy_ctrl_handler);
    CHECK(sh1 && sh2);

    /* 1. WaitServiceState positive & negative */
    CHECK(pWaitServiceState(svc1, SERVICE_NOTIFY_STOPPED, 0, NULL) == SERVICE_STOPPED);
    CHECK(pWaitServiceState(svc1, SERVICE_NOTIFY_RUNNING, 0, NULL) == 0 &&
          GetLastError() == ERROR_TIMEOUT);

    /* Negative validation */
    CHECK(pWaitServiceState(NULL, SERVICE_NOTIFY_RUNNING, 0, NULL) == 0 &&
          GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pWaitServiceState(scm, SERVICE_NOTIFY_RUNNING, 0, NULL) == 0 &&
          GetLastError() == ERROR_INVALID_HANDLE);
    SC_HANDLE ro = pOpenServiceW(scm, name1, SERVICE_QUERY_CONFIG);
    CHECK(ro);
    CHECK(pWaitServiceState(ro, SERVICE_NOTIFY_RUNNING, 0, NULL) == 0 &&
          GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pCloseServiceHandle(ro));
    CHECK(pWaitServiceState(svc1, 0, 0, NULL) == 0 &&
          GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pWaitServiceState(svc1, SERVICE_NOTIFY_CREATED, 0, NULL) == 0 &&
          GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pWaitServiceState(svc1, SERVICE_NOTIFY_RUNNING, 0, scm) == 0 &&
          GetLastError() == ERROR_INVALID_HANDLE);

    /* Async state transition -> SERVICE_RUNNING */
    STATE_TASK task = { sh1, SERVICE_RUNNING };
    HANDLE th = CreateThread(NULL, 0, set_state_worker, &task, 0, NULL);
    CHECK(th);
    CHECK(pWaitServiceState(svc1, SERVICE_NOTIFY_RUNNING | SERVICE_NOTIFY_PAUSED, 3000, NULL) ==
          SERVICE_RUNNING);
    CHECK(WaitForSingleObject(th, 3000) == WAIT_OBJECT_0);
    CloseHandle(th);

    /* Pre-signaled and async cancel event */
    HANDLE ev = CreateEventW(NULL, TRUE, TRUE, NULL);
    CHECK(ev);
    CHECK(pWaitServiceState(svc1, SERVICE_NOTIFY_PAUSED, 3000, ev) == 0 &&
          GetLastError() == ERROR_CANCELLED);
    CHECK(ResetEvent(ev));
    HANDLE tc = CreateThread(NULL, 0, signal_event_worker, ev, 0, NULL);
    CHECK(tc);
    CHECK(pWaitServiceState(svc1, SERVICE_NOTIFY_PAUSED, 3000, ev) == 0 &&
          GetLastError() == ERROR_CANCELLED);
    CHECK(WaitForSingleObject(tc, 3000) == WAIT_OBJECT_0);
    CloseHandle(tc);
    CloseHandle(ev);

    /* 2. NotifyServiceStatusChange (un-suffixed) positive & negative */
    BYTE notify_raw[sizeof(SERVICE_NOTIFYW) + 8];
    memset(notify_raw, 0, sizeof(notify_raw));
    SERVICE_NOTIFYW sn;
    memset(&sn, 0, sizeof(sn));
    sn.dwVersion = SERVICE_NOTIFY_STATUS_CHANGE_2;
    sn.pfnNotifyCallback = on_svc_notify;
    sn.pContext = (PVOID)&g_notify_hits;
    memcpy(notify_raw + 1, &sn, sizeof(sn));
    g_notify_hits = 0;
    CHECK(pNotifyServiceStatusChange(
              svc2, SERVICE_NOTIFY_STOPPED | SERVICE_NOTIFY_RUNNING,
              (PSERVICE_NOTIFYW)(notify_raw + 1)) == ERROR_SUCCESS);
    CHECK(SleepEx(1000, TRUE) == WAIT_IO_COMPLETION);
    CHECK(g_notify_hits == 1);
    memcpy(&sn, notify_raw + 1, sizeof(sn));
    CHECK(sn.dwNotificationStatus == ERROR_SUCCESS);
    CHECK(sn.dwNotificationTriggered == SERVICE_NOTIFY_STOPPED);

    CHECK(pNotifyServiceStatusChange(NULL, SERVICE_NOTIFY_STOPPED, (PSERVICE_NOTIFYW)(notify_raw + 1)) ==
          ERROR_INVALID_HANDLE);
    CHECK(pNotifyServiceStatusChange(scm, SERVICE_NOTIFY_CREATED, (PSERVICE_NOTIFYW)(notify_raw + 1)) ==
          ERROR_NOT_SUPPORTED);
    CHECK(pNotifyServiceStatusChange(svc2, SERVICE_NOTIFY_STOPPED, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNotifyServiceStatusChange(svc2, 0, (PSERVICE_NOTIFYW)(notify_raw + 1)) ==
          ERROR_INVALID_PARAMETER);

    /* 3. I_QueryTagInformation levels 1, 2, 3 positive & negative */
    SERVICE_STATUS st2;
    memset(&st2, 0, sizeof(st2));
    st2.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    st2.dwCurrentState = SERVICE_PAUSED;
    CHECK(g_SetServiceStatus(sh2, &st2));

    DWORD pid = GetCurrentProcessId();
    BYTE map_raw[sizeof(TAG_MAPPING) + 8];
    memset(map_raw, 0, sizeof(map_raw));
    TAG_MAPPING mapping;
    memset(&mapping, 0, sizeof(mapping));
    mapping.InParams.dwPid = pid;
    memcpy(map_raw + 1, &mapping, sizeof(mapping));
    CHECK(pI_QueryTagInformation(L"localhost", TAG_LEVEL_NAME_TAG_MAPPING, map_raw + 1) ==
          ERROR_SUCCESS);
    memcpy(&mapping, map_raw + 1, sizeof(mapping));
    CHECK(mapping.pOutParams && mapping.pOutParams->cElements >= 2 &&
          mapping.pOutParams->pNameTagMappingElements);
    DWORD tag1 = 0, tag2 = 0;
    BOOL saw_grp1 = FALSE, saw_null_grp2 = FALSE;
    for (DWORD i = 0; i < mapping.pOutParams->cElements; ++i) {
        TAG_MAPPING_ELEMENT *e = &mapping.pOutParams->pNameTagMappingElements[i];
        CHECK(e->eTagType == TAG_TYPE_SERVICE && e->pszName);
        if (!wcscmp(e->pszName, name1)) {
            tag1 = e->dwTag;
            CHECK(e->pszGroupName && !wcscmp(e->pszGroupName, L"GuestGrp"));
            saw_grp1 = TRUE;
        } else if (!wcscmp(e->pszName, name2)) {
            tag2 = e->dwTag;
            CHECK(e->pszGroupName == NULL);
            saw_null_grp2 = TRUE;
        }
    }
    CHECK(tag1 && tag2 && tag1 != tag2 && saw_grp1 && saw_null_grp2);
    CHECK(LocalFree(mapping.pOutParams) == NULL);

    /* Level 1: NameFromTag (unaligned +1 byte) */
    BYTE nft_raw[sizeof(TAG_NAME_FROM_TAG) + 8];
    memset(nft_raw, 0, sizeof(nft_raw));
    TAG_NAME_FROM_TAG nft;
    memset(&nft, 0, sizeof(nft));
    nft.InParams.dwPid = pid;
    nft.InParams.dwTag = tag1;
    memcpy(nft_raw + 1, &nft, sizeof(nft));
    CHECK(pI_QueryTagInformation(NULL, TAG_LEVEL_NAME_FROM_TAG, nft_raw + 1) == ERROR_SUCCESS);
    memcpy(&nft, nft_raw + 1, sizeof(nft));
    CHECK(nft.OutParams.eTagType == TAG_TYPE_SERVICE && nft.OutParams.pszName &&
          !wcscmp(nft.OutParams.pszName, name1));
    CHECK(LocalFree(nft.OutParams.pszName) == NULL);

    /* Level 2: NamesReferencingModule (basename and full path) */
    BYTE mod_raw[sizeof(TAG_NAMES_REF_MOD) + 8];
    memset(mod_raw, 0, sizeof(mod_raw));
    TAG_NAMES_REF_MOD refmod;
    memset(&refmod, 0, sizeof(refmod));
    refmod.InParams.dwPid = pid;
    refmod.InParams.pszModule = L"zero_svcmore_mod.dll";
    memcpy(mod_raw + 1, &refmod, sizeof(refmod));
    CHECK(pI_QueryTagInformation(NULL, TAG_LEVEL_NAMES_REFERENCING_MODULE, mod_raw + 1) ==
          ERROR_SUCCESS);
    memcpy(&refmod, mod_raw + 1, sizeof(refmod));
    CHECK(refmod.OutParams.eTagType == TAG_TYPE_SERVICE && refmod.OutParams.pmszNames);
    CHECK(!wcscmp(refmod.OutParams.pmszNames, name1));
    CHECK(refmod.OutParams.pmszNames[wcslen(name1) + 1] == 0);
    CHECK(LocalFree(refmod.OutParams.pmszNames) == NULL);

    /* Negative I_QueryTagInformation */
    CHECK(pI_QueryTagInformation(L"\\\\REMOTE-HOST", TAG_LEVEL_NAME_FROM_TAG, nft_raw + 1) ==
          RPC_S_SERVER_UNAVAILABLE);
    CHECK(pI_QueryTagInformation(NULL, TAG_LEVEL_NAME_FROM_TAG, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pI_QueryTagInformation(NULL, 0, nft_raw + 1) == ERROR_INVALID_PARAMETER);
    CHECK(pI_QueryTagInformation(NULL, 4, nft_raw + 1) == ERROR_INVALID_PARAMETER);

    nft.InParams.dwPid = 0;
    memcpy(nft_raw + 1, &nft, sizeof(nft));
    CHECK(pI_QueryTagInformation(NULL, TAG_LEVEL_NAME_FROM_TAG, nft_raw + 1) ==
          ERROR_INVALID_PARAMETER);

    nft.InParams.dwPid = 0x7ffffff0u;
    nft.InParams.dwTag = tag1;
    memcpy(nft_raw + 1, &nft, sizeof(nft));
    CHECK(pI_QueryTagInformation(NULL, TAG_LEVEL_NAME_FROM_TAG, nft_raw + 1) == ERROR_NOT_FOUND);

    /* Stopping svc1 removes it from active tag queries */
    SERVICE_STATUS stop_st;
    memset(&stop_st, 0, sizeof(stop_st));
    stop_st.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    stop_st.dwCurrentState = SERVICE_STOPPED;
    CHECK(g_SetServiceStatus(sh1, &stop_st));
    nft.InParams.dwPid = pid;
    nft.InParams.dwTag = tag1;
    memcpy(nft_raw + 1, &nft, sizeof(nft));
    CHECK(pI_QueryTagInformation(NULL, TAG_LEVEL_NAME_FROM_TAG, nft_raw + 1) == ERROR_NOT_FOUND);

    /* Async deletion while WaitServiceState blocks -> ERROR_SERVICE_MARKED_FOR_DELETE */
    HANDLE td = CreateThread(NULL, 0, delete_service_worker, svc2, 0, NULL);
    CHECK(td);
    CHECK(pWaitServiceState(svc2, SERVICE_NOTIFY_STOPPED, 3000, NULL) == 0 &&
          GetLastError() == ERROR_SERVICE_MARKED_FOR_DELETE);
    CHECK(WaitForSingleObject(td, 3000) == WAIT_OBJECT_0);
    CloseHandle(td);

    CHECK(g_DeleteService(svc1));
    CHECK(pCloseServiceHandle(svc1));
    CHECK(pCloseServiceHandle(svc2));
    CHECK(pCloseServiceHandle(scm));

    puts("PASS zero_svcmore");
    return 0;
}
