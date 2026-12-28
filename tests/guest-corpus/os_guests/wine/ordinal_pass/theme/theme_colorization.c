// Check the seven-DWORD colorization record and guest-local change notification.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT(WINAPI *get_color_fn)(DWORD *, BOOL *);
typedef HRESULT(WINAPI *get_params_fn)(void *);
typedef HRESULT(WINAPI *set_params_fn)(const void *, BOOL);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    CHECK(dwm);
    get_color_fn color = (void *)GetProcAddress(dwm, "DwmGetColorizationColor");
    get_params_fn get = (void *)GetProcAddress(dwm, MAKEINTRESOURCEA(127));
    set_params_fn set = (void *)GetProcAddress(dwm, MAKEINTRESOURCEA(131));
    CHECK(color && get && set);
    CHECK(!GetProcAddress(dwm, "#127") && !GetProcAddress(dwm, "DwmpGetColorizationParameters"));
    CHECK(!GetProcAddress(dwm, "#131") && !GetProcAddress(dwm, "DwmpSetColorizationParameters"));
    DWORD before[7], changed[7] = {0x7f112233, 0xfedcba98, 44, 17, 33, 100, 0};
    DWORD argb = 0x12345678;
    BOOL opaque = -1;
    CHECK(get(NULL) == E_INVALIDARG && set(NULL, FALSE) == E_INVALIDARG);
    CHECK(color(&argb, NULL) == E_INVALIDARG && argb == 0x12345678);
    CHECK(get(before) == S_OK);
    CHECK(color(&argb, &opaque) == S_OK && before[0] == argb && before[6] == (DWORD)opaque);

    HWND window = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 50, 50, NULL, NULL, NULL, NULL);
    CHECK(window);
    BYTE raw[30];
    memset(raw, 0x5a, sizeof(raw));
    memcpy(raw + 1, changed, sizeof(changed));
    CHECK(set(raw + 1, FALSE) == S_OK);
    memset(raw + 1, 0, sizeof(changed));
    CHECK(get(raw + 1) == S_OK && !memcmp(raw + 1, changed, sizeof(changed)));
    CHECK(raw[0] == 0x5a && raw[29] == 0x5a);
    CHECK(color(&argb, &opaque) == S_OK && argb == changed[0] && !opaque);
    MSG msg;
    CHECK(PeekMessageW(&msg, window, WM_DWMCOLORIZATIONCOLORCHANGED, WM_DWMCOLORIZATIONCOLORCHANGED, PM_REMOVE));
    CHECK(msg.wParam == changed[0] && msg.lParam == FALSE);
    CHECK(set(before, FALSE) == S_OK);
    CHECK(DestroyWindow(window));
    puts("PASS theme_colorization");
    return 0;
}
