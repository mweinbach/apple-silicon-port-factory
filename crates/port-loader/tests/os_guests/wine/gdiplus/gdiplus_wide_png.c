// Close the loop from a GDI+ negative-stride bitmap through PNG and WIC.
// Preserve low channel bits, invisible RGB, unaligned buffers and row order.
#undef _WIN32_WINNT
#include "check.h"

#define GP(ord, name, ...)                                                \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))
#define METHOD(obj, slot) ((*(void ***)(obj))[slot])
static void release(void *p) {
    ULONG(WINAPI * drop)(void *) = METHOD(p, 2);
    drop(p);
}

int main(void) {
    HMODULE lib = LoadLibraryA("gdiplus.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    HMODULE wic = LoadLibraryA("windowscodecs.dll");
    CHECK(lib && ole && wic);
    HRESULT(WINAPI * new_stream)(HGLOBAL, BOOL, void **) =
        (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    HRESULT(WINAPI * new_factory)(UINT, void **) =
        (void *)GetProcAddress(wic, "WICCreateImagingFactory_Proxy");
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(new_stream && new_factory && shutdown_gp);
    GP(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    GP(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    GP(478, GdipSaveImageToStream, void *, void *, const GUID *, const void *);
    GP(143, GdipDisposeImage, void *);
    ULONG_PTR token = 0;
    uint64_t startup[3] = {2, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL));
    void *factory = NULL;
    CHECK(new_factory(0x236, &factory) == S_OK && factory);
    HRESULT(WINAPI * decode)(void *, void *, const GUID *, UINT, void **) = METHOD(factory, 4);
    GUID png = {0x557cf406, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}};
    static const WORD bgra[2][4] = {{0x3412, 0xabcd, 0x0001, 0}, {0xff01, 0x0200, 0x43de, 0x0101}};
    for (int alpha = 0; alpha <= 1; ++alpha) {
        BYTE input[25], original[25], output[18];
        const UINT row = alpha ? 8 : 6;
        memset(input, 0xa5, sizeof(input));
        memcpy(input + 13, bgra[0], row);
        memcpy(input + 1, bgra[1], row);
        memcpy(original, input, sizeof(input));
        void *bitmap = NULL, *stream = NULL;
        CHECK(!GdipCreateBitmapFromScan0(1, 2, -12, alpha ? 0x34400d : 0x10300c, input + 13, &bitmap));
        CHECK(new_stream(NULL, TRUE, &stream) == S_OK && stream);
        CHECK(!GdipSaveImageToStream(bitmap, stream, &png, NULL));
        CHECK(!GdipDisposeImage(bitmap));
        CHECK(!memcmp(input, original, sizeof(input)));
        HRESULT(WINAPI * seek)(void *, LONGLONG, DWORD, ULONGLONG *) = METHOD(stream, 5);
        CHECK(seek(stream, 0, 0, NULL) == S_OK);
        BYTE head[26] = {0};
        ULONG bytes = 0;
        HRESULT(WINAPI * read_data)(void *, void *, ULONG, ULONG *) = METHOD(stream, 3);
        CHECK(read_data(stream, head, sizeof(head), &bytes) == S_OK && bytes == sizeof(head));
        CHECK(!memcmp(head, "\211PNG\r\n\032\n", 8) && !memcmp(head + 12, "IHDR", 4));
        CHECK(head[19] == 1 && head[23] == 2 && head[24] == 16 && head[25] == (alpha ? 6 : 2));
        CHECK(seek(stream, 0, 0, NULL) == S_OK);
        void *decoder = NULL, *frame = NULL;
        CHECK(decode(factory, stream, NULL, 1, &decoder) == S_OK && decoder);
        HRESULT(WINAPI * get_frame)(void *, UINT, void **) = METHOD(decoder, 13);
        CHECK(get_frame(decoder, 0, &frame) == S_OK && frame);
        GUID format = {0};
        HRESULT(WINAPI * get_format)(void *, GUID *) = METHOD(frame, 4);
        CHECK(get_format(frame, &format) == S_OK);
        GUID expected = {0x6fddc324,
                         0x4e03,
                         0x4bfe,
                         {0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9, (BYTE)(alpha ? 0x16 : 0x15)}};
        CHECK(!memcmp(&format, &expected, sizeof(format)));
        HRESULT(WINAPI * copy_pixels)(void *, const void *, UINT, UINT, BYTE *) = METHOD(frame, 7);
        memset(output, 0x7b, sizeof(output));
        CHECK(copy_pixels(frame, NULL, row, 2 * row, output + 1) == S_OK);
        for (UINT i = 0; i < 2; ++i) {
            const WORD rgba[4] = {bgra[i][2], bgra[i][1], bgra[i][0], bgra[i][3]};
            CHECK(!memcmp(output + 1 + i * row, rgba, row));
        }
        CHECK(output[0] == 0x7b && output[1 + 2 * row] == 0x7b);
        release(frame);
        release(decoder);
        release(stream);
    }
    release(factory);
    shutdown_gp(token);
    puts("verified RGB48 and RGBA64 PNG words through GDI+ and WIC");
    puts("PASS gdiplus_wide_png");
    return 0;
}
