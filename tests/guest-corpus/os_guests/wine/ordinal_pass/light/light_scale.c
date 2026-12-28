// Desktop scale registration and per-process feature observations.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *register_event_fn)(HANDLE, DWORD_PTR *);
typedef HRESULT (WINAPI *revoke_event_fn)(DWORD_PTR);
typedef HRESULT (WINAPI *register_window_fn)(int, HWND, UINT, DWORD *);
typedef HRESULT (WINAPI *revoke_window_fn)(int, DWORD);
typedef UINT (WINAPI *dpi_fn)(int);
typedef DWORD (WINAPI *feature_fn)(DWORD, DWORD);
typedef void (WINAPI *usage_fn)(DWORD, DWORD, DWORD, LPCSTR);
typedef void (WINAPI *subscribe_fn)(HANDLE *, void (WINAPI *)(void *), void *);
typedef BOOL (WINAPI *low_fn)(DWORD);
typedef HRESULT (WINAPI *template_fn)(LPCWSTR, BOOL);

static void WINAPI changed(void *ctx) {
    ++*(unsigned *)ctx;
}

#define LOAD(m, s, t) ((t)(void *)GetProcAddress(m, #s))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE core = LoadLibraryW(L"shcore.dll");
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    CHECK(core && shell);
    register_event_fn watch = LOAD(core, RegisterScaleChangeEvent, register_event_fn);
    revoke_event_fn unwatch = LOAD(core, UnregisterScaleChangeEvent, revoke_event_fn);
    register_window_fn start = LOAD(core, RegisterScaleChangeNotifications, register_window_fn);
    revoke_window_fn stop = LOAD(core, RevokeScaleChangeNotifications, revoke_window_fn);
    dpi_fn dpi = LOAD(core, GetDpiForShellUIComponent, dpi_fn);
    CHECK(watch && unwatch && start && stop && dpi);
    DWORD_PTR token = 0x1122334455667788ull;
    CHECK(watch(NULL, &token) == E_HANDLE && token == 0x1122334455667788ull);
    HANDLE signal = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(signal);
    CHECK(watch(signal, NULL) == E_POINTER);
    CHECK(watch(signal, &token) == S_OK && token);
    CHECK(CloseHandle(signal));
    HWND hwnd = CreateWindowExW(0, L"STATIC", NULL, 0, 0, 0, 60, 40, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(hwnd);
    DWORD cookie = 0xfeedface;
    CHECK(start(-1, hwnd, WM_APP, &cookie) == E_INVALIDARG && !cookie);
    CHECK(start(0, hwnd, WM_APP, &cookie) == S_OK && cookie);
    CHECK(stop(1, cookie) == E_INVALIDARG);
    CHECK(unwatch(cookie) == E_INVALIDARG);
    CHECK(stop(0, cookie) == S_OK && stop(0, cookie) == E_INVALIDARG);
    CHECK(unwatch(token) == S_OK && unwatch(token) == E_INVALIDARG);
    CHECK(DestroyWindow(hwnd));
    CHECK(dpi(0) && dpi(1) == dpi(0) && dpi(2) == dpi(0) && !dpi(3));

    feature_fn feature = LOAD(core, GetFeatureEnabledState, feature_fn);
    usage_fn record = LOAD(core, RecordFeatureUsage, usage_fn);
    subscribe_fn subscribe = LOAD(core, SubscribeFeatureStateChangeNotification, subscribe_fn);
    CHECK(feature && record && subscribe);
    HANDLE sub = (HANDLE)1;
    unsigned calls = 0;
    subscribe(&sub, NULL, &calls);
    CHECK(!sub && GetLastError() == ERROR_INVALID_PARAMETER);
    subscribe(&sub, changed, &calls);
    CHECK(sub && sub != INVALID_HANDLE_VALUE);
    SetLastError(0xa0b0c0d0);
    CHECK(!feature(0xeae1ca57, 0));
    CHECK(GetLastError() == 0xa0b0c0d0);
    record(0xeae1ca57, 3, 9, "abc");
    CHECK(!feature(0xeae1ca57, 0) && !feature(0xeae1ca57, 0xffffffff) && !calls);
    CHECK(CloseHandle(sub));

    low_fn low = LOAD(shell, SHIsLowMemoryMachine, low_fn);
    template_fn validate = LOAD(shell, SHRegisterValidateTemplate, template_fn);
    CHECK(low && validate);
    CHECK(!low(0xffffffff));
    CHECK(validate(NULL, TRUE) == E_INVALIDARG);
    CHECK(validate(L"", FALSE) == E_INVALIDARG);
    CHECK(validate(L"https://example.invalid/template", TRUE) == E_ACCESSDENIED);
    CHECK(validate(L"https://example.invalid/template", FALSE) == E_ACCESSDENIED);
    puts("PASS light_scale");
    return 0;
}
