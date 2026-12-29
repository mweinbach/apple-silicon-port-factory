// Exercise desktop queue dispatch and identity without a visible window.
#include "check.h"
#include <imm.h>

#define TEST_SEND (WM_APP + 0x123)
#define TEST_REPLY (WM_APP + 0x124)
static DWORD caller, receiver;
static HANDLE ready, pump, received;
static HWND remote;
static volatile LONG calls, errors, one_way;
static const ULONG_PTR cookie = 0x12345678abcdef11ULL;

static void CALLBACK finished(HWND hwnd, UINT msg, ULONG_PTR data, LRESULT result) {
    if (GetCurrentThreadId() != caller || data != cookie || !hwnd ||
        (msg == TEST_SEND ? result != 0x12345678abcdef00LL : msg != TEST_REPLY || result != -42))
        InterlockedIncrement(&errors);
    InterlockedIncrement(&calls);
}

static LRESULT CALLBACK wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == TEST_SEND || msg == TEST_REPLY) {
        if (GetCurrentThreadId() != (hwnd == remote ? receiver : caller) || wp != 23 || lp != -9)
            InterlockedIncrement(&errors);
        if (msg == TEST_REPLY) {
            if (!InSendMessage() || !ReplyMessage(-42))
                InterlockedIncrement(&errors);
            SetEvent(received);
        }
        return 0x12345678abcdef00LL;
    }
    if (msg == TEST_SEND + 2) {
        InterlockedIncrement(&one_way);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

static HWND make_window(void) {
    return CreateWindowExW(0, L"QueueCorpus", L"", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, GetModuleHandleW(NULL),
                           NULL);
}

static DWORD WINAPI worker(void *unused) {
    (void)unused;
    receiver = GetCurrentThreadId();
    remote = make_window();
    CHECK(remote && SetEvent(ready));
    CHECK(WaitForSingleObject(pump, 5000) == WAIT_OBJECT_0);
    MSG m;
    while (GetMessageW(&m, NULL, 0, 0) > 0)
        DispatchMessageW(&m);
    CHECK(DestroyWindow(remote));
    return 0;
}

int main(void) {
    caller = GetCurrentThreadId();
    WNDCLASSW wc = {
        .lpfnWndProc = wndproc, .hInstance = GetModuleHandleW(NULL), .lpszClassName = L"QueueCorpus"};
    CHECK(RegisterClassW(&wc));
    HWND window = make_window();
    CHECK(window);
    BOOL(WINAPI * modern_ime)(void) =
        (void *)GetProcAddress(LoadLibraryW(L"imm32.dll"), "ImmDisableLegacyIME");
    CHECK(modern_ime && modern_ime());
    HIMC ctx = ImmGetContext(window);
    CHECK(ctx && ImmReleaseContext(window, ctx));
    CHECK(SendMessageCallbackW(window, TEST_SEND, 23, -9, finished, cookie) && calls == 1 && !errors);
    CHECK(!SendMessageCallbackW(window, WM_SETTEXT, 0, (LPARAM)L"text", finished, cookie));
    CHECK(GetLastError() == ERROR_MESSAGE_SYNC_ONLY);
    CHECK(!SendMessageCallbackA((HWND)(LONG_PTR)0x50001234, TEST_SEND, 0, 0, finished, cookie));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(SendMessageCallbackW(window, TEST_SEND + 2, 0, 0, NULL, 1) && !one_way);
    MSG msg;
    PeekMessageW(&msg, NULL, 0, 0, PM_NOREMOVE);
    CHECK(one_way == 1 && calls == 1);

    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    LONG(WINAPI * model)(HANDLE, DWORD *) = (void *)GetProcAddress(kernel, "AppPolicyGetWindowingModel");
    DWORD policy = 0;
    CHECK(model && !model((HANDLE)(LONG_PTR)-4, &policy) && policy == 2);
    CHECK(model(NULL, &policy) == ERROR_INVALID_PARAMETER);
    CHECK(model((HANDLE)(LONG_PTR)-4, NULL) == ERROR_INVALID_PARAMETER);
    void(WINAPI * family)(UINT64 *, DWORD *, DWORD *) =
        (void *)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "RtlGetDeviceFamilyInfoEnum");
    UINT64 version = 0;
    DWORD device = 0, form = 0;
    CHECK(family);
    family(&version, &device, &form);
    CHECK((version >> 48) == 10 && device == 3 && form == 3);
    family(NULL, NULL, NULL);
    ATOM a = GlobalAddAtomW(L"DesktopCorpusAtom");
    CHECK(a >= 0xc000 && GlobalFindAtomA("desktopCORPUSatom") == a);
    CHECK(GlobalAddAtomA("DESKTOPCORPUSATOM") == a);
    CHECK(!GlobalDeleteAtom(a) && GlobalFindAtomW(L"DesktopCorpusAtom") == a);
    CHECK(!GlobalDeleteAtom(a) && !GlobalFindAtomA("DesktopCorpusAtom"));
    CHECK(GlobalFindAtomW(L"#42") == 42 && GlobalFindAtomA(MAKEINTATOM(7)) == 7);
    int(WINAPI * schedule)(HWND) =
        (void *)GetProcAddress(GetModuleHandleW(L"user32.dll"), MAKEINTRESOURCEA(2582));
    CHECK(schedule && schedule(window) == 2 && schedule(NULL) == 0);
    HWND desktop = CreateWindowExW(0, wc.lpszClassName, L"", WS_OVERLAPPEDWINDOW, 0, 0, 80, 40, NULL, NULL,
                                   wc.hInstance, NULL);
    CHECK(desktop && !IsIconic(desktop));
    HWND parent = CreateWindowExW(0, wc.lpszClassName, L"", WS_OVERLAPPEDWINDOW, 40, 20, 200, 150, NULL, NULL,
                                  wc.hInstance, NULL);
    HWND child =
        CreateWindowExW(0, wc.lpszClassName, L"", WS_CHILD, 9, 10, 14, 15, desktop, NULL, wc.hInstance, NULL);
    CHECK(parent && child);
    RECT before, after;
    CHECK(GetWindowRect(child, &before));
    CHECK(SetParent(child, parent) == desktop && IsChild(parent, child) && !IsChild(desktop, child));
    CHECK(GetParent(child) == parent && GetAncestor(child, GA_ROOT) == parent);
    CHECK(GetWindowRect(child, &after) && !memcmp(&before, &after, sizeof(RECT)));
    CHECK(!SetParent(parent, child) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!SetParent(child, child) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(SetParent(child, HWND_MESSAGE) == parent && GetAncestor(child, GA_PARENT) == HWND_MESSAGE);
    CHECK(SetParent(child, desktop) == HWND_MESSAGE && (GetWindowLongW(child, GWL_STYLE) & WS_CHILD));
    CHECK(GetWindowRect(child, &after) && !memcmp(&before, &after, sizeof(RECT)));
    CHECK(DestroyWindow(child) && DestroyWindow(parent));
    CHECK(CloseWindow(desktop) && IsIconic(desktop) && IsWindow(desktop));
    CHECK(DestroyWindow(desktop));

    ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    pump = CreateEventW(NULL, TRUE, FALSE, NULL);
    received = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ready && pump && received);
    HANDLE thread = CreateThread(NULL, 0, worker, NULL, 0, NULL);
    CHECK(thread && WaitForSingleObject(ready, 5000) == WAIT_OBJECT_0);
    CHECK(schedule(remote) == 1);
    CHECK(SendMessageCallbackA(remote, TEST_REPLY, 23, -9, finished, cookie));
    CHECK(calls == 1 && SetEvent(pump));
    CHECK(WaitForSingleObject(received, 5000) == WAIT_OBJECT_0);
    CHECK(calls == 1);
    PeekMessageW(&msg, NULL, 0, 0, PM_NOREMOVE);
    CHECK(calls == 2 && !errors);
    CHECK(PostThreadMessageW(receiver, WM_QUIT, 0, 0));
    CHECK(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD code;
    CHECK(GetExitCodeThread(thread, &code) && code == 0);
    CHECK(CloseHandle(thread) && CloseHandle(ready) && CloseHandle(pump) && CloseHandle(received));
    CHECK(DestroyWindow(window) && UnregisterClassW(wc.lpszClassName, wc.hInstance));
    puts("PASS desktop_messages");
    return 0;
}
