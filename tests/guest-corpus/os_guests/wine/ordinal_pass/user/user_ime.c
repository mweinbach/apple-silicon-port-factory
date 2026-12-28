// Exercise IME/TSF shared state, including input manager and layout handles.
#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT (WINAPI *init_fn)(void);
typedef int (WINAPI *count_fn)(void);
typedef BOOL (WINAPI *layout_fn)(int, HKL *, LPWSTR, int);
typedef BOOL (WINAPI *load_fn)(DWORD);
typedef BOOL (WINAPI *simple_fn)(void);
typedef HWND (WINAPI *default_fn)(HWND);
typedef UINT (WINAPI *codepage_fn)(LANGID);
typedef BOOL (WINAPI *hot_fn)(DWORD, UINT *, UINT *, HKL *);
typedef BOOL (WINAPI *set_hot_fn)(DWORD, UINT, UINT, HKL, DWORD);
typedef DWORD (WINAPI *hide_fn)(void);
typedef DWORD (WINAPI *restore_fn)(DWORD);
typedef HWND (WINAPI *keyboard_fn)(UINT,HWND,int,int);
#define GET(d,n,t) ((t)(void *)GetProcAddress(d, n))
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll");
    HMODULE i = LoadLibraryW(L"imm32.dll");
    HMODULE t = LoadLibraryW(L"msctf.dll");
    HMODULE s = LoadLibraryW(L"win32u.dll");
    CHECK(u && i && t && s);
    init_fn init = GET(t,"TF_InitMlngInfo",init_fn);
    count_fn count = GET(t,"TF_MlngInfoCount",count_fn);
    layout_fn layout = GET(t,"TF_GetMlngHKL",layout_fn);
    load_fn load = GET(u,"User32InitializeImmEntryTable",load_fn);
    default_fn def = GET(i,"ImmGetDefaultIMEWnd",default_fn);
    codepage_fn cp = GET(i,"GetKeyboardLayoutCP",codepage_fn);
    hot_fn hot = GET(i,"ImmGetHotKey",hot_fn);
    set_hot_fn set_hot = GET(s,"NtUserSetImeHotKey",set_hot_fn);
    simple_fn disable = GET(i,"ImmDisableLegacyIME",simple_fn);
    simple_fn cicero = GET(i,"CtfImmIsCiceroEnabled",simple_fn);
    simple_fn disabled = GET(i,"CtfImmIsTextFrameServiceDisabled",simple_fn);
    load_fn disable_tsf = GET(i,"ImmDisableTextFrameService",load_fn);
    hide_fn hide = GET(i,"CtfImmHideToolbarWnd",hide_fn);
    restore_fn restore = GET(i,"CtfImmRestoreToolbarWnd",restore_fn);
    keyboard_fn keyboard = GET(i,"ImmCreateSoftKeyboard",keyboard_fn);
    CHECK(init && count && layout && load && def && cp && hot && set_hot && disable && cicero);
    CHECK(disabled && disable_tsf && hide && restore && keyboard);
    CHECK(!load(0) && load(0x19650412));
    CHECK(disable());
    CHECK(init() == S_OK && count() == GetKeyboardLayoutList(0,NULL));
    WCHAR title[2] = {0xdddd,0xdddd};
    HKL layout_id = (HKL)123;
    CHECK(!layout(-1, &layout_id, title, 1) && layout_id == (HKL)123 && title[0] == 0xdddd);
    CHECK(layout(0, &layout_id, title, 1) && layout_id && !title[0] && title[1] == 0xdddd);
    CHECK(cp(0x409) == 1252 && cp(0x411) == 932);
    CHECK(!keyboard(3, NULL, 0, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    UINT mods = 0xdead, key = 0xbeef;
    HKL result = NULL;
    CHECK(!hot(0x10b, &mods, &key, &result) && mods == 0xdead && key == 0xbeef);
    CHECK(set_hot(0x10b, 2, 'K', layout_id, 2));
    CHECK(hot(0x10b, &mods, &key, &result) && result == layout_id && mods == 2 && key == 'K');
    CHECK(set_hot(0x10b, 0, 0, NULL, 1) && !hot(0x10b, &mods, &key, NULL));
    CHECK(!disabled() && cicero());
    restore(1);
    CHECK(hide() == 1 && hide() == 8);
    HWND h = CreateWindowExW(0,L"IME",NULL,0,0,0,0,0,HWND_MESSAGE,NULL,NULL,NULL);
    CHECK(h && def(h) == h && def(NULL) == h);
    CHECK(DestroyWindow(h) && !def(NULL));
    CHECK(disable_tsf(0) && disabled() && !cicero());
    puts("PASS user_ime");
    return 0;
}
