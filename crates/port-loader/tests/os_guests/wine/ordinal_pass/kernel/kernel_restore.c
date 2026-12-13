#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *backup_fn)(HANDLE,LPBYTE,DWORD,LPDWORD,BOOL,BOOL,LPVOID *);
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k=LoadLibraryA("kernel32.dll");
    CHECK(k);
    backup_fn restore=(backup_fn)(void *)GetProcAddress(k,"BackupWrite");
    backup_fn backup=(backup_fn)(void *)GetProcAddress(k,"BackupRead");
    CHECK(restore && backup);
    WCHAR dir[MAX_PATH],name[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH,dir) && GetTempFileNameW(dir,L"bwr",0,name));
    HANDLE file=CreateFileW(name,GENERIC_READ|GENERIC_WRITE,0,NULL,OPEN_EXISTING,
                            FILE_FLAG_DELETE_ON_CLOSE|FILE_FLAG_BACKUP_SEMANTICS,NULL);
    CHECK(file!=INVALID_HANDLE_VALUE);
    BYTE raw[26]={0},copy[26];
    memset(copy,0xcc,sizeof(copy));
    raw[1]=2;
    raw[9]=4;
    memcpy(raw+21,"test",4);
    LPVOID context=NULL;
    DWORD n=33;
    CHECK(!restore(file,raw+1,24,&n,FALSE,FALSE,&context) && !n);
    CHECK(GetLastError()==ERROR_NOT_SUPPORTED && GetFileSize(file,NULL)==0);
    raw[1]=BACKUP_DATA;
    CHECK(restore(file,raw+1,11,&n,FALSE,FALSE,&context) && n==11 && context);
    CHECK(restore(file,raw+12,12,&n,FALSE,FALSE,&context) && n==12);
    CHECK(restore(file,raw+24,1,&n,FALSE,FALSE,&context) && n==1);
    CHECK(restore(file,NULL,0,NULL,TRUE,FALSE,&context) && !context);
    CHECK(GetFileSize(file,NULL)==4);
    CHECK(backup(file,copy+1,24,&n,FALSE,FALSE,&context) && n==24);
    CHECK(!memcmp(raw+1,copy+1,24) && copy[0]==0xcc && copy[25]==0xcc);
    CHECK(backup(file,NULL,0,NULL,TRUE,FALSE,&context));
    CHECK(CloseHandle(file));
    CHECK(GetFileAttributesW(name)==INVALID_FILE_ATTRIBUTES);
    puts("PASS kernel_restore");
    return 0;
}
