// In-process COM activation redirection, rejection and hook ownership.
#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT(WINAPI *init_fn)(void *, DWORD);
typedef void(WINAPI *end_fn)(void);
typedef HRESULT(WINAPI *register_fn)(void *);
typedef HRESULT(WINAPI *register_id_fn)(const GUID *, void *);
typedef BOOL(WINAPI *debug_fn)(BOOL, const void *);
typedef HRESULT(WINAPI *create_fn)(const GUID *, void *, DWORD, const GUID *, void **);
typedef HRESULT(WINAPI *factory_fn)(const GUID *, DWORD, void *, const GUID *, void **);
typedef ULONG(WINAPI *release_fn)(void *);

struct Observer { void **table; ULONG refs, calls, source; };
static const GUID unknown = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID redirected = {0x33a,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID original = {0xa1b2c3d4,0,0,{0xc0,0,0,0,0,0,0,0x46}};

static HRESULT WINAPI query(struct Observer *self, const GUID *iid, void **out) {
    if (!out || !iid) return E_POINTER;
    *out = self;
    ++self->refs;
    return S_OK;
}
static ULONG WINAPI add(struct Observer *self) { return ++self->refs; }
static ULONG WINAPI release(struct Observer *self) { return --self->refs; }
static HRESULT WINAPI handle(struct Observer *self, DWORD kind, const GUID *id, GUID *out) {
    ++self->calls;
    self->source = kind;
    if (id->Data1 != original.Data1) return E_ACCESSDENIED;
    *out = redirected;
    return S_OK;
}
static HRESULT WINAPI unused(struct Observer *self) { ++self->calls; return E_FAIL; }
static void *filter_table[] = {(void *)query,(void *)add,(void *)release,(void *)handle};
static void *hook_table[] = {(void *)query,(void *)add,(void *)release,(void *)unused,(void *)unused,
                              (void *)unused,(void *)unused,(void *)unused,(void *)unused};
static struct Observer filter = {filter_table,1,0,~0u}, hook = {hook_table,1,0,0};
static struct Observer surrogate = {hook_table,1,0,0};
static ULONG drop(void *obj) { return ((release_fn)(*(void ***)obj)[2])(obj); }

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ole = LoadLibraryW(L"ole32.dll"), com = LoadLibraryW(L"combase.dll");
    CHECK(ole && com);
    init_fn init = (init_fn)(void *)GetProcAddress(com,"CoInitializeEx");
    end_fn uninit = (end_fn)(void *)GetProcAddress(ole,"CoUninitialize");
    register_fn reg = (register_fn)(void *)GetProcAddress(com,"CoRegisterActivationFilter");
    register_fn again = (register_fn)(void *)GetProcAddress(ole,"CoRegisterActivationFilter");
    register_fn server = (register_fn)(void *)GetProcAddress(ole,"CoRegisterSurrogate");
    BOOL (WINAPI *is_surrogate)(void) = (void *)GetProcAddress(com,"InternalCoIsSurrogateProcess");
    register_id_fn special = (register_id_fn)(void *)GetProcAddress(com,"CoRegisterSurrogateEx");
    register_id_fn channel = (register_id_fn)(void *)GetProcAddress(com,"CoRegisterChannelHook");
    debug_fn debug = (debug_fn)(void *)GetProcAddress(ole,"DllDebugObjectRPCHook");
    create_fn create = (create_fn)(void *)GetProcAddress(ole,"CoCreateInstance");
    factory_fn factory = (factory_fn)(void *)GetProcAddress(com,"CoGetClassObject");
    CHECK(init && uninit && reg && again && server && special && debug && channel && create && factory);
    CHECK(init(NULL,0) == S_OK);
    CHECK(reg(NULL) == E_INVALIDARG && reg(&filter) == S_OK && filter.refs == 2);
    CHECK(again(&filter) == CO_E_ALREADYINITIALIZED && filter.refs == 2);
    void *object = (void *)1;
    CHECK(create(&redirected,NULL,1,&unknown,&object) == E_ACCESSDENIED && !object);
    CHECK(create(&original,NULL,1,&unknown,&object) == S_OK && object);
    CHECK(filter.calls == 2 && filter.source == 0);
    drop(object);
    GUID cf = unknown;
    cf.Data1 = 1;
    CHECK(factory(&original,1,NULL,&cf,&object) == S_OK && object && filter.calls == 3);
    drop(object);
    CHECK(channel(NULL,&hook) == E_INVALIDARG && hook.refs == 1);
    CHECK(channel(&original,&hook) == S_OK && hook.refs == 2);
    CHECK(channel(&original,&hook) == S_OK && hook.refs == 3);
    void *init_args[4] = {&hook,NULL,NULL,(void *)1};
    CHECK(!debug(TRUE,init_args) && hook.refs == 3);
    init_args[3] = NULL;
    CHECK(debug(TRUE,init_args) && hook.refs == 4);
    CHECK(debug(FALSE,NULL) && hook.refs == 3 && hook.calls == 0);
    CHECK(special(&original,&surrogate) == E_INVALIDARG);
    CHECK(special(&original,NULL) == E_NOTIMPL && surrogate.refs == 1);
    CHECK(is_surrogate && !is_surrogate());
    CHECK(server(&surrogate) == S_OK && surrogate.refs == 2);
    CHECK(is_surrogate() == TRUE);
    CHECK(server(&surrogate) == CO_E_ALREADYINITIALIZED && surrogate.refs == 2);
    uninit();
    puts("PASS com_activation");
    return 0;
}
