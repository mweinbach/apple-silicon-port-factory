// Headless x64 guest for the runtime's Wine 12 legacy NtUserCall selectors.
// The numbers are private to Wine and must not be used on native Windows.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)
typedef struct {
    INT bar;
    SCROLLINFO *info;
} Scroll;
typedef struct {
    HWND to;
    POINT *items;
    UINT count, dpi;
} Map;
typedef struct {
    RECT *out;
    UINT dpi;
} Bounds;
typedef struct {
    WCHAR name[32];
    UINT handle;
    LUID luid;
    UINT source;
} FromDisplay;
typedef struct {
    UINT handle, type;
    void *out;
    UINT bytes;
} Query;
_Static_assert(sizeof(Map) == 24 && sizeof(Bounds) == 16 && sizeof(Scroll) == 16, "NT structs");
_Static_assert(sizeof(FromDisplay) == 80 && sizeof(Query) == 24, "KMT descriptors");

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll"), nt = LoadLibraryW(L"win32u.dll");
    HMODULE g = LoadLibraryW(L"gdi32.dll");
    CHECK(g && u && nt);
    BIND(u, HWND, CreateWindowExW, DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE,
         LPVOID);
    BIND(u, BOOL, DestroyWindow, HWND);
    BIND(u, UINT, GetDpiForWindow, HWND);
    BIND(u, BOOL, GetWindowRect, HWND, RECT *);
    BIND(u, BOOL, GetClientRect, HWND, RECT *);
    BIND(u, BOOL, ClientToScreen, HWND, POINT *);
    BIND(u, LONG, GetWindowLongW, HWND, int);
    BIND(u, LONG_PTR, GetWindowLongPtrW, HWND, int);
    BIND(nt, ULONG_PTR, NtUserCallHwnd, HWND, UINT);
    BIND(nt, ULONG_PTR, NtUserCallHwndParam, HWND, ULONG_PTR, UINT);
    BIND(nt, LONG, NtUserSetWindowLong, HWND, int, LONG, BOOL);
    BIND(nt, LONG_PTR, NtUserSetWindowLongPtr, HWND, int, LONG_PTR, BOOL);
    BIND(nt, HMENU, NtUserCreatePopupMenu, void);
    BIND(nt, BOOL, NtUserSetSystemMenu, HWND, HMENU);
    BIND(nt, int, NtUserSetScrollInfo, HWND, int, SCROLLINFO *, BOOL);
    BIND(nt, HRGN, NtGdiCreateRectRgn, int, int, int, int);
    BIND(nt, int, NtGdiGetRgnBox, HRGN, RECT *);
    BIND(nt, BOOL, NtGdiDeleteObjectApp, HGDIOBJ);

    HWND h = CreateWindowExW(0, L"Static", L"Window", 0, 8, 6, 80, 48, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(h);
    LONG_PTR orig = GetWindowLongPtrW(h, GWLP_HINSTANCE);
    CHECK(NtUserSetWindowLong(h, GWLP_HINSTANCE, 0x12345678, FALSE) == (LONG)orig);
    CHECK(!GetWindowLongW(h, GWLP_HINSTANCE));
    CHECK(NtUserCallHwndParam(h, (ULONG_PTR)GWLP_HINSTANCE, 9) == 0x12345678);
    CHECK(NtUserCallHwndParam(h, (ULONG_PTR)GWLP_HINSTANCE, 10) == 0x12345678);
    CHECK(NtUserSetWindowLongPtr(h, GWLP_HINSTANCE, orig, FALSE) == 0x12345678);
    CHECK(NtUserCallHwnd(h, 9) == 6);
    CHECK(!NtUserCallHwnd(h, 8));
    HMENU menu = NtUserCreatePopupMenu();
    CHECK(menu && NtUserSetSystemMenu(h, menu));
    CHECK(NtUserCallHwnd(h, 8) == (ULONG_PTR)menu);
    CHECK(NtUserSetSystemMenu(h, NULL) && !NtUserCallHwnd(h, 8));

    UINT dpi = GetDpiForWindow(h);
    RECT screen = {0}, client = {0}, got = {0};
    CHECK(dpi && GetWindowRect(h, &screen) && GetClientRect(h, &client));
    CHECK(NtUserCallHwndParam(h, (ULONG_PTR)&got, 1));
    CHECK(!memcmp(&got, &screen, sizeof(got)));
    Bounds b = {&got, dpi * 2};
    CHECK(NtUserCallHwndParam(h, (ULONG_PTR)&b, 13));
    CHECK(got.left == 2 * screen.left && got.bottom == 2 * screen.bottom);
    CHECK(NtUserCallHwndParam(h, (ULONG_PTR)&b, 14));
    CHECK(got.right == 2 * client.right && got.bottom == 2 * client.bottom);
    CHECK(!NtUserCallHwndParam(h, (ULONG_PTR)&b, 15));
    CHECK(!got.left && !got.right && !got.top && !got.bottom);
    CHECK(NtUserCallHwndParam(h, 0, 28) > 0);
    POINT origin = {0}, pt = {3, 4};
    CHECK(ClientToScreen(h, &origin));
    Map map = {NULL, &pt, 1, dpi * 2};
    NtUserCallHwndParam(h, (ULONG_PTR)&map, 20);
    CHECK(pt.x == 2 * origin.x + 3 && pt.y == 2 * origin.y + 4);
    CHECK(!NtUserCallHwndParam(h, 1, 20));
    HRGN r = NtGdiCreateRectRgn(1, 2, 8, 6);
    CHECK(r && NtUserCallHwndParam(h, (ULONG_PTR)r, 21));
    CHECK(NtGdiGetRgnBox(r, &got) == SIMPLEREGION && got.left == screen.right - screen.left - 8);
    CHECK(NtGdiDeleteObjectApp(r));

    SCROLLINFO input = {sizeof(input), SIF_RANGE | SIF_PAGE | SIF_POS, -5, 90, 5, 48, 0};
    CHECK(NtUserSetScrollInfo(h, 0, &input, FALSE) == 48);
    SCROLLINFO info = {sizeof(info), SIF_ALL, 0, 0, 0, 0, 0};
    Scroll scroll = {0, &info};
    BYTE data[18];
    memset(data, 0xab, sizeof(data));
    memcpy(data + 1, &scroll, sizeof(scroll));
    CHECK(NtUserCallHwndParam(h, (ULONG_PTR)(data + 1), 7));
    CHECK(info.nMin == -5 && info.nMax == 90 && info.nPos == 48 && info.nTrackPos == 48 && info.nPage == 5);
    CHECK(data[0] == 0xab && data[17] == 0xab);
    CHECK(!NtUserCallHwndParam(h, 1, 7));
    CHECK(DestroyWindow(h));

    BIND(g, LONG, D3DKMTOpenAdapterFromGdiDisplayName, FromDisplay *);
    BIND(g, LONG, D3DKMTCloseAdapter, UINT *);
    BIND(nt, LONG, NtGdiDdDDIQueryAdapterInfo, Query *);
    FromDisplay display = {L"\\\\.\\DISPLAY1", 0, {0}, 0};
    LONG status = D3DKMTOpenAdapterFromGdiDisplayName(&display);
    if (status == (LONG)0xc0000001) {
        // A headless process can have display metrics without a Metal
        // adapter. Cross-check enumeration and reject all output writes.
        BIND(nt, LONG, NtGdiDdDDIEnumAdapters2, void *);
        UINT record[5] = {0xfeed, 1, 2, 3, 4};
        struct { UINT count; void *out; } list = {1, record};
        CHECK(!NtGdiDdDDIEnumAdapters2(&list) && !list.count);
        CHECK(record[0] == 0xfeed && record[4] == 4);
        CHECK(!display.handle && !display.luid.LowPart && !display.luid.HighPart && !display.source);
        CHECK(D3DKMTCloseAdapter(&display.handle) == (LONG)0xc000000d);
        puts("win32u_selectors ok, no DXGI adapter");
        puts("PASS win32u_selectors");
        return 0;
    }
    CHECK(!status);
    static BYTE buf[8194];
    static WCHAR description[4096];
    memset(buf, 0xcc, sizeof(buf));
    Query q = {display.handle, 65, buf + 1, 8191};
    CHECK(NtGdiDdDDIQueryAdapterInfo(&q) == (LONG)0xc000000d && buf[1] == 0xcc);
    q.bytes = 8192;
    CHECK(!NtGdiDdDDIQueryAdapterInfo(&q));
    memcpy(description, buf + 1, sizeof(description));
    CHECK(description[0] && description[0] != 0xcccc && buf[0] == 0xcc && buf[8193] == 0xcc);
    memset(buf + 1, 0, 8192);
    q.type = 66;
    CHECK(!NtGdiDdDDIQueryAdapterInfo(&q));
    size_t n = 0;
    while (n < 4096 && description[n])
        ++n;
    CHECK(n > 0 && n < 4096 && !memcmp(description, buf + 1, (n + 1) * 2));
    CHECK(!D3DKMTCloseAdapter(&display.handle));
    puts("win32u_selectors ok");
    puts("PASS win32u_selectors");
    return 0;
}
