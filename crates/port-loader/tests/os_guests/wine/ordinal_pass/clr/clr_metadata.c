// Exercise IMetaDataAssemblyImport with an in-memory ECMA-335 metadata root.
#undef _WIN32_WINNT
#include "check.h"
#include <cor.h>

typedef HRESULT (WINAPI *factory_fn)(const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *open_fn)(LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *reopen_fn)(void *, const void *, ULONG);
typedef HRESULT (WINAPI *reopen_ex_fn)(void *, const void *, ULONG, DWORD);

static const GUID clsid = {0xe5cb7a31,0x7512,0x11d2,{0x89,0xce,0,0x80,0xc7,0x92,0xe5,0xd8}};
static const GUID disp = {0x809c652e,0x7396,0x11d2,{0x97,0x71,0,0xa0,0xc9,0xb4,0xd5,0x0c}};
static const GUID asmi = {0xee62470b,0xe94b,0x424e,{0x9b,0x7c,0x2f,0,0xc9,0x24,0x9f,0x93}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    HMODULE core = LoadLibraryW(L"mscorwks.dll");
    CHECK(shim && core);
    factory_fn create = (factory_fn)(void *)GetProcAddress(shim,"MetaDataGetDispenser");
    open_fn open = (open_fn)(void *)GetProcAddress(core,"GetAssemblyMDImport");
    reopen_fn reload = (reopen_fn)(void *)GetProcAddress(shim,MAKEINTRESOURCEA(23));
    reopen_ex_fn reload_ex = (reopen_ex_fn)(void *)GetProcAddress(core,"ReOpenMetaDataWithMemoryEx");
    CHECK(create && open && reload && reload_ex);
    CHECK(GetProcAddress(shim,"ReOpenMetaDataWithMemory") == GetProcAddress(shim,MAKEINTRESOURCEA(23)));
    IMetaDataDispenser *d = NULL;
    IMetaDataAssemblyImport *a = (void *)(uintptr_t)1;
    CHECK(open(NULL,&asmi,(void **)&a) == E_POINTER && !a);
    CHECK(create(&clsid,&disp,(void **)&d) == S_OK && d);
    BYTE data[236] = {
        'B','S','J','B',1,0,1, [12]=12, [30]=3,
        [32]=80, [36]=120, [40]='#','~',
        [44]=200, [48]=28, [52]='#','S','t','r','i','n','g','s',
        [64]=228, [68]=8, [72]='#','B','l','o','b',
        [84]=2, [87]=1, [92]=0xc9,1, [104]=1,[108]=1,[112]=1,[116]=1,[120]=1,
        [124]=4,0x80, [128]=3,[130]=2,[136]=0x10,[140]=1,[142]=1,[144]=7,
        [146]=4,[158]=1,[160]=10,[164]=5,
        [166]=1,[170]=14,[172]=5,
        [174]=1,[178]=2,[181]=2,[182]=19,[184]=21,[186]=4,
        [188]=7,[192]=1,[196]=26,
        [229]=3,5,6,7,2,8,9
    };
    memcpy(data+16,"v4.0.30319",11);
    memcpy(data+200,"\0Probe\0fr\0Lib\0part\0X\0Demo\0R",28);
    CHECK(FAILED(d->lpVtbl->OpenScopeOnMemory(d,data,sizeof(data)-1,0,&asmi,(IUnknown **)&a)) && !a);
    CHECK(d->lpVtbl->OpenScopeOnMemory(d,data,sizeof(data),0,&asmi,(IUnknown **)&a) == S_OK && a);
    mdAssembly token = 0;
    CHECK(a->lpVtbl->GetAssemblyFromScope(a,&token) == S_OK && token == 0x20000001);
    WCHAR buf[16] = {0,0,0,0,0x4321}, locale[8];
    ASSEMBLYMETADATA info = {0};
    info.szLocale = locale;
    info.cbLocale = 8;
    const void *key = NULL;
    ULONG n, size, hash;
    DWORD flags;
    CHECK(a->lpVtbl->GetAssemblyProps(a,token,&key,&size,&hash,buf,4,&n,&info,&flags) == (HRESULT)0x131106);
    CHECK(size == 3 && !memcmp(key,"\5\6\7",3) && hash == 0x8004 && flags == 0x11);
    CHECK(!wcscmp(buf,L"Pro") && buf[4] == 0x4321 && n == 6);
    CHECK(info.usMajorVersion == 3 && info.usMinorVersion == 2);
    CHECK(!wcscmp(locale,L"fr") && info.cbLocale == 3);
    HCORENUM e = NULL;
    mdAssemblyRef ref;
    CHECK(a->lpVtbl->EnumAssemblyRefs(a,&e,&ref,1,&n) == S_OK && n == 1 && ref == 0x23000001);
    const void *blob;
    CHECK(a->lpVtbl->GetAssemblyRefProps(a,ref,NULL,NULL,buf,16,&n,&info,&blob,&size,&flags) == S_OK);
    CHECK(!wcscmp(buf,L"Lib") && info.usMajorVersion == 4 && size == 2 && !memcmp(blob,"\10\11",2));
    a->lpVtbl->CloseEnum(a,e);
    mdFile file;
    e = NULL;
    CHECK(a->lpVtbl->EnumFiles(a,&e,&file,1,&n) == S_OK && file == 0x26000001);
    CHECK(a->lpVtbl->GetFileProps(a,file,buf,16,&n,&blob,&size,&flags) == S_OK);
    CHECK(!wcscmp(buf,L"part") && size == 2 && flags == 1);
    a->lpVtbl->CloseEnum(a,e);
    mdExportedType x;
    mdTypeDef td;
    mdToken impl;
    CHECK(a->lpVtbl->FindExportedTypeByName(a,L"Demo.X",0,&x) == S_OK && x == 0x27000001);
    CHECK(a->lpVtbl->GetExportedTypeProps(a,x,buf,16,&n,&impl,&td,&flags) == S_OK);
    CHECK(!wcscmp(buf,L"Demo.X") && impl == file && td == 0x02000002);
    DWORD off;
    mdManifestResource res;
    CHECK(a->lpVtbl->FindManifestResourceByName(a,L"R",&res) == S_OK && res == 0x28000001);
    CHECK(a->lpVtbl->GetManifestResourceProps(a,res,buf,16,&n,&impl,&off,&flags) == S_OK);
    CHECK(!wcscmp(buf,L"R") && impl == 0 && off == 7);
    CHECK(FAILED(reload(a,data,70)));
    CHECK(reload_ex(a,data,sizeof(data),0x20) == E_INVALIDARG);
    CHECK(a->lpVtbl->GetAssemblyProps(a,token,NULL,NULL,NULL,buf,16,&n,NULL,NULL) == S_OK);
    CHECK(!wcscmp(buf,L"Probe"));
    data[201] = 'G';
    data[230] = 42;
    CHECK(reload(a,data,sizeof(data)) == S_OK && !memcmp(key,"\5\6\7",3));
    CHECK(a->lpVtbl->GetAssemblyProps(a,token,NULL,NULL,NULL,buf,16,&n,NULL,NULL) == S_OK);
    CHECK(!wcscmp(buf,L"Grobe"));
    CHECK(a->lpVtbl->Release(a) == 0 && d->lpVtbl->Release(d) == 0);
    puts("PASS clr_metadata");
    return 0;
}
