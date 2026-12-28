// Windows x64 ASF sink and reassembly. Uses an HGLOBAL, no external I/O.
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
static const GUID info_id = {0xb1dca5cd, 0xd5da, 0x4451, {0x8e, 0x9e, 0xdb, 0x5c, 0x59, 0x91, 0x4e, 0xad}};
static const GUID final_id = {0xeaecb74a, 0x9a50, 0x42ce, {0x95, 0x41, 0x6a, 0x7f, 0x57, 0xaa, 0x4a, 0xd7}};
static const GUID callback_id = {
    0xa27003cf, 0x2354, 0x4f2a, {0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e}};
static const GUID unknown_id = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static IMFFinalizableMediaSink *writer;
static HANDLE done;
static volatile LONG refs = 1;
static volatile HRESULT hr1 = E_FAIL, hr2 = E_FAIL;

static ULONG WINAPI retain(IMFAsyncCallback *self) {
    (void)self;
    return InterlockedIncrement(&refs);
}
static ULONG WINAPI release(IMFAsyncCallback *self) {
    (void)self;
    return InterlockedDecrement(&refs);
}
static HRESULT WINAPI query(IMFAsyncCallback *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &callback_id, 16) && memcmp(iid, &unknown_id, 16))
        return E_NOINTERFACE;
    retain(self);
    *out = self;
    return S_OK;
}
static HRESULT WINAPI parameters(IMFAsyncCallback *self, DWORD *flags, DWORD *queue) {
    (void)self;
    (void)flags;
    (void)queue;
    return E_NOTIMPL;
}
static HRESULT WINAPI invoke(IMFAsyncCallback *self, IMFAsyncResult *r) {
    (void)self;
    hr1 = IMFFinalizableMediaSink_EndFinalize(writer, r);
    hr2 = IMFFinalizableMediaSink_EndFinalize(writer, r);
    SetEvent(done);
    return S_OK;
}
static IMFAsyncCallbackVtbl vt = {query, retain, release, parameters, invoke};
static IMFAsyncCallback callback = {&vt};
static BYTE payload[4000], file_data[9000];
static QWORD read64(const BYTE *p) {
    QWORD q;
    memcpy(&q, p, sizeof q);
    return q;
}
int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE plat = LoadLibraryW(L"mfplat.dll");
    HMODULE mf = LoadLibraryW(L"mf.dll");
    CHECK(ole && plat && mf);
    BIND(ole, CreateStreamOnHGlobal);
    BIND(plat, MFStartup);
    BIND(plat, MFShutdown);
    BIND(plat, MFCreateMediaType);
    BIND(plat, MFInitMediaTypeFromWaveFormatEx);
    BIND(plat, MFCreateSample);
    BIND(plat, MFCreateMemoryBuffer);
    BIND(mf, MFCreateASFMediaSink);
    BIND(mf, MFCreateASFProfile);
    BIND(mf, MFCreateASFSplitter);
    HRESULT(WINAPI * wrap)(IStream *, IMFByteStream **) =
        (void *)GetProcAddress(plat, "MFCreateMFByteStreamOnStream");
    CHECK(wrap && pMFStartup(MF_VERSION, MFSTARTUP_LITE) == S_OK);
    done = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(done);
    IStream *mem = NULL;
    IMFByteStream *bytes = NULL;
    IMFMediaSink *sink = NULL;
    IMFASFProfile *profile = NULL;
    IMFASFContentInfo *info = NULL;
    IMFASFStreamConfig *cfg = NULL;
    IMFStreamSink *track = NULL;
    IMFMediaType *mt = NULL;
    IMFSample *sample = NULL;
    IMFMediaBuffer *buf = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &mem) == S_OK);
    CHECK(wrap(mem, &bytes) == S_OK);
    IStream_Release(mem);
    CHECK(pMFCreateASFMediaSink(bytes, &sink) == S_OK);
    CHECK(IMFMediaSink_QueryInterface(sink, &info_id, (void **)&info) == S_OK && info);
    CHECK(IMFMediaSink_QueryInterface(sink, &final_id, (void **)&writer) == S_OK && writer);
    CHECK(pMFCreateASFProfile(&profile) == S_OK);
    CHECK(pMFCreateMediaType(&mt) == S_OK);
    WAVEFORMATEX wave = {1, 1, 8000, 16000, 2, 16, 0};
    CHECK(pMFInitMediaTypeFromWaveFormatEx(mt, &wave, sizeof wave) == S_OK);
    CHECK(IMFASFProfile_CreateStream(profile, mt, &cfg) == S_OK);
    CHECK(IMFASFStreamConfig_SetStreamNumber(cfg, 1) == S_OK);
    CHECK(IMFASFProfile_SetStream(profile, cfg) == S_OK);
    CHECK(IMFASFContentInfo_SetProfile(info, profile) == S_OK);
    IMFASFStreamConfig_Release(cfg);
    IMFASFProfile_Release(profile);
    IMFMediaType_Release(mt);
    CHECK(IMFMediaSink_GetStreamSinkById(sink, 1, &track) == S_OK && track);
    CHECK(pMFCreateSample(&sample) == S_OK);
    CHECK(IMFStreamSink_ProcessSample(track, sample) == MF_E_NO_SAMPLE_TIMESTAMP);
    for (size_t i = 0; i < sizeof payload; i++)
        payload[i] = (BYTE)(i * 35 + 11);
    BYTE *data = NULL;
    CHECK(pMFCreateMemoryBuffer(sizeof payload, &buf) == S_OK);
    CHECK(IMFMediaBuffer_Lock(buf, &data, NULL, NULL) == S_OK);
    memcpy(data, payload, sizeof payload);
    CHECK(IMFMediaBuffer_Unlock(buf) == S_OK);
    CHECK(IMFMediaBuffer_SetCurrentLength(buf, sizeof payload) == S_OK);
    CHECK(IMFSample_AddBuffer(sample, buf) == S_OK);
    IMFMediaBuffer_Release(buf);
    CHECK(IMFSample_SetSampleTime(sample, 0) == S_OK);
    CHECK(IMFSample_SetSampleDuration(sample, 2500000) == S_OK);
    CHECK(IMFStreamSink_ProcessSample(track, sample) == S_OK);
    CHECK(IMFStreamSink_Flush(track) == S_OK);
    CHECK(IMFFinalizableMediaSink_BeginFinalize(writer, &callback, NULL) == S_OK);
    CHECK(WaitForSingleObject(done, 5000) == WAIT_OBJECT_0);
    CHECK(hr1 == S_OK && hr2 == E_INVALIDARG);
    CHECK(IMFStreamSink_ProcessSample(track, sample) == MF_E_INVALIDREQUEST);
    IMFSample_Release(sample);
    QWORD size = 0;
    ULONG n = 0;
    CHECK(IMFByteStream_GetLength(bytes, &size) == S_OK && size <= sizeof file_data);
    CHECK(IMFByteStream_SetCurrentPosition(bytes, 0) == S_OK);
    CHECK(IMFByteStream_Read(bytes, file_data, (ULONG)size, &n) == S_OK && n == size);
    QWORD h = read64(file_data + 16);
    CHECK(h + 50 + 6400 == size && read64(file_data + 70) == size);
    CHECK(read64(file_data + 86) == 2 && read64(file_data + 94) == 2500000);
    CHECK(read64(file_data + h + 16) == 6450 && read64(file_data + h + 40) == 2);
    CHECK(!memcmp(file_data + 54, file_data + h + 24, 16));
    IMFASFSplitter *split = NULL;
    WORD id = 1;
    CHECK(pMFCreateASFSplitter(&split) == S_OK);
    CHECK(IMFASFSplitter_Initialize(split, info) == S_OK);
    CHECK(IMFASFSplitter_SelectStreams(split, &id, 1) == S_OK);
    CHECK(pMFCreateMemoryBuffer(n, &buf) == S_OK);
    CHECK(IMFMediaBuffer_Lock(buf, &data, NULL, NULL) == S_OK);
    memcpy(data, file_data, n);
    CHECK(IMFMediaBuffer_Unlock(buf) == S_OK);
    CHECK(IMFMediaBuffer_SetCurrentLength(buf, n) == S_OK);
    CHECK(IMFASFSplitter_ParseData(split, buf, (DWORD)h + 50, 0) == S_OK);
    IMFMediaBuffer_Release(buf);
    DWORD flags = ~0u;
    id = 0;
    sample = NULL;
    CHECK(IMFASFSplitter_GetNextSample(split, &flags, &id, &sample) == S_OK);
    CHECK(sample && flags == 0 && id == 1);
    CHECK(IMFSample_ConvertToContiguousBuffer(sample, &buf) == S_OK);
    CHECK(IMFMediaBuffer_Lock(buf, &data, NULL, &n) == S_OK);
    CHECK(n == sizeof payload && !memcmp(data, payload, n));
    CHECK(IMFMediaBuffer_Unlock(buf) == S_OK);
    IMFMediaBuffer_Release(buf);
    IMFSample_Release(sample);
    IMFASFSplitter_Release(split);
    CHECK(IMFMediaSink_Shutdown(sink) == S_OK);
    IMFStreamSink_Release(track);
    IMFASFContentInfo_Release(info);
    IMFFinalizableMediaSink_Release(writer);
    IMFMediaSink_Release(sink);
    IMFByteStream_Release(bytes);
    CHECK(pMFShutdown() == S_OK);
    CloseHandle(done);
    puts("PASS mf_asf_packets");
    return 0;
}
