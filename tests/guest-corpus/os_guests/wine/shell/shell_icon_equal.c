// SHLWAPI #548 has only a numeric export. Independently create every
// icon, including two with identical BGRA data and different AND masks.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, t, s, ...)                                     \
    t(WINAPI *s)(__VA_ARGS__) = (void *)GetProcAddress(mod, #s); \
    CHECK(s)
int main(void) {
    HMODULE lib = LoadLibraryW(L"shlwapi.dll"), user = LoadLibraryW(L"user32.dll");
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(lib && user && shell);
    BOOL(WINAPI * equal)(HICON, HICON) = (void *)GetProcAddress(lib, MAKEINTRESOURCEA(548));
    CHECK(equal && !GetProcAddress(lib, "SHAreIconsEqual"));
    BIND(user, HICON, CreateIcon, HINSTANCE, int, int, BYTE, BYTE, const BYTE *, const BYTE *);
    BIND(user, HICON, CopyIcon, HICON);
    BIND(user, BOOL, DestroyIcon, HICON);
    BIND(shell, HRESULT, SHDefExtractIconW, PCWSTR, int, UINT, HICON *, HICON *, UINT);
    CHECK(!equal(NULL, NULL) && !equal((HICON)32512, (HICON)32512));
    BYTE mask[4] = {0}, other[4] = {0x80, 0, 0, 0}, empty[16] = {0};
    DWORD pixels[4] = {0xff123456, 0xff123456, 0xff123456, 0xff123456};
    HICON a = CreateIcon(NULL, 2, 2, 1, 32, mask, (BYTE *)pixels);
    HICON b = CreateIcon(NULL, 2, 2, 1, 32, mask, (BYTE *)pixels);
    HICON c = CreateIcon(NULL, 2, 2, 1, 32, other, (BYTE *)pixels);
    HICON d = CopyIcon(a);
    CHECK(a && b && c && d && a != b && a != d);
    CHECK(equal(a, b) && equal(a, d) && !equal(a, c));
    CHECK(DestroyIcon(c) && DestroyIcon(b) && DestroyIcon(a));
    CHECK(!equal(a, a) && !equal(a, d) && equal(d, d) && DestroyIcon(d));
    a = CreateIcon(NULL, 2, 2, 1, 24, mask, empty);
    b = CreateIcon(NULL, 2, 2, 1, 32, mask, empty);
    CHECK(a && b && !equal(a, b));
    CHECK(DestroyIcon(a) && DestroyIcon(b));
    a = CreateIcon(NULL, 2, 2, 1, 1, mask, mask);
    b = CreateIcon(NULL, 2, 2, 1, 1, mask, other);
    CHECK(a && b && !equal(a, b));
    CHECK(DestroyIcon(a) && DestroyIcon(b));
    CHECK(SHDefExtractIconW(L"shell32.dll", -4, 0, &a, &c, MAKELONG(32, 16)) == S_OK);
    CHECK(SHDefExtractIconW(L"shell32.dll", 3, 0, &b, NULL, 32) == S_OK);
    CHECK(SHDefExtractIconW(L"shell32.dll", -5, 0, &d, NULL, 32) == S_OK);
    CHECK(equal(a, b) && !equal(a, c) && !equal(a, d));
    CHECK(DestroyIcon(a) && DestroyIcon(b) && DestroyIcon(c) && DestroyIcon(d));
    puts("shell_icon_equal ok");
    puts("PASS shell_icon_equal");
    return 0;
}
