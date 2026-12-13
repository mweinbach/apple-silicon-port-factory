// WinRT restricted errors, reference liveness and guest-only stack snapshots.
#undef _WIN32_WINNT
#include "check.h"
typedef BOOL (WINAPI *enabled_fn)(void);
typedef BOOL (WINAPI *originate_fn)(HRESULT,UINT,LPCWSTR);
typedef HRESULT (WINAPI *capture_fn)(HRESULT);
typedef HRESULT (WINAPI *matching_fn)(HRESULT,void **);
typedef HRESULT (WINAPI *resolve_fn)(LPCWSTR,void **);
typedef HRESULT (WINAPI *get_ref_fn)(void *,WCHAR **);
typedef ULONG (WINAPI *release_fn)(void *);
typedef void (WINAPI *free_fn)(WCHAR *);
typedef HRESULT (WINAPI *read_fn)(void *,UINT_PTR,UINT32,BYTE *);
typedef HRESULT (WINAPI *thread_fn)(UINT_PTR,USHORT,read_fn,void *,UINT_PTR *);
typedef HRESULT (WINAPI *stack_fn)(UINT_PTR,USHORT,read_fn,void *,UINT32 *,UINT_PTR *);

static HRESULT WINAPI read_local(void *context, UINT_PTR address, UINT32 length, BYTE *out) {
    if (!context) return E_ABORT;
    (*(unsigned *)context)++;
    memcpy(out,(const void *)address,length);
    return S_OK;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll"), aut = LoadLibraryW(L"oleaut32.dll");
    CHECK(com && aut);
#define LOAD(name, type, text) type name = (type)(void *)GetProcAddress(com,text); CHECK(name)
    LOAD(enabled,enabled_fn,"IsErrorPropagationEnabled");
    LOAD(originate,originate_fn,"RoOriginateErrorW");
    LOAD(capture,capture_fn,"RoCaptureErrorContext");
    LOAD(matching,matching_fn,"RoGetMatchingRestrictedErrorInfo");
    LOAD(resolve,resolve_fn,"RoResolveRestrictedErrorInfoReference");
    LOAD(thread,thread_fn,"RoInspectThreadErrorInfo");
    LOAD(stack,stack_fn,"RoInspectCapturedStackBackTrace");
#undef LOAD
    free_fn free_string = (free_fn)(void *)GetProcAddress(aut,"SysFreeString");
    CHECK(free_string && enabled());
    CHECK(originate(E_FAIL,5,L"fault"));
    CHECK(capture(E_FAIL) == S_OK);
    UINT_PTR teb = (UINT_PTR)NtCurrentTeb(), address = 0x1234, frames = 0;
    unsigned calls = 0;
    UINT32 count = 0;

    CHECK(thread(teb,0x014c,read_local,&calls,&address) == E_INVALIDARG);
    CHECK(thread(teb,0x8664,read_local,NULL,&address) == E_ABORT);
    CHECK(address == 0x1234 && !calls);
    CHECK(thread(teb,0x8664,read_local,&calls,&address) == S_OK && address);
    CHECK(stack(address,0x8664,read_local,&calls,&count,&frames) == S_OK);
    CHECK(calls >= 3 && count && frames && *(UINT_PTR *)frames);
    void *error = NULL, *copy = NULL;
    CHECK(matching(E_FAIL,&error) == S_OK && error == (void *)address);
    CHECK(thread(teb,0x8664,read_local,&calls,&address) == S_FALSE && !address);
    get_ref_fn reference = (get_ref_fn)(*(void ***)error)[4];
    release_fn release = (release_fn)(*(void ***)error)[2];
    WCHAR *text = NULL;
    CHECK(reference(error,&text) == S_OK && text && *text);
    CHECK(resolve(text,&copy) == S_OK && copy == error);
    CHECK(release(error) == 1);
    CHECK(release(copy) == 0);
    CHECK(resolve(text,&copy) == E_INVALIDARG && !copy);
    free_string(text);
    puts("PASS com_errors");
    return 0;
}
