#undef _WIN32_WINNT
#include "check.h"
#include <winsvc.h>
#define IMPORT(m, name) __typeof__(&name) p##name = (void *)GetProcAddress((m), #name); CHECK(p##name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE a = LoadLibraryA("advapi32.dll"), s = LoadLibraryA("sechost.dll");
    CHECK(a && s);
    IMPORT(a,OpenSCManagerA);
    IMPORT(s,CreateServiceA);
    IMPORT(a,ChangeServiceConfigA);
    IMPORT(s,ChangeServiceConfig2A);
    IMPORT(a,QueryServiceConfigW);
    IMPORT(s,QueryServiceConfig2W);
    IMPORT(a,DeleteService);
    IMPORT(a,CloseServiceHandle);
    IMPORT(a,StartServiceW);
    IMPORT(s,NotifyServiceStatusChangeA);
    SC_HANDLE scm = pOpenSCManagerA(NULL,NULL,SC_MANAGER_ALL_ACCESS);
    CHECK(scm);
    SC_HANDLE svc = pCreateServiceA(scm,"LocalScmFixture","Local test",SERVICE_ALL_ACCESS,
        SERVICE_WIN32_OWN_PROCESS,SERVICE_DEMAND_START,SERVICE_ERROR_NORMAL,
        "C:\\Local\\metadata-only.exe",NULL,NULL,NULL,NULL,NULL);
    CHECK(svc);
    DWORD tag=0xfeedbeef;
    CHECK(!pChangeServiceConfigA(svc,SERVICE_NO_CHANGE,SERVICE_DISABLED,0,NULL,"LocalGroup",&tag,
        "LocalScmFixture\0",NULL,NULL,NULL));
    CHECK(GetLastError()==ERROR_CIRCULAR_DEPENDENCY && tag==0xfeedbeef);
    CHECK(pChangeServiceConfigA(svc,SERVICE_NO_CHANGE,SERVICE_DISABLED,0,NULL,"LocalGroup",&tag,
        "First\0Second\0",NULL,NULL,"Changed"));
    CHECK(tag && tag!=0xfeedbeef);
    DWORD bytes=0;
    CHECK(!pQueryServiceConfigW(svc,NULL,0,&bytes));
    CHECK(GetLastError()==ERROR_INSUFFICIENT_BUFFER && bytes>64 && bytes<255);
    unsigned char buf[256];
    memset(buf,0xa5,sizeof(buf));
    QUERY_SERVICE_CONFIGW *config=(void *)(buf+1);
    CHECK(pQueryServiceConfigW(svc,config,bytes,&bytes));
    CHECK(config->dwStartType==SERVICE_DISABLED && config->dwTagId==tag && buf[bytes+1]==0xa5);
    CHECK(!memcmp(config->lpDisplayName,L"Changed",16) && !memcmp(config->lpDependencies,L"First\0Second\0",28));
    SERVICE_DESCRIPTIONA desc={"Description"};
    CHECK(pChangeServiceConfig2A(svc,SERVICE_CONFIG_DESCRIPTION,&desc));
    CHECK(pQueryServiceConfig2W(svc,SERVICE_CONFIG_DESCRIPTION,buf+1,255,&bytes));
    CHECK(bytes==32 && !memcmp(((SERVICE_DESCRIPTIONW *)(buf+1))->lpDescription,L"Description",24));
    CHECK(!pStartServiceW(svc,0,NULL) && GetLastError()==ERROR_SERVICE_DISABLED);
    CHECK(pNotifyServiceStatusChangeA(svc,0,NULL)==ERROR_INVALID_PARAMETER);
    CHECK(pDeleteService(svc));
    CHECK(!pChangeServiceConfig2A(svc,SERVICE_CONFIG_DESCRIPTION,&desc) && GetLastError()==ERROR_SERVICE_MARKED_FOR_DELETE);
    CHECK(pCloseServiceHandle(svc) && pCloseServiceHandle(scm));
    puts("PASS services_scm");
    return 0;
}
