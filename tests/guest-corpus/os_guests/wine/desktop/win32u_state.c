// Standalone x64 guest. Loads only the runtime's builtins.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(ret, name, ...)                                             \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)

static int gdi(HMODULE mod) {
    BIND(HDC, NtGdiCreateCompatibleDC, HDC);
    BIND(BOOL, NtGdiDeleteObjectApp, HGDIOBJ);
    BIND(INT, NtGdiSaveDC, HDC);
    BIND(BOOL, NtGdiRestoreDC, HDC, INT);
    BIND(BOOL, NtGdiSetMiterLimit, HDC, DWORD, FLOAT *);
    BIND(BOOL, NtGdiGetMiterLimit, HDC, FLOAT *);
    BIND(HBITMAP, NtGdiCreateBitmap, INT, INT, UINT, UINT, const BYTE *);
    BIND(LONG, NtGdiGetBitmapBits, HBITMAP, LONG, void *);
    BIND(BOOL, NtGdiSetBitmapDimension, HBITMAP, INT, INT, SIZE *);
    BIND(BOOL, NtGdiGetBitmapDimension, HBITMAP, SIZE *);
    BIND(HPALETTE, NtGdiCreatePaletteInternal, const void *, UINT);
    BIND(LONG, NtGdiDoPalette, HGDIOBJ, WORD, WORD, void *, DWORD, BOOL);
    BIND(HPALETTE, NtUserSelectPalette, HDC, HPALETTE, WORD);
    BIND(HGDIOBJ, NtGdiGetDCObject, HDC, UINT);
    BYTE buf[10];
    HDC dc = NtGdiCreateCompatibleDC(NULL);
    CHECK(dc);
    CHECK(NtGdiSaveDC(dc) == 1);
    FLOAT old;
    // The native syscall accepts raw integer bits, including values below 1.
    CHECK(NtGdiSetMiterLimit(dc, 0x3f000000u, &old) && old == 10.0f);
    CHECK(NtGdiGetMiterLimit(dc, &old) && old == 0.5f);
    CHECK(NtGdiRestoreDC(dc, -1));
    CHECK(NtGdiGetMiterLimit(dc, &old) && old == 10.0f);
    CHECK(!NtGdiRestoreDC(dc, -1));
    const BYTE bits[4] = {0x81, 0x80, 0xe1, 0};
    HBITMAP bitmap = NtGdiCreateBitmap(9, 2, 1, 1, bits);
    CHECK(bitmap);
    memset(buf, 0xcc, sizeof(buf));
    CHECK(NtGdiGetBitmapBits(bitmap, 0, NULL) == 4);
    CHECK(NtGdiGetBitmapBits(bitmap, 4, buf + 1) == 4);
    CHECK(!memcmp(buf + 1, bits, 4) && buf[0] == 0xcc && buf[5] == 0xcc);
    CHECK(NtGdiSetBitmapDimension(bitmap, -9, 22, NULL));
    CHECK(NtGdiGetBitmapDimension(bitmap, (SIZE *)(buf + 1)));
    SIZE dim;
    memcpy(&dim, buf + 1, sizeof(dim));
    CHECK(dim.cx == -9 && dim.cy == 22 && buf[0] == 0xcc && buf[9] == 0xcc);
    CHECK(NtGdiDeleteObjectApp(bitmap));
    CHECK(!NtGdiGetBitmapDimension(bitmap, (SIZE *)(buf + 1)));
    const DWORD palette[] = {0x00010300, 0x112233, 0x344556};
    HPALETTE pal = NtGdiCreatePaletteInternal(palette, 2);
    CHECK(pal);
    HPALETTE original = NtUserSelectPalette(dc, pal, 0);
    CHECK(original && NtGdiGetDCObject(dc, 0x080000) == (HGDIOBJ)pal);
    CHECK(NtGdiDoPalette(pal, 0, 3, buf + 1, 2, FALSE) == 2);
    CHECK(!memcmp(buf + 1, palette + 1, 8) && buf[0] == 0xcc && buf[9] == 0xcc);
    CHECK(NtGdiDoPalette(pal, 0, 1, buf + 5, 1, TRUE) == 1);
    CHECK(NtGdiDoPalette(pal, 0, 1, buf + 1, 2, FALSE) == 1);
    CHECK(!memcmp(buf + 1, buf + 5, 4));
    CHECK(NtUserSelectPalette(dc, original, 1) == pal);
    CHECK(NtGdiDeleteObjectApp(pal));
    CHECK(NtGdiDeleteObjectApp(dc));
    return 0;
}

static int user(HMODULE mod) {
    BIND(HDWP, NtUserBeginDeferWindowPos, INT);
    BIND(HDWP, NtUserDeferWindowPosAndBand, HDWP, HWND, HWND, INT, INT, INT, INT, UINT, UINT, UINT);
    BIND(BOOL, NtUserEndDeferWindowPosEx, HDWP, BOOL);
    BIND(LONG, NtUserBuildNameList, HWINSTA, UINT, BYTE *, UINT *);
    BIND(HANDLE, NtUserCreateInputContext, ULONG_PTR);
    BIND(ULONG_PTR, NtUserQueryInputContext, HANDLE, UINT);
    BIND(BOOL, NtUserDestroyInputContext, HANDLE);
    BIND(ULONG_PTR, NtUserGetThreadState, UINT);
    BIND(LPARAM, NtUserSetMessageExtraInfo, LPARAM);
    HDWP batch = NtUserBeginDeferWindowPos(1);
    CHECK(batch);
    // The tenth Win64 argument must survive the second narrow stack slot.
    SetLastError(0);
    CHECK(!NtUserDeferWindowPosAndBand(batch, NULL, NULL, 0, 0, 0, 0, 0, 0, 1));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(NtUserEndDeferWindowPosEx(batch, FALSE));
    CHECK(!NtUserEndDeferWindowPosEx(batch, FALSE));
    BYTE data[28];
    memset(data, 0xcc, sizeof(data));
    UINT needed = 99;
    CHECK(NtUserBuildNameList(NULL, 11, data + 1, &needed) == (LONG)0xc0000023u);
    CHECK(needed == 26 && data[1] == 10 && data[11] == 0xcc);
    CHECK(!NtUserBuildNameList(NULL, 26, data + 1, &needed));
    CHECK(!memcmp(data + 9, L"WinSta0\0", 18));
    CHECK(data[0] == 0xcc && data[27] == 0xcc);
    LPARAM old = NtUserSetMessageExtraInfo(0x12345678abcdLL);
    CHECK(NtUserGetThreadState(7) == 0x12345678abcdLL);
    NtUserSetMessageExtraInfo(old);
    CHECK(!NtUserCreateInputContext(0) && GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE h = NtUserCreateInputContext(0x12345678);
    CHECK(h && NtUserQueryInputContext(h, 0) == GetCurrentProcessId());
    CHECK(NtUserQueryInputContext(h, 1) == GetCurrentThreadId());
    CHECK(NtUserDestroyInputContext(h));
    CHECK(!NtUserQueryInputContext(h, 1) && GetLastError() == ERROR_INVALID_HANDLE);
    return 0;
}

int main(void) {
    HMODULE mod = LoadLibraryW(L"win32u.dll");
    CHECK(mod);
    CHECK(!gdi(mod));
    CHECK(!user(mod));
    puts("win32u_state ok");
    puts("PASS win32u_state");
    return 0;
}
