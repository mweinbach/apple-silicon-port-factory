// x64 GDI+ 1.1 guest for Win64 table ownership, packed ROI effects, the
// ConvertFormat stack float and full-precision bitmap conversion.
// ABI from Wine 12.0-rc2 include/gdipluseffects.h, include/gdipluspixelformats.h,
// dlls/gdiplus/gdiplus.spec and the Windows SDK gdipluseffects.h.
// Copyright (C) 2015 Alistair Leslie-Hughes and Wine authors.
// SPDX-License-Identifier: LGPL-2.1-or-later
#undef _WIN32_WINNT
#include "check.h"

#define BIND(ret, symbol, ...)                                               \
    ret(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol)
#define ENTRY(slot, symbol, ...)     \
    BIND(UINT, symbol, __VA_ARGS__); \
    CHECK((void *)symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(slot)))

typedef void *GP;
typedef struct {
    UINT version;
    GP callback;
    BOOL no_thread, no_codecs;
} Startup;
typedef struct {
    UINT width, height;
    INT stride, format;
    BYTE *scan0;
    ULONG_PTR reserved;
} Bits;
_Static_assert(sizeof(Bits) == 32, "Win64 BitmapData layout");

int main(void) {
    HMODULE dll = LoadLibraryW(L"gdiplus.dll");
    CHECK(dll);
    BIND(UINT, GdiplusStartup, ULONG_PTR *, const Startup *, void *);
    BIND(void, GdiplusShutdown, ULONG_PTR);
    BIND(void, GdipFree, GP);
    CHECK((void *)GdipFree == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(225)));
    BIND(UINT, GdipCreateBitmapFromScan0, INT, INT, INT, INT, BYTE *, GP *);
    BIND(UINT, GdipBitmapGetPixel, GP, INT, INT, UINT *);
    BIND(UINT, GdipDisposeImage, GP);
    ENTRY(39, GdipBitmapLockBits, GP, const RECT *, UINT, INT, Bits *);
    ENTRY(42, GdipBitmapUnlockBits, GP, Bits *);
    ENTRY(280, GdipGetImagePixelFormat, GP, INT *);
    ENTRY(514, GdipSetImagePalette, GP, const UINT *);
    ENTRY(613, GdipCreateEffect, GUID, GP *);
    ENTRY(614, GdipDeleteEffect, GP);
    ENTRY(617, GdipSetEffectParameters, GP, const void *, UINT);
    ENTRY(619, GdipBitmapCreateApplyEffect, GP *, INT, GP, RECT *, RECT *, GP *, BOOL, GP *, INT *);
    ENTRY(620, GdipBitmapApplyEffect, GP, GP, RECT *, BOOL, GP *, INT *);
    ENTRY(623, GdipBitmapConvertFormat, GP, INT, UINT, UINT, const UINT *, float);

    const INT argb = 0x26200a, argb64 = 0x34400d, pargb64 = 0x1c400e, rgb48 = 0x10300c;
    const INT one = 0x30101, four = 0x30402;
    ULONG_PTR token = 0;
    Startup startup = {2, NULL, FALSE, FALSE};
    CHECK(GdiplusStartup(&token, &startup, NULL) == 0 && token);

    // The 7th through 9th arguments return a heap-allocated lookup table.
    GUID brightness = {0xd3a1dbe1, 0x8ec4, 0x4c17, {0x9f, 0x4c, 0xea, 0x97, 0xad, 0x1c, 0x34, 0x3d}};
    GP effect = NULL, image = NULL, processed = NULL;
    CHECK(GdipCreateEffect(brightness, &effect) == 0 && effect);
    INT params[2] = {17, 0};
    CHECK(GdipSetEffectParameters(effect, params, sizeof(params)) == 0);
    UINT src[2] = {0x7f012345u, 0xff88ffffu};
    CHECK(GdipCreateBitmapFromScan0(2, 1, 8, argb, (BYTE *)src, &image) == 0);
    BYTE storage[14];
    memset(storage, 0x5a, sizeof(storage));
    CHECK(GdipBitmapCreateApplyEffect(&image, 1, effect, NULL, NULL, &processed, TRUE, (GP *)(storage + 1),
                                      (INT *)(storage + 9)) == 0);
    BYTE *table = NULL;
    INT size = 0;
    memcpy(&table, storage + 1, sizeof(table));
    memcpy(&size, storage + 9, sizeof(size));
    CHECK(storage[0] == 0x5a && storage[13] == 0x5a && table && size == 1024 && processed);
    UINT pixel = 0;
    CHECK(GdipBitmapGetPixel(processed, 0, 0, &pixel) == 0 && pixel == 0x7f123456u);
    CHECK(GdipBitmapGetPixel(processed, 1, 0, &pixel) == 0 && pixel == 0xff99ffffu);
    for (UINT i = 0; i < 256; i++) {
        UINT raised = i + 17 < 255 ? i + 17 : 255;
        CHECK(table[i] == raised && table[256 + i] == raised && table[512 + i] == raised);
        CHECK(table[768 + i] == i);
    }
    CHECK(GdipBitmapApplyEffect(image, effect, NULL, TRUE, NULL, &size) == 2);
    CHECK(src[0] == 0x7f012345u && size == 1024);
    GdipFree(table);
    CHECK(GdipDisposeImage(processed) == 0 && GdipDisposeImage(image) == 0);

    BYTE packed[] = {0x7b, 0x50, 0x02, 0xae, 0xef};
    UINT palette[] = {0, 3, 0xff000000u, 0xffffffffu, 0xffffffffu};
    params[0] = 255;
    CHECK(GdipSetEffectParameters(effect, params, sizeof(params)) == 0);
    CHECK(GdipCreateBitmapFromScan0(4, 1, 4, four, packed + 1, &image) == 0);
    CHECK(GdipSetImagePalette(image, palette) == 0);
    RECT roi = {1, 0, 4, 1};
    GP aux = NULL;
    CHECK(GdipBitmapApplyEffect(image, effect, &roi, TRUE, &aux, &size) == 0 && aux && size == 1024);
    CHECK(packed[0] == 0x7b && packed[1] == 0x51 && packed[2] == 0x12 && packed[3] == 0xae &&
          packed[4] == 0xef);
    CHECK(GdipDeleteEffect(effect) == 0);
    CHECK(((BYTE *)aux)[1] == 255 && ((BYTE *)aux)[768 + 42] == 42);
    GdipFree(aux);
    CHECK(GdipDisposeImage(image) == 0);

    // Both spiral families should cover exactly half of this gray tile.
    UINT bw[] = {2, 2, 0xff000000u, 0xffffffffu}, gray[64];
    for (UINT i = 0; i < 64; i++)
        gray[i] = 0xff808080u;
    for (UINT dither = 5; dither <= 8; dither++) {
        CHECK(GdipCreateBitmapFromScan0(8, 8, 32, argb, (BYTE *)gray, &image) == 0);
        CHECK(GdipBitmapConvertFormat(image, one, dither, 0, bw, 0.f) == 2);
        CHECK(GdipBitmapConvertFormat(image, one, dither, 2, bw, 0.f) == 0);
        UINT white = 0;
        for (INT y = 0; y < 8; y++)
            for (INT x = 0; x < 8; x++) {
                CHECK(GdipBitmapGetPixel(image, x, y, &pixel) == 0);
                CHECK(pixel == bw[2] || pixel == bw[3]);
                white += pixel == bw[3];
            }
        CHECK(white == 32);
        CHECK(GdipDisposeImage(image) == 0);
    }

    USHORT words[] = {3, 0x1233, 0xffff, 0x5555, 0x1111, 0x2301, 0x3345, 0xffff};
    USHORT expected[] = {1, 0x0611, 0x5555, 0x5555, 0x1111, 0x2301, 0x3345, 0xffff};
    CHECK(GdipCreateBitmapFromScan0(2, 1, 16, argb64, (BYTE *)words, &image) == 0);
    CHECK(GdipBitmapConvertFormat(image, pargb64, 0, 0, NULL, 0.f) == 0);
    INT actual = 0;
    CHECK(GdipGetImagePixelFormat(image, &actual) == 0 && actual == pargb64);
    Bits bits = {0};
    CHECK(GdipBitmapLockBits(image, NULL, 1, pargb64, &bits) == 0 && bits.scan0);
    CHECK(!memcmp(bits.scan0, expected, sizeof(expected)));
    CHECK(GdipBitmapUnlockBits(image, &bits) == 0);
    CHECK(GdipBitmapConvertFormat(image, rgb48, 0, 0, NULL, 0.f) == 0);
    CHECK(GdipBitmapLockBits(image, NULL, 1, rgb48, &bits) == 0 && bits.scan0);
    CHECK(!memcmp(bits.scan0, words, 6) && !memcmp(bits.scan0 + 6, words + 4, 6));
    CHECK(GdipBitmapUnlockBits(image, &bits) == 0);
    CHECK(GdipDisposeImage(image) == 0);

    GdiplusShutdown(token);
    CHECK(FreeLibrary(dll));
    puts("gdiplus extended effects OK");
    puts("PASS gdiplus_extended_effects");
    return 0;
}
