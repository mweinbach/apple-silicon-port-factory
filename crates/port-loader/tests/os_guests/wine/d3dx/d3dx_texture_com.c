// CPU-only D3DX texture decode. Both device vtables belong to this guest.
// No hardware, windows, file writes, shader compilation or rendering.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <d3d10.h>
#include <d3d11.h>

typedef struct {
    UINT width, height, depth, arraySize, levels, misc, format, dimension, fileFormat;
} ImageInfo;
typedef struct {
    UINT width, height, depth, first, levels, usage, bind, cpu, misc, format, filter, mipFilter;
    ImageInfo *info;
} LoadInfo;
typedef HRESULT(WINAPI *FromMemory)(void *, const void *, SIZE_T, const LoadInfo *, void *, void **,
                                    HRESULT *);
typedef HRESULT(WINAPI *FromFile)(void *, const void *, const LoadInfo *, void *, void **, HRESULT *);
typedef HRESULT(WINAPI *FromResource)(void *, HMODULE, const void *, const LoadInfo *, void *, void **,
                                      HRESULT *);
typedef HRESULT(WINAPI *MakeProcessor)(void *, const LoadInfo *, void **);
typedef HRESULT(WINAPI *MakePump)(UINT, UINT, void **);
typedef HRESULT(WINAPI *Process)(void *, void *, SIZE_T);
typedef HRESULT(WINAPI *CreateObject)(void *, void **);
typedef HRESULT(WINAPI *Action)(void *);
typedef ULONG(WINAPI *Count)(void *);
#define METHOD(ptr, i, ty) ((ty)(*(void ***)(ptr))[i])
#define BIND(dll, type, name)                               \
    type name = (type)(void *)GetProcAddress((dll), #name); \
    CHECK(name != NULL)
_Static_assert(sizeof(ImageInfo) == 36 && sizeof(LoadInfo) == 56 && offsetof(LoadInfo, info) == 48,
               "load info");
_Static_assert(offsetof(ID3D10DeviceVtbl, CreateTexture1D) == 72 * sizeof(void *), "10 1D");
_Static_assert(offsetof(ID3D10DeviceVtbl, CreateTexture2D) == 73 * sizeof(void *), "10 2D");
_Static_assert(offsetof(ID3D10DeviceVtbl, CreateTexture3D) == 74 * sizeof(void *), "10 3D");
_Static_assert(offsetof(ID3D10DeviceVtbl, CreateShaderResourceView) == 75 * sizeof(void *), "10 SRV");
_Static_assert(offsetof(ID3D11DeviceVtbl, CreateTexture2D) == 5 * sizeof(void *), "11 2D");
_Static_assert(offsetof(ID3D11DeviceVtbl, CreateShaderResourceView) == 7 * sizeof(void *), "11 SRV");
_Static_assert(sizeof(D3D10_TEXTURE2D_DESC) == sizeof(D3D11_TEXTURE2D_DESC), "shared descriptor");
_Static_assert(sizeof(D3D10_SUBRESOURCE_DATA) == sizeof(D3D11_SUBRESOURCE_DATA), "shared initial data");

static BYTE bmp[] = {0x42, 0x4d, 70, 0,   0,   0,   0, 0, 0, 0, 54,  0, 0,   0, 40, 0, 0,  0,
                     2,    0,    0,  0,   2,   0,   0, 0, 1, 0, 24,  0, 0,   0, 0,  0, 16, 0,
                     0,    0,    0,  0,   0,   0,   0, 0, 0, 0, 0,   0, 0,   0, 0,  0, 0,  0,
                     255,  0,    0,  255, 255, 255, 0, 0, 0, 0, 255, 0, 255, 0, 0,  0};
static void *ten[76], *eleven[8], *tex[3], *srv[3];
static void **d10 = ten, **d11 = eleven, **texture = tex, **view = srv;
static ULONG deviceRefs = 1, textureRefs, viewRefs, uploads, views;
static BOOL failView;

static ULONG WINAPI addref(void *self) {
    if (self != &d10 && self != &d11)
        return 0;
    return ++deviceRefs;
}
static ULONG WINAPI release(void *self) {
    if (self == &texture)
        return --textureRefs;
    if (self == &view)
        return --viewRefs;
    if (self == &d10 || self == &d11)
        return --deviceRefs;
    return 0;
}
static HRESULT WINAPI create2d(void *self, const D3D10_TEXTURE2D_DESC *d, const D3D10_SUBRESOURCE_DATA *s,
                               void **out) {
    static const BYTE rgba[] = {255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255};
    static const BYTE small[] = {128, 128, 128, 255};
    if ((self != &d10 && self != &d11) || !d || !s || !out || d->Width != 2 || d->Height != 2 ||
        d->MipLevels != 2 || d->ArraySize != 1 || d->Format != DXGI_FORMAT_R8G8B8A8_UNORM ||
        d->Usage != D3D10_USAGE_DEFAULT || d->BindFlags != D3D10_BIND_SHADER_RESOURCE || d->MiscFlags ||
        d->CPUAccessFlags || d->SampleDesc.Count != 1 || d->SampleDesc.Quality != 0 ||
        s[0].SysMemPitch != 8 || s[0].SysMemSlicePitch != 16 || s[1].SysMemPitch != 4 ||
        s[1].SysMemSlicePitch != 4 || memcmp(s[0].pSysMem, rgba, sizeof rgba) ||
        memcmp(s[1].pSysMem, small, sizeof small))
        return E_UNEXPECTED;
    ++uploads;
    ++textureRefs;
    *out = &texture;
    return S_OK;
}
static HRESULT WINAPI create_view(void *self, void *resource, const void *desc, void **out) {
    if ((self != &d10 && self != &d11) || resource != &texture || !textureRefs || desc || !out)
        return E_UNEXPECTED;
    ++views;
    if (failView)
        return E_ACCESSDENIED;
    ++viewRefs;
    *out = &view;
    return S_OK;
}

int main(void) {
    HMODULE a = LoadLibraryA("d3dx10_43.dll"), b = LoadLibraryA("d3dx11_43.dll");
    CHECK(a && b);
    BIND(a, FromMemory, D3DX10CreateTextureFromMemory);
    BIND(a, FromMemory, D3DX10CreateShaderResourceViewFromMemory);
    BIND(a, FromFile, D3DX10CreateTextureFromFileA);
    BIND(a, FromFile, D3DX10CreateTextureFromFileW);
    BIND(a, FromFile, D3DX10CreateShaderResourceViewFromFileA);
    BIND(a, FromFile, D3DX10CreateShaderResourceViewFromFileW);
    BIND(a, FromResource, D3DX10CreateTextureFromResourceA);
    BIND(a, FromResource, D3DX10CreateTextureFromResourceW);
    BIND(a, FromResource, D3DX10CreateShaderResourceViewFromResourceA);
    BIND(a, FromResource, D3DX10CreateShaderResourceViewFromResourceW);
    BIND(a, MakePump, D3DX10CreateThreadPump);
    BIND(a, MakeProcessor, D3DX10CreateAsyncTextureProcessor);
    BIND(a, MakeProcessor, D3DX10CreateAsyncShaderResourceViewProcessor);
    BIND(b, MakeProcessor, D3DX11CreateAsyncTextureProcessor);
    BIND(b, MakeProcessor, D3DX11CreateAsyncShaderResourceViewProcessor);
    ten[1] = eleven[1] = (void *)addref;
    ten[2] = eleven[2] = tex[2] = srv[2] = (void *)release;
    ten[73] = eleven[5] = (void *)create2d;
    ten[75] = eleven[7] = (void *)create_view;

    void *out = (void *)(uintptr_t)123;
    HRESULT hr = E_PENDING;
    CHECK(D3DX10CreateTextureFromMemory(NULL, bmp, sizeof bmp, NULL, NULL, &out, &hr) == E_INVALIDARG);
    CHECK(hr == E_PENDING && out == (void *)(uintptr_t)123);
    CHECK(D3DX10CreateTextureFromMemory(&d10, bmp, sizeof bmp - 1, NULL, NULL, &out, &hr) == E_FAIL);
    CHECK(hr == E_FAIL && out == (void *)(uintptr_t)123 && !uploads);
    ImageInfo info;
    memset(&info, 0, sizeof info);
    LoadInfo opts;
    memset(&opts, 0xff, sizeof opts);
    opts.info = &info;
    BYTE args[sizeof opts + 2];
    memcpy(args + 1, &opts, sizeof opts);
    CHECK(D3DX10CreateTextureFromMemory(&d10, bmp, sizeof bmp, (void *)(args + 1), NULL, &out, &hr) == S_OK);
    CHECK(hr == S_OK && out == &texture && textureRefs == 1 && uploads == 1);
    CHECK(info.width == 2 && info.height == 2 && info.levels == 1 && info.arraySize == 1 &&
          info.dimension == D3D10_RESOURCE_DIMENSION_TEXTURE2D && info.format == DXGI_FORMAT_R8G8B8A8_UNORM);
    CHECK(METHOD(out, 2, Count)(out) == 0);
    failView = TRUE;
    CHECK(D3DX10CreateShaderResourceViewFromMemory(&d10, bmp, sizeof bmp, NULL, NULL, &out, &hr) ==
          E_ACCESSDENIED);
    CHECK(hr == E_ACCESSDENIED && !out && !textureRefs && views == 1 && !viewRefs);
    failView = FALSE;
    CHECK(D3DX10CreateShaderResourceViewFromMemory(&d10, bmp, sizeof bmp, NULL, NULL, &out, NULL) == S_OK);
    CHECK(out == &view && !textureRefs && viewRefs == 1 && METHOD(out, 2, Count)(out) == 0);

    void *pump = NULL;
    CHECK(D3DX10CreateThreadPump(1, 1, &pump) == S_OK && pump);
    out = NULL;
    hr = E_PENDING;
    CHECK(D3DX10CreateTextureFromMemory(&d10, bmp, sizeof bmp, NULL, pump, &out, &hr) == S_OK);
    CHECK(!out && hr == E_PENDING && deviceRefs == 2 && METHOD(pump, 4, Count)(pump) == 1);
    CHECK(METHOD(pump, 5, Action)(pump) == S_OK);
    CHECK(out == &texture && hr == S_OK && deviceRefs == 1 && METHOD(out, 2, Count)(out) == 0);
    CHECK(METHOD(pump, 2, Count)(pump) == 0);
    MakeProcessor procs[] = {D3DX10CreateAsyncTextureProcessor, D3DX10CreateAsyncShaderResourceViewProcessor,
                             D3DX11CreateAsyncTextureProcessor, D3DX11CreateAsyncShaderResourceViewProcessor};
    for (int i = 0; i < 4; ++i) {
        void *p = NULL;
        CHECK(procs[i](i < 2 ? (void *)&d10 : (void *)&d11, NULL, &p) == S_OK && deviceRefs == 2);
        CHECK(METHOD(p, 1, CreateObject)(p, &out) == E_FAIL);
        CHECK(METHOD(p, 0, Process)(p, bmp, sizeof bmp) == S_OK);
        CHECK(METHOD(p, 1, CreateObject)(p, &out) == S_OK);
        CHECK(out == (i % 2 ? (void *)&view : (void *)&texture));
        CHECK(METHOD(out, 2, Count)(out) == 0);
        CHECK(METHOD(p, 2, Action)(p) == S_OK && deviceRefs == 1);
    }

    FromFile files[] = {D3DX10CreateTextureFromFileA, D3DX10CreateTextureFromFileW,
                        D3DX10CreateShaderResourceViewFromFileA, D3DX10CreateShaderResourceViewFromFileW};
    FromResource resources[] = {D3DX10CreateTextureFromResourceA, D3DX10CreateTextureFromResourceW,
                                D3DX10CreateShaderResourceViewFromResourceA,
                                D3DX10CreateShaderResourceViewFromResourceW};
    for (int i = 0; i < 4; ++i) {
        const void *name = i % 2 ? (const void *)L"Q:\\missing\\d3dx_input.bmp"
                                 : (const void *)"Q:\\missing\\d3dx_input.bmp";
        CHECK(files[i](&d10, name, NULL, NULL, &out, &hr) == (HRESULT)0x88790002 &&
              hr == (HRESULT)0x88790002);
        hr = E_PENDING;
        CHECK(resources[i](&d10, NULL, MAKEINTRESOURCEA(32767), NULL, NULL, &out, &hr) ==
              (HRESULT)0x88760b59);
        CHECK(hr == E_PENDING);
    }
    CHECK(!textureRefs && !viewRefs && deviceRefs == 1 && uploads == 8 && views == 4);
    CHECK(FreeLibrary(b) && FreeLibrary(a));
    puts("texture_com OK");
    puts("PASS d3dx_texture_com");
    return 0;
}
