#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <stdint.h>
#include <stdio.h>

#define OK(expr) do { HRESULT hr_ = (expr); if (FAILED(hr_)) { \
    fprintf(stderr, "FAIL: %s returned 0x%08lx\n", #expr, (unsigned long)hr_); return 1; } } while (0)

int main(void) {
    ID3D11Device *d;
    ID3D11DeviceContext *c;
    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0,
                         D3D11_SDK_VERSION, &d, NULL, &c));
    // Adjacent words deliberately disagree with the required defaults.
    const float vertices[][12] = {
        {-1, 1,0,1, 2,3,7,8, 5,-4,9,10},
        { 3, 1,0,1, 2,3,7,8, 5,-4,9,10},
        {-1,-3,0,1, 2,3,7,8, 5,-4,9,10},
    };
    const D3D11_INPUT_ELEMENT_DESC layout[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"VALUE", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 16, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"VALUE", 1, DXGI_FORMAT_R32G32_FLOAT, 0, 32, D3D11_INPUT_PER_VERTEX_DATA, 0},
    };
    const D3D11_BUFFER_DESC b = {sizeof(vertices), D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER, 0, 0, 0};
    const D3D11_SUBRESOURCE_DATA data = {vertices, 0, 0};
    ID3D11Buffer *vb;
    ID3D11InputLayout *ia;
    ID3D11VertexShader *vertex;
    ID3D11PixelShader *pixel;
    OK(ID3D11Device_CreateBuffer(d, &b, &data, &vb));
    OK(ID3D11Device_CreateInputLayout(d, layout, 3, vs, sizeof(vs), &ia));
    OK(ID3D11Device_CreateVertexShader(d, vs, sizeof(vs), NULL, &vertex));
    OK(ID3D11Device_CreatePixelShader(d, ps, sizeof(ps), NULL, &pixel));

    D3D11_TEXTURE2D_DESC t = {0};
    t.Width = 8;
    t.Height = 4;
    t.MipLevels = t.ArraySize = t.SampleDesc.Count = 1;
    t.Format = DXGI_FORMAT_R32G32B32A32_FLOAT;
    t.BindFlags = D3D11_BIND_RENDER_TARGET;
    ID3D11Texture2D *target, *stage;
    ID3D11RenderTargetView *rt;
    OK(ID3D11Device_CreateTexture2D(d, &t, NULL, &target));
    OK(ID3D11Device_CreateRenderTargetView(d, (ID3D11Resource *)target, NULL, &rt));
    t.BindFlags = 0;
    t.Usage = D3D11_USAGE_STAGING;
    t.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    OK(ID3D11Device_CreateTexture2D(d, &t, NULL, &stage));

    UINT stride = sizeof(vertices[0]), offset = 0;
    D3D11_VIEWPORT vp = {0, 0, 8, 4, 0, 1};
    ID3D11DeviceContext_IASetInputLayout(c, ia);
    ID3D11DeviceContext_IASetVertexBuffers(c, 0, 1, &vb, &stride, &offset);
    ID3D11DeviceContext_IASetPrimitiveTopology(c, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_VSSetShader(c, vertex, NULL, 0);
    ID3D11DeviceContext_PSSetShader(c, pixel, NULL, 0);
    ID3D11DeviceContext_RSSetViewports(c, 1, &vp);
    ID3D11DeviceContext_OMSetRenderTargets(c, 1, &rt, NULL);
    const float clear[] = {6, 6, 6, 6};
    ID3D11DeviceContext_ClearRenderTargetView(c, rt, clear);
    ID3D11DeviceContext_Draw(c, 3, 0);
    ID3D11DeviceContext_CopyResource(c, (ID3D11Resource *)stage, (ID3D11Resource *)target);
    D3D11_MAPPED_SUBRESOURCE map;
    OK(ID3D11DeviceContext_Map(c, (ID3D11Resource *)stage, 0, D3D11_MAP_READ, 0, &map));
    if (!map.pData || map.RowPitch < 128) return 1;
    const uint32_t expected[] = {0, 0xc0800000, 0, 0x3f800000};
    for (unsigned y = 0; y < 4; y++) {
        const uint32_t *row = (const uint32_t *)((const char *)map.pData + y * map.RowPitch);
        for (unsigned i = 0; i < 32; i++) {
            if (row[i] != expected[i%4]) {
                fprintf(stderr, "FAIL: (%u,%u) lane %u got %08x expected %08x\n",
                        i/4, y, i%4, row[i], expected[i%4]);
                return 1;
            }
        }
    }
    ID3D11DeviceContext_Unmap(c, (ID3D11Resource *)stage, 0);
    ID3D11DeviceContext_ClearState(c);
    ID3D11RenderTargetView_Release(rt);
    ID3D11Texture2D_Release(stage);
    ID3D11Texture2D_Release(target);
    ID3D11PixelShader_Release(pixel);
    ID3D11VertexShader_Release(vertex);
    ID3D11InputLayout_Release(ia);
    ID3D11Buffer_Release(vb);
    ID3D11DeviceContext_Release(c);
    ID3D11Device_Release(d);
    puts("D3D11_INPUT: 32 exact float4 pixels (0,-4,0,1)");
    return 0;
}
