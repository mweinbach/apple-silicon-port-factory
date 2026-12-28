// Win64 memory DC, 13-slot masked transfer and 11-slot parallelogram.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(ret, name, ...)                                            \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(nt, #name); \
    CHECK(name != NULL)
typedef struct {
    void *memory;
    UINT format, width, height, pitch;
    HDC device;
    void *table;
    HDC dc;
    HBITMAP bitmap;
} Backing;
_Static_assert(sizeof(Backing) == 56, "memory DC descriptor");
int main(void) {
    HMODULE nt = LoadLibraryW(L"win32u.dll");
    CHECK(nt);
    BIND(HDC, NtGdiCreateCompatibleDC, HDC);
    BIND(HBITMAP, NtGdiCreateBitmap, INT, INT, UINT, UINT, const BYTE *);
    BIND(BOOL, NtGdiDeleteObjectApp, HGDIOBJ);
    BIND(COLORREF, NtGdiGetPixel, HDC, INT, INT);
    BIND(COLORREF, NtGdiSetPixel, HDC, INT, INT, COLORREF);
    BIND(BOOL, NtGdiMaskBlt, HDC, INT, INT, INT, INT, HDC, INT, INT, HBITMAP, INT, INT, DWORD, DWORD);
    BIND(BOOL, NtGdiPlgBlt, HDC, const POINT *, HDC, INT, INT, INT, INT, HBITMAP, INT, INT, DWORD);
    BIND(LONG, NtGdiDdDDICreateDCFromMemory, void *);
    BIND(LONG, NtGdiDdDDIDestroyDCFromMemory, const void *);
    HDC device = NtGdiCreateCompatibleDC(NULL);
    BYTE bytes[42] = {0};
    BYTE desc[58] = {0};
    bytes[0] = bytes[41] = 0xa9;
    bytes[17] = bytes[37] = 0x29;
    desc[0] = desc[57] = 0x51;
    Backing b = {bytes + 1, 21, 4, 2, 12, device, NULL, NULL, NULL};
    CHECK(device);
    memcpy(desc + 1, &b, sizeof(b));
    CHECK(NtGdiDdDDICreateDCFromMemory(desc + 1) == (LONG)0xc000000d);
    CHECK(!memcmp(desc + 1, &b, sizeof(b)));
    b.pitch = 20;
    memcpy(desc + 1, &b, sizeof(b));
    CHECK(!NtGdiDdDDICreateDCFromMemory(desc + 1));
    memcpy(&b, desc + 1, sizeof(b));
    CHECK(b.dc && b.bitmap);
    CHECK(NtGdiSetPixel(b.dc, 0, 0, 0xff) == 0xff);
    CHECK(NtGdiSetPixel(b.dc, 1, 0, 0xff0000) == 0xff0000);
    CHECK(bytes[3] == 0xff && bytes[5] == 0xff);
    BYTE maskBits[] = {0x40, 0};
    HBITMAP mask = NtGdiCreateBitmap(3, 1, 1, 1, maskBits);
    CHECK(mask);
#define MASK(c) NtGdiMaskBlt(b.dc, 2, 0, 2, 1, b.dc, 0, 0, mask, 1, 0, 0xaacc0020u, (c))
    CHECK(!MASK(0x27) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(NtGdiGetPixel(b.dc, 2, 0) == 0);
    CHECK(MASK(0));
    CHECK(NtGdiGetPixel(b.dc, 2, 0) == 0xff && NtGdiGetPixel(b.dc, 3, 0) == 0);
    POINT target[3] = {{1, 1}, {3, 1}, {1, 2}};
    BYTE points[26] = {0};
    memcpy(points + 1, target, sizeof(target));
#define PLG(c) NtGdiPlgBlt(b.dc, (void *)(points + 1), b.dc, 0, 0, 2, 1, NULL, 0, 0, (c))
    CHECK(!PLG(7) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(NtGdiGetPixel(b.dc, 1, 1) == 0);
    CHECK(PLG(0));
    CHECK(NtGdiGetPixel(b.dc, 1, 1) == 0xff && NtGdiGetPixel(b.dc, 2, 1) == 0xff0000);
    CHECK(bytes[27] == 0xff && bytes[29] == 0xff);
    CHECK(bytes[17] == 0x29 && bytes[37] == 0x29);
    CHECK(bytes[0] == 0xa9 && bytes[41] == 0xa9);
    HANDLE wrong[2] = {device, b.bitmap};
    CHECK(NtGdiDdDDIDestroyDCFromMemory(wrong) == (LONG)0xc000000d);
    CHECK(!NtGdiDdDDIDestroyDCFromMemory(desc + 41));
    CHECK(NtGdiDdDDIDestroyDCFromMemory(desc + 41) == (LONG)0xc000000d);
    CHECK(desc[0] == 0x51 && desc[57] == 0x51);
    CHECK(NtGdiDeleteObjectApp(mask));
    CHECK(NtGdiDeleteObjectApp(device));
    puts("win32u_surface ok");
    puts("PASS win32u_surface");
    return 0;
}
