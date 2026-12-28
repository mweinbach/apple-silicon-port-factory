// Standalone x64 smoke for the existing-sink writer and ADTS packetizer.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(module, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)
#define SLOT(p, i, result, ...) ((result(WINAPI *)(void *, ##__VA_ARGS__))((*(void ***)(p))[i]))
#define RELEASE(p) SLOT(p, 2, ULONG)(p)
#define SETGUID(p, id, val) SLOT(p, 24, HRESULT, const GUID *, const GUID *)(p, &id, &val)
#define SETDWORD(p, id, val) SLOT(p, 21, HRESULT, const GUID *, DWORD)(p, &id, val)

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll"), plat = LoadLibraryW(L"mfplat.dll");
    HMODULE rw = LoadLibraryW(L"mfreadwrite.dll"), ole = LoadLibraryW(L"ole32.dll");
    HMODULE sh = LoadLibraryW(L"shlwapi.dll");
    CHECK(mf && plat && rw && ole && sh);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(plat, HRESULT, MFStartup, ULONG, DWORD);
    BIND(plat, HRESULT, MFShutdown, void);
    BIND(plat, HRESULT, MFCreateMediaType, void **);
    BIND(plat, HRESULT, MFCreateSample, void **);
    BIND(plat, HRESULT, MFCreateMemoryBuffer, DWORD, void **);
    BIND(plat, HRESULT, MFCreateMFByteStreamOnStream, void *, void **);
    BIND(sh, void *, SHCreateMemStream, const BYTE *, UINT);
    BIND(mf, HRESULT, MFCreateTranscodeProfile, void **);
    BIND(mf, HRESULT, MFCreateADTSMediaSink, void *, void *, void **);
    BIND(rw, HRESULT, MFCreateSinkWriterFromMediaSink, void *, void *, void **);
    CHECK(SUCCEEDED(CoInitializeEx(NULL, 0)));
    CHECK(MFStartup(0x00020070, 0) == S_OK);
    static const GUID major = {0x48eba18e, 0xf8c9, 0x4687, {0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f}};
    static const GUID subtype = {
        0xf7e34c9a, 0x42e8, 0x4714, {0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5}};
    static const GUID audio = {0x73647561, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
    static const GUID aac = {0x1610, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
    static const GUID payload = {
        0xbfbabe79, 0x7434, 0x4d1c, {0x94, 0xf0, 0x72, 0xa3, 0xb9, 0xe1, 0x71, 0x88}};
    static const GUID config = {0xb6bc765f, 0x4c3b, 0x40a4, {0xbd, 0x51, 0x25, 0x35, 0xb6, 0x6f, 0xe0, 0x9d}};
    void *profile = NULL, *mt = NULL, *attrs = NULL;
    CHECK(MFCreateTranscodeProfile(&profile) == S_OK && profile);
    CHECK(MFCreateMediaType(&mt) == S_OK && mt);
    CHECK(SETGUID(mt, major, audio) == S_OK && SETGUID(mt, subtype, aac) == S_OK);
    CHECK(SETDWORD(mt, payload, 0) == S_OK);
    BYTE asc[14] = {0};
    asc[12] = 0x12;
    asc[13] = 0x10;
    CHECK(SLOT(mt, 26, HRESULT, const GUID *, const BYTE *, DWORD)(mt, &config, asc, sizeof(asc)) == S_OK);
    CHECK(SLOT(profile, 3, HRESULT, void *)(profile, mt) == S_OK);
    CHECK(SLOT(profile, 4, HRESULT, void **)(profile, &attrs) == S_OK && attrs == mt);
    RELEASE(attrs);
    RELEASE(profile);

    void *stream = SHCreateMemStream(NULL, 0), *bs = NULL;
    CHECK(stream && MFCreateMFByteStreamOnStream(stream, &bs) == S_OK && bs);
    RELEASE(stream);
    void *sink = NULL, *writer = NULL, *sample = NULL, *buffer = NULL;
    CHECK(MFCreateADTSMediaSink(bs, mt, &sink) == S_OK && sink);
    CHECK(MFCreateSinkWriterFromMediaSink(NULL, NULL, &writer) == E_INVALIDARG && !writer);
    CHECK(MFCreateSinkWriterFromMediaSink(sink, NULL, &writer) == S_OK && writer);
    CHECK(SLOT(writer, 4, HRESULT, DWORD, void *, void *)(writer, 0, mt, NULL) == S_OK);
    RELEASE(mt);
    CHECK(MFCreateSample(&sample) == S_OK && sample);
    CHECK(MFCreateMemoryBuffer(4, &buffer) == S_OK && buffer);
    BYTE *data = NULL;
    CHECK(SLOT(buffer, 3, HRESULT, BYTE **, DWORD *, DWORD *)(buffer, &data, NULL, NULL) == S_OK);
    static const BYTE expected[] = {0xff, 0xf1, 0x50, 0x80, 0x01, 0x7f, 0xfc, 1, 2, 3, 4};
    memcpy(data, expected + 7, 4);
    CHECK(SLOT(buffer, 4, HRESULT)(buffer) == S_OK);
    CHECK(SLOT(buffer, 6, HRESULT, DWORD)(buffer, 4) == S_OK);
    CHECK(SLOT(sample, 42, HRESULT, void *)(sample, buffer) == S_OK);
    CHECK(SLOT(sample, 36, HRESULT, int64_t)(sample, 3000) == S_OK);
    RELEASE(buffer);
    CHECK(SLOT(writer, 6, HRESULT, DWORD, void *)(writer, 0, sample) == (HRESULT)0xc00d36b2);
    CHECK(SLOT(writer, 5, HRESULT)(writer) == S_OK);
    CHECK(SLOT(writer, 6, HRESULT, DWORD, void *)(writer, 0, sample) == S_OK);
    RELEASE(sample);
    BYTE stats[114];
    memset(stats, 0x7f, sizeof(stats));
    DWORD size = 112;
    memcpy(stats + 1, &size, 4);
    CHECK(SLOT(writer, 13, HRESULT, DWORD, void *)(writer, 0, stats + 1) == S_OK);
    uint64_t count = 0;
    memcpy(&count, stats + 89, 8);
    CHECK(stats[0] == 0x7f && stats[113] == 0x7f && count == 4);
    CHECK(SLOT(writer, 11, HRESULT)(writer) == S_OK);
    RELEASE(writer);
    CHECK(SLOT(bs, 7, HRESULT, uint64_t)(bs, 0) == S_OK);
    BYTE readback[16] = {0};
    DWORD got = 0;
    CHECK(SLOT(bs, 9, HRESULT, BYTE *, DWORD, DWORD *)(bs, readback, sizeof(readback), &got) == S_OK);
    CHECK(got == sizeof(expected) && memcmp(readback, expected, got) == 0);
    CHECK(SLOT(sink, 11, HRESULT)(sink) == S_OK);
    RELEASE(sink);
    RELEASE(bs);
    CHECK(MFShutdown() == S_OK);
    CoUninitialize();
    CHECK(FreeLibrary(sh) && FreeLibrary(ole) && FreeLibrary(rw) && FreeLibrary(plat) && FreeLibrary(mf));
    puts("mf_writers_guest OK");
    puts("PASS mf_writers");
    return 0;
}
