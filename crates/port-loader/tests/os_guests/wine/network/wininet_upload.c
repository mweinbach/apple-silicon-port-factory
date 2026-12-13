// Stage an upload then close its parent. Never complete a valid request.
// No process outside this guest supplies a response.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
#include <stddef.h>
#define LOAD(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(mod, #name); \
    CHECK(p_##name)
_Static_assert(sizeof(INTERNET_BUFFERSA) == 56 && sizeof(INTERNET_BUFFERSW) == 56, "buffers");
_Static_assert(offsetof(INTERNET_BUFFERSW, dwBufferTotal) == 44, "size field");
_Static_assert(offsetof(INTERNET_BUFFERSA, lpvBuffer) == 32, "body field");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE mod = LoadLibraryA("wininet.dll");
    CHECK(mod);
    LOAD(InternetOpenA);
    LOAD(InternetConnectA);
    LOAD(HttpOpenRequestA);
    LOAD(HttpSendRequestExA);
    LOAD(HttpSendRequestExW);
    LOAD(InternetWriteFile);
    LOAD(InternetCloseHandle);
    LOAD(HttpEndRequestA);
    LOAD(HttpEndRequestW);

    CHECK(!p_HttpEndRequestA(NULL, NULL, 0, 0));
    CHECK(GetLastError() == ERROR_INTERNET_INCORRECT_HANDLE_TYPE);
    CHECK(!p_HttpEndRequestW(NULL, NULL, 0, 1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HINTERNET session = p_InternetOpenA("fixture", INTERNET_OPEN_TYPE_DIRECT, NULL, NULL, 0);
    HINTERNET connection =
        p_InternetConnectA(session, "example.invalid", 80, NULL, NULL, INTERNET_SERVICE_HTTP, 0, 0);
    CHECK(session && connection);

    HINTERNET first = p_HttpOpenRequestA(connection, "POST", "/offline", NULL, NULL, NULL, 0, 1);
    INTERNET_BUFFERSA in = {0};
    in.dwStructSize = sizeof(in);
    in.lpcszHeader = "X-Checked: yes";
    CHECK(!p_HttpSendRequestExA(first, &in, NULL, 0, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    in.dwHeadersLength = (DWORD)strlen(in.lpcszHeader);
    in.lpvBuffer = (void *)"abc";
    in.dwBufferLength = 3;
    in.dwBufferTotal = 8;
    unsigned char misaligned[57];
    memcpy(misaligned + 1, &in, sizeof(in));
    CHECK(p_HttpSendRequestExA(first, (void *)(misaligned + 1), NULL, 0, 0x1234));
    CHECK(!p_HttpSendRequestExA(first, &in, NULL, 0, 0));
    CHECK(GetLastError() == ERROR_INTERNET_INCORRECT_HANDLE_STATE);

    DWORD wrote = 0;
    CHECK(!p_InternetWriteFile(first, "defghi", 6, &wrote));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(p_InternetWriteFile(first, "def", 3, &wrote) && wrote == 3);
    CHECK(p_InternetCloseHandle(first));

    HINTERNET second = p_HttpOpenRequestA(connection, "POST", "/offline", NULL, NULL, NULL, 0, 1);
    INTERNET_BUFFERSW wide = {0};
    wide.dwStructSize = sizeof(wide);
    wide.lpcszHeader = L"X-Checked: yes";
    wide.dwBufferTotal = 8;
    CHECK(!p_HttpSendRequestExW(second, &wide, NULL, 1, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(p_HttpSendRequestExW(second, &wide, NULL, 0, 0));
    CHECK(p_InternetWriteFile(second, "abc", 3, &wrote) && wrote == 3);
    CHECK(p_InternetCloseHandle(session));
    CHECK(FreeLibrary(mod));
    puts("PASS wininet_upload");
    return 0;
}
