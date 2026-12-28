#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfapi.h>
#include <mfidl.h>
#include <mferror.h>
#include <wmcontainer.h>

#define BIND(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

static const GUID unknown_id = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID activation_id = {
    0x7fee9e9a, 0x4a89, 0x47a6, {0x89, 0x9c, 0xb6, 0xa5, 0x3a, 0x70, 0xfb, 0x67}};
static const GUID stream_id = {0xad4c1b00, 0x4bf7, 0x422f, {0x91, 0x75, 0x75, 0x66, 0x93, 0xd9, 0x13, 0x0d}};
static const GUID sink_id = {0x6ef2a660, 0x47c0, 0x4666, {0xb1, 0x3d, 0xcb, 0xb7, 0x17, 0xf2, 0xfa, 0x2c}};
static const GUID info_id = {0xb1dca5cd, 0xd5da, 0x4451, {0x8e, 0x9e, 0xdb, 0x5c, 0x59, 0x91, 0x4e, 0xad}};
static __typeof__(&CreateStreamOnHGlobal) make_stream;
static HRESULT(WINAPI *wrap_stream)(IStream *, IMFByteStream **);
static IMFActivate *outer;
static IMFByteStream *cached;
static volatile LONG refs = 1, opens, shuts, detaches;
static HRESULT reentrant_result;

static ULONG WINAPI retain(IMFActivate *self) {
    (void)self;
    return InterlockedIncrement(&refs);
}
static ULONG WINAPI release(IMFActivate *self) {
    (void)self;
    return InterlockedDecrement(&refs);
}
static HRESULT WINAPI query(IMFActivate *self, REFIID iid, void **out) {
    if (!iid || !out)
        return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &unknown_id, 16) && memcmp(iid, &activation_id, 16))
        return E_NOINTERFACE;
    retain(self);
    *out = self;
    return S_OK;
}
static HRESULT WINAPI open_stream(IMFActivate *self, REFIID iid, void **out) {
    (void)self;
    if (!iid || !out)
        return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &stream_id, 16))
        return E_NOINTERFACE;
    if (InterlockedIncrement(&opens) == 1) {
        reentrant_result = IMFActivate_ShutdownObject(outer);
        return E_FAIL;
    }
    if (!cached) {
        IStream *memory = NULL;
        HRESULT hr = make_stream(NULL, TRUE, &memory);
        if (FAILED(hr))
            return hr;
        hr = wrap_stream(memory, &cached);
        IStream_Release(memory);
        if (FAILED(hr))
            return hr;
    }
    return IMFByteStream_QueryInterface(cached, iid, out);
}
static HRESULT WINAPI stop_stream(IMFActivate *self) {
    (void)self;
    InterlockedIncrement(&shuts);
    if (cached)
        IMFByteStream_Release(cached);
    cached = NULL;
    return S_OK;
}
static HRESULT WINAPI detach_stream(IMFActivate *self) {
    (void)self;
    InterlockedIncrement(&detaches);
    if (cached)
        IMFByteStream_Release(cached);
    cached = NULL;
    return S_OK;
}
static IMFActivateVtbl methods = {.QueryInterface = query,
                                  .AddRef = retain,
                                  .Release = release,
                                  .ActivateObject = open_stream,
                                  .ShutdownObject = stop_stream,
                                  .DetachObject = detach_stream};
static IMFActivate child = {&methods};

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll"), plat = LoadLibraryW(L"mfplat.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && plat && ole);
    BIND(plat, MFStartup);
    BIND(plat, MFShutdown);
    BIND(plat, MFCreateMediaType);
    BIND(plat, MFInitMediaTypeFromWaveFormatEx);
    wrap_stream = (void *)GetProcAddress(plat, "MFCreateMFByteStreamOnStream");
    CHECK(wrap_stream);
    BIND(ole, CreateStreamOnHGlobal);
    BIND(mf, MFCreateASFContentInfo);
    BIND(mf, MFCreateASFProfile);
    BIND(mf, MFCreateASFMediaSinkActivate);
    BIND(mf, MFCreateASFStreamingMediaSinkActivate);
    make_stream = pCreateStreamOnHGlobal;
    CHECK(pMFStartup(MF_VERSION, MFSTARTUP_LITE) == S_OK);
    IMFASFContentInfo *info = NULL;
    IMFASFProfile *profile = NULL;
    IMFASFStreamConfig *config = NULL;
    IMFMediaType *type = NULL;
    WAVEFORMATEX wave = {WAVE_FORMAT_PCM, 1, 8000, 16000, 2, 16, 0};
    CHECK(pMFCreateMediaType(&type) == S_OK);
    CHECK(pMFInitMediaTypeFromWaveFormatEx(type, &wave, sizeof(wave)) == S_OK);
    CHECK(pMFCreateASFContentInfo(&info) == S_OK);
    CHECK(pMFCreateASFProfile(&profile) == S_OK);
    CHECK(IMFASFProfile_CreateStream(profile, type, &config) == S_OK);
    CHECK(IMFASFStreamConfig_SetStreamNumber(config, 1) == S_OK);
    CHECK(IMFASFProfile_SetStream(profile, config) == S_OK);
    CHECK(IMFASFContentInfo_SetProfile(info, profile) == S_OK);
    IMFASFStreamConfig_Release(config);
    IMFASFProfile_Release(profile);
    IMFMediaType_Release(type);

    /* The file factory must not open a device. All successful activations
       in this probe use the HGlobal-backed IStream supplied above. */
    CHECK(pMFCreateASFMediaSinkActivate(L"NUL", info, &outer) == HRESULT_FROM_WIN32(ERROR_INVALID_NAME));
    CHECK(!outer);
    CHECK(pMFCreateASFStreamingMediaSinkActivate(&child, info, &outer) == S_OK && outer);
    IMFASFContentInfo_Release(info);
    CHECK(!opens && refs == 2);
    CHECK(IMFActivate_SetUINT32(outer, &stream_id, 71) == S_OK);
    IMFMediaSink *first = NULL, *second = NULL;
    CHECK(IMFActivate_ActivateObject(outer, &stream_id, (void **)&first) == E_NOINTERFACE && !first &&
          !opens);
    CHECK(IMFActivate_ActivateObject(outer, &sink_id, (void **)&first) == E_FAIL && !first);
    CHECK(reentrant_result == MF_E_INVALIDREQUEST && opens == 1);
    CHECK(IMFActivate_ActivateObject(outer, &sink_id, (void **)&first) == S_OK && first);
    CHECK(IMFActivate_ActivateObject(outer, &sink_id, (void **)&second) == S_OK && first == second &&
          opens == 2);
    IMFMediaSink_Release(second);
    DWORD count = 0;
    CHECK(IMFMediaSink_GetStreamSinkCount(first, &count) == S_OK && count == 1);
    info = NULL;
    CHECK(IMFActivate_ActivateObject(outer, &info_id, (void **)&info) == S_OK && info);
    IUnknown *identity = NULL;
    CHECK(IMFASFContentInfo_QueryInterface(info, &unknown_id, (void **)&identity) == S_OK);
    CHECK((void *)identity == (void *)first);
    IUnknown_Release(identity);
    IMFASFContentInfo_Release(info);
    CHECK(IMFActivate_DetachObject(outer) == S_OK && detaches == 1 && !cached);
    CHECK(IMFMediaSink_GetStreamSinkCount(first, &count) == S_OK && count == 1);
    CHECK(IMFActivate_ActivateObject(outer, &sink_id, (void **)&second) == S_OK && second != first);
    CHECK(IMFMediaSink_Shutdown(first) == S_OK);
    IMFMediaSink_Release(first);
    CHECK(IMFActivate_ShutdownObject(outer) == S_OK && shuts == 1 && !cached);
    CHECK(IMFMediaSink_GetStreamSinkCount(second, &count) == MF_E_SHUTDOWN);
    IMFMediaSink_Release(second);
    CHECK(IMFActivate_ShutdownObject(outer) == S_OK && shuts == 1);
    UINT32 readback = 0;
    CHECK(IMFActivate_GetUINT32(outer, &stream_id, &readback) == S_OK && readback == 71);
    CHECK(!IMFActivate_Release(outer));
    CHECK(refs == 1 && opens == 3);
    CHECK(pMFShutdown() == S_OK);
    puts("PASS mf_asf_activation");
    return 0;
}
