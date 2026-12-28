/* Win64 DDI layouts from winddi.h, with no display driver dependency. */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef struct {
    HANDLE cookie, handle, driver, device;
    SIZEL size;
    ULONG bytes;
    void *bits, *scan0;
    LONG delta;
    ULONG unique, format;
    USHORT type, flags;
} Surface;
typedef struct { ULONG unique; RECTL bounds; BYTE mode, full, style, options; } Clip;
typedef struct { ULONG color; void *realized; ULONG flags; } Brush;
typedef struct { ULONG unique, flags; USHORT src, dst; ULONG n, *table; } Xlate;
_Static_assert(sizeof(Surface) == 80 && offsetof(Surface,bits) == 48 && offsetof(Surface,delta) == 64, "SURFOBJ");
_Static_assert(sizeof(Clip) == 24 && sizeof(Brush) == 24 && sizeof(Xlate) == 24, "Win64 DDI");
#define NT(ret, fn, ...) ret (WINAPI *fn)(__VA_ARGS__) = (void *)GetProcAddress(u, "NtGdi" #fn); CHECK(fn)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryA("win32u.dll");
    CHECK(u);
    NT(HANDLE, EngCreateBitmap, SIZEL, LONG, ULONG, ULONG, void *);
    NT(HANDLE, EngCreateDeviceSurface, HANDLE, SIZEL, ULONG);
    NT(HANDLE, EngCreateDeviceBitmap, HANDLE, SIZEL, ULONG);
    NT(Surface *, EngLockSurface, HANDLE);
    NT(void, EngUnlockSurface, Surface *);
    NT(BOOL, EngDeleteSurface, HANDLE);
    NT(BOOL, EngEraseSurface, Surface *, RECTL *, ULONG);
    NT(BOOL, EngCopyBits, Surface *, Surface *, Clip *, Xlate *, RECTL *, POINTL *);
    NT(BOOL, EngPaint, Surface *, Clip *, Brush *, POINTL *, ULONG);
    NT(BOOL, EngBitBlt, Surface *, Surface *, Surface *, Clip *, Xlate *, RECTL *, POINTL *, POINTL *, Brush *, POINTL *, ULONG);
    NT(BOOL, EngStretchBlt, Surface *, Surface *, Surface *, Clip *, Xlate *, void *, POINTL *, RECTL *, RECTL *, POINTL *, ULONG);
    NT(BOOL, EngStretchBltROP, Surface *, Surface *, Surface *, Clip *, Xlate *, void *, POINTL *, RECTL *, RECTL *, POINTL *, ULONG, Brush *, ULONG);
    NT(BOOL, EngTransparentBlt, Surface *, Surface *, Clip *, Xlate *, RECTL *, RECTL *, ULONG, ULONG);
    NT(BOOL, EngAlphaBlend, Surface *, Surface *, Clip *, Xlate *, RECTL *, RECTL *, BLENDFUNCTION *);
    NT(ULONG, XLATEOBJ_iXlate, Xlate *, ULONG);
    SIZEL size = { 4, 2 };
    BYTE guest[10];
    memset(guest, 0x43, sizeof guest);
    CHECK(!EngCreateBitmap(size, 3, 3, 0, guest + 1));
    HANDLE h = EngCreateBitmap(size, 4, 3, 0, guest + 1);
    Surface *dst = EngLockSurface(h);
    CHECK(h && dst && dst->handle == h && dst->bits == guest + 1 && dst->bytes == 8);
    CHECK(dst->delta == -4 && dst->scan0 == guest + 5 && dst->size.cx == 4 && dst->size.cy == 2);
    CHECK(!EngDeleteSurface(h));
    RECTL row = {0,0,4,1}, pair = {0,0,2,1};
    ULONG uniq = dst->unique;
    CHECK(EngEraseSurface(dst, &row, 0x71) && dst->unique != uniq);
    CHECK(!memcmp(guest, "CCCCCqqqqC", 10));
    Clip clip = { .bounds = {1,0,3,1}, .mode = 1 };
    Brush brush = { .color = 0x52 };
    CHECK(EngPaint(dst, &clip, &brush, NULL, 0x0d0d));
    CHECK(!memcmp(guest, "CCCCCqRRqC", 10));
    BYTE srcdata[4] = {1,2,3,4};
    HANDLE source = EngCreateBitmap((SIZEL){4,1}, 4, 3, 1, srcdata);
    Surface *src = EngLockSurface(source);
    CHECK(src && src->delta == 4 && src->bits == srcdata);
    ULONG table[] = {0,5,6,7,8};
    Xlate xlate = { .flags = 2, .n = 4, .table = table };
    POINTL zero = {0,0};
    CHECK(XLATEOBJ_iXlate(&xlate, 1) == 5 && XLATEOBJ_iXlate(&xlate, 4) == ~0u);
    CHECK(!EngCopyBits(dst, src, NULL, &xlate, &row, &zero));
    CHECK(!memcmp(guest, "CCCCCqRRqC", 10));
    xlate.n++;
    CHECK(EngCopyBits(dst, src, NULL, &xlate, &row, &zero));
    CHECK(!memcmp(guest+5, "\5\6\7\10", 4));
    CHECK(EngBitBlt(dst, src, NULL, NULL, NULL, &row, &zero, NULL, NULL, NULL, 0x6666));
    CHECK(!memcmp(guest+5, "\4\4\4\14", 4));
    CHECK(EngStretchBlt(dst, src, NULL, NULL, NULL, NULL, NULL, &row, &pair, NULL, 3));
    CHECK(!memcmp(guest+5, "\1\1\2\2", 4));
    CHECK(EngStretchBltROP(dst, src, NULL, NULL, NULL, NULL, NULL, &row, &pair, NULL, 3, NULL, 0x3333));
    CHECK(!memcmp(guest+5, "\xfe\xfe\xfd\xfd", 4));
    CHECK(EngTransparentBlt(dst, src, NULL, NULL, &row, &row, 2, 0));
    CHECK(!memcmp(guest+5, "\x01\xfe\x03\x04", 4));
    CHECK(guest[0] == 0x43 && guest[9] == 0x43);
    EngUnlockSurface(src);
    EngUnlockSurface(dst);
    CHECK(EngDeleteSurface(source) && EngDeleteSurface(h));
    CHECK(!EngLockSurface(h) && !EngDeleteSurface(h));

    ULONG red = 0x80800000, blue = 0xff0000ff;
    RECTL one = {0,0,1,1};
    size = (SIZEL){1,1};
    source = EngCreateBitmap(size, 4, 6, 1, &red);
    h = EngCreateBitmap(size, 4, 6, 1, &blue);
    src = EngLockSurface(source);
    dst = EngLockSurface(h);
    BLENDFUNCTION blend = { AC_SRC_OVER, 0, 128, AC_SRC_ALPHA };
    CHECK(EngAlphaBlend(dst, src, NULL, NULL, &one, &one, &blend));
    CHECK(blue == 0xff4000bf);
    EngUnlockSurface(src);
    EngUnlockSurface(dst);
    CHECK(EngDeleteSurface(source) && EngDeleteSurface(h));
    for (int i = 0; i != 2; ++i) {
        HANDLE opaque = (HANDLE)(uintptr_t)0x123456789abULL;
        HANDLE device = i ? EngCreateDeviceBitmap(opaque, size, 6) : EngCreateDeviceSurface(opaque, size, 6);
        Surface *s = EngLockSurface(device);
        CHECK(s && s->cookie == opaque && s->type == (i ? 3 : 1));
        CHECK(!s->bits && !s->bytes && !EngEraseSurface(s, &one, 1));
        EngUnlockSurface(s);
        CHECK(EngDeleteSurface(device));
    }
    puts("PASS exception_gdi_surface");
    return 0;
}
