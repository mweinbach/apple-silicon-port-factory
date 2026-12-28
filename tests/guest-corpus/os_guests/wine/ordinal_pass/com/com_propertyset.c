// Non-agile IPropertySet and a typed WinRT buffer round-trip.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT(WINAPI *new_fn)(void **);
typedef HRESULT(WINAPI *text_fn)(LPCWSTR,UINT,void **);
typedef LPCWSTR(WINAPI *raw_fn)(void *,DWORD *);
typedef HRESULT(WINAPI *string_fn)(void *,void **);
typedef HRESULT(WINAPI *dispose_fn)(void *);
typedef HRESULT(WINAPI *factory_fn)(void *,const GUID *,void **);
typedef HRESULT(WINAPI *integer_fn)(void *,INT32,void **);
typedef HRESULT(WINAPI *insert_fn)(void *,void *,void *,BYTE *);
typedef HRESULT(WINAPI *output_fn)(void *,void *,void **);
typedef HRESULT(WINAPI *decode_fn)(void *,void *,void *);
typedef HRESULT(WINAPI *number_fn)(void *,INT32 *);
typedef HRESULT(WINAPI *length_fn)(void *,UINT32);
typedef ULONG(WINAPI *release_fn)(void *);
#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
#define DROP(p) SLOT(p,2,release_fn)(p)

static const GUID map_id = {0x1b0d3570,0x0877,0x5ec2,{0x8a,0x2c,0x3b,0x95,0x39,0x50,0x6a,0xca}};
static const GUID agile_id = {0x94ea2b94,0xe9cc,0x49e0,{0xc0,0xff,0xee,0x64,0xca,0x8f,0x5b,0x90}};
static const GUID statics = {0x629bdbc8,0xd932,0x4ff4,{0x96,0xb9,0x8d,0x96,0xc5,0xc1,0xe8,0x58}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE types = LoadLibraryW(L"wintypes.dll"), com = LoadLibraryW(L"combase.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(types && com && ole);
#define LOAD(dll,name,type,sym) type name = (type)(void *)GetProcAddress(dll,sym); CHECK(name)
    LOAD(types,make,new_fn,"RoCreateNonAgilePropertySet");
    LOAD(types,serializer,new_fn,"RoCreatePropertySetSerializer");
    LOAD(com,text,text_fn,"WindowsCreateString");
    LOAD(ole,ole_text,text_fn,"WindowsCreateString");
    LOAD(com,raw,raw_fn,"WindowsGetStringRawBuffer");
    LOAD(com,dispose,dispose_fn,"WindowsDeleteString");
    LOAD(com,factory,factory_fn,"RoGetActivationFactory");
#undef LOAD

    void *source,*dest,*map,*target,*helper,*name,*key,*values,*number,*buffer,*item = (void *)1;
    CHECK(make(NULL) == E_POINTER && serializer(NULL) == E_POINTER);
    CHECK(make(&source) == S_OK && source);
    CHECK(make(&dest) == S_OK && dest);
    CHECK(serializer(&helper) == S_OK && helper);
    CHECK(SLOT(source,0,factory_fn)(source,&agile_id,&item) == E_NOINTERFACE && !item);
    CHECK(SLOT(source,0,factory_fn)(source,&map_id,&map) == S_OK && map);
    CHECK(SLOT(dest,0,factory_fn)(dest,&map_id,&target) == S_OK && target);
    const WCHAR runtime[] = L"Windows.Foundation.PropertyValue";
    CHECK(text(runtime,(UINT)wcslen(runtime),&name) == S_OK);
    CHECK(factory(name,&statics,&values) == S_OK && values);
    dispose(name);
    CHECK(text(L"x\0y",3,&key) == S_OK);
    CHECK(SLOT(values,10,integer_fn)(values,-345,&number) == S_OK && number);
    BYTE replaced = 0x55;
    CHECK(SLOT(map,10,insert_fn)(map,key,number,&replaced) == S_OK && !replaced);
    CHECK(DROP(number) == 1);
    void *other,*string_value;
    CHECK(ole_text(L"second",6,&other) == S_OK);
    CHECK(SLOT(values,18,output_fn)(values,key,&string_value) == S_OK && string_value);
    CHECK(SLOT(map,10,insert_fn)(map,other,string_value,&replaced) == S_OK && !replaced);
    CHECK(DROP(string_value) == 1);
    CHECK(SLOT(helper,6,output_fn)(helper,source,&buffer) == S_OK && buffer);
    CHECK(SLOT(helper,7,decode_fn)(helper,dest,buffer) == S_OK);
    CHECK(SLOT(buffer,8,length_fn)(buffer,1) == S_OK);
    CHECK(SLOT(helper,7,decode_fn)(helper,dest,buffer) == E_INVALIDARG);
    CHECK(SLOT(target,6,output_fn)(target,key,&item) == S_OK && item);
    INT32 value = 0;
    CHECK(SLOT(item,11,number_fn)(item,&value) == S_OK && value == -345);
    dispose(key);
    DROP(item);
    CHECK(SLOT(target,6,output_fn)(target,other,&item) == S_OK && item);
    void *restored;
    CHECK(SLOT(item,19,string_fn)(item,&restored) == S_OK && restored);
    DWORD chars=0;
    LPCWSTR units=raw(restored,&chars);
    CHECK(units && chars == 3 && !memcmp(units,L"x\0y",6));
    dispose(restored);
    dispose(other);
    DROP(item);
    DROP(buffer);
    DROP(values);
    DROP(map);
    DROP(target);
    CHECK(DROP(dest) == 0 && DROP(source) == 0);
    CHECK(DROP(helper) == 0);
    puts("PASS com_propertyset");
    return 0;
}
