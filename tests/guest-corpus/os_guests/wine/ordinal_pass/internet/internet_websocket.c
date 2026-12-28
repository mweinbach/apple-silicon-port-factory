// Stage a handshake and exercise failures without issuing any I/O.
#undef _WIN32_WINNT
#include "check.h"
#include <winhttp.h>
#define BIND(name) __typeof__(&name) p##name = (void *)GetProcAddress(lib, #name); CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("winhttp.dll");
    CHECK(lib);
    BIND(WinHttpOpen);
    BIND(WinHttpConnect);
    BIND(WinHttpOpenRequest);
    BIND(WinHttpSetOption);
    BIND(WinHttpSendRequest);
    BIND(WinHttpQueryHeaders);
    BIND(WinHttpCloseHandle);
    BIND(WinHttpWebSocketCompleteUpgrade);
    BIND(WinHttpWebSocketSend);
    BIND(WinHttpWebSocketReceive);
    BIND(WinHttpWebSocketShutdown);
    BIND(WinHttpWebSocketClose);
    BIND(WinHttpWebSocketQueryCloseStatus);
    HINTERNET session = pWinHttpOpen(NULL,WINHTTP_ACCESS_TYPE_NO_PROXY,NULL,NULL,0);
    HINTERNET conn = pWinHttpConnect(session,L"127.0.0.1",80,0);
    HINTERNET request = pWinHttpOpenRequest(conn,L"GET",L"/ws",NULL,NULL,NULL,0);
    CHECK(session && conn && request);
    CHECK(!pWinHttpSetOption(conn,WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET,NULL,0));
    CHECK(GetLastError() == ERROR_WINHTTP_INCORRECT_HANDLE_TYPE);
    CHECK(pWinHttpSetOption(request,WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET,NULL,0));
    CHECK(!pWinHttpSendRequest(request,NULL,0,NULL,0,1,0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pWinHttpSendRequest(request,NULL,0,NULL,0,0,0));
    WCHAR value[32] = {0};
    DWORD n = sizeof(value);
    CHECK(pWinHttpQueryHeaders(request,WINHTTP_QUERY_UPGRADE | WINHTTP_QUERY_FLAG_REQUEST_HEADERS,
                               NULL,value,&n,NULL));
    CHECK(n == 18 && !lstrcmpW(value,L"websocket"));
    CHECK(!pWinHttpWebSocketCompleteUpgrade(request,0) && GetLastError() == ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    unsigned char b = 0xaa;
    WINHTTP_WEB_SOCKET_BUFFER_TYPE type = WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE;
    USHORT status = 0x1234;
    n = 0xdeadbeef;
    CHECK(pWinHttpWebSocketSend(request,WINHTTP_WEB_SOCKET_BINARY_MESSAGE_BUFFER_TYPE,NULL,1) == ERROR_INVALID_PARAMETER);
    CHECK(pWinHttpWebSocketReceive(NULL,&b,1,&n,&type) == ERROR_INVALID_HANDLE);
    CHECK(b == 0xaa && n == 0xdeadbeef && type == WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE);
    CHECK(pWinHttpWebSocketShutdown(request,1000,&b,124) == ERROR_INVALID_PARAMETER);
    CHECK(pWinHttpWebSocketClose(NULL,1000,NULL,0) == ERROR_INVALID_HANDLE);
    CHECK(pWinHttpWebSocketQueryCloseStatus(NULL,&status,NULL,0,&n) == ERROR_INVALID_HANDLE);
    CHECK(status == 0x1234 && n == 0xdeadbeef);
    CHECK(pWinHttpCloseHandle(request) && pWinHttpCloseHandle(conn) && pWinHttpCloseHandle(session));
    puts("PASS internet_websocket");
    return 0;
}
