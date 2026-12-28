// Standalone x64 ABI probe. No audio, devices, network, or external file input.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <mfobjects.h>
#include <mferror.h>

static const GUID attributes = {0x2cd2d921, 0xc447, 0x44a7, {0xa1, 0x3c, 0x4a, 0xda, 0xbf, 0xc2, 0x47, 0xe3}};
static const GUID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID key = {0x88de693a, 0xc9ab, 0x4c02, {0x88, 0xaa, 0x55, 0x34, 0xba, 0x24, 0xe2, 0xe3}};
static const GUID random_access = {0x905a0fe1, 0xbc53, 0x11df, {0x8c, 0x49, 0, 0x1e, 0x4f, 0xc6, 0x86, 0xda}};

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    HMODULE sh = LoadLibraryW(L"shcore.dll");
    CHECK(ole && mf && sh);
    HRESULT(WINAPI * memory)(HGLOBAL, BOOL, IStream **) =
        (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    HRESULT(WINAPI * adapt)(IStream *, IMFByteStream **) =
        (void *)GetProcAddress(mf, "MFCreateMFByteStreamOnStream");
    HRESULT(WINAPI * wrap)(IMFByteStream *, IMFByteStream **) =
        (void *)GetProcAddress(mf, "MFCreateMFByteStreamWrapper");
    HRESULT(WINAPI * adapt_ex)(IUnknown *, IMFByteStream **) =
        (void *)GetProcAddress(mf, "MFCreateMFByteStreamOnStreamEx");
    HRESULT(WINAPI * to_random)(IStream *, int, REFIID, void **) =
        (void *)GetProcAddress(sh, "CreateRandomAccessStreamOverStream");
    CHECK(memory && adapt && wrap && adapt_ex && to_random);
    IStream *stream = NULL;
    CHECK(memory(NULL, TRUE, &stream) == S_OK && stream);
    IMFByteStream *source = NULL, *wrapper = NULL, *second = NULL;
    CHECK(adapt(stream, &source) == S_OK && source);
    CHECK(wrap(source, &wrapper) == S_OK && wrapper && wrapper != source);
    CHECK(adapt_ex((IUnknown *)stream, &second) == E_NOINTERFACE && !second);

    IMFAttributes *view = NULL, *raw = NULL;
    CHECK(IMFByteStream_QueryInterface(wrapper, &attributes, (void **)&view) == S_OK && view);
    CHECK(IMFByteStream_QueryInterface(source, &attributes, (void **)&raw) == S_OK && raw);
    IUnknown *id = NULL;
    CHECK(IMFAttributes_QueryInterface(view, &unknown, (void **)&id) == S_OK);
    CHECK(id == (IUnknown *)wrapper);
    IUnknown_Release(id);
    // SetDouble takes a GUID in RDX and a double in XMM2. The wrapped object
    // must see both parameters at the same positions after the second dispatch.
    CHECK(IMFAttributes_SetDouble(view, &key, -13.625) == S_OK);
    double value = 0.0;
    CHECK(IMFAttributes_GetDouble(raw, &key, &value) == S_OK && value == -13.625);
    IMFAttributes_Release(raw);

    const BYTE payload[] = {'a', 0, 'b', 'c', 'd'};
    ULONG count = 0;
    CHECK(IMFByteStream_Write(wrapper, payload, sizeof(payload), &count) == S_OK && count == 5);
    QWORD pos = 0;
    CHECK(IMFByteStream_GetLength(source, &pos) == S_OK && pos == 5);
    CHECK(IMFByteStream_Seek(wrapper, msoCurrent, -6, 0, &pos) == E_INVALIDARG && pos == 5);
    CHECK(IMFByteStream_Seek(wrapper, msoCurrent, -4, 0, &pos) == S_OK && pos == 1);
    BYTE output[7];
    memset(output, 0xff, sizeof(output));
    CHECK(IMFByteStream_Read(wrapper, output + 1, 5, &count) == S_OK && count == 4);
    CHECK(!memcmp(output + 1, payload + 1, 4) && output[0] == 0xff && output[5] == 0xff);
    BOOL end = FALSE;
    CHECK(IMFByteStream_IsEndOfStream(wrapper, &end) == S_OK && end);
    CHECK(IMFByteStream_Close(wrapper) == S_OK);
    CHECK(IMFByteStream_GetLength(wrapper, &pos) == MF_E_INVALIDREQUEST);
    CHECK(IMFAttributes_GetDouble(view, &key, &value) == S_OK && value == -13.625);
    IMFAttributes_Release(view);
    CHECK(IMFByteStream_Release(wrapper) == 0);
    CHECK(IMFByteStream_GetCurrentPosition(source, &pos) == S_OK && pos == 5);
    CHECK(IMFByteStream_Release(source) == 0);

    IUnknown *random = NULL;
    CHECK(to_random(stream, 0, &random_access, (void **)&random) == S_OK && random);
    CHECK(adapt_ex(random, &second) == S_OK && second);
    IUnknown_Release(random);
    CHECK(IMFByteStream_GetLength(second, &pos) == S_OK && pos == 5);
    CHECK(IMFByteStream_Read(second, output, 5, &count) == S_OK && count == 5);
    CHECK(!memcmp(output, payload, 5));
    CHECK(IMFByteStream_Release(second) == 0);
    CHECK(IStream_Release(stream) == 0);
    CHECK(FreeLibrary(sh) && FreeLibrary(mf) && FreeLibrary(ole));
    puts("PASS mf_streams");
    return 0;
}
