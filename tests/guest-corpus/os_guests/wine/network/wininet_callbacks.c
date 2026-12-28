// Synchronous WinINet HTTP handle lifetime only. Never sends a request.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>

#define BIND(symbol)                                                        \
    __typeof__(&symbol) p_##symbol = (void *)GetProcAddress(inet, #symbol); \
    CHECK(p_##symbol != NULL)

struct notice {
    DWORD callback, status;
    HINTERNET handle, object;
    DWORD_PTR context;
};
static struct notice events[12];
static unsigned calls;
static DWORD failed;
static __typeof__(&InternetQueryOptionA) query;

static void record(DWORD which, HINTERNET handle, DWORD_PTR context, DWORD status, LPVOID info,
                   DWORD length) {
    if (!info || length != sizeof(HINTERNET) || !context || calls >= 12) {
        failed = 1;
        return;
    }
    struct notice *event = events + calls++;
    event->callback = which;
    event->handle = handle;
    event->context = context;
    event->status = status;
    memcpy(&event->object, info, sizeof(HINTERNET));
    if (status == INTERNET_STATUS_HANDLE_CREATED) {
        // A callback may re-enter WinINet. The child must already be visible
        // and the shared handle table must not be locked across this call.
        DWORD_PTR actual = 0;
        DWORD size = sizeof(actual);
        if (!query(event->object, INTERNET_OPTION_CONTEXT_VALUE, &actual, &size) || size != sizeof(actual) ||
            actual != context)
            failed = 2;
    } else if (status != INTERNET_STATUS_HANDLE_CLOSING || event->object != handle) {
        failed = 3;
    }
}

static void CALLBACK first(HINTERNET h, DWORD_PTR ctx, DWORD status, LPVOID data, DWORD len) {
    record(1, h, ctx, status, data, len);
}
static void CALLBACK second(HINTERNET h, DWORD_PTR ctx, DWORD status, LPVOID data, DWORD len) {
    record(2, h, ctx, status, data, len);
}

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    BIND(InternetSetStatusCallbackA);
    BIND(InternetSetStatusCallbackW);
    BIND(InternetOpenA);
    BIND(InternetSetOptionA);
    BIND(InternetConnectA);
    BIND(HttpOpenRequestW);
    BIND(InternetCloseHandle);
    query = (void *)GetProcAddress(inet, "InternetQueryOptionA");
    __typeof__(&InternetSetStatusCallbackA) alias = (void *)GetProcAddress(inet, "InternetSetStatusCallback");
    CHECK(query && alias && alias == p_InternetSetStatusCallbackA);
    CHECK(p_InternetSetStatusCallbackW(NULL, first) == INTERNET_INVALID_STATUS_CALLBACK);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    HINTERNET session = p_InternetOpenA("callback-test", INTERNET_OPEN_TYPE_DIRECT, NULL, NULL, 0);
    CHECK(session && !alias(session, first));
    CHECK(p_InternetSetStatusCallbackW(session, second) == first);
    CHECK(p_InternetSetStatusCallbackA(session, first) == second);
    INTERNET_STATUS_CALLBACK previous = NULL;
    DWORD bytes = sizeof(previous);
    CHECK(query(session, INTERNET_OPTION_CALLBACK, &previous, &bytes));
    CHECK(previous == first && bytes == sizeof(previous));
    previous = second;
    CHECK(!p_InternetSetOptionA(session, INTERNET_OPTION_CALLBACK, &previous, sizeof(previous)));
    CHECK(GetLastError() == ERROR_INTERNET_OPTION_NOT_SETTABLE);
    HINTERNET silent =
        p_InternetConnectA(session, "test.invalid", 80, NULL, NULL, INTERNET_SERVICE_HTTP, 0, 0);
    CHECK(silent && p_InternetCloseHandle(silent));
    CHECK(!calls && !failed);
    const DWORD_PTR connection_context = 0x8888888812345678ULL;
    const DWORD_PTR request_context = 0x99999999abcdef01ULL;
    HINTERNET connection = p_InternetConnectA(session, "test.invalid", 80, NULL, NULL, INTERNET_SERVICE_HTTP,
                                              0, connection_context);
    CHECK(connection && calls == 1 && !failed);
    CHECK(events[0].callback == 1 && events[0].status == INTERNET_STATUS_HANDLE_CREATED);
    CHECK(events[0].handle == session && events[0].object == connection &&
          events[0].context == connection_context);
    CHECK(p_InternetSetStatusCallbackW(session, second) == first);
    HINTERNET request = p_HttpOpenRequestW(connection, L"GET", L"/", NULL, NULL, NULL, 0, request_context);
    CHECK(request && calls == 2 && !failed);
    CHECK(events[1].callback == 1 && events[1].status == INTERNET_STATUS_HANDLE_CREATED);
    CHECK(events[1].handle == connection && events[1].object == request &&
          events[1].context == request_context);
    CHECK(p_InternetSetStatusCallbackW(request, second) == first);
    CHECK(p_InternetCloseHandle(request) && calls == 3 && !failed);
    CHECK(events[2].callback == 2 && events[2].status == INTERNET_STATUS_HANDLE_CLOSING);
    CHECK(events[2].object == request && events[2].context == request_context);
    CHECK(alias(request, first) == INTERNET_INVALID_STATUS_CALLBACK &&
          GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(p_InternetCloseHandle(connection) && calls == 4 && !failed);
    CHECK(events[3].callback == 1 && events[3].object == connection &&
          events[3].context == connection_context);
    CHECK(events[3].status == INTERNET_STATUS_HANDLE_CLOSING);
    CHECK(alias(session, NULL) == second);
    CHECK(!alias(session, first));
    connection = p_InternetConnectA(session, "test.invalid", 80, NULL, NULL, INTERNET_SERVICE_HTTP, 0,
                                    connection_context);
    CHECK(connection && calls == 5 && !failed);
    request = p_HttpOpenRequestW(connection, L"GET", L"/", NULL, NULL, NULL, 0, request_context);
    CHECK(request && calls == 6 && !failed);
    CHECK(p_InternetCloseHandle(session) && calls == 8 && !failed);
    CHECK(events[6].status == INTERNET_STATUS_HANDLE_CLOSING && events[6].object == request);
    CHECK(events[7].status == INTERNET_STATUS_HANDLE_CLOSING && events[7].object == connection);
    CHECK(alias(request, NULL) == INTERNET_INVALID_STATUS_CALLBACK && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(alias(connection, NULL) == INTERNET_INVALID_STATUS_CALLBACK &&
          GetLastError() == ERROR_INVALID_HANDLE);
    puts("PASS wininet_callbacks");
    return 0;
}
