// Request a single HWND node and native window handle through the x64
// UiaNodeFromPoint bridge. All handles and Automation allocations are local.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <oleauto.h>
#define LOAD(module,name) __typeof__(&name) p##name = (void *)GetProcAddress(module,#name); CHECK(p##name)
typedef struct {
    const int *condition;
    int scope;
    const int *properties;
    int property_count;
    const int *patterns;
    int pattern_count,mode;
} Request;
_Static_assert(sizeof(Request) == 48,"Win64 UiaCacheRequest");
typedef HRESULT (WINAPI *point_fn)(double,double,Request *,SAFEARRAY **,BSTR *);
typedef HRESULT (WINAPI *node_fn)(VARIANT *,HANDLE *);
typedef HRESULT (WINAPI *update_fn)(HANDLE,Request *,int,void *,SAFEARRAY **,BSTR *);
typedef BOOL (WINAPI *release_fn)(HANDLE);
typedef BOOL (WINAPI *error_fn)(BSTR *);
static LRESULT(WINAPI *defproc)(HWND, UINT, WPARAM, LPARAM);
static LRESULT CALLBACK proc(HWND h,UINT msg,WPARAM a,LPARAM b) { return defproc(h,msg,a,b); }

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE uia = LoadLibraryW(L"uiautomationcore.dll"), ole = LoadLibraryW(L"oleaut32.dll");
    HMODULE com = LoadLibraryW(L"combase.dll"), u = LoadLibraryW(L"user32.dll");
    CHECK(uia && ole && com && u);
    LOAD(u,RegisterClassW); LOAD(u,CreateWindowExW); LOAD(u,DestroyWindow);
    LOAD(u,DefWindowProcW); LOAD(u,UnregisterClassW); LOAD(u,WindowFromPoint);
    LOAD(ole,SafeArrayGetElement); LOAD(ole,SafeArrayDestroy); LOAD(ole,SysFreeString);
    LOAD(ole,VariantClear); LOAD(com,CreateErrorInfo); LOAD(ole,SetErrorInfo);
    point_fn from_point = (void *)GetProcAddress(uia,"UiaNodeFromPoint");
    node_fn from_variant = (void *)GetProcAddress(uia,"UiaHUiaNodeFromVariant");
    update_fn update = (void *)GetProcAddress(uia,"UiaGetUpdatedCache");
    release_fn release = (void *)GetProcAddress(uia,"UiaNodeRelease");
    error_fn description = (void *)GetProcAddress(uia,"UiaGetErrorDescription");
    CHECK(from_point && from_variant && update && release && description);
    ICreateErrorInfo *create = NULL;
    IErrorInfo *err = NULL;
    GUID error_id = {0x1cf2b120,0x547d,0x101b,{0x8e,0x65,8,0,0x2b,0x2b,0xd1,0x19}};
    CHECK(pCreateErrorInfo(&create) == S_OK && create);
    CHECK(ICreateErrorInfo_SetDescription(create,L"detail") == S_OK);
    CHECK(ICreateErrorInfo_QueryInterface(create,&error_id,(void **)&err) == S_OK && err);
    ICreateErrorInfo_Release(create);
    CHECK(pSetErrorInfo(0,err) == S_OK);
    IErrorInfo_Release(err);
    BSTR tree = NULL;
    CHECK(description(&tree) && tree && tree[5] == L'l');
    pSysFreeString(tree);
    CHECK(!description(&tree) && !tree);
    defproc = pDefWindowProcW;
    WNDCLASSW cls = {0};
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpfnWndProc = proc;
    cls.lpszClassName = L"UiaPointGuest";
    CHECK(pRegisterClassW(&cls));
    HWND hwnd = pCreateWindowExW(0,cls.lpszClassName,L"sample",WS_VISIBLE|WS_POPUP,
                                 30,40,180,90,NULL,NULL,cls.hInstance,NULL);
    CHECK(hwnd);
    POINT at = {41,62};
    CHECK(pWindowFromPoint(at) == hwnd);
    int prop = 30020, truth = 0;
    Request req = {&truth,1,&prop,1,NULL,0,1};
    SAFEARRAY *data = NULL;
    CHECK(from_point(41.25,62.5,&req,&data,&tree) == S_OK && data && tree);
    CHECK(tree[0] == L'P' && tree[1] == L')' && tree[2] == 0);
    pSysFreeString(tree);
    VARIANT value = {0};
    LONG index[2] = {0,1};
    CHECK(pSafeArrayGetElement(data,index,&value) == S_OK);
    CHECK(V_VT(&value) == VT_I4 && (UINT)V_I4(&value) == (UINT)(UINT_PTR)hwnd);
    index[1] = 0;
    CHECK(pSafeArrayGetElement(data,index,&value) == S_OK && V_VT(&value) == VT_UNKNOWN);
    HANDLE node;
    CHECK(from_variant(&value,&node) == S_OK && node);
    CHECK(pVariantClear(&value) == S_OK && pSafeArrayDestroy(data) == S_OK);
    req.scope = 2;
    CHECK(update(node,&req,0,NULL,&data,&tree) == E_NOTIMPL && !data && !tree);
    req.scope = 1;
    truth = 1;
    CHECK(update(node,&req,1,NULL,&data,&tree) == S_OK && !data && !tree);
    req.property_count = -1;
    CHECK(update(node,&req,1,NULL,&data,&tree) == E_INVALIDARG && !data && !tree);
    CHECK(release(node) && !release(node));
    CHECK(pDestroyWindow(hwnd) && pUnregisterClassW(cls.lpszClassName,cls.hInstance));
    puts("PASS com_uia_cache");
    return 0;
}
