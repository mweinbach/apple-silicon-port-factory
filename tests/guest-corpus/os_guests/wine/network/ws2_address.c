#define FD_SETSIZE 96
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <ws2tcpip.h>
#include <ws2bth.h>
#include <mswsock.h>

/* Address parsing, local routing snapshots and unbound sockets only. */
_Static_assert(sizeof(SOCKADDR_BTH) == 30, "Win64 BTH header");
_Static_assert(sizeof(SOCKET_ADDRESS) == 16, "Win64 SOCKET_ADDRESS");
_Static_assert(sizeof(SOCKET_ADDRESS_LIST) == 24, "Win64 SOCKET_ADDRESS_LIST");

int main(void) {
    HMODULE ws = LoadLibraryA("ws2_32.dll");
    CHECK(ws);
    int(WINAPI * startup)(WORD, LPWSADATA) = (void *)GetProcAddress(ws, "WSAStartup");
    int(WINAPI * cleanup)(void) = (void *)GetProcAddress(ws, "WSACleanup");
    int(WINAPI * last)(void) = (void *)GetProcAddress(ws, "WSAGetLastError");
    SOCKET(WINAPI * open_socket)(int, int, int) = (void *)GetProcAddress(ws, "socket");
    int(WINAPI * close_socket)(SOCKET) = (void *)GetProcAddress(ws, "closesocket");
    int(WINAPI * set_opt)(SOCKET, int, int, const char *, int) = (void *)GetProcAddress(ws, "setsockopt");
    int(WINAPI * get_opt)(SOCKET, int, int, char *, int *) = (void *)GetProcAddress(ws, MAKEINTRESOURCEA(7));
    int(WINAPI * fd_has)(SOCKET, fd_set *) = (void *)GetProcAddress(ws, MAKEINTRESOURCEA(151));
    ULONG(WINAPI * parse)(PCSTR) = (void *)GetProcAddress(ws, "inet_addr");
    int(WINAPI * to_addr)(LPSTR, int, LPWSAPROTOCOL_INFOA, LPSOCKADDR, LPINT) =
        (void *)GetProcAddress(ws, "WSAStringToAddressA");
    int(WINAPI * to_text)(LPSOCKADDR, DWORD, LPWSAPROTOCOL_INFOW, LPWSTR, LPDWORD) =
        (void *)GetProcAddress(ws, "WSAAddressToStringW");
    int(WINAPI * control)(SOCKET, DWORD, LPVOID, DWORD, LPVOID, DWORD, LPDWORD, LPWSAOVERLAPPED,
                          LPWSAOVERLAPPED_COMPLETION_ROUTINE) = (void *)GetProcAddress(ws, "WSAIoctl");
    CHECK(startup && cleanup && last && open_socket && close_socket && set_opt && get_opt);
    CHECK(fd_has && parse && to_addr && to_text && control);
    CHECK((uintptr_t)fd_has == (uintptr_t)GetProcAddress(ws, "__WSAFDIsSet"));
    int(WINAPI * get_alt)(SOCKET, int, int, char *, int *) =
        (void *)GetProcAddress(ws, MAKEINTRESOURCEA(1142));
    CHECK(get_alt);

    WSADATA data;
    CHECK(startup(MAKEWORD(2, 2), &data) == 0);
    SetLastError(0x5533);
    CHECK(parse("0177.1 ignored") == 0x0100007f && last() == 0x5533);
    CHECK(parse("256.0.0.1") == INADDR_NONE && last() == 0x5533);
    CHECK(parse(NULL) == INADDR_NONE && last() == WSAEFAULT);
    SOCKADDR_BTH radio;
    ZeroMemory(&radio, sizeof(radio));
    radio.addressFamily = AF_BTH;
    radio.btAddr = 0x0123456789abULL;
    radio.port = 1234;
    WCHAR text[64];
    DWORD nch = 64;
    CHECK(to_text((LPSOCKADDR)&radio, sizeof(radio), NULL, text, &nch) == 0);
    CHECK(nch == 25 && wcscmp(text, L"(01:23:45:67:89:AB):1234") == 0);

    int n = 4, val = 0x10;
    CHECK(set_opt(INVALID_SOCKET, SOL_SOCKET, SO_OPENTYPE, (const char *)&val, n) == 0);
    val = 0;
    CHECK(get_opt(INVALID_SOCKET, SOL_SOCKET, SO_OPENTYPE, (char *)&val, &n) == 0);
    CHECK(val == 0x10 && n == 4);
    val = 0;
    CHECK(set_opt(INVALID_SOCKET, SOL_SOCKET, SO_OPENTYPE, (const char *)&val, n) == 0);
    fd_set set;
    set.fd_count = 70;
    for (unsigned i = 0; i < set.fd_count; ++i)
        set.fd_array[i] = (SOCKET)(0x100000000ULL + i);
    CHECK(fd_has(set.fd_array[69], &set) && !fd_has(set.fd_array[69] + 1, &set));

    SOCKET udp = open_socket(AF_INET6, SOCK_DGRAM, IPPROTO_UDP);
    CHECK(udp != INVALID_SOCKET);
    SOCKADDR_IN6 dst;
    n = sizeof(dst);
    char target[] = "[::ffff:127.0.0.1]:80";
    CHECK(to_addr(target, AF_INET6, NULL, (LPSOCKADDR)&dst, &n) == 0 && n == 28);
    SOCKADDR_IN6 src;
    DWORD size = 0;
    CHECK(control(udp, SIO_ROUTING_INTERFACE_QUERY, &dst, sizeof(dst), &src, sizeof(src), &size, NULL,
                  NULL) == 0);
    CHECK(size == sizeof(src) && src.sin6_family == AF_INET6 && src.sin6_port == 0);
    CHECK(memcmp(&src.sin6_addr, &dst.sin6_addr, sizeof(dst.sin6_addr)) == 0);
    SOCKET_ADDRESS_LIST input;
    input.iAddressCount = 1;
    input.Address[0].lpSockaddr = (LPSOCKADDR)&dst;
    input.Address[0].iSockaddrLength = sizeof(dst);
    BYTE out[64];
    CHECK(control(udp, SIO_ADDRESS_LIST_SORT, &input, sizeof(input), out + 1, 51, &size, NULL, NULL) ==
          SOCKET_ERROR);
    CHECK(last() == WSAEFAULT && size == 52);
    CHECK(control(udp, SIO_ADDRESS_LIST_SORT, &input, sizeof(input), out + 1, size, &size, NULL, NULL) == 0);
    SOCKET_ADDRESS_LIST sorted;
    memcpy(&sorted, out + 1, sizeof(sorted));
    CHECK(size == 52 && sorted.iAddressCount == 1);
    CHECK(sorted.Address[0].lpSockaddr == (LPSOCKADDR)(out + 25));
    CHECK(sorted.Address[0].iSockaddrLength == 28);
    CHECK(memcmp(sorted.Address[0].lpSockaddr, &dst, 28) == 0);

    CHECK(startup(MAKEWORD(2, 2), &data) == 0 && cleanup() == 0);
    n = 4;
    CHECK(get_alt(udp, SOL_SOCKET, SO_TYPE, (char *)&val, &n) == 0 && val == SOCK_DGRAM);
    CHECK(cleanup() == 0);
    CHECK(startup(MAKEWORD(2, 2), &data) == 0);
    CHECK(close_socket(udp) == SOCKET_ERROR && last() == WSAENOTSOCK);
    CHECK(cleanup() == 0);
    puts("PASS ws2_address");
    return 0;
}
