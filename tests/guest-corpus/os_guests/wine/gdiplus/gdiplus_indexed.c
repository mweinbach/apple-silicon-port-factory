// Win64 indexed BMP/PNG round trips over real IStream, plus an interlaced GIF.
#undef _WIN32_WINNT
#include "check.h"

#define API(ord, name, ...)                                               \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))

typedef struct {
    UINT width, height;
    int stride, format;
    BYTE *scan0;
    ULONG_PTR reserved;
} BitmapData;
_Static_assert(sizeof(BitmapData) == 32, "Win64 BitmapData");

int main(void) {
    HMODULE lib = LoadLibraryW(L"gdiplus.dll");
    HMODULE sh = LoadLibraryW(L"shlwapi.dll");
    CHECK(lib && sh);
    void *(WINAPI * stream)(const BYTE *, UINT) = (void *)GetProcAddress(sh, "SHCreateMemStream");
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(stream && shutdown_gp);
    API(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    API(38, GdipBitmapGetPixel, void *, int, int, UINT *);
    API(39, GdipBitmapLockBits, void *, const void *, UINT, int, BitmapData *);
    API(41, GdipBitmapSetResolution, void *, float, float);
    API(42, GdipBitmapUnlockBits, void *, BitmapData *);
    API(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    API(143, GdipDisposeImage, void *);
    API(277, GdipGetImageHorizontalResolution, void *, float *);
    API(278, GdipGetImagePalette, void *, void *, int);
    API(279, GdipGetImagePaletteSize, void *, int *);
    API(280, GdipGetImagePixelFormat, void *, int *);
    API(284, GdipGetImageVerticalResolution, void *, float *);
    API(421, GdipLoadImageFromStream, void *, void **);
    API(478, GdipSaveImageToStream, void *, void *, const GUID *, const void *);
    API(514, GdipSetImagePalette, void *, const void *);

    ULONG_PTR token = 0;
    uint64_t input[3] = {1, 0, 0};
    CHECK(!GdiplusStartup(&token, input, NULL));
    const GUID codecs[] = {{0x557cf400, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}},
                           {0x557cf406, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}}};
    const int formats[] = {0x30101, 0x30402, 0x30803};
    BYTE packed[][8] = {{0x40, 0, 0, 0xed, 0xa0, 0, 0, 0xad},
                        {1, 0, 0, 0xed, 0x10, 0x10, 0, 0xad},
                        {0, 1, 0, 0xed, 1, 0, 1, 0xad}};
    UINT palette[4] = {0, 2, 0xff123456, 0xff123456};
    const UINT changed[4] = {0, 2, 0xff123456, 0xffabcdef};
    for (int i = 0; i < 3; ++i) {
        void *bitmap = NULL;
        CHECK(!GdipCreateBitmapFromScan0(3, 2, -4, formats[i], packed[i] + 4, &bitmap));
        CHECK(!GdipSetImagePalette(bitmap, palette));
        CHECK(!GdipBitmapSetResolution(bitmap, 150.f, 125.f));
        for (int j = 0; j < 2; ++j) {
            void *s = stream(NULL, 0);
            void *decoded = NULL;
            CHECK(s && !GdipSaveImageToStream(bitmap, s, &codecs[j], NULL));
            CHECK(!GdipLoadImageFromStream(s, &decoded));
            ULONG(WINAPI * release)(void *) = (*(void ***)s)[2];
            CHECK(release(s) == 0);
            int size = 0, fmt = 0;
            UINT colors[4] = {0};
            float x = 0, y = 0;
            CHECK(!GdipGetImagePixelFormat(decoded, &fmt) && fmt == formats[i]);
            CHECK(!GdipGetImagePaletteSize(decoded, &size) && size == 16);
            CHECK(!GdipGetImagePalette(decoded, colors, size) && !memcmp(colors, palette, 16));
            CHECK(!GdipGetImageHorizontalResolution(decoded, &x) && x > 149.98f && x < 150.02f);
            CHECK(!GdipGetImageVerticalResolution(decoded, &y) && y > 124.98f && y < 125.02f);
            BitmapData lock = {0};
            CHECK(!GdipBitmapLockBits(decoded, NULL, 1, fmt, &lock));
            CHECK(lock.width == 3 && lock.height == 2 && lock.format == fmt && lock.scan0 &&
                  lock.stride == 4);
            CHECK(!memcmp(lock.scan0, packed[i] + 4, i + 1));
            CHECK(!memcmp(lock.scan0 + lock.stride, packed[i], i + 1));
            CHECK(!GdipBitmapUnlockBits(decoded, &lock));
            CHECK(!GdipSetImagePalette(decoded, changed));
            for (int row = 0; row < 2; ++row) {
                for (int col = 0; col < 3; ++col) {
                    UINT color = 0;
                    CHECK(!GdipBitmapGetPixel(decoded, col, row, &color));
                    CHECK(color == changed[2 + ((col + row + 1) & 1)]);
                }
            }
            CHECK(!GdipDisposeImage(decoded));
        }
        CHECK(!GdipDisposeImage(bitmap));
    }

    static const BYTE gif[] = {'G', 'I', 'F', '8',  '9',  'a', 2,  0,  5,  0,  0x80, 0,    0, 0,   0, 0,
                               255, 255, 255, 0x21, 0xf9, 4,   1,  0,  0,  2,  0,    0x2c, 0, 0,   0, 0,
                               2,   0,   5,   0,    0xc1, 0,   1,  2,  3,  4,  5,    6,    7, 8,   9, 10,
                               11,  2,   1,   4,    7,    67,  80, 12, 69, 17, 12,   81,   0, 0x3b};
    void *s = stream(gif, sizeof(gif)), *image = NULL;
    CHECK(s && !GdipLoadImageFromStream(s, &image));
    ULONG(WINAPI * release)(void *) = (*(void ***)s)[2];
    CHECK(release(s) == 0);
    const UINT expected[] = {1, 4, 0xff000102, 0xff030405, 0x00060708, 0xff090a0b};
    const int indices[] = {0, 1, 2, 0, 1, 2, 1, 0, 0, 2};
    UINT colors[6];
    int fmt = 0;
    CHECK(!GdipGetImagePixelFormat(image, &fmt) && fmt == 0x30803);
    CHECK(!GdipGetImagePalette(image, colors, sizeof(colors)));
    CHECK(!memcmp(colors, expected, sizeof(colors)));
    for (int i = 0; i < 10; ++i) {
        UINT pixel = 0;
        CHECK(!GdipBitmapGetPixel(image, i % 2, i / 2, &pixel) && pixel == expected[indices[i] + 2]);
    }
    CHECK(!GdipDisposeImage(image));
    shutdown_gp(token);
    CHECK(FreeLibrary(sh) && FreeLibrary(lib));
    puts("gdiplus_indexed: OK");
    puts("PASS gdiplus_indexed");
    return 0;
}
