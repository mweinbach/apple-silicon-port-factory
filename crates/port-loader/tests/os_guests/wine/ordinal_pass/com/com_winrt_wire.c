// Win64 HSTRING context carriers and owned local interface release.
#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT(WINAPI *new_fn)(LPCWSTR,UINT,void **);
typedef HRESULT(WINAPI *delete_fn)(void *);
typedef LPCWSTR(WINAPI *raw_fn)(void *,DWORD *);
typedef HRESULT(WINAPI *error_fn)(void **);
typedef ULONG(WINAPI *count_fn)(void *);
typedef void(WINAPI *drop_fn)(void *);
typedef ULONG(WINAPI *size_fn)(ULONG *,ULONG,void **);
typedef BYTE *(WINAPI *wire_fn)(ULONG *,BYTE *,void **);
typedef void(WINAPI *free_fn)(ULONG *,void **);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll");
    CHECK(com);
#define LOAD(name,type,sym) type name = (type)(void *)GetProcAddress(com,sym); CHECK(name)
    LOAD(create,new_fn,"WindowsCreateString");
    LOAD(dispose,delete_fn,"WindowsDeleteString");
    LOAD(raw,raw_fn,"WindowsGetStringRawBuffer");
    LOAD(size,size_fn,"HSTRING_UserSize64");
    LOAD(put,wire_fn,"HSTRING_UserMarshal64");
    LOAD(get,wire_fn,"HSTRING_UserUnmarshal64");
    LOAD(release,free_fn,"HSTRING_UserFree64");
    LOAD(error,error_fn,"CreateErrorInfo");
    LOAD(drop,drop_fn,"WdtpInterfacePointer_UserFree64");
#undef LOAD
    void *string = NULL;
    const WCHAR text[] = {65,0,0x2603,0};
    CHECK(create(text,3,&string) == S_OK && string);
    for (ULONG flags = 0; flags <= 3; flags += 3) {
        ULONGLONG words[4];
        BYTE *base = (BYTE *)words;
        memset(base,0x55,sizeof(words));
        ULONG length = size(&flags,1,&string);
        CHECK(length == (flags == 3 ? 24u : 22u));
        CHECK(put(&flags,base+1,&string) == base+length);
        CHECK(base[7] == 0x55 && base[length] == 0x55);

        void *copy = NULL;
        CHECK(get(&flags,base+1,&copy) == base+length);
        DWORD chars = 0;
        LPCWSTR data = raw(copy,&chars);
        CHECK(data && chars == 3 && !memcmp(data,text,6));
        CHECK((string == copy) == (flags == 3));
        release(&flags,&copy);
        if (!flags) CHECK(dispose(copy) == S_OK);
    }
    CHECK(dispose(string) == S_OK);
    void *info;
    CHECK(error(&info) == S_OK && info);
    CHECK(((count_fn)(*(void ***)info)[1])(info) == 2);
    drop(info);
    CHECK(((count_fn)(*(void ***)info)[2])(info) == 0);
    puts("PASS com_winrt_wire");
    return 0;
}
