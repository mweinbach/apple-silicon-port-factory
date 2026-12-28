// x64 Win32 guest test. Include crates/port-loader/tests/os_guests on the header path.
// ABI reference: Wine 12.0-rc2 include/gdipluseffects.h and dlls/gdiplus/gdiplus.spec.
// Copyright (C) 2015 Alistair Leslie-Hughes and Wine authors.
// SPDX-License-Identifier: LGPL-2.1-or-later
#undef _WIN32_WINNT
#include "check.h"

#define BIND(ret, symbol, ...)                                               \
    ret(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol)
#define EFFECT(ordinal, symbol, ...) \
    BIND(UINT, symbol, __VA_ARGS__); \
    CHECK((void *)symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))

typedef void *GP;
typedef struct {
    UINT version;
    void *callback;
    BOOL no_thread, no_codecs;
} Startup;
typedef struct {
    float x, y, width, height;
} RectF;
typedef struct {
    UINT count;
    RECT *areas;
} RedEye;
_Static_assert(sizeof(RedEye) == 16, "Win64 RED EYE descriptor");

int main(void) {
    HMODULE dll = LoadLibraryW(L"gdiplus.dll");
    CHECK(dll);
    BIND(UINT, GdiplusStartup, ULONG_PTR *, const Startup *, void *);
    BIND(void, GdiplusShutdown, ULONG_PTR);
    BIND(UINT, GdipCreateBitmapFromScan0, INT, INT, INT, INT, BYTE *, GP *);
    BIND(UINT, GdipBitmapSetPixel, GP, INT, INT, UINT);
    BIND(UINT, GdipBitmapGetPixel, GP, INT, INT, UINT *);
    BIND(UINT, GdipGetImageGraphicsContext, GP, GP *);
    BIND(UINT, GdipDeleteGraphics, GP);
    BIND(UINT, GdipDisposeImage, GP);
    BIND(UINT, GdipCreateImageAttributes, GP *);
    BIND(UINT, GdipDisposeImageAttributes, GP);
    BIND(UINT, GdipGetImageAttributesAdjustedPalette, GP, UINT *, UINT);
    EFFECT(508, GdipSetImageAttributesOutputChannel, GP, UINT, BOOL, UINT);
    EFFECT(509, GdipSetImageAttributesOutputChannelColorProfile, GP, UINT, BOOL, LPCWSTR);
    EFFECT(511, GdipSetImageAttributesThreshold, GP, UINT, BOOL, float);
    EFFECT(512, GdipSetImageAttributesToIdentity, GP, UINT);
    EFFECT(613, GdipCreateEffect, GUID, GP *);
    EFFECT(614, GdipDeleteEffect, GP);
    EFFECT(615, GdipGetEffectParameterSize, GP, UINT *);
    EFFECT(616, GdipGetEffectParameters, GP, UINT *, void *);
    EFFECT(617, GdipSetEffectParameters, GP, const void *, UINT);
    EFFECT(619, GdipBitmapCreateApplyEffect, GP *, INT, GP, RECT *, RECT *, GP *, BOOL, void **, INT *);
    EFFECT(620, GdipBitmapApplyEffect, GP, GP, RECT *, BOOL, void **, INT *);
    EFFECT(621, GdipBitmapGetHistogram, GP, UINT, UINT, UINT *, UINT *, UINT *, UINT *);
    EFFECT(622, GdipBitmapGetHistogramSize, UINT, UINT *);
    EFFECT(623, GdipBitmapConvertFormat, GP, INT, UINT, UINT, const UINT *, float);
    EFFECT(626, GdipDrawImageFX, GP, GP, RectF *, GP, GP, GP, UINT);

    ULONG_PTR token = 0;
    Startup input = {2, NULL, FALSE, FALSE};
    CHECK(GdiplusStartup(&token, &input, NULL) == 0 && token);
    GUID invalid = {0};
    GUID matrix_id = {0x718f2615, 0x7933, 0x40e3, {0xa5, 0x11, 0x5f, 0x68, 0xfe, 0x14, 0xdd, 0x74}};
    GP effect = (GP)1, src = NULL, dst = NULL, gfx = NULL, cropped = NULL;
    CHECK(GdipCreateEffect(invalid, &effect) == 7 && !effect);
    GUID red_id = {0x74d29d05, 0x69a4, 0x4266, {0x95, 0x49, 0x3c, 0xc5, 0x28, 0x36, 0xb6, 0x32}};
    CHECK(GdipCreateEffect(red_id, &effect) == 0 && effect);
    RECT eye = {0, 0, 1, 1};
    RedEye red = {1, &eye};
    CHECK(GdipSetEffectParameters(effect, &red, sizeof(red)) == 0);
    eye.right = 0;
    UINT red_size = 0;
    CHECK(GdipGetEffectParameterSize(effect, &red_size) == 0 && red_size == 32);
    BYTE red_out[34];
    memset(red_out, 0x7b, sizeof(red_out));
    CHECK(GdipGetEffectParameters(effect, &red_size, red_out + 1) == 0);
    memcpy(&red, red_out + 1, sizeof(red));
    CHECK(red.count == 1 && (BYTE *)red.areas == red_out + 17);
    memcpy(&eye, red.areas, sizeof(eye));
    CHECK(eye.right == 1 && red_out[0] == 0x7b && red_out[33] == 0x7b);
    CHECK(GdipDeleteEffect(effect) == 0);
    CHECK(GdipCreateEffect(matrix_id, &effect) == 0 && effect);
    UINT size = 0;
    CHECK(GdipGetEffectParameterSize(effect, &size) == 0 && size == 100);
    float matrix[5][5] = {{0}};
    matrix[0][2] = matrix[2][0] = matrix[1][1] = matrix[3][3] = matrix[4][4] = 1.0f;
    BYTE packed[102];
    memset(packed, 0xa5, sizeof(packed));
    memcpy(packed + 1, matrix, sizeof(matrix));
    CHECK(GdipSetEffectParameters(effect, packed + 1, size - 1) == 2);
    CHECK(GdipSetEffectParameters(effect, packed + 1, size) == 0);
    memset(packed + 1, 0, 100);
    size = 99;
    CHECK(GdipGetEffectParameters(effect, &size, packed + 1) == 2 && size == 99);
    size = 101;
    CHECK(GdipGetEffectParameters(effect, &size, packed + 1) == 0 && size == 100);
    CHECK(!memcmp(matrix, packed + 1, sizeof(matrix)) && packed[0] == 0xa5 && packed[101] == 0xa5);

    CHECK(GdipCreateBitmapFromScan0(2, 1, 0, 0x26200a, NULL, &src) == 0);
    CHECK(GdipBitmapSetPixel(src, 0, 0, 0x80102030u) == 0);
    CHECK(GdipBitmapSetPixel(src, 1, 0, 0xff112233u) == 0);
    UINT a[256], r[256], g[256], b[256], entries = 0;
    CHECK(GdipBitmapGetHistogramSize(10, &entries) == 0 && entries == 256);
    CHECK(GdipBitmapGetHistogram(src, 2, entries, a, r, g, b) == 2);
    CHECK(GdipBitmapGetHistogram(src, 0, entries, a, r, g, b) == 0);
    CHECK(a[128] == 1 && a[255] == 1 && r[16] == 1 && g[32] == 1 && b[48] == 1);
    CHECK(GdipBitmapGetHistogram(src, 1, entries, a, r, g, b) == 0);
    CHECK(a[128] == 1 && r[8] == 1 && g[16] == 1 && b[24] == 1);

    UINT pixel = 0;
    RECT roi = {1, 0, 2, 1}, output = {0};
    CHECK(GdipBitmapCreateApplyEffect(&src, 1, effect, &roi, &output, &cropped, FALSE, NULL, NULL) == 0);
    CHECK(cropped && !memcmp(&output, &roi, sizeof(roi)));
    CHECK(GdipBitmapGetPixel(cropped, 0, 0, &pixel) == 0 && pixel == 0xff332211u);
    CHECK(GdipBitmapGetPixel(src, 1, 0, &pixel) == 0 && pixel == 0xff112233u);
    CHECK(GdipBitmapApplyEffect(src, effect, &roi, FALSE, NULL, NULL) == 0);
    CHECK(GdipBitmapGetPixel(src, 0, 0, &pixel) == 0 && pixel == 0x80102030u);
    CHECK(GdipBitmapGetPixel(src, 1, 0, &pixel) == 0 && pixel == 0xff332211u);
    CHECK(GdipCreateBitmapFromScan0(2, 1, 0, 0x26200a, NULL, &dst) == 0);
    CHECK(GdipGetImageGraphicsContext(dst, &gfx) == 0);
    RectF rect = {1, 0, 1, 1};
    CHECK(GdipDrawImageFX(gfx, src, &rect, NULL, effect, NULL, 2) == 0);
    CHECK(GdipBitmapGetPixel(dst, 1, 0, &pixel) == 0 && pixel == 0xff112233u);
    CHECK(GdipBitmapGetPixel(dst, 0, 0, &pixel) == 0 && pixel == 0);
    GP attr = NULL;
    CHECK(GdipCreateImageAttributes(&attr) == 0);
    CHECK(GdipSetImageAttributesOutputChannelColorProfile(attr, 1, TRUE, NULL) == 2);
    CHECK(GdipSetImageAttributesOutputChannelColorProfile(attr, 1, FALSE, NULL) == 0);
    CHECK(GdipSetImageAttributesThreshold(attr, 0, TRUE, 0.5f) == 0);
    UINT palette[] = {0, 1, 0x417f80ff};
    CHECK(GdipGetImageAttributesAdjustedPalette(attr, palette, 1) == 0 && palette[2] == 0x4100ffff);
    CHECK(GdipSetImageAttributesToIdentity(attr, 1) == 0);
    palette[2] = 0x417f80ff;
    CHECK(GdipGetImageAttributesAdjustedPalette(attr, palette, 1) == 0 && palette[2] == 0x417f80ff);
    CHECK(GdipSetImageAttributesOutputChannel(attr, 1, TRUE, 3) == 0);
    CHECK(GdipDrawImageFX(gfx, src, &rect, NULL, effect, attr, 2) == 0);
    CHECK(GdipBitmapGetPixel(dst, 1, 0, &pixel) == 0 && pixel == 0xff333333u);
    CHECK(GdipDisposeImageAttributes(attr) == 0);
    CHECK(GdipDeleteGraphics(gfx) == 0);
    UINT quantize[] = {1, 3, 0xff102030u, 0, 0xff332211u};
    BYTE unaligned[sizeof(quantize) + 2];
    memset(unaligned, 0xaa, sizeof(unaligned));
    memcpy(unaligned + 1, quantize, sizeof(quantize));
    CHECK(GdipBitmapConvertFormat(src, 0x30402, 1, 0, NULL, 51.0f) == 2);
    CHECK(GdipBitmapConvertFormat(src, 0x30402, 1, 0, (const UINT *)(unaligned + 1), 51.0f) == 0);
    CHECK(unaligned[0] == 0xaa && unaligned[sizeof(unaligned) - 1] == 0xaa);
    memset(unaligned, 0, sizeof(unaligned));
    CHECK(GdipBitmapGetPixel(src, 0, 0, &pixel) == 0 && pixel == 0);
    CHECK(GdipBitmapGetPixel(src, 1, 0, &pixel) == 0 && pixel == 0xff332211u);
    CHECK(GdipBitmapConvertFormat(src, 0x26200a, 0, 0, NULL, 0) == 0);
    CHECK(GdipBitmapGetPixel(src, 1, 0, &pixel) == 0 && pixel == 0xff332211u);
    CHECK(GdipDisposeImage(src) == 0 && GdipDisposeImage(dst) == 0 && GdipDisposeImage(cropped) == 0);
    CHECK(GdipDeleteEffect(effect) == 0);
    GdiplusShutdown(token);
    CHECK(FreeLibrary(dll));
    puts("gdiplus effects OK");
    puts("PASS gdiplus_effects");
    return 0;
}
