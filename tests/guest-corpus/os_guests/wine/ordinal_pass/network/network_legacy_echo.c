// Split request and reply use ten Win64 arguments each.
// Both successful calls use the literal IPv4 loopback address only.
#undef _WIN32_WINNT
#include "check.h"

typedef HANDLE (WINAPI *open_fn)(void);
typedef BOOL (WINAPI *close_fn)(HANDLE);
typedef DWORD (WINAPI *req_fn)(HANDLE,DWORD,const void*,DWORD,const void*,DWORD,BOOL,DWORD,DWORD,DWORD);
typedef int (WINAPI *rep_fn)(HANDLE,void*,int,DWORD*,DWORD*,DWORD*,DWORD*,DWORD*,void*,int*);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE old = LoadLibraryW(L"icmp.dll"), ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(old && ip);
    open_fn start = (open_fn)(void *)GetProcAddress(old, "register_icmp");
    close_fn closeicmp = (close_fn)(void *)GetProcAddress(ip, "IcmpCloseHandle");
    req_fn req = (req_fn)(void *)GetProcAddress(old, "do_echo_req");
    rep_fn rep = (rep_fn)(void *)GetProcAddress(ip, "do_echo_rep");
    CHECK(start && closeicmp && req && rep);
    // Each guest DLL has its own callable PE thunk. Verify shared request
    // state by crossing the module boundary in both directions.
    open_fn ip_start = (open_fn)(void *)GetProcAddress(ip, "register_icmp");
    req_fn ip_req = (req_fn)(void *)GetProcAddress(ip, "do_echo_req");
    rep_fn old_rep = (rep_fn)(void *)GetProcAddress(old, "do_echo_rep");
    CHECK(ip_start && ip_req && old_rep);
    HANDLE h = start();
    CHECK(h && (INT_PTR)h != -3 && h != INVALID_HANDLE_VALUE);
    const DWORD local = 0x0100007f;
    BYTE buf[7], options[4];
    memset(buf, 0xa5, sizeof(buf));
    memset(options, 0xab, sizeof(options));
    DWORD status = 777, ttl = 777, high = 777, low = 777, df = 777;
    int n = 4;
    CHECK(req(h, local, "first", 5, NULL, 0, FALSE, 0, 0, 0) == 0);
    CHECK(ip_req(h, local, "next!", 5, NULL, 0, FALSE, 64, 0, 0) == 0);
    CHECK(old_rep(h, buf+1, 5, &status, &ttl, &high, &low, &df, options, &n) == 0);
    CHECK(!memcmp(buf+1, "next!", 5) && buf[0] == 0xa5 && buf[6] == 0xa5);
    CHECK(status == 0 && ttl > 0 && ttl <= 255 && high <= 15 && low <= 15 && df <= 1);
    CHECK(n == 0 && options[0] == 0xab);
    CHECK(rep(h, buf+1, 4, &status, &ttl, &high, &low, &df, NULL, NULL) == -1);
    CHECK(GetLastError() == ERROR_INVALID_FUNCTION && !memcmp(buf+1, "next!", 5));
    CHECK(rep(h, buf+1, 5, &status, &ttl, &high, &low, &df, NULL, NULL) == -1);
    CHECK(GetLastError() == ERROR_INVALID_FUNCTION);
    CHECK(closeicmp(h));
    h = ip_start();
    CHECK(h && (INT_PTR)h != -3 && h != INVALID_HANDLE_VALUE);
    CHECK(req(h, 0, NULL, 0, NULL, 0, FALSE, 0, 0, 0) == 0);
    CHECK(rep(h, buf+1, 5, &status, &ttl, &high, &low, &df, NULL, NULL) == -1);
    CHECK(GetLastError() == ERROR_INVALID_FUNCTION);
    CHECK(closeicmp(h));
    puts("PASS network_legacy_echo");
    return 0;
}
