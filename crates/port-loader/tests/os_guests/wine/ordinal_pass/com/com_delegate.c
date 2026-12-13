// A WinRT event handler marks the error handled and revokes itself.
#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT(WINAPI *new_string)(LPCWSTR,UINT,void **);
typedef HRESULT(WINAPI *drop_string)(void *);
typedef HRESULT(WINAPI *get_factory)(void *,const GUID *,void **);
typedef HRESULT(WINAPI *subscribe)(void *,void *,INT64 *);
typedef HRESULT(WINAPI *unsubscribe)(void *,INT64);
typedef HRESULT(WINAPI *get_error)(void *,void **);
typedef HRESULT(WINAPI *get_handled)(void *,BYTE *);
typedef HRESULT(WINAPI *propagate)(void *);
typedef HRESULT(WINAPI *matching)(HRESULT,void **);
typedef HRESULT(WINAPI *report)(void *,void *);
typedef HRESULT(WINAPI *current)(void **);
typedef ULONG(WINAPI *release_fn)(void *);

#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
static const GUID events = {0xf0e24ab0,0xdd09,0x42e1,{0xb0,0xbc,0xe0,0xe1,0x31,0xf7,0x8d,0x7e}};
static const GUID unknown = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}};
typedef struct {
    void **vtable;
    ULONG refs;
    unsigned calls;
    void *app;
    INT64 token;
} Handler;
static ULONG WINAPI retain(Handler *self) { return ++self->refs; }
static ULONG WINAPI drop(Handler *self) { return --self->refs; }
static HRESULT WINAPI query(Handler *self,const GUID *id,void **out) {
    *out = NULL;
    if (memcmp(id,&unknown,sizeof(*id))) return E_NOINTERFACE;
    *out = self;
    retain(self);
    return S_OK;
}
static HRESULT WINAPI invoke(Handler *self,void *sender,void *args) {
    (void)sender;
    void *error = NULL;
    BYTE handled = 55;
    self->calls++;
    if (SLOT(self->app,7,unsubscribe)(self->app,self->token) != S_OK) return E_FAIL;
    if (SLOT(args,6,get_error)(args,&error) != S_OK || !error) return E_FAIL;

    if (SLOT(error,6,get_handled)(error,&handled) != S_OK || handled != 0) return E_FAIL;
    if (SLOT(error,7,propagate)(error) != E_ABORT) return E_FAIL;
    if (SLOT(error,6,get_handled)(error,&handled) != S_OK || handled != 1) return E_FAIL;
    SLOT(error,2,release_fn)(error);
    return S_OK;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll");
    CHECK(com);
#define LOAD(name,type,sym) type name = (type)(void *)GetProcAddress(com,sym); CHECK(name)
    LOAD(create,new_string,"WindowsCreateString");
    LOAD(dispose,drop_string,"WindowsDeleteString");
    LOAD(factory,get_factory,"RoGetActivationFactory");
    LOAD(failed,report,"RoReportFailedDelegate");
    LOAD(get,matching,"RoGetMatchingRestrictedErrorInfo");
    LOAD(latest,current,"GetRestrictedErrorInfo");
#undef LOAD
    void *table[] = {(void *)query,(void *)retain,(void *)drop,(void *)invoke};
    Handler listener = {table,1,0,NULL,0};
    const WCHAR class_name[] = L"Windows.ApplicationModel.Core.CoreApplication";
    void *name = NULL,*error = NULL,*restored = NULL;
    CHECK(create(class_name,(UINT)wcslen(class_name),&name) == S_OK);
    CHECK(factory(name,&events,&listener.app) == S_OK && listener.app);
    CHECK(dispose(name) == S_OK);
    CHECK(SLOT(listener.app,6,subscribe)(listener.app,&listener,&listener.token) == S_OK);
    CHECK(listener.token && listener.refs == 2);
    CHECK(get(E_ABORT,&error) == S_OK && error);
    CHECK(failed(NULL,error) == E_INVALIDARG);
    CHECK(failed(&listener,error) == S_OK);
    CHECK(listener.calls == 1 && listener.refs == 1);
    CHECK(latest(&restored) == S_OK && restored == error);
    CHECK(SLOT(restored,2,release_fn)(restored) == 1);
    CHECK(SLOT(error,2,release_fn)(error) == 0);
    SLOT(listener.app,2,release_fn)(listener.app);
    puts("PASS com_delegate");
    return 0;
}
