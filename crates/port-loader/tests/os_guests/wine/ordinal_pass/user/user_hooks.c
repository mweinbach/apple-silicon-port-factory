// Wine's private USER32 hook table and menu measurement.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *register_fn)(const ULONG_PTR *, ULONG_PTR *);
typedef void (WINAPI *unregister_fn)(void);
typedef LRESULT (WINAPI *dlg_fn)(HWND,UINT,WPARAM,LPARAM,BOOL);
typedef LRESULT (WINAPI *default_fn)(HWND,UINT,WPARAM,LPARAM);
typedef DWORD (WINAPI *calc_fn)(HWND,DWORD,DWORD,DWORD,RECT *);
#define GET(n,t) ((t)(void *)GetProcAddress(u, n))
static int calls;

static LRESULT WINAPI dialog(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp, BOOL wide) {
    ++calls;
    return !hwnd && msg == WM_USER + 20 && wp == 51 && lp == -4 ? 100 + !!wide : 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll");
    CHECK(u);
    register_fn install = GET("RegisterUserApiHook",register_fn);
    unregister_fn uninstall = GET("UnregisterUserApiHook",unregister_fn);
    default_fn def_w = GET("DefDlgProcW",default_fn);
    default_fn def_a = GET("DefDlgProcA",default_fn);
    calc_fn calc = GET("CalcMenuBar",calc_fn);
    CHECK(install && uninstall && def_w && def_a && calc);
    ULONG_PTR slots[4] = { (ULONG_PTR)dialog, 0, 0, 0 };
    ULONG_PTR old[4] = {123, 456, 789, 1000};
    CHECK(!install(NULL, old) && old[0] == 123 && old[3] == 1000);
    CHECK(install(slots, old) && old[0] && old[1] && old[2] && old[3]);
    memset(slots, 0, sizeof(slots));
    CHECK(def_w(NULL, WM_USER + 20, 51, -4) == 101);
    CHECK(def_a(NULL, WM_USER + 20, 51, -4) == 100);
    CHECK(((dlg_fn)(void *)old[0])(NULL, WM_USER + 20, 51, -4, TRUE) == 0);
    CHECK(calls == 2);
    uninstall();
    CHECK(def_w(NULL, WM_USER + 20, 51, -4) == 0 && calls == 2);
    HWND h = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 150, 80, NULL, NULL, NULL, NULL);
    HMENU menu = CreateMenu();
    CHECK(h && menu);
    CHECK(AppendMenuW(menu, MF_STRING, 101, L"&File"));
    CHECK(AppendMenuW(menu, MF_STRING, 102, L"&View"));
    CHECK(SetMenu(h, menu));
    RECT area = { 123, 123, 123, 123 };
    CHECK(!calc(h, 20, 15, 5, &area) && area.bottom == 123 && area.left == 123);
    DWORD height = calc(h, 20, 300, 5, &area);
    CHECK(height > 0 && area.left == 20 && area.right == 300 && area.top == 5);
    CHECK(area.bottom == (LONG)height + 5);
    CHECK(calc(h, 20, 30, 5, &area) > height);
    CHECK(SetMenu(h, NULL) && DestroyMenu(menu) && DestroyWindow(h));
    puts("PASS user_hooks");
    return 0;
}
