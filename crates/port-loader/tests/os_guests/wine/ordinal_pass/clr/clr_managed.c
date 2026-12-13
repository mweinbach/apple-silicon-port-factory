// Rooted CLR activation with IDispatch calls and owned BSTR outputs.
#undef _WIN32_WINNT
#include "check.h"
#include <oaidl.h>

typedef HRESULT (WINAPI *activate_fn)(LPCWSTR,const GUID *,void **);
typedef BSTR (WINAPI *alloc_fn)(const WCHAR *,UINT);
typedef void (WINAPI *free_fn)(BSTR);
typedef UINT (WINAPI *len_fn)(BSTR);

static const GUID unknown = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID dispatch = {0x00020400,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID none = {0};

static DISPID member(IDispatch *p, WCHAR *name) {
    DISPID id = DISPID_UNKNOWN;
    if (p->lpVtbl->GetIDsOfNames(p,&none,&name,1,0,&id) != S_OK) return DISPID_UNKNOWN;
    return id;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE core = LoadLibraryW(L"mscorwks.dll");
    HMODULE auto_lib = LoadLibraryW(L"oleaut32.dll");
    CHECK(core && auto_lib);
    activate_fn activate = (activate_fn)(void *)GetProcAddress(core,"ClrCreateManagedInstance");
    alloc_fn alloc = (alloc_fn)(void *)GetProcAddress(auto_lib,"SysAllocStringLen");
    free_fn release = (free_fn)(void *)GetProcAddress(auto_lib,"SysFreeString");
    len_fn len = (len_fn)(void *)GetProcAddress(auto_lib,"SysStringLen");
    CHECK(activate && alloc && release && len);
    IDispatch *obj = (void *)(uintptr_t)1;
    CHECK(activate(L"System.Object, wrong",&dispatch,(void **)&obj) == (HRESULT)0x80131522 && !obj);
    CHECK(activate(L"System.Object, mscorlib",&none,(void **)&obj) == E_NOINTERFACE && !obj);
    CHECK(activate(L"System.Text.StringBuilder, mscorlib",&dispatch,(void **)&obj) == S_OK && obj);
    IUnknown *q = NULL;
    CHECK(obj->lpVtbl->QueryInterface(obj,&unknown,(void **)&q) == S_OK && (void *)obj == q);
    CHECK(q->lpVtbl->Release(q) == 1);
    DISPID append = member(obj,L"Append"), to_string = member(obj,L"ToString");
    DISPID length = member(obj,L"length"), clear = member(obj,L"Clear");
    CHECK(append != DISPID_UNKNOWN && to_string != DISPID_UNKNOWN && length != DISPID_UNKNOWN);
    CHECK(clear != DISPID_UNKNOWN && member(obj,L"NotAMember") == DISPID_UNKNOWN);
    DISPPARAMS params = {0};
    VARIANT arg = {0}, result = {0};
    V_VT(&result) = VT_I4;
    V_I4(&result) = 77;
    CHECK(obj->lpVtbl->Invoke(obj,append,&none,0,DISPATCH_METHOD,&params,&result,NULL,NULL) == DISP_E_BADPARAMCOUNT);
    CHECK(V_VT(&result) == VT_I4 && V_I4(&result) == 77);
    params.cArgs = 1;
    params.rgvarg = &arg;
    V_VT(&arg) = VT_BSTR;
    V_BSTR(&arg) = alloc(L"ab\0cd",5);
    CHECK(V_BSTR(&arg));
    CHECK(obj->lpVtbl->Invoke(obj,append,&none,0,DISPATCH_METHOD,&params,&result,NULL,NULL) == S_OK);
    release(V_BSTR(&arg));
    CHECK(V_VT(&result) == VT_DISPATCH && V_DISPATCH(&result) == obj);
    CHECK(obj->lpVtbl->Release(obj) == 1);
    params.cArgs = 0;
    params.rgvarg = NULL;
    CHECK(obj->lpVtbl->Invoke(obj,length,&none,0,DISPATCH_PROPERTYGET,&params,&result,NULL,NULL) == S_OK);
    CHECK(V_VT(&result) == VT_I4 && V_I4(&result) == 5);
    CHECK(obj->lpVtbl->Invoke(obj,to_string,&none,0,DISPATCH_METHOD,&params,&result,NULL,NULL) == S_OK);
    CHECK(V_VT(&result) == VT_BSTR && len(V_BSTR(&result)) == 5 && !memcmp(V_BSTR(&result),L"ab\0cd",10));
    release(V_BSTR(&result));
    CHECK(obj->lpVtbl->Invoke(obj,clear,&none,0,DISPATCH_METHOD,&params,NULL,NULL,NULL) == S_OK);
    CHECK(obj->lpVtbl->Invoke(obj,length,&none,0,DISPATCH_PROPERTYGET,&params,&result,NULL,NULL) == S_OK);
    CHECK(V_I4(&result) == 0);
    CHECK(obj->lpVtbl->Release(obj) == 0);
    puts("PASS clr_managed");
    return 0;
}
