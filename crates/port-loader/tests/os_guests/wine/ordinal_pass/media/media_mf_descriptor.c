// MF presentation descriptor and media type lists, mfidl.h.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfidl.h>

typedef HRESULT (WINAPI *create_type)(IMFMediaType **);
typedef HRESULT (WINAPI *create_sd)(DWORD,DWORD,IMFMediaType **,IMFStreamDescriptor **);
typedef HRESULT (WINAPI *create_pd)(DWORD,IMFStreamDescriptor **,IMFPresentationDescriptor **);
typedef HRESULT (WINAPI *save_pd)(IMFPresentationDescriptor *, DWORD *, BYTE **);
typedef HRESULT (WINAPI *load_pd)(DWORD, const BYTE *, IMFPresentationDescriptor **);
typedef void (WINAPI *free_data)(void *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mf = LoadLibraryW(L"mfplat.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && ole);
    create_type make_type = (void *)GetProcAddress(mf,"MFCreateMediaType");
    create_sd make_sd = (void *)GetProcAddress(mf,"MFCreateStreamDescriptor");
    create_pd make_pd = (void *)GetProcAddress(mf,"MFCreatePresentationDescriptor");
    save_pd save = (void *)GetProcAddress(mf,"MFSerializePresentationDescriptor");
    load_pd load = (void *)GetProcAddress(mf,"MFDeserializePresentationDescriptor");
    free_data release = (void *)GetProcAddress(ole,"CoTaskMemFree");
    CHECK(make_type && make_sd && make_pd && save && load && release);

    const GUID key = {0xcadb2868,0x3756,0x4771,{0xb5,0xbf,0xb0,0xc4,0xe2,0xb2,0x7e,0x58}};
    IMFMediaType *mt = NULL;
    IMFStreamDescriptor *sd = NULL;
    IMFPresentationDescriptor *pd = NULL;
    CHECK(make_type(&mt) == S_OK && mt);
    CHECK(IMFMediaType_SetUINT32(mt,&key,42) == S_OK);
    CHECK(make_sd(93,1,&mt,&sd) == S_OK && sd);
    IMFMediaType_Release(mt);
    CHECK(make_pd(1,&sd,&pd) == S_OK && pd);
    IMFStreamDescriptor_Release(sd);
    CHECK(IMFPresentationDescriptor_SelectStream(pd,0) == S_OK);
    CHECK(IMFPresentationDescriptor_SetUINT32(pd,&key,88) == S_OK);
    DWORD size = 0;
    BYTE *data = NULL;
    CHECK(save(pd,&size,&data) == S_OK && size > 1 && data);
    IMFPresentationDescriptor_Release(pd);

    pd = (IMFPresentationDescriptor *)(uintptr_t)0xdeaf;
    CHECK(FAILED(load(size-1,data,&pd)));
    CHECK(pd == (IMFPresentationDescriptor *)(uintptr_t)0xdeaf);
    pd = NULL;
    CHECK(load(size,data,&pd) == S_OK && pd);
    release(data);
    UINT32 value = 0;
    CHECK(IMFPresentationDescriptor_GetUINT32(pd,&key,&value) == S_OK && value == 88);
    sd = NULL;
    BOOL selected = FALSE;
    CHECK(IMFPresentationDescriptor_GetStreamDescriptorByIndex(pd,0,&selected,&sd) == S_OK);
    CHECK(selected && sd);
    IMFPresentationDescriptor_Release(pd);
    DWORD id = 0;
    CHECK(IMFStreamDescriptor_GetStreamIdentifier(sd,&id) == S_OK && id == 93);
    IMFMediaTypeHandler *handler = NULL;
    CHECK(IMFStreamDescriptor_GetMediaTypeHandler(sd,&handler) == S_OK && handler);
    IMFStreamDescriptor_Release(sd);
    mt = NULL;
    CHECK(IMFMediaTypeHandler_GetMediaTypeByIndex(handler,0,&mt) == S_OK && mt);
    IMFMediaTypeHandler_Release(handler);
    CHECK(IMFMediaType_GetUINT32(mt,&key,&value) == S_OK && value == 42);
    IMFMediaType_Release(mt);
    puts("PASS media_mf_descriptor");
    return 0;
}
