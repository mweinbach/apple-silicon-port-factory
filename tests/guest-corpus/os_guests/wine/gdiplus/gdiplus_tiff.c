// Validate the self-contained Win64 TIFF parameter list and read each
// compression tag from the actual IStream bytes before GDI+ reopens it.
#undef _WIN32_WINNT
#include "check.h"

#define GP(ord, name, ...)                                                \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))
#define METHOD(obj, slot) ((*(void ***)(obj))[slot])

static unsigned get16(const BYTE *p, int big) {
    return p[big] | ((unsigned)p[!big] << 8);
}
static unsigned get32(const BYTE *p, int big) {
    return get16(p + 2 * big, big) | (get16(p + 2 * !big, big) << 16);
}
static unsigned compression(const BYTE *data, ULONG len) {
    if (len < 10 || data[0] != data[1] || (data[0] != 'I' && data[0] != 'M'))
        return 0;
    int big = data[0] == 'M';
    unsigned pos = get32(data + 4, big);
    if (get16(data + 2, big) != 42 || pos > len - 2)
        return 0;
    unsigned entries = get16(data + pos, big);
    pos += 2;
    if (entries > (len - pos) / 12)
        return 0;
    for (unsigned i = 0; i < entries; ++i, pos += 12) {
        if (get16(data + pos, big) == 259 && get16(data + pos + 2, big) == 3 &&
            get32(data + pos + 4, big) == 1)
            return get16(data + pos + 8, big);
    }
    return 0;
}

typedef struct {
    GUID id;
    UINT count, type;
    void *data;
} Option;
int main(void) {
    HMODULE lib = LoadLibraryA("gdiplus.dll"), ole = LoadLibraryA("ole32.dll");
    CHECK(lib && ole);
    HRESULT(WINAPI * new_stream)(HGLOBAL, BOOL, void **) =
        (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(new_stream && shutdown_gp && sizeof(Option) == 32);
    GP(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    GP(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    GP(250, GdipGetEncoderParameterListSize, void *, const GUID *, UINT *);
    GP(249, GdipGetEncoderParameterList, void *, const GUID *, UINT, void *);
    GP(478, GdipSaveImageToStream, void *, void *, const GUID *, const void *);
    GP(421, GdipLoadImageFromStream, void *, void **);
    GP(38, GdipBitmapGetPixel, void *, int, int, DWORD *);
    GP(143, GdipDisposeImage, void *);
    ULONG_PTR token = 0;
    uint64_t startup[3] = {2, 0, 0};
    CHECK(!GdiplusStartup(&token, startup, NULL));
    GUID tiff = {0x557cf405, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}};
    GUID codec_opt = {0xe09d739d, 0xccd4, 0x44ee, {0x8e, 0xba, 0x3f, 0xbf, 0x8b, 0xe4, 0xfc, 0x58}};
    BYTE pixels[8] = {0xf0, 0, 0, 0, 0x0f, 0, 0, 0};
    void *image = NULL, *rgb = NULL;
    CHECK(!GdipCreateBitmapFromScan0(8, 2, 4, 0x30101, pixels, &image));
    CHECK(!GdipCreateBitmapFromScan0(8, 2, 0, 0x26200a, NULL, &rgb));
    UINT size = 0;
    CHECK(!GdipGetEncoderParameterListSize(image, &tiff, &size) && size == 96);
    BYTE bytes[98], *args = bytes + 1;
    memset(bytes, 0x5a, sizeof(bytes));
    CHECK(GdipGetEncoderParameterList(image, &tiff, size - 1, args) == 5);
    CHECK(bytes[1] == 0x5a && bytes[96] == 0x5a);
    CHECK(!GdipGetEncoderParameterList(image, &tiff, size, args));
    CHECK(bytes[0] == 0x5a && bytes[97] == 0x5a && get32(args, 0) == 2);
    Option opt, multi;
    memcpy(&opt, args + 8, 32);
    memcpy(&multi, args + 40, 32);
    const UINT choices[] = {2, 3, 4, 5, 6};
    CHECK(opt.count == 5 && opt.type == 4 && !memcmp(&opt.id, &codec_opt, sizeof(GUID)));
    CHECK(opt.data == args + 72 && !memcmp(opt.data, choices, sizeof(choices)));
    CHECK(multi.data == args + 92 && multi.count == 1 && multi.type == 4 && get32(multi.data, 0) == 18);
    const UINT tags[] = {5, 3, 4, 32773, 1};
    const UINT one = 1;
    memcpy(args, &one, 4);
    opt.count = 1;
    memcpy(args + 8, &opt, 32);
    for (UINT i = 0; i < 5; ++i) {
        void *stream = NULL, *decoded = NULL;
        CHECK(new_stream(NULL, TRUE, &stream) == S_OK && stream);
        UINT invalid = 7;
        memcpy(opt.data, &invalid, 4);
        CHECK(GdipSaveImageToStream(image, stream, &tiff, args) == 2);
        memcpy(opt.data, choices + i, 4);
        if (i == 1 || i == 2)
            CHECK(GdipSaveImageToStream(rgb, stream, &tiff, args) == 2);
        CHECK(!GdipSaveImageToStream(image, stream, &tiff, args));
        HRESULT(WINAPI * seek)(void *, LONGLONG, DWORD, ULONGLONG *) = METHOD(stream, 5);
        HRESULT(WINAPI * read_data)(void *, void *, ULONG, ULONG *) = METHOD(stream, 3);
        ULONG(WINAPI * drop)(void *) = METHOD(stream, 2);
        CHECK(seek(stream, 0, 0, NULL) == S_OK);
        BYTE payload[4096];
        ULONG count = 0;
        CHECK(SUCCEEDED(read_data(stream, payload, sizeof(payload), &count)));
        CHECK(compression(payload, count) == tags[i]);
        CHECK(seek(stream, 0, 0, NULL) == S_OK);
        CHECK(!GdipLoadImageFromStream(stream, &decoded) && decoded);
        DWORD white = 0, black = 0;
        CHECK(!GdipBitmapGetPixel(decoded, 2, 0, &white) && white == 0xffffffff);
        CHECK(!GdipBitmapGetPixel(decoded, 2, 1, &black) && black == 0xff000000);
        CHECK(!GdipDisposeImage(decoded));
        drop(stream);
    }
    CHECK(!GdipDisposeImage(rgb));
    CHECK(!GdipDisposeImage(image));
    shutdown_gp(token);
    puts("verified all five TIFF compression modes and malformed encoder options");
    puts("PASS gdiplus_tiff");
    return 0;
}
