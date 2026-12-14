#include "check.h"

int main(void) {
    HMODULE api = LoadLibraryW(L"netapi32.dll"), utils = LoadLibraryW(L"netutils.dll");
    CHECK(api && utils && is_port_builtin(api) && is_port_builtin(utils));
    DWORD (WINAPI *local)(LPCWSTR,LPCWSTR,LPWSTR,DWORD,DWORD*,DWORD*,DWORD,DWORD) =
        (void *)GetProcAddress(utils,"NetpwListCanonicalize");
    DWORD (WINAPI *list)(LPCWSTR,LPCWSTR,LPCWSTR,LPWSTR,DWORD,DWORD*,DWORD*,DWORD,DWORD) =
        (void *)GetProcAddress(api,"I_NetListCanonicalize");
    CHECK(list && local);
    DWORD n = 99;
    BYTE raw[18];
    memset(raw,0x55,sizeof(raw));
    WCHAR *out = (WCHAR *)(raw+1);
    CHECK(local(L" x;\"a,b\";;",L" ;",out,15,&n,NULL,0,0xa00) == 2123);
    CHECK(!n && raw[1] == 0x55);
    CHECK(!local(L" x;\"a,b\";;",L" ;",out,16,&n,NULL,0,0xa00));
    CHECK(n == 2 && !memcmp(out,L"x,\"a,b\"",16) && raw[0] == 0x55 && raw[17] == 0x55);
    WCHAR buf[64];
    CHECK(!list(NULL,L"ev\0ev2\0",NULL,buf,sizeof(buf),&n,NULL,0,0x705));
    CHECK(n == 2 && !wcscmp(buf,L"EV;EV2"));
    DWORD types[2] = {0,0};
    CHECK(list(NULL,L"C:/x;D:/y",L";",buf,sizeof(buf),&n,types,1,0x5ff) == 2362 && !n);
    CHECK(!list(NULL,L"C:/x;D:/y",L";",buf,sizeof(buf),&n,types,2,0x5ff));
    CHECK(n == 2 && types[0] && types[0] == types[1]);
    CHECK(!memcmp(buf,L"C:\\x\0D:\\y\0",sizeof(L"C:\\x\0D:\\y\0")));
    CHECK(list(L"\\\\remote",L"a",L",",buf,sizeof(buf),&n,NULL,0,0x200) == 2351);
    puts("PASS zero_netlists");
    return 0;
}
