#undef _WIN32_WINNT
#include "check.h"
#include <d3d10.h>
#include <d3d11.h>

typedef HRESULT(WINAPI *Project10)(UINT, ID3D10Texture2D *, FLOAT *, FLOAT *, FLOAT *);
typedef HRESULT(WINAPI *Project11)(ID3D11DeviceContext *, UINT, ID3D11Texture2D *, FLOAT *, FLOAT *, FLOAT *);
typedef HRESULT(WINAPI *Normal10)(ID3D10Texture2D *, UINT, UINT, FLOAT, ID3D10Texture2D *);
typedef HRESULT(WINAPI *Normal11)(ID3D11DeviceContext *, ID3D11Texture2D *, UINT, UINT, FLOAT,
                                  ID3D11Texture2D *);

typedef struct {
    union {
        ID3D10Texture2D ten;
        ID3D11Texture2D eleven;
    } iface;
    UINT edge, layers, usage, access, held, unmaps;
    DXGI_FORMAT format;
    BYTE bytes[48];
} Image;
static Image cube, stage, src, dst;
static ID3D11Device device;
static ID3D11DeviceContext context;
static UINT refs, created, released, copies, errors;

static void sample(Image *i, UINT face) {
    float r = face == 0 ? 1.0f : 0.0f;
    memcpy(i->bytes + 1, &r, 4);
}
static HRESULT acquire(Image *i, UINT sub, UINT mode, UINT flags, void **ptr, UINT *pitch) {
    if (sub >= i->layers || flags || i->held || i->usage != 3 ||
        (mode == 1 ? !(i->access & 0x20000) : mode != 2 || !(i->access & 0x10000)))
        return E_FAIL;
    if (i == &cube)
        sample(i, sub);
    i->held = sub + 1;
    *ptr = i->bytes + 1;
    *pitch = i->edge * 4 + 3;
    return S_OK;
}
static void unmap(Image *i, UINT sub) {
    if (i->held != sub + 1)
        ++errors;
    i->held = 0;
    ++i->unmaps;
}
static void WINAPI desc10(ID3D10Texture2D *self, D3D10_TEXTURE2D_DESC *d) {
    Image *i = (Image *)self;
    memset(d, 0, sizeof(*d));
    d->Width = d->Height = i->edge;
    d->ArraySize = i->layers;
    d->MipLevels = 1;
    d->SampleDesc.Count = 1;
    d->Format = i->format;
    d->Usage = (D3D10_USAGE)i->usage;
    d->CPUAccessFlags = i->access;
}
static HRESULT WINAPI map10(ID3D10Texture2D *self, UINT sub, D3D10_MAP mode, UINT flags,
                            D3D10_MAPPED_TEXTURE2D *out) {
    return acquire((Image *)self, sub, mode, flags, &out->pData, &out->RowPitch);
}
static void WINAPI end10(ID3D10Texture2D *self, UINT sub) {
    unmap((Image *)self, sub);
}
static void WINAPI desc11(ID3D11Texture2D *self, D3D11_TEXTURE2D_DESC *d) {
    Image *i = (Image *)self;
    memset(d, 0, sizeof(*d));
    d->Width = d->Height = i->edge;
    d->ArraySize = i->layers;
    d->MipLevels = 1;
    d->SampleDesc.Count = 1;
    d->Format = i->format;
    d->Usage = (D3D11_USAGE)i->usage;
    d->CPUAccessFlags = i->access;
    if (i == &cube) {
        d->MiscFlags = D3D11_RESOURCE_MISC_TEXTURECUBE;
        d->BindFlags = D3D11_BIND_SHADER_RESOURCE;
    }
}
static HRESULT WINAPI map11(ID3D11DeviceContext *c, ID3D11Resource *tex, UINT sub, D3D11_MAP mode, UINT flags,
                            D3D11_MAPPED_SUBRESOURCE *out) {
    if (c != &context)
        return E_FAIL;
    out->DepthPitch = 0;
    return acquire((Image *)tex, sub, mode, flags, &out->pData, &out->RowPitch);
}
static void WINAPI end11(ID3D11DeviceContext *c, ID3D11Resource *tex, UINT sub) {
    if (c != &context)
        ++errors;
    unmap((Image *)tex, sub);
}
static void WINAPI ctx_device(ID3D11DeviceContext *c, ID3D11Device **out) {
    if (c != &context)
        ++errors;
    *out = &device;
    ++refs;
}
static void WINAPI tex_device(ID3D11Texture2D *t, ID3D11Device **out) {
    if (t != &cube.iface.eleven)
        ++errors;
    *out = &device;
    ++refs;
}
static ULONG WINAPI release_device(ID3D11Device *d) {
    if (d != &device || !refs)
        ++errors;
    return --refs;
}
static ULONG WINAPI release_tex(ID3D11Texture2D *t) {
    if (t != &stage.iface.eleven || stage.held)
        ++errors;
    ++released;
    return 0;
}
static HRESULT WINAPI make_tex(ID3D11Device *d, const D3D11_TEXTURE2D_DESC *r,
                               const D3D11_SUBRESOURCE_DATA *init, ID3D11Texture2D **out) {
    if (d != &device || init || r->Width != 1 || r->Height != 1 || r->ArraySize != 1 || r->MipLevels != 1 ||
        r->Format != DXGI_FORMAT_R32_FLOAT || r->Usage != D3D11_USAGE_STAGING ||
        r->CPUAccessFlags != 0x20000 || r->MiscFlags || r->BindFlags)
        return E_INVALIDARG;
    *out = &stage.iface.eleven;
    ++created;
    return S_OK;
}
static void WINAPI copy_face(ID3D11DeviceContext *c, ID3D11Resource *target, UINT sub, UINT x, UINT y, UINT z,
                             ID3D11Resource *source, UINT face, const D3D11_BOX *rect) {
    if (c != &context || target != (void *)&stage || source != (void *)&cube || sub || x || y || z ||
        face != copies || rect || stage.held)
        ++errors;
    sample(&stage, face);
    ++copies;
}
static ID3D10Texture2DVtbl t10 = {.GetDesc = desc10, .Map = map10, .Unmap = end10};
static ID3D11Texture2DVtbl t11 = {.GetDesc = desc11, .GetDevice = tex_device, .Release = release_tex};
static ID3D11DeviceContextVtbl ct = {
    .GetDevice = ctx_device, .Map = map11, .Unmap = end11, .CopySubresourceRegion = copy_face};
static ID3D11DeviceVtbl dt = {.CreateTexture2D = make_tex, .Release = release_device};

int main(void) {
    HMODULE a = LoadLibraryA("d3dx10_43.dll"), b = LoadLibraryA("d3dx11_43.dll");
    CHECK(a && b);
    Project10 p10 = (void *)GetProcAddress(a, "D3DX10SHProjectCubeMap");
    Project11 p11 = (void *)GetProcAddress(b, "D3DX11SHProjectCubeMap");
    Normal10 n10 = (void *)GetProcAddress(a, "D3DX10ComputeNormalMap");
    Normal11 n11 = (void *)GetProcAddress(b, "D3DX11ComputeNormalMap");
    CHECK(p10 && p11 && n10 && n11);
    context.lpVtbl = &ct;
    device.lpVtbl = &dt;
    cube.edge = stage.edge = 1;
    src.edge = dst.edge = 3;
    cube.layers = 6;
    src.layers = stage.layers = dst.layers = 1;
    cube.usage = src.usage = dst.usage = stage.usage = 3;
    src.access = cube.access = stage.access = 0x20000;
    dst.access = 0x10000;
    cube.format = stage.format = src.format = DXGI_FORMAT_R32_FLOAT;
    dst.format = DXGI_FORMAT_R8G8B8A8_UNORM;
    cube.iface.ten.lpVtbl = src.iface.ten.lpVtbl = dst.iface.ten.lpVtbl = &t10;
    float rgb[12];
    const float row[] = {0, .5f, 1};
    for (UINT y = 0; y < 3; y++)
        memcpy(src.bytes + 1 + y * 15, row, sizeof(row));
    CHECK(p10(1, &cube.iface.ten, rgb, rgb + 4, rgb + 8) == E_INVALIDARG);
    CHECK(p10(2, &cube.iface.ten, rgb, rgb + 4, rgb + 8) == S_OK);
    CHECK(cube.unmaps == 6 && rgb[0] > .59081f && rgb[0] < .59083f && rgb[3] < -1.02332f &&
          rgb[3] > -1.02334f);
    memset(dst.bytes, 0xcc, sizeof(dst.bytes));
    CHECK(n10(&src.iface.ten, 0, 1, 2.0f, &dst.iface.ten) == S_OK);
    CHECK(!memcmp(dst.bytes + 20, "\x25\x80\xda\xff", 4) && dst.bytes[0] == 0xcc && dst.bytes[13] == 0xcc);
    cube.iface.eleven.lpVtbl = stage.iface.eleven.lpVtbl = src.iface.eleven.lpVtbl = dst.iface.eleven.lpVtbl =
        &t11;
    cube.usage = cube.access = 0;
    CHECK(p11(&context, 2, &cube.iface.eleven, rgb, rgb + 4, rgb + 8) == S_OK);
    CHECK(rgb[0] > .59081f && rgb[0] < .59083f && rgb[3] < -1.02332f && rgb[3] > -1.02334f);
    CHECK(!refs && created == 1 && released == 1 && copies == 6 && stage.unmaps == 6);
    memset(dst.bytes, 0xcc, sizeof(dst.bytes));
    CHECK(n11(&context, &src.iface.eleven, 0, 1, 2.0f, &dst.iface.eleven) == S_OK);
    CHECK(!memcmp(dst.bytes + 20, "\x25\x80\xda\xff", 4) && dst.bytes[0] == 0xcc && dst.bytes[13] == 0xcc);
    CHECK(src.unmaps == 2 && dst.unmaps == 2 && !src.held && !dst.held && !errors);
    CHECK(FreeLibrary(a) && FreeLibrary(b));
    puts("D3DX10/11 CPU cube projection and normal maps OK");
    puts("PASS d3dx_dxgi_math");
    return 0;
}
