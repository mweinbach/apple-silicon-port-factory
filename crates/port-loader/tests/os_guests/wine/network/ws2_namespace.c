// Win64 service data layouts, retrying a lookup and crossing from WS2 to
// Winsock 1.1. Only the process-local namespace is used. No socket is opened.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <nspapi.h>
#include <stddef.h>

#define LOAD(dll, fn)                                          \
    __typeof__(&fn) p_##fn = (void *)GetProcAddress(dll, #fn); \
    CHECK(p_##fn != NULL)
#define ABI(type, field, offset, bytes) \
    _Static_assert(offsetof(type, field) == offset && sizeof(type) == bytes, #type)
ABI(WSAQUERYSETA, lpcsaBuffer, 96, 120);
ABI(WSAQUERYSETW, lpBlob, 112, 120);
ABI(WSASERVICECLASSINFOA, lpClassInfos, 24, 32);
ABI(WSANSCLASSINFOW, lpValue, 24, 32);
ABI(CSADDR_INFO, RemoteAddr, 16, 40);
ABI(SERVICE_INFOW, ServiceSpecificInfo, 64, 80);
ABI(NS_SERVICE_INFOW, ServiceInfo, 8, 88);

int main(void) {
    HMODULE ws = LoadLibraryA("ws2_32.dll");
    HMODULE legacy = LoadLibraryA("wsock32.dll");
    CHECK(ws && legacy && ws != legacy);
    LOAD(ws, WSAStartup);
    LOAD(ws, WSACleanup);
    LOAD(ws, WSAGetLastError);
    LOAD(ws, WSAInstallServiceClassA);
    LOAD(ws, WSAGetServiceClassInfoW);
    LOAD(ws, WSAGetServiceClassNameByClassIdW);
    LOAD(ws, WSARemoveServiceClass);
    LOAD(ws, WSASetServiceW);
    LOAD(ws, WSALookupServiceBeginA);
    LOAD(ws, WSALookupServiceNextW);
    LOAD(ws, WSALookupServiceEnd);
    LOAD(legacy, GetTypeByNameW);
    LOAD(legacy, GetServiceW);
    CHECK(!GetProcAddress(legacy, "WSASetServiceW"));
    CHECK(!GetProcAddress(ws, "GetServiceW"));

    WSADATA data;
    CHECK(!p_WSAStartup(MAKEWORD(2, 2), &data));
    GUID provider = {0x22059d40, 0x7e9e, 0x11cf, {0xae, 0x5a, 0, 0xaa, 0, 0xa7, 0x11, 0x2b}};
    GUID cls = {0xaef0d180, 0xa61b, 0x4042, {0xae, 0x35, 0x4e, 0x67, 0x82, 0x73, 0x64, 0x55}};
    DWORD port = 8080;
    WSANSCLASSINFOA value = {"TcpPort", NS_TCPIP_LOCAL, REG_DWORD, sizeof(port), &port};
    WSASERVICECLASSINFOA info = {&cls, "LocalIndex", 1, &value};
    CHECK(!p_WSAInstallServiceClassA(&info));
    CHECK(p_WSAInstallServiceClassA(&info) == SOCKET_ERROR && p_WSAGetLastError() == WSAEALREADY);
    port = 0;
    GUID found;
    CHECK(!p_GetTypeByNameW(L"localindex", &found) && !memcmp(&found, &cls, sizeof(cls)));
    DWORD length = 1;
    WCHAR name[12] = {L'!'};
    CHECK(p_WSAGetServiceClassNameByClassIdW(&cls, name, &length) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSAEFAULT && length == 11 && name[0] == L'!');
    CHECK(!p_WSAGetServiceClassNameByClassIdW(&cls, name, &length) && !wcscmp(name, L"LocalIndex"));
    BYTE space[514];
    memset(space, 0x5c, sizeof(space));
    WSASERVICECLASSINFOW *class_out = (void *)(space + 1);
    length = 1;
    CHECK(p_WSAGetServiceClassInfoW(&provider, &cls, &length, class_out) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSAEFAULT && length > 64 && length <= 512 && space[1] == 0x5c);
    CHECK(!p_WSAGetServiceClassInfoW(&provider, &cls, &length, class_out));
    WSASERVICECLASSINFOW stored;
    memcpy(&stored, space + 1, sizeof(stored));
    CHECK(stored.dwCount == 1 && !wcscmp(stored.lpszServiceClassName, L"LocalIndex"));
    WSANSCLASSINFOW attribute;
    memcpy(&attribute, stored.lpClassInfos, sizeof(attribute));
    memcpy(&port, attribute.lpValue, sizeof(port));
    CHECK(port == 8080 && !wcscmp(attribute.lpszName, L"TcpPort"));

    BYTE address[16] = {AF_INET, 0, 0x1f, 0x90, 192, 0, 2, 6};
    CSADDR_INFO endpoint = {0};
    endpoint.RemoteAddr.lpSockaddr = (SOCKADDR *)address;
    endpoint.RemoteAddr.iSockaddrLength = sizeof(address);
    endpoint.iSocketType = SOCK_STREAM;
    endpoint.iProtocol = IPPROTO_TCP;
    BYTE payload[] = {8, 5, 3};
    BLOB blob = {sizeof(payload), payload};
    WSAQUERYSETW service = {0};
    service.dwSize = sizeof(service);
    service.dwNameSpace = NS_TCPIP_LOCAL;
    service.lpServiceClassId = &cls;
    service.lpszServiceInstanceName = L"record";
    service.lpszComment = L"sample";
    service.dwNumberOfCsAddrs = 1;
    service.lpcsaBuffer = &endpoint;
    service.lpBlob = &blob;
    CHECK(!p_WSASetServiceW(&service, RNRSERVICE_REGISTER, 0));
    payload[1] = 0;
    address[7] = 0;
    length = sizeof(space) - 2;
    CHECK(p_GetServiceW(NS_TCPIP_LOCAL, &cls, L"record", PROP_ADDRESSES | PROP_SD, space + 1, &length,
                        NULL) == 1);
    NS_SERVICE_INFOW entry;
    memcpy(&entry, space + 1, sizeof(entry));
    CHECK(entry.ServiceInfo.ServiceSpecificInfo.cbSize == 3);
    CHECK(entry.ServiceInfo.ServiceSpecificInfo.pBlobData[1] == 5);
    SERVICE_ADDRESSES addresses;
    memcpy(&addresses, entry.ServiceInfo.lpServiceAddress, sizeof(addresses));
    CHECK(addresses.dwAddressCount == 1 && addresses.Addresses[0].lpAddress[7] == 6);

    WSAQUERYSETA restrictions = {0};
    restrictions.dwSize = sizeof(restrictions);
    restrictions.dwNameSpace = NS_TCPIP_LOCAL;
    restrictions.lpServiceClassId = &cls;
    HANDLE query = NULL;
    CHECK(!p_WSALookupServiceBeginA(&restrictions, LUP_RETURN_ALL, &query) && query);
    CHECK(p_WSARemoveServiceClass(&cls) == SOCKET_ERROR && p_WSAGetLastError() == WSAETOOMANYREFS);
    CHECK(!p_WSASetServiceW(&service, RNRSERVICE_DELETE, 0));
    CHECK(!p_WSARemoveServiceClass(&cls));
    WSAQUERYSETW *output = (void *)(space + 1);
    length = 1;
    memset(space, 0x5c, sizeof(space));
    CHECK(p_WSALookupServiceNextW(query, 0, &length, output) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSAEFAULT && length > sizeof(*output) && length <= 512);
    CHECK(space[1] == 0x5c && !p_WSALookupServiceNextW(query, 0, &length, output));
    CHECK(space[0] == 0x5c && space[length + 1] == 0x5c);
    WSAQUERYSETW result;
    memcpy(&result, space + 1, sizeof(result));
    CHECK(result.dwNumberOfCsAddrs == 1 && !wcscmp(result.lpszComment, L"sample"));
    CHECK(!wcscmp(result.lpszServiceInstanceName, L"record"));
    memcpy(&endpoint, result.lpcsaBuffer, sizeof(endpoint));
    CHECK(((BYTE *)endpoint.RemoteAddr.lpSockaddr)[7] == 6 && endpoint.iProtocol == IPPROTO_TCP);
    CHECK(p_WSALookupServiceNextW(query, 0, &length, output) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSA_E_NO_MORE);
    CHECK(!p_WSALookupServiceEnd(query));
    CHECK(p_WSALookupServiceEnd(query) == SOCKET_ERROR && p_WSAGetLastError() == WSA_INVALID_HANDLE);
    CHECK(!p_WSACleanup());
    CHECK(FreeLibrary(legacy) && FreeLibrary(ws));
    puts("PASS ws2_namespace");
    return 0;
}
