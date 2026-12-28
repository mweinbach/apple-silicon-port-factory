// Legacy ICorDebug ownership and enumeration without process control.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *create_fn)(int,LPCWSTR,void **);
typedef HRESULT (WINAPI *query_fn)(void *,const GUID *,void **);
typedef HRESULT (WINAPI *simple_fn)(void *);
typedef HRESULT (WINAPI *set_fn)(void *,void *);
typedef HRESULT (WINAPI *out_fn)(void *,void **);
typedef HRESULT (WINAPI *count_fn)(void *,ULONG *);
typedef HRESULT (WINAPI *next_fn)(void *,ULONG,void **,ULONG *);
typedef ULONG (WINAPI *ref_fn)(void *);

static const GUID callback2 = {0x250e5eea,0xdb5c,0x4c76,{0xb6,0xf3,0x8c,0x46,0xf1,0x2e,0x32,0x03}};
static const GUID debug_iid = {0x3d6f5f61,0x7538,0x11d3,{0x8d,0x5b,0,0x10,0x4b,0x35,0xe7,0xef}};
static ULONG refs = 1;
static HRESULT WINAPI query(void *object, const GUID *iid, void **out) {
    if (memcmp(iid,&callback2,sizeof(callback2))) {
        *out = NULL;
        return E_NOINTERFACE;
    }
    *out = object;
    ++refs;
    return S_OK;
}
static ULONG WINAPI retain(void *object) { (void)object; return ++refs; }
static ULONG WINAPI release(void *object) { (void)object; return --refs; }
static void *vt[] = {(void *)query,(void *)retain,(void *)release};
#define METHOD(p,i,t) ((t)(*(void ***)(p))[i])

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    CHECK(shim);
    create_fn create = (create_fn)(void *)GetProcAddress(shim,"CreateDebuggingInterfaceFromVersion");
    CHECK(create);
    void *session = (void *)(uintptr_t)5;
    CHECK(create(0,L"v2.0.50727",&session) == E_INVALIDARG && (uintptr_t)session == 5);
    CHECK(create(2,L"v2.0.50727",&session) == E_INVALIDARG && !session);
    CHECK(create(3,L"v4.0.30319",&session) == E_INVALIDARG && !session);
    CHECK(create(3,L"v2.0.50727",&session) == S_OK && session);
    void *d = NULL, *e = NULL, *copy = NULL;
    CHECK(METHOD(session,0,query_fn)(session,&debug_iid,&d) == S_OK && d == session);
    CHECK(METHOD(d,3,simple_fn)(d) == S_OK);
    CHECK(METHOD(d,5,set_fn)(d,NULL) == E_INVALIDARG);
    void **callback = vt;
    typedef HRESULT (WINAPI *mode_fn)(void *,DWORD,BOOL);
    typedef HRESULT (WINAPI *attach_fn)(void *,DWORD,BOOL,void **);
    CHECK(METHOD(d,6,set_fn)(d,&callback) == S_OK && refs == 2);
    CHECK(METHOD(d,6,set_fn)(d,NULL) == S_OK && refs == 1);
    CHECK(METHOD(d,5,set_fn)(d,&callback) == S_OK && refs == 3);
    CHECK(METHOD(d,11,mode_fn)(d,0,TRUE) == (HRESULT)0x8013134d);
    CHECK(METHOD(d,11,mode_fn)(d,0,FALSE) == (HRESULT)0x80131c3c);
    void *target = (void *)(uintptr_t)1;
    CHECK(METHOD(d,8,attach_fn)(d,GetCurrentProcessId(),FALSE,&target) == (HRESULT)0x80131318 && !target);
    CHECK(METHOD(d,6,set_fn)(d,&callback) == S_OK && refs == 4);
    CHECK(METHOD(d,9,out_fn)(d,NULL) == E_INVALIDARG);
    CHECK(METHOD(d,9,out_fn)(d,&e) == S_OK && e);
    ULONG n = 99;
    CHECK(METHOD(e,6,count_fn)(e,&n) == S_OK && n == 0);
    CHECK(METHOD(e,5,out_fn)(e,&copy) == S_OK && copy && copy != e);
    void *item = (void *)(uintptr_t)9;
    CHECK(METHOD(copy,7,next_fn)(copy,1,&item,&n) == S_FALSE && n == 0 && (uintptr_t)item == 9);
    CHECK(METHOD(copy,2,ref_fn)(copy) == 0);
    CHECK(METHOD(e,2,ref_fn)(e) == 0);
    CHECK(METHOD(d,4,simple_fn)(d) == S_OK && refs == 1);
    CHECK(METHOD(d,2,ref_fn)(d) == 1);
    CHECK(METHOD(session,2,ref_fn)(session) == 0);
    puts("PASS clr_debug");
    return 0;
}
