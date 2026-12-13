// Exercise the private service hooks and original USER32 functions by ordinal.
#undef _WIN32_WINNT
#include "check.h"

typedef DWORD(WINAPI *query_fn)(void);
typedef BOOL(WINAPI *hooks_fn)(void);
typedef int(WINAPI *metric_fn)(int);
typedef BOOL(WINAPI *spi_fn)(UINT, UINT, PVOID, UINT);
typedef BOOL(WINAPI *adjust_fn)(RECT *, DWORD, BOOL, DWORD);

#define ORD(n) ((void *)GetProcAddress(ux, MAKEINTRESOURCEA(n)))
#define PRIVATE(n, name) CHECK(!GetProcAddress(ux, "#" #n) && !GetProcAddress(ux, #name))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE ux = LoadLibraryW(L"uxtheme.dll"), user = LoadLibraryW(L"user32.dll");
    CHECK(ux && user);
    query_fn query = ORD(1);
    hooks_fn install = ORD(34);
    hooks_fn remove_hooks = ORD(35);
    metric_fn metric = ORD(43);
    spi_fn spi_a = ORD(44), spi_w = ORD(45);
    adjust_fn adjust = ORD(46);
    metric_fn original = (void *)GetProcAddress(user, "GetSystemMetrics");
    adjust_fn original_adjust = (void *)GetProcAddress(user, "AdjustWindowRectEx");
    CHECK(query && install && remove_hooks && metric && spi_a && spi_w && adjust && original && original_adjust);
    PRIVATE(1, QueryThemeServices);
    PRIVATE(34, ThemeHooksInstall);
    PRIVATE(35, ThemeHooksRemove);
    PRIVATE(43, ClassicGetSystemMetrics);
    PRIVATE(44, ClassicSystemParametersInfoA);
    PRIVATE(45, ClassicSystemParametersInfoW);
    PRIVATE(46, ClassicAdjustWindowRectEx);
    CHECK(install() && query() == 3);
    CHECK(remove_hooks() && query() == 0);
    CHECK(metric(SM_CXVSCROLL) == original(SM_CXVSCROLL));
    CHECK(install() && query() == 3);
    BYTE a[18], w[18];
    memset(a, 0x5a, sizeof(a));
    memset(w, 0x5a, sizeof(w));
    DWORD cb = 16;
    memcpy(a + 1, &cb, 4);
    memcpy(w + 1, &cb, 4);
    CHECK(spi_a(SPI_GETHIGHCONTRAST, cb, a + 1, 0));
    CHECK(spi_w(SPI_GETHIGHCONTRAST, cb, w + 1, 0));
    CHECK(!memcmp(a, w, sizeof(a)) && a[0] == 0x5a && a[17] == 0x5a);
    RECT r = {2, 3, 98, 200}, expected = r;
    CHECK(original_adjust(&expected, WS_OVERLAPPEDWINDOW, FALSE, WS_EX_CLIENTEDGE));
    CHECK(adjust(&r, WS_OVERLAPPEDWINDOW, FALSE, WS_EX_CLIENTEDGE));
    CHECK(!memcmp(&r, &expected, sizeof(r)));
    puts("PASS theme_services");
    return 0;
}
