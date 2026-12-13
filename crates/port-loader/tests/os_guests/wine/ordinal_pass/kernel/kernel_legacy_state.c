#undef _WIN32_WINNT
#include "check.h"
typedef HANDLE (WINAPI *socket_fn)(void);
typedef HANDLE (WINAPI *convert_fn)(HANDLE);
typedef BOOL (WINAPI *set_fn)(HANDLE,DWORD);
typedef DWORD (WINAPI *get_fn)(HANDLE);
typedef VOID (WINAPI *global_fn)(LPCRITICAL_SECTION);
typedef BOOL (WINAPI *quota_fn)(PDWORD,PDWORD);
typedef DWORD (WINAPI *ctrl_fn)(PVOID);
typedef BOOL (WINAPI *query_fn)(DWORD,HANDLE,PVOID,ULONG,PVOID,SIZE_T,SIZE_T *);
static DWORD event=0xffffffff;
static BOOL WINAPI handler(DWORD e) {event=e;return TRUE;}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k=LoadLibraryA("kernel32.dll"),base=LoadLibraryA("kernelbase.dll");
    CHECK(k && base);
    socket_fn create=(socket_fn)(void *)GetProcAddress(k,"CreateSocketHandle");
    convert_fn convert=(convert_fn)(void *)GetProcAddress(k,"ConvertToGlobalHandle");
    set_fn set=(set_fn)(void *)GetProcAddress(k,"SetHandleContext");
    get_fn get=(get_fn)(void *)GetProcAddress(k,"GetHandleContext");
    global_fn global=(global_fn)(void *)GetProcAddress(k,"MakeCriticalSectionGlobal");
    quota_fn quota=(quota_fn)(void *)GetProcAddress(k,"GetSystemRegistryQuota");
    ctrl_fn ctrl=(ctrl_fn)(void *)GetProcAddress(base,"CtrlRoutine");
    query_fn query=(query_fn)(void *)GetProcAddress(base,"QueryActCtxW");
    CHECK(create && convert && set && get && global && quota && ctrl && query);
    HANDLE h=create();
    CHECK(h!=NULL && h!=INVALID_HANDLE_VALUE && set(h,0x1234));
    HANDLE alias=convert(h);
    CHECK(alias!=INVALID_HANDLE_VALUE && get(alias)==0x1234);
    CHECK(!get(h) && GetLastError()==ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(alias));
    CRITICAL_SECTION cs;
    InitializeCriticalSection(&cs);
    global(&cs);
    HANDLE sem=cs.LockSemaphore;
    CHECK(sem && WaitForSingleObject(sem,0)==WAIT_TIMEOUT);
    EnterCriticalSection(&cs); LeaveCriticalSection(&cs);
    DeleteCriticalSection(&cs);
    DWORD flags;
    CHECK(!GetHandleInformation(sem,&flags));
    DWORD used=0,allowed=0;
    CHECK(quota(&allowed,&used) && used<=allowed && used>0);
    CHECK(SetConsoleCtrlHandler(handler,TRUE));
    CHECK(ctrl((PVOID)CTRL_CLOSE_EVENT)==1 && event==CTRL_CLOSE_EVENT);
    CHECK(SetConsoleCtrlHandler(handler,FALSE));
    BYTE buf[18];
    SIZE_T n=0;
    memset(buf,0xbb,sizeof(buf));
    CHECK(!query(0,NULL,NULL,1,buf+1,15,&n) && n==16 && buf[1]==0xbb);
    CHECK(query(0,NULL,NULL,1,buf+1,16,&n) && buf[0]==0xbb && buf[17]==0xbb);
    puts("PASS kernel_legacy_state");
    return 0;
}
