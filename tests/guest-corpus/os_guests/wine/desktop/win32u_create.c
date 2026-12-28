// Standalone x64 guest. Verify slot 17 through the translated guest stack
// window and preserve Win64 pointers above 32 bits during WM_NCCREATE.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)
typedef struct {
    USHORT length, capacity;
    WCHAR *data;
} DESC;
_Static_assert(sizeof(DESC) == 16, "Win64 counted names");

static LRESULT(WINAPI *defproc)(HWND, UINT, WPARAM, LPARAM);
static unsigned seen;
static const HINSTANCE client = (HINSTANCE)(ULONG_PTR)0x123499990000ull;
static void *const params = (void *)(ULONG_PTR)0x1A2B3C4D5E6Full;

static LRESULT CALLBACK window_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NCCREATE || msg == WM_CREATE) {
        const CREATESTRUCTW *cs = (const CREATESTRUCTW *)lp;
        if (cs->lpCreateParams == params && cs->hInstance == client && cs->cx == 91 && cs->cy == 30 &&
            !wcscmp(cs->lpszName, L"ABCD") && !wcscmp(cs->lpszClass, L"NtCountedProbe")) {
            seen |= msg == WM_NCCREATE ? 1 : 2;
        }
    }
    return defproc(hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE nt = LoadLibraryW(L"win32u.dll"), u = LoadLibraryW(L"user32.dll");
    CHECK(nt && u);
    BIND(nt, ATOM, NtUserRegisterClassExWOW, const WNDCLASSEXW *, const DESC *, const DESC *, void *, DWORD,
         DWORD, DWORD *);
    BIND(nt, BOOL, NtUserUnregisterClass, const DESC *, HINSTANCE, void **);
    BIND(nt, HWND, NtUserCreateWindowEx, DWORD, const DESC *, const DESC *, const DESC *, DWORD, INT, INT,
         INT, INT, HWND, HMENU, HINSTANCE, void *, DWORD, HINSTANCE, LPCWSTR, BOOL);
    BIND(nt, INT, NtUserInternalGetWindowText, HWND, LPWSTR, INT);
    BIND(nt, BOOL, NtUserDestroyWindow, HWND);
    BIND(u, LONG_PTR, GetWindowLongPtrW, HWND, INT);
    defproc = (void *)GetProcAddress(u, "DefWindowProcW");
    CHECK(defproc);
    HINSTANCE instance = GetModuleHandleW(NULL);
    WCHAR cls[] = L"NtCountedProbe!", title[] = L"ABCD!";
    DESC name = {28, 28, cls}, text = {8, 8, title};
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = window_proc;
    wc.hInstance = instance;
    wc.lpszClassName = cls;
    ATOM atom = NtUserRegisterClassExWOW(&wc, &name, NULL, NULL, 0, 0, NULL);
    CHECK(atom);
#define CREATE(a)                                                                                           \
    NtUserCreateWindowEx(0, &name, NULL, &text, 0, -7, 11, 91, 30, HWND_MESSAGE, NULL, instance, params, 0, \
                         client, cls, (a))
    CHECK(!CREATE(2));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED && !seen);
    HWND h = CREATE(0);
    CHECK(h && seen == 3);
    CHECK((HINSTANCE)GetWindowLongPtrW(h, GWLP_HINSTANCE) == client);
    WCHAR out[6] = {0, 0, 0, 0, 0, 0x7777};
    title[0] = L'X';
    CHECK(NtUserInternalGetWindowText(h, out, 6) == 4);
    CHECK(!wcscmp(out, L"ABCD") && out[5] == 0x7777);
    CHECK(NtUserDestroyWindow(h));
    CHECK(NtUserUnregisterClass(&name, instance, NULL));
    puts("win32u_create ok");
    puts("PASS win32u_create");
    return 0;
}
