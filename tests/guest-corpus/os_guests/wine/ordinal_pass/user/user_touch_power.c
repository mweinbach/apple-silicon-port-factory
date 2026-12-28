// USER32 touch target evaluations and power setting delivery.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    UINT id;
    POINT point;
    RECT bounds;
    RECT visible;
    UINT orientation;
} Hit;

typedef struct {
    WORD score;
    POINT adjusted;
} Evaluation;

typedef BOOL (WINAPI *evaluate_fn)(const RECT *, const Hit *, Evaluation *);
typedef LRESULT (WINAPI *pack_fn)(const Hit *,const Evaluation *);
typedef BOOL (WINAPI *register_fn)(HWND, ULONG);
typedef BOOL (WINAPI *args_fn)(HANDLE, UINT, BYTE *);
typedef HANDLE (WINAPI *setting_fn)(HANDLE, const GUID *, DWORD);
typedef HANDLE (WINAPI *suspend_fn)(HANDLE, DWORD);
typedef BOOL (WINAPI *release_fn)(HANDLE);
#define GET(n,t) ((t)(void *)GetProcAddress(lib,n))
static GUID personality = {0x245d8541, 0x3943, 0x4422, {0xb0,0x25,0x13,0xa7,0x84,0xf6,0x79,0xb7}};
static int deliveries;

static LRESULT CALLBACK callback(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_POWERBROADCAST && w == 0x8013 && l) {
        const BYTE *packet = (const BYTE *)l;
        if (!memcmp(packet,&personality,sizeof(personality)) && packet[16] == sizeof(GUID)) {
            ++deliveries;
        }
        return TRUE;
    }
    return DefWindowProcW(h, m, w, l);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"user32.dll");
    CHECK(lib);
    evaluate_fn evaluate = GET("EvaluateProximityToRect", evaluate_fn);
    pack_fn pack = GET("PackTouchHitTestingProximityEvaluation", pack_fn);
    register_fn reg = GET("RegisterTouchHitTestingWindow", register_fn);
    args_fn args = GET("GetGestureExtraArgs", args_fn);
    setting_fn subscribe = GET("RegisterPowerSettingNotification", setting_fn);
    suspend_fn sleep = GET("RegisterSuspendResumeNotification", suspend_fn);
    release_fn release = GET("UnregisterPowerSettingNotification", release_fn);
    release_fn wake = GET("UnregisterSuspendResumeNotification", release_fn);
    CHECK(evaluate && pack && reg && args && subscribe && sleep && release && wake);
    Hit in = {1, {50, 60}, {40, 50, 60, 70}, {41, 52, 60, 70}, 90};
    Evaluation out = {0xfefe,{77,88}};
    CHECK(!evaluate(NULL, &in, &out) && out.score == 0xfefe && out.adjusted.y == 88);
    CHECK(evaluate(&in.bounds, &in, &out) && !out.score);
    CHECK(out.adjusted.x == 50 && out.adjusted.y == 60);
    RECT r = {45, 62, 65, 72};
    CHECK(evaluate(&r, &in, &out) && out.score > 0 && out.score < 0xfff);
    CHECK(out.adjusted.x == 50 && out.adjusted.y == 62 && pack(&in, &out));
    RECT away = {0, 0, 40, 100};
    CHECK(evaluate(&away, &in, &out) && out.score == 0xfff);
    BYTE untouched = 71;
    CHECK(!args(NULL, 1, &untouched) && untouched == 71);
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = callback;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"UserPowerProbe";
    CHECK(RegisterClassW(&wc));
    HWND h = CreateWindowExW(0, wc.lpszClassName, NULL, WS_POPUP, 0,0,80,80,NULL,NULL,wc.hInstance,NULL);
    CHECK(h && reg(h,1) && !reg(h,3) && reg(h,2) && reg(h,0));
    CHECK(!subscribe(h, &personality, 2) && !sleep(h,1));
    HANDLE setting = subscribe(h, &personality, 0);
    HANDLE lifecycle = sleep(h, 0);
    CHECK(setting && lifecycle && !release(lifecycle) && !wake(setting));
    MSG m;
    for (int i = 0; i < 10 && !deliveries; ++i) {
        PeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    }
    CHECK(deliveries == 1);
    CHECK(release(setting) && !release(setting));
    CHECK(wake(lifecycle) && !wake(lifecycle));
    CHECK(DestroyWindow(h) && !reg(h,1));
    CHECK(UnregisterClassW(wc.lpszClassName, wc.hInstance));
    puts("PASS user_touch_power");
    return 0;
}
