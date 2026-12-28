// Only literal loopback echoes. Every address here uses Windows wire layout.
#undef _WIN32_WINNT
#include "check.h"

typedef HANDLE (WINAPI *open_fn)(void);
typedef BOOL (WINAPI *close_fn)(HANDLE);
typedef DWORD (WINAPI *echo_fn)(HANDLE,DWORD,const void*,WORD,const void*,void*,DWORD,DWORD);
typedef DWORD (WINAPI *echo2_fn)(HANDLE,HANDLE,void*,void*,DWORD,const void*,WORD,const void*,void*,DWORD,DWORD);
typedef DWORD (WINAPI *echoex_fn)(HANDLE,HANDLE,void*,void*,DWORD,DWORD,const void*,WORD,const void*,void*,DWORD,DWORD);
typedef DWORD (WINAPI *echo6_fn)(HANDLE,HANDLE,void*,void*,const void*,const void*,const void*,WORD,const void*,void*,DWORD,DWORD);
typedef DWORD (WINAPI *parse_fn)(void*,DWORD);
typedef BOOL (WINAPI *rtt_fn)(DWORD,DWORD*,DWORD,DWORD*);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE old = LoadLibraryW(L"icmp.dll");
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(old && ip);
    open_fn open4 = (open_fn)(void *)GetProcAddress(old, "IcmpCreateFile");
    open_fn open6 = (open_fn)(void *)GetProcAddress(ip, "Icmp6CreateFile");
    close_fn closeicmp = (close_fn)(void *)GetProcAddress(old, "IcmpCloseHandle");
    echo_fn echo = (echo_fn)(void *)GetProcAddress(old, "IcmpSendEcho");
    echo2_fn echo2 = (echo2_fn)(void *)GetProcAddress(old, "IcmpSendEcho2");
    echoex_fn echoex = (echoex_fn)(void *)GetProcAddress(ip, "IcmpSendEcho2Ex");
    echo6_fn echo6 = (echo6_fn)(void *)GetProcAddress(ip, "Icmp6SendEcho2");
    parse_fn parse = (parse_fn)(void *)GetProcAddress(old, "IcmpParseReplies");
    parse_fn parse6 = (parse_fn)(void *)GetProcAddress(ip, "Icmp6ParseReplies");
    rtt_fn rtt = (rtt_fn)(void *)GetProcAddress(ip, "GetRTTAndHopCount");
    CHECK(open4 && open6 && closeicmp && echo && echo2 && echoex && echo6 && parse && parse6 && rtt);
    CHECK(!GetProcAddress(old, "Icmp6SendEcho2") && !GetProcAddress(old, "IcmpSendEcho2Ex"));
    BYTE buf[47], *out = buf + 1;
    const DWORD local = 0x0100007f;
    memset(buf, 0xa5, sizeof(buf));
    CHECK(!echo(INVALID_HANDLE_VALUE, local, NULL, 0, NULL, out, 45, 1000));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE h = open4();
    CHECK(h && h != INVALID_HANDLE_VALUE);
    CHECK(!echo(h, local, "data!", 5, NULL, out, 44, 1000) && GetLastError() == 11050);
    CHECK(!echoex(h, NULL, NULL, NULL, 0, 0, "data!", 5, NULL, out, 45, 1000));
    CHECK(GetLastError() == ERROR_INVALID_NETNAME);
    for (size_t i = 0; i < sizeof(buf); ++i) CHECK(buf[i] == 0xa5);
    CHECK(echo(h, local, "data!", 5, NULL, out, 45, 1000) == 1);
    void *data;
    memcpy(&data, out + 16, sizeof(data));
    CHECK(data == out + 40 && memcmp(data, "data!", 5) == 0);
    CHECK(out[12] == 5 && out[14] == 0 && out[24] > 0 && buf[0] == 0xa5 && buf[46] == 0xa5);
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(event);
    CHECK(!echo2(h, event, NULL, NULL, local, "echo!", 5, NULL, out, 45, 1000));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(closeicmp(h));
    CHECK(WaitForSingleObject(event, 5000) == WAIT_OBJECT_0);
    CHECK(parse(out, 45) == 1 && parse(out, 45) == 0);
    CHECK(!memcmp(out + 40, "echo!", 5) && buf[46] == 0xa5);
    CHECK(CloseHandle(event));
    DWORD hops = 777, time = 888;
    CHECK(!rtt(local, &hops, 0, &time) && hops == 777 && time == 888);
    CHECK(rtt(local, &hops, 1, &time) && hops == 1 && time < 5000);
    BYTE src6[28] = {0}, dst6[28] = {23};
    dst6[23] = 1;
    h = open6();
    CHECK(h && h != INVALID_HANDLE_VALUE);
    memset(buf, 0xa5, sizeof(buf));
    CHECK(echo6(h, NULL, NULL, NULL, src6, dst6, "v6", 2, NULL, out, 38, 1000) == 1);
    CHECK(parse6(out, 38) == 1 && !memcmp(out + 6, dst6 + 8, 16) && !memcmp(out + 36, "v6", 2));
    CHECK(buf[0] == 0xa5 && buf[39] == 0xa5);
    CHECK(closeicmp(h));
    puts("PASS network_icmp");
    return 0;
}
