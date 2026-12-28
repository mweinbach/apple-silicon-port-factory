#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfapi.h>
#include <mfidl.h>

typedef HRESULT(WINAPI *MakeType)(IMFMediaType **);
typedef HRESULT(WINAPI *MakeAttributes)(IMFAttributes **, UINT32);
typedef HRESULT(WINAPI *MakeStream)(DWORD, DWORD, IMFMediaType **, IMFStreamDescriptor **);
typedef HRESULT(WINAPI *MakePresentation)(DWORD, IMFStreamDescriptor **, IMFPresentationDescriptor **);
typedef HRESULT(WINAPI *MakeProfile)(IMFTranscodeProfile **);
typedef HRESULT(WINAPI *MakeTopology)(IMFMediaSource *, LPCWSTR, IMFTranscodeProfile *, IMFTopology **);
typedef HRESULT(WINAPI *OneArg)(void *, void *);

/* MinGW has only forward declarations of the two transcode interfaces. */
static HRESULT invoke(void *object, int slot, void *argument) {
    OneArg *methods = *(OneArg **)object;
    return methods[slot](object, argument);
}
typedef struct {
    DWORD video_id;
    IMFMediaType *video;
    DWORD audio_id;
    IMFMediaType *audio;
} SinkInfo;

static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID source_iid = {0x279a808d, 0xaec7, 0x40c8, {0x9c, 0x6b, 0xa6, 0xb4, 0x92, 0xc7, 0x8a, 0x66}};
static const GUID info_iid = {0x8cffcd2e, 0x5a03, 0x4a3a, {0xaf, 0xf7, 0xed, 0xcd, 0x10, 0x7c, 0x62, 0x0e}};
static const GUID major_key = {0x48eba18e, 0xf8c9, 0x4687, {0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f}};
static const GUID audio = {0x73647561, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
static const GUID subtype_key = {
    0xf7e34c9a, 0x42e8, 0x4714, {0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5}};
static const GUID mp3 = {0x55, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
static const GUID container_key = {
    0x150ff23f, 0x4abc, 0x478b, {0xac, 0x4f, 0xe1, 0x91, 0x6f, 0xba, 0x1c, 0xca}};
static const GUID container_mp3 = {
    0xe438b912, 0x83f1, 0x4de6, {0x9e, 0x3a, 0x9f, 0xfb, 0xc6, 0xdd, 0x24, 0xd1}};
static const GUID direct = {0xf45aa7ce, 0xab24, 0x4012, {0xa1, 0x1b, 0xdc, 0x82, 0x20, 0x20, 0x14, 0x10}};

static IMFPresentationDescriptor *presentation;
static ULONG references = 1;
static ULONG WINAPI add(IMFMediaSource *self) {
    (void)self;
    return ++references;
}
static ULONG WINAPI release(IMFMediaSource *self) {
    (void)self;
    return --references;
}
static HRESULT WINAPI query(IMFMediaSource *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &source_iid, sizeof(GUID)) && memcmp(iid, &unknown_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    add(self);
    *out = self;
    return S_OK;
}
static HRESULT WINAPI clone_pd(IMFMediaSource *self, IMFPresentationDescriptor **out) {
    (void)self;
    return IMFPresentationDescriptor_Clone(presentation, out);
}
static IMFMediaSourceVtbl source_vtable = {
    .QueryInterface = query,
    .AddRef = add,
    .Release = release,
    .CreatePresentationDescriptor = clone_pd,
};
static IMFMediaSource source = {&source_vtable};

int main(void) {
    HMODULE mf = LoadLibraryA("mf.dll");
    HMODULE plat = LoadLibraryA("mfplat.dll");
    CHECK(mf && plat);
    MakeType make_type = (MakeType)GetProcAddress(plat, "MFCreateMediaType");
    MakeAttributes attributes = (MakeAttributes)GetProcAddress(plat, "MFCreateAttributes");
    MakeStream make_stream = (MakeStream)GetProcAddress(plat, "MFCreateStreamDescriptor");
    MakePresentation make_pd = (MakePresentation)GetProcAddress(plat, "MFCreatePresentationDescriptor");
    MakeProfile make_profile = (MakeProfile)GetProcAddress(mf, "MFCreateTranscodeProfile");
    MakeTopology topology = (MakeTopology)GetProcAddress(mf, "MFCreateTranscodeTopology");
    CHECK(make_type && attributes && make_stream && make_pd && make_profile && topology);

    IMFMediaType *type = NULL;
    IMFStreamDescriptor *sd = NULL;
    CHECK(make_type(&type) == S_OK);
    CHECK(IMFMediaType_SetGUID(type, &major_key, &audio) == S_OK);
    CHECK(IMFMediaType_SetGUID(type, &subtype_key, &mp3) == S_OK);
    CHECK(make_stream(15, 1, &type, &sd) == S_OK);
    IMFMediaTypeHandler *handler = NULL;
    CHECK(IMFStreamDescriptor_GetMediaTypeHandler(sd, &handler) == S_OK);
    CHECK(IMFMediaTypeHandler_SetCurrentMediaType(handler, type) == S_OK);
    IMFMediaTypeHandler_Release(handler);
    IMFMediaType_Release(type);
    CHECK(make_pd(1, &sd, &presentation) == S_OK);
    IMFStreamDescriptor_Release(sd);
    CHECK(IMFPresentationDescriptor_DeselectStream(presentation, 0) == S_OK);

    IMFTranscodeProfile *profile = NULL;
    IMFAttributes *stream_settings = NULL, *container = NULL;
    CHECK(make_profile(&profile) == S_OK && profile);
    CHECK(attributes(&stream_settings, 1) == S_OK && attributes(&container, 1) == S_OK);
    CHECK(IMFAttributes_SetUINT32(stream_settings, &direct, 1) == S_OK);
    CHECK(IMFAttributes_SetGUID(container, &container_key, &container_mp3) == S_OK);
    CHECK(invoke(profile, 3, stream_settings) == S_OK);
    CHECK(invoke(profile, 7, container) == S_OK);
    IMFAttributes_Release(stream_settings);
    IMFAttributes_Release(container);

    /* The output is deferred. This probe never activates the file sink. */
    IMFTopology *graph = (IMFTopology *)(uintptr_t)1;
    CHECK(topology(&source, L"bad?.mp3", profile, &graph) == E_INVALIDARG && !graph);
    CHECK(topology(&source, L"deferred.mp3", profile, &graph) == (HRESULT)0xc00d3e9c && !graph);
    CHECK(IMFPresentationDescriptor_SelectStream(presentation, 0) == S_OK);
    CHECK(topology(&source, L"deferred.mp3", profile, &graph) == S_OK && graph);
    IUnknown_Release((IUnknown *)profile);
    WORD count = 0;
    CHECK(IMFTopology_GetNodeCount(graph, &count) == S_OK && count == 2);
    IMFTopologyNode *src_node = NULL, *dest_node = NULL;
    MF_TOPOLOGY_TYPE kind;
    CHECK(IMFTopology_GetNode(graph, 0, &src_node) == S_OK);
    CHECK(IMFTopologyNode_GetNodeType(src_node, &kind) == S_OK && kind == MF_TOPOLOGY_SOURCESTREAM_NODE);
    DWORD index = 99;
    CHECK(IMFTopologyNode_GetOutput(src_node, 0, &dest_node, &index) == S_OK && !index);
    CHECK(IMFTopologyNode_GetNodeType(dest_node, &kind) == S_OK && kind == MF_TOPOLOGY_OUTPUT_NODE);
    IMFMediaType *preferred = NULL;
    GUID received;
    CHECK(IMFTopologyNode_GetInputPrefType(dest_node, 0, &preferred) == S_OK);
    CHECK(IMFMediaType_GetGUID(preferred, &subtype_key, &received) == S_OK &&
          !memcmp(&received, &mp3, sizeof(GUID)));
    IMFMediaType_Release(preferred);
    IUnknown *activation = NULL, *provider = NULL;
    CHECK(IMFTopologyNode_GetObject(dest_node, &activation) == S_OK);
    CHECK(IUnknown_QueryInterface(activation, &info_iid, (void **)&provider) == S_OK);
    SinkInfo info = {0};
    CHECK(invoke(provider, 6, &info) == S_OK && !info.video && info.audio && info.audio_id == 1);
    CHECK(IMFMediaType_GetGUID(info.audio, &subtype_key, &received) == S_OK &&
          !memcmp(&received, &mp3, sizeof(GUID)));
    IMFMediaType_Release(info.audio);
    IUnknown_Release(provider);
    IUnknown_Release(activation);
    IMFTopologyNode_Release(dest_node);
    IMFTopologyNode_Release(src_node);
    IMFTopology_Release(graph);
    IMFPresentationDescriptor_Release(presentation);
    CHECK(references == 1);
    puts("PASS mf_transcode_topology");
    return 0;
}
