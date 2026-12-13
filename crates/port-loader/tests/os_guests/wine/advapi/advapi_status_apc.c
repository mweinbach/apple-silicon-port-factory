// Port-runner only. An isolated guest controller-handler record supplies
// status changes. No installation, execution, deletion or control request.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
typedef struct {
    ULONG calls, trigger, state, checkpoint, error, wrong;
    DWORD tid;
} OBSERVER;
static OBSERVER observed;
static VOID CALLBACK receive(void *opaque) {
    PSERVICE_NOTIFYW note = opaque;
    if (note->pContext != &observed || GetCurrentThreadId() != observed.tid)
        observed.wrong++;
    observed.calls++;
    observed.trigger = note->dwNotificationTriggered;
    observed.state = note->ServiceStatus.dwCurrentState;
    observed.checkpoint = note->ServiceStatus.dwCheckPoint;
    observed.error = note->dwNotificationStatus;
}
static DWORD WINAPI unused_handler(DWORD code, DWORD kind, void *payload, void *context) {
    (void)code;
    (void)kind;
    (void)payload;
    (void)context;
    observed.wrong++;
    return ERROR_CALL_NOT_IMPLEMENTED;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(OpenSCManagerW);
    BIND(OpenServiceW);
    BIND(CloseServiceHandle);
    BIND(SetServiceStatus);
    BIND(RegisterServiceCtrlHandlerExW);
    BIND(NotifyServiceStatusChangeW);
    SC_HANDLE scm = pOpenSCManagerW(NULL, NULL, SC_MANAGER_CONNECT);
    CHECK(scm);
    const WCHAR *name = L"GuestAPCTest_40D72D3F_F911_4F4D_8762_8C57F8A13D9D";
    // Stop before registering if the name already exists or lookup was denied.
    CHECK(!pOpenServiceW(scm, name, SERVICE_QUERY_STATUS) && GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST);
    SERVICE_STATUS_HANDLE status = pRegisterServiceCtrlHandlerExW(name, unused_handler, NULL);
    CHECK(status);
    SC_HANDLE query = pOpenServiceW(scm, name, SERVICE_QUERY_STATUS);
    SC_HANDLE denied = pOpenServiceW(scm, name, SERVICE_QUERY_CONFIG);
    CHECK(query && denied);
    SERVICE_NOTIFYW note = {0};
    CHECK(sizeof(note) == 80);
    note.dwVersion = SERVICE_NOTIFY_STATUS_CHANGE;
    note.pfnNotifyCallback = receive;
    note.pContext = &observed;
    observed.tid = GetCurrentThreadId();
    typedef DWORD(WINAPI * notify_fn)(SC_HANDLE, DWORD, PSERVICE_NOTIFYW);
    notify_fn notify = pNotifyServiceStatusChangeW;
    CHECK(notify(denied, SERVICE_NOTIFY_STOPPED, &note) == ERROR_ACCESS_DENIED);
    CHECK(notify(query, SERVICE_NOTIFY_CREATED, &note) == ERROR_INVALID_PARAMETER);
    CHECK(!notify(query, SERVICE_NOTIFY_STOPPED | SERVICE_NOTIFY_RUNNING, &note));
    CHECK(!observed.calls && !SleepEx(0, FALSE));
    CHECK(SleepEx(100, TRUE) == WAIT_IO_COMPLETION);
    CHECK(observed.calls == 1 && !observed.wrong && observed.trigger == SERVICE_NOTIFY_STOPPED);
    CHECK(observed.state == SERVICE_STOPPED && !observed.error);
    CHECK(!notify(query, SERVICE_NOTIFY_STOPPED | SERVICE_NOTIFY_RUNNING, &note));
    CHECK(!SleepEx(0, TRUE));
    SERVICE_STATUS current = {0};
    current.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    current.dwCurrentState = SERVICE_RUNNING;
    current.dwCheckPoint = 27;
    CHECK(pSetServiceStatus(status, &current) && observed.calls == 1);
    CHECK(SleepEx(100, TRUE) == WAIT_IO_COMPLETION);
    CHECK(observed.calls == 2 && !observed.wrong && observed.trigger == SERVICE_NOTIFY_RUNNING);
    CHECK(observed.state == SERVICE_RUNNING && observed.checkpoint == 27 && !observed.error);
    CHECK(!notify(query, SERVICE_NOTIFY_STOPPED, &note));
    current.dwCurrentState = SERVICE_STOPPED;
    CHECK(pSetServiceStatus(status, &current));
    CHECK(pCloseServiceHandle(query));
    SleepEx(0, TRUE);
    CHECK(observed.calls == 2 && !observed.wrong);
    CHECK(pCloseServiceHandle(denied) && pCloseServiceHandle(scm));
    puts("PASS advapi_status_apc");
    return 0;
}
