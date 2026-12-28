// Verified Win64 dynamic guest test for win32u!NtUserUpdatePerUserSystemParameters
// backed by win32u/windows52.rs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef WM_SETTINGCHANGE
#define WM_SETTINGCHANGE 0x001Au
#endif
#ifndef SPI_GETWHEELSCROLLLINES
#define SPI_GETWHEELSCROLLLINES 0x0068u
#endif
#ifndef SPI_SETWHEELSCROLLLINES
#define SPI_SETWHEELSCROLLLINES 0x0069u
#endif
#ifndef SPI_GETMOUSESPEED
#define SPI_GETMOUSESPEED 0x0070u
#endif
#ifndef SPI_SETMOUSESPEED
#define SPI_SETMOUSESPEED 0x0071u
#endif
#ifndef COLOR_WINDOW
#define COLOR_WINDOW 5
#endif
#ifndef REG_SZ
#define REG_SZ 1u
#endif
#ifndef KEY_READ
#define KEY_READ 0x00020019u
#endif
#ifndef KEY_WRITE
#define KEY_WRITE 0x00020006u
#endif

typedef BOOL    (WINAPI *NtUpdatePerUserFn)(DWORD, BOOL);
typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *SpiWFn)(UINT, UINT, PVOID, UINT);
typedef DWORD   (WINAPI *GetSysColorFn)(int);
typedef BOOL    (WINAPI *SetSysColorsFn)(int, const INT *, const COLORREF *);

typedef LONG    (WINAPI *RegCreateKeyExWFn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG    (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *RegCloseKeyFn)(HKEY);

static DefWinProcWFn g_def_proc = NULL;
static volatile int  g_setting_changes = 0;

static LRESULT CALLBACK windows52_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SETTINGCHANGE) {
        g_setting_changes++;
        return 0;
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

typedef struct {
    HKEY   hkey;
    LPCWSTR name;
    BOOL   had_prev;
    DWORD  prev_type;
    DWORD  prev_len;
    BYTE   prev_data[256];
} SavedReg;

static BOOL saved_reg_open(
    SavedReg *sr,
    RegCreateKeyExWFn create_fn,
    RegQueryValueExWFn query_fn,
    LPCWSTR subkey,
    LPCWSTR name
) {
    memset(sr, 0, sizeof(*sr));
    sr->name = name;
    if (create_fn(HKEY_CURRENT_USER, subkey, 0, NULL, 0, KEY_READ | KEY_WRITE, NULL, &sr->hkey, NULL) != ERROR_SUCCESS) {
        return FALSE;
    }
    DWORD len = (DWORD)sizeof(sr->prev_data);
    DWORD ty = 0;
    if (query_fn(sr->hkey, name, NULL, &ty, sr->prev_data, &len) == ERROR_SUCCESS) {
        sr->had_prev = TRUE;
        sr->prev_type = ty;
        sr->prev_len = len;
    }
    return TRUE;
}

static BOOL saved_reg_set_sz(SavedReg *sr, RegSetValueExWFn set_fn, LPCWSTR val) {
    DWORD bytes = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
    return set_fn(sr->hkey, sr->name, 0, REG_SZ, (const BYTE *)val, bytes) == ERROR_SUCCESS;
}

static void saved_reg_restore(
    SavedReg *sr,
    RegSetValueExWFn set_fn,
    RegDeleteValueWFn del_fn,
    RegCloseKeyFn close_fn
) {
    if (sr->hkey) {
        if (sr->had_prev) {
            (void)set_fn(sr->hkey, sr->name, 0, sr->prev_type, sr->prev_data, sr->prev_len);
        } else {
            (void)del_fn(sr->hkey, sr->name);
        }
        (void)close_fn(sr->hkey);
        sr->hkey = NULL;
    }
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE adv  = LoadLibraryA("advapi32.dll");
    CHECK(w32u && u32 && adv);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32) && is_port_builtin(adv));

    BIND(w32u, NtUserUpdatePerUserSystemParameters, NtUpdatePerUserFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, SystemParametersInfoW, SpiWFn);
    BIND(u32, GetSysColor, GetSysColorFn);
    BIND(u32, SetSysColors, SetSysColorsFn);
    g_def_proc = DefWindowProcW;

    BIND(adv, RegCreateKeyExW, RegCreateKeyExWFn);
    BIND(adv, RegQueryValueExW, RegQueryValueExWFn);
    BIND(adv, RegSetValueExW, RegSetValueExWFn);
    BIND(adv, RegDeleteValueW, RegDeleteValueWFn);
    BIND(adv, RegCloseKey, RegCloseKeyFn);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = windows52_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroWindows52Cls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"Windows52", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        16, 24, 200, 120, NULL, NULL, hinst, NULL
    );
    CHECK(hwnd != NULL);

    UINT prev_lines = 0;
    UINT prev_mouse = 0;
    CHECK(SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &prev_lines, 0));
    CHECK(SystemParametersInfoW(SPI_GETMOUSESPEED, 0, &prev_mouse, 0));
    COLORREF prev_color = GetSysColor(COLOR_WINDOW);

    SavedReg reg_wheel, reg_mouse, reg_color;
    CHECK(saved_reg_open(&reg_wheel, RegCreateKeyExW, RegQueryValueExW, L"Control Panel\\Desktop", L"WheelScrollLines"));
    CHECK(saved_reg_open(&reg_mouse, RegCreateKeyExW, RegQueryValueExW, L"Control Panel\\Mouse", L"MouseSensitivity"));
    CHECK(saved_reg_open(&reg_color, RegCreateKeyExW, RegQueryValueExW, L"Control Panel\\Colors", L"Window"));

    CHECK(saved_reg_set_sz(&reg_wheel, RegSetValueExW, L"9"));
    CHECK(saved_reg_set_sz(&reg_mouse, RegSetValueExW, L"14"));
    CHECK(saved_reg_set_sz(&reg_color, RegSetValueExW, L"18 52 86"));

    // 1. Positive reload with enable == TRUE: updates SPI/color state,
    //    synchronously broadcasts WM_SETTINGCHANGE, and preserves LastError.
    g_setting_changes = 0;
    SetLastError(0x2468u);
    CHECK(NtUserUpdatePerUserSystemParameters(0, TRUE) == TRUE);
    CHECK(GetLastError() == 0x2468u);

    UINT got_lines = 0;
    UINT got_mouse = 0;
    CHECK(SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &got_lines, 0));
    CHECK(SystemParametersInfoW(SPI_GETMOUSESPEED, 0, &got_mouse, 0));
    CHECK(got_lines == 9u);
    CHECK(got_mouse == 14u);
    CHECK(GetSysColor(COLOR_WINDOW) == 0x00563412u);
    int after_first = g_setting_changes;
    CHECK(after_first >= 1);

    // 2. Disabled branch (enable == FALSE): does not reload registry values
    //    or broadcast WM_SETTINGCHANGE, and preserves LastError.
    CHECK(saved_reg_set_sz(&reg_wheel, RegSetValueExW, L"4"));
    SetLastError(0x1357u);
    CHECK(NtUserUpdatePerUserSystemParameters(0, FALSE) == TRUE);
    CHECK(GetLastError() == 0x1357u);

    UINT unchanged_lines = 0;
    CHECK(SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &unchanged_lines, 0));
    CHECK(unchanged_lines == 9u);
    CHECK(g_setting_changes == after_first);

    // 3. Non-zero reserved with enable == TRUE still reloads and broadcasts.
    SetLastError(0x5A5Au);
    CHECK(NtUserUpdatePerUserSystemParameters(1, TRUE) == TRUE);
    CHECK(GetLastError() == 0x5A5Au);

    UINT updated_lines = 0;
    CHECK(SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &updated_lines, 0));
    CHECK(updated_lines == 4u);
    CHECK(g_setting_changes > after_first);

    // Clean teardown: restore registry values and USER32 state.
    saved_reg_restore(&reg_color, RegSetValueExW, RegDeleteValueW, RegCloseKey);
    saved_reg_restore(&reg_mouse, RegSetValueExW, RegDeleteValueW, RegCloseKey);
    saved_reg_restore(&reg_wheel, RegSetValueExW, RegDeleteValueW, RegCloseKey);

    INT color_idx = COLOR_WINDOW;
    (void)SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, prev_lines, NULL, 0);
    (void)SystemParametersInfoW(SPI_SETMOUSESPEED, 0, (PVOID)(ULONG_PTR)prev_mouse, 0);
    (void)SetSysColors(1, &color_idx, &prev_color);
    CHECK(DestroyWindow(hwnd));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_windows52");
    return 0;
}
