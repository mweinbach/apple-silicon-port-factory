// Guest error, certificate lookup and Schannel label boundaries. No TLS traffic.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
typedef BOOL (WINAPI *get_fn)(LPCWSTR,void **,DWORD *);
typedef BOOL (WINAPI *protocol_fn)(DWORD,LPWSTR,DWORD *,DWORD);
typedef BOOL (WINAPI *algorithm_fn)(DWORD,LPSTR,DWORD *,DWORD);
typedef BOOL (WINAPI *device_fn)(DWORD *,DWORD_PTR);
typedef DWORD (WINAPI *parse_fn)(BYTE *,DWORD,LPSTR,DWORD *);
#define BIND(type,var,name) type var = (type)(void *)GetProcAddress(lib,#name); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("wininet.dll");
    CHECK(lib);
    BIND(__typeof__(&InternetErrorDlg),dialog,InternetErrorDlg);
    BIND(get_fn,security,InternetGetSecurityInfoByURLW);
    BIND(protocol_fn,protocol,InternetSecurityProtocolToStringW);
    BIND(algorithm_fn,algorithm,InternetAlgIdToStringA);
    BIND(device_fn,device,InternetQueryFortezzaStatus);
    BIND(parse_fn,parse,ParseX509EncodedCertificateForListBoxEntry);
    CHECK(dialog(NULL,NULL,12037,8,NULL)==ERROR_CANCELLED);
    CHECK(dialog(NULL,NULL,12044,8,NULL)==ERROR_INVALID_PARAMETER);
    CHECK(dialog(NULL,NULL,12161,8,NULL)==12162);
    CHECK(dialog(NULL,NULL,0xdeadbeef,9,NULL)==ERROR_SUCCESS);
    DWORD n=0xfeed;
    void *chain=(void *)(ULONG_PTR)0x1234;
    CHECK(!security(L"https://offline.invalid/",&chain,&n) && GetLastError()==12028);
    CHECK(chain==(void *)(ULONG_PTR)0x1234 && n==0xfeed);
    CHECK(!device(&n,1) && n==0xfeed);
    CHECK(device(&n,0) && n==0);
    WCHAR name[9]={L'Q'};
    CHECK(!protocol(0x2000,name,&n,0) && GetLastError()==ERROR_INSUFFICIENT_BUFFER);
    CHECK(name[0]==L'Q' && n==8 && protocol(0x2000,name,&n,0) && !lstrcmpW(name,L"TLS 1.3"));
    char out[16]={0};
    n=sizeof(out);
    CHECK(algorithm(0x800c,out,&n,0) && !lstrcmpA(out,"sha256"));
    CHECK(parse(NULL,0,out,&n)==ERROR_INVALID_PARAMETER && !lstrcmpA(out,"sha256"));
    puts("PASS internet_security_info");
    return 0;
}
