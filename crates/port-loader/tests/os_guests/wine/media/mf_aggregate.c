// Two in-memory WAVE sources with the same local stream identifier. No device I/O.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfidl.h>
#include <mferror.h>

static int next(IMFMediaEventGenerator *gen, MediaEventType kind, IUnknown **payload) {
    IMFMediaEvent *event = NULL;
    ULONGLONG start = GetTickCount64();
    HRESULT hr;
    for (;;) {
        hr = IMFMediaEventGenerator_GetEvent(gen, 1, &event);
        if (hr != MF_E_NO_EVENTS_AVAILABLE || GetTickCount64() - start > 3000)
            break;
        Sleep(1);
    }
    CHECK(hr == S_OK && event);
    MediaEventType actual = 0;
    CHECK(IMFMediaEvent_GetType(event, &actual) == S_OK && kind == actual);
    CHECK(IMFMediaEvent_GetStatus(event, &hr) == S_OK && hr == S_OK);
    if (payload) {
        PROPVARIANT value;
        memset(&value, 0, sizeof(value));
        CHECK(IMFMediaEvent_GetValue(event, &value) == S_OK && value.vt == VT_UNKNOWN);
        CHECK(value.punkVal != NULL);
        *payload = value.punkVal;
    }
    IMFMediaEvent_Release(event);
    return 0;
}

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE plat = LoadLibraryW(L"mfplat.dll");
    HMODULE sh = LoadLibraryW(L"shlwapi.dll");
    CHECK(mf && plat && sh);
    HRESULT(WINAPI * startup)(ULONG, DWORD) = (void *)GetProcAddress(plat, "MFStartup");
    HRESULT(WINAPI * shutdown)(void) = (void *)GetProcAddress(plat, "MFShutdown");
    HRESULT(WINAPI * collection)(IMFCollection **) = (void *)GetProcAddress(plat, "MFCreateCollection");
    HRESULT(WINAPI * resolver)(IMFSourceResolver **) = (void *)GetProcAddress(mf, "MFCreateSourceResolver");
    HRESULT(WINAPI * aggregate)(IMFCollection *, IMFMediaSource **) =
        (void *)GetProcAddress(mf, "MFCreateAggregateSource");
    IStream *(WINAPI * memory)(const BYTE *, UINT) = (void *)GetProcAddress(sh, "SHCreateMemStream");
    HRESULT(WINAPI * adapt)(IStream *, IMFByteStream **) =
        (void *)GetProcAddress(plat, "MFCreateMFByteStreamOnStream");
    CHECK(startup && shutdown && collection && resolver && aggregate && memory && adapt);
    CHECK(startup(0x00020070, 0) == S_OK);
    IMFCollection *members = NULL;
    IMFSourceResolver *resolve = NULL;
    IMFMediaSource *source = NULL;
    CHECK(collection(&members) == S_OK && members);
    CHECK(aggregate(members, &source) == E_INVALIDARG && !source);
    CHECK(resolver(&resolve) == S_OK && resolve);
    BYTE wave[52] = {
        'R', 'I', 'F',  'F',  44, 0, 0,    0,    'W', 'A', 'V', 'E', 'f', 'm', 't', ' ', 16,  0,   0, 0, 1, 0,
        1,   0,   0x40, 0x1f, 0,  0, 0x80, 0x3e, 0,   0,   2,   0,   16,  0,   'd', 'a', 't', 'a', 8, 0, 0, 0,
    };
    for (BYTE i = 1; i <= 2; i++) {
        memset(wave + 44, i, 8);
        IStream *raw = memory(wave, sizeof(wave));
        IMFByteStream *stream = NULL;
        CHECK(raw && adapt(raw, &stream) == S_OK && stream);
        IStream_Release(raw);
        MF_OBJECT_TYPE type = MF_OBJECT_INVALID;
        IUnknown *object = NULL;
        CHECK(IMFSourceResolver_CreateObjectFromByteStream(resolve, stream, L"sample.wav", 1, NULL, &type,
                                                           &object) == S_OK &&
              type == MF_OBJECT_MEDIASOURCE && object);
        CHECK(IMFCollection_AddElement(members, object) == S_OK);
        IUnknown_Release(object);
        IMFByteStream_Release(stream);
    }
    CHECK(aggregate(members, &source) == S_OK && source);
    IMFCollection_Release(members);
    IMFSourceResolver_Release(resolve);
    IMFPresentationDescriptor *pd = NULL;
    CHECK(IMFMediaSource_CreatePresentationDescriptor(source, &pd) == S_OK && pd);
    DWORD count = 0;
    CHECK(IMFPresentationDescriptor_GetStreamDescriptorCount(pd, &count) == S_OK && count == 2);
    PROPVARIANT pos;
    memset(&pos, 0, sizeof(pos));
    pos.vt = VT_I8;
    pos.hVal.QuadPart = 1250;
    GUID zero = {0};
    CHECK(IMFMediaSource_Start(source, pd, &zero, &pos) == S_OK);
    IMFPresentationDescriptor_Release(pd);
    IMFMediaStream *streams[2] = {0};
    for (int i = 0; i < 2; i++) {
        IUnknown *object = NULL;
        CHECK(next((IMFMediaEventGenerator *)source, MENewStream, &object) == 0);
        IMFMediaStream *stream = (IMFMediaStream *)object;
        IMFStreamDescriptor *sd = NULL;
        DWORD id = 0;
        CHECK(IMFMediaStream_GetStreamDescriptor(stream, &sd) == S_OK && sd);
        CHECK(IMFStreamDescriptor_GetStreamIdentifier(sd, &id) == S_OK);
        CHECK(id >= 1 && id <= 2 && !streams[id - 1]);
        streams[id - 1] = stream;
        IMFStreamDescriptor_Release(sd);
    }
    CHECK(next((IMFMediaEventGenerator *)source, MESourceStarted, NULL) == 0);
    for (DWORD i = 0; i < 2; i++) {
        IMFMediaStream *stream = streams[i];
        CHECK(next((IMFMediaEventGenerator *)stream, MEStreamStarted, NULL) == 0);
        CHECK(IMFMediaStream_RequestSample(stream, NULL) == S_OK);
        IUnknown *object = NULL;
        CHECK(next((IMFMediaEventGenerator *)stream, MEMediaSample, &object) == 0);
        IMFSample *sample = (IMFSample *)object;
        LONGLONG timestamp = 0;
        CHECK(IMFSample_GetSampleTime(sample, &timestamp) == S_OK && timestamp == 1250);
        IMFMediaBuffer *buffer = NULL;
        CHECK(IMFSample_ConvertToContiguousBuffer(sample, &buffer) == S_OK && buffer);
        BYTE *data = NULL;
        DWORD len = 0;
        CHECK(IMFMediaBuffer_Lock(buffer, &data, NULL, &len) == S_OK && data && len == 6);
        for (DWORD k = 0; k < len; k++)
            CHECK(data[k] == i + 1);
        CHECK(IMFMediaBuffer_Unlock(buffer) == S_OK);
        IMFMediaBuffer_Release(buffer);
        IMFSample_Release(sample);
        CHECK(IMFMediaStream_RequestSample(stream, NULL) == S_OK);
        CHECK(next((IMFMediaEventGenerator *)stream, MEEndOfStream, NULL) == 0);
        IMFMediaStream_Release(stream);
    }
    CHECK(next((IMFMediaEventGenerator *)source, MEEndOfPresentation, NULL) == 0);
    CHECK(IMFMediaSource_Shutdown(source) == S_OK);
    CHECK(IMFMediaSource_Shutdown(source) == MF_E_SHUTDOWN);
    IMFMediaSource_Release(source);
    CHECK(shutdown() == S_OK);
    puts("PASS mf_aggregate");
    return 0;
}
