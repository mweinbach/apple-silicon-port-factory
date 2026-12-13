// Win10 immersive named types, application preference, and per-window permission.
#undef _WIN32_WINNT
#include "check.h"

typedef DWORD(WINAPI *color_fn)(UINT, UINT, BOOL, UINT);
typedef int(WINAPI *pref_fn)(BOOL, BOOL);
typedef const WCHAR **(WINAPI *index_fn)(UINT);
typedef UINT(WINAPI *type_fn)(LPCWSTR);
typedef void(WINAPI *reload_fn)(void);
typedef BOOLEAN(WINAPI *allow_fn)(HWND, BOOLEAN);
typedef int(WINAPI *mode_fn)(int);
typedef BOOLEAN(WINAPI *query_fn)(HWND);

#define ORD(n) ((void *)GetProcAddress(ux, MAKEINTRESOURCEA(n)))
#define PRIVATE(n, name) CHECK(!GetProcAddress(ux, "#" #n) && !GetProcAddress(ux, #name))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ux = LoadLibraryW(L"uxtheme.dll");
    CHECK(ux);
    color_fn color = (void *)GetProcAddress(ux, "GetImmersiveColorFromColorSetEx");
    pref_fn pref = (void *)GetProcAddress(ux, "GetImmersiveUserColorSetPreference");
    color_fn color_ord = ORD(95);
    type_fn type = ORD(96);
    pref_fn pref_ord = ORD(98);
    index_fn index_of = ORD(100);
    reload_fn refresh = ORD(104);
    allow_fn allow = ORD(133);
    mode_fn mode = ORD(135);
    reload_fn flush = ORD(136);
    query_fn allowed = ORD(137);
    CHECK(color && pref && color_ord && type && pref_ord && index_of);
    CHECK(refresh && allow && mode && flush && allowed);
    PRIVATE(96, GetImmersiveColorTypeFromName);
    PRIVATE(100, GetImmersiveColorNamedTypeByIndex);
    PRIVATE(104, RefreshImmersiveColorPolicyState);
    PRIVATE(133, AllowDarkModeForWindow);
    PRIVATE(135, SetPreferredAppMode);
    PRIVATE(136, FlushMenuThemes);
    PRIVATE(137, IsDarkModeAllowedForWindow);

    SetLastError(0xdecafbad);
    int set = pref(TRUE, FALSE);
    CHECK(set >= 0 && pref_ord(FALSE, FALSE) == set && GetLastError() == 0xdecafbad);
    CHECK(type(NULL) == UINT32_MAX && type(L"NoSuchImmersiveColorName") == UINT32_MAX);
    const WCHAR **record = index_of(4);
    CHECK(record && *record && !wcscmp(*record, L"SystemAccent"));
    CHECK(!index_of(UINT32_MAX));
    const WCHAR full[] = L"ImmersiveSystemAccent";
    BYTE odd[sizeof(full) + 2];
    memset(odd, 0x5a, sizeof(odd));
    memcpy(odd + 1, full, sizeof(full));
    CHECK(type((LPCWSTR)(odd + 1)) == 4 && odd[0] == 0x5a && odd[sizeof(odd) - 1] == 0x5a);
    DWORD accent = color(set, 4, TRUE, 0);
    CHECK((accent >> 24) == 255 && color_ord(set, 4, FALSE, 1) == accent);
    CHECK(!color(UINT32_MAX, 0, FALSE, 0) && !color(set, UINT32_MAX, TRUE, 0));
    int old = mode(2);
    CHECK(old >= 0 && old <= 3);
    CHECK(color(set, 0, TRUE, 0) == 0xffffffff && mode(4) == 2);
    CHECK(mode(3) == 2 && color_ord(set, 0, TRUE, 0) == 0xff000000);
    CHECK(mode(old) == 3);
    refresh();
    CHECK(index_of(4) == record);

    HWND a = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 80, 80, NULL, NULL, NULL, NULL);
    HWND b = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 80, 80, NULL, NULL, NULL, NULL);
    CHECK(a && b && !allow(NULL, TRUE) && !allowed(a));
    CHECK(allow(a, TRUE) && allowed(a) && !allowed(b));
    CHECK(allow(b, TRUE) && allow(a, FALSE) && !allowed(a));
    flush();
    CHECK(allowed(b));
    CHECK(DestroyWindow(b) && !allowed(b) && !allow(b, TRUE));
    CHECK(DestroyWindow(a));
    puts("PASS theme_immersive");
    return 0;
}
