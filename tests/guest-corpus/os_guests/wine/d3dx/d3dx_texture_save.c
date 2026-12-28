// D3DX10 texture copies and D3DX10/11 in-memory encoding.
// Only local CPU arrays and guest COM vtables, no rendering or files.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <d3d10.h>
#include <d3d11.h>

typedef struct {
    D3D10_BOX *srcBox, *dstBox;
    UINT srcMip, dstMip, levels, srcSlice, dstSlice, slices, filter, mipFilter;
} LoadInfo;
typedef struct {
    void **v;
    D3D10_TEXTURE2D_DESC desc;
    BYTE data[21], small[6];
    UINT maps, unmaps, locked, lastMode;
    HRESULT error;
} Texture;
typedef HRESULT(WINAPI *Save10)(Texture *, UINT, void **, UINT);
typedef HRESULT(WINAPI *Save11)(void *, Texture *, UINT, void **, UINT);
typedef HRESULT(WINAPI *Copy10)(Texture *, const LoadInfo *, Texture *);
typedef ULONG(WINAPI *Release)(void *);
typedef void *(WINAPI *Buffer)(void *);
typedef SIZE_T(WINAPI *Size)(void *);
#define METHOD(ptr, i, ty) ((ty)(*(void ***)(ptr))[i])
#define BIND(dll, type, name)                               \
    type name = (type)(void *)GetProcAddress((dll), #name); \
    CHECK(name != NULL)
_Static_assert(sizeof(LoadInfo) == 48 && offsetof(LoadInfo, mipFilter) == 44, "texture selection");
_Static_assert(offsetof(ID3D10Texture2DVtbl, GetType) == 7 * sizeof(void *), "10 type");
_Static_assert(offsetof(ID3D10Texture2DVtbl, GetDesc) == 12 * sizeof(void *), "10 desc");
_Static_assert(offsetof(ID3D10Texture2DVtbl, Map) == 10 * sizeof(void *), "10 map");
_Static_assert(offsetof(ID3D10Texture2DVtbl, Unmap) == 11 * sizeof(void *), "10 unmap");
_Static_assert(offsetof(ID3D11Texture2DVtbl, GetDesc) == 10 * sizeof(void *), "11 desc");
_Static_assert(offsetof(ID3D11DeviceContextVtbl, Map) == 14 * sizeof(void *), "11 map");
_Static_assert(offsetof(ID3D11DeviceContextVtbl, Unmap) == 15 * sizeof(void *), "11 unmap");

static void *ten[13], *eleven[11], *context[16];
static void **ctx = context;
static void WINAPI dimension(Texture *tex, UINT *kind) {
    if (tex && kind)
        *kind = D3D10_RESOURCE_DIMENSION_TEXTURE2D;
}
static void WINAPI describe(Texture *tex, D3D10_TEXTURE2D_DESC *desc) {
    if (tex && desc)
        *desc = tex->desc;
}
static HRESULT WINAPI map(Texture *tex, UINT sub, UINT mode, UINT flags, D3D10_MAPPED_TEXTURE2D *out) {
    if (!tex || sub >= tex->desc.MipLevels || flags || !out || tex->locked)
        return E_UNEXPECTED;
    if (FAILED(tex->error))
        return tex->error;
    if (mode != D3D10_MAP_READ && mode != D3D10_MAP_WRITE && mode != D3D10_MAP_READ_WRITE)
        return E_UNEXPECTED;
    tex->locked = sub + 1;
    tex->lastMode = mode;
    ++tex->maps;
    out->pData = (sub ? tex->small : tex->data) + 1;
    out->RowPitch = sub ? 4 : 11;
    return S_OK;
}
static void WINAPI unmap(Texture *tex, UINT sub) {
    if (tex && tex->locked == sub + 1) {
        tex->locked = 0;
        ++tex->unmaps;
    }
}
static HRESULT WINAPI map11(void *self, Texture *tex, UINT sub, UINT mode, UINT flags,
                            D3D11_MAPPED_SUBRESOURCE *out) {
    D3D10_MAPPED_TEXTURE2D tmp;
    if (self != &ctx || !out || mode != D3D11_MAP_READ)
        return E_UNEXPECTED;
    HRESULT hr = map(tex, sub, mode, flags, &tmp);
    if (SUCCEEDED(hr)) {
        out->pData = tmp.pData;
        out->RowPitch = tmp.RowPitch;
        out->DepthPitch = 0;
    }
    return hr;
}
static void WINAPI unmap11(void *self, Texture *tex, UINT sub) {
    if (self == &ctx)
        unmap(tex, sub);
}
static DWORD word(const BYTE *p) {
    DWORD w;
    memcpy(&w, p, 4);
    return w;
}
int main(void) {
    HMODULE a = LoadLibraryA("d3dx10_43.dll"), b = LoadLibraryA("d3dx11_43.dll");
    CHECK(a && b);
    BIND(a, Save10, D3DX10SaveTextureToMemory);
    BIND(b, Save11, D3DX11SaveTextureToMemory);
    BIND(a, Copy10, D3DX10LoadTextureFromTexture);
    ten[7] = eleven[7] = (void *)dimension;
    ten[12] = eleven[10] = (void *)describe;
    ten[10] = (void *)map;
    ten[11] = (void *)unmap;
    context[14] = (void *)map11;
    context[15] = (void *)unmap11;
    Texture src = {0}, dst = {0};
    src.v = dst.v = ten;
    src.desc.Width = src.desc.Height = 2;
    src.desc.MipLevels = src.desc.ArraySize = src.desc.SampleDesc.Count = 1;
    src.desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    src.desc.Usage = D3D10_USAGE_STAGING;
    src.desc.CPUAccessFlags = D3D10_CPU_ACCESS_READ;
    dst.desc = src.desc;
    dst.desc.MipLevels = 2;
    dst.desc.CPUAccessFlags |= D3D10_CPU_ACCESS_WRITE;
    static const BYTE expected[] = {255, 0,   0,   255, 0,   255, 0,   255, 0,   0,
                                    255, 255, 255, 255, 255, 255, 128, 128, 128, 255};
    memcpy(src.data + 1, expected, 8);
    memcpy(src.data + 12, expected + 8, 8);
    memset(dst.data, 0x77, sizeof dst.data);
    memset(dst.small, 0x77, sizeof dst.small);
    CHECK(D3DX10LoadTextureFromTexture(&src, NULL, &src) == (HRESULT)0x8876086c);
    CHECK(D3DX10LoadTextureFromTexture(&src, NULL, &dst) == S_OK);
    CHECK(src.maps == 1 && src.unmaps == 1 && dst.maps == 2 && dst.unmaps == 2);
    CHECK(!memcmp(dst.data + 1, expected, 8) && !memcmp(dst.data + 12, expected + 8, 8));
    CHECK(!memcmp(dst.small + 1, expected + 16, 4));
    CHECK(dst.data[0] == 0x77 && dst.data[9] == 0x77 && dst.data[11] == 0x77 && dst.data[20] == 0x77);
    CHECK(dst.small[0] == 0x77 && dst.small[5] == 0x77);

    BYTE unaligned[10];
    memset(unaligned, 0x51, sizeof unaligned);
    CHECK(D3DX10SaveTextureToMemory(&dst, 4, (void **)(unaligned + 1), 0) == S_OK);
    void *blob;
    memcpy(&blob, unaligned + 1, sizeof blob);
    CHECK(blob && unaligned[0] == 0x51 && unaligned[9] == 0x51);
    CHECK(METHOD(blob, 4, Size)(blob) == 148 + sizeof expected);
    const BYTE *dds = METHOD(blob, 3, Buffer)(blob);
    CHECK(dds && !memcmp(dds, "DDS ", 4) && !memcmp(dds + 84, "DX10", 4));
    CHECK(word(dds + 12) == 2 && word(dds + 16) == 2 && word(dds + 20) == 8 && word(dds + 28) == 2);
    CHECK(word(dds + 128) == 28 && !memcmp(dds + 148, expected, sizeof expected));
    void *unchanged = blob;
    CHECK(D3DX10SaveTextureToMemory(&dst, 4, &unchanged, 1) == E_NOTIMPL && unchanged == blob);
    CHECK(METHOD(blob, 2, Release)(blob) == 0);

    D3D10_BOX source = {0, 0, 0, 1, 1, 1}, target = {1, 1, 0, 2, 2, 1};
    LoadInfo info = {&source, &target, 0, 0, 1, 0, 0, 1, 1, 9};
    BYTE odd[sizeof info + 1];
    memcpy(odd + 1, &info, sizeof info);
    CHECK(D3DX10LoadTextureFromTexture(&src, (void *)(odd + 1), &dst) == S_OK);
    CHECK(dst.lastMode == D3D10_MAP_READ_WRITE && !memcmp(dst.data + 16, expected, 4));
    CHECK(!memcmp(dst.data + 1, expected, 8) && !memcmp(dst.data + 12, expected + 8, 4));
    CHECK(!memcmp(dst.small + 1, expected + 16, 4) && !memcmp(odd + 1, &info, sizeof info));

    src.v = eleven;
    blob = NULL;
    CHECK(D3DX11SaveTextureToMemory(&ctx, &src, 0, &blob, 0) == S_OK && blob);
    const BYTE *bmp = METHOD(blob, 3, Buffer)(blob);
    CHECK(METHOD(blob, 4, Size)(blob) >= 70 && bmp && !memcmp(bmp, "BM", 2));
    UINT offset = word(bmp + 10);
    static const BYTE bottomUp[] = {255, 0, 0, 255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 255, 0, 255};
    CHECK(offset + sizeof bottomUp <= METHOD(blob, 4, Size)(blob));
    CHECK(!memcmp(bmp + offset, bottomUp, sizeof bottomUp));
    CHECK(METHOD(blob, 2, Release)(blob) == 0);
    src.error = E_ACCESSDENIED;
    CHECK(D3DX11SaveTextureToMemory(&ctx, &src, 4, &blob, 0) == E_ACCESSDENIED && !blob);
    CHECK(!src.locked && !dst.locked && src.maps == src.unmaps && dst.maps == dst.unmaps);
    CHECK(FreeLibrary(b) && FreeLibrary(a));
    puts("texture_save OK");
    puts("PASS d3dx_texture_save");
    return 0;
}
