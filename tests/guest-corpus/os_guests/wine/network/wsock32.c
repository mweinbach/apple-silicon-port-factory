// Exercise distinct Winsock providers, Win64 stack arguments and caller storage
// without opening a connection or resolving a host name.
#undef _WIN32_WINNT
#include "check.h"

#define ORD(mod, n, sym) \
    CHECK(GetProcAddress(mod, #sym) && GetProcAddress(mod, #sym) == GetProcAddress(mod, MAKEINTRESOURCEA(n)))
#define BIND_ORD(mod, n, ret, sym, ...)                                               \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, MAKEINTRESOURCEA(n)); \
    ORD(mod, n, sym)

int main(void) {
    HMODULE ws1 = LoadLibraryW(L"wsock32.dll");
    HMODULE ws2 = LoadLibraryW(L"ws2_32.dll");
    CHECK(ws1 && ws2 && ws1 != ws2);
    CHECK(!GetProcAddress(ws1, "WSASocketW"));
    CHECK(!GetProcAddress(ws1, MAKEINTRESOURCEA(1115)));
    CHECK(GetProcAddress(ws2, "WSASocketW"));
    BIND_ORD(ws1, 10, DWORD, inet_addr, const char *);
    BIND_ORD(ws1, 11, char *, inet_ntoa, DWORD);
    BIND_ORD(ws1, 12, int, ioctlsocket, uintptr_t, LONG, DWORD *);
    BIND_ORD(ws1, 1100, DWORD, inet_network, const char *);
    BIND_ORD(ws1, 111, int, WSAGetLastError, void);
    ORD(ws2, 10, ioctlsocket);
    ORD(ws2, 11, inet_addr);
    ORD(ws2, 12, inet_ntoa);
    ORD(ws2, 1142, getsockopt);
    DWORD bits = inet_addr("192.0.2.9"), sentinel = 0xaabbccdd;
    CHECK(bits == 0x090200c0 && !strcmp(inet_ntoa(bits), "192.0.2.9"));
    CHECK(inet_network("127.1") == 0x7f000001);
    CHECK(ioctlsocket(UINTPTR_MAX, 0x4004667f, &sentinel) == -1);
    CHECK(WSAGetLastError() == 10038 && sentinel == 0xaabbccdd);
    BIND_ORD(ws1, 1142, void, GetAcceptExSockaddrs, const void *, DWORD, DWORD, DWORD, BYTE **, int *,
             BYTE **, int *);
    BYTE *local = NULL, *remote = NULL;
    int ll = -1, rl = -1;
    GetAcceptExSockaddrs(NULL, 0, 32, 32, &local, &ll, &remote, &rl);
    CHECK(!local && !remote && !ll && !rl);
    BIND_ORD(ws1, 1140, BOOL, TransmitFile, uintptr_t, HANDLE, DWORD, DWORD, OVERLAPPED *, const void *,
             DWORD);
    CHECK(!TransmitFile(UINTPTR_MAX, NULL, 0, 0, NULL, NULL, 0));
    CHECK(WSAGetLastError() == 10038);
    BIND_ORD(ws1, 1113, int, GetTypeByNameA, const char *, GUID *);
    BIND_ORD(ws1, 1109, int, GetAddressByNameA, DWORD, const GUID *, const char *, const int *, DWORD, void *,
             void *, DWORD *, char *, DWORD *);
    GUID type;
    CHECK(GetTypeByNameA("http", &type) == 0 && type.Data1 == 0x90050);
    BYTE result[128] = {0};
    DWORD result_size = sizeof(result) - 1;
    char aliases[32] = {1};
    DWORD alias_size = sizeof(aliases);
    CHECK(GetAddressByNameA(0, &type, "192.0.2.1", NULL, 0, NULL, result + 1, &result_size, aliases,
                            &alias_size) == 1);
    CHECK(!strcmp(aliases, "192.0.2.1") && aliases[10] == 0 && alias_size == 11);
    memcpy(&remote, result + 1 + 16, sizeof(remote));
    CHECK(remote == result + 1 + 40 + 16 && remote[2] == 0 && remote[3] == 80);
    CHECK(FreeLibrary(ws2) && FreeLibrary(ws1));
    puts("PASS wsock32");
    return 0;
}
