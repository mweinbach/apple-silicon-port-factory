// Distinct client and server cancellation state, including nested calls.
#undef _WIN32_WINNT
#include "check.h"
#include <string.h>

typedef HRESULT(WINAPI *set_fn)(void *);
typedef HRESULT(WINAPI *get_fn)(DWORD, const GUID *, void **);
typedef HRESULT(WINAPI *cancel_fn)(DWORD, ULONG);
typedef HRESULT(WINAPI *test_fn)(void);
typedef HRESULT(WINAPI *switch_fn)(void *, void **);
typedef HRESULT(WINAPI *wait_fn)(DWORD, DWORD, ULONG, const HANDLE *, DWORD *);

typedef struct {
    void **table;
    ULONG refs, seconds;
    BOOL cancelled;
} Call;

static const GUID cancel_iid = {0x29,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID other_iid = {0x37,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static ULONG WINAPI add(Call *self) { return ++self->refs; }
static ULONG WINAPI release(Call *self) { return --self->refs; }

static HRESULT WINAPI query(Call *self, const GUID *iid, void **out) {
    *out = NULL;
    if (memcmp(iid,&cancel_iid,sizeof(*iid)) != 0) return E_NOINTERFACE;
    *out = self;
    add(self);
    return S_OK;
}

static HRESULT WINAPI cancel(Call *self, ULONG timeout) {
    if (self->cancelled) return RPC_E_CALL_CANCELED;
    self->cancelled = TRUE;
    self->seconds = timeout;
    return S_OK;
}

static HRESULT WINAPI test(Call *self) {
    return self->cancelled ? RPC_E_CALL_CANCELED : RPC_S_CALLPENDING;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll");
    CHECK(com);
#define LOAD(name, type, text) type name = (type)(void *)GetProcAddress(com,text); CHECK(name)
    LOAD(enable,set_fn,"CoEnableCallCancellation");
    LOAD(disable,set_fn,"CoDisableCallCancellation");
    LOAD(push,set_fn,"CoSetCancelObject");
    LOAD(get,get_fn,"CoGetCancelObject");
    LOAD(request,cancel_fn,"CoCancelCall");
    LOAD(probe,test_fn,"CoTestCancel");
    LOAD(context,switch_fn,"CoSwitchCallContext");
    LOAD(wait,wait_fn,"CoWaitForMultipleObjects");
#undef LOAD

    void *table[] = {(void *)query,(void *)add,(void *)release,(void *)cancel,(void *)test};
    Call outer = {table,1,0,FALSE}, inner = {table,1,0,FALSE};
    void *old = NULL, *result = (void *)1;
    CHECK(request(0,0) == E_NOINTERFACE);
    CHECK(push(&outer) == S_OK && outer.refs == 2);
    CHECK(enable(NULL) == S_OK);
    CHECK(request(0,0) == CO_E_CANCEL_DISABLED);
    CHECK(push(&inner) == S_OK && inner.refs == 2);
    CHECK(disable(NULL) == S_OK);
    CHECK(get(0,&other_iid,&result) == E_NOINTERFACE && !result);
    CHECK(get(0,&cancel_iid,&result) == S_OK && result == &inner);
    CHECK(release((Call *)result) == 2);
    CHECK(context(&inner,&old) == S_OK && !old);
    CHECK(probe() == RPC_S_CALLPENDING);
    CHECK(request(GetCurrentThreadId(),0xffffffffu) == S_OK && inner.seconds == 0xffffffffu);
    CHECK(request(0,13) == RPC_E_CALL_CANCELED);
    CHECK(probe() == RPC_E_CALL_CANCELED);
    CHECK(context(NULL,&old) == S_OK && old == &inner);
    CHECK(push(NULL) == S_OK && inner.refs == 1);
    CHECK(request(0,1) == CO_E_CANCEL_DISABLED);
    CHECK(push(NULL) == S_OK && outer.refs == 1 && !outer.cancelled);

    HANDLE h[2] = {CreateEventW(NULL,FALSE,FALSE,NULL),CreateEventW(NULL,FALSE,TRUE,NULL)};
    DWORD index = 0xabcdef;
    CHECK(h[0] && h[1]);
    CHECK(wait(4,0,2,h,&index) == E_INVALIDARG && index == 0xabcdef);
    CHECK(wait(0,0,57,h,&index) == E_INVALIDARG && index == 0xabcdef);
    CHECK(wait(3,0,2,h,&index) == S_OK && index == 1);
    CHECK(wait(0,0,2,h,&index) == RPC_S_CALLPENDING);
    CloseHandle(h[0]);
    CloseHandle(h[1]);
    puts("PASS com_cancel");
    return 0;
}
