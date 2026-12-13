// All calls use the guest Win64 ABI. No mastering voice or host audio stream is opened.
// Version and interface cases follow Wine 12.0-rc2 dlls/xaudio2_7/tests/xaudio2.c
// (Copyright 2015 Andrew Eikum for CodeWeavers, LGPL-2.1-or-later).
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <unknwn.h>
#include <x3daudio.h>

static const GUID audio28 = {0x60d8dac8, 0x5aa1, 0x4e8e, {0xb5, 0x97, 0x2f, 0x5e, 0x28, 0x83, 0xd4, 0x84}};
static const GUID audio29 = {0x2b02e3cf, 0x2e0b, 0x4ec3, {0xbe, 0x45, 0x1b, 0x2a, 0x3f, 0xe7, 0x21, 0x0d}};
static const GUID fxecho = {0x5039d740, 0xf736, 0x449a, {0x84, 0xd3, 0xa5, 0x62, 0x02, 0x55, 0x7b, 0x87}};

#define SLOT(mod, n) GetProcAddress(mod, MAKEINTRESOURCEA(n))

static int probe(const WCHAR *dll, const GUID *iid) {
    HMODULE mod = LoadLibraryW(dll);
    CHECK(mod);
    const char *names[] = {
        "XAudio2Create",     "CreateAudioReverb",  "CreateAudioVolumeMeter",      "CreateFX",
        "X3DAudioCalculate", "X3DAudioInitialize", "XAudio2CreateWithVersionInfo"};
    if (!iid) {
        names[4] = "X3DAudioInitialize";
        names[5] = "X3DAudioCalculate";
    }
    for (unsigned slot = 1; slot <= (iid ? 7 : 6); ++slot) {
        FARPROC proc = SLOT(mod, slot);
        CHECK(proc && proc == GetProcAddress(mod, names[slot - 1]));
    }

    HRESULT(WINAPI * initialize)(UINT32, float, BYTE *) = (void *)SLOT(mod, iid ? 6 : 5);
    void(WINAPI * calculate)(const BYTE *, const X3DAUDIO_LISTENER *, const X3DAUDIO_EMITTER *, UINT32,
                             X3DAUDIO_DSP_SETTINGS *) = (void *)SLOT(mod, iid ? 5 : 6);
    BYTE storage[X3DAUDIO_HANDLE_BYTESIZE + 2];
    memset(storage, 0x5a, sizeof(storage));
    CHECK(FAILED(initialize(SPEAKER_STEREO, 0.0f, storage + 1)));
    CHECK(initialize(SPEAKER_STEREO, 200.0f, storage + 1) == S_OK);
    CHECK(storage[0] == 0x5a && storage[sizeof(storage) - 1] == 0x5a);
    X3DAUDIO_LISTENER listener = {0};
    listener.OrientFront.z = listener.OrientTop.y = 1.0f;
    X3DAUDIO_EMITTER emitter = {0};
    emitter.OrientFront.z = emitter.OrientTop.y = 1.0f;
    emitter.ChannelCount = 1;
    emitter.CurveDistanceScaler = emitter.DopplerScaler = 1.0f;
    emitter.Position.z = 5.0f;
    emitter.Velocity.z = -50.0f;
    X3DAUDIO_DSP_SETTINGS dsp = {0};
    dsp.SrcChannelCount = 1;
    dsp.DstChannelCount = 2;
    calculate(storage + 1, &listener, &emitter, X3DAUDIO_CALCULATE_DOPPLER, &dsp);
    CHECK(dsp.EmitterToListenerDistance == 5.0f);
    CHECK(dsp.DopplerFactor > 1.3333f && dsp.DopplerFactor < 1.3334f);

    for (unsigned slot = 2; slot <= 3; ++slot) {
        HRESULT(WINAPI * effect)(IUnknown **) = (void *)SLOT(mod, slot);
        IUnknown *obj = NULL;
        CHECK(effect(&obj) == S_OK && obj && IUnknown_Release(obj) == 0);
    }
    HRESULT(WINAPI * create_fx)(const GUID *, IUnknown **, const void *, UINT32) = (void *)SLOT(mod, 4);
    IUnknown *fx = NULL;
    CHECK(create_fx(&fxecho, &fx, NULL, 0) == S_OK && fx && IUnknown_Release(fx) == 0);

    if (iid) {
        HRESULT(WINAPI * create)(IUnknown **, UINT32, UINT32) = (void *)SLOT(mod, 1);
        HRESULT(WINAPI * versioned)(IUnknown **, UINT32, UINT32, DWORD) = (void *)SLOT(mod, 7);
        CHECK(versioned(NULL, 0, ~0u, 0) == E_POINTER);
        for (unsigned i = 0; i < 3; ++i) {
            IUnknown *obj = NULL;
            HRESULT hr = i ? versioned(&obj, 0, ~0u, i == 1 ? 0 : ~0u) : create(&obj, 0, ~0u);
            CHECK(hr == S_OK && obj);
            void *second = NULL;
            CHECK(IUnknown_QueryInterface(obj, iid, &second) == S_OK && second == obj);
            CHECK(IUnknown_Release((IUnknown *)second) == 1);
            const GUID *other = iid == &audio28 ? &audio29 : &audio28;
            CHECK(IUnknown_QueryInterface(obj, other, &second) == E_NOINTERFACE && !second);
            CHECK(IUnknown_Release(obj) == 0);
        }
    } else {
        CHECK(!GetProcAddress(mod, "XAudio2CreateWithVersionInfo"));
    }
    CHECK(FreeLibrary(mod));
    return 0;
}

int main(void) {
    CHECK(probe(L"xaudio2_8.dll", &audio28) == 0);
    CHECK(probe(L"xaudio2_9.dll", &audio29) == 0);
    CHECK(probe(L"xaudio2_9redist.dll", NULL) == 0);
    puts("PASS xaudio_slots");
    return 0;
}
