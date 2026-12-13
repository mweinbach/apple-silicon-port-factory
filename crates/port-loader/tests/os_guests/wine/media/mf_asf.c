// Windows x64 ASF profile and byte stream ABI. Entirely in memory.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <mfidl.h>
#include <wmcontainer.h>
#include <mferror.h>

static const GUID major = {0x48eba18e, 0xf8c9, 0x4687, {0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f}};
static const GUID audio = {0x73647561, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
static const GUID mbr = {0x72178c2c, 0xe45b, 0x11d5, {0xbc, 0x2a, 0, 0xb0, 0xd0, 0xf3, 0xf4, 0xab}};
static const GUID peak = {0x48f8a525, 0x305d, 0x422d, {0x85, 0x24, 0x25, 0x02, 0xdd, 0xa3, 0x36, 0x80}};

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE plat = LoadLibraryW(L"mfplat.dll");
    HMODULE mf = LoadLibraryW(L"mf.dll");
    CHECK(ole && plat && mf);
    HRESULT(WINAPI * memory)(HGLOBAL, BOOL, IStream **) =
        (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    HRESULT(WINAPI * adapt)(IStream *, IMFByteStream **) =
        (void *)GetProcAddress(plat, "MFCreateMFByteStreamOnStream");
    HRESULT(WINAPI * media)(IMFMediaType **) = (void *)GetProcAddress(plat, "MFCreateMediaType");
    HRESULT(WINAPI * profile)(IMFASFProfile **) = (void *)GetProcAddress(mf, "MFCreateASFProfile");
    HRESULT(WINAPI * selector)(IMFASFProfile *, IMFASFStreamSelector **) =
        (void *)GetProcAddress(mf, "MFCreateASFStreamSelector");
    HRESULT(WINAPI * index_view)(IMFByteStream *, QWORD, IMFByteStream **) =
        (void *)GetProcAddress(mf, "MFCreateASFIndexerByteStream");
    CHECK(memory && adapt && media && profile && selector && index_view);

    IMFASFProfile *p = NULL;
    IMFASFMutualExclusion *mx = NULL;
    CHECK(profile(&p) == S_OK && p);
    CHECK(IMFASFProfile_CreateMutualExclusion(p, &mx) == S_OK && mx);
    CHECK(IMFASFMutualExclusion_SetType(mx, &mbr) == S_OK);
    for (WORD i = 0; i < 2; i++) {
        IMFMediaType *mt = NULL;
        IMFASFStreamConfig *track = NULL;
        DWORD rec = 255;
        WORD n = (WORD)(22 + i);
        CHECK(media(&mt) == S_OK && mt);
        CHECK(IMFMediaType_SetGUID(mt, &major, &audio) == S_OK);
        CHECK(IMFASFProfile_CreateStream(p, mt, &track) == S_OK && track);
        IMFMediaType_Release(mt);
        CHECK(IMFASFStreamConfig_SetStreamNumber(track, n) == S_OK);
        CHECK(IMFASFStreamConfig_SetUINT32(track, &peak, (i + 1) * 96000) == S_OK);
        CHECK(IMFASFProfile_SetStream(p, track) == S_OK);
        IMFASFStreamConfig_Release(track);
        CHECK(IMFASFMutualExclusion_AddRecord(mx, &rec) == S_OK && rec == i);
        CHECK(IMFASFMutualExclusion_AddStreamForRecord(mx, rec, n) == S_OK);
    }
    CHECK(IMFASFProfile_AddMutualExclusion(p, mx) == S_OK);
    IMFASFMutualExclusion_Release(mx);
    IMFASFProfile *copy = NULL;
    CHECK(IMFASFProfile_Clone(p, &copy) == S_OK && copy != p);
    CHECK(IMFASFProfile_RemoveMutualExclusion(p, 0) == S_OK);
    IMFASFProfile_Release(p);
    IMFASFStreamSelector *s = NULL;
    CHECK(selector(copy, &s) == S_OK && s);
    IMFASFProfile_Release(copy);
    DWORD count = 0, index = 0, bitrate = 0;
    CHECK(IMFASFStreamSelector_GetOutputCount(s, &count) == S_OK && count == 1);
    CHECK(IMFASFStreamSelector_GetBandwidthStepCount(s, &count) == S_OK && count == 2);
    CHECK(IMFASFStreamSelector_BitrateToStepNumber(s, 191999, &index) == S_OK && index == 0);
    CHECK(IMFASFStreamSelector_BitrateToStepNumber(s, 192000, &index) == S_OK && index == 1);
    WORD tracks[2] = {0};
    BYTE status[10];
    memset(status, 0x71, sizeof status);
    CHECK(IMFASFStreamSelector_GetBandwidthStep(s, index, &bitrate, tracks,
                                                (ASF_SELECTION_STATUS *)(status + 1)) == S_OK);
    CHECK(bitrate == 192000 && tracks[0] == 22 && tracks[1] == 23);
    ASF_SELECTION_STATUS choices[2];
    memcpy(choices, status + 1, sizeof choices);
    CHECK(status[0] == 0x71 && status[9] == 0x71);
    CHECK(choices[0] == ASF_STATUS_NOTSELECTED && choices[1] == ASF_STATUS_ALLDATAUNITS);
    CHECK(IMFASFStreamSelector_SetStreamSelectorFlags(s, 0x80000000) == E_INVALIDARG);
    IMFASFStreamSelector_Release(s);

    IStream *stream = NULL;
    IMFByteStream *source = NULL, *view = NULL;
    CHECK(memory(NULL, TRUE, &stream) == S_OK);
    CHECK(adapt(stream, &source) == S_OK && source);
    IStream_Release(stream);
    ULONG n = 0;
    QWORD pos = 0;
    BYTE bytes[] = {13, 9, 2, 8, 5, 3, 6, 1};
    CHECK(IMFByteStream_Write(source, bytes, 8, &n) == S_OK && n == 8);
    CHECK(IMFByteStream_SetCurrentPosition(source, 1) == S_OK);
    CHECK(FAILED(index_view(source, 9, &view)) && !view);
    CHECK(index_view(source, 5, &view) == S_OK && view);
    CHECK(IMFByteStream_GetLength(view, &pos) == S_OK && pos == 3);
    BYTE out[4] = {0};
    CHECK(IMFByteStream_Read(view, out, 4, &n) == S_OK && n == 3 && !memcmp(out, bytes + 5, 3));
    CHECK(IMFByteStream_Seek(view, msoCurrent, -2, 0, &pos) == S_OK && pos == 1);
    CHECK(IMFByteStream_Write(view, bytes, 2, &n) == S_OK && n == 2);
    CHECK(IMFByteStream_GetCurrentPosition(source, &pos) == S_OK && pos == 1);
    CHECK(IMFByteStream_Close(view) == S_OK);
    IMFByteStream_Release(view);
    CHECK(IMFByteStream_SetCurrentPosition(source, 6) == S_OK);
    CHECK(IMFByteStream_Read(source, out, 2, &n) == S_OK && n == 2 && !memcmp(out, bytes, 2));
    IMFByteStream_Release(source);
    puts("PASS mf_asf");
    return 0;
}
