// The CS reconstructs a full-screen triangle and indirect draw arguments.
// Consume both before any copy, map or CPU wait. A second, deferred draw
// reads a different range of the same pixel constant buffer.
#define COBJMACROS
#define INITGUID
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11_1.h>
#include <stdint.h>
#include <stdio.h>

#define OK(expr) do { HRESULT hr_ = (expr); if (FAILED(hr_)) { \
    fprintf(stderr, "FAIL: %s returned 0x%08lx\n", #expr, (unsigned long)hr_); return 1; } } while (0)
#define RES(p) ((ID3D11Resource *)(p))

enum { GUARD = 4, COUNT = 16, TOTAL = GUARD + COUNT + GUARD, W = 26, H = 18 };
static const uint32_t payload[COUNT] = {
    0xbf800000, 0xbf800000, 0, 0x3f800000, // (-1,-1,0,1)
    0x40400000, 0xbf800000, 0, 0x3f800000, // ( 3,-1,0,1)
    0xbf800000, 0x40400000, 0, 0x3f800000, // (-1, 3,0,1)
    3, 1, 0, 0, // DrawInstancedIndirect
};
static const uint32_t bias[4] = {1};
static const float scale[4] = {1, 1, 1, 1};
static const float colors[128] = {1, 1, 0, 0, 0, 0, 1, 1, [64] = 0, 0, 1, 1, 1, 1, 0, 0};

static uint32_t background(UINT target, UINT sub, UINT x, UINT y) {
    return 0x81426324u + target * 0x10101010u + sub * 0x08080808u + x + (y << 8);
}

static HRESULT buffer(ID3D11Device *dev, UINT bytes, UINT bind, UINT misc,
                      const void *data, ID3D11Buffer **out) {
    D3D11_BUFFER_DESC desc = {0};
    desc.ByteWidth = bytes;
    desc.BindFlags = bind;
    desc.MiscFlags = misc;
    if (!bind) {
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    }
    D3D11_SUBRESOURCE_DATA init = {data, 0, 0};
    return ID3D11Device_CreateBuffer(dev, &desc, data ? &init : NULL, out);
}

// The stream-output interpreter must see the same rebased windows. Capture
// SV_Position.w from the original VS. Input w is one for all three vertices.
static int stream_windows(ID3D11Device *dev, ID3D11DeviceContext *ctx,
                          ID3D11InputLayout *layout, ID3D11VertexShader *vs,
                          ID3D11Buffer *vertices, ID3D11Buffer *constants) {
    const D3D11_SO_DECLARATION_ENTRY field = {0, "SV_Position", 0, 3, 1, 0};
    const UINT so_stride = 4, stride = 16, offset = GUARD * 4;
    ID3D11GeometryShader *capture;
    OK(ID3D11Device_CreateGeometryShaderWithStreamOutput(
        dev, kVs, sizeof(kVs), &field, 1, &so_stride, 1, D3D11_SO_NO_RASTERIZED_STREAM, NULL, &capture));
    uint32_t initial[11];
    for (UINT i = 0; i < 11; i++) initial[i] = 0x51450000u + i;
    ID3D11Buffer *out, *read;
    OK(buffer(dev, sizeof(initial), D3D11_BIND_STREAM_OUTPUT, 0, initial, &out));
    OK(buffer(dev, sizeof(initial), 0, 0, NULL, &read));
    ID3D11DeviceContext1 *c;
    OK(ID3D11DeviceContext_QueryInterface(ctx, &IID_ID3D11DeviceContext1, (void **)&c));
    ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 1, &vertices, &stride, &offset);
    ID3D11DeviceContext_IASetInputLayout(ctx, layout);
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    ID3D11DeviceContext_VSSetShader(ctx, vs, NULL, 0);
    ID3D11DeviceContext_GSSetShader(ctx, capture, NULL, 0);
    const UINT starts[] = {16, 16, 32}, counts[] = {16, 0, 16};
    for (UINT i = 0; i < 3; i++) {
        UINT start = 4 + i * 12;
        ID3D11DeviceContext_SOSetTargets(ctx, 1, &out, &start);
        ID3D11DeviceContext1_VSSetConstantBuffers1(c, 0, 1, &constants, &starts[i], &counts[i]);
        ID3D11DeviceContext_Draw(ctx, 3, 0);
    }
    ID3D11DeviceContext_ClearState(ctx);
    ID3D11DeviceContext_CopyResource(ctx, RES(read), RES(out));
    D3D11_MAPPED_SUBRESOURCE map;
    OK(ID3D11DeviceContext_Map(ctx, RES(read), 0, D3D11_MAP_READ, 0, &map));
    for (UINT i = 0; i < 11; i++) {
        uint32_t want = i == 0 || i == 10 ? initial[i] : i <= 3 ? 0x3f800000 : 0;
        uint32_t got = ((const uint32_t *)map.pData)[i];
        if (got != want) {
            fprintf(stderr, "FAIL: stream word %u got %08x expected %08x\n", i, got, want);
            return 1;
        }
    }
    ID3D11DeviceContext_Unmap(ctx, RES(read), 0);
    ID3D11DeviceContext1_Release(c);
    ID3D11Buffer_Release(read);
    ID3D11Buffer_Release(out);
    ID3D11GeometryShader_Release(capture);
    puts("D3D11_MRT: verified 11 stream words including guards");
    return 0;
}

int main(void) {
    ID3D11Device *dev;
    ID3D11DeviceContext *ctx;
    const D3D_FEATURE_LEVEL level = D3D_FEATURE_LEVEL_11_0;
    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, &level, 1,
                         D3D11_SDK_VERSION, &dev, NULL, &ctx));

    ID3D11ComputeShader *cs;
    ID3D11VertexShader *vs;
    ID3D11PixelShader *ps;
    OK(ID3D11Device_CreateComputeShader(dev, kCs, sizeof(kCs), NULL, &cs));
    OK(ID3D11Device_CreateVertexShader(dev, kVs, sizeof(kVs), NULL, &vs));
    OK(ID3D11Device_CreatePixelShader(dev, kPs, sizeof(kPs), NULL, &ps));
    ID3D11InputLayout *layout;
    const D3D11_INPUT_ELEMENT_DESC position = {
        "POSITION", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0
    };
    OK(ID3D11Device_CreateInputLayout(dev, &position, 1, kVs, sizeof(kVs), &layout));

    uint32_t input[COUNT], initial[TOTAL];
    for (UINT i = 0; i < COUNT; i++) input[i] = payload[i] - 1;
    for (UINT i = 0; i < TOTAL; i++) initial[i] = 0x51857300u + i;
    ID3D11Buffer *src, *vertices, *readback, *cb, *vb, *pb;
    const UINT raw = D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS;
    OK(buffer(dev, sizeof(input), D3D11_BIND_SHADER_RESOURCE, raw, input, &src));
    OK(buffer(dev, sizeof(initial), D3D11_BIND_VERTEX_BUFFER | D3D11_BIND_UNORDERED_ACCESS,
              raw | D3D11_RESOURCE_MISC_DRAWINDIRECT_ARGS, initial, &vertices));
    OK(buffer(dev, sizeof(initial), 0, 0, NULL, &readback));
    OK(buffer(dev, sizeof(bias), D3D11_BIND_CONSTANT_BUFFER, 0, bias, &cb));
    OK(buffer(dev, sizeof(scale), D3D11_BIND_CONSTANT_BUFFER, 0, scale, &vb));
    OK(buffer(dev, sizeof(colors), D3D11_BIND_CONSTANT_BUFFER, 0, colors, &pb));
    ID3D11ShaderResourceView *srv;
    D3D11_SHADER_RESOURCE_VIEW_DESC s = {0};
    s.Format = DXGI_FORMAT_R32_TYPELESS;
    s.ViewDimension = D3D11_SRV_DIMENSION_BUFFEREX;
    s.BufferEx.NumElements = COUNT;
    s.BufferEx.Flags = D3D11_BUFFEREX_SRV_FLAG_RAW;
    OK(ID3D11Device_CreateShaderResourceView(dev, RES(src), &s, &srv));
    ID3D11UnorderedAccessView *uav, *none = NULL;
    D3D11_UNORDERED_ACCESS_VIEW_DESC u = {0};
    u.Format = DXGI_FORMAT_R32_TYPELESS;
    u.ViewDimension = D3D11_UAV_DIMENSION_BUFFER;
    u.Buffer.FirstElement = GUARD;
    u.Buffer.NumElements = COUNT;
    u.Buffer.Flags = D3D11_BUFFER_UAV_FLAG_RAW;
    OK(ID3D11Device_CreateUnorderedAccessView(dev, RES(vertices), &u, &uav));

    ID3D11Texture2D *targets[2], *staging;
    ID3D11RenderTargetView *views[2];
    D3D11_TEXTURE2D_DESC t = {0};
    t.Width = W;
    t.Height = H;
    t.MipLevels = t.ArraySize = 2;
    t.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    t.SampleDesc.Count = 1;
    t.BindFlags = D3D11_BIND_RENDER_TARGET;
    for (UINT i = 0; i < 2; i++) {
        uint32_t pixels[4][W * H];
        D3D11_SUBRESOURCE_DATA data[4] = {0};
        for (UINT sub = 0; sub < 4; sub++) {
            UINT w = W >> (sub % 2), h = H >> (sub % 2);
            for (UINT y = 0; y < h; y++)
                for (UINT x = 0; x < w; x++)
                    pixels[sub][y*w + x] = background(i, sub, x, y);
            data[sub].pSysMem = pixels[sub];
            data[sub].SysMemPitch = w * 4;
        }
        OK(ID3D11Device_CreateTexture2D(dev, &t, data, &targets[i]));
        D3D11_RENDER_TARGET_VIEW_DESC v = {0};
        v.Format = t.Format;
        v.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2DARRAY;
        v.Texture2DArray.MipSlice = 1;
        v.Texture2DArray.FirstArraySlice = 1 - i;
        v.Texture2DArray.ArraySize = 1;
        OK(ID3D11Device_CreateRenderTargetView(dev, RES(targets[i]), &v, &views[i]));
    }
    t.BindFlags = 0;
    t.Usage = D3D11_USAGE_STAGING;
    t.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    OK(ID3D11Device_CreateTexture2D(dev, &t, NULL, &staging));

    ID3D11RasterizerState *rs;
    D3D11_RASTERIZER_DESC raster = {0};
    raster.FillMode = D3D11_FILL_SOLID;
    raster.CullMode = D3D11_CULL_NONE;
    raster.DepthClipEnable = raster.ScissorEnable = TRUE;
    OK(ID3D11Device_CreateRasterizerState(dev, &raster, &rs));
    ID3D11BlendState *blend;
    D3D11_BLEND_DESC b = {0};
    b.IndependentBlendEnable = TRUE;
    for (UINT i = 0; i < 8; i++) {
        b.RenderTarget[i].SrcBlend = b.RenderTarget[i].SrcBlendAlpha = D3D11_BLEND_ONE;
        b.RenderTarget[i].DestBlend = b.RenderTarget[i].DestBlendAlpha = D3D11_BLEND_ZERO;
        b.RenderTarget[i].BlendOp = b.RenderTarget[i].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    }
    b.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_RED | D3D11_COLOR_WRITE_ENABLE_BLUE;
    b.RenderTarget[1].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_GREEN | D3D11_COLOR_WRITE_ENABLE_ALPHA;
    OK(ID3D11Device_CreateBlendState(dev, &b, &blend));

    ID3D11DeviceContext_CSSetShader(ctx, cs, NULL, 0);
    ID3D11DeviceContext_CSSetConstantBuffers(ctx, 2, 1, &cb);
    ID3D11DeviceContext_CSSetShaderResources(ctx, 3, 1, &srv);
    ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 1, 1, &uav, NULL);
    ID3D11DeviceContext_Dispatch(ctx, COUNT / 4, 1, 1);
    ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 1, 1, &none, NULL);

    const UINT stride = 16, offset = GUARD * 4;
    const D3D11_VIEWPORT vp = {0, 0, W / 2, H / 2, 0, 1};
    const D3D11_RECT scissor[2] = {{2, 1, 10, 7}, {10, 3, 13, 9}};
    ID3D11DeviceContext *deferred;
    OK(ID3D11Device_CreateDeferredContext(dev, 0, &deferred));
    ID3D11DeviceContext1 *dc1;
    OK(ID3D11DeviceContext_QueryInterface(deferred, &IID_ID3D11DeviceContext1, (void **)&dc1));
    for (UINT pass = 0; pass < 2; pass++) {
        ID3D11DeviceContext *c = pass ? deferred : ctx;
        ID3D11DeviceContext_IASetVertexBuffers(c, 0, 1, &vertices, &stride, &offset);
        ID3D11DeviceContext_IASetInputLayout(c, layout);
        ID3D11DeviceContext_IASetPrimitiveTopology(c, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ID3D11DeviceContext_VSSetShader(c, vs, NULL, 0);
        ID3D11DeviceContext_VSSetConstantBuffers(c, 0, 1, &vb);
        ID3D11DeviceContext_PSSetShader(c, ps, NULL, 0);
        ID3D11DeviceContext_RSSetState(c, rs);
        ID3D11DeviceContext_RSSetViewports(c, 1, &vp);
        ID3D11DeviceContext_RSSetScissorRects(c, 1, &scissor[pass]);
        ID3D11DeviceContext_OMSetBlendState(c, blend, NULL, ~0u);
        ID3D11DeviceContext_OMSetRenderTargets(c, 2, views, NULL);
        if (!pass) {
            ID3D11DeviceContext_PSSetConstantBuffers(c, 2, 1, &pb);
            ID3D11DeviceContext_Draw(c, 3, 0);
            // An explicit empty window and a window starting at the end
            // both return zero. Keep nonzero background channels as guards.
            ID3D11DeviceContext1 *ic1;
            OK(ID3D11DeviceContext_QueryInterface(c, &IID_ID3D11DeviceContext1, (void **)&ic1));
            const D3D11_RECT edges[2] = {{0, 0, 2, 2}, {0, 2, 2, 4}};
            const UINT starts[2] = {0, 32}, sizes[2] = {0, 16};
            for (UINT i = 0; i < 2; i++) {
                ID3D11DeviceContext1_PSSetConstantBuffers1(ic1, 2, 1, &pb, &starts[i], &sizes[i]);
                ID3D11DeviceContext_RSSetScissorRects(c, 1, &edges[i]);
                ID3D11DeviceContext_Draw(c, 3, 0);
            }
            ID3D11DeviceContext1_Release(ic1);
        } else {
            const UINT first = 16, count = 16;
            ID3D11DeviceContext1_PSSetConstantBuffers1(dc1, 2, 1, &pb, &first, &count);
            // The oversized second window drops this whole call. A partial
            // update would redirect b2 to the first draw's colors.
            ID3D11Buffer *bad[2] = {pb, pb};
            const UINT starts[2] = {0, 0}, sizes[2] = {16, 4112};
            ID3D11DeviceContext1_PSSetConstantBuffers1(dc1, 2, 2, bad, starts, sizes);
            ID3D11DeviceContext_DrawInstancedIndirect(c, vertices, offset + 48);
        }
    }
    ID3D11Buffer *bound[2];
    UINT starts[2], sizes[2];
    ID3D11DeviceContext1_PSGetConstantBuffers1(dc1, 2, 2, bound, starts, sizes);
    int preserved = bound[0] == pb && starts[0] == 16 && sizes[0] == 16 && !bound[1];
    for (UINT i = 0; i < 2; i++) if (bound[i]) ID3D11Buffer_Release(bound[i]);
    ID3D11CommandList *list;
    OK(ID3D11DeviceContext_FinishCommandList(deferred, FALSE, &list));
    ID3D11DeviceContext_ExecuteCommandList(ctx, list, FALSE);
    ID3D11CommandList_Release(list);
    ID3D11DeviceContext1_Release(dc1);
    ID3D11DeviceContext_Release(deferred);
    ID3D11DeviceContext_ClearState(ctx);

    D3D11_MAPPED_SUBRESOURCE map;
    ID3D11DeviceContext_CopyResource(ctx, RES(readback), RES(vertices));
    OK(ID3D11DeviceContext_Map(ctx, RES(readback), 0, D3D11_MAP_READ, 0, &map));
    for (UINT i = 0; i < TOTAL; i++) {
        uint32_t want = i >= GUARD && i < GUARD + COUNT ? payload[i - GUARD] : initial[i];
        uint32_t got = ((const uint32_t *)map.pData)[i];
        if (got != want) {
            fprintf(stderr, "FAIL: vertex word %u got %08x expected %08x\n", i, got, want);
            return 1;
        }
    }
    ID3D11DeviceContext_Unmap(ctx, RES(readback), 0);
    UINT checked = 0;
    for (UINT i = 0; i < 2; i++) {
        ID3D11DeviceContext_CopyResource(ctx, RES(staging), RES(targets[i]));
        for (UINT sub = 0; sub < 4; sub++) {
            UINT w = W >> (sub % 2), h = H >> (sub % 2);
            OK(ID3D11DeviceContext_Map(ctx, RES(staging), sub, D3D11_MAP_READ, 0, &map));
            if (!map.pData || map.RowPitch < w * 4) return 1;
            for (UINT y = 0; y < h; y++) {
                const uint32_t *row = (const uint32_t *)((const char *)map.pData + y * map.RowPitch);
                for (UINT x = 0; x < w; x++) {
                    uint32_t want = background(i, sub, x, y);
                    if (sub == (i ? 1u : 3u) && x < 2 && y < 4)
                        want &= i ? 0x00ff00ffu : 0xff00ff00u;
                    if (sub == (i ? 1u : 3u) && x >= 2 && x < 10 && y >= 1 && y < 7) {
                        want = i ? (want & 0x00ff00ffu) | 0xff000000u
                                 : (want & 0xff00ff00u) | 0x000000ffu;
                    }
                    if (sub == (i ? 1u : 3u) && x >= 10 && y >= 3) {
                        want = i ? (want & 0x00ff00ffu) | 0x0000ff00u
                                 : (want & 0xff00ff00u) | 0x00ff0000u;
                    }
                    if (row[x] != want) {
                        fprintf(stderr, "FAIL: target %u sub %u (%u,%u) got %08x expected %08x\n",
                                i, sub, x, y, row[x], want);
                        return 1;
                    }
                    checked++;
                }
            }
            ID3D11DeviceContext_Unmap(ctx, RES(staging), sub);
        }
        ID3D11RenderTargetView_Release(views[i]);
        ID3D11Texture2D_Release(targets[i]);
    }
    ID3D11Texture2D_Release(staging);
    if (stream_windows(dev, ctx, layout, vs, vertices, pb)) return 1;
    ID3D11BlendState_Release(blend);
    ID3D11RasterizerState_Release(rs);
    ID3D11ShaderResourceView_Release(srv);
    ID3D11UnorderedAccessView_Release(uav);
    ID3D11Buffer_Release(src);
    ID3D11Buffer_Release(vertices);
    ID3D11Buffer_Release(readback);
    ID3D11Buffer_Release(cb);
    ID3D11Buffer_Release(vb);
    ID3D11Buffer_Release(pb);
    ID3D11InputLayout_Release(layout);
    ID3D11VertexShader_Release(vs);
    ID3D11PixelShader_Release(ps);
    ID3D11ComputeShader_Release(cs);
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(dev);
    if (!preserved) {
        fprintf(stderr, "FAIL: PSSetConstantBuffers1 modified bindings after an invalid window\n");
        return 1;
    }
    printf("D3D11_MRT: verified %u buffer words and %u pixels across eight subresources\n", TOTAL, checked);
    return 0;
}
