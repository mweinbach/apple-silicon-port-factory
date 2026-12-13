// mfidl.h capture enumeration and activation. No stream is started.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfidl.h>

typedef HRESULT (WINAPI *enumerate_t)(IMFAttributes *, IMFActivate ***, UINT32 *);
typedef HRESULT (WINAPI *source_t)(IMFAttributes *, IMFMediaSource **);
typedef HRESULT (WINAPI *activation_t)(IMFAttributes *, IMFActivate **);
typedef HRESULT (WINAPI *attributes_t)(IMFAttributes **, UINT32);
typedef void (WINAPI *free_t)(void *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mf = LoadLibraryW(L"mf.dll"), platform = LoadLibraryW(L"mfplat.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && platform && ole);
    enumerate_t enumerate = (void *)GetProcAddress(mf, "MFEnumDeviceSources");
    source_t create = (void *)GetProcAddress(mf, "MFCreateDeviceSource");
    activation_t factory = (void *)GetProcAddress(mf, "MFCreateDeviceSourceActivate");
    attributes_t attributes = (void *)GetProcAddress(platform, "MFCreateAttributes");
    free_t free_array = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(enumerate && create && factory && attributes && free_array);
    const GUID type = {0xc60ac5fe,0x252a,0x478f,{0xa0,0xef,0xbc,0x8f,0xa5,0xf7,0xca,0xd3}};
    const GUID video = {0x8ac3587a,0x4ae7,0x42d8,{0x99,0xe0,0x0a,0x60,0x13,0xee,0xf9,0x0f}};
    const GUID audio = {0x14dd9a1c,0x7cff,0x41be,{0xb1,0xb9,0xba,0x1a,0xc6,0xec,0xb5,0x71}};
    const GUID role = {0xbc9d118e,0x8c67,0x4a18,{0x85,0xd4,0x12,0xd3,0x00,0x40,0x05,0x52}};
    const GUID source_id = {0x279a808d,0xaec7,0x40c8,{0x9c,0x6b,0xa6,0xb4,0x92,0xc7,0x8a,0x66}};
    IMFActivate **items = (IMFActivate **)(uintptr_t)0x9999, *activation = NULL;
    IMFMediaSource *device = NULL;
    IMFAttributes *filter = NULL;
    UINT32 count = 0x1234;
    CHECK(attributes(&filter, 2) == S_OK && filter);
    CHECK(enumerate(filter, &items, &count) == (HRESULT)0xc00d36e6);
    CHECK(items == (IMFActivate **)(uintptr_t)0x9999 && count == 0x1234);
    CHECK(IMFAttributes_SetGUID(filter, &type, &video) == S_OK);
    CHECK(enumerate(filter, &items, &count) == S_OK && count == 0);
    CHECK(IMFAttributes_SetGUID(filter, &type, &audio) == S_OK);
    CHECK(IMFAttributes_SetUINT32(filter, &role, 3) == S_OK);
    CHECK(create(filter, &device) == E_INVALIDARG && !device);
    CHECK(IMFAttributes_SetUINT32(filter, &role, 2) == S_OK);
    CHECK(enumerate(filter, &items, &count) == S_OK && count == 1 && items && items[0]);
    UINT32 selected = 0;
    CHECK(IMFActivate_GetUINT32(items[0], &role, &selected) == S_OK && selected == 2);
    IMFActivate_Release(items[0]);
    free_array(items);
    CHECK(factory(filter, &activation) == S_OK && activation);
    CHECK(IMFActivate_ActivateObject(activation, &source_id, (void **)&device) == S_OK && device);
    DWORD flags = 0;
    CHECK(IMFMediaSource_GetCharacteristics(device, &flags) == S_OK && (flags & MFMEDIASOURCE_IS_LIVE));
    CHECK(IMFActivate_ShutdownObject(activation) == S_OK);
    CHECK(IMFMediaSource_GetCharacteristics(device, &flags) == (HRESULT)0xc00d3e85);
    IMFMediaSource_Release(device);
    IMFActivate_Release(activation);
    CHECK(create(filter, &device) == S_OK && device);
    CHECK(IMFMediaSource_Shutdown(device) == S_OK);
    IMFMediaSource_Release(device);
    IMFAttributes_Release(filter);
    puts("PASS media_mf_devices");
    return 0;
}
