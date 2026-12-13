// Dial-up and offline validation. No network dispatch or dialer.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
typedef BOOL (WINAPI *domain_fn)(LPCSTR,LPCSTR);
typedef BOOL (WINAPI *modem_fn)(void);
typedef BOOL (WINAPI *state_fn)(LPCSTR,DWORD,DWORD);
typedef BOOL (WINAPI *detect_fn)(LPSTR,DWORD,DWORD);
typedef BOOL (WINAPI *write_fn)(HINTERNET,INTERNET_BUFFERSA *,DWORD,DWORD_PTR);
#define BIND(name) __typeof__(&name) p##name = (void *)GetProcAddress(lib, #name); CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("wininet.dll");
    CHECK(lib);
    BIND(InternetAttemptConnect);
    BIND(InternetAutodialHangup);
    BIND(InternetDialA);
    BIND(InternetGoOnlineA);
    BIND(InternetCheckConnectionW);
    BIND(InternetOpenA);
    BIND(InternetConnectA);
    BIND(HttpOpenRequestA);
    BIND(HttpSendRequestExA);
    BIND(InternetCloseHandle);
    domain_fn domain = (void *)GetProcAddress(lib, MAKEINTRESOURCEA(116));
    modem_fn modem = (void *)GetProcAddress(lib, MAKEINTRESOURCEA(101));
    CHECK(domain && modem && !modem());
    CHECK(!GetProcAddress(lib,"DoConnectoidsExist"));
    CHECK(!GetProcAddress(lib,"IsDomainlegalCookieDomainA"));
    CHECK(domain("example.org","site.example.org") && !domain("example.org","notexample.org"));
    CHECK(pInternetAttemptConnect(1)==ERROR_INVALID_PARAMETER);
    CHECK(pInternetAutodialHangup(0));
    CHECK(!pInternetAutodialHangup(1) && GetLastError()==ERROR_INVALID_PARAMETER);
    DWORD_PTR number = 0x123456789abcdef0ULL;
    CHECK(pInternetDialA(NULL,NULL,0,&number,0)==668 && number==0x123456789abcdef0ULL);
    CHECK(GetProcAddress(lib,"InternetDial")==GetProcAddress(lib,"InternetDialA"));
    CHECK(GetProcAddress(lib,"InternetGoOnline")==GetProcAddress(lib,"InternetGoOnlineA"));
    CHECK(!pInternetGoOnlineA("http://offline.invalid/",NULL,2) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!pInternetCheckConnectionW(L"https://offline.invalid/",1,0) && GetLastError()==ERROR_NOT_CONNECTED);
    state_fn state = (void *)GetProcAddress(lib,"InternetSetDialState");
    detect_fn detect = (void *)GetProcAddress(lib,"DetectAutoProxyUrl");
    char marker = 'Q';
    CHECK(state && !state(NULL,0,0) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(detect && !detect(&marker,1,4) && marker=='Q' && GetLastError()==ERROR_INVALID_PARAMETER);
    HINTERNET s = pInternetOpenA(NULL,INTERNET_OPEN_TYPE_DIRECT,NULL,NULL,0);
    HINTERNET c = pInternetConnectA(s,"offline.invalid",80,NULL,NULL,INTERNET_SERVICE_HTTP,0,0);
    HINTERNET req = pHttpOpenRequestA(c,"POST","/",NULL,NULL,NULL,0,0);
    INTERNET_BUFFERSA input = { .dwStructSize = sizeof(input), .dwBufferTotal = 1 };
    CHECK(s && c && req && pHttpSendRequestExA(req,&input,NULL,0,0));
    write_fn write_ex = (void *)GetProcAddress(lib,"InternetWriteFileExA");
    input.lpvBuffer = &marker;
    input.dwBufferLength = 1;
    CHECK(write_ex && write_ex(req,&input,0,0));
    CHECK(!write_ex(req,&input,0,0) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(input.dwBufferLength==1 && marker=='Q');
    CHECK(pInternetCloseHandle(s));
    puts("PASS internet_connections");
    return 0;
}
