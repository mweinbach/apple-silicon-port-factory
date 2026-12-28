#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <d3d11.h>
#include <mfapi.h>
#include <mfidl.h>

/* A CPU-backed D3D11 guest texture with a separate IDXGISurface vtable.
 * All callbacks execute in the guest, including the destination Lock2D. */
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID manager_iid = {
    0xeb533d5d, 0x2db6, 0x40f8, {0x97, 0xa9, 0x49, 0x46, 0x92, 0x01, 0x4f, 0x07}};
static const GUID device_iid = {0xdb6f6ddb, 0xac77, 0x4e88, {0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb, 0xf1, 0x40}};
static const GUID texture_iid = {
    0x6f15aaf2, 0xd208, 0x4e89, {0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c}};
static const GUID surface_iid = {
    0xcafcb56c, 0x6ac3, 0x4889, {0xbf, 0x47, 0x9e, 0x23, 0xbb, 0xd2, 0x60, 0xec}};
static const GUID alloc_iid = {0x545b3a48, 0x3283, 0x4f62, {0x86, 0x6f, 0xa6, 0x2d, 0x8f, 0x59, 0x8f, 0x9f}};
static const GUID image_iid = {0x33ae5ea6, 0x4316, 0x436f, {0x8d, 0xdd, 0xd7, 0x3d, 0x22, 0xf8, 0x29, 0xec}};
static const GUID buffer_iid = {0xe7174cfa, 0x1c9e, 0x48b1, {0x88, 0x66, 0x62, 0x62, 0x26, 0xbf, 0xc2, 0x58}};
static const GUID usage_key = {0xe85fe442, 0x2ca3, 0x486e, {0xa9, 0xc7, 0x10, 0x9d, 0xda, 0x60, 0x98, 0x80}};
static ULONG texture_refs = 1, manager_refs = 1, device_refs = 1;
static UINT handles, created, maps, locks, unlocks;
static BYTE pixels[12] = {1, 2, 3, 4, 0x99, 0x99, 5, 6, 7, 8, 0x99, 0x99};
static BYTE destination[14];
static LONG pitch = 6, dest_pitch = 7;
static ID3D11Texture2D texture;
static IDXGISurface surface;

static HRESULT WINAPI texture_qi(ID3D11Texture2D *self, REFIID iid, void **out) {
    *out = NULL;
    if (!memcmp(iid, &texture_iid, 16) || !memcmp(iid, &unknown_iid, 16))
        *out = self;
    else if (!memcmp(iid, &surface_iid, 16))
        *out = &surface;
    else
        return E_NOINTERFACE;
    ++texture_refs;
    return S_OK;
}
#define REFS(type, prefix, counter)                    \
    static ULONG WINAPI prefix##_add(type *self) {     \
        (void)self;                                    \
        return ++counter;                              \
    }                                                  \
    static ULONG WINAPI prefix##_release(type *self) { \
        (void)self;                                    \
        return --counter;                              \
    }
REFS(ID3D11Texture2D, texture, texture_refs)
REFS(IDXGISurface, surface, texture_refs)
REFS(ID3D11Device, device, device_refs)
REFS(IMFDXGIDeviceManager, manager, manager_refs)

static HRESULT WINAPI surface_qi(IDXGISurface *self, REFIID iid, void **out) {
    (void)self;
    return texture_qi(&texture, iid, out);
}
static HRESULT WINAPI describe(IDXGISurface *self, DXGI_SURFACE_DESC *desc) {
    (void)self;
    *desc = (DXGI_SURFACE_DESC){1, 2, DXGI_FORMAT_B8G8R8X8_UNORM, {1, 0}};
    return S_OK;
}
static HRESULT WINAPI map_surface(IDXGISurface *self, DXGI_MAPPED_RECT *rect, UINT flags) {
    (void)self;
    if (maps || flags != (DXGI_MAP_READ | DXGI_MAP_WRITE))
        return E_INVALIDARG;
    ++maps;
    rect->Pitch = pitch;
    rect->pBits = pixels;
    return S_OK;
}
static HRESULT WINAPI unmap(IDXGISurface *self) {
    (void)self;
    if (!maps)
        return E_INVALIDARG;
    --maps;
    return S_OK;
}
static ID3D11Texture2DVtbl texture_vtable = {
    .QueryInterface = texture_qi, .AddRef = texture_add, .Release = texture_release};
static IDXGISurfaceVtbl surface_vtable = {.QueryInterface = surface_qi,
                                          .AddRef = surface_add,
                                          .Release = surface_release,
                                          .GetDesc = describe,
                                          .Map = map_surface,
                                          .Unmap = unmap};
static HRESULT WINAPI create_texture(ID3D11Device *self, const D3D11_TEXTURE2D_DESC *desc,
                                     const D3D11_SUBRESOURCE_DATA *initial, ID3D11Texture2D **out) {
    (void)self;
    if (initial || !out || !desc || desc->Width != 1 || desc->Height != 2 ||
        desc->Format != DXGI_FORMAT_B8G8R8X8_UNORM || desc->Usage != D3D11_USAGE_STAGING || desc->BindFlags ||
        desc->CPUAccessFlags != (D3D11_CPU_ACCESS_READ | D3D11_CPU_ACCESS_WRITE))
        return E_INVALIDARG;
    ++created;
    texture_add(&texture);
    *out = &texture;
    return S_OK;
}
static ID3D11DeviceVtbl device_vtable = {
    .AddRef = device_add, .Release = device_release, .CreateTexture2D = create_texture};
static ID3D11Device device = {&device_vtable};
static HRESULT WINAPI manager_qi(IMFDXGIDeviceManager *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &manager_iid, 16) && memcmp(iid, &unknown_iid, 16))
        return E_NOINTERFACE;
    manager_add(self);
    *out = self;
    return S_OK;
}
static HRESULT WINAPI open_manager(IMFDXGIDeviceManager *self, HANDLE *handle) {
    ++handles;
    *handle = (HANDLE)self;
    return S_OK;
}
static HRESULT WINAPI close_manager(IMFDXGIDeviceManager *self, HANDLE handle) {
    if (!handles || handle != (HANDLE)self)
        return E_INVALIDARG;
    --handles;
    return S_OK;
}
static HRESULT WINAPI service(IMFDXGIDeviceManager *self, HANDLE h, REFIID iid, void **out) {
    if (!handles || h != (HANDLE)self || memcmp(iid, &device_iid, 16))
        return E_INVALIDARG;
    device_add(&device);
    *out = &device;
    return S_OK;
}
static IMFDXGIDeviceManagerVtbl manager_vtable = {.QueryInterface = manager_qi,
                                                  .AddRef = manager_add,
                                                  .Release = manager_release,
                                                  .OpenDeviceHandle = open_manager,
                                                  .CloseDeviceHandle = close_manager,
                                                  .GetVideoService = service};
static IMFDXGIDeviceManager manager = {&manager_vtable};
static HRESULT WINAPI dest_lock(IMF2DBuffer2 *self, BYTE **out, LONG *row) {
    (void)self;
    ++locks;
    *out = destination;
    *row = dest_pitch;
    return S_OK;
}
static HRESULT WINAPI dest_lock_size(IMF2DBuffer2 *self, MF2DBuffer_LockFlags flags, BYTE **out, LONG *row,
                                     BYTE **base, DWORD *length) {
    if (flags != MF2DBuffer_LockFlags_Write || !base || !length)
        return E_INVALIDARG;
    *base = destination;
    *length = sizeof(destination);
    return dest_lock(self, out, row);
}
static HRESULT WINAPI dest_unlock(IMF2DBuffer2 *self) {
    (void)self;
    ++unlocks;
    return S_OK;
}
static IMF2DBuffer2Vtbl destination_vtable = {
    .Lock2D = dest_lock, .Unlock2D = dest_unlock, .Lock2DSize = dest_lock_size};
static IMF2DBuffer2 dest = {&destination_vtable};
typedef HRESULT(WINAPI *MakeBitmap)(const BITMAPINFOHEADER *, UINT32, DWORD, DWORD, MFVideoInterlaceMode,
                                    UINT64, DWORD, DWORD, DWORD, IMFVideoMediaType **);
typedef HRESULT(WINAPI *CreateAllocator)(REFIID, void **);
typedef HRESULT(WINAPI *CreateAttrs)(IMFAttributes **, UINT32);
int main(void) {
    texture.lpVtbl = &texture_vtable;
    surface.lpVtbl = &surface_vtable;
    HMODULE mf = LoadLibraryA("mfplat.dll");
    CHECK(mf);
    MakeBitmap bitmap = (MakeBitmap)GetProcAddress(mf, "MFCreateVideoMediaTypeFromBitMapInfoHeaderEx");
    CreateAllocator allocator = (CreateAllocator)GetProcAddress(mf, "MFCreateVideoSampleAllocatorEx");
    CreateAttrs attributes = (CreateAttrs)GetProcAddress(mf, "MFCreateAttributes");
    CHECK(bitmap && allocator && attributes);
    BITMAPINFOHEADER header = {0};
    header.biSize = sizeof(header);
    header.biWidth = 1;
    header.biHeight = -2;
    header.biPlanes = 1;
    header.biBitCount = 32;
    IMFVideoMediaType *video = NULL;
    CHECK(bitmap(&header, sizeof(header), 1, 1, MFVideoInterlace_Progressive, 0, 30, 1, 0, &video) == S_OK);
    IMFVideoSampleAllocatorEx *a = NULL;
    IMFAttributes *attrs = NULL;
    CHECK(allocator(&alloc_iid, (void **)&a) == S_OK);
    CHECK(attributes(&attrs, 1) == S_OK);
    CHECK(IMFAttributes_SetUINT32(attrs, &usage_key, D3D11_USAGE_STAGING) == S_OK);
    CHECK(IMFVideoSampleAllocatorEx_SetDirectXManager(a, (IUnknown *)&manager) == S_OK);
    CHECK(IMFVideoSampleAllocatorEx_InitializeSampleAllocatorEx(a, 1, 1, attrs, (IMFMediaType *)video) ==
          S_OK);
    IMFAttributes_Release(attrs);
    IMFVideoMediaType_Release(video);
    CHECK(created == 1 && device_refs == 1 && manager_refs == 2 && !handles);
    IMFSample *sample = NULL;
    IMFMediaBuffer *buf = NULL;
    IMFDXGIBuffer *resource = NULL;
    ID3D11Texture2D *object = NULL;
    IMF2DBuffer2 *image = NULL;
    CHECK(IMFVideoSampleAllocatorEx_AllocateSample(a, &sample) == S_OK);
    CHECK(IMFSample_GetBufferByIndex(sample, 0, &buf) == S_OK);
    CHECK(IMFMediaBuffer_QueryInterface(buf, &buffer_iid, (void **)&resource) == S_OK);
    CHECK(IMFDXGIBuffer_GetResource(resource, &texture_iid, (void **)&object) == S_OK && object == &texture);
    ID3D11Texture2D_Release(object);
    IMFDXGIBuffer_Release(resource);
    CHECK(IMFMediaBuffer_QueryInterface(buf, &image_iid, (void **)&image) == S_OK);
    BYTE *line = NULL, *base = NULL;
    LONG row = 0;
    DWORD length = 0;
    CHECK(IMF2DBuffer2_Lock2DSize(image, MF2DBuffer_LockFlags_ReadWrite, &line, &row, &base, &length) ==
          S_OK);
    CHECK(line == pixels && base == pixels && length == 12 && row == 6 && maps == 1);
    line[1] = 0xab;
    CHECK(IMF2DBuffer2_Unlock2D(image) == S_OK && !maps);
    memset(destination, 0xcc, sizeof(destination));
    CHECK(IMF2DBuffer2_Copy2DTo(image, &dest) == S_OK && !maps && locks == 1 && unlocks == 1);
    CHECK(!memcmp(destination, pixels, 4) && destination[1] == 0xab &&
          !memcmp(destination + 7, pixels + 6, 4));
    CHECK(destination[4] == 0xcc && destination[6] == 0xcc && destination[11] == 0xcc);
    dest_pitch = 3;
    CHECK(IMF2DBuffer2_Copy2DTo(image, &dest) == E_INVALIDARG && !maps && locks == 2 && unlocks == 2);
    pitch = 3;
    CHECK(IMF2DBuffer2_Copy2DTo(image, &dest) == E_INVALIDARG && !maps && locks == 2 && unlocks == 2);
    IMF2DBuffer2_Release(image);
    IMFMediaBuffer_Release(buf);
    IMFSample_Release(sample);
    CHECK(IMFVideoSampleAllocatorEx_Release(a) == 0 && texture_refs == 1 && manager_refs == 1);
    puts("PASS mf_dxgi_allocator");
    return 0;
}
