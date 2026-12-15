// Server 2003 AMD64 IP Helper. Only a loopback socket is used.
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include "check.h"

typedef DWORD (WINAPI *List)(DWORD, DWORD *, ULONG *);
typedef DWORD (WINAPI *Proxy)(DWORD, DWORD, DWORD, BOOL, BOOL);
typedef DWORD (WINAPI *Control)(DWORD, DWORD, const void *, DWORD *, void *, DWORD *);
#define PROC(lib, t, name) ((t)(void *)GetProcAddress(lib, #name))
#define LOAD(lib, name) __typeof__(&name) p##name = PROC(lib, __typeof__(&name), name); CHECK(p##name)

int main(void) {
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll"), ws = LoadLibraryW(L"ws2_32.dll");
    HMODULE old = LoadLibraryW(L"wsock32.dll");
    CHECK(ip && ws && old);
    List list = PROC(ip, List, GetIgmpList);
    Proxy proxy = PROC(ip, Proxy, SetProxyArpEntryToStack);
    Control control = PROC(old, Control, WsControl);
    CHECK(list && proxy && control);
    LOAD(ip, GetIpAddrTable);
    LOAD(ip, AddIPAddress);
    LOAD(ip, DeleteIPAddress);
    LOAD(ws, WSAStartup);
    LOAD(ws, socket);
    LOAD(ws, setsockopt);
    LOAD(ws, closesocket);
    LOAD(ws, WSACleanup);
    DWORD loop = 0x0100007f, all = 0x010000e0;
    ULONG n = 0;
    CHECK(list(loop, NULL, NULL) == 87);
    CHECK(list(loop, NULL, &n) == 122 && n == 12);
    BYTE slot[14];
    memset(slot, 0x5a, sizeof(slot));
    DWORD *out = (DWORD *)(slot + 1);
    CHECK(list(loop, (void *)1, &n) == 87 && n == 12);
    DWORD overlap[3] = {0xaa, 0xbb, 12};
    CHECK(list(loop, overlap, overlap + 2) == 87 && overlap[0] == 0xaa && overlap[2] == 12);
    BYTE *guard = VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD prev;
    CHECK(guard && VirtualProtect(guard + 0x4000, 0x4000, PAGE_NOACCESS, &prev));
    CHECK(list(loop, (DWORD *)(guard + 0x3ffc), &n) == 87 && n == 12);
    CHECK(VirtualFree(guard, 0, MEM_RELEASE));
    n = 4;
    CHECK(list(loop, out, &n) == 87 && n == 4);
    n = 5;
    CHECK(list(loop, out, &n) == 0 && n == 4);
    CHECK(!memcmp(slot + 1, &all, 4) && slot[0] == 0x5a && slot[5] == 0x5a);
    n = 12;
    CHECK(list(0xffffffff, out, &n) == 87 && !n);
    WSADATA wsa;
    CHECK(!pWSAStartup(0x202, &wsa));
    SOCKET sock = psocket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    CHECK(sock != INVALID_SOCKET);
    DWORD join[2] = {0x210001ef, loop};
    CHECK(!psetsockopt(sock, IPPROTO_IP, IP_ADD_MEMBERSHIP, (const char *)join, 8));
    n = 12;
    CHECK(!list(loop, out, &n) && n == 4 && !memcmp(slot + 1, &all, 4));
    CHECK(!psetsockopt(sock, IPPROTO_IP, IP_DROP_MEMBERSHIP, (const char *)join, 8));
    CHECK(!pclosesocket(sock) && !pWSACleanup());

    ULONG bytes = 0;
    CHECK(pGetIpAddrTable(NULL, &bytes, FALSE) == 122 && bytes >= 28);
    MIB_IPADDRTABLE *rows = HeapAlloc(GetProcessHeap(), 0, bytes);
    CHECK(rows && !pGetIpAddrTable(rows, &bytes, FALSE));
    DWORD index = 0, nic = 0;
    for (DWORD i = 0; i < rows->dwNumEntries; ++i) {
        MIB_IPADDRROW r = rows->table[i];
        if (r.dwAddr == loop) index = r.dwIndex;
        if (r.dwAddr && (r.dwAddr & 255) != 127) nic = r.dwIndex;
    }
    CHECK(index && HeapFree(GetProcessHeap(), 0, rows));
    DWORD context, instance, extra = 0x3744337f;
    DWORD status = pAddIPAddress(extra, 0x000000ff, index, &context, &instance);
    CHECK(status == 0 || status == ERROR_INVALID_HANDLE);
    if (!status) {
        n = 12;
        CHECK(!list(extra, out, &n) && n == 4);
        CHECK(!pDeleteIPAddress(context));
        n = 12;
        CHECK(list(extra, out, &n) == 87 && !n);
    }
    DWORD address = 0x296433c6;
    CHECK(proxy(address, ~0u, index, TRUE, FALSE) == 87);
    if (nic) {
        DWORD q[10] = {0, 0, 0x100, 0x100, 0, 0xcccccccc}, len = sizeof(q), count = 0;
        DWORD entities[2048], info[2], at = 0;
        n = sizeof(entities);
        CHECK(!control(6, 0, q, &len, entities, &n) && !(n % 8));
        for (DWORD i = 0; i < n / 4; i += 2) {
            if (entities[i] != 0x280) continue;
            q[0] = 0x280;
            q[1] = entities[i + 1];
            q[2] = 0x200;
            q[4] = 1;
            DWORD size = sizeof(info);
            CHECK(!control(6, 0, q, &len, info, &size) && size == 8);
            CHECK(info[1] != index);
            if (info[1] == nic) {
                at = 1;
                break;
            }
        }
        CHECK(at);
        q[2] = 0x300;
        CHECK(control(6, 0, q, &len, overlap, overlap + 2) == 12);
        n = 4;
        CHECK(!control(6, 0, q, &len, &count, &n) && n == 4 && !count);
        q[4] = 0x101;
        CHECK(control(6, 0, q, &len, overlap, overlap + 2) == 12);
        CHECK(!control(6, 0, q, &len, &count, &n) && !n);
        q[7] = 1;
        CHECK(control(6, 0, q, &len, &count, &n) == 87);
        q[7] = 0;
        status = proxy(address, ~0u, nic, TRUE, FALSE);
        CHECK(status == ERROR_ACCESS_DENIED || !status);
        if (!status) {
            DWORD row[3];
            n = sizeof(row) - 1;
            CHECK(control(6, 0, q, &len, row, &n) == 33 && n == sizeof(row) - 1);
            n = sizeof(row);
            CHECK(!control(6, 0, q, &len, row, &n) && n == 12);
            CHECK(row[0] == 1 && row[1] == address && row[2] == ~0u);
            CHECK(!proxy(address, ~0u, nic, FALSE, TRUE));
        }
    }
    puts("PASS zero_igmp655");
    return 0;
}
