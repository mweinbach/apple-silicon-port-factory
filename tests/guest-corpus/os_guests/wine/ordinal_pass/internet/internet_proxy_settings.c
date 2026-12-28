// Read-only static proxy test. No discovery, proxy mutation, or network I/O.
#undef _WIN32_WINNT
#include "check.h"
#include <winhttp.h>

#define BIND(name) __typeof__(&name) p##name = (void *)GetProcAddress(lib, #name); CHECK(p##name)
static HANDLE ready;
static DWORD completion;
static void CALLBACK notification(HINTERNET handle, DWORD_PTR context, DWORD code, LPVOID info, DWORD bytes) {
    (void)handle;
    if (context == 0xabcdef01234ULL && !info && !bytes) completion = code;
    SetEvent(ready);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("winhttp.dll");
    CHECK(lib && sizeof(WINHTTP_PROXY_SETTINGS) == 112 && sizeof(WINHTTP_PROXY_RESULT_EX) == 32);
    BIND(WinHttpOpen);
    BIND(WinHttpCloseHandle);
    BIND(WinHttpSetStatusCallback);
    BIND(WinHttpCreateProxyResolver);
    BIND(WinHttpGetProxyForUrlEx);
    BIND(WinHttpGetProxyResultEx);
    BIND(WinHttpFreeProxyResultEx);
    BIND(WinHttpGetProxySettingsVersion);
    BIND(WinHttpReadProxySettings);
    BIND(WinHttpWriteProxySettings);
    BIND(WinHttpFreeProxySettings);
    BIND(WinHttpResetAutoProxy);
    HINTERNET session = pWinHttpOpen(L"settings", WINHTTP_ACCESS_TYPE_NO_PROXY, NULL, NULL, WINHTTP_FLAG_ASYNC);
    CHECK(session);
    DWORD version = 0x90abcdef, generation = 0xdf001122;
    BOOL defaults = 0x12345678;
    CHECK(pWinHttpGetProxySettingsVersion(NULL, &version) == ERROR_INVALID_HANDLE && version == 0x90abcdef);
    CHECK(!pWinHttpGetProxySettingsVersion(session, &generation));
    WINHTTP_PROXY_SETTINGS settings = { .dwStructSize = 1, .dwFlags = 0x76543210 };
    CHECK(pWinHttpReadProxySettings(session,L"missing-connection",FALSE,FALSE,&version,&defaults,&settings)
          == ERROR_FILE_NOT_FOUND);
    CHECK(version == 0x90abcdef && defaults == 0x12345678 && settings.dwFlags == 0x76543210);
    CHECK(pWinHttpWriteProxySettings(session,FALSE,&settings) == ERROR_INVALID_PARAMETER);
    CHECK(!pWinHttpReadProxySettings(session,L"missing-connection",TRUE,TRUE,&version,&defaults,&settings));
    CHECK(defaults && version == generation && settings.dwCurrentSettingsVersion == version);
    CHECK(settings.dwStructSize == sizeof(settings) && (settings.dwFlags & 8));
    pWinHttpFreeProxySettings(&settings);
    CHECK(!settings.pwszProxy && !settings.pwszProxyBypass);
    CHECK(pWinHttpResetAutoProxy(session, WINHTTP_RESET_STATE) == ERROR_INVALID_PARAMETER);
    CHECK(pWinHttpResetAutoProxy(session, WINHTTP_RESET_ALL | WINHTTP_RESET_OUT_OF_PROC) ==
          ERROR_WINHTTP_AUTO_PROXY_SERVICE_ERROR);
    ready = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ready);
    CHECK(!pWinHttpSetStatusCallback(session, notification,
          WINHTTP_CALLBACK_FLAG_REQUEST_ERROR | WINHTTP_CALLBACK_FLAG_GETPROXYFORURL_COMPLETE, 0));
    HINTERNET resolver = NULL;
    CHECK(!pWinHttpCreateProxyResolver(session, &resolver) && resolver);
    WINHTTP_PROXY_RESULT_EX result = { .cEntries = 0xdeadbeef };
    CHECK(pWinHttpGetProxyResultEx(resolver,&result) == ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    CHECK(result.cEntries == 0xdeadbeef);
    WINHTTP_AUTOPROXY_OPTIONS opts = { .dwFlags = WINHTTP_AUTOPROXY_ALLOW_STATIC };
    CHECK(pWinHttpGetProxyForUrlEx(resolver,L"https://offline.invalid/", &opts, 0xabcdef01234ULL) == ERROR_IO_PENDING);
    CHECK(WaitForSingleObject(ready, 10000) == WAIT_OBJECT_0 && completion == WINHTTP_CALLBACK_STATUS_GETPROXYFORURL_COMPLETE);
    CHECK(!pWinHttpGetProxyResultEx(resolver,&result) && result.cEntries == 1 && result.pEntries);
    CHECK(!result.hProxyDetectionHandle && !result.dwProxyInterfaceAffinity);
    CHECK(pWinHttpCloseHandle(resolver) && pWinHttpCloseHandle(session));
    pWinHttpFreeProxyResultEx(&result);
    pWinHttpFreeProxyResultEx(&result);
    CHECK(!result.cEntries && !result.pEntries);
    CHECK(CloseHandle(ready));
    puts("PASS internet_proxy_settings");
    return 0;
}
