// CoGetStdMarshalEx server aggregation delegates IMarshal identity.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT(WINAPI *init_fn)(void *,DWORD);
typedef void(WINAPI *uninit_fn)(void);
typedef HRESULT(WINAPI *std_fn)(void *,DWORD,void **);
typedef HRESULT(WINAPI *context_fn)(DWORD);
typedef HRESULT(WINAPI *cache_fn)(WCHAR *);
typedef HRESULT(WINAPI *service_fn)(DWORD *,void **);
typedef HRESULT(WINAPI *create_fn)(void **);
typedef HRESULT(WINAPI *query_fn)(void *,const GUID *,void **);
typedef ULONG(WINAPI *release_fn)(void *);
typedef HRESULT(WINAPI *class_fn)(void *,const GUID *,void *,DWORD,void *,DWORD,GUID *);
#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
static const GUID marshal_iid = {3,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID unknown_iid = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(com && ole);
#define LOAD(name,type,sym) type name = (type)(void *)GetProcAddress(com,sym); CHECK(name)
    LOAD(init,init_fn,"CoInitializeEx");
    LOAD(uninit,uninit_fn,"CoUninitialize");
    LOAD(create,create_fn,"CreateErrorInfo");
    LOAD(aggregate,std_fn,"CoGetStdMarshalEx");
    LOAD(disconnect,context_fn,"CoDisconnectContext");
    LOAD(flush,cache_fn,"CoInvalidateRemoteMachineBindings");
    LOAD(list,service_fn,"CoQueryAuthenticationServices");
#undef LOAD
    service_fn ole_list = (service_fn)(void *)GetProcAddress(ole,"CoQueryAuthenticationServices");
    CHECK(ole_list && init(NULL,2) == S_OK);
    CHECK(disconnect(0) == CO_E_NOT_SUPPORTED);
    CHECK(flush(NULL) == E_INVALIDARG);
    WCHAR empty[] = L"";
    CHECK(flush(empty) == CO_S_MACHINENAMENOTFOUND);
    DWORD count = 0xaaaa;
    void *services = (void *)1;
    CHECK(list(&count,NULL) == E_INVALIDARG && count == 0xaaaa);
    CHECK(ole_list(&count,&services) == S_OK && !count && !services);

    void *outer = NULL, *inner = (void *)1, *marshal = NULL, *identity = NULL;
    void *creator = NULL;
    CHECK(create(&creator) == S_OK && creator);
    CHECK(SLOT(creator,0,query_fn)(creator,&unknown_iid,&outer) == S_OK && outer);
    // ICreateErrorInfo is a distinct tear-off. Aggregation requires IUnknown.
    CHECK(creator != outer && aggregate(creator,1,&inner) == E_INVALIDARG && !inner);
    CHECK(SLOT(creator,2,release_fn)(creator) == 1);
    CHECK(aggregate(outer,3,&inner) == E_INVALIDARG && !inner);
    CHECK(aggregate(outer,2,&inner) == E_INVALIDARG && !inner);
    CHECK(aggregate(outer,1,&inner) == S_OK && inner && inner != outer);
    CHECK(SLOT(inner,0,query_fn)(inner,&marshal_iid,&marshal) == S_OK && marshal);
    CHECK(SLOT(marshal,0,query_fn)(marshal,&unknown_iid,&identity) == S_OK && identity == outer);
    CHECK(SLOT(identity,2,release_fn)(identity) == 2);
    GUID cls = {0};
    CHECK(SLOT(marshal,3,class_fn)(marshal,&unknown_iid,outer,3,NULL,0,&cls) == S_OK);
    CHECK(cls.Data1 == 0x17 && cls.Data4[0] == 0xc0 && cls.Data4[7] == 0x46);
    CHECK(SLOT(marshal,2,release_fn)(marshal) == 1);
    CHECK(SLOT(inner,2,release_fn)(inner) == 0);
    CHECK(SLOT(outer,2,release_fn)(outer) == 0);
    uninit();
    puts("PASS com_aggregate");
    return 0;
}
