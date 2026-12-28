#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <d3d9.h>
#include <dxva2api.h>
#include <mfapi.h>
#include <mfidl.h>

/* A fully CPU-backed guest surface and DXVA service. No device is opened. */
static const GUID surface_iid = {
    0x0cfbaf3a, 0x9ff6, 0x429a, {0x99, 0xb3, 0xa2, 0x79, 0x6a, 0xf8, 0xb8, 0x9b}};
static const GUID manager_iid = {
    0xa0cade0f, 0x06d5, 0x4cf4, {0xa1, 0xc7, 0xf3, 0xcd, 0xd7, 0x25, 0xaa, 0x75}};
static const GUID processor_iid = {
    0xfc51a552, 0xd5e7, 0x11d9, {0xaf, 0x55, 0x00, 0x05, 0x4e, 0x43, 0xff, 0x02}};
static const GUID allocator_iid = {
    0x86cbc910, 0xe533, 0x4751, {0x8e, 0x3b, 0xf1, 0x9b, 0x5b, 0x80, 0x6a, 0x03}};
static const GUID service_iid = {
    0xfa993888, 0x4383, 0x415a, {0xa9, 0x30, 0xdd, 0x47, 0x2a, 0x8c, 0xf6, 0xf7}};
static const GUID two_d_iid = {0x33ae5ea6, 0x4316, 0x436f, {0x8d, 0xdd, 0xd7, 0x3d, 0x22, 0xf8, 0x29, 0xec}};
static const GUID buffer_service = {
    0xa562248c, 0x9ac6, 0x4ffc, {0x9f, 0xba, 0x3a, 0xf8, 0xf8, 0xad, 0x1a, 0x4d}};
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

#define REFCOUNTED(type, name)                                                                 \
    static ULONG name##_refs = 1;                                                              \
    static ULONG WINAPI name##_add(type *self) {                                               \
        (void)self;                                                                            \
        return ++name##_refs;                                                                  \
    }                                                                                          \
    static ULONG WINAPI name##_release(type *self) {                                           \
        (void)self;                                                                            \
        return --name##_refs;                                                                  \
    }                                                                                          \
    static HRESULT WINAPI name##_query(type *self, REFIID iid, void **out) {                   \
        *out = NULL;                                                                           \
        if (memcmp(iid, &name##_iid, sizeof(GUID)) && memcmp(iid, &unknown_iid, sizeof(GUID))) \
            return E_NOINTERFACE;                                                              \
        *out = self;                                                                           \
        name##_add(self);                                                                      \
        return S_OK;                                                                           \
    }

REFCOUNTED(IDirect3DSurface9, surface)
REFCOUNTED(IDirectXVideoProcessorService, processor)
REFCOUNTED(IDirect3DDeviceManager9, manager)

static DWORD pixels[6] = {1, 2, 0xeeeeeeee, 3, 4, 0xdddddddd};
static UINT locked, created, handles;
static HRESULT WINAPI describe(IDirect3DSurface9 *self, D3DSURFACE_DESC *desc) {
    (void)self;
    memset(desc, 0, sizeof(*desc));
    desc->Format = D3DFMT_X8R8G8B8;
    desc->Type = D3DRTYPE_SURFACE;
    desc->Width = desc->Height = 2;
    return S_OK;
}
static HRESULT WINAPI map_surface(IDirect3DSurface9 *self, D3DLOCKED_RECT *rect, const RECT *area,
                                  DWORD flags) {
    (void)self;
    if (area || flags || locked)
        return E_INVALIDARG;
    rect->Pitch = 12;
    rect->pBits = pixels;
    ++locked;
    return S_OK;
}
static HRESULT WINAPI unmap_surface(IDirect3DSurface9 *self) {
    (void)self;
    if (!locked)
        return E_FAIL;
    --locked;
    return S_OK;
}
static IDirect3DSurface9Vtbl surface_vtable = {
    .QueryInterface = surface_query,
    .AddRef = surface_add,
    .Release = surface_release,
    .GetDesc = describe,
    .LockRect = map_surface,
    .UnlockRect = unmap_surface,
};
static IDirect3DSurface9 surface = {&surface_vtable};

static HRESULT WINAPI create_surface(IDirectXVideoProcessorService *self, UINT width, UINT height, UINT back,
                                     D3DFORMAT format, D3DPOOL pool, DWORD usage, DWORD kind,
                                     IDirect3DSurface9 **out, HANDLE *shared) {
    (void)self;
    /* out and shared are the ninth and tenth Win64 callback arguments. */
    if (width != 2 || height != 2 || back || format != D3DFMT_X8R8G8B8 || pool != D3DPOOL_DEFAULT || usage ||
        kind != DXVA2_VideoProcessorRenderTarget || !out || shared || handles != 1)
        return E_INVALIDARG;
    ++created;
    *out = &surface;
    surface_add(&surface);
    return S_OK;
}
static IDirectXVideoProcessorServiceVtbl processor_vtable = {
    .QueryInterface = processor_query,
    .AddRef = processor_add,
    .Release = processor_release,
    .CreateSurface = create_surface,
};
static IDirectXVideoProcessorService processor = {&processor_vtable};
static HRESULT WINAPI open_handle(IDirect3DDeviceManager9 *self, HANDLE *out) {
    if (handles)
        return E_FAIL;
    ++handles;
    *out = self;
    return S_OK;
}
static HRESULT WINAPI close_handle(IDirect3DDeviceManager9 *self, HANDLE handle) {
    if (!handles || self != handle)
        return E_FAIL;
    --handles;
    return S_OK;
}
static HRESULT WINAPI get_service(IDirect3DDeviceManager9 *self, HANDLE handle, REFIID iid, void **out) {
    if (!handles || self != handle)
        return E_FAIL;
    return processor_query(&processor, iid, out);
}
static IDirect3DDeviceManager9Vtbl manager_vtable = {
    .QueryInterface = manager_query,
    .AddRef = manager_add,
    .Release = manager_release,
    .OpenDeviceHandle = open_handle,
    .CloseDeviceHandle = close_handle,
    .GetVideoService = get_service,
};
static IDirect3DDeviceManager9 manager = {&manager_vtable};

typedef HRESULT(WINAPI *MakeBuffer)(REFIID, IUnknown *, BOOL, IMFMediaBuffer **);
typedef HRESULT(WINAPI *MakeAllocator)(REFIID, void **);
typedef HRESULT(WINAPI *MakeBitmap)(const BITMAPINFOHEADER *, UINT32, DWORD, DWORD, MFVideoInterlaceMode,
                                    UINT64, DWORD, DWORD, DWORD, IMFVideoMediaType **);

int main(void) {
    HMODULE mf = LoadLibraryA("mfplat.dll");
    HMODULE evr = LoadLibraryA("evr.dll");
    CHECK(mf && evr);
    MakeBuffer wrap = (MakeBuffer)GetProcAddress(evr, "MFCreateDXSurfaceBuffer");
    MakeAllocator allocate = (MakeAllocator)GetProcAddress(evr, "MFCreateVideoSampleAllocator");
    MakeBitmap bitmap = (MakeBitmap)GetProcAddress(mf, "MFCreateVideoMediaTypeFromBitMapInfoHeaderEx");
    CHECK(wrap && allocate && bitmap);

    IMFMediaBuffer *buffer = NULL;
    CHECK(wrap(&unknown_iid, (IUnknown *)&surface, TRUE, &buffer) == E_INVALIDARG && !buffer);
    CHECK(wrap(&surface_iid, (IUnknown *)&surface, TRUE, &buffer) == S_OK && surface_refs == 2);
    BYTE *data = NULL;
    DWORD length = 0;
    CHECK(IMFMediaBuffer_Lock(buffer, &data, &length, NULL) == S_OK && length == 16 && !locked);
    const DWORD expected[] = {3, 4, 1, 2};
    CHECK(!memcmp(data, expected, 16));
    data[0] = 0x77;
    CHECK(IMFMediaBuffer_Unlock(buffer) == S_OK && pixels[3] == 0x77 && !locked);
    CHECK(pixels[2] == 0xeeeeeeee && pixels[5] == 0xdddddddd);
    CHECK(IMFMediaBuffer_Release(buffer) == 0 && surface_refs == 1);

    BITMAPINFOHEADER bmi = {0};
    bmi.biSize = sizeof(bmi);
    bmi.biWidth = 2;
    bmi.biHeight = -2;
    bmi.biPlanes = 1;
    bmi.biBitCount = 32;
    IMFVideoMediaType *video = NULL;
    CHECK(bitmap(&bmi, 40, 1, 1, MFVideoInterlace_Progressive, 0, 30, 1, 0, &video) == S_OK);
    IMFVideoSampleAllocator *allocator = NULL;
    CHECK(allocate(&allocator_iid, (void **)&allocator) == S_OK);
    CHECK(IMFVideoSampleAllocator_SetDirectXManager(allocator, (IUnknown *)&manager) == S_OK);
    CHECK(IMFVideoSampleAllocator_InitializeSampleAllocator(allocator, 1, (IMFMediaType *)video) == S_OK);
    CHECK(created == 1 && !handles && processor_refs == 1);
    IMFVideoMediaType_Release(video);
    IMFSample *sample = NULL;
    CHECK(IMFVideoSampleAllocator_AllocateSample(allocator, &sample) == S_OK);
    CHECK(IMFSample_GetBufferByIndex(sample, 0, &buffer) == S_OK);
    IMF2DBuffer2 *image = NULL;
    CHECK(IMFMediaBuffer_QueryInterface(buffer, &two_d_iid, (void **)&image) == S_OK);
    BYTE *start = NULL;
    LONG pitch = 0;
    CHECK(IMF2DBuffer2_Lock2DSize(image, MF2DBuffer_LockFlags_Read, &data, &pitch, &start, &length) == S_OK);
    CHECK(data == (BYTE *)pixels && data == start && pitch == 12 && length == 24 && locked == 1);
    CHECK(IMF2DBuffer2_Unlock2D(image) == S_OK && !locked);
    IMFGetService *service = NULL;
    CHECK(IMF2DBuffer2_QueryInterface(image, &service_iid, (void **)&service) == S_OK);
    IDirect3DSurface9 *returned = NULL;
    CHECK(IMFGetService_GetService(service, &buffer_service, &surface_iid, (void **)&returned) == S_OK);
    CHECK(returned == &surface);
    IDirect3DSurface9_Release(returned);
    IMFGetService_Release(service);
    IMF2DBuffer2_Release(image);
    IMFMediaBuffer_Release(buffer);
    IMFSample_Release(sample);
    CHECK(IMFVideoSampleAllocator_UninitializeSampleAllocator(allocator) == S_OK);
    CHECK(IMFVideoSampleAllocator_Release(allocator) == 0);
    CHECK(manager_refs == 1 && surface_refs == 1 && processor_refs == 1 && !handles);
    puts("PASS mf_dx9_surface");
    return 0;
}
