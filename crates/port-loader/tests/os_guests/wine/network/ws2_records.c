// Offline DNS packet and Winsock namespace validation. No lookup leaves
// the process and invalid reordering requests cannot change the catalog.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <mswsock.h>
#include <ws2spi.h>
#include <sporder.h>
#include <windns.h>
#include <stddef.h>

#define LOAD(dll, name)                                              \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p_##name)
typedef DWORD(WINAPI *clock_fn)(void);
typedef int(WINAPI *expand_fn)(const BYTE *, const BYTE *, const BYTE *, BYTE *, int);
_Static_assert(offsetof(DNS_RECORDA, Data) == 32, "DNS_RECORD layout");

static DWORD unix_seconds(void) {
    FILETIME now;
    ULARGE_INTEGER value;
    GetSystemTimeAsFileTime(&now);
    value.LowPart = now.dwLowDateTime;
    value.HighPart = now.dwHighDateTime;
    return (DWORD)((value.QuadPart - 116444736000000000ULL) / 10000000ULL);
}

int main(void) {
    HMODULE dns = LoadLibraryA("dnsapi.dll");
    HMODULE ws = LoadLibraryA("ws2_32.dll");
    HMODULE ms = LoadLibraryA("mswsock.dll");
    CHECK(dns && ws && ms);
    LOAD(dns, DnsWriteQuestionToBuffer_UTF8);
    LOAD(dns, DnsWriteQuestionToBuffer_W);
    LOAD(dns, DnsExtractRecordsFromMessage_UTF8);
    LOAD(dns, DnsFree);
    LOAD(ws, WSAStartup);
    LOAD(ws, WSACleanup);
    LOAD(ws, WSAGetLastError);
    LOAD(ws, WSCWriteNameSpaceOrder);
    LOAD(ms, WSARecvEx);
    clock_fn seconds = (void *)GetProcAddress(dns, "GetCurrentTimeInSeconds");
    expand_fn expand = (void *)GetProcAddress(ms, "dn_expand");
    CHECK(seconds && expand);
    DWORD before = unix_seconds(), value = seconds(), after = unix_seconds();
    CHECK(before <= value && value <= after);

    WSADATA data;
    CHECK(!p_WSAStartup(0x202, &data));
    GUID pair[2] = {NLA_NAMESPACE_GUID, NLA_NAMESPACE_GUID};
    CHECK(p_WSCWriteNameSpaceOrder(pair, 1) == WSAEINVAL);
    CHECK(p_WSCWriteNameSpaceOrder(NULL, 2) == WSAEFAULT);
    CHECK(p_WSCWriteNameSpaceOrder(pair, 2) == WSAEINVAL);
    int flags = 0x55aa;
    CHECK(p_WSARecvEx(INVALID_SOCKET, NULL, -1, &flags) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSAEINVAL && flags == 0x55aa);

    BYTE a[48], w[48];
    memset(a, 0xa5, sizeof(a));
    memset(w, 0xa5, sizeof(w));
    DWORD size = 23;
    CHECK(!p_DnsWriteQuestionToBuffer_W((void *)(w + 1), &size, L"a.test.", DNS_TYPE_A, 0x1234, TRUE));
    CHECK(size == 24 && w[1] == 0xa5 && w[size] == 0xa5);
    CHECK(p_DnsWriteQuestionToBuffer_W((void *)(w + 1), &size, L"a.test.", DNS_TYPE_A, 0x1234, TRUE));
    CHECK(p_DnsWriteQuestionToBuffer_UTF8((void *)(a + 1), &size, "a.test", DNS_TYPE_A, 0x1234, TRUE));
    CHECK(!memcmp(a, w, sizeof(a)) && a[0] == 0xa5 && a[size + 1] == 0xa5);
    BYTE *packet = a + 1;
    packet[2] |= 0x80;
    packet[6] = 1;
    const BYTE answer[] = {0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 30, 0, 4, 192, 0, 2, 55};
    memcpy(packet + size, answer, sizeof(answer));
    PDNS_RECORDA first = NULL;
    CHECK(!p_DnsExtractRecordsFromMessage_UTF8((void *)packet, (WORD)(size + sizeof(answer)), &first));
    CHECK(first && !first->pNext && !strcmp(first->pName, "a.test"));
    CHECK(first->wType == DNS_TYPE_A && first->wDataLength == 4 && first->dwTtl == 30);
    CHECK(!memcmp(&first->Data.A.IpAddress, answer + 12, 4));
    p_DnsFree(first, DnsFreeRecordList);

    BYTE bad[] = {0, 0, 0x80, 0, 0,   0, 2, 0, 0, 0, 0, 0, 0, 0, 5, 0, 1,   0, 0, 0,
                  1, 0, 2,    1, 'a', 0, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4, 192, 0, 2, 42};
    first = (PDNS_RECORDA)(uintptr_t)0x1234;
    CHECK(p_DnsExtractRecordsFromMessage_UTF8((void *)bad, sizeof(bad), &first) == DNS_ERROR_BAD_PACKET);
    CHECK(first == (PDNS_RECORDA)(uintptr_t)0x1234);
    BYTE escaped[] = {5, 'a', '.', 0, 0xff, 'b', 0, 1, 'c', 0xc0, 0};
    BYTE output[32];
    memset(output, 0xa5, sizeof(output));
    CHECK(expand(escaped, escaped + sizeof(escaped), escaped + 7, output, 8) == -1);
    CHECK(output[0] == 0xa5);
    CHECK(expand(escaped, escaped + sizeof(escaped), escaped + 7, output, sizeof(output)) == 4);
    CHECK(!strcmp((char *)output, "c.a\\.\\000\\255b"));

    CHECK(!p_WSACleanup());
    CHECK(FreeLibrary(dns) && FreeLibrary(ms) && FreeLibrary(ws));
    puts("PASS ws2_records");
    return 0;
}
