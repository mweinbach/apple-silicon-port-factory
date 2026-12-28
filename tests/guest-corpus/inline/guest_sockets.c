
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, wsa=%d, err=%lu)\n", (msg), __LINE__, WSAGetLastError(), (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

typedef struct {
    uint16_t port_net;
    int ok;
} TcpClientArgs;

static DWORD WINAPI tcp_client_thread(LPVOID lp) {
    TcpClientArgs *a = (TcpClientArgs *)lp;
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) return 1;
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = a->port_net;
    if (connect(s, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        closesocket(s);
        return 2;
    }
    const char msg[] = "PING-WINSOCK2";
    int n = send(s, msg, (int)sizeof(msg) - 1, 0);
    if (n != (int)sizeof(msg) - 1) {
        closesocket(s);
        return 3;
    }
    char buf[64];
    int got = 0;
    while (got < (int)sizeof(msg) - 1) {
        int r = recv(s, buf + got, (int)sizeof(buf) - got, 0);
        if (r <= 0) {
            closesocket(s);
            return 4;
        }
        got += r;
    }
    buf[got] = '\0';
    closesocket(s);
    if (strcmp(buf, "PONG-WINSOCK2") == 0) {
        a->ok = 1;
        return 0;
    }
    return 5;
}

int main(void) {
    WSADATA wsa;
    CHECK(WSAStartup(MAKEWORD(2, 2), &wsa) == 0, "WSAStartup");
    CHECK(LOBYTE(wsa.wVersion) == 2 && HIBYTE(wsa.wVersion) == 2, "Winsock 2.2 negotiated");

    /* 1. TCP loopback + select + getsockname */
    SOCKET srv = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    CHECK(srv != INVALID_SOCKET, "TCP server socket");
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    sin.sin_port = 0;
    CHECK(bind(srv, (struct sockaddr *)&sin, sizeof(sin)) == 0, "TCP bind");
    int slen = (int)sizeof(sin);
    CHECK(getsockname(srv, (struct sockaddr *)&sin, &slen) == 0 && sin.sin_port != 0, "TCP getsockname");
    CHECK(listen(srv, 4) == 0, "TCP listen");

    TcpClientArgs ca = { sin.sin_port, 0 };
    HANDLE cth = CreateThread(NULL, 0, tcp_client_thread, &ca, 0, NULL);
    CHECK(cth != NULL, "CreateThread tcp_client");

    fd_set rfds;
    FD_ZERO(&rfds);
    FD_SET(srv, &rfds);
    struct timeval tv = { 5, 0 };
    int sel = select(0, &rfds, NULL, NULL, &tv);
    CHECK(sel == 1 && FD_ISSET(srv, &rfds), "select reports listening socket readable");

    SOCKET acc = accept(srv, NULL, NULL);
    CHECK(acc != INVALID_SOCKET, "TCP accept");
    char buf[64];
    int got = 0;
    while (got < 13) {
        int r = recv(acc, buf + got, (int)sizeof(buf) - got, 0);
        CHECK(r > 0, "TCP server recv");
        got += r;
    }
    buf[got] = '\0';
    CHECK(strcmp(buf, "PING-WINSOCK2") == 0, "TCP server received PING-WINSOCK2");
    buf[1] = 'O'; /* PING -> PONG */
    CHECK(send(acc, buf, 13, 0) == 13, "TCP server send PONG");
    CHECK(WaitForSingleObject(cth, 5000) == WAIT_OBJECT_0, "join tcp_client");
    CloseHandle(cth);
    CHECK(ca.ok == 1, "TCP client verified echo");
    closesocket(acc);
    closesocket(srv);
    printf("CORPUS_SOCK: tcp_loopback_select ok\n");

    /* 2. UDP loopback */
    SOCKET u_rx = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    SOCKET u_tx = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    CHECK(u_rx != INVALID_SOCKET && u_tx != INVALID_SOCKET, "UDP sockets");
    struct sockaddr_in uaddr;
    memset(&uaddr, 0, sizeof(uaddr));
    uaddr.sin_family = AF_INET;
    uaddr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    uaddr.sin_port = 0;
    CHECK(bind(u_rx, (struct sockaddr *)&uaddr, sizeof(uaddr)) == 0, "UDP bind");
    int ulen = (int)sizeof(uaddr);
    CHECK(getsockname(u_rx, (struct sockaddr *)&uaddr, &ulen) == 0 && uaddr.sin_port != 0, "UDP getsockname");

    const char dgram[] = "UDP-HELLO-42";
    CHECK(sendto(u_tx, dgram, (int)sizeof(dgram) - 1, 0, (struct sockaddr *)&uaddr, sizeof(uaddr)) == (int)sizeof(dgram) - 1, "UDP sendto");
    char ubuf[64];
    struct sockaddr_in from;
    int flen = (int)sizeof(from);
    int ur = recvfrom(u_rx, ubuf, (int)sizeof(ubuf) - 1, 0, (struct sockaddr *)&from, &flen);
    CHECK(ur == (int)sizeof(dgram) - 1, "UDP recvfrom len");
    ubuf[ur] = '\0';
    CHECK(strcmp(ubuf, dgram) == 0 && from.sin_port != 0, "UDP datagram + source port");
    printf("CORPUS_SOCK: udp_loopback ok\n");

    /* 3. WSAEventSelect + WSAWaitForMultipleEvents + WSAEnumNetworkEvents */
    WSAEVENT ev = WSACreateEvent();
    CHECK(ev != WSA_INVALID_EVENT, "WSACreateEvent");
    CHECK(WSAEventSelect(u_rx, ev, FD_READ) == 0, "WSAEventSelect(FD_READ)");
    const char dgram2[] = "WSA-EV";
    CHECK(sendto(u_tx, dgram2, 6, 0, (struct sockaddr *)&uaddr, sizeof(uaddr)) == 6, "UDP sendto #2");
    DWORD wr = WSAWaitForMultipleEvents(1, &ev, FALSE, 5000, FALSE);
    CHECK(wr == WSA_WAIT_EVENT_0, "WSAWaitForMultipleEvents signaled");
    WSANETWORKEVENTS ne;
    memset(&ne, 0, sizeof(ne));
    CHECK(WSAEnumNetworkEvents(u_rx, ev, &ne) == 0, "WSAEnumNetworkEvents");
    CHECK((ne.lNetworkEvents & FD_READ) != 0 && ne.iErrorCode[FD_READ_BIT] == 0, "FD_READ set with error 0");
    ur = recvfrom(u_rx, ubuf, (int)sizeof(ubuf) - 1, 0, NULL, NULL);
    CHECK(ur == 6 && memcmp(ubuf, dgram2, 6) == 0, "UDP recvfrom after FD_READ");

    WSACloseEvent(ev);
    closesocket(u_tx);
    closesocket(u_rx);
    CHECK(WSACleanup() == 0, "WSACleanup");
    printf("CORPUS_SOCK: wsa_event_select ok\n");
    printf("CORPUS_SOCK: PASS ALL\n");
    fflush(stdout);
    return 0;
}
