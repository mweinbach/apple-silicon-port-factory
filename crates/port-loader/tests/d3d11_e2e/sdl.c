// Two original sets of SDL2 SM4 shaders, each rendering the same 8x8 image.
// Compare the complete UNORM output against independent integer arithmetic.
// The second set also reverses both texture coordinates.
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <stdint.h>
#include <stdio.h>

#define OK(expr) do { HRESULT hr_ = (expr); if (FAILED(hr_)) { \
    fprintf(stderr, "FAIL: %s returned 0x%08lx\n", #expr, (unsigned long)hr_); return 1; } } while (0)
#define RES(p) ((ID3D11Resource *)(p))
#define TINT {159, 136, 223, 170}
enum { SIDE = 8, HALF = SIDE / 2 };
enum { RGBA, Y, U, V, UV, VU, PLANE_COUNT };
struct vertex { float x, y, u, v; uint8_t tint[4]; };

static uint8_t luma(int x, int y) { return 31 + 19*x + 9*y; }
static uint8_t cb(int x, int y) { return 13 + 51*x + 15*y; }
static uint8_t cr(int x, int y) { return 228 - 39*y - 9*x; }

static void sample_rgba(int x, int y, uint8_t *p) {
    p[0] = luma(x,y);
    p[1] = 9*x + 22*y;
    p[2] = 199 - 8*x - 9*y;
    p[3] = 144 + 8*x - 11*y;
}

// Each coefficient is scaled by 10,000. Apply the vertex tint before
// clamping and quantizing to the target. These inputs avoid half-way ties.
static uint8_t quantize(int scaled, int tint) {
    const int unit = 10000 * 255;
    int64_t value = (int64_t)scaled * tint;
    return value <= 0 ? 0 : value >= 255LL * unit ? 255 : (uint8_t)((value + unit/2) / unit);
}

static void reference(int shader, int x, int y, uint8_t *p) {
    const uint8_t tint[] = TINT;
    if (shader < 2) {
        sample_rgba(x, y, p);
        for (int c = 0; c < 4; c++)
            p[c] = shader ? quantize(10000 * p[c], tint[c]) : tint[c];
        return;
    }
    const int matrices[][5] = {
        {10000, 14020, -3441, -7141, 17720},  // JPEG
        {11644, 15960, -3918, -8130, 20172},  // BT.601
        {11644, 17927, -2132, -5329, 21124},  // BT.709
    };
    int mode = (shader - 2) % 3;
    const int *m = matrices[mode];
    int yy = (luma(x,y) - (mode ? 16 : 0)) * m[0];
    int u = cb(x/2,y/2) - 128, v = cr(x/2,y/2) - 128;
    p[0] = quantize(yy + m[1]*v, tint[0]);
    p[1] = quantize(yy + m[2]*u + m[3]*v, tint[1]);
    p[2] = quantize(yy + m[4]*u, tint[2]);
    p[3] = tint[3];
}

static int plane(ID3D11Device *dev, int kind, ID3D11ShaderResourceView **out) {
    UINT w = kind <= Y ? SIDE : HALF;
    UINT channels = kind == RGBA ? 4 : kind >= UV ? 2 : 1;
    uint8_t bytes[SIDE * SIDE * 4];
    for (UINT y = 0; y < w; y++) {
        for (UINT x = 0; x < w; x++) {
            uint8_t *p = bytes + channels * (y*w + x);
            if (kind == RGBA) sample_rgba(x, y, p);
            if (kind == Y) p[0] = luma(x, y);
            if (kind == U) p[0] = cb(x, y);
            if (kind == V) p[0] = cr(x, y);
            if (kind >= UV) {
                p[kind == VU] = cb(x,y);
                p[kind == UV] = cr(x,y);
            }
        }
    }
    D3D11_TEXTURE2D_DESC t = {0};
    t.Width = t.Height = w;
    t.MipLevels = t.ArraySize = t.SampleDesc.Count = 1;
    t.Format = channels == 4 ? DXGI_FORMAT_R8G8B8A8_UNORM
                             : channels == 2 ? DXGI_FORMAT_R8G8_UNORM : DXGI_FORMAT_R8_UNORM;
    t.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    D3D11_SUBRESOURCE_DATA data = {bytes, w * channels, 0};
    ID3D11Texture2D *tex;
    OK(ID3D11Device_CreateTexture2D(dev, &t, &data, &tex));
    OK(ID3D11Device_CreateShaderResourceView(dev, RES(tex), NULL, out));
    ID3D11Texture2D_Release(tex);
    return 0;
}

int main(void) {
    ID3D11Device *d;
    ID3D11DeviceContext *c;
    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0,
                         D3D11_SDK_VERSION, &d, NULL, &c));
    ID3D11ShaderResourceView *srvs[PLANE_COUNT];
    for (int i = RGBA; i < PLANE_COUNT; i++) if (plane(d, i, &srvs[i])) return 1;
    D3D11_SAMPLER_DESC sampling = {0};
    sampling.Filter = D3D11_FILTER_MIN_MAG_MIP_POINT;
    sampling.AddressU = sampling.AddressV = sampling.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    sampling.ComparisonFunc = D3D11_COMPARISON_NEVER;
    sampling.MaxAnisotropy = 1;
    ID3D11SamplerState *sampler;
    OK(ID3D11Device_CreateSamplerState(d, &sampling, &sampler));
    ID3D11DeviceContext_PSSetSamplers(c, 0, 1, &sampler);

    D3D11_TEXTURE2D_DESC t = {0};
    t.Width = t.Height = SIDE;
    t.MipLevels = t.ArraySize = t.SampleDesc.Count = 1;
    t.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    t.BindFlags = D3D11_BIND_RENDER_TARGET;
    ID3D11Texture2D *target, *stage;
    ID3D11RenderTargetView *rt;
    OK(ID3D11Device_CreateTexture2D(d, &t, NULL, &target));
    OK(ID3D11Device_CreateRenderTargetView(d, RES(target), NULL, &rt));
    t.BindFlags = 0;
    t.Usage = D3D11_USAGE_STAGING;
    t.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    OK(ID3D11Device_CreateTexture2D(d, &t, NULL, &stage));
    D3D11_VIEWPORT vp = {0, 0, SIDE, SIDE, 0, 1};
    ID3D11DeviceContext_RSSetViewports(c, 1, &vp);
    ID3D11DeviceContext_OMSetRenderTargets(c, 1, &rt, NULL);

    const float transforms[] = {
        1,0,0,0, 0,1,0,0, 0,0,1,0, 2,1,0,1,
        .25f,0,0,0, 0,-.25f,0,0, 0,0,1,0, -1.5f,1.25f,0,1
    };
    D3D11_BUFFER_DESC b = {0};
    b.ByteWidth = sizeof(transforms);
    b.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    D3D11_SUBRESOURCE_DATA data = {transforms, 0, 0};
    ID3D11Buffer *cbuffer;
    OK(ID3D11Device_CreateBuffer(d, &b, &data, &cbuffer));
    ID3D11DeviceContext_VSSetConstantBuffers(c, 0, 1, &cbuffer);
    const D3D11_INPUT_ELEMENT_DESC elements[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 8, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R8G8B8A8_UNORM, 0, 16, D3D11_INPUT_PER_VERTEX_DATA, 0}
    };
    UINT stride = sizeof(struct vertex), offset = 0;
    ID3D11DeviceContext_IASetPrimitiveTopology(c, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    unsigned checked = 0;
    for (int profile = 0; profile < 2; profile++) {
        const struct blob vs = shaders[profile][0];
        ID3D11VertexShader *vertex;
        ID3D11InputLayout *layout;
        OK(ID3D11Device_CreateVertexShader(d, vs.data, vs.size, NULL, &vertex));
        OK(ID3D11Device_CreateInputLayout(d, elements, 3, vs.data, vs.size, &layout));
        ID3D11DeviceContext_VSSetShader(c, vertex, NULL, 0);
        ID3D11DeviceContext_IASetInputLayout(c, layout);
        float a = profile, z = 1-a;
        const struct vertex quad[] = {{0,0,a,a,TINT}, {SIDE,0,z,a,TINT},
                                      {0,SIDE,a,z,TINT}, {SIDE,SIDE,z,z,TINT}};
        b.ByteWidth = sizeof(quad);
        b.BindFlags = D3D11_BIND_VERTEX_BUFFER;
        data.pSysMem = quad;
        ID3D11Buffer *vertices;
        OK(ID3D11Device_CreateBuffer(d, &b, &data, &vertices));
        ID3D11DeviceContext_IASetVertexBuffers(c, 0, 1, &vertices, &stride, &offset);
        for (int i = 0; i < 11; i++) {
            const struct blob ps = shaders[profile][i+1];
            ID3D11PixelShader *pixel;
            OK(ID3D11Device_CreatePixelShader(d, ps.data, ps.size, NULL, &pixel));
            ID3D11DeviceContext_PSSetShader(c, pixel, NULL, 0);
            ID3D11ShaderResourceView *views[3] = {0};
            if (i == 1) views[0] = srvs[RGBA];
            if (i >= 2) {
                views[0] = srvs[Y];
                views[1] = srvs[i < 5 ? U : i < 8 ? UV : VU];
                if (i < 5) views[2] = srvs[V];
            }
            ID3D11DeviceContext_PSSetShaderResources(c, 0, 3, views);
            const float guard[] = {0,0,0,0};
            ID3D11DeviceContext_ClearRenderTargetView(c, rt, guard);
            ID3D11DeviceContext_Draw(c, 4, 0);
            ID3D11DeviceContext_CopyResource(c, RES(stage), RES(target));
            D3D11_MAPPED_SUBRESOURCE map;
            OK(ID3D11DeviceContext_Map(c, RES(stage), 0, D3D11_MAP_READ, 0, &map));
            if (!map.pData || map.RowPitch < 4*SIDE) return 1;
            for (int y = 0; y < SIDE; y++) {
                const uint8_t *row = (const uint8_t *)map.pData + y * map.RowPitch;
                for (int x = 0; x < SIDE; x++) {
                    uint8_t want[4];
                    reference(i, profile ? SIDE-1-x : x, profile ? SIDE-1-y : y, want);
                    for (int k = 0; k < 4; k++) {
                        if (row[x*4+k] != want[k]) {
                            fprintf(stderr, "FAIL: profile %d shader %d (%d,%d) channel %d got %u expected %u\n",
                                    profile, i, x, y, k, row[x*4+k], want[k]);
                            return 1;
                        }
                    }
                    checked++;
                }
            }
            ID3D11DeviceContext_Unmap(c, RES(stage), 0);
            ID3D11PixelShader_Release(pixel);
        }
        ID3D11Buffer_Release(vertices);
        ID3D11InputLayout_Release(layout);
        ID3D11VertexShader_Release(vertex);
    }
    ID3D11DeviceContext_ClearState(c);
    for (int i = RGBA; i < PLANE_COUNT; i++) ID3D11ShaderResourceView_Release(srvs[i]);
    ID3D11Buffer_Release(cbuffer);
    ID3D11SamplerState_Release(sampler);
    ID3D11RenderTargetView_Release(rt);
    ID3D11Texture2D_Release(stage);
    ID3D11Texture2D_Release(target);
    ID3D11DeviceContext_Release(c);
    ID3D11Device_Release(d);
    printf("D3D11_SDL: verified %u exact pixels for 22 original FXC pairs\n", checked);
    return 0;
}
