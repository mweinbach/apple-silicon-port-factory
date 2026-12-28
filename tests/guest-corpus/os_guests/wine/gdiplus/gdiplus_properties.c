// Win64 image metadata, pointer packing, ownership, and real GIF frame selection.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define API(ord, name, ...)                                               \
    int(WINAPI * name)(__VA_ARGS__) = (void *)GetProcAddress(lib, #name); \
    CHECK(name && (void *)name == (void *)GetProcAddress(lib, MAKEINTRESOURCEA(ord)))

typedef struct {
    UINT id, length;
    WORD type;
    void *value;
} PropertyItem;
_Static_assert(sizeof(PropertyItem) == 24 && offsetof(PropertyItem, value) == 16, "Win64 property layout");

typedef struct {
    UINT size, position;
    BYTE *description;
    UINT description_size;
    BYTE *data;
    UINT data_size, cookie;
} ImageItemData;
_Static_assert(sizeof(ImageItemData) == 40 && offsetof(ImageItemData, cookie) == 36, "Win64 raw metadata");

static const BYTE gif[] = "GIF89a\x01\0\x01\0\x80\x01\0\xff\0\0\0\xff\0"
                          "\x21\xff\x0b"
                          "NETSCAPE2.0\x03\x01\x07\0\0"
                          "\x21\xfe\x02"
                          "ab\x01"
                          "c\0"
                          "\x21\xf9\x04\x05\x0a\0\x01\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0"
                          "\x21\xf9\x04\x04\x14\0\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x4c\x01\0\x3b";

int main(void) {
    HMODULE lib = LoadLibraryW(L"gdiplus.dll");
    CHECK(lib);
    API(609, GdiplusStartup, ULONG_PTR *, const void *, void *);
    void(WINAPI * shutdown_gp)(ULONG_PTR) = (void *)GetProcAddress(lib, "GdiplusShutdown");
    CHECK(shutdown_gp);
    API(50, GdipCloneImage, void *, void **);
    API(73, GdipCreateBitmapFromScan0, int, int, int, int, void *, void **);
    API(143, GdipDisposeImage, void *);
    API(230, GdipGetAllPropertyItems, void *, UINT, UINT, void *);
    API(357, GdipGetPropertyCount, void *, UINT *);
    API(358, GdipGetPropertyIdList, void *, UINT, UINT *);
    API(359, GdipGetPropertyItem, void *, UINT, UINT, void *);
    API(360, GdipGetPropertyItemSize, void *, UINT, UINT *);
    API(361, GdipGetPropertySize, void *, UINT *, UINT *);
    API(394, GdipImageGetFrameDimensionsList, void *, GUID *, UINT);
    API(396, GdipImageSelectActiveFrame, void *, const GUID *, UINT);
    API(421, GdipLoadImageFromStream, void *, void **);
    API(456, GdipRemovePropertyItem, void *, UINT);
    API(478, GdipSaveImageToStream, void *, void *, const GUID *, const void *);
    API(563, GdipSetPropertyItem, void *, const void *);
    API(610, GdipFindFirstImageItem, void *, ImageItemData *);
    API(611, GdipFindNextImageItem, void *, ImageItemData *);
    API(612, GdipGetImageItemData, void *, ImageItemData *);

    ULONG_PTR token = 0;
    uint64_t input[3] = {1, 0, 0};
    CHECK(!GdiplusStartup(&token, input, NULL));
    void *h = NULL, *copy = NULL;
    CHECK(!GdipCreateBitmapFromScan0(1, 1, 0, 0x26200a, NULL, &h));
    UINT size = ~0u, count = ~0u;
    BYTE data[172];
    memset(data, 0xc8, sizeof(data));
    CHECK(!GdipGetPropertySize(h, &size, &count) && !size && !count);
    CHECK(GdipGetAllPropertyItems(h, 0, 0, data) == 1);
    CHECK(GdipGetPropertyItemSize(h, 42, &size) == 19 && !size);
    char text[] = "ok";
    UINT number = 0x04030201;
    PropertyItem item = {0x9286, 3, 2, text};
    memcpy(data + 1, &item, sizeof(item));
    CHECK(!GdipSetPropertyItem(h, data + 1));
    text[0] = 'x';
    item = (PropertyItem){~0u, 4, 4, &number};
    CHECK(!GdipSetPropertyItem(h, &item));
    CHECK(!GdipGetPropertySize(h, &size, &count) && size == 55 && count == 2);
    UINT ids[6] = {0};
    CHECK(GdipGetPropertyIdList(h, 1, ids) == 2 && ids[0] == 0);
    CHECK(!GdipGetPropertyIdList(h, 2, ids) && ids[0] == 0x9286 && ids[1] == ~0u);
    memset(data, 0xc8, sizeof(data));
    CHECK(GdipGetAllPropertyItems(h, 54, 2, data + 1) == 2 && data[1] == 0xc8);
    CHECK(!GdipGetAllPropertyItems(h, 55, 2, data + 1));
    memcpy(&item, data + 1, sizeof(item));
    CHECK(item.id == 0x9286 && item.type == 2 && item.length == 3 && item.value == data + 49);
    memcpy(&item, data + 25, sizeof(item));
    CHECK(item.id == ~0u && item.type == 4 && item.length == 4 && item.value == data + 52);
    CHECK(!memcmp(data + 49, "ok\0\x01\x02\x03\x04", 7) && data[56] == 0xc8 && data[0] == 0xc8);
    CHECK(!GdipCloneImage(h, &copy));
    CHECK(!GdipRemovePropertyItem(h, 0x9286));
    CHECK(GdipRemovePropertyItem(h, 0x9286) == 19);
    CHECK(!GdipGetPropertyCount(h, &count) && count == 1);
    CHECK(!GdipDisposeImage(h));
    CHECK(!GdipGetPropertyItemSize(copy, 0x9286, &size) && size == 27);
    CHECK(!GdipGetPropertyItem(copy, 0x9286, size, data + 1));
    memcpy(&item, data + 1, sizeof(item));
    CHECK(item.value == data + 25 && !memcmp(item.value, "ok", 3));
    HMODULE sh = LoadLibraryW(L"shlwapi.dll");
    CHECK(sh);
    void *(WINAPI * mem_stream)(const BYTE *, UINT) = (void *)GetProcAddress(sh, "SHCreateMemStream");
    CHECK(mem_stream);
    void *output = mem_stream(NULL, 0), *loaded = NULL;
    const GUID png = {0x557cf406, 0x1a04, 0x11d3, {0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e}};
    CHECK(output && !GdipSaveImageToStream(copy, output, &png, NULL));
    CHECK(!GdipDisposeImage(copy));
    CHECK(!GdipLoadImageFromStream(output, &loaded));
    CHECK(!GdipGetPropertyItem(loaded, 0x9286, 27, data + 1) && !memcmp(data + 25, "ok", 3));
    CHECK(!GdipDisposeImage(loaded));
    ULONG(WINAPI * release_output)(void *) = (*(void ***)output)[2];
    CHECK(release_output(output) == 0);

    void *stream = mem_stream(gif, sizeof(gif) - 1);
    CHECK(stream && !GdipLoadImageFromStream(stream, &h));
    GUID dim = {0};
    CHECK(!GdipImageGetFrameDimensionsList(h, &dim, 1));
    CHECK(!GdipImageSelectActiveFrame(h, &dim, 1));
    CHECK(!GdipGetPropertySize(h, &size, &count) && size == 166 && count == 6);
    CHECK(!GdipGetPropertyIdList(h, 6, ids));
    const UINT expected[] = {0x5100, 0x9286, 0x5101, 0x5102, 0x5103, 0x5104};
    CHECK(!memcmp(ids, expected, sizeof(ids)));
    CHECK(!GdipGetPropertyItem(h, 0x5100, 32, data));
    const UINT delays[] = {10, 20};
    CHECK(!memcmp(data + 24, delays, 8));
    BYTE name[11] = {0};
    ImageItemData raw = {sizeof(raw), 0, name, sizeof(name), NULL, 0, 0};
    CHECK(!GdipFindFirstImageItem(h, &raw));
    CHECK(raw.data_size == 3 && raw.cookie && !memcmp(name, "NETSCAPE2.0", 11));
    raw.data_size = 0;
    CHECK(!GdipGetImageItemData(h, &raw) && raw.data_size == 3);
    raw.data = data;
    CHECK(!GdipGetImageItemData(h, &raw) && !memcmp(data, "\x01\x07\x00", 3));
    CHECK(GdipFindNextImageItem(h, &raw) == 19);
    CHECK(!GdipDisposeImage(h));
    ULONG(WINAPI * release)(void *) = (*(void ***)stream)[2];
    CHECK(release(stream) == 0);
    shutdown_gp(token);
    CHECK(FreeLibrary(sh) && FreeLibrary(lib));
    puts("gdiplus_properties: OK");
    puts("PASS gdiplus_properties");
    return 0;
}
