// Real USER timer, system switcher window, ANSI alias and bounded UTF-16.
#undef _WIN32_WINNT
#include "check.h"

typedef int (WINAPI *timed_a)(HWND, LPCSTR, LPCSTR, UINT, WORD, DWORD);
typedef int (WINAPI *timed_w)(HWND, LPCWSTR, LPCWSTR, UINT, WORD, DWORD);
typedef BOOL (WINAPI *info_a)(HWND, int, PALTTABINFO, LPSTR, UINT);
typedef BOOL (WINAPI *info_w)(HWND, int, PALTTABINFO, LPWSTR, UINT);
#define GET(n,t) ((t)(void *)GetProcAddress(u, n))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll");
    CHECK(u);
    timed_a boxA = GET("MessageBoxTimeoutA", timed_a);
    timed_w boxW = GET("MessageBoxTimeoutW", timed_w);
    info_a info = GET("GetAltTabInfo", info_a);
    info_w wide = GET("GetAltTabInfoW", info_w);
    CHECK(info && GET("GetAltTabInfoA",info_a) && wide && boxA && boxW);
    HWND one = CreateWindowExW(0, L"Static", L"First", WS_POPUP | WS_VISIBLE, 0, 0, 30, 30, NULL, NULL, NULL, NULL);
    HWND two = CreateWindowExW(0, L"Static", L"Second", WS_POPUP | WS_VISIBLE, 50, 30, 30, 30, NULL, NULL, NULL, NULL);
    CHECK(one && two);
    CHECK(!boxW(one,L"",L"",7,0,10));
    CHECK(GetLastError() == ERROR_INVALID_FLAGS);
    DWORD start = GetTickCount();
    CHECK(boxA(one,"Timer","Title",MB_YESNO | MB_DEFBUTTON2,0,35) == 32000);
    CHECK(GetTickCount()-start >= 30 && IsWindowEnabled(one));
    CHECK(boxW(one,L"Timed",L"Note",MB_OK | MB_ICONINFORMATION,0,15) == 32000);
    ALTTABINFO state = {0};
    state.cbSize = sizeof(state);
    CHECK(!info(one,-1,&state,NULL,0));
    DefWindowProcW(one, WM_SYSKEYDOWN, VK_TAB, (1L << 29) | 1);
    HWND popup = FindWindowW(L"#32771",NULL);
    CHECK(popup);
    char name[5] = {1,2,3,4,5};
    CHECK(info(popup,-1,&state,name,4));
    CHECK(name[0]==1 && state.cItems==2 && state.cRows==1 && state.cColumns==2);
    int selected = state.iColFocus;
    CHECK(selected >= 0 && selected < 2);
    CHECK(info(popup,selected,&state,name,4));
    CHECK(name[0]=='S' && name[1]=='e' && name[2]=='c' && name[3]==0 && name[4]==5);
    WCHAR label[3] = {1,2,3};
    CHECK(wide(popup,selected,&state,label,2));
    CHECK(label[0]=='S' && label[1]==0 && label[2]==3);
    CHECK(!wide(popup,2,&state,label,2));
    CHECK(GetLastError()==ERROR_INVALID_PARAMETER);
    DefWindowProcW(one,WM_SYSKEYUP,VK_MENU,0);
    CHECK(!IsWindow(popup));
    CHECK(DestroyWindow(two) && DestroyWindow(one));
    puts("PASS user_dialog_switch");
    return 0;
}
