// Wine winuser.rh legacy messages, Win64 DROPSTRUCT + process/thread opt-ins.
#undef _WIN32_WINNT
#include "check.h"
typedef BOOL (WINAPI *RegisterThread)(BOOL);
typedef BOOL (WINAPI *RegisterWindow)(HWND, BOOL);
typedef BOOL (WINAPI *Group)(HWND,DWORD,const HANDLE *);
typedef DWORD (WINAPI *Drag)(HWND,HWND,UINT,ULONG_PTR,HCURSOR);
typedef struct {
    HWND source, sink;
    DWORD format;
    ULONG_PTR data;
    POINT point;
    DWORD control;
} DropInfo;
_Static_assert(sizeof(DropInfo) == 48, "Win64 DROPSTRUCT");
static UINT seen;

static LRESULT CALLBACK sink(HWND h, UINT m, WPARAM wp, LPARAM lp) {
    if (m < 0x22a || m > 0x22f) return DefWindowProcW(h, m, wp, lp);
    DropInfo *v = (DropInfo *)lp;
    if (!v || v->source != h || v->sink != h || v->format != 0x8002 ||
        v->data != 0x1234567887654321ull || v->point.x != 7 || v->point.y != 5) return 0;
    if (m == 0x22b && !wp) { v->control = 99; seen |= 1; return 1; }
    if (m == 0x22d && wp) seen |= 2;
    if (m == 0x22e && wp) seen |= 4;
    if (m == 0x22f) seen |= 8;
    if (m == 0x22a && wp == (WPARAM)h && !GetCapture() && v->control == 99) {
        seen |= 16;
        return 0xdeadc0deu;
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"win32u.dll"), u = LoadLibraryW(L"user32.dll");
    CHECK(nt && u);
    RegisterThread thread = (RegisterThread)(void *)GetProcAddress(nt, "NtUserRegisterTouchPadCapable");
    RegisterWindow window = (RegisterWindow)(void *)GetProcAddress(nt, "NtUserRegisterPrecisionTouchpadWindow");
    Group group = (Group)(void *)GetProcAddress(nt, "NtUserSetAdditionalForegroundBoostProcesses");
    Drag drag = (Drag)(void *)GetProcAddress(nt, "NtUserDragObject");
    CHECK(thread && window && group && drag);
    CHECK(!GetProcAddress(u, "NtUserDragObject") && !GetProcAddress(nt, "DragObject"));
    CHECK(!thread(FALSE) && thread(TRUE) && thread(TRUE));
    CHECK(thread(FALSE) && thread(FALSE) && !thread(FALSE));
    WNDCLASSW c = {0};
    c.lpfnWndProc = sink;
    c.lpszClassName = L"Win32uLegacyDropClass";
    c.hInstance = GetModuleHandleW(NULL);
    CHECK(RegisterClassW(&c));
    HWND h = CreateWindowExW(0,c.lpszClassName,NULL,WS_POPUP,22,17,100,50,NULL,NULL,c.hInstance,NULL);
    CHECK(h && window(h,TRUE) && window(h,FALSE) && window(h,FALSE));
    BYTE raw[17];
    HANDLE p = GetCurrentProcess(), bad = NULL;
    memcpy(raw+1,&p,8);
    memcpy(raw+9,&bad,8);
    CHECK(group(h,1,(HANDLE *)(raw+1)));
    CHECK(!group(h,2,(HANDLE *)(raw+1)) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!group(h,0,(HANDLE *)(raw+1)) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(group(h,0,NULL));
    CHECK(PostMessageW(h,WM_MOUSEMOVE,MK_LBUTTON,MAKELPARAM(7,5)));
    CHECK(PostMessageW(h,WM_LBUTTONUP,0,MAKELPARAM(7,5)));
    CHECK(drag(h,h,0x8002,0x1234567887654321ull,NULL) == 0xdeadc0deu);
    CHECK(seen == 31 && !GetCapture());
    CHECK(PostMessageW(h,WM_LBUTTONUP,0,MAKELPARAM(250,250)));
    CHECK(!drag(h,h,0,0,NULL) && !GetCapture());
    CHECK(DestroyWindow(h));
    CHECK(!window(h,TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!group(h,0,NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!drag(h,h,0,0,NULL));
    CHECK(UnregisterClassW(c.lpszClassName,c.hInstance));
    puts("PASS win32u_interactive");
    return 0;
}
