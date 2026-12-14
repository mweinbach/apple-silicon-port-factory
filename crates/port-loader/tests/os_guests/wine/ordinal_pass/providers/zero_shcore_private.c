// Ordinal ABI and behavior from x64 SHCore 10.0.26100.863.
#undef _WIN32_WINNT
#include "check.h"

#define ORD(n) ((void *)GetProcAddress(core, MAKEINTRESOURCEA(n)))
typedef LRESULT (CALLBACK *Sub)(HWND,UINT,WPARAM,LPARAM,UINT_PTR,DWORD_PTR);
typedef HRESULT (WINAPI *Scale)(HWND,UINT *);
typedef void (WINAPI *RectScales)(int,int,const RECT *,RECT *);
typedef BOOLEAN (WINAPI *Notify)(void);
typedef struct { void *pidl; BOOL recursive; } Watch;
static WNDPROC next;
static int deliveries;
static LRESULT CALLBACK original(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_APP) return 42;
    if (msg == WM_APP+1 && l == 8) { deliveries++; return 0; }
    return DefWindowProcW(hwnd,msg,w,l);
}
static LRESULT CALLBACK hook(HWND hwnd, UINT msg, WPARAM w, LPARAM l, UINT_PTR id, DWORD_PTR data) {
    LRESULT result = next(hwnd,msg,w,l);
    return msg == WM_APP ? result + id + data : result;
}

int main(void) {
    HMODULE core = LoadLibraryW(L"shcore.dll");
    CHECK(core && !GetProcAddress(core, "SHGlobalCounterSetValue"));
    LONG (WINAPI *get)(UINT) = ORD(130);
    LONG (WINAPI *increment)(UINT) = ORD(131);
    void (WINAPI *set)(UINT,LONG) = ORD(133);
    DWORD (WINAPI *wait)(HANDLE,DWORD,DWORD) = ORD(161);
    CHECK(get && increment && set && wait);
    LONG old = get(4);
    set(4,-41);
    CHECK(get(4) == -41 && increment(4) == -40);
    set(4,old);
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev && wait(ev,0,QS_POSTMESSAGE) == WAIT_TIMEOUT);
    CHECK(SetEvent(ev) && wait(ev,200,QS_SENDMESSAGE) == WAIT_OBJECT_0);
    CHECK(CloseHandle(ev) && wait(NULL,0,0) == WAIT_FAILED);

    WNDCLASSW cls = {0};
    cls.lpfnWndProc = original;
    cls.lpszClassName = L"PrivateScaleTest";
    cls.hInstance = GetModuleHandleW(NULL);
    CHECK(RegisterClassW(&cls));
    HWND hwnd = CreateWindowExW(0,cls.lpszClassName,L"",WS_POPUP,20,30,80,80,NULL,NULL,cls.hInstance,NULL);
    CHECK(hwnd);
    BOOLEAN (WINAPI *install)(HWND,Sub,UINT_PTR,DWORD_PTR) = ORD(230);
    BOOLEAN (WINAPI *lookup)(HWND,Sub,UINT_PTR,DWORD_PTR *) = ORD(231);
    BOOLEAN (WINAPI *remove_hook)(HWND,Sub,UINT_PTR) = ORD(232);
    next = ORD(233);
    CHECK(install && lookup && remove_hook && next);
    CHECK(!install(NULL,hook,1,0) && install(hwnd,hook,5,9));
    CHECK(SendMessageW(hwnd,WM_APP,0,0) == 56);
    DWORD_PTR data = 0;
    CHECK(install(hwnd,hook,5,21) && lookup(hwnd,hook,5,&data) && data == 21);
    CHECK(SendMessageW(hwnd,WM_APP,0,0) == 68 && remove_hook(hwnd,hook,5));
    CHECK(!lookup(hwnd,hook,5,&data) && !data && SendMessageW(hwnd,WM_APP,0,0) == 42);

    UINT (WINAPI *dpi)(int) = ORD(220);
    int (WINAPI *device)(int) = (void *)GetProcAddress(core, "GetScaleFactorForDevice");
    int (WINAPI *pixels)(int,float) = ORD(222);
    void (WINAPI *relative)(int,const RECT *,float *) = ORD(223);
    void (WINAPI *mapped)(int,HWND,const float *,RECT *) = ORD(224);
    HRESULT (WINAPI *proposed)(HWND,UINT,UINT *) = ORD(229);
    HRESULT (WINAPI *map_window)(HWND,const float *,RECT *) = ORD(241);
    void (WINAPI *from_scale)(UINT,const RECT *,float *) = ORD(242);
    Scale scale = ORD(244), factor = ORD(247), system = ORD(248);
    RectScales physical = ORD(260), inverse = ORD(261);
    CHECK(dpi && device && pixels && relative && mapped && proposed && map_window && from_scale);
    CHECK(scale && factor && system && physical && inverse && dpi(0) > 0);
    int pct = device(0);
    CHECK(pct > 0 && pixels(0,-13.75f) == (int)(pct * -13.75f / 100.f));
    UINT value, base;
    CHECK(scale(hwnd,NULL) == E_POINTER && system(hwnd,&base) == S_OK && base > 0);
    CHECK(factor(hwnd,&value) == S_OK && value == 100);
    CHECK(SetPropW(hwnd,L"WindowOverrideScaleFactor",(HANDLE)125));
    CHECK(factor(hwnd,&value) == S_OK && value == 125);
    CHECK(scale(hwnd,&value) == S_OK && value == base*125/100);
    CHECK(proposed(hwnd,160,&value) == S_OK && value == 200);
    CHECK(SetPropW(hwnd,L"WindowLegacyScaleFactor",(HANDLE)1));
    CHECK(proposed(hwnd,160,&value) == S_OK && value == 175);
    CHECK(RemovePropW(hwnd,L"WindowLegacyScaleFactor") && RemovePropW(hwnd,L"WindowOverrideScaleFactor"));
    RECT src = {-10,20,30,100}, dst = {0};
    float r[4];
    relative(0,&src,r);
    CHECK(r[0] == -10.f/(pct/100.f) && r[2] == 40.f/(pct/100.f));
    from_scale(200,&src,r);
    CHECK(r[0]==-5 && r[1]==10 && r[2]==20 && r[3]==40);
    mapped(0,NULL,r,&dst);
    CHECK(dst.left == pixels(0,-5) && dst.right == dst.left + pixels(0,20));
    POINT pt = {0};
    CHECK(ClientToScreen(hwnd,&pt));
    CHECK(map_window(hwnd,r,&dst) == S_OK);
    CHECK(dst.left == pt.x - (LONG)(base*5/100) && dst.bottom == pt.y + (LONG)(base*10/100 + base*40/100));
    physical(150,200,&src,&dst);
    CHECK(dst.left == -15 && dst.top == 30 && dst.right == 65 && dst.bottom == 190);
    RECT restored;
    inverse(150,200,&dst,&restored);
    CHECK(!memcmp(&src,&restored,sizeof(src)));

    Notify suspend = ORD(282), resume = ORD(283), suspended = ORD(284);
    BOOL (WINAPI *mkdir_notify)(LPCWSTR,void *) = ORD(281);
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    ULONG (WINAPI *reg)(HWND,int,LONG,UINT,int,Watch *) = (void *)GetProcAddress(shell,MAKEINTRESOURCEA(2));
    BOOL (WINAPI *unreg)(ULONG) = (void *)GetProcAddress(shell,MAKEINTRESOURCEA(4));
    void *(WINAPI *simple)(LPCWSTR) = (void *)GetProcAddress(shell,"SHSimpleIDListFromPath");
    void (WINAPI *release)(void *) = (void *)GetProcAddress(shell,"ILFree");
    CHECK(suspend && resume && suspended && mkdir_notify && reg && unreg && simple && release);
    WCHAR parent[MAX_PATH], dir[MAX_PATH];
    DWORD len = GetTempPathW(MAX_PATH,parent);
    CHECK(len && len < MAX_PATH-32);
    CHECK(GetTempFileNameW(parent,L"shc",0,dir) && DeleteFileW(dir));
    Watch watch = {simple(parent), TRUE};
    CHECK(watch.pidl);
    ULONG cookie = reg(hwnd,2,8,WM_APP+1,1,&watch);
    release(watch.pidl);
    CHECK(cookie && !suspended() && suspend() && !suspend() && suspended());
    CHECK(mkdir_notify(dir,NULL) && !deliveries && RemoveDirectoryW(dir));
    CHECK(resume() && !suspended() && !resume());
    CHECK(mkdir_notify(dir,NULL) && deliveries == 1 && RemoveDirectoryW(dir));
    CHECK(unreg(cookie) && DestroyWindow(hwnd));
    CHECK(UnregisterClassW(cls.lpszClassName,cls.hInstance));
    puts("PASS zero_shcore_private");
    return 0;
}
