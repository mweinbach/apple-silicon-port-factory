// Windows 11 26100 CTabSwitch without an active animation theme.
#include <windows.h>
#include <stdio.h>

#define CHECK(x) do { if (!(x)) { printf("FAIL: line %d: %s (last error %lu)\n", __LINE__, #x, GetLastError()); return 1; } } while (0)
#define BAD_STATE ((HRESULT)0x8007139f)
#define FORCE_NOTIFY 0x00400000u
#define STICKY 0x40000000u
typedef HRESULT (WINAPI *request_fn)(int);
typedef HRESULT (WINAPI *begin_fn)(int, const GUID *, GUID *);
typedef HRESULT (WINAPI *time_fn)(const GUID *, DWORD, LONGLONG *);
typedef HRESULT (WINAPI *set_fn)(HWND,DWORD);
#define EXTENDED HWND,DWORD,const RECT*,const RECT*,const RECT*,const RECT*,const RECT*
typedef HRESULT (WINAPI *set_ex_fn)(EXTENDED);
typedef BOOL (WINAPI *sys_fn)(EXTENDED);

int main(void) {
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(dwm && w32u);
    begin_fn begin = (begin_fn)GetProcAddress(dwm, MAKEINTRESOURCEA(148));
    request_fn end = (request_fn)GetProcAddress(dwm, MAKEINTRESOURCEA(140));
    time_fn query = (time_fn)GetProcAddress(dwm, MAKEINTRESOURCEA(153));
    set_fn set = (set_fn)GetProcAddress(dwm, MAKEINTRESOURCEA(139));
    set_ex_fn ex = (set_ex_fn)GetProcAddress(dwm, MAKEINTRESOURCEA(141));
    sys_fn sys = (sys_fn)GetProcAddress(w32u, "NtUserSetWindowCompositionTransition");
    CHECK(begin && end && query && set && ex && sys);
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"tab564";
    CHECK(RegisterClassW(&wc));
    HWND w = CreateWindowExW(0,wc.lpszClassName,L"",WS_POPUP,10,10,80,80,NULL,NULL,wc.hInstance,NULL);
    HWND child = CreateWindowExW(0,wc.lpszClassName,L"",WS_CHILD,0,0,2,2,w,NULL,wc.hInstance,NULL);
    CHECK(w && child);
    const RECT *bad = (const RECT *)(ULONG_PTR)1;
    RECT rect = {1,2,70,80};
    BYTE raw[17];
    memcpy(raw+1, &rect, sizeof(rect));
    const RECT *odd = (const RECT *)(raw+1);
    GUID id;
    LONGLONG t = -1;
    MSG msg;

    // Each route must add a real component. With duration zero the clock
    // finishes inline. An abandoned clock would expose a cancellation QPC.
    for (int i=0; i<3; ++i) {
        CHECK(begin(93,NULL,&id)==S_OK);
        SetLastError(0x564);
        if (i==0) CHECK(set(w,2|FORCE_NOTIFY)==S_OK);
        if (i==1) CHECK(ex(w,3|FORCE_NOTIFY,odd,odd,odd,odd,odd)==S_OK);
        if (i==2) CHECK(sys(w,2|FORCE_NOTIFY,NULL,NULL,NULL,NULL,odd));
        CHECK(GetLastError()==0x564);
        CHECK(end(93)==S_OK);
        CHECK(query(&id,0,&t)==BAD_STATE && t==-1);
        CHECK(query(&id,1,&t)==BAD_STATE && t==-1);
        CHECK(PeekMessageW(&msg,w,0x32a,0x32a,PM_REMOVE));
        CHECK(msg.message==0x32a && msg.wParam==93 && msg.lParam==3);
        CHECK(!PeekMessageW(&msg,w,0x32a,0x32a,PM_REMOVE));
    }
    CHECK(!sys(NULL,2,NULL,bad,NULL,NULL,NULL) && GetLastError()==1400);
    CHECK(!sys(child,2,NULL,bad,NULL,NULL,NULL) && GetLastError()==87);
    CHECK(ex(child,2,bad,NULL,NULL,bad,NULL)==E_INVALIDARG && GetLastError()==87);
    CHECK(ex(child,2,bad,NULL,NULL,NULL,NULL)==HRESULT_FROM_WIN32(998) && GetLastError()==998);
    CHECK(set(child,3)==HRESULT_FROM_WIN32(6) && GetLastError()==6);
    CHECK(set(w,2)==S_OK);
    CHECK(begin(93,NULL,&id)==S_OK); // clears the pre-existing target
    CHECK(end(93)==S_OK && query(&id,1,&t)==S_OK && t>0);
    CHECK(begin(93,NULL,&id)==S_OK);
    CHECK(set(w,2)==S_OK);
    CHECK(begin(93,NULL,&id)==S_OK); // duplicate begin clears too
    CHECK(end(93)==S_OK && query(&id,1,&t)==BAD_STATE);
    CHECK(end(93)==S_OK && query(&id,1,&t)==S_OK);
    CHECK(set(w,STICKY|3)==S_OK);
    for (int n=0; n<2; ++n) {
        CHECK(begin(93,NULL,&id)==S_OK && end(93)==S_OK);
        CHECK(query(&id,1,&t)==BAD_STATE && query(&id,0,&t)==BAD_STATE);
        CHECK(!PeekMessageW(&msg,w,0x32a,0x32a,PM_REMOVE)); // band 1
    }
    CHECK(begin(93,NULL,&id)==S_OK);
    CHECK(set(w,0xfff)==S_OK);
    CHECK(end(93)==S_OK && query(&id,1,&t)==S_OK);
    CHECK(begin(93,NULL,&id)==S_OK && set(w,2)==S_OK);
    CHECK(ex(w,3,odd,odd,odd,odd,bad)==HRESULT_FROM_WIN32(998));
    CHECK(end(93)==S_OK && query(&id,1,&t)==BAD_STATE); // failed edit preserved target
    CHECK(begin(93,NULL,&id)==S_OK && set(w,2)==S_OK);
    CHECK(DestroyWindow(w));
    CHECK(end(93)==S_OK && query(&id,1,&t)==S_OK);
    CHECK(set(w,2)==HRESULT_FROM_WIN32(1400));
    CHECK(UnregisterClassW(wc.lpszClassName,wc.hInstance));
    puts("PASS zero_tab564");
    return 0;
}
