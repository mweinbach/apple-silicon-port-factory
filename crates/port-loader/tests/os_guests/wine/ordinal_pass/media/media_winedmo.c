// Wine 12 include/wine/winedmo.h. The only input is the private PCM array.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfobjects.h>
#include <mediaobj.h>

struct input {
    LONG (__cdecl *seek)(struct input *, UINT64 *);
    LONG (__cdecl *read)(struct input *, BYTE *, ULONG *);
    UINT64 offset;
};
static const BYTE wave[] = {
    'R','I','F','F',44,0,0,0,'W','A','V','E','f','m','t',' ',16,0,0,0,
    1,0,1,0,64,31,0,0,128,62,0,0,2,0,16,0,'d','a','t','a',8,0,0,0,9,8,7,6,5,4,3,2
};
static LONG __cdecl seek_cb(struct input *stream, UINT64 *position) {
    if (*position > sizeof(wave)) return (LONG)0xc000000d;
    stream->offset = *position;
    return 0;
}
static LONG __cdecl read_cb(struct input *stream, BYTE *bytes, ULONG *count) {
    size_t left = sizeof(wave) - stream->offset;
    if (*count > left) *count = (ULONG)left;
    memcpy(bytes, wave + stream->offset, *count);
    stream->offset += *count;
    return 0;
}
#define DMO(name, ...) LONG (__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(dll, "winedmo_demuxer_" #name); CHECK(name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"winedmo.dll");
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(dll && mf && crt);
    DMO(check, const char *);
    DMO(create, const WCHAR *, struct input *, UINT64, INT64 *, UINT *, WCHAR *, UINT64 *);
    DMO(destroy, UINT64 *);
    DMO(stream_type, UINT64, UINT, GUID *, void **);
    DMO(stream_name, UINT64, UINT, WCHAR *, UINT);
    DMO(stream_lang, UINT64, UINT, WCHAR *, UINT);
    DMO(read, UINT64, UINT *, DMO_OUTPUT_DATA_BUFFER *, UINT *);
    DMO(seek, UINT64, INT64);
    HRESULT (WINAPI *allocate)(DWORD, IMFMediaBuffer **) = (void *)GetProcAddress(mf, "MFCreateMemoryBuffer");
    HRESULT (WINAPI *wrap)(IMFSample *, IMFMediaBuffer *, DWORD, IMediaBuffer **) =
        (void *)GetProcAddress(mf, "MFCreateLegacyMediaBufferOnMFMediaBuffer");
    void (__cdecl *release)(void *) = (void *)GetProcAddress(crt, "free");
    CHECK(allocate && wrap && release);
    CHECK(check("audio/wav") == 0 && check("text/plain") == (LONG)0xc00000bb);
    struct input input = {seek_cb, read_cb, 0};
    UINT64 id = 0;
    INT64 duration = -1;
    UINT count = 0;
    WCHAR mime[256];
    CHECK(create(NULL, &input, sizeof(wave), &duration, &count, mime, &id) == 0);
    CHECK(id && count == 1 && duration == 5000 && !wcscmp(mime, L"audio/wav"));
    WCHAR text[4] = {0x1234};
    CHECK(stream_name(id, 0, text, 4) == (LONG)0xc0000225 && text[0] == 0x1234);
    CHECK(stream_lang(id, 0, text, 4) == (LONG)0xc0000225 && text[0] == 0x1234);
    GUID major = {0};
    void *fmt = NULL;
    CHECK(stream_type(id, 1, &major, &fmt) == (LONG)0xc000000d && !fmt && !major.Data1);
    CHECK(stream_type(id, 0, &major, &fmt) == 0 && major.Data1 == 0x73647561 && fmt);
    CHECK(!memcmp(fmt, wave + 20, 16));
    release(fmt);
    IMFMediaBuffer *storage = NULL;
    DMO_OUTPUT_DATA_BUFFER output = {0};
    CHECK(allocate(32, &storage) == S_OK && wrap(NULL, storage, 0, &output.pBuffer) == S_OK);
    UINT index = 77, size = 77;
    CHECK(read(id, &index, &output, &size) == 0 && index == 0 && size == 8);
    CHECK(output.dwStatus == 7 && !output.rtTimestamp && output.rtTimelength == 5000);
    BYTE *data = NULL;
    DWORD length = 0;
    CHECK(IMediaBuffer_GetBufferAndLength(output.pBuffer, &data, &length) == S_OK);
    CHECK(length == 8 && !memcmp(data, wave + 44, length));
    CHECK(read(id, &index, &output, &size) == (LONG)0xc0000011);
    CHECK(seek(id, 0) == 0 && read(id, &index, &output, &size) == 0 && size == 8);
    IMediaBuffer_Release(output.pBuffer);
    IMFMediaBuffer_Release(storage);
    CHECK(destroy(&id) == 0 && !id && destroy(&id) == 0);
    puts("PASS media_winedmo");
    return 0;
}
