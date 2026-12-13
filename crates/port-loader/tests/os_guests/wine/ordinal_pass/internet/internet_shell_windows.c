// SHDOCVW ordinal dispatch with an isolated, registered guest collection.
#undef _WIN32_WINNT
#include "check.h"
#include <exdisp.h>

typedef DWORD (WINAPI *init_fn)(void);
typedef void (WINAPI *stop_fn)(void);
typedef IShellWindows *(WINAPI *windows_fn)(BOOL);
typedef HRESULT (WINAPI *notify_fn)(IShellWindows *, LONG, const BYTE *);
typedef HRESULT (WINAPI *find_fn)(const BYTE *, DWORD, LONG *, IWebBrowserApp **);
typedef HRESULT (WINAPI *pending_fn)(DWORD, const BYTE *, DWORD, LONG *);
typedef HRESULT (WINAPI *revoke_fn)(LONG);
typedef BOOL (WINAPI *equal_fn)(const BYTE *,const BYTE *,BOOL);
#define SLOT(type,var,index,symbol) type var=(type)(void *)GetProcAddress(lib,MAKEINTRESOURCEA(index)); \
    CHECK(var && !GetProcAddress(lib,#symbol) && !GetProcAddress(lib,"#" #index))
static const GUID class_id={0x9ba05972,0xf6a8,0x11cf,{0xa4,0x42,0,0xa0,0xc9,0x0a,0x8f,0x39}};
static const GUID factory_iid={1,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID windows_iid={0x85cb6900,0x4d95,0x11cf,{0x96,0x0c,0,0x80,0xc7,0xf4,0xee,0x85}};
static const BYTE item[]={4,0,0x24,0x73,0,0};
static ULONG factory_refs=1, window_refs=1;
static unsigned phase;
static int valid(VARIANT *v) {
    if (!v || V_VT(v)!=(VT_ARRAY|VT_UI1)) return 0;
    SAFEARRAY *array=V_ARRAY(v);
    return array && array->cDims==1 && array->cbElements==1 &&
        array->rgsabound[0].cElements==sizeof(item) && !memcmp(array->pvData,item,sizeof(item));
}
static ULONG WINAPI drop_window(IShellWindows *w) { (void)w; return --window_refs; }
static ULONG WINAPI add_window(IShellWindows *w) { (void)w; return ++window_refs; }
static HRESULT WINAPI pending(IShellWindows *w,LONG id,VARIANT *v,VARIANT *root,int kind,LONG *token) {
    (void)w;
    if (!valid(v) || id!=321 || !root || V_VT(root)!=VT_EMPTY || kind!=SWC_EXPLORER) return E_FAIL;
    phase=1;
    *token=55;
    return S_OK;
}
static HRESULT WINAPI navigate(IShellWindows *w,LONG token,VARIANT *v) {
    (void)w;
    if (phase!=1 || token!=55 || !valid(v)) return E_INVALIDARG;
    phase=2;
    return S_OK;
}
static HRESULT WINAPI find(IShellWindows *w,VARIANT *v,VARIANT *root,int kind,LONG *hwnd,int flags,IDispatch **out) {
    (void)w;
    if (!valid(v) || !root || V_VT(root)!=VT_EMPTY || kind!=SWC_EXPLORER || flags) return E_FAIL;
    *out=NULL;
    if (phase!=2) return S_FALSE;
    *hwnd=334;
    return S_OK;
}
static HRESULT WINAPI remove_window(IShellWindows *w,LONG token) {
    (void)w;
    if (phase!=2 || token!=55) return S_FALSE;
    phase=3;
    return S_OK;
}
static IShellWindowsVtbl methods={.AddRef=add_window,.Release=drop_window,.RegisterPending=pending,
    .OnNavigate=navigate,.FindWindowSW=find,.Revoke=remove_window};
static IShellWindows collection={&methods};

static ULONG WINAPI retain(IClassFactory *f) { (void)f; return ++factory_refs; }
static ULONG WINAPI release(IClassFactory *f) { (void)f; return --factory_refs; }
static HRESULT WINAPI query(IClassFactory *f,REFIID id,void **out) {
    if (memcmp(id,&factory_iid,sizeof(*id))) return E_NOINTERFACE;
    retain(f);
    *out=f;
    return S_OK;
}
static HRESULT WINAPI create(IClassFactory *f,IUnknown *outer,REFIID id,void **out) {
    (void)f;
    if (outer || memcmp(id,&windows_iid,sizeof(*id))) return E_NOINTERFACE;
    add_window(&collection);
    *out=&collection;
    return S_OK;
}
static IClassFactoryVtbl server={.QueryInterface=query,.AddRef=retain,.Release=release,.CreateInstance=create};
static IClassFactory factory={&server};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib=LoadLibraryA("shdocvw.dll"), ole=LoadLibraryA("ole32.dll");
    CHECK(lib && ole);
    __typeof__(&CoRegisterClassObject) install=(void *)GetProcAddress(ole,"CoRegisterClassObject");
    __typeof__(&CoRevokeClassObject) uninstall=(void *)GetProcAddress(ole,"CoRevokeClassObject");
    init_fn init=(init_fn)(void *)GetProcAddress(lib,MAKEINTRESOURCEA(110));
    CHECK(install && uninstall && init);
    SLOT(stop_fn,stop,111,WinList_Terminate);
    SLOT(notify_fn,notify,177,WinList_NotifyNewLocation);
    SLOT(find_fn,lookup,178,WinList_FindFolderWindow);
    SLOT(windows_fn,windows,179,WinList_GetShellWindows);
    SLOT(pending_fn,start,180,WinList_RegisterPending);
    SLOT(revoke_fn,revoke,181,WinList_Revoke);
    SLOT(equal_fn,equal,219,IEILIsEqual);
    BYTE odd[sizeof(item)+1];
    memcpy(odd+1,item,sizeof(item));
    CHECK(equal(item,odd+1,FALSE));
    odd[4]^=1;
    CHECK(!equal(item,odd+1,FALSE));
    DWORD registration=0;
    LONG token=71, hwnd=23;
    CHECK(!windows(FALSE) && !init());
    CHECK(start(321,item,0,&token)==REGDB_E_CLASSNOTREG && token==71);
    CHECK(install(&class_id,(IUnknown *)&factory,CLSCTX_LOCAL_SERVER,REGCLS_MULTIPLEUSE,&registration)==S_OK);
    CHECK(init() && uninstall(registration)==S_OK && factory_refs==1);
    IShellWindows *list=windows(FALSE);
    CHECK(list==&collection);
    CHECK(start(321,item,0,&token)==S_OK && token==55);
    CHECK(lookup(item,0,&hwnd,NULL)==S_FALSE && hwnd==0);
    CHECK(notify(list,54,item)==E_INVALIDARG);
    CHECK(notify(list,token,item)==S_OK);
    CHECK(lookup(item,0,&hwnd,NULL)==S_OK && hwnd==334);
    CHECK(revoke(token)==S_OK && phase==3);
    list->lpVtbl->Release(list);
    stop();
    CHECK(!windows(FALSE) && window_refs==1);
    puts("PASS internet_shell_windows");
    return 0;
}
