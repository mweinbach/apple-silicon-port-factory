/* Win64 custom in-process AVI handler and guest HGLOBAL input.
   No window, clipboard, audio device, registry or external resource. */
#undef _WIN32_WINNT
#include "check.h"
#include <vfw.h>

#define IMPORT(dll, f)                                             \
    __typeof__(&f) p##f = (__typeof__(&f))GetProcAddress(dll, #f); \
    CHECK(p##f)

static ULONG streams, factories;
static const IID *stream_iid;
static HRESULT WINAPI stream_qi(IAVIStream *s, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 != 0 && memcmp(iid, stream_iid, sizeof(*iid)))
        return E_NOINTERFACE;
    *out = s;
    ++streams;
    return S_OK;
}
static ULONG WINAPI stream_add(IAVIStream *s) {
    (void)s;
    return ++streams;
}
static ULONG WINAPI stream_release(IAVIStream *s) {
    (void)s;
    return --streams;
}
static HRESULT WINAPI initialize(IAVIStream *s, LPARAM a, LPARAM b) {
    (void)s;
    return a == -91 && b == INT32_MIN ? S_OK : AVIERR_BADPARAM;
}
static HRESULT WINAPI describe(IAVIStream *s, AVISTREAMINFOW *dst, LONG n) {
    (void)s;
    if (n != sizeof(*dst))
        return AVIERR_BADSIZE;
    AVISTREAMINFOW info = {0};
    info.fccType = streamtypeVIDEO;
    info.dwScale = 1;
    info.dwRate = 25;
    info.dwStart = 5;
    info.dwLength = 40;
    memcpy(info.szName, L"custom", sizeof(L"custom"));
    memcpy(dst, &info, sizeof(info));
    return S_OK;
}
static HRESULT WINAPI write_sample(IAVIStream *s, LONG first, LONG n, void *buf, LONG len, DWORD flags,
                                   LONG *samples, LONG *bytes) {
    (void)s;
    if (first != -1 || n != 1 || len != 3 || memcmp(buf, "abc", 3) || flags != AVIIF_KEYFRAME)
        return E_INVALIDARG;
    *samples = n;
    *bytes = len;
    return S_OK;
}
static IAVIStreamVtbl svt = {.QueryInterface = stream_qi,
                             .AddRef = stream_add,
                             .Release = stream_release,
                             .Create = initialize,
                             .Info = describe,
                             .Write = write_sample};
static IAVIStream custom = {&svt};

static HRESULT WINAPI factory_qi(IClassFactory *f, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 != 0 && iid->Data1 != 1)
        return E_NOINTERFACE;
    *out = f;
    ++factories;
    return S_OK;
}
static ULONG WINAPI factory_add(IClassFactory *f) {
    (void)f;
    return ++factories;
}
static ULONG WINAPI factory_release(IClassFactory *f) {
    (void)f;
    return --factories;
}
static HRESULT WINAPI construct(IClassFactory *f, IUnknown *outer, REFIID iid, void **out) {
    (void)f;
    if (outer)
        return CLASS_E_NOAGGREGATION;
    return stream_qi(&custom, iid, out);
}
static IClassFactoryVtbl fvt = {.QueryInterface = factory_qi,
                                .AddRef = factory_add,
                                .Release = factory_release,
                                .CreateInstance = construct};
static IClassFactory factory = {&fvt};

int main(void) {
    HMODULE avi = LoadLibraryA("avifil32.dll"), ole = LoadLibraryA("ole32.dll");
    CHECK(avi && ole);
    IMPORT(ole, CoRegisterClassObject);
    IMPORT(ole, CoRevokeClassObject);
    IMPORT(avi, AVIStreamCreate);
    IMPORT(avi, AVIStreamInfoA);
    IMPORT(avi, AVIStreamSampleToTime);
    IMPORT(avi, AVIStreamWrite);
    IMPORT(avi, AVIStreamRelease);
    IMPORT(avi, AVIMakeStreamFromClipboard);
    IMPORT(avi, EditStreamCut);
    stream_iid = (const IID *)GetProcAddress(avi, "IID_IAVIStream");
    CHECK(stream_iid && stream_iid->Data1 == 0x20021);

    CLSID clsid = {0x5dc822a7, 0x06bb, 0x488e, {0xab, 0x61, 0xa5, 0x33, 0xd0, 0xaf, 0x71, 0x64}};
    DWORD cookie = 0;
    CHECK(pCoRegisterClassObject(&clsid, (IUnknown *)&factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
                                 &cookie) == S_OK);
    CHECK(cookie && factories == 1);
    PAVISTREAM s = NULL;
    CHECK(pAVIStreamCreate(&s, 0, 0, &clsid) == AVIERR_BADPARAM && !s && !streams);
    CHECK(pAVIStreamCreate(&s, -91, INT32_MIN, &clsid) == S_OK && s && streams == 1);
    CHECK(pCoRevokeClassObject(cookie) == S_OK && !factories);
    AVISTREAMINFOA info;
    CHECK(pAVIStreamInfoA(s, &info, sizeof(info)) == S_OK);
    CHECK(!strcmp(info.szName, "custom") && info.dwLength == 40 && info.dwStart == 5);
    CHECK(pAVIStreamSampleToTime(s, 25) == 1000);
    LONG samples = 0, bytes = 0;
    CHECK(pAVIStreamWrite(s, -1, 1, "abc", 3, AVIIF_KEYFRAME, &samples, &bytes) == S_OK);
    CHECK(samples == 1 && bytes == 3);
    CHECK(pAVIStreamRelease(s) == 0 && !streams);

    static const BYTE wave[] = {'R',  'I',  'F', 'F', 40,   0,    0, 0, 'W', 'A', 'V', 'E',
                                'f',  'm',  't', ' ', 16,   0,    0, 0, 1,   0,   1,   0,
                                0x40, 0x1f, 0,   0,   0x40, 0x1f, 0, 0, 1,   0,   8,   0,
                                'd',  'a',  't', 'a', 4,    0,    0, 0, 1,   2,   3,   4};
    HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE, sizeof(wave));
    CHECK(h);
    BYTE *input = GlobalLock(h);
    CHECK(input);
    memcpy(input, wave, sizeof(wave));
    CHECK(pAVIMakeStreamFromClipboard(CF_WAVE, h, &s) == S_OK && s);
    CHECK((GlobalFlags(h) & GMEM_LOCKCOUNT) == 1);
    memset(input, 0, sizeof(wave));
    GlobalUnlock(h);
    CHECK(GlobalFree(h) == NULL);
    LONG first = 1, count = 2;
    CHECK(pEditStreamCut(s, &first, &count, NULL) == S_OK);
    BYTE data[2] = {0};
    CHECK(s->lpVtbl->Read(s, 0, 2, data, sizeof(data), &bytes, &samples) == S_OK);
    CHECK(bytes == 2 && samples == 2 && data[0] == 1 && data[1] == 4);
    CHECK(pAVIStreamRelease(s) == 0);
    puts("avihandler Win64 OK");
    puts("PASS avihandler");
    return 0;
}
