// Guest-only static resolution. No network request or proxy setting write.
#undef _WIN32_WINNT
#include "check.h"
#include <winhttp.h>
#ifndef WINHTTP_HANDLE_TYPE_PROXY_RESOLVER
// Wine 12.0-rc2 include/winhttp.h, absent in some MinGW headers.
#define WINHTTP_HANDLE_TYPE_PROXY_RESOLVER 4
#endif
#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

static HANDLE ready;
static DWORD events;
static DWORD_PTR seen_context;
static HINTERNET seen_handle;
static DWORD seen_status, seen_len;
static BOOL null_info;

static void CALLBACK completion(HINTERNET handle, DWORD_PTR context, DWORD status, LPVOID info, DWORD len) {
    ++events;
    seen_context = context;
    seen_handle = handle;
    seen_status = status;
    seen_len = len;
    null_info = !info;
    SetEvent(ready);
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"winhttp.dll");
    CHECK(dll);
    BIND(dll, WinHttpOpen);
    BIND(dll, WinHttpQueryOption);
    BIND(dll, WinHttpCloseHandle);
    BIND(dll, WinHttpSetStatusCallback);
    BIND(dll, WinHttpCreateProxyResolver);
    BIND(dll, WinHttpGetProxyForUrlEx);
    BIND(dll, WinHttpGetProxyForUrlEx2);
    BIND(dll, WinHttpGetProxyResult);
    BIND(dll, WinHttpFreeProxyResult);
    ready = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ready);
    HINTERNET h = pWinHttpOpen(L"local", WINHTTP_ACCESS_TYPE_NO_PROXY, NULL, NULL, WINHTTP_FLAG_ASYNC);
    CHECK(h);
    DWORD mask = WINHTTP_CALLBACK_FLAG_REQUEST_ERROR | WINHTTP_CALLBACK_FLAG_GETPROXYFORURL_COMPLETE;
    CHECK(!pWinHttpSetStatusCallback(h, completion, mask, 0));
    HINTERNET resolver = NULL;
    CHECK(pWinHttpCreateProxyResolver(NULL, &resolver) == ERROR_INVALID_HANDLE);
    CHECK(!pWinHttpCreateProxyResolver(h, &resolver) && resolver);
    DWORD type = 0, bytes = sizeof(type);
    CHECK(pWinHttpQueryOption(resolver, WINHTTP_OPTION_HANDLE_TYPE, &type, &bytes));
    CHECK(type == WINHTTP_HANDLE_TYPE_PROXY_RESOLVER && bytes == 4);
    CHECK(pWinHttpCloseHandle(h));
    WINHTTP_PROXY_RESULT result = {0};
    CHECK(pWinHttpGetProxyResult(resolver, &result) == ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    const DWORD_PTR context = 0x142536475869abULL;
    WINHTTP_AUTOPROXY_OPTIONS opts = {0};
    opts.dwFlags = WINHTTP_AUTOPROXY_AUTO_DETECT | WINHTTP_AUTOPROXY_ALLOW_STATIC;
    opts.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    CHECK(pWinHttpGetProxyForUrlEx(resolver, L"https://offline.invalid/p", &opts, context) ==
          ERROR_IO_PENDING);
    CHECK(WaitForSingleObject(ready, 10000) == WAIT_OBJECT_0);
    CHECK(events == 1 && seen_context == context && seen_handle == resolver);
    CHECK(seen_status == WINHTTP_CALLBACK_STATUS_GETPROXYFORURL_COMPLETE && !seen_len && null_info);
    CHECK(!pWinHttpGetProxyResult(resolver, &result));
    CHECK(result.cEntries == 1 && result.pEntries);
    CHECK(!result.pEntries[0].fProxy && !result.pEntries[0].fBypass && !result.pEntries[0].pwszProxy);
    WINHTTP_PROXY_RESULT second = {0};
    CHECK(!pWinHttpGetProxyResult(resolver, &second));
    CHECK(second.pEntries && second.pEntries != result.pEntries);
    BYTE selection = 0xa5;
    CHECK(pWinHttpGetProxyForUrlEx2(resolver, L"https://offline.invalid/p", &opts, 1, NULL, context) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWinHttpGetProxyForUrlEx2(resolver, L"https://offline.invalid/p", &opts, 1, &selection, context) ==
          ERROR_NOT_SUPPORTED);
    CHECK(selection == 0xa5 && events == 1);
    CHECK(pWinHttpGetProxyForUrlEx2(resolver, L"https://offline.invalid/p", &opts, 0, NULL, context + 1) ==
          ERROR_IO_PENDING);
    CHECK(WaitForSingleObject(ready, 10000) == WAIT_OBJECT_0);
    CHECK(events == 2 && seen_context == context + 1 && seen_handle == resolver);
    CHECK(seen_status == WINHTTP_CALLBACK_STATUS_GETPROXYFORURL_COMPLETE && !seen_len && null_info);
    WINHTTP_PROXY_RESULT third = {0};
    CHECK(!pWinHttpGetProxyResult(resolver, &third));
    CHECK(third.cEntries == 1 && !third.pEntries[0].fProxy);
    pWinHttpFreeProxyResult(&third);
    CHECK(pWinHttpCloseHandle(resolver));
    pWinHttpFreeProxyResult(&second);
    pWinHttpFreeProxyResult(&result);
    CHECK(!result.cEntries && !result.pEntries && !second.cEntries && !second.pEntries);
    CHECK(CloseHandle(ready) && FreeLibrary(dll));
    puts("PASS winhttp_proxy");
    return 0;
}
