// A temporary private INF, direct file install and callback-driven file queue.
#undef _WIN32_WINNT
#include "check.h"
#include <setupapi.h>

#define GET(name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(setup,#name); CHECK(p##name)

static UINT CALLBACK progress(PVOID context, UINT message, UINT_PTR a, UINT_PTR b) {
    (void)b;
    DWORD *events = context;
    switch (message) {
    case SPFILENOTIFY_STARTQUEUE: *events |= 1; break;
    case SPFILENOTIFY_STARTCOPY: {
        const FILEPATHS_W *paths = (const FILEPATHS_W *)a;
        if (paths && paths->Source && paths->Target) *events |= 2;
        break;
    }
    case SPFILENOTIFY_ENDCOPY: *events |= 4; break;
    case SPFILENOTIFY_ENDQUEUE: *events |= 8; break;
    case SPFILENOTIFY_COPYERROR: return FILEOP_ABORT;
    }
    return FILEOP_DOIT;
}

static int create(LPCWSTR path,const char *data) {
    HANDLE f=CreateFileW(path,GENERIC_WRITE,0,NULL,CREATE_NEW,0,NULL);
    CHECK(f!=INVALID_HANDLE_VALUE);
    DWORD n;
    CHECK(WriteFile(f,data,(DWORD)strlen(data),&n,NULL) && n==strlen(data));
    CHECK(CloseHandle(f));
    return 0;
}

static int exercise(HMODULE setup,LPCWSTR dir,LPCWSTR name,LPCWSTR source,LPCWSTR target) {
    GET(SetupOpenInfFileW);
    GET(SetupSetDirectoryIdW);
    GET(SetupInstallFromInfSectionW);
    GET(SetupInstallFileExW);
    GET(SetupCloseInfFile);
    GET(SetupCopyOEMInfW);
    GET(SetupDiInstallClassW);
    GET(SetupInstallServicesFromInfSectionW);
    DWORD size=0xabc;
    WCHAR result[MAX_PATH]={0xcc};
    CHECK(!pSetupCopyOEMInfW(name,NULL,SPOST_NONE,SP_COPY_REPLACEONLY,result,MAX_PATH,&size,NULL));
    CHECK(GetLastError()==ERROR_FILE_NOT_FOUND && size==0xabc && result[0]==0xcc);
    CHECK(!pSetupDiInstallClassW(NULL,name,DI_NOVCP,NULL));
    CHECK(GetLastError()==ERROR_INVALID_PARAMETER);
    HINF inf=pSetupOpenInfFileW(name,NULL,INF_STYLE_WIN4,NULL);
    CHECK(inf!=INVALID_HANDLE_VALUE);
    CHECK(pSetupSetDirectoryIdW(inf,32769,dir));
    DWORD events=0;
    CHECK(!pSetupInstallFromInfSectionW(NULL,inf,L"Bad",SPINST_FILES|SPINST_REGISTRY,NULL,dir,0,progress,&events,NULL,NULL));
    CHECK(events==0 && GetFileAttributesW(target)==INVALID_FILE_ATTRIBUTES);
    CHECK(pSetupInstallFromInfSectionW(NULL,inf,L"Copy",SPINST_FILES,NULL,dir,0,progress,&events,NULL,NULL));
    CHECK(events==15);
    BOOL in_use=0x1234;
    CHECK(!pSetupInstallFileExW(NULL,NULL,source,NULL,target,SP_COPY_SOURCE_ABSOLUTE|SP_COPY_NOOVERWRITE,NULL,NULL,&in_use));
    CHECK(GetLastError()==ERROR_SUCCESS && !in_use);
    CHECK(!pSetupInstallServicesFromInfSectionW(inf,L"Bad.Services",0));
    CHECK(GetLastError()==ERROR_BAD_SERVICE_INSTALLSECT);
    pSetupCloseInfFile(inf);
    HANDLE f=CreateFileW(target,GENERIC_READ,0,NULL,OPEN_EXISTING,0,NULL);
    CHECK(f!=INVALID_HANDLE_VALUE);
    BYTE data[5]={0,0,0,0,0xcc};
    DWORD n;
    CHECK(ReadFile(f,data,sizeof(data),&n,NULL) && n==4 && !memcmp(data,"test",4) && data[4]==0xcc);
    CHECK(CloseHandle(f));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE setup=LoadLibraryW(L"setupapi.dll");
    CHECK(setup);
    WCHAR temp[MAX_PATH],dir[MAX_PATH],name[MAX_PATH],source[MAX_PATH],target[MAX_PATH];
    DWORD n=GetTempPathW(MAX_PATH,temp);
    CHECK(n && n<MAX_PATH-40);
    CHECK(GetTempFileNameW(temp,L"spq",0,dir));
    CHECK(DeleteFileW(dir) && CreateDirectoryW(dir,NULL));
    wcscat(wcscpy(name,dir),L"\\probe.inf");
    wcscat(wcscpy(source,dir),L"\\raw.txt");
    wcscat(wcscpy(target,dir),L"\\final.txt");
    CHECK(!create(source,"test"));
    CHECK(!create(name,
        "[Version]\r\nSignature=\"$Windows NT$\"\r\n"
        "[DestinationDirs]\r\nDefaultDestDir=32769\r\n"
        "[Bad]\r\nCopyFiles=Files\r\nAddReg=Missing\r\n"
        "[Bad.Services]\r\nAddService=,0,Missing\r\n"
        "[Copy]\r\nCopyFiles=Files\r\n"
        "[Files]\r\nfinal.txt,raw.txt\r\n"));
    int status=exercise(setup,dir,name,source,target);
    DeleteFileW(target);
    CHECK(DeleteFileW(name));
    CHECK(DeleteFileW(source));
    CHECK(RemoveDirectoryW(dir));
    CHECK(!status);
    puts("PASS setup_install");
    return 0;
}
