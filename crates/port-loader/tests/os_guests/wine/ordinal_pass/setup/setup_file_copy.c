// Self-contained guest file expansion and SetupAPI security round trips.
#undef _WIN32_WINNT
#include "check.h"
#include <setupapi.h>
#define LOAD(name,result,...) result (WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(dll,#name); CHECK(name)

static int inspect(HMODULE dll, LPCWSTR source, LPCWSTR dest) {
    LOAD(SetupDecompressOrCopyFileW,DWORD,LPCWSTR,LPCWSTR,PUINT);
    LOAD(RetreiveFileSecurity,DWORD,LPCWSTR,void **);
    LOAD(StampFileSecurity,DWORD,LPCWSTR,void *);
    LOAD(TakeOwnershipOfFile,DWORD,LPCWSTR);
    LOAD(MyFree,void,void *);
    LOAD(pSetupInstallCatalog,DWORD,LPCWSTR,LPCWSTR,LPWSTR);
    static const BYTE bytes[] = {'S','Z','D','D',0x88,0xf0,0x27,0x33,'A','e',3,0,0,0,7,'a','b','c'};
    HANDLE f=CreateFileW(source,GENERIC_WRITE,0,NULL,TRUNCATE_EXISTING,0,NULL);
    CHECK(f!=INVALID_HANDLE_VALUE);
    DWORD n;
    CHECK(WriteFile(f,bytes,sizeof(bytes),&n,NULL) && n==sizeof(bytes));
    CHECK(CloseHandle(f));
    UINT invalid=4;
    CHECK(SetupDecompressOrCopyFileW(source,dest,&invalid)==ERROR_INVALID_PARAMETER && invalid==4);
    CHECK(!SetupDecompressOrCopyFileW(source,dest,NULL));
    f=CreateFileW(dest,GENERIC_READ,0,NULL,OPEN_EXISTING,0,NULL);
    CHECK(f!=INVALID_HANDLE_VALUE);
    BYTE data[4]={0,0,0,0xcc};
    CHECK(ReadFile(f,data,sizeof(data),&n,NULL) && n==3 && !memcmp(data,"abc",3) && data[3]==0xcc);
    CHECK(CloseHandle(f));
    CHECK(!TakeOwnershipOfFile(dest));
    void *sd=(void *)(UINT_PTR)0x1234;
    CHECK(RetreiveFileSecurity(NULL,&sd)==ERROR_INVALID_PARAMETER && (UINT_PTR)sd==0x1234);
    CHECK(!RetreiveFileSecurity(dest,&sd) && sd && *(BYTE *)sd==1);
    CHECK(!StampFileSecurity(dest,sd));
    MyFree(sd);
    WCHAR name[MAX_PATH] = {0x1357};
    CHECK(pSetupInstallCatalog(source,NULL,name)!=0 && name[0]==0x1357);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll=LoadLibraryW(L"setupapi.dll");
    CHECK(dll);
    WCHAR temp[MAX_PATH],source[MAX_PATH],dest[MAX_PATH];
    DWORD n=GetTempPathW(MAX_PATH,temp);
    CHECK(n && n<MAX_PATH-16);
    CHECK(GetTempFileNameW(temp,L"sp1",0,source));
    CHECK(GetTempFileNameW(temp,L"sp2",0,dest));
    int status=inspect(dll,source,dest);
    CHECK(DeleteFileW(source));
    CHECK(DeleteFileW(dest));
    CHECK(!status);
    puts("PASS setup_file_copy");
    return 0;
}
