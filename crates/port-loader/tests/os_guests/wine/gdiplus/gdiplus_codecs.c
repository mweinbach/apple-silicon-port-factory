// Win64 decoder catalog, DIB AND mask, and lazy ICO frame handling.
#undef _WIN32_WINNT
#include "check.h"
#define GP(ord, name, ...)                                                \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))
typedef struct {
    GUID clsid, format;
    WCHAR *name, *dll, *description, *extensions, *mime;
    UINT flags, version, count, size;
    BYTE *signature, *mask;
} Codec;
_Static_assert(sizeof(Codec) == 104, "Win64 ImageCodecInfo layout");

int main(void) {
    HMODULE lib = LoadLibraryA("gdiplus.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(lib && ole);
    HRESULT(WINAPI * new_stream)(HGLOBAL, BOOL, void **) =
        (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(new_stream && shutdown_gp);
    GP(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    GP(269, GdipGetImageDecoders, UINT, UINT, void *);
    GP(270, GdipGetImageDecodersSize, UINT *, UINT *);
    GP(421, GdipLoadImageFromStream, void *, void **);
    GP(392, GdipImageGetFrameCount, void *, const GUID *, UINT *);
    GP(394, GdipImageGetFrameDimensionsList, void *, GUID *, UINT);
    GP(396, GdipImageSelectActiveFrame, void *, const GUID *, UINT);
    GP(281, GdipGetImageRawFormat, void *, GUID *);
    GP(285, GdipGetImageWidth, void *, UINT *);
    GP(38, GdipBitmapGetPixel, void *, int, int, UINT *);
    GP(143, GdipDisposeImage, void *);
    ULONG_PTR token = 0;
    uint64_t startup[3] = {2, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL));
    UINT count = 0, size = 0;
    CHECK(!GdipGetImageDecodersSize(&count, &size) && count == 8);
    BYTE storage[4096];
    CHECK(size >= sizeof(Codec) * count && size < sizeof(storage) - 1);
    memset(storage, 0x5a, sizeof(storage));
    CHECK(GdipGetImageDecoders(count, size - 1, storage + 1) == 5);
    CHECK(!GdipGetImageDecoders(count, size, storage + 1));
    CHECK(storage[0] == 0x5a && storage[1 + size] == 0x5a);
    DWORD seen = 0;
    for (UINT i = 0; i < count; ++i) {
        Codec c;
        memcpy(&c, storage + 1 + i * sizeof(Codec), sizeof(c));
        UINT n = c.clsid.Data1 - 0x557cf400;
        CHECK(n < 8 && !(seen & (1u << n)) && !c.dll);
        seen |= 1u << n;
        CHECK(c.flags == ((n == 3 || n == 4) ? 0x1000au : (n == 7 ? 0x10006u : 0x10007u)));
        CHECK((uintptr_t)c.signature >= (uintptr_t)(storage + 1 + count * sizeof(Codec)));
        CHECK((uintptr_t)c.mask + c.size * c.count <= (uintptr_t)(storage + 1 + size));
        if (n == 4) {
            static const BYTE wmf[] = {0xd7, 0xcd, 0xc6, 0x9a, 1, 0, 9, 0, 2, 0, 9, 0};
            CHECK(c.count == 3 && c.size == 4 && !memcmp(c.signature, wmf, sizeof(wmf)));
        }
    }
    CHECK(seen == 0xff);

    // Two-resolution hand-built icon. The first payload is a 2x1 DIB with
    // the second pixel masked off. The second is a 1x1, alpha=1 PNG.
    const BYTE png[] = {137, 80,  78,  71,  13, 10,  26,  10, 0,  0,  0,   13, 73,  72,  68,  82,  0, 0,
                        0,   1,   0,   0,   0,  1,   8,   6,  0,  0,  0,   31, 21,  196, 137, 0,   0, 0,
                        13,  73,  68,  65,  84, 120, 156, 99, 48, 9,  171, 96, 4,   0,   2,   200, 1, 4,
                        10,  112, 229, 214, 0,  0,   0,   0,  73, 69, 78,  68, 174, 66,  96,  130};
    BYTE icon[90 + sizeof(png)];
    memset(icon, 0, sizeof(icon));
    icon[2] = 1;
    icon[4] = 2;
    icon[6] = 2;
    icon[7] = 1;
    icon[10] = 1;
    icon[12] = 24;
    icon[14] = 52;
    icon[18] = 38;
    icon[22] = 1;
    icon[23] = 1;
    icon[26] = 1;
    icon[28] = 32;
    icon[30] = (BYTE)sizeof(png);
    icon[34] = 90;
    icon[38] = 40;
    icon[42] = 2;
    icon[46] = 2;
    icon[50] = 1;
    icon[52] = 24;
    icon[78] = 0x33;
    icon[79] = 0x22;
    icon[80] = 0x11;
    icon[81] = 3;
    icon[82] = 2;
    icon[83] = 1;
    icon[86] = 0x40;
    memcpy(icon + 90, png, sizeof(png));
    for (int damaged = 0; damaged < 2; ++damaged) {
        if (damaged)
            memset(icon + 34, 0xff, 4);
        void *stream = NULL, *image = NULL;
        CHECK(new_stream(NULL, TRUE, &stream) == S_OK && stream);
        HRESULT(WINAPI * write_data)(void *, const void *, ULONG, ULONG *) = (*(void ***)stream)[4];
        ULONG(WINAPI * release)(void *) = (*(void ***)stream)[2];
        ULONG n = 0;
        CHECK(write_data(stream, icon, sizeof(icon), &n) == S_OK && n == sizeof(icon));
        CHECK(!GdipLoadImageFromStream(stream, &image) && image);
        CHECK(!release(stream));
        GUID dimension = {0};
        CHECK(!GdipGetImageRawFormat(image, &dimension) && dimension.Data1 == 0xb96b3cb5);
        CHECK(!GdipImageGetFrameDimensionsList(image, &dimension, 1) && dimension.Data1 == 0x84236f7b);
        CHECK(!GdipImageGetFrameCount(image, &dimension, &count) && count == 2);
        UINT color = 0, width = 0;
        CHECK(!GdipBitmapGetPixel(image, 0, 0, &color) && color == 0xff112233);
        CHECK(!GdipBitmapGetPixel(image, 1, 0, &color) && !color);
        CHECK(GdipImageSelectActiveFrame(image, &dimension, 1) == (damaged ? 13 : 0));
        CHECK(!GdipGetImageWidth(image, &width) && width == (damaged ? 2u : 1u));
        CHECK(!GdipBitmapGetPixel(image, 0, 0, &color) && color == (damaged ? 0xff112233u : 0x01345678u));
        CHECK(GdipImageSelectActiveFrame(image, &dimension, 2) == 2);
        CHECK(!GdipDisposeImage(image));
    }
    shutdown_gp(token);
    puts("verified decoder-only metadata, 2 ICO resolutions, and invalid frame rollback");
    puts("PASS gdiplus_codecs");
    return 0;
}
