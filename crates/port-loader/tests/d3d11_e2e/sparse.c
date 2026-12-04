// Windows D3D11 compute guest. The test supplies the original kShader bytes.
// The second dispatch consumes the first dispatch's UAV without a CPU wait.
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <d3d11shader.h>
#include <stdint.h>
#include <stdio.h>

#define REQUIRE(expr) do { if (!(expr)) { fprintf(stderr, "FAIL: %s\n", #expr); return 1; } } while (0)
#define OK(expr) do { HRESULT hr_ = (expr); if (FAILED(hr_)) { \
    fprintf(stderr, "FAIL: %s returned 0x%08lx\n", #expr, (unsigned long)hr_); return 1; } } while (0)

enum { GUARD = 4, COUNT = 32, TOTAL = COUNT + 2 * GUARD };
static const uint32_t bias[2][4] = {{0x12345678u}, {0xe7654321u}};

static uint32_t seed(unsigned buffer, unsigned i) {
    return 0x51a70000u ^ (buffer * 0x10203040u) ^ (i * 0x9e3779b9u);
}

int main(void) {
    ID3D11Device *dev = NULL;
    ID3D11DeviceContext *ctx = NULL;
    const D3D_FEATURE_LEVEL requested = D3D_FEATURE_LEVEL_11_0;
    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, &requested, 1,
                         D3D11_SDK_VERSION, &dev, NULL, &ctx));
    const GUID iid = {0x8d536ca1, 0x0cca, 0x4956, {0xa8, 0x37, 0x78, 0x69, 0x63, 0x75, 0x55, 0x84}};
    typedef HRESULT (WINAPI *Reflect)(const void *, SIZE_T, REFIID, void **);
    HMODULE dll = LoadLibraryW(L"d3dcompiler_47.dll");
    REQUIRE(dll);
    Reflect reflect = (Reflect)GetProcAddress(dll, "D3DReflect");
    REQUIRE(reflect);
    struct ID3D11ShaderReflection *r = NULL;
    OK(reflect(kShader, sizeof(kShader), &iid, (void **)&r));
    UINT x = 0, y = 0, z = 0;
    REQUIRE(r->lpVtbl->GetThreadGroupSize(r, &x, &y, &z) == 4 && x == 4 && y == 1 && z == 1);
    r->lpVtbl->Release(r);
    FreeLibrary(dll);

    REQUIRE(ID3D11Device_CreatePixelShader(dev, kShader, sizeof(kShader), NULL, NULL) == E_INVALIDARG);
#ifdef REQUIRE_NATIVE
    ID3D11ComputeShader *outside = (ID3D11ComputeShader *)(uintptr_t)1;
    REQUIRE(ID3D11Device_CreateComputeShader(dev, kOutsideRoot, sizeof(kOutsideRoot), NULL, NULL) == E_INVALIDARG);
    REQUIRE(ID3D11Device_CreateComputeShader(dev, kOutsideRoot, sizeof(kOutsideRoot), NULL, &outside) == E_INVALIDARG);
    REQUIRE(outside == NULL);
    outside = (ID3D11ComputeShader *)(uintptr_t)1;
    REQUIRE(FAILED(ID3D11Device_CreateComputeShader(dev, kBadBody, sizeof(kBadBody), NULL, NULL)));
    REQUIRE(FAILED(ID3D11Device_CreateComputeShader(dev, kBadBody, sizeof(kBadBody), NULL, &outside)));
    REQUIRE(outside == NULL);
    REQUIRE(ID3D11Device_GetDeviceRemovedReason(dev) == S_OK);
    puts("D3D11_SPARSE: rejected b14 and invalid body during validation and creation");
#endif
    REQUIRE(ID3D11Device_CreateComputeShader(dev, kShader, sizeof(kShader), NULL, NULL) == S_FALSE);
    ID3D11ComputeShader *cs = NULL;
    OK(ID3D11Device_CreateComputeShader(dev, kShader, sizeof(kShader), NULL, &cs));
    ID3D11DeviceContext_CSSetShader(ctx, cs, NULL, 0);

    ID3D11Buffer *buffers[2], *cb[2], *staging;
    ID3D11ShaderResourceView *srv[2], *no_srv = NULL;
    ID3D11UnorderedAccessView *uav[2], *no_uav = NULL;
    D3D11_BUFFER_DESC raw = {0};
    raw.ByteWidth = TOTAL * sizeof(uint32_t);
    raw.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS;
    raw.MiscFlags = D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS;
    D3D11_BUFFER_DESC constant = {0};
    constant.ByteWidth = sizeof(bias[0]);
    constant.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    D3D11_BUFFER_DESC readback = {0};
    readback.ByteWidth = raw.ByteWidth;
    readback.Usage = D3D11_USAGE_STAGING;
    readback.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    OK(ID3D11Device_CreateBuffer(dev, &readback, NULL, &staging));

    for (unsigned b = 0; b < 2; ++b) {
        uint32_t data[TOTAL];
        for (unsigned i = 0; i < TOTAL; ++i) data[i] = seed(b, i);
        D3D11_SUBRESOURCE_DATA init = {data, 0, 0};
        OK(ID3D11Device_CreateBuffer(dev, &raw, &init, &buffers[b]));
        init.pSysMem = bias[b];
        OK(ID3D11Device_CreateBuffer(dev, &constant, &init, &cb[b]));

        D3D11_SHADER_RESOURCE_VIEW_DESC s = {0};
        s.Format = DXGI_FORMAT_R32_TYPELESS;
        s.ViewDimension = D3D11_SRV_DIMENSION_BUFFEREX;
        s.BufferEx.FirstElement = GUARD;
        s.BufferEx.NumElements = COUNT;
        s.BufferEx.Flags = D3D11_BUFFEREX_SRV_FLAG_RAW;
        OK(ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)buffers[b], &s, &srv[b]));
        D3D11_UNORDERED_ACCESS_VIEW_DESC u = {0};
        u.Format = DXGI_FORMAT_R32_TYPELESS;
        u.ViewDimension = D3D11_UAV_DIMENSION_BUFFER;
        u.Buffer.FirstElement = GUARD;
        u.Buffer.NumElements = COUNT;
        u.Buffer.Flags = D3D11_BUFFER_UAV_FLAG_RAW;
        OK(ID3D11Device_CreateUnorderedAccessView(dev, (ID3D11Resource *)buffers[b], &u, &uav[b]));
    }
    const UINT groups[3] = {COUNT / 4, 1, 1};
    D3D11_BUFFER_DESC arguments = {0};
    arguments.ByteWidth = sizeof(groups);
    arguments.MiscFlags = D3D11_RESOURCE_MISC_DRAWINDIRECT_ARGS;
    D3D11_SUBRESOURCE_DATA group_data = {groups, 0, 0};
    ID3D11Buffer *arg_buf;
    OK(ID3D11Device_CreateBuffer(dev, &arguments, &group_data, &arg_buf));
    for (unsigned pass = 0; pass < 2; ++pass) {
        ID3D11DeviceContext_CSSetConstantBuffers(ctx, 2, 1, &cb[pass]);
        ID3D11DeviceContext_CSSetShaderResources(ctx, 3, 1, &srv[pass]);
        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 1, 1, &uav[1 - pass], NULL);
        if (pass == 0)
            ID3D11DeviceContext_Dispatch(ctx, COUNT / 4, 1, 1);
        else
            ID3D11DeviceContext_DispatchIndirect(ctx, arg_buf, 0);
        ID3D11DeviceContext_CSSetShaderResources(ctx, 3, 1, &no_srv);
        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 1, 1, &no_uav, NULL);
    }
    for (unsigned b = 0; b < 2; ++b) {
        ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)staging, (ID3D11Resource *)buffers[b]);
        D3D11_MAPPED_SUBRESOURCE map = {0};
        OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &map));
        const uint32_t *got = (const uint32_t *)map.pData;
        for (unsigned i = 0; i < TOTAL; ++i) {
            uint32_t expected = seed(b, i);
            if (i >= GUARD && i < GUARD + COUNT)
                expected = seed(0, i) + bias[0][0] + (b == 0 ? bias[1][0] : 0);
            if (got[i] != expected) {
                fprintf(stderr, "FAIL: buffer %u word %u got %08x expected %08x\n", b, i, got[i], expected);
                return 1;
            }
        }
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)staging, 0);
    }
#ifdef REQUIRE_NATIVE
    // A structured SRV has the same address/byte-count slot encoding as a
    // raw SRV. Only the live view contract can distinguish them at submit.
    D3D11_BUFFER_DESC structured = raw;
    structured.MiscFlags = D3D11_RESOURCE_MISC_BUFFER_STRUCTURED;
    structured.StructureByteStride = sizeof(uint32_t);
    ID3D11Buffer *wrong_buffer;
    OK(ID3D11Device_CreateBuffer(dev, &structured, NULL, &wrong_buffer));
    D3D11_SHADER_RESOURCE_VIEW_DESC view = {0};
    view.ViewDimension = D3D11_SRV_DIMENSION_BUFFER;
    view.Buffer.NumElements = TOTAL;
    ID3D11ShaderResourceView *wrong_srv;
    OK(ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)wrong_buffer, &view, &wrong_srv));
    D3D11_QUERY_DESC event = {D3D11_QUERY_EVENT, 0};
    ID3D11Query *done;
    OK(ID3D11Device_CreateQuery(dev, &event, &done));
    ID3D11DeviceContext_CSSetShaderResources(ctx, 3, 1, &wrong_srv);
    ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 1, 1, &uav[0], NULL);
    ID3D11DeviceContext_Dispatch(ctx, COUNT / 4, 1, 1);
    ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)done);
    REQUIRE(ID3D11Device_GetDeviceRemovedReason(dev) == S_OK);
    // Map triggers submission. It must not expose the previous staging data.
    D3D11_MAPPED_SUBRESOURCE rejected = {(void *)(uintptr_t)1, 0, 0};
    REQUIRE(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0,
                                    &rejected) == DXGI_ERROR_DEVICE_REMOVED);
    REQUIRE(!rejected.pData);
    ID3D11DeviceContext_Flush(ctx);
    REQUIRE(ID3D11Device_GetDeviceRemovedReason(dev) == DXGI_ERROR_INVALID_CALL);
    REQUIRE(ID3D11DeviceContext_GetData(ctx, (ID3D11Asynchronous *)done, NULL, 0,
                                       D3D11_ASYNC_GETDATA_DONOTFLUSH) == DXGI_ERROR_DEVICE_REMOVED);
    REQUIRE(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0,
                                    &rejected) == DXGI_ERROR_DEVICE_REMOVED);
    ID3D11Query_Release(done);
    ID3D11ShaderResourceView_Release(wrong_srv);
    ID3D11Buffer_Release(wrong_buffer);
    puts("D3D11_SPARSE: rejected structured t3 at submit, no stale readback or query");
#endif
    ID3D11DeviceContext_ClearState(ctx);
    for (unsigned b = 0; b < 2; ++b) {
        ID3D11ShaderResourceView_Release(srv[b]);
        ID3D11UnorderedAccessView_Release(uav[b]);
        ID3D11Buffer_Release(buffers[b]);
        ID3D11Buffer_Release(cb[b]);
    }
    ID3D11Buffer_Release(staging);
    ID3D11Buffer_Release(arg_buf);
    ID3D11ComputeShader_Release(cs);
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(dev);
    puts("D3D11_SPARSE: b2 t3 u1, two dispatches, 64 results and 16 guards verified");
    return 0;
}
