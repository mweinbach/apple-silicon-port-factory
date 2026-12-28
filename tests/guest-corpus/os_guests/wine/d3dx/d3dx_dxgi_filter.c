#undef _WIN32_WINNT
#include "check.h"
#include <d3d10.h>
#include <d3d11.h>

typedef HRESULT(WINAPI *Filter10)(ID3D10Resource *, UINT, UINT);
typedef HRESULT(WINAPI *Filter11)(ID3D11DeviceContext *, ID3D11Resource *, UINT, UINT);

static ID3D10Texture2D tex10;
static ID3D11Texture2D tex11;
static ID3D11DeviceContext context;
static ID3D11Device device;
static ID3D11ShaderResourceView view;
static BYTE planes[6][77];
static UINT held, reads, writes, unmaps, fail_map, bad_pitch;
static UINT device_refs, context_refs, view_refs, queries, created, generated, errors;
static BOOL gpu, fail_create;

static void reset(void) {
    held = reads = writes = unmaps = fail_map = bad_pitch = 0;
    memset(planes, 0xcc, sizeof(planes));
    for (UINT i = 0; i < 6; i++) {
        const UINT n = 4 >> (i % 3);
        for (UINT y = 0; y < n; y++)
            for (UINT x = 0; x < n; x++) {
                BYTE *p = planes[i] + 1 + y * (4 * n + 3) + x * 4;
                p[0] = (BYTE)(40 * x);
                p[1] = (BYTE)(20 * y);
                p[2] = (BYTE)(15 * i);
                p[3] = 255;
            }
    }
}
static HRESULT begin(UINT sub, UINT mode, UINT flags, void **out, UINT *pitch) {
    if (gpu || sub >= 6 || held || (mode != 1 && mode != 2) || flags)
        return E_FAIL;
    if (sub + 1 == fail_map)
        return E_OUTOFMEMORY;
    if (mode == 1)
        reads |= 1u << sub;
    else
        writes |= 1u << sub;
    *pitch = (sub + 1 == bad_pitch) ? 1 : 4 * (4 >> (sub % 3)) + 3;
    *out = planes[sub] + 1;
    held = sub + 1;
    return S_OK;
}
static void finish(UINT sub) {
    if (held != sub + 1)
        ++errors;
    held = 0;
    ++unmaps;
}
static void WINAPI type10(ID3D10Texture2D *s, D3D10_RESOURCE_DIMENSION *out) {
    if (s != &tex10)
        ++errors;
    *out = D3D10_RESOURCE_DIMENSION_TEXTURE2D;
}
static void WINAPI type11(ID3D11Texture2D *s, D3D11_RESOURCE_DIMENSION *out) {
    if (s != &tex11)
        ++errors;
    *out = D3D11_RESOURCE_DIMENSION_TEXTURE2D;
}
static void WINAPI desc10(ID3D10Texture2D *s, D3D10_TEXTURE2D_DESC *d) {
    if (s != &tex10)
        ++errors;
    memset(d, 0, sizeof(*d));
    d->Width = d->Height = 4;
    d->MipLevels = 3;
    d->ArraySize = 2;
    d->SampleDesc.Count = 1;
    d->Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    d->Usage = D3D10_USAGE_STAGING;
    d->CPUAccessFlags = D3D10_CPU_ACCESS_READ | D3D10_CPU_ACCESS_WRITE;
}
static void WINAPI desc11(ID3D11Texture2D *s, D3D11_TEXTURE2D_DESC *d) {
    if (s != &tex11)
        ++errors;
    memset(d, 0, sizeof(*d));
    d->Width = d->Height = 4;
    d->MipLevels = 3;
    d->ArraySize = 2;
    d->SampleDesc.Count = 1;
    d->Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    if (gpu) {
        d->Usage = D3D11_USAGE_DEFAULT;
        d->BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
        d->MiscFlags = D3D11_RESOURCE_MISC_GENERATE_MIPS;
    } else {
        d->Usage = D3D11_USAGE_STAGING;
        d->CPUAccessFlags = D3D11_CPU_ACCESS_READ | D3D11_CPU_ACCESS_WRITE;
    }
}
static HRESULT WINAPI map10(ID3D10Texture2D *s, UINT sub, D3D10_MAP mode, UINT flags,
                            D3D10_MAPPED_TEXTURE2D *out) {
    if (s != &tex10)
        ++errors;
    return begin(sub, mode, flags, &out->pData, &out->RowPitch);
}
static void WINAPI end10(ID3D10Texture2D *s, UINT sub) {
    if (s != &tex10)
        ++errors;
    finish(sub);
}
static HRESULT WINAPI map11(ID3D11DeviceContext *ctx, ID3D11Resource *s, UINT sub, D3D11_MAP mode, UINT flags,
                            D3D11_MAPPED_SUBRESOURCE *out) {
    if (ctx != &context || s != (void *)&tex11)
        ++errors;
    out->DepthPitch = 0;
    return begin(sub, mode, flags, &out->pData, &out->RowPitch);
}
static void WINAPI end11(ID3D11DeviceContext *ctx, ID3D11Resource *s, UINT sub) {
    if (ctx != &context || s != (void *)&tex11)
        ++errors;
    finish(sub);
}
static void WINAPI parent(ID3D11Texture2D *s, ID3D11Device **out) {
    if (s != &tex11)
        ++errors;
    *out = &device;
    ++device_refs;
    ++queries;
}
static void WINAPI owner(ID3D11DeviceContext *ctx, ID3D11Device **out) {
    if (ctx != &context)
        ++errors;
    *out = &device;
    ++device_refs;
    ++queries;
}
static void WINAPI immediate(ID3D11Device *d, ID3D11DeviceContext **out) {
    if (d != &device || !device_refs)
        ++errors;
    *out = &context;
    ++context_refs;
}
static ULONG WINAPI release_device(ID3D11Device *d) {
    if (d != &device || !device_refs)
        ++errors;
    return --device_refs;
}
static ULONG WINAPI release_context(ID3D11DeviceContext *ctx) {
    if (ctx != &context || !context_refs || held)
        ++errors;
    return --context_refs;
}
static ULONG WINAPI release_view(ID3D11ShaderResourceView *s) {
    if (s != &view || !view_refs)
        ++errors;
    return --view_refs;
}
static HRESULT WINAPI make_view(ID3D11Device *d, ID3D11Resource *s,
                                const D3D11_SHADER_RESOURCE_VIEW_DESC *desc, ID3D11ShaderResourceView **out) {
    if (d != &device || !device_refs || !gpu || s != (void *)&tex11 || desc || !out)
        return E_INVALIDARG;
    ++created;
    if (fail_create) {
        *out = NULL;
        return E_OUTOFMEMORY;
    }
    *out = &view;
    ++view_refs;
    return S_OK;
}
static void WINAPI generate(ID3D11DeviceContext *ctx, ID3D11ShaderResourceView *s) {
    if (ctx != &context || s != &view || !view_refs || !gpu)
        ++errors;
    ++generated;
}

static ID3D10Texture2DVtbl t10 = {.GetType = type10, .GetDesc = desc10, .Map = map10, .Unmap = end10};
static ID3D11Texture2DVtbl t11 = {.GetType = type11, .GetDesc = desc11, .GetDevice = parent};
static ID3D11DeviceContextVtbl ct = {
    .Map = map11, .Unmap = end11, .GetDevice = owner, .Release = release_context, .GenerateMips = generate};
static ID3D11DeviceVtbl dt = {
    .GetImmediateContext = immediate, .Release = release_device, .CreateShaderResourceView = make_view};
static ID3D11ShaderResourceViewVtbl vt = {.Release = release_view};

int main(void) {
    HMODULE a = LoadLibraryA("d3dx10_43.dll"), b = LoadLibraryA("d3dx11_43.dll");
    CHECK(a && b);
    Filter10 f10 = (void *)GetProcAddress(a, "D3DX10FilterTexture");
    Filter11 f11 = (void *)GetProcAddress(b, "D3DX11FilterTexture");
    CHECK(f10 && f11);
    tex10.lpVtbl = &t10;
    tex11.lpVtbl = &t11;
    context.lpVtbl = &ct;
    device.lpVtbl = &dt;
    view.lpVtbl = &vt;
    ID3D10Resource *r10 = (void *)&tex10;
    ID3D11Resource *r11 = (void *)&tex11;
    reset();
    CHECK(f10(r10, 3, 3) == E_INVALIDARG && f10(r10, 0, 6) == E_INVALIDARG);
    CHECK(f10(r10, 2, 3) == S_OK && !reads && !writes && !unmaps);
    CHECK(f10(r10, 0, ~0u) == S_OK && reads == 9 && writes == 54 && unmaps == 6 && !held);
    CHECK(!memcmp(planes[1] + 1, "\x14\x0a\x00\xff\x64\x0a\x00\xff", 8));
    CHECK(!memcmp(planes[2] + 1, "\x3c\x1e\x00\xff", 4));
    CHECK(!memcmp(planes[5] + 1, "\x3c\x1e\x2d\xff", 4));
    CHECK(planes[2][0] == 0xcc && planes[2][5] == 0xcc && planes[1][9] == 0xcc);
    reset();
    CHECK(f11(&context, r11, 1, 1) == S_OK && reads == 18 && writes == 36 && unmaps == 4 && !held &&
          !queries);
    CHECK(!memcmp(planes[2] + 1, "\x00\x00\x0f\xff", 4));
    CHECK(!memcmp(planes[5] + 1, "\x00\x00\x3c\xff", 4));
    reset();
    CHECK(f11(NULL, r11, 0, ~0u) == S_OK && reads == 9 && writes == 54 && unmaps == 6);
    CHECK(!memcmp(planes[2] + 1, "\x3c\x1e\x00\xff", 4));
    CHECK(!held && queries == 1 && !device_refs && !context_refs);
    reset();
    fail_map = 2;
    CHECK(f11(&context, r11, 0, 3) == E_OUTOFMEMORY && reads == 1 && !writes && unmaps == 1 && !held);
    reset();
    bad_pitch = 1;
    CHECK(f10(r10, 0, 3) == E_FAIL && reads == 1 && !writes && unmaps == 1 && !held);
    reset();
    gpu = TRUE;
    CHECK(f11(&context, r11, 1, 3) == E_NOTIMPL && !created && !generated);
    CHECK(f11(&context, r11, 0, 3) == S_OK && created == 1 && generated == 1);
    CHECK(!view_refs && !device_refs && !context_refs);
    fail_create = TRUE;
    CHECK(f11(NULL, r11, 0, 3) == E_OUTOFMEMORY && created == 2 && generated == 1);
    CHECK(!device_refs && !context_refs && !view_refs && !errors);
    CHECK(FreeLibrary(a) && FreeLibrary(b));
    puts("D3DX10/11 filter chains and delegated callback cleanup OK");
    puts("PASS d3dx_dxgi_filter");
    return 0;
}
