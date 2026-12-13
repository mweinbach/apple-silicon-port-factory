#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfapi.h>
#include <mfidl.h>

typedef HRESULT(WINAPI *MakeBitmap)(const BITMAPINFOHEADER *, UINT32, DWORD, DWORD, MFVideoInterlaceMode,
                                    UINT64, DWORD, DWORD, DWORD, IMFVideoMediaType **);
typedef HRESULT(WINAPI *CreateAllocator)(REFIID, void **);
typedef HRESULT(WINAPI *CreateProfile)(void **);
typedef HRESULT(WINAPI *CreateSinkActivation)(IMFActivate **);
typedef HRESULT(WINAPI *CreateAttrs)(IMFAttributes **, UINT32);
typedef HRESULT(WINAPI *CreateStream)(HGLOBAL, BOOL, IStream **);
typedef HRESULT(WINAPI *WrapStream)(IStream *, IMFByteStream **);
typedef HRESULT(WINAPI *Start)(ULONG, DWORD);
typedef HRESULT(WINAPI *Stop)(void);

/* The MinGW mfidl.h has only the forward declaration of IMFTranscodeProfile.
 * Slot order and MF_TRANSCODE_SINK_INFO layout come from the Windows SDK. */
typedef struct {
    DWORD video_id;
    IMFMediaType *video;
    DWORD audio_id;
    IMFMediaType *audio;
} SinkInfo;
typedef HRESULT(WINAPI *Method)(void *, void *);
static HRESULT invoke(void *object, int slot, void *arg) {
    Method *methods = *(Method **)object;
    return methods[slot](object, arg);
}

static const GUID alloc_iid = {0x545b3a48, 0x3283, 0x4f62, {0x86, 0x6f, 0xa6, 0x2d, 0x8f, 0x59, 0x8f, 0x9f}};
static const GUID callback_iid = {
    0x992388b4, 0x3372, 0x4f67, {0x8b, 0x6f, 0xc8, 0x4c, 0x07, 0x1f, 0x47, 0x51}};
static const GUID provider_iid = {
    0x8cffcd2e, 0x5a03, 0x4a3a, {0xaf, 0xf7, 0xed, 0xcd, 0x10, 0x7c, 0x62, 0x0e}};
static const GUID sink_iid = {0x6ef2a660, 0x47c0, 0x4666, {0xb1, 0x3d, 0xcb, 0xb7, 0x17, 0xf2, 0xfa, 0x2c}};
static const GUID activate_iid = {
    0x7fee9e9a, 0x4a89, 0x47a6, {0x89, 0x9c, 0xb6, 0xa5, 0x3a, 0x70, 0xfb, 0x67}};
static const GUID stream_iid = {0xad4c1b00, 0x4bf7, 0x422f, {0x91, 0x75, 0x75, 0x66, 0x93, 0xd9, 0x13, 0x0d}};
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID container_key = {
    0x150ff23f, 0x4abc, 0x478b, {0xac, 0x4f, 0xe1, 0x91, 0x6f, 0xba, 0x1c, 0xca}};
static const GUID container_mp3 = {
    0xe438b912, 0x83f1, 0x4de6, {0x9e, 0x3a, 0x9f, 0xfb, 0xc6, 0xdd, 0x24, 0xd1}};
static const GUID subtype_key = {
    0xf7e34c9a, 0x42e8, 0x4714, {0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5}};
static const GUID mp3 = {0x55, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};

static IMFByteStream *bytes;
static ULONG refs = 1, activations;
static ULONG WINAPI add(IMFActivate *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI release(IMFActivate *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI query(IMFActivate *self, REFIID iid, void **result) {
    *result = NULL;
    if (memcmp(iid, &unknown_iid, sizeof(GUID)) && memcmp(iid, &activate_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    *result = self;
    add(self);
    return S_OK;
}
static HRESULT WINAPI create_bytes(IMFActivate *self, REFIID iid, void **result) {
    (void)self;
    ++activations;
    *result = NULL;
    if (memcmp(iid, &stream_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    IMFByteStream_AddRef(bytes);
    *result = bytes;
    return S_OK;
}
static HRESULT WINAPI clear(IMFActivate *self) {
    (void)self;
    return S_OK;
}
static IMFActivateVtbl stream_vtable = {.QueryInterface = query,
                                        .AddRef = add,
                                        .Release = release,
                                        .ActivateObject = create_bytes,
                                        .ShutdownObject = clear,
                                        .DetachObject = clear};
static IMFActivate stream_factory = {&stream_vtable};

int main(void) {
    HMODULE plat = LoadLibraryA("mfplat.dll"), mf = LoadLibraryA("mf.dll"), ole = LoadLibraryA("ole32.dll");
    CHECK(plat && mf && ole);
    Start start = (Start)GetProcAddress(plat, "MFStartup");
    Stop stop = (Stop)GetProcAddress(plat, "MFShutdown");
    MakeBitmap bitmap = (MakeBitmap)GetProcAddress(plat, "MFCreateVideoMediaTypeFromBitMapInfoHeaderEx");
    CreateAllocator allocator = (CreateAllocator)GetProcAddress(plat, "MFCreateVideoSampleAllocatorEx");
    CreateProfile profile = (CreateProfile)GetProcAddress(mf, "MFCreateTranscodeProfile");
    CreateSinkActivation activation =
        (CreateSinkActivation)GetProcAddress(mf, "MFCreateTranscodeSinkActivate");
    CreateAttrs attributes = (CreateAttrs)GetProcAddress(plat, "MFCreateAttributes");
    CreateStream stream = (CreateStream)GetProcAddress(ole, "CreateStreamOnHGlobal");
    WrapStream wrap = (WrapStream)GetProcAddress(plat, "MFCreateMFByteStreamOnStream");
    CHECK(start && stop && bitmap && allocator && profile && activation && attributes && stream && wrap);
    CHECK(start(MF_VERSION, 0) == S_OK);
    BITMAPINFOHEADER header = {0};
    header.biSize = sizeof(header);
    header.biWidth = 16;
    header.biHeight = -8;
    header.biPlanes = 1;
    header.biBitCount = 32;
    IMFVideoMediaType *video = NULL;
    CHECK(bitmap(&header, sizeof(header), 1, 1, MFVideoInterlace_Progressive, 0, 30, 1, 0, &video) == S_OK);
    IMFVideoSampleAllocatorEx *a = NULL;
    IMFVideoSampleAllocatorCallback *cb = NULL;
    CHECK(allocator(&alloc_iid, (void **)&a) == S_OK);
    CHECK(IMFVideoSampleAllocatorEx_QueryInterface(a, &callback_iid, (void **)&cb) == S_OK);
    CHECK(IMFVideoSampleAllocatorEx_InitializeSampleAllocatorEx(a, 1, 2, NULL, (IMFMediaType *)video) ==
          S_OK);
    LONG free_count = -1;
    CHECK(IMFVideoSampleAllocatorCallback_GetFreeSampleCount(cb, &free_count) == S_OK && free_count == 1);
    IMFSample *first = NULL, *second = NULL, *extra = NULL;
    CHECK(IMFVideoSampleAllocatorEx_AllocateSample(a, &first) == S_OK);
    CHECK(IMFVideoSampleAllocatorEx_AllocateSample(a, &second) == S_OK && first != second);
    CHECK(IMFVideoSampleAllocatorEx_AllocateSample(a, &extra) == (HRESULT)0xc00d4a3e && !extra);
    DWORD count = 0;
    CHECK(IMFSample_GetBufferCount(first, &count) == S_OK && count == 1);
    IMFSample_Release(first);
    IMFSample_Release(second);
    CHECK(IMFVideoSampleAllocatorCallback_GetFreeSampleCount(cb, &free_count) == S_OK && free_count == 2);
    CHECK(IMFVideoSampleAllocatorEx_UninitializeSampleAllocator(a) == S_OK);
    IMFVideoSampleAllocatorCallback_Release(cb);
    CHECK(IMFVideoSampleAllocatorEx_Release(a) == 0);
    IMFVideoMediaType_Release(video);

    IStream *memory = NULL;
    CHECK(stream(NULL, TRUE, &memory) == S_OK);
    CHECK(wrap(memory, &bytes) == S_OK);
    IStream_Release(memory);
    IMFActivate *sink_factory = NULL;
    IMFAttributes *audio = NULL, *container = NULL;
    void *p = NULL, *provider = NULL;
    CHECK(profile(&p) == S_OK && p);
    CHECK(attributes(&audio, 1) == S_OK && attributes(&container, 1) == S_OK);
    CHECK(IMFAttributes_SetGUID(audio, &subtype_key, &mp3) == S_OK);
    CHECK(IMFAttributes_SetGUID(container, &container_key, &container_mp3) == S_OK);
    CHECK(invoke(p, 3, audio) == S_OK && invoke(p, 7, container) == S_OK);
    IMFAttributes_Release(audio);
    IMFAttributes_Release(container);
    CHECK(activation(&sink_factory) == S_OK);
    CHECK(IMFActivate_QueryInterface(sink_factory, &provider_iid, &provider) == S_OK);
    CHECK(invoke(provider, 5, p) == S_OK);
    IUnknown_Release((IUnknown *)p);
    SinkInfo info = {0};
    CHECK(invoke(provider, 6, &info) == S_OK && !info.video && info.audio && info.audio_id == 1);
    GUID returned;
    CHECK(IMFMediaType_GetGUID(info.audio, &subtype_key, &returned) == S_OK &&
          !memcmp(&returned, &mp3, sizeof(GUID)));
    IMFMediaType_Release(info.audio);
    CHECK(invoke(provider, 4, &stream_factory) == S_OK);
    IMFMediaSink *sink = NULL, *again = NULL;
    CHECK(IMFActivate_ActivateObject(sink_factory, &sink_iid, (void **)&sink) == S_OK && sink);
    CHECK(IMFActivate_ActivateObject(sink_factory, &sink_iid, (void **)&again) == S_OK && again == sink);
    CHECK(activations == 1 && IMFMediaSink_GetStreamSinkCount(sink, &count) == S_OK && count == 1);
    IMFMediaSink_Release(again);
    CHECK(IMFActivate_ShutdownObject(sink_factory) == S_OK);
    CHECK(IMFMediaSink_GetStreamSinkCount(sink, &count) == (HRESULT)0xc00d3e85);
    IMFMediaSink_Release(sink);
    IUnknown_Release((IUnknown *)provider);
    CHECK(IMFActivate_Release(sink_factory) == 0 && refs == 1);
    IMFByteStream_Release(bytes);
    CHECK(stop() == S_OK);
    puts("PASS mf_alloc_transcode");
    return 0;
}
