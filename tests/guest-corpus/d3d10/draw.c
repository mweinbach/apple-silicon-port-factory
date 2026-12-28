// Compiled by d3d10_e2e.rs. Only guest Direct3D calls can produce the readback.
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d10_1.h>
#include <stdio.h>
#include <string.h>
#include "shaders.h"

#define CHECK(expr)                                                                                        \
    do {                                                                                                   \
        if (!(expr)) {                                                                                     \
            printf("FAIL line %d %s\n", __LINE__, #expr);                                                  \
            return 1;                                                                                      \
        }                                                                                                  \
    } while (0)
#define OK(expr)                                                                                           \
    do {                                                                                                   \
        HRESULT hr_ = (expr);                                                                              \
        if (hr_ != S_OK) {                                                                                 \
            printf("FAIL line %d %s hr=%08lx\n", __LINE__, #expr, (unsigned long)hr_);                     \
            return 1;                                                                                      \
        }                                                                                                  \
    } while (0)
enum { W = 19, H = 11 };
// Both pixel shaders write alpha zero. The blend write mask preserves the
// target's original alpha, so a missing state binding also fails readback.
static const unsigned colors[] = {0x000000ff, 0x0000ff00, 0x00ff0000, 0x0000ffff};
static const float magenta[] = {1, 0, 1, 1};

#if !HLSL && !SAMPLE
static int check_constants(const unsigned char *ps, size_t len) {
    ID3D10ShaderReflection *reflection = NULL;
    OK(D3D10ReflectShader(ps, len, &reflection));
    D3D10_SHADER_INPUT_BIND_DESC binding;
    OK(ID3D10ShaderReflection_GetResourceBindingDesc(reflection, 0, &binding));
    CHECK(!strcmp(binding.Name, "Params") && binding.BindPoint == 2 && binding.BindCount == 1);
    ID3D10ShaderReflectionConstantBuffer *cb =
        ID3D10ShaderReflection_GetConstantBufferByName(reflection, "Params");
    ID3D10ShaderReflectionVariable *var =
        ID3D10ShaderReflectionConstantBuffer_GetVariableByName(cb, "tint");
    ID3D10ShaderReflectionType *type = ID3D10ShaderReflectionVariable_GetType(var);
    // These two descriptors are smaller than their D3D11 counterparts.
    struct {
        D3D10_SHADER_VARIABLE_DESC desc;
        unsigned guard[4];
    } v;
    struct {
        D3D10_SHADER_TYPE_DESC desc;
        unsigned guard[4];
    } t;
    memset(&v, 0xa5, sizeof(v));
    memset(&t, 0xa5, sizeof(t));
    OK(ID3D10ShaderReflectionVariable_GetDesc(var, &v.desc));
    OK(ID3D10ShaderReflectionType_GetDesc(type, &t.desc));
    CHECK(!strcmp(v.desc.Name, "tint") && v.desc.Size == 16 && !v.desc.DefaultValue);
    CHECK(t.desc.Rows == 1 && t.desc.Columns == 4 && t.desc.Type == D3D10_SVT_FLOAT);
    for (int i = 0; i < 4; i++)
        CHECK(v.guard[i] == 0xa5a5a5a5 && t.guard[i] == 0xa5a5a5a5);
    ID3D10ShaderReflection_Release(reflection);
    return 0;
}
#endif

#if STREAM_OUT
// Capture with no viewport. In 10.0 use just the previous stage's signature.
// In 10.1 the GS must turn one input point into three output vertices.
static int capture(ID3D10Device *dev, int minor, const unsigned char *vs, size_t vs_len,
                   ID3D10Buffer **captured) {
    UINT formats = 0;
    OK(ID3D10Device_CheckFormatSupport(dev, DXGI_FORMAT_R32G32B32A32_FLOAT, &formats));
    CHECK(formats & D3D10_FORMAT_SUPPORT_SO_BUFFER);
    D3D10_SO_DECLARATION_ENTRY entry = {"SV_Position", 0, 0, 4, 0};
    ID3D10Blob *sig = NULL;
    OK(D3D10GetOutputSignatureBlob(vs, vs_len, &sig));
    const void *code = minor ? gs1 : ID3D10Blob_GetBufferPointer(sig);
    SIZE_T len = minor ? sizeof(gs1) : ID3D10Blob_GetBufferSize(sig);
    ID3D10GeometryShader *gs = NULL;
    CHECK(ID3D10Device_CreateGeometryShaderWithStreamOutput(dev, vs, vs_len, &entry, 1, 16, NULL) ==
          S_FALSE);
    CHECK(ID3D10Device_CreateGeometryShaderWithStreamOutput(dev, code, len, &entry, 1, 12, &gs) ==
          E_INVALIDARG);
    CHECK(!gs);
    OK(ID3D10Device_CreateGeometryShaderWithStreamOutput(dev, code, len, &entry, 1, 16, &gs));
    ID3D10Blob_Release(sig);
    ID3D10Device_GSSetShader(dev, gs);
    ID3D10Device_IASetPrimitiveTopology(dev, minor ? D3D10_PRIMITIVE_TOPOLOGY_POINTLIST
                                                   : D3D10_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    unsigned char expected[80];
    memset(expected, 0x5a, sizeof(expected));
    D3D10_SUBRESOURCE_DATA init = {expected, 0, 0};
    D3D10_BUFFER_DESC bd = {sizeof(expected), D3D10_USAGE_DEFAULT,
                            D3D10_BIND_STREAM_OUTPUT | D3D10_BIND_VERTEX_BUFFER, 0, 0};
    OK(ID3D10Device_CreateBuffer(dev, &bd, &init, captured));
    UINT offset = 16, stride = 16;
    ID3D10Device_SOSetTargets(dev, 1, captured, &offset);
    ID3D10Buffer *got = NULL;
    UINT got_offset = 0;
    ID3D10Device_SOGetTargets(dev, 1, &got, &got_offset);
    CHECK(got == *captured && got_offset == offset);
    ID3D10Buffer_Release(got);
    ID3D10Device_IASetVertexBuffers(dev, 1, 1, captured, &stride, &offset);
    ID3D10Device_IAGetVertexBuffers(dev, 1, 1, &got, NULL, NULL);
    CHECK(!got);
    ID3D10Device_Draw(dev, minor ? 1 : 3, 1);
    ID3D10Device_SOSetTargets(dev, 0, NULL, NULL);
    ID3D10Device_GSSetShader(dev, NULL);
    ID3D10GeometryShader_Release(gs);

    bd.Usage = D3D10_USAGE_STAGING;
    bd.BindFlags = 0;
    bd.CPUAccessFlags = D3D10_CPU_ACCESS_READ;
    ID3D10Buffer *readback = NULL;
    OK(ID3D10Device_CreateBuffer(dev, &bd, NULL, &readback));
    ID3D10Device_CopyResource(dev, (ID3D10Resource *)readback, (ID3D10Resource *)*captured);
    const float triangle[][4] = {{-1, 1, 0, 1}, {3, 1, 0, 1}, {-1, -3, 0, 1}};
    memcpy(expected + offset, triangle, sizeof(triangle));
    void *actual = NULL;
    OK(ID3D10Buffer_Map(readback, D3D10_MAP_READ, 0, &actual));
    CHECK(!memcmp(actual, expected, sizeof(expected)));
    ID3D10Buffer_Unmap(readback);
    ID3D10Buffer_Release(readback);
    printf("D3D10 STREAM sm4.%d (three vertices and both guards)\n", minor);
    ID3D10Device_IASetVertexBuffers(dev, 0, 1, captured, &stride, &offset);
    ID3D10Device_IASetPrimitiveTopology(dev, D3D10_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    return 0;
}
#endif

static int draw(int minor, const unsigned char *vs, size_t vs_len, const unsigned char *ps, size_t ps_len) {
    ID3D10Device *dev = NULL;
    IDXGISwapChain *sc = NULL;
    D3D10_TEXTURE2D_DESC td = {
        W, H, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D10_USAGE_DEFAULT, D3D10_BIND_RENDER_TARGET,
        0, 0};
    ID3D10Texture2D *target = NULL, *staging = NULL;
    if (minor) {
        HMODULE dll = LoadLibraryA("d3d10_1.dll");
        CHECK(dll);
        __typeof__(&D3D10CreateDeviceAndSwapChain1) create =
            (__typeof__(&D3D10CreateDeviceAndSwapChain1))GetProcAddress(dll,
                                                                        "D3D10CreateDeviceAndSwapChain1");
        CHECK(create);
        DXGI_SWAP_CHAIN_DESC sd = {0};
        sd.BufferDesc.Width = W;
        sd.BufferDesc.Height = H;
        sd.BufferDesc.Format = td.Format;
        sd.SampleDesc.Count = 1;
        sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        sd.BufferCount = 2;
        sd.Windowed = TRUE;
        ID3D10Device1 *dev1 = NULL;
        OK(create(NULL, D3D10_DRIVER_TYPE_HARDWARE, NULL, 0, D3D10_FEATURE_LEVEL_10_1, D3D10_1_SDK_VERSION,
                  &sd, &sc, &dev1));
        CHECK(ID3D10Device1_GetFeatureLevel(dev1) == D3D10_FEATURE_LEVEL_10_1);
        dev = (ID3D10Device *)dev1;
        OK(IDXGISwapChain_GetBuffer(sc, 0, &IID_ID3D10Texture2D, (void **)&target));
    } else {
        OK(D3D10CreateDevice(NULL, D3D10_DRIVER_TYPE_HARDWARE, NULL, 0, D3D10_SDK_VERSION, &dev));
        OK(ID3D10Device_CreateTexture2D(dev, &td, NULL, &target));
    }
    CHECK(ID3D10Device_GetDeviceRemovedReason(dev) == S_OK);
    td.Usage = D3D10_USAGE_STAGING;
    td.BindFlags = 0;
    td.CPUAccessFlags = D3D10_CPU_ACCESS_READ;
    OK(ID3D10Device_CreateTexture2D(dev, &td, NULL, &staging));
    ID3D10RenderTargetView *rtv = NULL;
    OK(ID3D10Device_CreateRenderTargetView(dev, (ID3D10Resource *)target, NULL, &rtv));
    ID3D10Device_OMSetRenderTargets(dev, 1, &rtv, NULL);
    ID3D10Device_ClearRenderTargetView(dev, rtv, magenta);

    // Reflect the original container and pass a signature-only blob to the IA.
#if !HLSL && !SAMPLE
    CHECK(check_constants(ps, ps_len) == 0);
#endif
    ID3D10ShaderReflection *reflection = NULL;
    OK(D3D10ReflectShader(vs, vs_len, &reflection));
    D3D10_SHADER_DESC shader;
    OK(ID3D10ShaderReflection_GetDesc(reflection, &shader));
    CHECK(shader.Version == (HLSL ? 0x10060u : 0x10040u + minor));
    CHECK(shader.InputParameters == 1 + INSTANCED && shader.OutputParameters == 1);
    D3D10_SIGNATURE_PARAMETER_DESC input;
    OK(ID3D10ShaderReflection_GetInputParameterDesc(reflection, 0, &input));
    CHECK(!strcmp(input.SemanticName, "POSITION") && input.Mask == 15);
    ID3D10ShaderReflection_Release(reflection);
    ID3D10Blob *sig = NULL;
    OK(D3D10GetInputSignatureBlob(vs, vs_len, &sig));
    // Exercise the larger input-slot range on a 10.1 device.
    const UINT slot = STREAM_OUT ? 0 : (minor && SAMPLE ? 17 : 1);
    D3D10_INPUT_ELEMENT_DESC elem[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, slot, 0, D3D10_INPUT_PER_VERTEX_DATA, 0},
        {"OFFSET", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 2, 0, D3D10_INPUT_PER_INSTANCE_DATA, 1}};
    ID3D10InputLayout *il = NULL;
    OK(ID3D10Device_CreateInputLayout(dev, elem, 1 + INSTANCED, ID3D10Blob_GetBufferPointer(sig),
                                      ID3D10Blob_GetBufferSize(sig), &il));
    ID3D10Blob_Release(sig);
    ID3D10Device_IASetInputLayout(dev, il);
    ID3D10Device_IASetPrimitiveTopology(dev, GEOMETRY ? D3D10_PRIMITIVE_TOPOLOGY_POINTLIST
                                                      : D3D10_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

    // Unaligned, short-lived caller storage must be copied before lazy compilation.
    unsigned char scratch[16384];
    CHECK(vs_len < sizeof(scratch) && ps_len < sizeof(scratch));
    ID3D10VertexShader *vert = NULL;
    ID3D10PixelShader *frag = NULL;
    memcpy(scratch + 1, vs, vs_len);
    OK(ID3D10Device_CreateVertexShader(dev, scratch + 1, vs_len, &vert));
    memcpy(scratch + 1, ps, ps_len);
    OK(ID3D10Device_CreatePixelShader(dev, scratch + 1, ps_len, &frag));
    memset(scratch, 0, sizeof(scratch));
    ID3D10Device_VSSetShader(dev, vert);
    ID3D10Device_PSSetShader(dev, frag);
    ID3D10VertexShader *got = NULL;
    ID3D10Device_VSGetShader(dev, &got);
    CHECK(got == vert);
    ID3D10VertexShader_Release(got);

    // Restore the shader and IA objects through the original D3D10 state block.
    D3D10_STATE_BLOCK_MASK mask = {0};
    mask.VS = mask.PS = mask.IAInputLayout = 1;
    ID3D10StateBlock *block = NULL;
    OK(D3D10CreateStateBlock(dev, &mask, &block));
    OK(ID3D10StateBlock_Capture(block));
    ID3D10Device_VSSetShader(dev, NULL);
    ID3D10Device_PSSetShader(dev, NULL);
    ID3D10Device_IASetInputLayout(dev, NULL);
    OK(ID3D10StateBlock_Apply(block));
    ID3D10StateBlock_Release(block);

#if GEOMETRY
    ID3D10GeometryShader *geom = NULL;
    OK(ID3D10Device_CreateGeometryShader(dev, minor ? gs1 : gs0, minor ? sizeof(gs1) : sizeof(gs0), &geom));
    ID3D10Device_GSSetShader(dev, geom);
#endif

    // Two dummy vertices exercise VB offset plus start/base vertex.
#if INSTANCED
    // Each instance covers half the viewport. Starting one instance too
    // early or too late moves one half offscreen and leaves a magenta stripe.
    const float vertices[][4] = {{0}, {0}, {-1, 1, 0, 1}, {0, 1, 0, 1}, {-1, -1, 0, 1}, {0, -1, 0, 1}};
    ID3D10Device_IASetPrimitiveTopology(dev, D3D10_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
#else
    const float vertices[][4] = {{0}, {0}, {-1, 1, 0, 1}, {3, 1, 0, 1}, {-1, -3, 0, 1}};
#endif
    D3D10_BUFFER_DESC bd = {sizeof(vertices), D3D10_USAGE_DYNAMIC, D3D10_BIND_VERTEX_BUFFER,
                            D3D10_CPU_ACCESS_WRITE, 0};
    ID3D10Buffer *vb = NULL, *ib = NULL, *cb = NULL;
    OK(ID3D10Device_CreateBuffer(dev, &bd, NULL, &vb));
    void *data = NULL;
    OK(ID3D10Buffer_Map(vb, D3D10_MAP_WRITE_DISCARD, 0, &data));
    memcpy(data, vertices, sizeof(vertices));
    ID3D10Buffer_Unmap(vb);
    UINT stride = 16, offset = 16;
    ID3D10Device_IASetVertexBuffers(dev, slot, 1, &vb, &stride, &offset);
#if STREAM_OUT
    ID3D10Buffer *captured = NULL;
    CHECK(capture(dev, minor, vs, vs_len, &captured) == 0);
#endif
    const unsigned short indices[] = {0, 0, 1, 2, 3};
    D3D10_SUBRESOURCE_DATA init = {indices, 0, 0};
#if INSTANCED
    const float offsets[][4] = {{-4}, {0}, {1}, {4}};
    D3D10_SUBRESOURCE_DATA instances = {offsets, 0, 0};
    ID3D10Buffer *instance = NULL;
    UINT start = 0;
    bd = (D3D10_BUFFER_DESC){sizeof(offsets), D3D10_USAGE_IMMUTABLE, D3D10_BIND_VERTEX_BUFFER, 0, 0};
    OK(ID3D10Device_CreateBuffer(dev, &bd, &instances, &instance));
    ID3D10Device_IASetVertexBuffers(dev, 2, 1, &instance, &stride, &start);
#endif
    bd = (D3D10_BUFFER_DESC){sizeof(indices), D3D10_USAGE_IMMUTABLE, D3D10_BIND_INDEX_BUFFER, 0, 0};
    OK(ID3D10Device_CreateBuffer(dev, &bd, &init, &ib));
    ID3D10Device_IASetIndexBuffer(dev, ib, DXGI_FORMAT_R16_UINT, 0);
    bd = (D3D10_BUFFER_DESC){16, D3D10_USAGE_DEFAULT, D3D10_BIND_CONSTANT_BUFFER, 0, 0};
    OK(ID3D10Device_CreateBuffer(dev, &bd, NULL, &cb));
    ID3D10Device_PSSetConstantBuffers(dev, 2, 1, &cb);

    ID3D10Texture2D *source = NULL;
    ID3D10ShaderResourceView *srv = NULL;
    ID3D10SamplerState *sampler = NULL;
    if (SAMPLE) {
        td = (D3D10_TEXTURE2D_DESC){
            4, 1, 1, 1, td.Format, {1, 0}, D3D10_USAGE_IMMUTABLE, D3D10_BIND_SHADER_RESOURCE, 0, 0};
        init = (D3D10_SUBRESOURCE_DATA){colors, sizeof(colors), 0};
        OK(ID3D10Device_CreateTexture2D(dev, &td, &init, &source));
        if (minor) {
            ID3D10ShaderResourceView1 *srv1 = NULL;
            OK(ID3D10Device1_CreateShaderResourceView1((ID3D10Device1 *)dev, (ID3D10Resource *)source, NULL,
                                                       &srv1));
            srv = (ID3D10ShaderResourceView *)srv1;
        } else {
            OK(ID3D10Device_CreateShaderResourceView(dev, (ID3D10Resource *)source, NULL, &srv));
        }
        D3D10_SAMPLER_DESC sd = {0};
        sd.Filter = D3D10_FILTER_MIN_MAG_MIP_POINT;
        sd.AddressU = sd.AddressV = sd.AddressW = D3D10_TEXTURE_ADDRESS_CLAMP;
        sd.MaxAnisotropy = 1;
        sd.ComparisonFunc = D3D10_COMPARISON_NEVER;
        OK(ID3D10Device_CreateSamplerState(dev, &sd, &sampler));
        ID3D10Device_PSSetShaderResources(dev, 3, 1, &srv);
        ID3D10Device_PSSetSamplers(dev, 1, 1, &sampler);
    }
    D3D10_RASTERIZER_DESC rd = {0};
    rd.FillMode = D3D10_FILL_SOLID;
    rd.CullMode = D3D10_CULL_NONE;
    rd.DepthClipEnable = rd.ScissorEnable = TRUE;
    ID3D10RasterizerState *rs = NULL;
    OK(ID3D10Device_CreateRasterizerState(dev, &rd, &rs));
    ID3D10Device_RSSetState(dev, rs);
    ID3D10BlendState *blend = NULL;
    if (minor) {
        D3D10_BLEND_DESC1 bd1 = {0};
        bd1.RenderTarget[0].SrcBlend = bd1.RenderTarget[0].SrcBlendAlpha = D3D10_BLEND_ONE;
        bd1.RenderTarget[0].DestBlend = bd1.RenderTarget[0].DestBlendAlpha = D3D10_BLEND_ZERO;
        bd1.RenderTarget[0].BlendOp = bd1.RenderTarget[0].BlendOpAlpha = D3D10_BLEND_OP_ADD;
        bd1.RenderTarget[0].RenderTargetWriteMask = 7;
        ID3D10BlendState1 *blend1 = NULL;
        OK(ID3D10Device1_CreateBlendState1((ID3D10Device1 *)dev, &bd1, &blend1));
        blend = (ID3D10BlendState *)blend1;
    } else {
        D3D10_BLEND_DESC bd0 = {0};
        bd0.SrcBlend = bd0.SrcBlendAlpha = D3D10_BLEND_ONE;
        bd0.DestBlend = bd0.DestBlendAlpha = D3D10_BLEND_ZERO;
        bd0.BlendOp = bd0.BlendOpAlpha = D3D10_BLEND_OP_ADD;
        bd0.RenderTargetWriteMask[0] = 7;
        OK(ID3D10Device_CreateBlendState(dev, &bd0, &blend));
    }
    ID3D10Device_OMSetBlendState(dev, blend, NULL, ~0u);
    D3D10_RECT rect = {0, 1, W, H - 1};
    ID3D10Device_RSSetScissorRects(dev, 1, &rect);
    for (int i = 0; i < 4; i++) {
        D3D10_VIEWPORT vp = {1 + 4 * i, 0, 4, H, 0, 1};
        ID3D10Device_RSSetViewports(dev, 1, &vp);
        float value[4] = {i == 0 || i == 3, i == 1 || i == 3, i == 2, 0};
        if (SAMPLE) {
            value[0] = (i + 0.5f) / 4;
            value[1] = 0.5f;
        }
        ID3D10Device_UpdateSubresource(dev, (ID3D10Resource *)cb, 0, NULL, value, 0, 0);
        if (STREAM_OUT) {
            ID3D10Device_DrawAuto(dev);
            continue;
        }
        if (INSTANCED) {
            if (i & 1)
                ID3D10Device_DrawIndexedInstanced(dev, 4, 2, 1, 1, 1);
            else
                ID3D10Device_DrawInstanced(dev, 4, 2, 1, 1);
            continue;
        }
        UINT count = GEOMETRY ? 1 : 3;
        switch (i) {
        case 0:
            ID3D10Device_Draw(dev, count, 1);
            break;
        case 1:
            ID3D10Device_DrawIndexed(dev, count, 1, 1);
            break;
        case 2:
            ID3D10Device_DrawInstanced(dev, count, 1, 1, 0);
            break;
        case 3:
            ID3D10Device_DrawIndexedInstanced(dev, count, 1, 1, 1, 0);
            break;
        }
    }
    // Releasing the last external reference must unbind each object. With
    // stale bindings these extra draws would overwrite the last stripe.
    const float zero[] = {0, 0, 0, 0};
    ID3D10Device_UpdateSubresource(dev, (ID3D10Resource *)cb, 0, NULL, zero, 0, 0);
    CHECK(ID3D10InputLayout_Release(il) == 0);
    ID3D10Device_Draw(dev, 3, 1);
    CHECK(ID3D10VertexShader_Release(vert) == 0);
    ID3D10Device_VSGetShader(dev, &got);
    CHECK(!got);
    ID3D10Device_Draw(dev, 3, 1);
    ID3D10Device_ClearState(dev);
    ID3D10Device_CopyResource(dev, (ID3D10Resource *)staging, (ID3D10Resource *)target);
    D3D10_MAPPED_TEXTURE2D map;
    int changed = 0, mismatch = 0;
    HRESULT mapped = ID3D10Texture2D_Map(staging, 0, D3D10_MAP_READ, 0, &map);
    if (mapped == DXGI_ERROR_DEVICE_REMOVED) {
        CHECK(ID3D10Device_GetDeviceRemovedReason(dev) == DXGI_ERROR_DRIVER_INTERNAL_ERROR);
        if (sc) CHECK(IDXGISwapChain_Present(sc, 0, DXGI_PRESENT_TEST) == DXGI_ERROR_DEVICE_REMOVED);
        goto release;
    }
    OK(mapped);
    CHECK(ID3D10Device_GetDeviceRemovedReason(dev) == S_OK);
    CHECK(map.pData && map.RowPitch >= W * 4);
    for (int y = 0; y < H; y++) {
        const unsigned *row = (const unsigned *)((const char *)map.pData + y * map.RowPitch);
        for (int x = 0; x < W; x++) {
            unsigned want =
                y > 0 && y < H - 1 && x >= 1 && x < 17 ? (colors[(x - 1) / 4] | 0xff000000) : 0xffff00ff;
            changed += row[x] != 0xffff00ff;
            if (row[x] != want && !mismatch) {
                printf("pixel mismatch sm4.%d (%d,%d) got %08x expected %08x\n", minor, x, y, row[x], want);
                mismatch = 1;
            }
        }
    }
    ID3D10Texture2D_Unmap(staging, 0);

    CHECK(ID3D10Device_CreateVertexShader(dev, vs, vs_len, NULL) == S_FALSE);
    ID3D10PixelShader *bad = frag;
    CHECK(ID3D10Device_CreatePixelShader(dev, vs, vs_len, &bad) == E_INVALIDARG && !bad);
    CHECK(ID3D10Device_CreateVertexShader(dev, vs, vs_len - 1, NULL) == E_INVALIDARG);
    elem[0].SemanticName = "TEXCOORD";
    CHECK(ID3D10Device_CreateInputLayout(dev, elem, 1 + INSTANCED, vs, vs_len, NULL) == E_INVALIDARG);
#if !HLSL
    if (!minor) CHECK(FAILED(ID3D10Device_CreateVertexShader(dev, vs1, sizeof(vs1), NULL)));
#endif

release:
    if (sampler) ID3D10SamplerState_Release(sampler);
    if (srv) ID3D10ShaderResourceView_Release(srv);
    if (source) ID3D10Texture2D_Release(source);
    ID3D10BlendState_Release(blend);
    ID3D10RasterizerState_Release(rs);
    ID3D10Buffer_Release(cb);
    ID3D10Buffer_Release(ib);
    ID3D10Buffer_Release(vb);
#if INSTANCED
    ID3D10Buffer_Release(instance);
#endif
#if STREAM_OUT
    ID3D10Buffer_Release(captured);
#endif
    ID3D10PixelShader_Release(frag);
#if GEOMETRY
    ID3D10GeometryShader_Release(geom);
#endif
    ID3D10RenderTargetView_Release(rtv);
    ID3D10Texture2D_Release(staging);
    ID3D10Texture2D_Release(target);
    if (sc && mapped == S_OK) {
        OK(IDXGISwapChain_Present(sc, 0, 0));
        OK(IDXGISwapChain_ResizeBuffers(sc, 2, W + 1, H, DXGI_FORMAT_UNKNOWN, 0));
        OK(IDXGISwapChain_GetBuffer(sc, 0, &IID_ID3D10Texture2D, (void **)&target));
        ID3D10Texture2D_GetDesc(target, &td);
        CHECK(td.Width == W + 1 && td.Height == H);
        ID3D10Texture2D_Release(target);
    }
    if (sc) IDXGISwapChain_Release(sc);
    CHECK(ID3D10Device_Release(dev) == 0);
    if (mapped == DXGI_ERROR_DEVICE_REMOVED) {
        printf("D3D10 REMOVED sm4.%d\n", minor);
        return 3;
    }
    if (!changed) {
        printf("D3D10 CLEAR sm4.%d (all %d pixels)\n", minor, W * H);
        return 2;
    }
    if (mismatch) return 1;
    if (HLSL)
        printf("D3D10 PASS HLSL (DXIL SM6.0, %d pixels)\n", W * H);
    else
        printf("D3D10 PASS sm4.%d (%d pixels, sample=%d, geometry=%d)\n", minor, W * H, SAMPLE, GEOMETRY);
    return 0;
}

int main(void) {
#if HLSL
    // The existing DXC compatibility path promotes these source profiles to
    // SM6. Check that this output can still be reflected, bound and executed.
    const char source[] = "cbuffer Params : register(b2) { float4 tint; };"
                          "float4 VS(float4 p : POSITION) : SV_Position { return p; }"
                          "float4 PS() : SV_Target { return tint; }";
    ID3D10Blob *vs = NULL, *ps = NULL;
    OK(D3D10CompileShader(source, sizeof(source) - 1, NULL, NULL, NULL, "VS", "vs_4_0", 0, &vs, NULL));
    OK(D3D10CompileShader(source, sizeof(source) - 1, NULL, NULL, NULL, "PS", "ps_4_0", 0, &ps, NULL));
    int result = draw(0, ID3D10Blob_GetBufferPointer(vs), ID3D10Blob_GetBufferSize(vs),
                      ID3D10Blob_GetBufferPointer(ps), ID3D10Blob_GetBufferSize(ps));
    ID3D10Blob_Release(vs);
    ID3D10Blob_Release(ps);
    return result;
#else
    int a = draw(0, vs0, sizeof(vs0), ps0, sizeof(ps0));
    if (a == 1) return 1;
    int b = draw(1, vs1, sizeof(vs1), ps1, sizeof(ps1));
    return a == b ? a : 1;
#endif
}
