// Exercise legacy profile registration and Point and Print from the x64 guest.
#undef _WIN32_WINNT
#include "check.h"
#include <icm.h>
#define PROC(lib,name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(lib,#name); CHECK(p##name)
typedef DWORD (WINAPI *PathsFn)(LPCWSTR,LPCWSTR,LPBYTE,DWORD,LPWSTR,LPDWORD,LPWSTR,LPDWORD,DWORD);
typedef BOOL (WINAPI *EventFn)(LPWSTR,LPWSTR,DWORD);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    HMODULE cms = LoadLibraryW(L"mscms.dll");
    CHECK(gdi && cms);
    PROC(gdi,UpdateICMRegKeyA);
    PROC(gdi,UpdateICMRegKeyW);
    __typeof__(&UpdateICMRegKeyA) legacy = (void *)GetProcAddress(gdi, "UpdateICMRegKey");
    CHECK(legacy);
    CHECK(!legacy(1,NULL,"sRGB2014.icc",ICM_ADDPROFILE));
    CHECK(legacy(0,NULL,"sRGB2014.icc",ICM_ADDPROFILE));
    CHECK(pUpdateICMRegKeyW(0,NULL,L"sRGB2014.icc",ICM_QUERYPROFILE));
    CHECK(pUpdateICMRegKeyA(0,NULL,"sRGB2014.icc",ICM_SETDEFAULTPROFILE));
    CHECK(pUpdateICMRegKeyW(0,NULL,L"sRGB2014.icc",ICM_DELETEPROFILE));
    CHECK(!legacy(0,NULL,"sRGB2014.icc",ICM_QUERYPROFILE));
    CHAR id[]=".cm08";
    CHECK(pUpdateICMRegKeyA(0,id+1,"C:\\Windows\\System32\\custom.dll",ICM_REGISTERICMATCHER));
    CHECK(pUpdateICMRegKeyW(0,(WCHAR *)(id+1),NULL,ICM_UNREGISTERICMATCHER));
    CHECK(!pUpdateICMRegKeyA(0,id+1,NULL,ICM_UNREGISTERICMATCHER));

    PathsFn paths=(void *)GetProcAddress(cms,"GenerateCopyFilePaths");
    EventFn event=(void *)GetProcAddress(cms,"SpoolerCopyFileEvent");
    CHECK(paths && event);
    BYTE client[40]={40};
    WCHAR printer[]=L"Microsoft Print to PDF", dir[]=L"Color";
    WCHAR src[64]=L"\\\\server\\print$\\Color", dst[128]=L"untouched";
    DWORD ns=64,nd=1;
    CHECK(paths(printer,dir,client,2,src,&ns,dst,&nd,1)==ERROR_INVALID_LEVEL);
    CHECK(paths(printer,dir,client,1,src,&ns,dst,&nd,0)==ERROR_INVALID_PARAMETER);
    CHECK(paths(printer,dir,client,1,src,&ns,dst,&nd,1)==ERROR_INSUFFICIENT_BUFFER);
    CHECK(!wcscmp(dst,L"untouched") && nd>10 && nd<128);
    CHECK(paths(printer,dir,client,1,src,&ns,dst,&nd,1)==ERROR_SUCCESS);
    CHECK(!wcscmp(dst,L"C:\\Windows\\System32\\spool\\drivers\\color"));
    CHECK(paths(printer,dir,client,1,src,&ns,dst,&nd,2)==ERROR_SUCCESS);
    CHECK(!wcscmp(dst,L"Color") && !wcscmp(src,L"\\\\server\\print$\\Color"));
    CHECK(!event(printer,L"ICM",0) && GetLastError()==ERROR_INVALID_PARAMETER);
    PROC(cms,AssociateColorProfileWithDeviceW);
    PROC(cms,DisassociateColorProfileFromDeviceW);
    WCHAR profile[]=L"sRGB Color Space Profile.icm";
    CHECK(pAssociateColorProfileWithDeviceW(NULL,profile,printer));
    CHECK(event(printer,L"CopyFiles\\ICM",5));
    CHECK(pDisassociateColorProfileFromDeviceW(NULL,profile,printer));
    puts("PASS gdiplus_icm_queue");
    return 0;
}
