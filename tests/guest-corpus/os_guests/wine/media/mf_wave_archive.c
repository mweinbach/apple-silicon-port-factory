// x64 Media Foundation WAVE archive through IMFSinkWriter. Memory only.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <mferror.h>
#define BIND(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE plat = LoadLibraryW(L"mfplat.dll");
    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE src = LoadLibraryW(L"mfsrcsnk.dll");
    HMODULE rw = LoadLibraryW(L"mfreadwrite.dll");
    CHECK(ole && plat && mf && src && rw);
    BIND(ole, CreateStreamOnHGlobal);
    BIND(ole, CoTaskMemFree);
    BIND(plat, MFStartup);
    BIND(plat, MFShutdown);
    BIND(plat, MFCreateMediaType);
    BIND(plat, MFInitMediaTypeFromWaveFormatEx);
    BIND(plat, MFCreateSample);
    BIND(plat, MFCreateMemoryBuffer);
    BIND(mf, MFCreatePresentationClock);
    BIND(plat, MFCreateSystemTimeSource);
    HRESULT(WINAPI * from_path)(LPCWSTR, LPWSTR *) = (void *)GetProcAddress(plat, "MFCreateURLFromPath");
    HRESULT(WINAPI * wrap)(IStream *, IMFByteStream **) =
        (void *)GetProcAddress(plat, "MFCreateMFByteStreamOnStream");
    HRESULT(WINAPI * archive)(IMFByteStream *, IMFMediaType *, IMFMediaSink **) =
        (void *)GetProcAddress(src, "MFCreateWAVEMediaSink");
    HRESULT(WINAPI * writer_from_sink)(IMFMediaSink *, IMFAttributes *, IMFSinkWriter **) =
        (void *)GetProcAddress(rw, "MFCreateSinkWriterFromMediaSink");
    CHECK(wrap && archive && from_path && writer_from_sink);
    CHECK(pMFStartup(MF_VERSION, MFSTARTUP_LITE) == S_OK);

    BYTE p[sizeof(WCHAR *) + 2], text[64];
    memset(p, 0xcd, sizeof p);
    memset(text, 0, sizeof text);
    memcpy(text + 1, L"C:\\a b%9.wav", sizeof(L"C:\\a b%9.wav"));
    CHECK(from_path((LPCWSTR)(text + 1), (LPWSTR *)(p + 1)) == S_OK);
    LPWSTR out;
    memcpy(&out, p + 1, sizeof out);
    CHECK(p[0] == 0xcd && p[sizeof p - 1] == 0xcd && !wcscmp(out, L"file:///C:/a%20b%259.wav"));
    pCoTaskMemFree(out);
    CHECK(from_path(L"file:///C:/x.wav", &out) == S_FALSE && !wcscmp(out, L"file:///C:/x.wav"));
    pCoTaskMemFree(out);
    CHECK(from_path(NULL, &out) == E_INVALIDARG);

    IStream *mem = NULL;
    IMFByteStream *bytes = NULL;
    IMFMediaType *mt = NULL;
    IMFMediaSink *sink = NULL;
    IMFStreamSink *ss = NULL;
    IMFMediaTypeHandler *handler = NULL;
    IMFSinkWriter *writer = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &mem) == S_OK);
    CHECK(wrap(mem, &bytes) == S_OK);
    IStream_Release(mem);
    WAVEFORMATEX pcm = {1, 1, 8000, 8000, 1, 8, 0};
    CHECK(pMFCreateMediaType(&mt) == S_OK);
    CHECK(pMFInitMediaTypeFromWaveFormatEx(mt, &pcm, sizeof pcm) == S_OK);
    CHECK(archive(bytes, mt, &sink) == S_OK);
    CHECK(IMFMediaSink_GetStreamSinkById(sink, 1, &ss) == S_OK);
    CHECK(IMFStreamSink_GetMediaTypeHandler(ss, &handler) == S_OK);
    IMFMediaType *closest = (IMFMediaType *)1;
    CHECK(IMFMediaTypeHandler_IsMediaTypeSupported(handler, mt, &closest) == S_OK && !closest);
    CHECK(IMFMediaTypeHandler_SetCurrentMediaType(handler, mt) == S_OK);
    IMFMediaTypeHandler_Release(handler);
    CHECK(IMFStreamSink_Flush(ss) == S_OK);
    PROPVARIANT info = {0};
    info.vt = VT_UI8;
    info.uhVal.QuadPart = 0x0123456789abcdefULL;
    BYTE pv[sizeof(info) + 2];
    memset(pv, 0xae, sizeof pv);
    memcpy(pv + 1, &info, sizeof info);
    CHECK(IMFStreamSink_PlaceMarker(ss, MFSTREAMSINK_MARKER_DEFAULT, NULL, (const PROPVARIANT *)(pv + 1)) ==
          S_OK);
    memset(pv + 1, 0, sizeof info);
    IMFMediaEvent *marker = NULL;
    CHECK(IMFStreamSink_GetEvent(ss, MF_EVENT_FLAG_NO_WAIT, &marker) == S_OK && marker);
    MediaEventType kind = 0;
    CHECK(IMFMediaEvent_GetType(marker, &kind) == S_OK && kind == MEStreamSinkMarker);
    CHECK(IMFMediaEvent_GetValue(marker, (PROPVARIANT *)(pv + 1)) == S_OK);
    memcpy(&info, pv + 1, sizeof info);
    CHECK(info.vt == VT_UI8 && info.uhVal.QuadPart == 0x0123456789abcdefULL);
    CHECK(pv[0] == 0xae && pv[sizeof pv - 1] == 0xae);
    IMFMediaEvent_Release(marker);

    static const GUID clock_sink = {
        0xf6696e82, 0x74f7, 0x4f3d, {0xa1, 0x78, 0x8a, 0x5e, 0x09, 0xc3, 0x65, 0x9f}};
    IMFClockStateSink *observer = NULL;
    IMFPresentationClock *clock = NULL, *returned = NULL;
    IMFPresentationTimeSource *source = NULL;
    CHECK(IMFMediaSink_QueryInterface(sink, &clock_sink, (void **)&observer) == S_OK);
    CHECK(pMFCreatePresentationClock(&clock) == S_OK);
    CHECK(IMFMediaSink_SetPresentationClock(sink, clock) == MF_E_CLOCK_NO_TIME_SOURCE);
    CHECK(IMFMediaSink_GetPresentationClock(sink, &returned) == MF_E_NO_CLOCK && !returned);
    CHECK(pMFCreateSystemTimeSource(&source) == S_OK);
    CHECK(IMFPresentationClock_SetTimeSource(clock, source) == S_OK);
    CHECK(IMFMediaSink_SetPresentationClock(sink, clock) == S_OK);
    CHECK(IMFMediaSink_SetPresentationClock(sink, clock) == S_OK);
    CHECK(IMFMediaSink_GetPresentationClock(sink, &returned) == S_OK && returned == clock);
    IMFPresentationClock_Release(returned);
    DWORD quiet_nan_bits = 0x7fc00000;
    float invalid_rate;
    memcpy(&invalid_rate, &quiet_nan_bits, sizeof invalid_rate);
    CHECK(IMFClockStateSink_OnClockSetRate(observer, 15, invalid_rate) == E_INVALIDARG);
    CHECK(IMFClockStateSink_OnClockSetRate(observer, 20, 1.25f) == S_OK);
    IMFMediaEvent *changed = NULL;
    CHECK(IMFStreamSink_GetEvent(ss, MF_EVENT_FLAG_NO_WAIT, &changed) == S_OK && changed);
    CHECK(IMFMediaEvent_GetType(changed, &kind) == S_OK && kind == MEStreamSinkRateChanged);
    IMFMediaEvent_Release(changed);
    changed = NULL;
    CHECK(IMFStreamSink_GetEvent(ss, MF_EVENT_FLAG_NO_WAIT, &changed) == MF_E_NO_EVENTS_AVAILABLE);
    CHECK(IMFMediaSink_SetPresentationClock(sink, NULL) == S_OK);
    CHECK(IMFMediaSink_GetPresentationClock(sink, &returned) == MF_E_NO_CLOCK && !returned);
    IMFClockStateSink_Release(observer);
    IMFPresentationTimeSource_Release(source);
    IMFPresentationClock_Release(clock);

    CHECK(writer_from_sink(sink, NULL, &writer) == S_OK && writer);
    CHECK(IMFSinkWriter_SetInputMediaType(writer, 0, mt, NULL) == S_OK);
    CHECK(IMFSinkWriter_BeginWriting(writer) == S_OK);
    IMFSample *sample = NULL;
    IMFMediaBuffer *buffer = NULL;
    CHECK(pMFCreateSample(&sample) == S_OK);
    CHECK(pMFCreateMemoryBuffer(3, &buffer) == S_OK);
    BYTE *ptr = NULL;
    CHECK(IMFMediaBuffer_Lock(buffer, &ptr, NULL, NULL) == S_OK);
    ptr[0] = 0x7f;
    ptr[1] = 0xa0;
    ptr[2] = 0x33;
    CHECK(IMFMediaBuffer_Unlock(buffer) == S_OK);
    CHECK(IMFMediaBuffer_SetCurrentLength(buffer, 3) == S_OK);
    CHECK(IMFSample_AddBuffer(sample, buffer) == S_OK);
    IMFMediaBuffer_Release(buffer);
    CHECK(IMFSample_SetSampleTime(sample, 0) == S_OK);
    CHECK(IMFSample_SetSampleDuration(sample, 3750) == S_OK);
    CHECK(IMFSinkWriter_WriteSample(writer, 0, sample) == S_OK);
    IMFSample_Release(sample);
    CHECK(IMFSinkWriter_Finalize(writer) == S_OK);
    BYTE file[96];
    ULONG got = 0;
    CHECK(IMFByteStream_SetCurrentPosition(bytes, 0) == S_OK);
    CHECK(IMFByteStream_Read(bytes, file, sizeof file, &got) == S_OK && got == 86);
    CHECK(!memcmp(file, "RIFF\x4e\0\0\0WAVE", 12));
    CHECK(!memcmp(file + 74, "data\x03\0\0\0\x7f\xa0\x33\0", 12));

    IMFSinkWriter_Release(writer);
    IMFMediaType_Release(mt);
    IMFStreamSink_Release(ss);
    IMFMediaSink_Shutdown(sink);
    IMFMediaSink_Release(sink);
    IMFByteStream_Release(bytes);
    CHECK(pMFShutdown() == S_OK);
    puts("PASS mf_wave_archive");
    return 0;
}
