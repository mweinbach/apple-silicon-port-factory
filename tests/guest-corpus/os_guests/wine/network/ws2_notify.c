#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>

/* No sockets, provider installation, DNS traffic or privileged catalog edits. */
typedef int(WINAPI *config_fn)(HANDLE *, LPWSAOVERLAPPED, LPWSAOVERLAPPED_COMPLETION_ROUTINE);
typedef int(WINAPI *status_fn)(void);
static volatile int completed;
static LPWSAOVERLAPPED expected;
static void CALLBACK record_abort(DWORD error, DWORD bytes, LPWSAOVERLAPPED ov, DWORD flags) {
    completed = error == WSA_OPERATION_ABORTED && bytes == 0 && ov == expected && flags == 0 ? 1 : -1;
}

int main(void) {
    HMODULE ws = LoadLibraryA("ws2_32.dll");
    CHECK(ws);
    int(WINAPI * startup)(WORD, LPWSADATA) = (void *)GetProcAddress(ws, "WSAStartup");
    status_fn cleanup = (status_fn)(uintptr_t)GetProcAddress(ws, "WSACleanup");
    status_fn last = (status_fn)(uintptr_t)GetProcAddress(ws, "WSAGetLastError");
    config_fn config = (config_fn)(uintptr_t)GetProcAddress(ws, "WSAProviderConfigChange");
    CHECK(startup && cleanup && last && config);
    WSADATA data;
    HANDLE watch = NULL;
    CHECK(startup(MAKEWORD(2, 2), &data) == 0);
    CHECK(config(&watch, NULL, NULL) == 0 && watch != NULL);
    HANDLE port = CreateIoCompletionPort(watch, NULL, 0x123456789abcdeULL, 0);
    CHECK(port != NULL);
    HANDLE event = CreateEventW(NULL, TRUE, TRUE, NULL);
    CHECK(event != NULL);
    WSAOVERLAPPED ov;
    ZeroMemory(&ov, sizeof(ov));
    ov.hEvent = event;
    CHECK(config(&watch, &ov, NULL) == SOCKET_ERROR && last() == WSA_IO_PENDING);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(CancelIoEx(watch, &ov));
    CHECK(WaitForSingleObject(event, 500) == WAIT_OBJECT_0);
    DWORD bytes = 77;
    ULONG_PTR key = 0;
    LPOVERLAPPED packet = NULL;
    CHECK(!GetQueuedCompletionStatus(port, &bytes, &key, &packet, 500));
    CHECK(GetLastError() == ERROR_OPERATION_ABORTED);
    CHECK(bytes == 0 && key == 0x123456789abcdeULL && packet == &ov);
    CHECK(ResetEvent(event));
    expected = &ov;
    CHECK(config(&watch, &ov, record_abort) == SOCKET_ERROR && last() == WSA_IO_PENDING);
    CHECK(CancelIo(watch));
    CHECK(SleepEx(500, TRUE) == WAIT_IO_COMPLETION && completed == 1);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(watch));
    CHECK(config(&watch, &ov, NULL) == SOCKET_ERROR && last() == WSA_INVALID_HANDLE);
    CHECK(CloseHandle(port) && CloseHandle(event));
    CHECK(cleanup() == 0);
    puts("PASS ws2_notify");
    return 0;
}
