// All media samples and properties remain in memory. No rendering or sockets.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(module, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)
#define SLOT(p, i, result, ...) ((result(WINAPI *)(void *, ##__VA_ARGS__))((*(void ***)(p))[i]))
#define RELEASE(p) SLOT(p, 2, ULONG)(p)
#define DO(p, i) SLOT(p, i, HRESULT)(p)
#define SETGUID(p, id, v) SLOT(p, 24, HRESULT, const GUID *, const GUID *)(p, &id, &v)
#define SETU(p, id, v) SLOT(p, 21, HRESULT, const GUID *, DWORD)(p, &id, v)
#define QI(p, id, out) SLOT(p, 0, HRESULT, const GUID *, void **)(p, &id, out)
#define NETWORK(id) {id, 0x0505, 0x4c5d, {0xae, 0x71, 0x0a, 0x55, 0x63, 0x44, 0xef, 0xa1}}
static const GUID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID byte_handler = {
    0xbb420aa4, 0x765b, 0x4a1f, {0x91, 0xfe, 0xd6, 0xa8, 0xa1, 0x43, 0x92, 0x4c}};
static const GUID store_iid = {0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}};
static const GUID major = {0x48eba18e, 0xf8c9, 0x4687, {0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f}};
static const GUID subtype = {0xf7e34c9a, 0x42e8, 0x4714, {0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5}};
static const GUID audio = {0x73647561, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
static const GUID aac = {0x1610, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
static const GUID rate = {0x5faeeae7, 0x0290, 0x4c31, {0x9e, 0x8a, 0xc5, 0x34, 0xf6, 0x8d, 0x9d, 0xba}};
static const GUID channels = {0x37e48bf5, 0x645e, 0x4c5b, {0x89, 0xde, 0xad, 0xa9, 0xe2, 0x9b, 0x69, 0x6a}};

static int plugin(HMODULE mf) {
    BIND(mf, HRESULT, MFCreateMP3ByteStreamPlugin, const GUID *, void **);
    void *handler = (void *)1, *identity = NULL;
    CHECK(MFCreateMP3ByteStreamPlugin(NULL, &handler) == E_POINTER && !handler);
    CHECK(MFCreateMP3ByteStreamPlugin(&byte_handler, NULL) == E_POINTER);
    CHECK(MFCreateMP3ByteStreamPlugin(&store_iid, &handler) == E_NOINTERFACE && !handler);
    BYTE out[10];
    memset(out, 0xa5, sizeof(out));
    CHECK(MFCreateMP3ByteStreamPlugin(&byte_handler, (void **)(out + 1)) == S_OK);
    memcpy(&handler, out + 1, sizeof(handler));
    CHECK(handler && out[0] == 0xa5 && out[9] == 0xa5);
    CHECK(QI(handler, unknown, &identity) == S_OK && identity == handler);
    CHECK(RELEASE(identity) == 1);
    ULONGLONG bytes = 17;
    CHECK(SLOT(handler, 6, HRESULT, ULONGLONG *)(handler, &bytes) == E_NOTIMPL && bytes == 17);
    CHECK(RELEASE(handler) == 0);
    return 0;
}

typedef struct {
    GUID fmt;
    DWORD pid;
} Key;
static int property(void *store, GUID guid, WORD vt, ULONGLONG bits) {
    Key key = {guid, 0};
    BYTE value[24] = {0};
    memcpy(value, &vt, 2);
    memcpy(value + 8, &bits, 8);
    CHECK(SLOT(store, 6, HRESULT, const Key *, const BYTE *)(store, &key, value) == S_OK);
    return 0;
}

static int proxy(HMODULE mf, HMODULE propsys) {
    BIND(mf, HRESULT, MFCreateProxyLocator, const WCHAR *, void *, void **);
    BIND(propsys, HRESULT, PSCreateMemoryPropertyStore, const GUID *, void **);
    static const GUID mode = NETWORK(0x3cb1f287), host = NETWORK(0x3cb1f284), port = NETWORK(0x3cb1f288);
    void *store = NULL, *locator = NULL;
    CHECK(PSCreateMemoryPropertyStore(&store_iid, &store) == S_OK && store);
    CHECK(property(store, mode, 3, 2) == 0);
    CHECK(MFCreateProxyLocator(L"https", store, &locator) == (HRESULT)0xc00d4293 && !locator);
    CHECK(property(store, mode, 3, 1) == 0);
    CHECK(property(store, host, 31, (ULONGLONG)L"relay.invalid") == 0);
    CHECK(property(store, port, 3, 3128) == 0);
    CHECK(MFCreateProxyLocator(L"https", store, &locator) == S_OK && locator);
    RELEASE(store);
    CHECK(SLOT(locator, 3, HRESULT, const WCHAR *, const WCHAR *,
               BOOL)(locator, L"media.invalid", L"https://media.invalid/a", FALSE) == S_OK);
    DWORD count = 0;
    CHECK(SLOT(locator, 6, HRESULT, WCHAR *, DWORD *)(locator, NULL, &count) == (HRESULT)0x8007007a);
    static const WCHAR expected[] = L"relay.invalid:3128";
    CHECK(count == sizeof(expected) / sizeof(WCHAR));
    BYTE buffer[sizeof(expected) + 2];
    memset(buffer, 0xa6, sizeof(buffer));
    CHECK(SLOT(locator, 6, HRESULT, WCHAR *, DWORD *)(locator, (WCHAR *)(buffer + 1), &count) == S_OK);
    CHECK(!memcmp(buffer + 1, expected, sizeof(expected)) && buffer[0] == 0xa6 &&
          buffer[sizeof(expected) + 1] == 0xa6);
    CHECK(DO(locator, 4) == S_FALSE);
    CHECK(RELEASE(locator) == 0);
    return 0;
}

static int read_packets(void *reader, const BYTE *payload, DWORD length, LONGLONG duration, int frames) {
    for (int n = 0; n <= frames; n++) {
        DWORD actual = 99, flags = 99;
        LONGLONG time = -1;
        void *packet = NULL;
        CHECK(SLOT(reader, 9, HRESULT, DWORD, DWORD, DWORD *, DWORD *, LONGLONG *,
                   void **)(reader, 0, 0, &actual, &flags, &time, &packet) == S_OK);
        CHECK(!actual);
        if (n == frames) {
            CHECK(flags == 2 && !packet);
            break;
        }
        CHECK(!flags && time == n * duration && packet);
        LONGLONG got = 0;
        CHECK(SLOT(packet, 37, HRESULT, LONGLONG *)(packet, &got) == S_OK && got == duration);
        void *buffer = NULL;
        CHECK(SLOT(packet, 41, HRESULT, void **)(packet, &buffer) == S_OK && buffer);
        DWORD size = 0;
        BYTE *bytes = NULL;
        CHECK(SLOT(buffer, 3, HRESULT, BYTE **, DWORD *, DWORD *)(buffer, &bytes, NULL, &size) == S_OK);
        CHECK(size == length && !memcmp(bytes, payload, length));
        CHECK(DO(buffer, 4) == S_OK);
        RELEASE(buffer);
        RELEASE(packet);
    }
    return 0;
}

static int movie(HMODULE mf, HMODULE plat, HMODULE rw, HMODULE sh) {
    BIND(plat, HRESULT, MFCreateMediaType, void **);
    BIND(plat, HRESULT, MFCreateMemoryBuffer, DWORD, void **);
    BIND(plat, HRESULT, MFCreateSample, void **);
    BIND(plat, HRESULT, MFCreateMFByteStreamOnStream, void *, void **);
    BIND(mf, HRESULT, MFCreateMPEG4MediaSink, void *, void *, void *, void **);
    BIND(mf, HRESULT, MFCreateFMPEG4MediaSink, void *, void *, void *, void **);
    BIND(rw, HRESULT, MFCreateSourceReaderFromByteStream, void *, void *, void **);
    BIND(sh, void *, SHCreateMemStream, const BYTE *, UINT);
    static const BYTE frame[] = {0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c};
    void *type = NULL, *sample = NULL, *buffer = NULL;
    CHECK(MFCreateMediaType(&type) == S_OK && type);
    CHECK(SETGUID(type, major, audio) == S_OK && SETGUID(type, subtype, aac) == S_OK);
    CHECK(SETU(type, rate, 48000) == S_OK && SETU(type, channels, 2) == S_OK);
    CHECK(MFCreateSample(&sample) == S_OK && sample);
    CHECK(MFCreateMemoryBuffer(sizeof(frame), &buffer) == S_OK && buffer);
    BYTE *bytes = NULL;
    CHECK(SLOT(buffer, 3, HRESULT, BYTE **, DWORD *, DWORD *)(buffer, &bytes, NULL, NULL) == S_OK);
    memcpy(bytes, frame, sizeof(frame));
    CHECK(DO(buffer, 4) == S_OK);
    CHECK(SLOT(buffer, 6, HRESULT, DWORD)(buffer, sizeof(frame)) == S_OK);
    CHECK(SLOT(sample, 42, HRESULT, void *)(sample, buffer) == S_OK);
    RELEASE(buffer);
    CHECK(SLOT(sample, 38, HRESULT, LONGLONG)(sample, 213333) == S_OK);
    for (int fragment = 0; fragment < 2; fragment++) {
        void *stream = SHCreateMemStream(NULL, 0), *bs = NULL, *sink = NULL, *track = NULL, *reader = NULL;
        CHECK(stream && MFCreateMFByteStreamOnStream(stream, &bs) == S_OK && bs);
        RELEASE(stream);
        CHECK((fragment ? MFCreateFMPEG4MediaSink : MFCreateMPEG4MediaSink)(bs, NULL, type, &sink) == S_OK &&
              sink);
        CHECK(SLOT(sink, 7, HRESULT, DWORD, void **)(sink, 0, &track) == S_OK && track);
        for (int n = 0; n < 2; n++) {
            CHECK(SLOT(sample, 36, HRESULT, LONGLONG)(sample, n * 213333) == S_OK);
            CHECK(SLOT(track, 10, HRESULT, void *)(track, sample) == S_OK);
        }
        CHECK(SLOT(sink, 12, HRESULT, void *, void *)(sink, NULL, NULL) == S_OK);
        RELEASE(track);
        CHECK(DO(sink, 11) == S_OK);
        RELEASE(sink);
        CHECK(SLOT(bs, 7, HRESULT, ULONGLONG)(bs, 5) == S_OK);
        CHECK(MFCreateSourceReaderFromByteStream(bs, NULL, &reader) == S_OK && reader);
        ULONGLONG saved = 0;
        CHECK(SLOT(bs, 6, HRESULT, ULONGLONG *)(bs, &saved) == S_OK && saved == 5);
        CHECK(read_packets(reader, frame, sizeof(frame), 213333, 2) == 0);
        RELEASE(reader);
        RELEASE(bs);
    }
    RELEASE(sample);
    RELEASE(type);
    BYTE mp3[417] = {0xff, 0xfb, 0x90, 0};
    void *stream = SHCreateMemStream(mp3, sizeof(mp3)), *bs = NULL, *reader = NULL;
    CHECK(stream && MFCreateMFByteStreamOnStream(stream, &bs) == S_OK && bs);
    RELEASE(stream);
    CHECK(MFCreateSourceReaderFromByteStream(bs, NULL, &reader) == S_OK && reader);
    CHECK(read_packets(reader, mp3, sizeof(mp3), 1152LL * 10000000 / 44100, 1) == 0);
    RELEASE(reader);
    RELEASE(bs);
    return 0;
}

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll"), plat = LoadLibraryW(L"mfplat.dll");
    HMODULE rw = LoadLibraryW(L"mfreadwrite.dll"), sh = LoadLibraryW(L"shlwapi.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll"), propsys = LoadLibraryW(L"propsys.dll");
    CHECK(mf && plat && rw && sh && ole && propsys);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(plat, HRESULT, MFStartup, ULONG, DWORD);
    BIND(plat, HRESULT, MFShutdown, void);
    CHECK(SUCCEEDED(CoInitializeEx(NULL, 0)));
    CHECK(MFStartup(0x00020070, 0) == S_OK);
    CHECK(plugin(mf) == 0);
    CHECK(proxy(mf, propsys) == 0);
    CHECK(movie(mf, plat, rw, sh) == 0);
    CHECK(MFShutdown() == S_OK);
    CoUninitialize();
    CHECK(FreeLibrary(propsys) && FreeLibrary(sh) && FreeLibrary(rw));
    CHECK(FreeLibrary(plat) && FreeLibrary(mf) && FreeLibrary(ole));
    puts("mf_movie_guest OK");
    puts("PASS mf_movie_guest");
    return 0;
}
