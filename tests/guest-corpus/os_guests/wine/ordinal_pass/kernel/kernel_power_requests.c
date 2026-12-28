// Query only guest power requests. No suspend, hibernate or host policy changes.
#undef _WIN32_WINNT
#include "check.h"
typedef HANDLE (WINAPI *create_request)(void *);
typedef BOOL (WINAPI *change_request)(HANDLE,ULONG);
typedef LONG (WINAPI *power_info)(ULONG,void *,ULONG,void *,ULONG);
typedef LONG (WINAPI *get_root)(HANDLE *);
typedef BOOLEAN (WINAPI *is_admin)(void *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k=LoadLibraryA("kernel32.dll"), p=LoadLibraryA("powrprof.dll"), b=LoadLibraryA("kernelbase.dll");
    CHECK(k && p && b);
    create_request create=(create_request)(void *)GetProcAddress(k,"PowerCreateRequest");
    change_request set=(change_request)(void *)GetProcAddress(k,"PowerSetRequest");
    change_request clear=(change_request)(void *)GetProcAddress(k,"PowerClearRequest");
    power_info info=(power_info)(void *)GetProcAddress(p,"CallNtPowerInformation");
    get_root root=(get_root)(void *)GetProcAddress(b,"BaseGetNamedObjectDirectory");
    is_admin admin=(is_admin)(void *)GetProcAddress(p,"IsAdminOverrideActive");
    CHECK(create && set && clear && info && root && admin);
    struct { ULONG version,flags; LPCWSTR text; ULONGLONG pad[2]; } reason={0,1,L"test",{0,0}};
    ULONG before=0,after=0;
    CHECK(!info(16,NULL,0,&before,4));
    HANDLE request=create(&reason);
    CHECK(request && request!=INVALID_HANDLE_VALUE);
    CHECK(!clear(request,0) && !set(request,4));
    CHECK(set(request,0) && set(request,0) && clear(request,0));
    CHECK(set(request,3) && !info(16,NULL,0,&after,4) && after==(before|3));
    CHECK(CloseHandle(request) && !info(16,NULL,0,&after,4) && after==before);
    HANDLE a=NULL,c=NULL;
    CHECK(!root(&a) && a && !root(&c) && a==c);
    BYTE data[24]={23};
    CHECK(!admin(data) && data[0]==23);
    puts("PASS kernel_power_requests");
    return 0;
}
