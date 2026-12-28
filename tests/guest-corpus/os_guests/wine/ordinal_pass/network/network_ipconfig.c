#undef _WIN32_WINNT
#include "check.h"

typedef DWORD (WINAPI *setter)(DWORD);
typedef DWORD (WINAPI *getter)(void);
typedef DWORD (WINAPI *info_fn)(DWORD *, DWORD *);
typedef DWORD (WINAPI *add_fn)(DWORD, DWORD, DWORD, DWORD *, DWORD *);
typedef DWORD (WINAPI *row_fn)(const void *);
typedef DWORD (WINAPI *arp_fn)(DWORD, DWORD, BYTE *, DWORD *);
typedef DWORD (WINAPI *estats_get)(const void *, DWORD, BYTE *, DWORD, DWORD,
                                   BYTE *, DWORD, DWORD, BYTE *, DWORD, DWORD);
typedef DWORD (WINAPI *estats_set)(const void *, DWORD, const BYTE *, DWORD, DWORD, DWORD);
typedef DWORD (WINAPI *pf_create)(DWORD, DWORD, DWORD, BOOL, BOOL, HANDLE *);
typedef DWORD (WINAPI *pf_bind)(HANDLE, DWORD, const BYTE *);
typedef DWORD (WINAPI *pf_handle)(HANDLE);

#define GET(type, name) type name = (type)(void *)GetProcAddress(ip, #name); CHECK(name)
#define DECORATED(type, name, symbol) type name = (type)(void *)GetProcAddress(ip, symbol); CHECK(name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(ip);
    GET(setter, SetCurrentThreadCompartmentId);
    GET(getter, GetCurrentThreadCompartmentId);
    GET(setter, SetIpTTL);
    GET(setter, DeleteIPAddress);
    GET(info_fn, GetUniDirectionalAdapterInfo);
    GET(add_fn, AddIPAddress);
    GET(row_fn, SetIpStatistics);
    GET(row_fn, SetIfEntry);
    GET(row_fn, CreateIpForwardEntry);
    GET(row_fn, DeleteIpForwardEntry);
    GET(row_fn, SetIpForwardEntry);
    GET(row_fn, CreateIpNetEntry);
    GET(row_fn, DeleteIpNetEntry);
    GET(row_fn, SetIpNetEntry);
    GET(setter, FlushIpNetTable);
    GET(arp_fn, SendARP);
    GET(row_fn, SetTcpEntry);
    GET(estats_get, GetPerTcpConnectionEStats);
    GET(estats_get, GetPerTcp6ConnectionEStats);
    GET(estats_set, SetPerTcpConnectionEStats);
    GET(estats_set, SetPerTcp6ConnectionEStats);

    CHECK(GetCurrentThreadCompartmentId() == 1);
    CHECK(SetCurrentThreadCompartmentId(0) == NO_ERROR);
    CHECK(SetCurrentThreadCompartmentId(7) == ERROR_NOT_FOUND);
    CHECK(GetCurrentThreadCompartmentId() == 1);
    CHECK(SetIpTTL(256) == ERROR_INVALID_PARAMETER);
    DWORD value = 0x12345678, size = 2;
    CHECK(GetUniDirectionalAdapterInfo(&value, &size) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(value == 0x12345678 && size == 4);
    CHECK(GetUniDirectionalAdapterInfo(&value, &size) == NO_ERROR);
    CHECK(value == 0 && size == 4);
    CHECK(AddIPAddress(1, 0xff00ff00u, 1, &value, &size) == ERROR_INVALID_PARAMETER);
    CHECK(value == 0 && size == 4);
    CHECK(DeleteIPAddress(0) == ERROR_INVALID_PARAMETER);
    CHECK(SetIpStatistics(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(SetIfEntry(NULL) == ERROR_INVALID_PARAMETER);
    DWORD row[14] = {1, 0xff00ff00u};
    CHECK(CreateIpForwardEntry(row) == ERROR_INVALID_PARAMETER);
    CHECK(SetIpForwardEntry(row) == ERROR_INVALID_PARAMETER);
    CHECK(DeleteIpForwardEntry(row) == ERROR_INVALID_PARAMETER);
    CHECK(CreateIpNetEntry(row) == ERROR_INVALID_PARAMETER);
    CHECK(SetIpNetEntry(row) == ERROR_INVALID_PARAMETER);
    CHECK(DeleteIpNetEntry(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(FlushIpNetTable(0) == ERROR_INVALID_PARAMETER);
    BYTE b[16];
    memset(b, 0x5a, sizeof(b));
    CHECK(SendARP(0x0100007fu, 0, b + 1, &size) == ERROR_BUFFER_OVERFLOW);
    CHECK(size == 4);
    CHECK(SetTcpEntry(row) == ERROR_INVALID_PARAMETER);
    CHECK(GetPerTcpConnectionEStats(row, 1, b, 0, 1, NULL, 0, 0, NULL, 0, 96) == ERROR_INVALID_USER_BUFFER);
    CHECK(GetPerTcp6ConnectionEStats(row, 1, b, 0, 1, NULL, 0, 0, NULL, 1, 0) == ERROR_NOT_SUPPORTED);
    CHECK(SetPerTcpConnectionEStats(row, 1, NULL, 0, 0, 0) == NO_ERROR);
    CHECK(SetPerTcp6ConnectionEStats(row, 1, b, 0, 1, 1) == ERROR_NOT_SUPPORTED);
    DECORATED(pf_create, create, "_PfCreateInterface@24");
    DECORATED(pf_bind, bind_ip, "_PfBindInterfaceToIPAddress@12");
    DECORATED(pf_handle, release, "_PfDeleteInterface@4");
    DECORATED(pf_handle, unbind_ip, "_PfUnBindInterface@4");
    for (unsigned i = 0; i < sizeof(b); i++) CHECK(b[i] == 0x5a);
    CHECK(create(0, 0, 1, FALSE, TRUE, (HANDLE *)(b + 1)) == NO_ERROR);
    HANDLE filter = NULL;
    memcpy(&filter, b + 1, sizeof(filter));
    CHECK(filter && release(filter) == NO_ERROR);
    CHECK(bind_ip((HANDLE)1, 1, b) == 23003);
    CHECK(unbind_ip(NULL) == 23000);
    CHECK(release(NULL) == 23000);
    CHECK(b[0] == 0x5a);
    for (unsigned i = 1 + sizeof(filter); i < sizeof(b); i++) CHECK(b[i] == 0x5a);
    puts("PASS network_ipconfig");
    return 0;
}
