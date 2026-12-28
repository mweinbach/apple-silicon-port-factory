// The standard guest is not an administrator. Check all failure paths
// without fabricating a virtual radio, driver, interface or elevated token.
#undef _WIN32_WINNT
#include "check.h"
#define GET(type,name) type name=(type)(void*)GetProcAddress(cm,#name); CHECK(name)
typedef struct {
    ULONG size;
    LPCWSTR id,hardware,compatible;
    const GUID *container;
    ULONG capabilities;
    LPCWSTR description,location;
    const void *security;
} SoftwareInfo;
_Static_assert(sizeof(SoftwareInfo)==72,"SW_DEVICE_CREATE_INFO Win64");
typedef void (CALLBACK *Ready)(HANDLE,HRESULT,void*,LPCWSTR);
typedef HRESULT (WINAPI *Create)(LPCWSTR,LPCWSTR,const SoftwareInfo*,ULONG,const void*,Ready,void*,HANDLE*);
typedef void (WINAPI *Close)(HANDLE);
typedef HRESULT (WINAPI *GetLifetime)(HANDLE,ULONG*);
typedef HRESULT (WINAPI *SetLifetime)(HANDLE,ULONG);
typedef HRESULT (WINAPI *Register)(HANDLE,const GUID*,LPCWSTR,ULONG,const void*,BOOL,LPWSTR*);
typedef HRESULT (WINAPI *SetState)(HANDLE,LPCWSTR,BOOL);
typedef HRESULT (WINAPI *SetDevice)(HANDLE,ULONG,const void*);
typedef HRESULT (WINAPI *SetInterface)(HANDLE,LPCWSTR,ULONG,const void*);
typedef void (WINAPI *Release)(void*);
static volatile int notifications;
static void CALLBACK ready(HANDLE dev,HRESULT hr,void *context,LPCWSTR name){
    (void)dev; (void)hr; (void)context; (void)name;
    ++notifications;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE cm=LoadLibraryA("cfgmgr32.dll");
    CHECK(cm);
    GET(Create,SwDeviceCreate);
    GET(Close,SwDeviceClose);
    GET(GetLifetime,SwDeviceGetLifetime);
    GET(SetLifetime,SwDeviceSetLifetime);
    GET(Register,SwDeviceInterfaceRegister);
    GET(SetState,SwDeviceInterfaceSetState);
    GET(SetDevice,SwDevicePropertySet);
    GET(SetInterface,SwDeviceInterfacePropertySet);
    GET(Release,SwMemFree);
    SoftwareInfo info={.size=sizeof(info),.id=L"Test",.description=L"Temporary metadata"};
    HANDLE dev=(HANDLE)(ULONG_PTR)0x55;
    CHECK(SwDeviceCreate(L"Example",L"HTREE\\ROOT\\0",&info,1,NULL,ready,NULL,&dev)==E_INVALIDARG);
    CHECK(SwDeviceCreate(L"Example",L"HTREE\\ROOT\\0",&info,0,NULL,ready,NULL,&dev)==E_ACCESSDENIED);
    CHECK(dev==(HANDLE)(ULONG_PTR)0x55 && !notifications);
    ULONG lifetime=77;
    CHECK(SwDeviceGetLifetime(dev,&lifetime)==E_HANDLE && lifetime==77);
    CHECK(SwDeviceSetLifetime(dev,2)==E_INVALIDARG);
    CHECK(SwDeviceSetLifetime(dev,1)==E_HANDLE);
    GUID guid={.Data1=0x12345678};
    LPWSTR link=(LPWSTR)(ULONG_PTR)0x44;
    CHECK(SwDeviceInterfaceRegister(dev,&guid,NULL,0,NULL,TRUE,&link)==E_HANDLE);
    CHECK(link==(LPWSTR)(ULONG_PTR)0x44);
    CHECK(SwDeviceInterfaceSetState(dev,L"none",FALSE)==E_HANDLE);
    CHECK(SwDevicePropertySet(dev,1,NULL)==E_INVALIDARG);
    CHECK(SwDeviceInterfacePropertySet(dev,L"none",1,NULL)==E_INVALIDARG);
    SwMemFree(NULL);
    SwDeviceClose(dev);
    CHECK(!notifications);
    CHECK(FreeLibrary(cm));
    puts("PASS setup_software");
    return 0;
}
