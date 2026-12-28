// USER32 parent links, asynchronous replies, and local MS_WINHELP packets.
#undef _WIN32_WINNT
#include "check.h"

typedef HWND (WINAPI *parent_fn)(HWND, HWND);
typedef BOOL (WINAPI *close_fn)(HWND);
typedef BOOL (WINAPI *send_fn)(HWND, UINT, WPARAM, LPARAM, SENDASYNCPROC, ULONG_PTR);
typedef BOOL (WINAPI *help_w_fn)(HWND, LPCWSTR, UINT, ULONG_PTR);
typedef BOOL (WINAPI *help_a_fn)(HWND, LPCSTR, UINT, ULONG_PTR);
typedef BOOL (WINAPI *queue_fn)(int);
typedef DWORD (WINAPI *idle_fn)(HANDLE,DWORD);
#define GET(n,t) ((t)(void *)GetProcAddress(u, n))

static HWND received;
static UINT received_msg;
static ULONG_PTR received_data;
static LRESULT received_value;
static int calls, packets;

static void CALLBACK callback(HWND h, UINT msg, ULONG_PTR data, LRESULT value) {
    ++calls;
    received = h;
    received_msg = msg;
    received_data = data;
    received_value = value;
}

static LRESULT CALLBACK viewer(HWND h, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_USER + 1) return lp - (LRESULT)wp;
    if (msg == WM_COPYDATA) {
        const COPYDATASTRUCT *cd = (const COPYDATASTRUCT *)lp;
        if (!cd || cd->dwData != 0x0a1de505 || cd->cbData != 16 + 6 + 4) return 0;
        const BYTE *p = (const BYTE *)cd->lpData;
        if (!p || p[0] != cd->cbData || p[2] != 1 || p[3] != 1 || p[12] != 16 || p[14] != 22) return 0;
        if (memcmp(p + 16, "a.hlp", 6) || memcmp(p + 22, "key", 4)) return 0;
        ++packets;
        return TRUE;
    }
    return DefWindowProcW(h, msg, wp, lp);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll");
    HMODULE sys = LoadLibraryW(L"win32u.dll");
    CHECK(u && sys);
    parent_fn parent = GET("SetParent", parent_fn);
    parent_fn native_parent = (parent_fn)(void *)GetProcAddress(sys, "NtUserSetParent");
    close_fn minimize = GET("CloseWindow", close_fn);
    send_fn send_a = GET("SendMessageCallbackA", send_fn);
    send_fn send_w = GET("SendMessageCallbackW", send_fn);
    help_w_fn help_w = GET("WinHelpW", help_w_fn);
    help_a_fn help_a = GET("WinHelpA", help_a_fn);
    queue_fn queue = GET("SetMessageQueue", queue_fn);
    idle_fn idle = GET("WaitForInputIdle", idle_fn);
    CHECK(parent && native_parent && minimize && send_a && send_w && help_w && help_a && queue && idle);
    CHECK(idle(NULL, 0) == WAIT_FAILED && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(queue(0));
    CHECK(help_a(NULL, NULL, HELP_QUIT, 0));
    WNDCLASSW cls = {0};
    cls.lpfnWndProc = viewer;
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpszClassName = L"MS_WINHELP";
    CHECK(RegisterClassW(&cls));
    HWND a = CreateWindowExW(0, L"MS_WINHELP", NULL, WS_POPUP, 0, 0, 150, 80, NULL, NULL, cls.hInstance, NULL);
    HWND b = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 100, 100, NULL, NULL, NULL, NULL);
    CHECK(a && b);
    HWND c = CreateWindowExW(0, L"STATIC", NULL, WS_CHILD, 1, 2, 20, 20, a, (HMENU)1, NULL, NULL);
    CHECK(c && GetParent(c) == a);
    CHECK(!parent(a, c) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(parent(c, b) == a && GetParent(c) == b && !IsChild(a, c) && IsChild(b, c));
    CHECK(native_parent(c, a) == b && GetParent(c) == a);
    CHECK(!minimize(c) && !IsIconic(c));
    CHECK(!send_w(a, WM_SETTEXT, 0, (LPARAM)L"wrong", callback, 0));
    CHECK(GetLastError() == ERROR_MESSAGE_SYNC_ONLY && !calls);
    CHECK(send_w(a, WM_USER + 1, 314, 9, callback, 0xfedcba9876543210ULL));
    CHECK(calls == 1 && received == a && received_msg == WM_USER + 1);
    CHECK(received_value == -305 && received_data == 0xfedcba9876543210ULL);
    CHECK(send_a(a, WM_USER + 1, 1, 2, NULL, 3) && calls == 1);
    CHECK(help_a(a, "a.hlp", HELP_KEY, (ULONG_PTR)"key"));
    CHECK(help_w(b, L"a.hlp", HELP_KEY, (ULONG_PTR)L"key"));
    CHECK(packets == 2);
    CHECK(DestroyWindow(a) && !IsWindow(c));
    CHECK(DestroyWindow(b) && !minimize(b));
    CHECK(UnregisterClassW(cls.lpszClassName, cls.hInstance));
    puts("PASS user_messages");
    return 0;
}
