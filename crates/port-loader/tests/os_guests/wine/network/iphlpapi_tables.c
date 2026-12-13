// Win64 IP Helper list layouts, stable dual-stack sort and NSI completion port.
// Only local metadata and loopback literals, no packet operations or listeners.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <stdlib.h>
#define LOAD(name)                                                                       \
    __typeof__(&name) p##name = (__typeof__(&name))(uintptr_t)GetProcAddress(ip, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE ip = LoadLibraryA("iphlpapi.dll");
    CHECK(ip);
    LOAD(GetAdaptersAddresses);
    LOAD(CreateSortedAddressPairs);
    LOAD(FreeMibTable);
    LOAD(NotifyAddrChange);

    ULONG flags = GAA_FLAG_INCLUDE_PREFIX | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST |
                  GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_UNICAST;
    ULONG size = 0;
    CHECK(pGetAdaptersAddresses(0x10002u, flags, NULL, NULL, &size) == ERROR_INVALID_PARAMETER && !size);
    CHECK(pGetAdaptersAddresses(AF_INET, flags, NULL, NULL, &size) == ERROR_BUFFER_OVERFLOW);
    CHECK(size >= sizeof(IP_ADAPTER_ADDRESSES) && size < 0x7fffffff);
    ULONG capacity = size + 4096;
    BYTE *buf = malloc(capacity + 16);
    CHECK(buf);
    buf[7] = buf[capacity + 8] = 0xa5;
    IP_ADAPTER_ADDRESSES *first = (IP_ADAPTER_ADDRESSES *)(buf + 8);
    size = capacity;
    CHECK(!pGetAdaptersAddresses(AF_INET, flags, NULL, first, &size));
    CHECK(size == capacity && buf[7] == 0xa5 && buf[capacity + 8] == 0xa5);
    BOOL saw_prefix = FALSE;
    for (IP_ADAPTER_ADDRESSES *row = first; row; row = row->Next) {
        CHECK((BYTE *)row >= buf + 8 && (BYTE *)(row + 1) <= buf + 8 + capacity &&
              row->Length == sizeof(*row));
        CHECK(!row->FirstUnicastAddress && !row->FirstAnycastAddress && !row->FirstDnsServerAddress);
        for (IP_ADAPTER_PREFIX *prefix = row->FirstPrefix; prefix; prefix = prefix->Next) {
            CHECK((BYTE *)prefix >= buf + 8 && (BYTE *)(prefix + 1) <= buf + 8 + capacity);
            CHECK(prefix->Length == sizeof(*prefix) && prefix->PrefixLength <= 32);
            CHECK(prefix->Address.iSockaddrLength == sizeof(SOCKADDR_IN));
            CHECK(prefix->Address.lpSockaddr && prefix->Address.lpSockaddr->sa_family == AF_INET);
            saw_prefix = TRUE;
        }
    }
    CHECK(saw_prefix);
    free(buf);

    SOCKADDR_IN6 dst[3] = {0};
    for (unsigned i = 0; i < 3; ++i) {
        dst[i].sin6_family = AF_INET6;
        dst[i].sin6_port = (USHORT)(20 + i);
    }
    const BYTE mapped[16] = {0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 127, 0, 0, 1};
    memcpy(&dst[0].sin6_addr, mapped, 16);
    dst[2].sin6_addr.s6_addr[15] = 1;
    SOCKADDR_IN6_PAIR *pairs = NULL;
    ULONG count = 0;
    CHECK(!pCreateSortedAddressPairs(NULL, 0, dst, 3, 0, &pairs, &count) && count == 3 && pairs);
    const unsigned order[3] = {2, 0, 1};
    for (unsigned i = 0; i < 3; ++i) {
        CHECK(!memcmp(pairs[i].DestinationAddress, &dst[order[i]], sizeof(dst[0])));
        CHECK(!memcmp(&pairs[i].SourceAddress->sin6_addr, &dst[order[i]].sin6_addr, 16));
    }
    pFreeMibTable(pairs);

    HANDLE device = NULL;
    OVERLAPPED ov = {0}, *completed = NULL;
    CHECK(pNotifyAddrChange(&device, &ov) == ERROR_IO_PENDING && device);
    CHECK(CancelIoEx(device, &ov));
    HANDLE port = CreateIoCompletionPort(device, NULL, 0x12345678abcdefULL, 0);
    CHECK(port);
    CHECK(pNotifyAddrChange(&device, &ov) == ERROR_IO_PENDING);
    CHECK(CancelIoEx(device, &ov));
    ULONG_PTR key = 0;
    DWORD bytes = 0xffffffffu;
    CHECK(!GetQueuedCompletionStatus(port, &bytes, &key, &completed, 1000));
    CHECK(GetLastError() == ERROR_OPERATION_ABORTED && completed == &ov && key == 0x12345678abcdefULL &&
          !bytes);
    CHECK(!CancelIoEx(device, &ov) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(CloseHandle(port));
    puts("PASS iphlpapi_tables");
    return 0;
}
