// Win64 Media Foundation source-reader smoke test, entirely in memory.
// Include crates/port-loader/tests/os_guests when building this guest.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)
#define SLOT(p, i, result, ...) ((result(WINAPI *)(void *, ##__VA_ARGS__))((*(void ***)(p))[i]))
#define RELEASE(p) SLOT(p, 2, ULONG)(p)

static int verify_wave(HMODULE mf, HMODULE plat, HMODULE rw) {
    static const BYTE wave[] = {'R', 'I', 'F',  'F',  44, 0,    0,    0,    'W',  'A',  'V',  'E',  'f',
                                'm', 't', ' ',  16,   0,  0,    0,    1,    0,    1,    0,    0x40, 0x1f,
                                0,   0,   0x80, 0x3e, 0,  0,    2,    0,    16,   0,    'd',  'a',  't',
                                'a', 8,   0,    0,    0,  0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88};
    HMODULE sh = LoadLibraryW(L"shlwapi.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(sh && ole);
    BIND(sh, void *, SHCreateMemStream, const BYTE *, UINT);
    BIND(plat, HRESULT, MFCreateMFByteStreamOnStream, void *, void **);
    BIND(mf, HRESULT, MFCreateSourceResolver, void **);
    BIND(mf, HRESULT, MFGetSupportedMimeTypes, void *);
    BIND(ole, HRESULT, PropVariantClear, void *);
    BIND(rw, HRESULT, MFCreateSourceReaderFromByteStream, void *, void *, void **);
    CHECK(GetProcAddress(plat, "MFCreateSourceResolver") != NULL);
    CHECK(MFCreateSourceResolver(NULL) == E_POINTER);
    BYTE pv[26];
    memset(pv, 0x5a, sizeof(pv));
    CHECK(MFGetSupportedMimeTypes(pv + 1) == S_OK);
    WORD vt;
    DWORD count;
    memcpy(&vt, pv + 1, 2);
    memcpy(&count, pv + 9, 4);
    CHECK(vt == 0x101f && count >= 2);
    CHECK(PropVariantClear(pv + 1) == S_OK);
    CHECK(pv[0] == 0x5a && pv[25] == 0x5a);
    void *stream = SHCreateMemStream(wave, sizeof(wave));
    void *bs = NULL, *reader = NULL;
    CHECK(stream && MFCreateMFByteStreamOnStream(stream, &bs) == S_OK && bs);
    RELEASE(stream);
    CHECK(MFCreateSourceReaderFromByteStream(bs, NULL, &reader) == S_OK && reader);
    DWORD flags = 0, index = 99;
    int64_t timestamp = -1;
    void *sample = NULL, *buffer = NULL;
    HRESULT(WINAPI * read_sample)(void *, DWORD, DWORD, DWORD *, DWORD *, int64_t *, void **) =
        SLOT(reader, 9, HRESULT, DWORD, DWORD, DWORD *, DWORD *, int64_t *, void **);
    CHECK(read_sample(reader, 0xfffffffdU, 0, &index, &flags, &timestamp, &sample) == S_OK);
    CHECK(index == 0 && flags == 0 && timestamp == 0 && sample != NULL);
    CHECK(SLOT(sample, 41, HRESULT, void **)(sample, &buffer) == S_OK && buffer);
    BYTE *data = NULL;
    DWORD size = 0;
    CHECK(SLOT(buffer, 3, HRESULT, BYTE **, DWORD *, DWORD *)(buffer, &data, NULL, &size) == S_OK);
    CHECK(size == 8 && data && memcmp(data, wave + 44, size) == 0);
    CHECK(SLOT(buffer, 4, HRESULT)(buffer) == S_OK);
    RELEASE(buffer);
    RELEASE(sample);
    sample = NULL;
    CHECK(read_sample(reader, 0xfffffffdU, 0, &index, &flags, &timestamp, &sample) == S_OK);
    CHECK(index == 0 && (flags & 2) && sample == NULL);
    RELEASE(reader);
    RELEASE(bs);
    CHECK(FreeLibrary(ole) && FreeLibrary(sh));
    return 0;
}

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE plat = LoadLibraryW(L"mfplat.dll");
    HMODULE rw = LoadLibraryW(L"mfreadwrite.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && plat && rw && ole);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    CHECK(SUCCEEDED(CoInitializeEx(NULL, 0)));
    BIND(plat, HRESULT, MFStartup, ULONG, DWORD);
    BIND(plat, HRESULT, MFShutdown, void);
    CHECK(MFStartup(0x00020070, 0) == S_OK);
    CHECK(verify_wave(mf, plat, rw) == 0);
    CHECK(MFShutdown() == S_OK);
    CoUninitialize();
    CHECK(FreeLibrary(rw) && FreeLibrary(plat) && FreeLibrary(mf) && FreeLibrary(ole));
    puts("mf_guest OK");
    puts("PASS mf");
    return 0;
}
