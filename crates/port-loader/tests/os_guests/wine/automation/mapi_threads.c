// Exercise the owner-thread MAPI notification window and direct dispatch.
// No session, transport, provider installation, or host resources.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mapix.h>
#include <mapiutil.h>

#define ENTRY(f, name, ordinal)                              \
    __typeof__(&f) p##f = (void *)GetProcAddress(dll, name); \
    CHECK(p##f && (uintptr_t)p##f == (uintptr_t)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

struct events {
    DWORD owner;
    LONG count;
    DWORD value[4];
};
static LONG WINAPI receive(LPVOID context, ULONG n, LPNOTIFICATION data) {
    struct events *events = context;
    if (n != 1 || !data || data->ulEventType != fnevExtended || data->info.ext.cb != 4)
        return E_INVALIDARG;
    if (events->count >= 4 || GetCurrentThreadId() != events->owner) {
        events->count = 100;
        return E_FAIL;
    }
    memcpy(&events->value[events->count], data->info.ext.pbEventParameters, 4);
    ++events->count;
    return S_OK;
}

static DWORD WINAPI worker(void *context) {
    IMAPIAdviseSink *wrapped = context;
    for (DWORD i = 0; i < 2; i++) {
        DWORD payload = 0x03020100 + i;
        NOTIFICATION data = {0};
        data.ulEventType = fnevExtended;
        data.info.ext.cb = 4;
        data.info.ext.pbEventParameters = (void *)&payload;
        HRESULT r = wrapped->lpVtbl->OnNotify(wrapped, 1, &data);
        memset(&payload, 0xdd, 4);
        if (r != S_OK)
            return 1;
    }
    return 0;
}

static int run(HMODULE dll) {
    ENTRY(MAPIInitialize, "MAPIInitialize@4", 21);
    ENTRY(MAPIUninitialize, "MAPIUninitialize@0", 23);
    ENTRY(HrAllocAdviseSink, "HrAllocAdviseSink@12", 36);
    ENTRY(HrThisThreadAdviseSink, "HrThisThreadAdviseSink@8", 42);
    ENTRY(HrDispatchNotifications, "HrDispatchNotifications@4", 239);
    CHECK(pHrDispatchNotifications(0) == (HRESULT)0x80040605);
    CHECK(pMAPIInitialize(NULL) == S_OK);
    CHECK(pHrDispatchNotifications(1) == E_INVALIDARG);
    struct events events = {0};
    events.owner = GetCurrentThreadId();
    IMAPIAdviseSink *sink = NULL, *wrapped = NULL;
    CHECK(pHrAllocAdviseSink(receive, &events, &sink) == S_OK && sink);
    CHECK(pHrThisThreadAdviseSink(sink, &wrapped) == S_OK && wrapped && wrapped != sink);
    CHECK(sink->lpVtbl->Release(sink) == 1);
    UINT wake = RegisterWindowMessageA(szMAPINotificationMsg);
    CHECK(wake);
    HANDLE thread = CreateThread(NULL, 0, worker, wrapped, 0, NULL);
    CHECK(thread);
    CHECK(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD result = 1;
    CHECK(GetExitCodeThread(thread, &result) && result == 0);
    CHECK(CloseHandle(thread));
    CHECK(events.count == 0);
    MSG msg;
    CHECK(PeekMessageW(&msg, NULL, wake, wake, PM_REMOVE));
    HWND window = msg.hwnd;
    CHECK(window && msg.message == wake);
    DispatchMessageW(&msg);
    CHECK(events.count == 1 && events.value[0] == 0x03020100);
    CHECK(PostThreadMessageW(events.owner, WM_APP + 53, 19, 0));
    PostQuitMessage(23);
    CHECK(pHrDispatchNotifications(0) == (HRESULT)0x80040113);
    CHECK(PeekMessageW(&msg, NULL, WM_QUIT, WM_QUIT, PM_REMOVE) && msg.wParam == 23);
    CHECK(pHrDispatchNotifications(0) == S_OK);
    CHECK(events.count == 2 && events.value[1] == 0x03020101);
    CHECK(PeekMessageW(&msg, NULL, WM_APP + 53, WM_APP + 53, PM_REMOVE) && msg.wParam == 19);
    CHECK(!PeekMessageW(&msg, NULL, wake, wake, PM_REMOVE));
    CHECK(wrapped->lpVtbl->Release(wrapped) == 0);
    CHECK(!IsWindow(window));
    pMAPIUninitialize();
    CHECK(pHrDispatchNotifications(0) == (HRESULT)0x80040605);
    return 0;
}

int main(void) {
    const WCHAR *names[] = {L"mapi32.dll", L"mapistub.dll"};
    for (unsigned i = 0; i < 2; i++) {
        HMODULE dll = LoadLibraryW(names[i]);
        CHECK(dll && !run(dll));
        CHECK(FreeLibrary(dll));
    }
    puts("PASS mapi_threads");
    return 0;
}
