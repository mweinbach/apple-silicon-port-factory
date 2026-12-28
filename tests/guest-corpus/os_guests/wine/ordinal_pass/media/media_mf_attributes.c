// mfobjects.h IMFAttributes and IStream methods. Use a private HGLOBAL stream.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <mfobjects.h>

typedef HRESULT (WINAPI *memory_stream)(HGLOBAL, BOOL, IStream **);
typedef HRESULT (WINAPI *attributes)(IMFAttributes **, UINT32);
typedef HRESULT (WINAPI *stream_attributes)(IMFAttributes *, DWORD, IStream *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mf = LoadLibraryW(L"mfplat.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && ole);
    memory_stream memory = (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    attributes create = (void *)GetProcAddress(mf, "MFCreateAttributes");
    stream_attributes save = (void *)GetProcAddress(mf, "MFSerializeAttributesToStream");
    stream_attributes load = (void *)GetProcAddress(mf, "MFDeserializeAttributesFromStream");
    CHECK(memory && create && save && load);
    IStream *stream = NULL;
    IMFAttributes *source = NULL, *dest = NULL;
    const GUID key = {0xb15576c0, 0xd275, 0x439f, {0x91,0x4e,0x9b,0x53,0x28,0x4e,0xe2,0x11}};
    const GUID object = {0xa12a4387, 0xebed, 0x4a20, {0x94,0xa0,0x39,0x56,0x52,0x48,0x59,0x79}};
    CHECK(memory(NULL, TRUE, &stream) == S_OK && stream);
    CHECK(create(&source, 0) == S_OK && source);
    CHECK(create(&dest, 0) == S_OK && dest);
    CHECK(IMFAttributes_SetUINT64(source, &key, UINT64_C(0x1020304050607080)) == S_OK);
    CHECK(IMFAttributes_SetUnknown(source, &object, (IUnknown *)stream) == S_OK);
    CHECK(IMFAttributes_SetUINT32(dest, &object, 1234) == S_OK);
    CHECK(save(source, 2, stream) == E_INVALIDARG);
    CHECK(save(source, 0, stream) == S_OK);
    CHECK(IMFAttributes_DeleteAllItems(source) == S_OK);
    LARGE_INTEGER zero = {0};
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(load(dest, 0, stream) == S_OK);
    UINT32 count = 0;
    UINT64 got = 0;
    CHECK(IMFAttributes_GetCount(dest, &count) == S_OK && count == 1);
    CHECK(IMFAttributes_GetUINT64(dest, &key, &got) == S_OK && got == UINT64_C(0x1020304050607080));
    CHECK(FAILED(load(dest, 0, stream)));
    got = 0;
    CHECK(IMFAttributes_GetUINT64(dest, &key, &got) == S_OK && got == UINT64_C(0x1020304050607080));
    IMFAttributes_Release(dest);
    IMFAttributes_Release(source);
    IStream_Release(stream);
    puts("PASS media_mf_attributes");
    return 0;
}
