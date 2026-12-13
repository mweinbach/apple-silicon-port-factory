#undef _WIN32_WINNT
#include "check.h"
#include <pdh.h>
#include <pdhmsg.h>
typedef double (WINAPI *vb_fn)(PDH_HCOUNTER,PDH_STATUS *);
typedef PDH_STATUS (WINAPI *type_fn)(LPCSTR,DWORD *);
#define IMPORT(name) __typeof__(&name) p##name = (void *)GetProcAddress(p, #name); CHECK(p##name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE p=LoadLibraryA("pdh.dll");
    CHECK(p);
    IMPORT(PdhSetDefaultRealTimeDataSource);
    IMPORT(PdhConnectMachineA);
    IMPORT(PdhBindInputDataSourceW);
    IMPORT(PdhOpenQueryH);
    IMPORT(PdhCloseLog);
    IMPORT(PdhCloseQuery);
    IMPORT(PdhIsRealTimeQuery);
    IMPORT(PdhAddCounterA);
    IMPORT(PdhCollectQueryDataEx);
    IMPORT(PdhValidatePathExA);
    vb_fn sample=(void *)GetProcAddress(p,"PdhVbGetDoubleCounterValue");
    type_fn logtype=(void *)GetProcAddress(p,"PdhGetLogFileTypeA");
    CHECK(sample && logtype);
    CHECK(!pPdhSetDefaultRealTimeDataSource(DATA_SOURCE_REGISTRY));
    CHECK((DWORD)pPdhSetDefaultRealTimeDataSource(DATA_SOURCE_LOGFILE)==PDH_INVALID_ARGUMENT);
    CHECK(!pPdhConnectMachineA("\\\\localhost"));
    CHECK((DWORD)pPdhConnectMachineA("\\\\other.invalid")==PDH_CSTATUS_NO_MACHINE);
    DWORD kind=123;
    CHECK((DWORD)logtype(NULL,&kind)==PDH_INVALID_ARGUMENT && kind==123);
    PDH_HLOG log=NULL;
    PDH_HQUERY query=NULL;
    PDH_HCOUNTER counter=NULL;
    CHECK(!pPdhBindInputDataSourceW(&log,NULL) && log);
    const char *name="\\System\\System Up Time";
    CHECK(!pPdhValidatePathExA(log,name));
    CHECK(!pPdhOpenQueryH(log,0,&query) && query && pPdhIsRealTimeQuery(query));
    CHECK(!pPdhCloseLog(log,0) && (DWORD)pPdhCloseLog(log,0)==PDH_INVALID_HANDLE);
    HANDLE ready=CreateEventA(NULL,FALSE,FALSE,NULL);
    CHECK(ready && (DWORD)pPdhCollectQueryDataEx(query,1,ready)==PDH_NO_DATA);
    CHECK(!pPdhAddCounterA(query,name,0,&counter));
    PDH_STATUS status=0;
    CHECK(sample(counter,&status)==0 && (DWORD)status==PDH_NO_DATA);
    CHECK(!pPdhCollectQueryDataEx(query,1,ready));
    CHECK(WaitForSingleObject(ready,5000)==WAIT_OBJECT_0);
    CHECK(sample(counter,&status)>0 && !status);
    CHECK(!pPdhCloseQuery(query) && CloseHandle(ready));
    CHECK(sample(counter,&status)==0 && (DWORD)status==PDH_INVALID_HANDLE);
    puts("PASS services_pdh");
    return 0;
}
