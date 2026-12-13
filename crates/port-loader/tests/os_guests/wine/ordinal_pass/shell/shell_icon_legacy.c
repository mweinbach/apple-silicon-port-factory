// IDefaultExtractIconInit and legacy shell ownership, validation and discard.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#define FN(module,f) __typeof__(&f) p##f = (void *)GetProcAddress(module,#f); CHECK(p##f)
#define SLOT(module,f,n) __typeof__(&f) p##f = (void *)GetProcAddress(module,MAKEINTRESOURCEA(n)); CHECK(p##f)
typedef DWORD (WINAPI *legacy_paths_fn)(void);
typedef BOOL (WINAPI *notify_update_fn)(DWORD,DWORD,DWORD,DWORD);
typedef void (WINAPI *free_icons_fn)(DWORD);
typedef DWORD (WINAPI *help_fn)(DWORD,DWORD,DWORD,DWORD);
static const GUID init_iid = {0x41ded17d,0xd6b3,0x4261,{0x99,0x7d,0x88,0xc6,0x0e,0x4b,0x1d,0x58}};
static const GUID extract_iid = {0x000214fa,0,0,{0xc0,0,0,0,0,0,0,0x46}};
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), storage = LoadLibraryW(L"windows.storage.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(shell && storage && user);
    FN(storage,SHCreateDefaultExtractIcon); FN(user,DestroyIcon);
    FN(shell,SHInvokePrinterCommandA); FN(shell,SHInvokePrinterCommandW);
    SLOT(shell,PifMgr_OpenProperties,9); SLOT(shell,PifMgr_GetProperties,10);
    SLOT(shell,PifMgr_SetProperties,11); SLOT(shell,PifMgr_CloseProperties,13);
    legacy_paths_fn paths = (void *)GetProcAddress(shell,MAKEINTRESOURCEA(146));
    notify_update_fn update = (void *)GetProcAddress(shell,MAKEINTRESOURCEA(5));
    free_icons_fn release = (void *)GetProcAddress(shell,"FreeIconList");
    help_fn help = (void *)GetProcAddress(shell,"SHHelpShortcuts_RunDLL");
    CHECK(paths && update && release && help);
    CHECK(!paths() && GetLastError()==ERROR_PROC_NOT_FOUND);
    CHECK(!update(0,0,0,0) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!help(0,0,0,1) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!pSHInvokePrinterCommandW(NULL,88,L"name",NULL,TRUE) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!pSHInvokePrinterCommandA(NULL,PRINTACTION_OPEN,"Absent guest test printer",NULL,TRUE));
    CHECK(GetLastError()==ERROR_INVALID_PRINTER_NAME);
    release(0xefffffff);
    CHECK(GetLastError()==ERROR_INVALID_HANDLE);

    IDefaultExtractIconInit *init=NULL;
    IExtractIconW *extract=NULL;
    CHECK(pSHCreateDefaultExtractIcon(&init_iid,(void **)&init)==S_OK && init);
    CHECK(init->lpVtbl->QueryInterface(init,&extract_iid,(void **)&extract)==S_OK && extract);
    const WCHAR dll[]=L"C:\\windows\\system32\\shell32.dll";
    CHECK(init->lpVtbl->SetFlags(init,GIL_PERINSTANCE)==S_OK);
    CHECK(init->lpVtbl->SetNormalIcon(init,dll,0)==S_OK);
    CHECK(init->lpVtbl->SetOpenIcon(init,dll,-5)==S_OK);
    WCHAR name[MAX_PATH]={L'!'};
    int index=77; UINT flags=0;
    // MinGW's C IExtractIconWVtbl omits the inherited IUnknown slots.
    __typeof__(extract->lpVtbl->GetIconLocation) location = (*(void ***)extract)[3];
    __typeof__(extract->lpVtbl->Extract) icons = (*(void ***)extract)[4];
    CHECK(FAILED(location(extract,0,name,1,&index,&flags)));
    CHECK(index==77 && name[0]==L'!');
    CHECK(location(extract,GIL_OPENICON,name,MAX_PATH,&index,&flags)==S_OK);
    CHECK(index==-5 && flags==GIL_PERINSTANCE && !wcscmp(dll,name));
    HICON a=NULL,b=NULL;
    CHECK(icons(extract,dll,0,&a,&b,MAKELONG(32,16))==S_OK);
    CHECK(a && b && a!=b);
    CHECK(((IUnknown *)extract)->lpVtbl->Release((IUnknown *)extract)==1);
    CHECK(init->lpVtbl->Release(init)==0);
    CHECK(pDestroyIcon(a) && pDestroyIcon(b));
    WCHAR temp[MAX_PATH],dir[MAX_PATH],file[MAX_PATH];
    DWORD n=GetTempPathW(MAX_PATH,temp);
    CHECK(n && n<MAX_PATH-40 && GetTempFileNameW(temp,L"pif",0,dir));
    CHECK(wcslen(dir)<MAX_PATH-18 && DeleteFileW(dir) && CreateDirectoryW(dir,NULL));
    wcscpy(file,dir); wcscat(file,L"\\settings.pif");
    HANDLE props=pPifMgr_OpenProperties(NULL,file,0,OPENPROPS_NONE);
    BYTE block[]={9,8,7,6};
    BYTE output[18];
    memset(output,0xcc,sizeof(output));
    CHECK(props && pPifMgr_SetProperties(props,"TestBlock",block,sizeof(block),0)==4);
    CHECK(pPifMgr_GetProperties(props,"TestBlock",NULL,0,0)==4);
    CHECK(!pPifMgr_GetProperties(props,"TestBlock",output+1,3,0));
    CHECK(output[1]==0xcc && pPifMgr_GetProperties(props,NULL,output+1,1,0)==4);
    CHECK(!strcmp((char *)output+1,"TestBlock") && output[0]==0xcc && output[17]==0xcc);
    CHECK(pPifMgr_CloseProperties(props,CLOSEPROPS_DISCARD)==NULL);
    CHECK(GetFileAttributesW(file)==INVALID_FILE_ATTRIBUTES);
    CHECK(RemoveDirectoryW(dir));
    puts("PASS shell_icon_legacy");
    return 0;
}
