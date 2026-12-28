#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <mswsock.h>
#include <ws2tcpip.h>

/* Unbound sockets only. Inspect flags and cancel passive notifications. */
#ifndef SIO_IDEAL_SEND_BACKLOG_QUERY
#define SIO_IDEAL_SEND_BACKLOG_QUERY _IOR('t', 123, ULONG)
#endif
#ifndef SIO_UDP_NETRESET
#define SIO_UDP_NETRESET _WSAIOW(IOC_VENDOR, 15)
#endif
_Static_assert(sizeof(SOCKET) == 8, "Win64 SOCKET");
_Static_assert(sizeof(LINGER) == 4, "Win32 linger seconds");
_Static_assert(SIO_BASE_HANDLE == 0x48000022u, "base handle query");
_Static_assert(SIO_ADDRESS_LIST_CHANGE == 0x28000017u, "address change");
_Static_assert(SIO_ROUTING_INTERFACE_CHANGE == 0x88000015u, "route change");
_Static_assert(SIO_IDEAL_SEND_BACKLOG_QUERY == 0x4004747bu, "backlog query");

int main(void) {
    HMODULE ws = LoadLibraryA("ws2_32.dll");
    CHECK(ws);
    int(WINAPI * startup)(WORD, LPWSADATA) = (void *)GetProcAddress(ws, "WSAStartup");
    int(WINAPI * cleanup)(void) = (void *)GetProcAddress(ws, "WSACleanup");
    int(WINAPI * last)(void) = (void *)GetProcAddress(ws, "WSAGetLastError");
    SOCKET(WINAPI * open_socket)(int, int, int) = (void *)GetProcAddress(ws, MAKEINTRESOURCEA(23));
    int(WINAPI * close_socket)(SOCKET) = (void *)GetProcAddress(ws, MAKEINTRESOURCEA(3));
    int(WINAPI * ioctl_socket)(SOCKET, long, u_long *) = (void *)GetProcAddress(ws, MAKEINTRESOURCEA(10));
    int(WINAPI * control)(SOCKET, DWORD, LPVOID, DWORD, LPVOID, DWORD, LPDWORD, LPWSAOVERLAPPED,
                          LPWSAOVERLAPPED_COMPLETION_ROUTINE) = (void *)GetProcAddress(ws, "WSAIoctl");
    int(WINAPI * select_event)(SOCKET, WSAEVENT, long) = (void *)GetProcAddress(ws, "WSAEventSelect");
    int(WINAPI * get_opt)(SOCKET, int, int, char *, int *) = (void *)GetProcAddress(ws, "getsockopt");
    int(WINAPI * set_opt)(SOCKET, int, int, const char *, int) = (void *)GetProcAddress(ws, "setsockopt");
    CHECK(startup && cleanup && last && open_socket && close_socket && ioctl_socket);
    CHECK(control && select_event && get_opt && set_opt);
    CHECK((uintptr_t)ioctl_socket == (uintptr_t)GetProcAddress(ws, "ioctlsocket"));

    WSADATA data;
    CHECK(startup(MAKEWORD(2, 2), &data) == 0);
    SOCKET tcp = open_socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    SOCKET udp = open_socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    CHECK(tcp != INVALID_SOCKET && udp != INVALID_SOCKET);
    DWORD bytes = 77;
    ULONG count = 0xdeadbeef;
    CHECK(control(tcp, SIO_IDEAL_SEND_BACKLOG_QUERY, NULL, 0, &count, 4, &bytes, NULL, NULL) == SOCKET_ERROR);
    CHECK(last() == WSAENOTCONN && count == 0xdeadbeef && bytes == 0);
    CHECK(control(udp, SIO_IDEAL_SEND_BACKLOG_QUERY, NULL, 0, &count, 4, &bytes, NULL, NULL) == SOCKET_ERROR);
    CHECK(last() == WSAEOPNOTSUPP && count == 0xdeadbeef);
    LINGER linger = {1, 15};
    int n = sizeof(linger);
    CHECK(set_opt(tcp, SOL_SOCKET, SO_LINGER, (const char *)&linger, n) == 0);
    ZeroMemory(&linger, sizeof(linger));
    CHECK(get_opt(tcp, SOL_SOCKET, SO_LINGER, (char *)&linger, &n) == 0);
    CHECK(linger.l_onoff == 1 && linger.l_linger == 15 && n == 4);

    BYTE storage[10];
    memset(storage, 0xa5, sizeof(storage));
    CHECK(control(udp, SIO_BASE_HANDLE, NULL, 0, storage + 1, 8, &bytes, NULL, NULL) == 0);
    SOCKET base = 0;
    memcpy(&base, storage + 1, 8);
    CHECK(bytes == 8 && base == udp && storage[0] == 0xa5 && storage[9] == 0xa5);
    BOOL report = FALSE;
    CHECK(control(udp, SIO_UDP_CONNRESET, &report, 3, NULL, 0, &bytes, NULL, NULL) == SOCKET_ERROR);
    CHECK(last() == WSAEFAULT);
    CHECK(control(udp, SIO_UDP_CONNRESET, &report, 4, NULL, 0, &bytes, NULL, NULL) == 0);
    CHECK(control(udp, SIO_UDP_NETRESET, &report, 4, NULL, 0, &bytes, NULL, NULL) == 0);
    CHECK(bytes == 0 && last() == 0);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(select_event(udp, ev, FD_ADDRESS_LIST_CHANGE | FD_ROUTING_INTERFACE_CHANGE) == 0);
    count = 0;
    CHECK(ioctl_socket(udp, FIONBIO, &count) == SOCKET_ERROR && last() == WSAEINVAL);
    CHECK(select_event(udp, NULL, 0) == 0);
    CHECK(ioctl_socket(udp, FIONBIO, &count) == 0);
    count = 77;
    CHECK(ioctl_socket(udp, FIONREAD, &count) == 0 && count == 0);

    HANDLE port = CreateIoCompletionPort((HANDLE)udp, NULL, 0x123456780000abcdULL, 0);
    CHECK(port != NULL);
    OVERLAPPED ov;
    ZeroMemory(&ov, sizeof(ov));
    ov.hEvent = ev;
    ULONG_PTR key = 0;
    LPOVERLAPPED packet = NULL;
    base = INVALID_SOCKET;
    bytes = 77;
    CHECK(control(udp, SIO_BASE_HANDLE, NULL, 0, &base, 8, &bytes, &ov, NULL) == SOCKET_ERROR);
    CHECK(last() == WSA_IO_PENDING && bytes == 77 && base == INVALID_SOCKET);
    CHECK(!GetQueuedCompletionStatus(port, &bytes, &key, &packet, 500));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(key == 0x123456780000abcdULL && bytes == 0 && packet == &ov);
    CHECK(ov.Internal == 0xc00000bbUL && ov.InternalHigh == 0);

    SOCKADDR_IN wildcard;
    ZeroMemory(&wildcard, sizeof(wildcard));
    wildcard.sin_family = AF_INET;
    for (unsigned i = 0; i < 2; ++i) {
        DWORD code = i ? SIO_ROUTING_INTERFACE_CHANGE : SIO_ADDRESS_LIST_CHANGE;
        CHECK(control(udp, code, i ? &wildcard : NULL, i ? sizeof(wildcard) : 0, NULL, 0, &bytes, &ov,
                      NULL) == SOCKET_ERROR);
        CHECK(last() == WSA_IO_PENDING);
        CHECK(CancelIoEx((HANDLE)udp, &ov));
        CHECK(WaitForSingleObject(ev, 500) == WAIT_OBJECT_0);
        CHECK(!GetQueuedCompletionStatus(port, &bytes, &key, &packet, 500));
        CHECK(GetLastError() == ERROR_OPERATION_ABORTED);
        CHECK(bytes == 0 && key == 0x123456780000abcdULL && packet == &ov);
    }
    CHECK(close_socket(udp) == 0 && close_socket(tcp) == 0);
    CHECK(CloseHandle(port) && CloseHandle(ev));
    CHECK(cleanup() == 0);
    puts("PASS ws2_controls");
    return 0;
}
