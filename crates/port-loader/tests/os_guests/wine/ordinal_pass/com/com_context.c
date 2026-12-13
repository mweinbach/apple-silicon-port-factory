// Query the same COM apartment through OLE32 and COMBASE.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT(WINAPI *init_fn)(void *, DWORD);
typedef void(WINAPI *cleanup_fn)(void);
typedef HRESULT(WINAPI *object_fn)(const GUID *, void **);
typedef HRESULT(WINAPI *token_fn)(ULONG_PTR *);
typedef HRESULT(WINAPI *caller_fn)(DWORD *);
typedef BOOL(WINAPI *connected_fn)(void *);
typedef BOOL(WINAPI *ole1_fn)(const GUID *);
typedef HRESULT(WINAPI *tls_fn)(BYTE **);
typedef void(WINAPI *detach_fn)(BYTE *);
typedef HRESULT(WINAPI *decode_fn)(DWORD, UINT64, void *);
typedef HRESULT(WINAPI *call_fn)(int, ULONG *);
typedef HRESULT(WINAPI *activation_fn)(GUID, DWORD, DWORD *);
typedef HRESULT(WINAPI *wow_fn)(DWORD, DWORD);
typedef HRESULT(WINAPI *string_fn)(LPCWSTR, UINT, void **);
typedef HRESULT(WINAPI *factory_fn)(void *, void **);
typedef HRESULT(WINAPI *classes_fn)(void *, void ***, DWORD *);
typedef HRESULT(WINAPI *delete_fn)(void *);
typedef ULONG(WINAPI *release_fn)(void *);

static ULONG drop(void *object) {
    release_fn release = (release_fn)(*(void ***)object)[2];
    return release(object);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(com && ole);
    init_fn init = (init_fn)(void *)GetProcAddress(ole,"CoInitializeEx");
    cleanup_fn uninit = (cleanup_fn)(void *)GetProcAddress(com,"CoUninitialize");
    cleanup_fn compat = (cleanup_fn)(void *)GetProcAddress(ole,"CoFreeAllLibraries");
    object_fn object = (object_fn)(void *)GetProcAddress(ole,"CoGetObjectContext");
    token_fn context = (token_fn)(void *)GetProcAddress(com,"CoGetContextToken");
    caller_fn caller = (caller_fn)(void *)GetProcAddress(com,"CoGetCallerTID");
    connected_fn connected = (connected_fn)(void *)GetProcAddress(ole,"CoIsHandlerConnected");
    ole1_fn legacy = (ole1_fn)(void *)GetProcAddress(com,"CoIsOle1Class");
    tls_fn alloc = (tls_fn)(void *)GetProcAddress(com,"InternalTlsAllocData");
    detach_fn detach = (detach_fn)(void *)GetProcAddress(com,"CleanupTlsOleState");
    decode_fn decode = (decode_fn)(void *)GetProcAddress(com,"CoDecodeProxy");
    call_fn call_state = (call_fn)(void *)GetProcAddress(com,"CoGetCallState");
    activation_fn act_state = (activation_fn)(void *)GetProcAddress(ole,"CoGetActivationState");
    wow_fn wow = (wow_fn)(void *)GetProcAddress(com,"CoInitializeWOW");
    wow_fn ole_wow = (wow_fn)(void *)GetProcAddress(ole,"OleInitializeWOW");
    CHECK(init && uninit && compat && object && context && caller && connected && legacy);
    CHECK(alloc && detach && decode && call_state && act_state && wow && ole_wow);
    CHECK(GetProcAddress(com,"RoFailFastWithErrorContext"));
    CHECK(GetProcAddress(com,"RoFailFastWithErrorContextInternal2"));
    GUID iid = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}}, old = iid;
    old.Data1 = 0x3000c;
    CHECK(legacy(&old) && !legacy(&iid));
    DWORD sentinel = 0x55555555;
    CHECK(call_state(-1,&sentinel) == E_NOTIMPL && sentinel == 0x55555555);
    CHECK(act_state(old,7,&sentinel) == E_NOTIMPL && sentinel == 0x55555555);
    CHECK(wow(0,0) == (HRESULT)0x80004021 && ole_wow(0,0) == (HRESULT)0x80004021);
    BYTE *block = NULL;
    CHECK(alloc(&block) == S_OK && block);
    CHECK(*(BYTE **)(block+288) == block+288 && *(BYTE **)(block+296) == block+288);
    CHECK(init(NULL,2) == S_OK && *(DWORD *)(block+32) == 1);
    CHECK(init(NULL,2) == S_FALSE && *(DWORD *)(block+32) == 2);
    uninit();
    DWORD tid = 0;
    CHECK(caller(&tid) == S_OK && tid == GetCurrentThreadId());
    ULONG_PTR token = 0;
    void *ref = NULL;
    CHECK(context(&token) == S_OK && token && *(ULONG_PTR *)(block+72) == token);
    CHECK(object(&iid,&ref) == S_OK && (ULONG_PTR)ref == token);
    CHECK(connected(ref) && !connected(NULL));
    DWORD server[4] = {1,2,3,4};
    CHECK(decode(GetCurrentProcessId(),(UINT64)(ULONG_PTR)ref,server) == (HRESULT)0x80010113);
    CHECK(server[0] == 1 && server[3] == 4);
    drop(ref);
    compat();
    uninit();
    CHECK(!*(DWORD *)(block+32));
    CHECK(init(NULL,0) == S_OK && caller(&tid) == S_OK && !tid);
    uninit();
    detach(block);

    string_fn make = (string_fn)(void *)GetProcAddress(com,"WindowsCreateString");
    delete_fn destroy = (delete_fn)(void *)GetProcAddress(com,"WindowsDeleteString");
    factory_fn factory = (factory_fn)(void *)GetProcAddress(com,"DllGetActivationFactory");
    classes_fn classes = (classes_fn)(void *)GetProcAddress(com,"RoGetServerActivatableClasses");
    CHECK(make && destroy && factory && classes);
    WCHAR name[] = L"Windows.Foundation.PropertyValue";
    void *h = NULL, **ids = (void **)1;
    DWORD count = 9;
    CHECK(make(name, (UINT)(sizeof(name)/2-1), &h) == S_OK);
    CHECK(classes(h,&ids,&count) == (HRESULT)0x80040154 && !ids && !count);
    CHECK(factory(h,&ref) == S_OK && ref && drop(ref) == 0);
    CHECK(destroy(h) == S_OK);
    puts("PASS com_context");
    return 0;
}
