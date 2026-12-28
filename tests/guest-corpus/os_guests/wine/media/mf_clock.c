// Exercise IMFPresentationTimeSource and IMFClockStateSink on the translated
// Win64 COM boundary. Renderer attribute failures occur before device lookup.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfidl.h>
#include <mferror.h>

static const GUID clock_sink = {0xf6696e82, 0x74f7, 0x4f3d, {0xa1, 0x78, 0x8a, 0x5e, 0x09, 0xc3, 0x65, 0x9f}};
static const GUID media_sink = {0x6ef2a660, 0x47c0, 0x4666, {0xb1, 0x3d, 0xcb, 0xb7, 0x17, 0xf2, 0xfa, 0x2c}};
static const GUID endpoint_id = {
    0xb10aaec3, 0xef71, 0x4cc3, {0xb8, 0x73, 0x05, 0xa9, 0xa0, 0x8b, 0x9f, 0x8e}};
static const GUID endpoint_role = {
    0x6ba644ff, 0x27c5, 0x4d02, {0x98, 0x87, 0xc2, 0x86, 0x19, 0xfd, 0xb9, 0x1b}};

int main(void) {
    HMODULE mfplat = LoadLibraryW(L"mfplat.dll");
    HMODULE mf = LoadLibraryW(L"mf.dll");
    CHECK(mfplat && mf);
    HRESULT(WINAPI * make)(IMFPresentationTimeSource **) =
        (void *)GetProcAddress(mfplat, "MFCreateSystemTimeSource");
    HRESULT(WINAPI * activate)(IMFActivate **) = (void *)GetProcAddress(mf, "MFCreateAudioRendererActivate");
    HRESULT(WINAPI * render)(IMFAttributes *, IMFMediaSink **) =
        (void *)GetProcAddress(mf, "MFCreateAudioRenderer");
    CHECK(make && activate && render);
    IMFPresentationTimeSource *source = NULL;
    CHECK(make(NULL) == E_POINTER);
    CHECK(make(&source) == S_OK && source);
    IMFClock *clock = NULL;
    CHECK(IMFPresentationTimeSource_GetUnderlyingClock(source, &clock) == S_OK && clock);
    DWORD flags = 0;
    CHECK(IMFPresentationTimeSource_GetClockCharacteristics(source, &flags) == S_OK && flags == 10);
    CHECK(IMFClock_GetClockCharacteristics(clock, &flags) == S_OK && flags == 14);
    MFCLOCK_PROPERTIES properties;
    BYTE bytes[sizeof(properties) + 2];
    memset(bytes, 0xab, sizeof(bytes));
    CHECK(IMFClock_GetProperties(clock, (MFCLOCK_PROPERTIES *)(bytes + 1)) == S_OK);
    memcpy(&properties, bytes + 1, sizeof(properties));
    CHECK(bytes[0] == 0xab && bytes[sizeof(bytes) - 1] == 0xab);
    CHECK(properties.qwClockFrequency == 10000000 && properties.dwClockJitter == 1);
    IMFClockStateSink *sink = NULL;
    CHECK(IMFPresentationTimeSource_QueryInterface(source, &clock_sink, (void **)&sink) == S_OK && sink);
    CHECK(IMFClockStateSink_OnClockRestart(sink, 0) == MF_E_INVALIDREQUEST);
    CHECK(IMFClockStateSink_OnClockStart(sink, 10, 200) == S_OK);
    CHECK(IMFClockStateSink_OnClockSetRate(sink, 30, 0.5f) == S_OK);
    CHECK(IMFClockStateSink_OnClockSetRate(sink, 34, 0.0f) == MF_E_UNSUPPORTED_RATE);
    CHECK(IMFClockStateSink_OnClockPause(sink, 42) == S_OK);
    LONGLONG pos = 0;
    MFTIME now = 0;
    CHECK(IMFPresentationTimeSource_GetCorrelatedTime(source, 0, &pos, &now) == S_OK && pos == 226);
    CHECK(IMFClockStateSink_OnClockSetRate(sink, 50, -1.5f) == S_OK);
    CHECK(IMFClockStateSink_OnClockRestart(sink, 68) == S_OK);
    CHECK(IMFClockStateSink_OnClockPause(sink, 80) == S_OK);
    CHECK(IMFPresentationTimeSource_GetCorrelatedTime(source, 0, &pos, &now) == S_OK && pos == 208);
    CHECK(IMFClockStateSink_OnClockStop(sink, 81) == S_OK);
    MFCLOCK_STATE state = MFCLOCK_STATE_INVALID;
    CHECK(IMFPresentationTimeSource_GetState(source, 0, &state) == S_OK && state == MFCLOCK_STATE_STOPPED);
    IMFClockStateSink_Release(sink);
    CHECK(IMFPresentationTimeSource_Release(source) == 0);
    CHECK(IMFClock_GetCorrelatedTime(clock, 0, &pos, &now) == S_OK && pos == now);
    CHECK(IMFClock_Release(clock) == 0);

    IMFActivate *act = NULL;
    CHECK(activate(&act) == S_OK && act);
    CHECK(IMFActivate_SetUINT32(act, &endpoint_role, 1) == S_OK);
    CHECK(IMFActivate_SetString(act, &endpoint_id, L"invalid with a role") == S_OK);
    IMFMediaSink *bad = (IMFMediaSink *)(uintptr_t)1;
    CHECK(render((IMFAttributes *)act, &bad) == E_INVALIDARG && !bad);
    CHECK(IMFActivate_ActivateObject(act, &media_sink, (void **)&bad) == E_INVALIDARG && !bad);
    CHECK(IMFActivate_ShutdownObject(act) == S_OK);
    CHECK(IMFActivate_Release(act) == 0);
    puts("PASS mf_clock");
    return 0;
}
