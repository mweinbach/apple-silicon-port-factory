// Observe a local catalog revision and abort two pending WSACOMPLETION
// requests. The endpoint contains no addresses and no socket is opened.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <stddef.h>

#define LOAD(name)                                                  \
    __typeof__(&name) p_##name = (void *)GetProcAddress(ws, #name); \
    CHECK(p_##name)
#define SUBMIT(result, handle, completion) \
    p_WSANSPIoctl(handle, SIO_NSP_NOTIFY_CHANGE, NULL, 0, NULL, 0, result, completion)
_Static_assert(sizeof(WSACOMPLETION) == 32, "WSACOMPLETION");
_Static_assert(offsetof(WSACOMPLETION, Parameters.Port.Key) == 24, "IOCP key");
_Static_assert(SIO_NSP_NOTIFY_CHANGE == 0x88000019u, "namespace ioctl");

static volatile DWORD callbacks;
static volatile DWORD callback_error;
static LPWSAOVERLAPPED volatile callback_ov;
static void CALLBACK completed(DWORD error, DWORD count, LPWSAOVERLAPPED ov, DWORD flags) {
    if (!count && !flags) {
        callback_error = error;
        callback_ov = ov;
        ++callbacks;
    }
}

int main(void) {
    HMODULE ws = LoadLibraryA("ws2_32.dll");
    CHECK(ws);
    LOAD(WSAStartup);
    LOAD(WSACleanup);
    LOAD(WSAGetLastError);
    LOAD(WSASetServiceA);
    LOAD(WSALookupServiceBeginW);
    LOAD(WSALookupServiceEnd);
    LOAD(WSANSPIoctl);

    WSADATA data;
    CHECK(!p_WSAStartup(MAKEWORD(2, 2), &data));
    WSAQUERYSETW criteria = {0};
    criteria.dwSize = sizeof(criteria);
    criteria.dwNameSpace = NS_TCPIP_LOCAL;
    HANDLE handle = NULL;
    CHECK(!p_WSALookupServiceBeginW(&criteria, LUP_RETURN_NAME, &handle) && handle);
    DWORD result = 99;
    CHECK(SUBMIT(&result, handle, NULL) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSAEWOULDBLOCK && result == 99);
    HANDLE event = CreateEventW(NULL, TRUE, TRUE, NULL);
    CHECK(event);
    WSAOVERLAPPED ov = {0};
    ov.hEvent = event;
    BYTE storage[sizeof(ov) + 2];
    memset(storage, 0x7f, sizeof(storage));
    memcpy(storage + 1, &ov, sizeof(ov));
    WSACOMPLETION signal = {0};
    signal.Type = NSP_NOTIFY_EVENT;
    signal.Parameters.Event.lpOverlapped = (void *)(storage + 1);
    CHECK(SUBMIT(&result, handle, &signal) == SOCKET_ERROR);
    CHECK(p_WSAGetLastError() == WSA_IO_PENDING && !result);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    memcpy(&ov, storage + 1, sizeof(ov));
    CHECK(ov.Internal == 0x103 && ov.InternalHigh == 0);

    GUID type = {0xe76b2468, 0xff11, 0x4ab1, {0x80, 1, 2, 3, 4, 5, 6, 7}};
    WSAQUERYSETA entry = {0};
    entry.dwSize = sizeof(entry);
    entry.dwNameSpace = NS_TCPIP_LOCAL;
    entry.lpServiceClassId = &type;
    entry.lpszServiceInstanceName = "test-change";
    CHECK(!p_WSASetServiceA(&entry, RNRSERVICE_REGISTER, 0));
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    memcpy(&ov, storage + 1, sizeof(ov));
    CHECK(!ov.Internal && !ov.InternalHigh && storage[0] == 0x7f && storage[sizeof(ov) + 1] == 0x7f);
    CHECK(!SUBMIT(&result, handle, NULL));
    CHECK(!p_WSALookupServiceEnd(handle));
    CHECK(!p_WSASetServiceA(&entry, RNRSERVICE_DELETE, 0));

    CHECK(!p_WSALookupServiceBeginW(&criteria, LUP_RETURN_NAME, &handle));
    HANDLE port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
    CHECK(port);
    WSAOVERLAPPED port_ov = {0}, apc_ov = {0};
    WSACOMPLETION packet = {0}, apc = {0};
    packet.Type = NSP_NOTIFY_PORT;
    packet.Parameters.Port.lpOverlapped = &port_ov;
    packet.Parameters.Port.hPort = port;
    packet.Parameters.Port.Key = (ULONG_PTR)0x9a88112233445566ULL;
    apc.Type = NSP_NOTIFY_APC;
    apc.Parameters.Apc.lpOverlapped = &apc_ov;
    apc.Parameters.Apc.lpfnCompletionProc = completed;
    CHECK(SUBMIT(&result, handle, &packet) == SOCKET_ERROR && p_WSAGetLastError() == WSA_IO_PENDING);
    CHECK(SUBMIT(&result, handle, &apc) == SOCKET_ERROR && p_WSAGetLastError() == WSA_IO_PENDING);
    CHECK(!p_WSALookupServiceEnd(handle));
    ULONG_PTR key = 0;
    DWORD bytes = 1;
    LPOVERLAPPED ptr = NULL;
    CHECK(!GetQueuedCompletionStatus(port, &bytes, &key, &ptr, 0));
    CHECK(GetLastError() == ERROR_OPERATION_ABORTED && ptr == &port_ov);
    CHECK(key == packet.Parameters.Port.Key && !bytes);
    CHECK(!callbacks && SleepEx(0, TRUE) == WAIT_IO_COMPLETION);
    CHECK(callbacks == 1 && callback_error == WSA_OPERATION_ABORTED && callback_ov == &apc_ov);

    CHECK(!p_WSALookupServiceBeginW(&criteria, LUP_RETURN_NAME, &handle));
    signal.Parameters.Event.lpOverlapped = &ov;
    CHECK(SUBMIT(&result, handle, &signal) == SOCKET_ERROR && p_WSAGetLastError() == WSA_IO_PENDING);
    CHECK(!p_WSACleanup());
    CHECK(ov.Internal == 0xc0000120u && WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(port) && CloseHandle(event) && FreeLibrary(ws));
    puts("PASS ws2_change");
    return 0;
}
