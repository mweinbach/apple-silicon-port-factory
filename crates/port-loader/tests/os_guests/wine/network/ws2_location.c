// Read the built-in namespaces, then enumerate local interface metadata.
// No socket, DNS lookup, route change or external connection is involved.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <mswsock.h>
#include <stddef.h>

#define LOAD(name)                                                  \
    __typeof__(&name) p_##name = (void *)GetProcAddress(ws, #name); \
    CHECK(p_##name)
_Static_assert(sizeof(WSAQUERYSETW) == 120, "WSAQUERYSETW");
_Static_assert(sizeof(WSANAMESPACE_INFOW) == 40, "WSANAMESPACE_INFOW");
_Static_assert(offsetof(NLA_BLOB, data.interfaceData.adapterName) == 20, "interface record");

int main(void) {
    HMODULE ws = LoadLibraryA("ws2_32.dll");
    CHECK(ws);
    LOAD(WSAStartup);
    LOAD(WSACleanup);
    LOAD(WSAGetLastError);
    LOAD(WSAEnumNameSpaceProvidersW);
    LOAD(WSALookupServiceBeginW);
    LOAD(WSALookupServiceNextW);
    LOAD(WSALookupServiceEnd);
    LOAD(WSASetServiceW);

    WSADATA data;
    CHECK(!p_WSAStartup(0x0202, &data));
    GUID provider = NLA_NAMESPACE_GUID;
    GUID service = NLA_SERVICE_CLASS_GUID;
    DWORD bytes = 0;
    CHECK(p_WSAEnumNameSpaceProvidersW(&bytes, NULL) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSAEFAULT && bytes > 80 && bytes < 512);
    BYTE names[514];
    memset(names, 0xa5, sizeof(names));
    DWORD needed = bytes;
    --bytes;
    CHECK(p_WSAEnumNameSpaceProvidersW(&bytes, (void *)(names + 1)) == SOCKET_ERROR);
    CHECK(bytes == needed && names[1] == 0xa5 && names[needed] == 0xa5);
    CHECK(p_WSAEnumNameSpaceProvidersW(&bytes, (void *)(names + 1)) == 2);
    CHECK(names[0] == 0xa5 && names[needed + 1] == 0xa5);
    WSANAMESPACE_INFOW info[2];
    memcpy(info, names + 1, sizeof(info));
    CHECK(info[0].dwNameSpace == NS_DNS && info[1].dwNameSpace == NS_NLA);
    CHECK(info[1].fActive && !memcmp(&info[1].NSProviderId, &provider, sizeof(provider)));
    CHECK((BYTE *)info[1].lpszIdentifier > (BYTE *)info[0].lpszIdentifier);
    CHECK((BYTE *)info[1].lpszIdentifier < names + 1 + bytes);

    WSAQUERYSETW query = {0};
    query.dwSize = sizeof(query);
    query.dwNameSpace = NS_NLA;
    query.lpServiceClassId = &provider;
    HANDLE cursor = (HANDLE)(uintptr_t)0xabcd;
    CHECK(p_WSALookupServiceBeginW(&query, LUP_RETURN_ALL, &cursor) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSASERVICE_NOT_FOUND && cursor == (HANDLE)(uintptr_t)0xabcd);
    query.lpServiceClassId = &service;
    query.lpNSProviderId = &provider;
    CHECK(p_WSASetServiceW(&query, RNRSERVICE_REGISTER, 0) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSAEOPNOTSUPP);
    CHECK(!p_WSALookupServiceBeginW(&query, LUP_RETURN_ALL | LUP_DEEP, &cursor));
    CHECK(cursor && cursor != (HANDLE)(uintptr_t)0xabcd);

    // A host with only loopback has an empty active network set.
    for (;;) {
        DWORD size = 0;
        CHECK(p_WSALookupServiceNextW(cursor, 0, &size, NULL) == SOCKET_ERROR);
        int status = p_WSAGetLastError();
        if (status == WSA_E_NO_MORE)
            break;
        CHECK(status == WSAEFAULT && size > 120 && size < 32768);
        BYTE *storage = HeapAlloc(GetProcessHeap(), 0, size + 2);
        CHECK(storage);
        storage[0] = storage[size + 1] = 0xa5;
        DWORD cap = size;
        CHECK(!p_WSALookupServiceNextW(cursor, 0, &cap, (void *)(storage + 1)));
        CHECK(cap == size && storage[0] == 0xa5 && storage[size + 1] == 0xa5);
        WSAQUERYSETW row;
        memcpy(&row, storage + 1, sizeof(row));
        CHECK(row.dwSize == sizeof(row) && row.dwNameSpace == NS_NLA);
        CHECK(row.dwOutputFlags == 0 && row.lpszServiceInstanceName && row.lpServiceClassId);
        CHECK(!memcmp(row.lpNSProviderId, &provider, sizeof(provider)));
        CHECK(!memcmp(row.lpServiceClassId, &service, sizeof(service)));
        CHECK(row.lpBlob && !row.dwNumberOfCsAddrs && !row.lpcsaBuffer);
        BLOB blob;
        memcpy(&blob, row.lpBlob, sizeof(blob));
        CHECK(blob.cbSize >= 44 && blob.pBlobData >= storage + 1);
        CHECK(blob.pBlobData + blob.cbSize <= storage + 1 + size);
        DWORD offset = 0;
        while (offset < blob.cbSize) {
            DWORD words[5];
            CHECK(blob.cbSize - offset >= sizeof(words));
            memcpy(words, blob.pBlobData + offset, sizeof(words));
            CHECK(words[1] >= sizeof(words) && words[1] <= blob.cbSize - offset);
            if (words[0] == NLA_INTERFACE) {
                CHECK(words[2] == words[1] && !(words[2] & 3) && words[2] > 20);
                CHECK(memchr(blob.pBlobData + offset + 20, 0, words[2] - 20));
                offset += words[2];
            } else {
                CHECK(offset > 0 && words[0] == NLA_CONNECTIVITY && words[1] == 20 && !words[2]);
                CHECK(words[3] == NLA_NETWORK_UNKNOWN && words[4] == NLA_INTERNET_UNKNOWN);
                CHECK(offset + 20 == blob.cbSize);
                break;
            }
        }
        CHECK(HeapFree(GetProcessHeap(), 0, storage));
    }
    CHECK(!p_WSALookupServiceEnd(cursor));
    CHECK(p_WSALookupServiceEnd(cursor) == SOCKET_ERROR && p_WSAGetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!p_WSACleanup());
    CHECK(FreeLibrary(ws));
    puts("PASS ws2_location");
    return 0;
}
