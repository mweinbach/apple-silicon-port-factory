// Private factories declared by Wine 12 winegstreamer.spec.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mftransform.h>
#include <mediaobj.h>

typedef HRESULT (WINAPI *new_video)(IMFTransform **);
typedef HRESULT (WINAPI *new_dmo)(IUnknown *, REFIID, void **);
typedef HRESULT (WINAPI *new_reader)(IUnknown *, void **);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"winegstreamer.dll");
    CHECK(lib);
    new_video video = (void *)GetProcAddress(lib, "winegstreamer_create_video_decoder");
    new_dmo audio = (void *)GetProcAddress(lib, "winegstreamer_create_wma_decoder");
    new_reader reader = (void *)GetProcAddress(lib, "winegstreamer_create_wm_sync_reader");
    CHECK(video && audio && reader);
    const GUID iid_mft = {0xbf94c121,0x5b05,0x4e6f,{0x80,0x00,0xba,0x59,0x89,0x61,0x41,0x4d}};
    const GUID iid_dmo = {0xd8ad0f58,0x5494,0x4102,{0x97,0xc5,0xec,0x79,0x8e,0x59,0xbc,0xf4}};
    const GUID iid_sync = {0xfaed3d21,0x1b6b,0x4af7,{0x8c,0xb6,0x3e,0x18,0x9b,0xbc,0x18,0x7b}};
    const GUID subtype = {0xf7e34c9a,0x42e8,0x4714,{0xb7,0x4b,0xcb,0x29,0xd7,0x2c,0x35,0xe5}};
    IMFTransform *t = NULL;
    IMFMediaType *type = NULL;
    IUnknown *sync = NULL, *again = NULL;
    IMediaObject *dmo = NULL;
    DWORD in = 0, out = 0;
    GUID format = {0};
    CHECK(video(NULL) == E_POINTER);
    CHECK(video(&t) == S_OK && t);
    CHECK(IMFTransform_GetStreamCount(t, &in, &out) == S_OK && in == 1 && out == 1);
    CHECK(IMFTransform_GetOutputAvailableType(t, 0, 0, &type) == (HRESULT)0xc00d6d60 && !type);
    CHECK(IMFTransform_GetInputAvailableType(t, 0, 0, &type) == S_OK && type);
    CHECK(IMFMediaType_GetGUID(type, &subtype, &format) == S_OK && format.Data1 == 0x30355649);
    CHECK(IMFTransform_SetInputType(t, 0, type, MFT_SET_TYPE_TEST_ONLY) == S_OK);
    IMFMediaType_Release(type);
    type = NULL;
    CHECK(IMFTransform_GetInputCurrentType(t, 0, &type) == (HRESULT)0xc00d6d60 && !type);
    CHECK(IMFTransform_Release(t) == 0);
    CHECK(reader(NULL, (void **)&sync) == S_OK && sync);
    CHECK(IUnknown_QueryInterface(sync, &iid_sync, (void **)&again) == S_OK && again == sync);
    CHECK(IUnknown_Release(again) == 1);
    void *sentinel = (void *)(uintptr_t)0xabcd;
    CHECK(audio(sync, &iid_mft, &sentinel) == E_NOINTERFACE && sentinel == (void *)(uintptr_t)0xabcd);
    CHECK(IUnknown_Release(sync) == 0);
    CHECK(audio(NULL, &iid_dmo, (void **)&dmo) == S_OK && dmo);
    CHECK(IMediaObject_QueryInterface(dmo, &iid_mft, (void **)&t) == S_OK && t);
    in = out = 0;
    CHECK(IMediaObject_GetStreamCount(dmo, &in, &out) == S_OK && in == 1 && out == 1);
    out = 0x90abcdef;
    CHECK(IMFTransform_GetInputStatus(t, 0, &out) == (HRESULT)0xc00d6d60 && out == 0x90abcdef);
    CHECK(IMFTransform_Release(t) == 1);
    CHECK(IMediaObject_Release(dmo) == 0);
    puts("PASS media_winegstreamer");
    return 0;
}
