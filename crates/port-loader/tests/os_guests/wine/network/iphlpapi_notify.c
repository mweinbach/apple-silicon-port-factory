// Win64 NetIO callbacks and cancellation. No socket binds or packet I/O.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <icmpapi.h>
#include <stddef.h>
#define LOAD(name)                                                                       \
    __typeof__(&name) p##name = (__typeof__(&name))(uintptr_t)GetProcAddress(ip, #name); \
    CHECK(p##name)
#define CHECK_SIZE(type, n) _Static_assert(sizeof(type) == (n), #type " size")
CHECK_SIZE(OVERLAPPED, 32);
CHECK_SIZE(MIB_IPSTATS, 92);
CHECK_SIZE(MIB_TCPSTATS, 60);
CHECK_SIZE(MIB_UDPSTATS, 20);
CHECK_SIZE(MIB_ICMP, 104);
CHECK_SIZE(MIB_ICMP_EX, 2064);
CHECK_SIZE(MIB_IPNET_ROW2, 88);
CHECK_SIZE(MIB_ANYCASTIPADDRESS_ROW, 48);
CHECK_SIZE(IP_ADAPTER_ORDER_MAP, 8);

struct observations {
    volatile ULONG address, iface, wrong;
};
static void WINAPI address_changed(PVOID context, PMIB_UNICASTIPADDRESS_ROW row, MIB_NOTIFICATION_TYPE kind) {
    struct observations *seen = context;
    if (!row && kind == MibInitialNotification)
        ++seen->address;
    else if (!row || kind == MibInitialNotification)
        ++seen->wrong;
}
static void WINAPI interface_changed(PVOID context, PMIB_IPINTERFACE_ROW row, MIB_NOTIFICATION_TYPE kind) {
    struct observations *seen = context;
    if (!row && kind == MibInitialNotification)
        ++seen->iface;
    else if (!row || kind == MibInitialNotification)
        ++seen->wrong;
}

int main(void) {
    HMODULE ip = LoadLibraryA("iphlpapi.dll");
    CHECK(ip);
    LOAD(GetAdapterOrderMap);
    LOAD(IcmpCreateFile);
    LOAD(Icmp6CreateFile);
    LOAD(IcmpCloseHandle);
    LOAD(GetAnycastIpAddressTable);
    LOAD(GetIpNetTable);
    LOAD(GetIpNetTable2);
    LOAD(GetIcmpStatistics);
    LOAD(GetIcmpStatisticsEx);
    LOAD(GetIpStatistics);
    LOAD(GetIpStatisticsEx);
    LOAD(GetTcpStatistics);
    LOAD(GetTcpStatisticsEx);
    LOAD(GetUdpStatistics);
    LOAD(GetUdpStatisticsEx);
    LOAD(NotifyAddrChange);
    LOAD(NotifyRouteChange);
    LOAD(CancelIPChangeNotify);
    LOAD(NotifyIpInterfaceChange);
    LOAD(NotifyUnicastIpAddressChange);
    LOAD(NotifyRouteChange2);
    LOAD(CancelMibChangeNotify2);

    IP_ADAPTER_ORDER_MAP *order = pGetAdapterOrderMap();
    CHECK(order && order->NumAdapters > 0 && order->AdapterOrder[0] > 0);
    CHECK(LocalFree((HLOCAL)order) == NULL);
    for (int i = 0; i < 2; ++i) {
        HANDLE h = i ? pIcmp6CreateFile() : pIcmpCreateFile();
        if (h == INVALID_HANDLE_VALUE) {
            CHECK(GetLastError() == ERROR_ACCESS_DENIED || GetLastError() == ERROR_NOT_SUPPORTED);
        } else {
            CHECK(h && pIcmpCloseHandle(h));
            CHECK(!pIcmpCloseHandle(h) && GetLastError() == ERROR_INVALID_HANDLE);
        }
    }
    CHECK(!pIcmpCloseHandle(NULL));
    CHECK(pGetAnycastIpAddressTable(AF_UNSPEC, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pGetIpNetTable(NULL, NULL, FALSE) == ERROR_INVALID_PARAMETER);
    CHECK(pGetIpNetTable2(AF_INET, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pGetIpStatistics(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pGetTcpStatistics(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pGetUdpStatistics(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pGetIcmpStatistics(NULL) == ERROR_INVALID_PARAMETER);
    MIB_TCPSTATS tcp;
    memset(&tcp, 0xa5, sizeof(tcp));
    CHECK(pGetIpStatisticsEx(NULL, AF_INET) == ERROR_INVALID_PARAMETER);
    CHECK(pGetTcpStatisticsEx(&tcp, 0x10002u) == ERROR_INVALID_PARAMETER);
    CHECK(tcp.dwNumConns == 0xa5a5a5a5u);
    CHECK(pGetUdpStatisticsEx(NULL, AF_INET6) == ERROR_INVALID_PARAMETER);
    CHECK(pGetIcmpStatisticsEx(NULL, AF_INET6) == ERROR_INVALID_PARAMETER);

    OVERLAPPED operation;
    memset(&operation, 0, sizeof(operation));
    operation.hEvent = CreateEventW(NULL, TRUE, TRUE, NULL);
    CHECK(operation.hEvent != NULL);
    HANDLE device = NULL;
    CHECK(pNotifyAddrChange(&device, &operation) == ERROR_IO_PENDING);
    CHECK(GetLastError() == ERROR_IO_PENDING && device && device != INVALID_HANDLE_VALUE);
    CHECK(WaitForSingleObject(operation.hEvent, 0) == WAIT_TIMEOUT);
    DWORD bytes = 0xdeadbeef;
    CHECK(!GetOverlappedResult(device, &operation, &bytes, FALSE) && GetLastError() == ERROR_IO_INCOMPLETE);
    CHECK(pCancelIPChangeNotify(&operation));
    CHECK(WaitForSingleObject(operation.hEvent, 0) == WAIT_OBJECT_0);
    CHECK(!GetOverlappedResult(device, &operation, &bytes, TRUE) &&
          GetLastError() == ERROR_OPERATION_ABORTED);
    CHECK(!bytes && operation.Internal == (ULONG_PTR)0xc0000120u);
    CHECK(!pCancelIPChangeNotify(&operation) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(CloseHandle(operation.hEvent));
    operation.hEvent = INVALID_HANDLE_VALUE;
    CHECK(pNotifyRouteChange(&device, &operation) == ERROR_INVALID_HANDLE);

    struct observations seen = {0};
    HANDLE address = INVALID_HANDLE_VALUE, iface = INVALID_HANDLE_VALUE;
    CHECK(pNotifyUnicastIpAddressChange(AF_INET, address_changed, &seen, TRUE, &address) == NO_ERROR);
    CHECK(address && seen.address == 1 && seen.wrong == 0);
    CHECK(pNotifyIpInterfaceChange(AF_UNSPEC, interface_changed, &seen, TRUE, &iface) == NO_ERROR);
    CHECK(iface && iface != address && seen.iface == 1 && seen.wrong == 0);
    CHECK(pCancelMibChangeNotify2(address) == NO_ERROR);
    CHECK(pCancelMibChangeNotify2(iface) == NO_ERROR);
    CHECK(pCancelMibChangeNotify2(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(!CloseHandle(address) && !CloseHandle(iface));
    CHECK(pNotifyRouteChange2(9, NULL, NULL, FALSE, &iface) == ERROR_INVALID_PARAMETER && !iface);
    puts("PASS iphlpapi_notify");
    return 0;
}
