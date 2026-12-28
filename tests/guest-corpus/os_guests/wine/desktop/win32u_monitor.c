// Guest x64 display enumeration, DC clipping, menu captions and DC adjustments.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(ret, name, ...)                                             \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)
typedef struct {
    USHORT length, capacity;
    WCHAR *data;
} Counted;
typedef struct {
    HMONITOR monitor;
    HDC dc;
    UINT calls;
    RECT rect;
    BOOL proceed;
} Report;

static BOOL CALLBACK report(HMONITOR monitor, HDC dc, LPRECT rect, LPARAM lp) {
    Report *r = (Report *)lp;
    ++r->calls;
    r->monitor = monitor;
    r->dc = dc;
    r->rect = *rect;
    return r->proceed;
}

static int monitors(HMODULE mod) {
    BIND(LONG, NtUserEnumDisplayDevices, const Counted *, DWORD, void *, DWORD);
    BIND(BOOL, NtUserEnumDisplaySettings, const Counted *, DWORD, void *, DWORD);
    BIND(BOOL, NtUserEnumDisplayMonitors, HDC, const RECT *, MONITORENUMPROC, LPARAM);
    BIND(HDC, NtGdiCreateCompatibleDC, HDC);
    BIND(HBITMAP, NtGdiCreateBitmap, INT, INT, UINT, UINT, const BYTE *);
    BIND(HBITMAP, NtGdiSelectBitmap, HDC, HBITMAP);
    BIND(BOOL, NtGdiGetColorAdjustment, HDC, void *);
    BIND(BOOL, NtGdiSetColorAdjustment, HDC, const void *);
    BIND(INT, NtGdiIntersectClipRect, HDC, INT, INT, INT, INT);
    BIND(BOOL, NtGdiDeleteObjectApp, HGDIOBJ);

    BYTE bytes[842];
    memset(bytes, 0xcd, sizeof(bytes));
    DWORD prefix = 68;
    memcpy(bytes + 1, &prefix, 4);
    CHECK(!NtUserEnumDisplayDevices(NULL, 0, bytes + 1, 0));
    CHECK(!memcmp(bytes + 5, L"\\\\.\\DISPLAY1", sizeof(L"\\\\.\\DISPLAY1")));
    CHECK(bytes[0] == 0xcd && bytes[69] == 0xcd);
    WCHAR source[] = L"\\\\.\\display1!";
    Counted name = {sizeof(source) - 4, sizeof(source) - 4, source};
    DISPLAY_DEVICEW dd = {0};
    dd.cb = sizeof(dd);
    CHECK(!NtUserEnumDisplayDevices(&name, 0, &dd, EDD_GET_DEVICE_INTERFACE_NAME));
    CHECK(!wcscmp(dd.DeviceName, L"\\\\.\\DISPLAY1\\Monitor0"));
    CHECK(!wcsncmp(dd.DeviceID, L"\\\\?\\DISPLAY#", 12));
    CHECK((dd.StateFlags & 3) == 3);
    CHECK(NtUserEnumDisplayDevices(&name, 1, &dd, 0) < 0);
    DEVMODEW dm = {0};
    dm.dmSize = 188;
    dm.dmICMMethod = 0xcafebabe;
    CHECK(NtUserEnumDisplaySettings(&name, ENUM_CURRENT_SETTINGS, &dm, 0));
    CHECK(dm.dmSize == 188 && dm.dmICMMethod == 0xcafebabe && dm.dmPelsWidth && dm.dmPelsHeight);
    dm.dmSize = 187;
    CHECK(!NtUserEnumDisplaySettings(&name, ENUM_CURRENT_SETTINGS, &dm, 0));

    HDC dc = NtGdiCreateCompatibleDC(NULL);
    CHECK(dc);
    HBITMAP bitmap = NtGdiCreateBitmap(16, 14, 1, 1, NULL);
    CHECK(bitmap);
    HBITMAP old = NtGdiSelectBitmap(dc, bitmap);
    CHECK(old);
    Report r = {0};
    CHECK(!NtUserEnumDisplayMonitors(dc, NULL, report, (LPARAM)&r));
    CHECK(r.calls == 1 && r.monitor && r.dc == dc);
    CHECK(r.rect.left == 0 && r.rect.top == 0 && r.rect.right == 16 && r.rect.bottom == 14);
    RECT limit = {1, 5, 10, 15};
    CHECK(NtGdiIntersectClipRect(dc, 3, 4, 12, 13) == SIMPLEREGION);
    r.proceed = TRUE;
    CHECK(NtUserEnumDisplayMonitors(dc, &limit, report, (LPARAM)&r));
    CHECK(r.calls == 2 && r.rect.left == 3 && r.rect.top == 5 && r.rect.right == 10 && r.rect.bottom == 13);

    COLORADJUSTMENT settings;
    CHECK(NtGdiGetColorAdjustment(dc, &settings) && settings.caSize == 24);
    settings.caBrightness = 37;
    CHECK(NtGdiSetColorAdjustment(dc, &settings));
    settings.caBrightness = 101;
    CHECK(!NtGdiSetColorAdjustment(dc, &settings));
    CHECK(NtGdiGetColorAdjustment(dc, &settings) && settings.caBrightness == 37);
    CHECK(NtGdiSelectBitmap(dc, old) == bitmap);
    CHECK(NtGdiDeleteObjectApp(bitmap) && NtGdiDeleteObjectApp(dc));
    return 0;
}

static int menus(HMODULE mod) {
    BIND(HMENU, NtUserCreateMenu, void);
    BIND(BOOL, NtUserDestroyMenu, HMENU);
    BIND(UINT, NtUserThunkedMenuItemInfo, HMENU, UINT, UINT, UINT, MENUITEMINFOW *, const Counted *);
    HMENU h = NtUserCreateMenu();
    CHECK(h);
    MENUITEMINFOW info = {0};
    info.cbSize = sizeof(info);
    info.fMask = MIIM_ID | MIIM_STRING;
    info.wID = 31;
    info.dwTypeData = L"Start";
    CHECK(NtUserThunkedMenuItemInfo(h, 0, MF_BYPOSITION, 1, &info, NULL));
    info.dwTypeData = (LPWSTR)(uintptr_t)1;
    info.cch = 8;
    CHECK(!NtUserThunkedMenuItemInfo(h, 31, 0, 0, &info, NULL));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!NtUserThunkedMenuItemInfo(h, 31, 0, 6, &info, NULL));
    CHECK(GetLastError() == ERROR_NOACCESS && info.cch == 8);
    BYTE text[12];
    memset(text, 0xad, sizeof(text));
    info.cch = 5;
    info.dwTypeData = (LPWSTR)(text + 1);
    CHECK(NtUserThunkedMenuItemInfo(h, 31, 0, 6, &info, NULL));
    CHECK(info.cch == 4 && !memcmp(text + 1, L"Star", 10));
    CHECK(text[0] == 0xad && text[11] == 0xad);
    CHECK(NtUserDestroyMenu(h));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE mod = LoadLibraryW(L"win32u.dll");
    CHECK(mod);
    CHECK(!monitors(mod));
    CHECK(!menus(mod));
    puts("win32u_monitor ok");
    puts("PASS win32u_monitor");
    return 0;
}
