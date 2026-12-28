#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <ws2tcpip.h>

/* No bind, traffic, DNS lookups, or provider installation. */
typedef int(WINAPI *status_fn)(void);
typedef FARPROC(WINAPI *hook_fn)(FARPROC);
static status_fn is_blocking, cancel_call;
static volatile int hook_ran;
static INT_PTR WINAPI interrupt_wait(void) {
    hook_ran = is_blocking() && cancel_call() == 0;
    return 0;
}

int main(void) {
    HMODULE ws = LoadLibraryA("ws2_32.dll");
    CHECK(ws);
    int(WINAPI * startup)(WORD, LPWSADATA) = (void *)GetProcAddress(ws, "WSAStartup");
    status_fn cleanup = (status_fn)(uintptr_t)GetProcAddress(ws, "WSACleanup");
    status_fn last = (status_fn)(uintptr_t)GetProcAddress(ws, "WSAGetLastError");
    status_fn unhook = (status_fn)(uintptr_t)GetProcAddress(ws, MAKEINTRESOURCEA(110));
    hook_fn set_hook = (hook_fn)(uintptr_t)GetProcAddress(ws, MAKEINTRESOURCEA(109));
    is_blocking = (status_fn)(uintptr_t)GetProcAddress(ws, MAKEINTRESOURCEA(114));
    cancel_call = (status_fn)(uintptr_t)GetProcAddress(ws, MAKEINTRESOURCEA(113));
    SOCKET(WINAPI * open_udp)(int, int, int) = (void *)GetProcAddress(ws, "socket");
    int(WINAPI * close_udp)(SOCKET) = (void *)GetProcAddress(ws, "closesocket");
    int(WINAPI * select_udp)(int, fd_set *, fd_set *, fd_set *, const struct timeval *) =
        (void *)GetProcAddress(ws, "select");
    int(WINAPI * set_opt)(SOCKET, int, int, const char *, int) = (void *)GetProcAddress(ws, "setsockopt");
    int(WINAPI * get_opt)(SOCKET, int, int, char *, int *) = (void *)GetProcAddress(ws, "getsockopt");
    CHECK(startup && cleanup && last && unhook && set_hook && is_blocking && cancel_call);
    CHECK(open_udp && close_udp && select_udp && set_opt && get_opt);
    CHECK((uintptr_t)set_hook == (uintptr_t)GetProcAddress(ws, "WSASetBlockingHook"));
    CHECK((uintptr_t)cancel_call == (uintptr_t)GetProcAddress(ws, "WSACancelBlockingCall"));
    CHECK((uintptr_t)is_blocking == (uintptr_t)GetProcAddress(ws, "WSAIsBlocking"));
    CHECK((uintptr_t)unhook == (uintptr_t)GetProcAddress(ws, "WSAUnhookBlockingHook"));

    WSADATA data;
    CHECK(startup(MAKEWORD(1, 1), &data) == 0 && !is_blocking());
    CHECK(cancel_call() == SOCKET_ERROR && last() == WSAEINVAL);
    SOCKET udp = open_udp(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    CHECK(udp != INVALID_SOCKET);
    FARPROC original = set_hook(interrupt_wait);
    CHECK(original && set_hook(interrupt_wait) == interrupt_wait);
    fd_set readfds;
    FD_ZERO(&readfds);
    FD_SET(udp, &readfds);
    const struct timeval bounded = {0, 250000};
    CHECK(select_udp(0, &readfds, NULL, NULL, &bounded) == SOCKET_ERROR);
    CHECK(last() == WSAEINTR && hook_ran && !is_blocking());
    CHECK(unhook() == 0);

    int value = 1, length = sizeof(value);
    CHECK(set_opt(udp, IPPROTO_IP, IP_DONTFRAGMENT, (const char *)&value, length) == 0);
    value = 0;
    CHECK(get_opt(udp, IPPROTO_IP, IP_DONTFRAGMENT, (char *)&value, &length) == 0);
    CHECK(value == 1 && length == sizeof(value) && close_udp(udp) == 0);

    int(WINAPI * enumerate)(LPINT, LPWSAPROTOCOL_INFOW, LPDWORD) =
        (void *)GetProcAddress(ws, "WSAEnumProtocolsW");
    int(WINAPI * provider_path)(LPGUID, LPWSTR, LPINT, LPINT) =
        (void *)GetProcAddress(ws, "WSCGetProviderPath");
    int(WINAPI * provider_info)(LPGUID, int, BYTE *, size_t *, DWORD, LPINT) =
        (void *)GetProcAddress(ws, "WSCGetProviderInfo");
    int(WINAPI * get_category)(LPCWSTR, DWORD, LPCWSTR, DWORD, LPDWORD, LPINT) =
        (void *)GetProcAddress(ws, "WSCGetApplicationCategory");
    int(WINAPI * set_category)(LPCWSTR, DWORD, LPCWSTR, DWORD, DWORD, LPDWORD, LPINT) =
        (void *)GetProcAddress(ws, "WSCSetApplicationCategory");
    CHECK(enumerate && provider_path && provider_info && get_category && set_category);
    WSAPROTOCOL_INFOW protocols[8];
    DWORD bytes = sizeof(protocols);
    CHECK(enumerate(NULL, protocols, &bytes) > 0);
    WCHAR path[MAX_PATH];
    int n = 1, error = -1;
    CHECK(provider_path(&protocols[0].ProviderId, path, &n, &error) == SOCKET_ERROR);
    CHECK(error == WSAEFAULT && n > 1 && n <= MAX_PATH);
    CHECK(provider_path(&protocols[0].ProviderId, path, &n, &error) == 0);
    CHECK(wcsstr(path, L"mswsock.dll") != NULL);
    size_t size = sizeof(DWORD);
    DWORD category = 0xffffffff;
    CHECK(provider_info(&protocols[0].ProviderId, 0, (BYTE *)&category, &size, 0, &error) == 0);
    CHECK(category == 0 && size == sizeof(category));
    const WCHAR image[] = L"C:\\process\\offline-check.exe";
    int rc = set_category(image, (DWORD)wcslen(image), NULL, 0, 0x12, &category, &error);
    if (rc == SOCKET_ERROR) {
        CHECK(error == WSANO_RECOVERY);
        CHECK(get_category(image, (DWORD)wcslen(image), NULL, 0, &category, &error) == SOCKET_ERROR);
        CHECK(error == WSASERVICE_NOT_FOUND);
    } else {
        CHECK(rc == 0);
        CHECK(get_category(image, (DWORD)wcslen(image), NULL, 0, &category, &error) == 0);
        CHECK(category == 0x12);
    }
    CHECK(cleanup() == 0);
    puts("PASS ws2_offline");
    return 0;
}
