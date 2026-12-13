// Installed WinRT DLL metadata. The object must survive freeing its
// input HSTRING and releasing its primary interface before the DLL view.
#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT(WINAPI *text_fn)(LPCWSTR,UINT,void **);
typedef HRESULT(WINAPI *dispose_fn)(void *);
typedef LPCWSTR(WINAPI *raw_fn)(void *,DWORD *);
typedef HRESULT(WINAPI *output_fn)(void *,void **);
typedef HRESULT(WINAPI *query_fn)(void *,const GUID *,void **);
typedef HRESULT(WINAPI *number_fn)(void *,INT *);
typedef HRESULT(WINAPI *iids_fn)(void *,ULONG *,GUID **);
typedef ULONG(WINAPI *release_fn)(void *);
typedef void(WINAPI *free_fn)(void *);
#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
#define DROP(p) SLOT(p,2,release_fn)(p)

static const GUID dll_id = {0xc8aa04f6,0x66c6,0x46a3,{0x8f,0xe6,0xf5,0x6b,0xe7,0xdd,0xc0,0x91}};
static const GUID unknown_id = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll");
    CHECK(com);
#define LOAD(name,type,sym) type name = (type)(void *)GetProcAddress(com,sym); CHECK(name)
    LOAD(text,text_fn,"WindowsCreateString");
    LOAD(dispose,dispose_fn,"WindowsDeleteString");
    LOAD(raw,raw_fn,"WindowsGetStringRawBuffer");
    LOAD(lookup,output_fn,"RoGetActivatableClassRegistration");
    LOAD(free_ids,free_fn,"CoTaskMemFree");
#undef LOAD
    void *name,*entry=(void *)1,*view,*server,*identity;
    CHECK(lookup(NULL,NULL)==E_POINTER);
    CHECK(text(L"No.Class",8,&name)==S_OK);
    CHECK(lookup(name,&entry)==REGDB_E_CLASSNOTREG && !entry);
    dispose(name);
    const WCHAR runtime[]=L"Windows.Foundation.Uri";
    CHECK(text(runtime,(UINT)wcslen(runtime),&name)==S_OK);
    CHECK(lookup(name,&entry)==S_OK && entry);
    dispose(name);
    CHECK(SLOT(entry,6,output_fn)(entry,&name)==S_OK);
    CHECK(!wcscmp(runtime,raw(name,NULL)));
    dispose(name);
    INT result;
    for (int slot=7;slot<=9;slot++) {
        result=-1;
        CHECK(SLOT(entry,slot,number_fn)(entry,&result)==S_OK && !result);
    }
    CHECK(SLOT(entry,10,output_fn)(entry,&view)==S_OK && view);
    result=-1;
    CHECK(SLOT(view,7,number_fn)(view,&result)==S_OK && !result);
    CHECK(DROP(view)==0);
    ULONG count=0;
    GUID *ids=NULL;
    CHECK(SLOT(entry,3,iids_fn)(entry,&count,&ids)==S_OK && count==2);
    CHECK(ids && !memcmp(&ids[1],&dll_id,sizeof(GUID)));
    free_ids(ids);
    CHECK(SLOT(entry,0,query_fn)(entry,&dll_id,&server)==S_OK && server!=entry);
    CHECK(DROP(entry)==1);
    CHECK(SLOT(server,0,query_fn)(server,&unknown_id,&identity)==S_OK && identity==entry);
    CHECK(SLOT(server,6,output_fn)(server,&name)==S_OK);
    CHECK(!wcscmp(raw(name,NULL),L"C:\\Windows\\system32\\combase.dll"));
    dispose(name);
    result=-1;
    CHECK(SLOT(server,7,number_fn)(server,&result)==S_OK && !result);
    CHECK(DROP(server)==1 && DROP(identity)==0);
    puts("PASS com_registration");
    return 0;
}
