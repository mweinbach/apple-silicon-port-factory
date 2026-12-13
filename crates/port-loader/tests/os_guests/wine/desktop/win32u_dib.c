// Standalone 16-slot x64 guest for checked Win32k DIB transfers.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(ret, name, ...)                                             \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)

int main(void) {
    HMODULE mod = LoadLibraryW(L"win32u.dll");
    CHECK(mod);
    BIND(HDC, NtGdiCreateCompatibleDC, HDC);
    BIND(HBITMAP, NtGdiCreateBitmap, INT, INT, UINT, UINT, const void *);
    BIND(HBITMAP, NtGdiSelectBitmap, HDC, HBITMAP);
    BIND(BOOL, NtGdiDeleteObjectApp, HGDIOBJ);
    BIND(COLORREF, NtGdiGetPixel, HDC, INT, INT);
    BIND(HBITMAP, NtGdiCreateDIBitmapInternal, HDC, INT, INT, DWORD, const void *, const BYTE *, UINT, UINT,
         UINT, ULONG, HANDLE);
    BIND(INT, NtGdiGetDIBitsInternal, HDC, HBITMAP, UINT, UINT, void *, BYTE *, UINT, UINT, UINT);
    BIND(INT, NtGdiSetDIBitsToDeviceInternal, HDC, INT, INT, DWORD, DWORD, INT, INT, UINT, UINT, const void *,
         const BYTE *, UINT, UINT, UINT, BOOL, HANDLE);
    BIND(INT, NtGdiStretchDIBitsInternal, HDC, INT, INT, INT, INT, INT, INT, INT, INT, const void *,
         const BYTE *, UINT, DWORD, UINT, UINT, HANDLE);

    HDC dc = NtGdiCreateCompatibleDC(NULL);
    HBITMAP dst = NtGdiCreateBitmap(4, 1, 1, 32, NULL);
    CHECK(dc && dst);
    HBITMAP old = NtGdiSelectBitmap(dc, dst);
    CHECK(old);
    const UINT descriptor[] = {40, 2, 1, 0x200001, BI_RGB, 8, 0, 0, 0, 0};
    const BYTE pixels[] = {255, 0, 0, 0, 0, 0, 255, 0};
    BYTE storage[42], result[10];
    memset(storage, 0x44, sizeof(storage));
    memset(result, 0x55, sizeof(result));
    BYTE *bmi = storage + 1;
    memcpy(bmi, descriptor, 40);

    CHECK(!NtGdiCreateDIBitmapInternal(dc, 2, 1, CBM_INIT, pixels, bmi, 0, 40, 7, 0, NULL));
    CHECK(!NtGdiCreateDIBitmapInternal(dc, 2, 1, CBM_INIT, pixels, bmi, 0, 40, 8, 1, NULL));
    HBITMAP src = NtGdiCreateDIBitmapInternal(dc, 2, 1, CBM_INIT, pixels, bmi, 0, 40, 8, 0, NULL);
    CHECK(src);
    CHECK(!NtGdiGetDIBitsInternal(dc, src, 0, 1, result + 1, bmi, 0, 8, 39));
    CHECK(result[1] == 0x55 && result[8] == 0x55);
    CHECK(NtGdiGetDIBitsInternal(dc, src, 0, 1, result + 1, bmi, 0, 8, 40) == 1);
    CHECK(!memcmp(result + 1, pixels, 3) && !memcmp(result + 5, pixels + 4, 3));
    CHECK(result[0] == 0x55 && result[9] == 0x55);

#define PUT(b, i, x) \
    NtGdiSetDIBitsToDeviceInternal(dc, 1, 0, 2, 1, 0, 0, 0, 1, pixels, bmi, 0, (b), (i), FALSE, (x))
    CHECK(!PUT(7, 40, NULL));
    CHECK(!PUT(8, 39, NULL));
    CHECK(!PUT(8, 40, src));
    CHECK(NtGdiGetPixel(dc, 1, 0) == 0);
    CHECK(PUT(8, 40, NULL) == 1);
    CHECK(NtGdiGetPixel(dc, 1, 0) == RGB(0, 0, 255));
    CHECK(NtGdiGetPixel(dc, 2, 0) == RGB(255, 0, 0));

#define STRETCH(i, b, x) \
    NtGdiStretchDIBitsInternal(dc, 0, 0, 4, 1, 0, 0, 2, 1, pixels, bmi, 0, SRCCOPY, (i), (b), (x))
    CHECK(!STRETCH(39, 8, NULL));
    CHECK(!STRETCH(40, 7, NULL));
    CHECK(!STRETCH(40, 8, src));
    CHECK(NtGdiGetPixel(dc, 0, 0) == 0);
    CHECK(STRETCH(40, 8, NULL) == 1);
    CHECK(NtGdiGetPixel(dc, 0, 0) == RGB(0, 0, 255));
    CHECK(NtGdiGetPixel(dc, 3, 0) == RGB(255, 0, 0));
    CHECK(storage[0] == 0x44 && storage[41] == 0x44);
    CHECK(NtGdiSelectBitmap(dc, old) == dst);
    CHECK(NtGdiDeleteObjectApp(src));
    CHECK(NtGdiDeleteObjectApp(dst));
    CHECK(NtGdiDeleteObjectApp(dc));
    puts("win32u_dib ok");
    puts("PASS win32u_dib");
    return 0;
}
