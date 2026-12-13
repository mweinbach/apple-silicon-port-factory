// WinINet file-service ABI and wrong-handle boundaries. No network traffic.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>

#define BIND(name) __typeof__(&name) p##name = (void *)GetProcAddress(lib,#name); CHECK(p##name)

_Static_assert(sizeof(GOPHER_FIND_DATAA)==808 && sizeof(GOPHER_FIND_DATAW)==1588, "Gopher record");
_Static_assert(sizeof(WIN32_FIND_DATAA)==320 && sizeof(WIN32_FIND_DATAW)==592, "FTP record");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("wininet.dll");
    CHECK(lib);
    BIND(InternetOpenA);
    BIND(InternetConnectA);
    BIND(InternetConnectW);
    BIND(InternetCloseHandle);
    BIND(InternetFindNextFileA);
    BIND(InternetFindNextFileW);
    BIND(FtpCommandA);
    BIND(FtpGetCurrentDirectoryW);
    BIND(FtpGetFileA);
    BIND(FtpGetFileEx);
    BIND(FtpPutFileEx);
    BIND(FtpGetFileSize);
    BIND(FtpFindFirstFileW);
    BIND(FtpOpenFileA);
    BIND(FtpPutFileW);
    BIND(GopherCreateLocatorW);
    BIND(GopherGetLocatorTypeW);
    BIND(GopherFindFirstFileA);
    BIND(GopherGetAttributeW);
    BIND(GopherOpenFileA);
    HINTERNET session=pInternetOpenA(NULL,INTERNET_OPEN_TYPE_DIRECT,NULL,NULL,0);
    CHECK(session);
    CHECK(!pInternetConnectA(session,"127.0.0.1",0,NULL,NULL,INTERNET_SERVICE_FTP,0,0));
    CHECK(GetLastError()==ERROR_NOT_SUPPORTED);
    CHECK(!pInternetConnectW(session,L"offline.invalid",0,NULL,NULL,INTERNET_SERVICE_GOPHER,0,0));
    CHECK(GetLastError()==ERROR_NOT_SUPPORTED);
    HINTERNET result = (HINTERNET)(ULONG_PTR)0x1122;
    CHECK(!pFtpCommandA(session,TRUE,0,"LIST",0,&result));
    CHECK(GetLastError()==ERROR_INTERNET_INCORRECT_HANDLE_TYPE && (ULONG_PTR)result==0x1122);
    WCHAR name[64] = {L'X'};
    DWORD count=64;
    CHECK(!pFtpGetCurrentDirectoryW(session,name,&count) && count==64 && name[0]==L'X');
    CHECK(pFtpGetFileSize(session,&count)==0xffffffff && count==64);
    WIN32_FIND_DATAW ftp = {.dwFileAttributes=0x3344};
    CHECK(!pFtpFindFirstFileW(session,L"*.txt",&ftp,0,0));
    CHECK(!pInternetFindNextFileW(session,&ftp) && ftp.dwFileAttributes==0x3344);
    CHECK(!pFtpOpenFileA(session,"absent",GENERIC_READ,0,0));
    CHECK(!pFtpGetFileA(session,"remote","local",TRUE,0,0,0));
    CHECK(!pFtpPutFileW(session,L"local",L"remote",0,0));
    CHECK(!pFtpGetFileEx(session,"remote",L"local",TRUE,0,0,0));
    CHECK(GetLastError()==ERROR_INTERNET_INCORRECT_HANDLE_TYPE);
    CHECK(!pFtpPutFileEx(session,L"local","remote",0,0));
    CHECK(GetLastError()==ERROR_INTERNET_INCORRECT_HANDLE_TYPE);
    GOPHER_FIND_DATAA gopher = {.SizeHigh=0x5566};
    CHECK(!pGopherFindFirstFileA(session,NULL,NULL,&gopher,0,0));
    CHECK(!pInternetFindNextFileA(session,&gopher) && gopher.SizeHigh==0x5566);
    CHECK(!pGopherOpenFileA(session,NULL,NULL,0,0));
    CHECK(pGopherCreateLocatorW(L"localhost",70,L"text",L"selector",GOPHER_TYPE_TEXT_FILE,name,&count));
    DWORD type=0;
    CHECK(pGopherGetLocatorTypeW(name,&type) && type==GOPHER_TYPE_TEXT_FILE);
    BYTE buffer[512]={0x77};
    count=0x7788;
    CHECK(!pGopherGetAttributeW(session,name,NULL,buffer,256,&count,NULL,0));
    CHECK(GetLastError()==ERROR_INTERNET_INCORRECT_HANDLE_TYPE && count==0x7788 && buffer[0]==0x77);
    CHECK(pInternetCloseHandle(session));
    puts("PASS internet_file_services");
    return 0;
}
