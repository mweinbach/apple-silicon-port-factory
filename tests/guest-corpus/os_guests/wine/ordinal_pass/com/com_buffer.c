// In-process WinRT IBuffer copy and length-triggered copyback.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT(WINAPI *init_fn)(DWORD);
typedef void(WINAPI *finish_fn)(void);
typedef HRESULT(WINAPI *string_fn)(LPCWSTR,DWORD,void **);
typedef HRESULT(WINAPI *delete_fn)(void *);
typedef HRESULT(WINAPI *factory_fn)(void *,const GUID *,void **);
typedef HRESULT(WINAPI *stream_fn)(HGLOBAL,BOOL,void **);
typedef HRESULT(WINAPI *get_fn)(void **);
typedef HRESULT(WINAPI *create_fn)(void *,UINT32,void **);
typedef HRESULT(WINAPI *query_fn)(void *,const GUID *,void **);
typedef HRESULT(WINAPI *bytes_fn)(void *,BYTE **);
typedef HRESULT(WINAPI *value_fn)(void *,UINT32 *);
typedef HRESULT(WINAPI *put_fn)(void *,UINT32);
typedef HRESULT(WINAPI *marshal_fn)(void *,void *,const GUID *,void *,DWORD,void *,DWORD);
typedef HRESULT(WINAPI *unmarshal_fn)(void *,void *,const GUID *,void **);
typedef HRESULT(WINAPI *seek_fn)(void *,LONGLONG,DWORD,ULONGLONG *);
typedef ULONG(WINAPI *release_fn)(void *);
#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
#define DROP(p) SLOT(p,2,release_fn)(p)
static const GUID factory_iid = {0x71af914d,0xc10f,0x484b,{0xbc,0x50,0x14,0xbc,0x62,0x3b,0x3a,0x27}};
static const GUID buffer_iid = {0x905a0fe0,0xbc53,0x11df,{0x8c,0x49,0,0x1e,0x4f,0xc6,0x86,0xda}};
static const GUID access_iid = {0x905a0fef,0xbc53,0x11df,{0x8c,0x49,0,0x1e,0x4f,0xc6,0x86,0xda}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll"), ole = LoadLibraryW(L"ole32.dll");
    HMODULE types = LoadLibraryW(L"wintypes.dll");
    CHECK(com && ole && types);

#define LOAD(mod,name,type,sym) type name = (type)(void *)GetProcAddress(mod,sym); CHECK(name)
    LOAD(com,init,init_fn,"RoInitialize");
    LOAD(com,finish,finish_fn,"RoUninitialize");
    LOAD(com,text,string_fn,"WindowsCreateString");
    LOAD(com,dispose,delete_fn,"WindowsDeleteString");
    LOAD(com,factory,factory_fn,"RoGetActivationFactory");
    LOAD(ole,memory,stream_fn,"CreateStreamOnHGlobal");
    LOAD(types,get,get_fn,"RoGetBufferMarshaler");
#undef LOAD
    CHECK(init(0) == S_OK);
    void *name,*maker,*src,*acc,*stream,*marshaler,*copy,*copy_access;
    BYTE *bytes,*clone;
    const WCHAR runtime[] = L"Windows.Storage.Streams.Buffer";
    CHECK(text(runtime,(DWORD)wcslen(runtime),&name) == S_OK);
    CHECK(factory(name,&factory_iid,&maker) == S_OK && maker);
    CHECK(dispose(name) == S_OK);
    CHECK(SLOT(maker,6,create_fn)(maker,8,&src) == S_OK && src);
    CHECK(SLOT(src,0,query_fn)(src,&access_iid,&acc) == S_OK && acc);
    CHECK(SLOT(acc,3,bytes_fn)(acc,&bytes) == S_OK && bytes);
    memcpy(bytes,"abc",3);
    CHECK(SLOT(src,8,put_fn)(src,3) == S_OK);
    CHECK(memory(NULL,TRUE,&stream) == S_OK && stream);
    CHECK(get(NULL) == E_POINTER);
    CHECK(get(&marshaler) == S_OK && marshaler);
    CHECK(SLOT(marshaler,5,marshal_fn)(marshaler,stream,&buffer_iid,src,2,NULL,0) == CO_E_NOT_SUPPORTED);
    CHECK(SLOT(marshaler,5,marshal_fn)(marshaler,stream,&buffer_iid,src,3,NULL,0) == S_OK);
    bytes[0] = 'x';
    CHECK(SLOT(stream,5,seek_fn)(stream,0,0,NULL) == S_OK);
    CHECK(SLOT(marshaler,6,unmarshal_fn)(marshaler,stream,&buffer_iid,&copy) == S_OK);
    CHECK(copy && copy != src);

    CHECK(SLOT(copy,0,query_fn)(copy,&access_iid,&copy_access) == S_OK && copy_access);
    CHECK(SLOT(copy_access,3,bytes_fn)(copy_access,&clone) == S_OK && clone != bytes);
    UINT32 n;
    CHECK(SLOT(copy,6,value_fn)(copy,&n) == S_OK && n == 8);
    CHECK(SLOT(copy,7,value_fn)(copy,&n) == S_OK && n == 3);
    CHECK(!memcmp(clone,"abc",3));
    memcpy(clone,"word",4);
    CHECK(SLOT(copy,8,put_fn)(copy,9) == E_INVALIDARG && bytes[0] == 'x');
    CHECK(SLOT(copy,8,put_fn)(copy,4) == S_OK);
    CHECK(SLOT(src,7,value_fn)(src,&n) == S_OK && n == 4);
    CHECK(!memcmp(bytes,"word",4));
    DROP(copy_access);
    CHECK(DROP(copy) == 0);
    DROP(stream);
    DROP(marshaler);
    DROP(acc);
    CHECK(DROP(src) == 0);
    DROP(maker);
    finish();
    puts("PASS com_buffer");
    return 0;
}
