// Guest-only association chains, shell property lists, XML locations and runas rejection.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#include <shlwapi.h>
#define FN(module, f) __typeof__(&f) p##f = (void *)GetProcAddress(module, #f); CHECK(p##f)
#define RELEASE(p) ((IUnknown *)(p))->lpVtbl->Release((IUnknown *)(p))
_Static_assert(sizeof(SHCREATEPROCESSINFOW)==88, "SHCREATEPROCESSINFOW");
_Static_assert(sizeof(ASSOCIATIONELEMENT)==24, "ASSOCIATIONELEMENT");
static const GUID item_id = {0x43826d1e,0xe718,0x42ee,{0xbc,0x55,0xa1,0xe2,0x61,0xc3,0x7b,0xfe}};
static const GUID folder_id = {0x000214e6,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID query_id = {0xc46ca590,0x3c3f,0x11d2,{0xbe,0xe6,0,0,0xf8,5,0xca,0x57}};
static const PROPERTYKEY title = {{0xc9944a21,0xa406,0x48fe,{0x82,0x25,0xae,0xc7,0xe2,0x4c,0x21,0x1b}},6};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), storage = LoadLibraryW(L"windows.storage.dll");
    HMODULE reg = LoadLibraryW(L"advapi32.dll"), automation = LoadLibraryW(L"oleaut32.dll");
    CHECK(shell && storage && reg && automation);
    FN(shell,SHCreateProcessAsUserW); FN(shell,SHCreateItemFromParsingName);
    FN(shell,SHBindToParent); FN(shell,SHGetIDListFromObject); FN(shell,ILFree);
    FN(storage,AssocCreateForClasses); FN(storage,AssocGetDetailsOfPropKey);
    FN(storage,SHResolveLibrary); FN(storage,SHChangeNotifyRegisterThread);
    FN(reg,RegCreateKeyExW); FN(reg,RegOverridePredefKey); FN(reg,RegSetValueExW);
    FN(reg,RegCloseKey); FN(reg,RegDeleteTreeW); FN(automation,SysFreeString);

    pSHChangeNotifyRegisterThread((SCNRT_STATUS)99);
    CHECK(GetLastError()==ERROR_INVALID_PARAMETER);
    pSHChangeNotifyRegisterThread(SCNRT_ENABLE);
    pSHChangeNotifyRegisterThread(SCNRT_DISABLE);
    SHCREATEPROCESSINFOW run={0};
    PROCESS_INFORMATION child;
    memset(&child,0x7b,sizeof(child));
    run.lpProcessInformation=&child;
    CHECK(!pSHCreateProcessAsUserW(&run) && GetLastError()==ERROR_INVALID_PARAMETER);
    run.cbSize=sizeof(run); run.fMask=0x80000000;
    CHECK(!pSHCreateProcessAsUserW(&run) && GetLastError()==ERROR_INVALID_FLAGS);
    CHECK(child.dwProcessId==0x7b7b7b7b);

    WCHAR temp[MAX_PATH],dir[MAX_PATH],path[MAX_PATH],name[MAX_PATH];
    DWORD n=GetTempPathW(MAX_PATH,temp);
    CHECK(n && n<MAX_PATH-48 && GetTempFileNameW(temp,L"sal",0,dir));
    CHECK(wcslen(dir)<MAX_PATH-32 && DeleteFileW(dir) && CreateDirectoryW(dir,NULL));
    wcscpy(path,dir); wcscat(path,L"\\local.library-ms");
    WCHAR xml[1024] = L"\xfeff<libraryDescription xmlns=\"http://schemas.microsoft.com/windows/2009/library\"><name>Test</name>"
        L"<searchConnectorDescriptionList><searchConnectorDescription><simpleLocation><url>file:///";
    wcscat(xml,dir);
    wcscat(xml,L"</url></simpleLocation></searchConnectorDescription></searchConnectorDescriptionList></libraryDescription>");
    HANDLE file=CreateFileW(path,GENERIC_WRITE,0,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
    DWORD size=(DWORD)wcslen(xml)*sizeof(WCHAR),written=0;
    CHECK(file!=INVALID_HANDLE_VALUE && WriteFile(file,xml,size,&written,NULL) && written==size && CloseHandle(file));
    IShellItem *item=NULL;
    CHECK(pSHResolveLibrary(NULL)==E_INVALIDARG);
    CHECK(pSHCreateItemFromParsingName(path,NULL,&item_id,(void **)&item)==S_OK && item);
    CHECK(pSHResolveLibrary(item)==S_OK);

    const WCHAR *leaf=wcsrchr(dir,L'\\');
    CHECK(leaf && wcslen(leaf)<MAX_PATH-48);
    wcscpy(name,L"Software\\ShellLibraryGuest-"); wcscat(name,leaf+1);
    HKEY hive=NULL; DWORD how=0;
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER,name,0,NULL,REG_OPTION_VOLATILE,KEY_ALL_ACCESS,NULL,&hive,&how));
    CHECK(how==REG_CREATED_NEW_KEY && !pRegOverridePredefKey(HKEY_CURRENT_USER,hive));
    const WCHAR extension[]=L"Software\\Classes\\.library-ms", description[]=L"Software\\Classes\\ShellGuestLibrary";
    const WCHAR category[]=L"ShellGuestLibrary",value[]=L"prop:System.ItemNameDisplay";
    HKEY ext=NULL, cls=NULL;
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER,extension,0,NULL,REG_OPTION_VOLATILE,KEY_SET_VALUE,NULL,&ext,&how));
    CHECK(!pRegSetValueExW(ext,L"",0,REG_SZ,(const BYTE *)category,sizeof(category)) && !pRegCloseKey(ext));
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER,description,0,NULL,REG_OPTION_VOLATILE,KEY_SET_VALUE,NULL,&cls,&how));
    CHECK(!pRegSetValueExW(cls,L"PreviewTitle",0,REG_SZ,(const BYTE *)value,sizeof(value)) && !pRegCloseKey(cls));
    ASSOCIATIONELEMENT classes[]={{ASSOCCLASS_PROGID_STR,NULL,L"AbsentShellGuest"},{ASSOCCLASS_PROGID_STR,NULL,category}};
    IQueryAssociations *query=(void *)1;
    CHECK(pAssocCreateForClasses(classes,0,&query_id,(void **)&query)==E_INVALIDARG && !query);
    CHECK(pAssocCreateForClasses(classes,2,&query_id,(void **)&query)==S_OK && query);
    WCHAR output[64]; DWORD bytes=sizeof(output);
    CHECK(query->lpVtbl->GetData(query,0,ASSOCDATA_VALUE,L"PreviewTitle",output,&bytes)==S_OK);
    CHECK(bytes==sizeof(value) && !wcscmp(output,value));
    CHECK(RELEASE(query)==0);
    PIDLIST_ABSOLUTE list=NULL;
    PCUITEMID_CHILD relative=NULL;
    IShellFolder *parent=NULL;
    CHECK(pSHGetIDListFromObject((IUnknown *)item,&list)==S_OK && list);
    CHECK(pSHBindToParent(list,&folder_id,(void **)&parent,&relative)==S_OK && parent && relative);
    VARIANT variant; BOOL found=5;
    memset(&variant,0,sizeof(variant));
    CHECK(pAssocGetDetailsOfPropKey(parent,NULL,&title,&variant,&found)==E_INVALIDARG && found==5);
    CHECK(pAssocGetDetailsOfPropKey(parent,relative,&title,&variant,&found)==S_OK && found);
    CHECK(V_VT(&variant)==VT_BSTR && !wcscmp(V_BSTR(&variant),value));
    pSysFreeString(V_BSTR(&variant));
    pILFree(list); RELEASE(parent); RELEASE(item);
    CHECK(!pRegOverridePredefKey(HKEY_CURRENT_USER,NULL) && !pRegCloseKey(hive));
    CHECK(!pRegDeleteTreeW(HKEY_CURRENT_USER,name));
    CHECK(DeleteFileW(path) && RemoveDirectoryW(dir));
    puts("PASS shell_association_library");
    return 0;
}
