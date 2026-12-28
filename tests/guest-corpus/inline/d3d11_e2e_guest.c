
#define COBJMACROS
#define CINTERFACE
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <d3d11shader.h>
#include <d3d11_1.h>
#include <dxgi.h>
#include <dxgi1_2.h>
#include <dxgi1_3.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

/* Explicit IIDs so linking never depends on missing mingw GUID symbols. */
static const GUID MY_IID_ID3D11Device =
    {0xdb6f6ddb, 0xac77, 0x4e88, {0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb, 0xf1, 0x40}};
static const GUID MY_IID_ID3D11Device1 =
    {0xa04bfb29, 0x08ef, 0x43d6, {0xa4, 0x9c, 0xa9, 0xbd, 0xbd, 0xcb, 0xe6, 0x86}};
static const GUID MY_IID_ID3D11Texture2D =
    {0x6f15aaf2, 0xd208, 0x4e89, {0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c}};
static const GUID MY_IID_IDXGIDevice1 =
    {0x77db970f, 0x6276, 0x48ba, {0xba, 0x28, 0x07, 0x01, 0x43, 0xb4, 0x39, 0x2c}};
static const GUID MY_IID_IDXGIDevice3 =
    {0x6007896c, 0x3244, 0x4afd, {0xbf, 0x18, 0xa6, 0xd3, 0xbe, 0xda, 0x50, 0x23}};
static const GUID MY_IID_IDXGIFactory2 =
    {0x50c83a1c, 0xe072, 0x4c48, {0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0}};
static const GUID MY_IID_IDXGISurface2 =
    {0xaba496dd, 0xb617, 0x4cb8, {0xa8, 0x66, 0xbc, 0x44, 0xd7, 0xeb, 0x1f, 0xa2}};

/* Valid signed SM 5.0 DXBC containers (matching crates/win32-rt/src/d3d11/mod.rs):
 * 1) vs_5_0: passthrough POSITION (v0.xyzw) -> SV_Position (o0.xyzw)
 * 2) ps_5_0: outputs cb0[0].xyzw -> SV_Target0
 * 3) cs_5_0: [numthreads(64,1,1)] writes u0[vThreadID.x] = cb0[0].xyzw
 */
static const uint8_t kVsPassthroughDxbc[216] = {
    0x44, 0x58, 0x42, 0x43, 0x9d, 0x3b, 0x28, 0xb4, 0xb7, 0xe9, 0x69, 0xf4,
    0x0e, 0x49, 0x0a, 0xe5, 0xae, 0x5e, 0xa2, 0x25, 0x01, 0x00, 0x00, 0x00,
    0xd8, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00,
    0x60, 0x00, 0x00, 0x00, 0x94, 0x00, 0x00, 0x00, 0x49, 0x53, 0x47, 0x4e,
    0x2c, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00,
    0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x0f, 0x00, 0x00,
    0x50, 0x4f, 0x53, 0x49, 0x54, 0x49, 0x4f, 0x4e, 0x00, 0x00, 0x00, 0x00,
    0x4f, 0x53, 0x47, 0x4e, 0x2c, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x08, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x0f, 0x00, 0x00, 0x00, 0x53, 0x56, 0x5f, 0x50, 0x6f, 0x73, 0x69, 0x74,
    0x69, 0x6f, 0x6e, 0x00, 0x53, 0x48, 0x45, 0x58, 0x3c, 0x00, 0x00, 0x00,
    0x50, 0x00, 0x01, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x5f, 0x00, 0x00, 0x03,
    0xf2, 0x10, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x67, 0x00, 0x00, 0x04,
    0xf2, 0x20, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x36, 0x00, 0x00, 0x05, 0xf2, 0x20, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x46, 0x1e, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3e, 0x00, 0x00, 0x01,
};

static const uint8_t kPsCb0ColorDxbc[188] = {
    0x44, 0x58, 0x42, 0x43, 0xf4, 0x68, 0x60, 0xac, 0x53, 0x58, 0x0a, 0x02,
    0xf3, 0x2f, 0xb6, 0x13, 0xd5, 0x77, 0x32, 0x24, 0x01, 0x00, 0x00, 0x00,
    0xbc, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00,
    0x3c, 0x00, 0x00, 0x00, 0x70, 0x00, 0x00, 0x00, 0x49, 0x53, 0x47, 0x4e,
    0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00,
    0x4f, 0x53, 0x47, 0x4e, 0x2c, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x08, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x0f, 0x00, 0x00, 0x00, 0x53, 0x56, 0x5f, 0x54, 0x61, 0x72, 0x67, 0x65,
    0x74, 0x00, 0x00, 0x00, 0x53, 0x48, 0x45, 0x58, 0x44, 0x00, 0x00, 0x00,
    0x50, 0x00, 0x00, 0x00, 0x11, 0x00, 0x00, 0x00, 0x6a, 0x08, 0x00, 0x01,
    0x59, 0x00, 0x00, 0x04, 0x46, 0x8e, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x65, 0x00, 0x00, 0x03, 0xf2, 0x20, 0x10, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x36, 0x00, 0x00, 0x06, 0xf2, 0x20, 0x10, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x46, 0x8e, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x3e, 0x00, 0x00, 0x01,
};

static const uint8_t kCsWriteCb0Dxbc[184] = {
    0x44, 0x58, 0x42, 0x43, 0x3d, 0xf7, 0x0a, 0x03, 0xa5, 0xda, 0x5c, 0xa0,
    0x07, 0x84, 0xc9, 0x7e, 0x27, 0x46, 0xe9, 0x80, 0x01, 0x00, 0x00, 0x00,
    0xb8, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00,
    0x3c, 0x00, 0x00, 0x00, 0x4c, 0x00, 0x00, 0x00, 0x49, 0x53, 0x47, 0x4e,
    0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00,
    0x4f, 0x53, 0x47, 0x4e, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x08, 0x00, 0x00, 0x00, 0x53, 0x48, 0x45, 0x58, 0x64, 0x00, 0x00, 0x00,
    0x50, 0x00, 0x05, 0x00, 0x19, 0x00, 0x00, 0x00, 0x6a, 0x08, 0x00, 0x01,
    0x59, 0x00, 0x00, 0x04, 0x46, 0x8e, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x9c, 0x08, 0x00, 0x04, 0x00, 0xe0, 0x11, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x55, 0x55, 0x00, 0x00, 0x5f, 0x00, 0x00, 0x02,
    0x12, 0x00, 0x02, 0x00, 0x9b, 0x00, 0x00, 0x04, 0x40, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xa4, 0x00, 0x00, 0x07,
    0xf2, 0xe0, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x02, 0x00,
    0x46, 0x8e, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x3e, 0x00, 0x00, 0x01,
};

#define CHECK_HR(hr, msg) do { \
    HRESULT _h = (hr); \
    if (FAILED(_h)) { \
        fprintf(stderr, "FAIL: %s (hr=0x%08lx)\n", (msg), (unsigned long)_h); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

#define CHECK_COND(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s\n", (msg)); \
        fflush(stderr); \
        ExitProcess(2); \
    } \
} while (0)

/* Query the guest ABI on the original containers, including stripped shaders
 * with no RDEF. The renderer may use a different internal representation. */
static void check_reflection(void) {
    const GUID iid = {0x8d536ca1, 0x0cca, 0x4956, {0xa8, 0x37, 0x78, 0x69, 0x63, 0x75, 0x55, 0x84}};
    typedef HRESULT (WINAPI *Reflect)(const void *, SIZE_T, REFIID, void **);
    HMODULE dll = LoadLibraryW(L"d3dcompiler_47.dll");
    CHECK_COND(dll != NULL, "load d3dcompiler_47");
    Reflect reflect = (Reflect)GetProcAddress(dll, "D3DReflect");
    CHECK_COND(reflect != NULL, "resolve D3DReflect");
    struct ID3D11ShaderReflection *r = NULL;
    D3D11_SIGNATURE_PARAMETER_DESC param = {0};
    CHECK_HR(reflect(kVsPassthroughDxbc, sizeof(kVsPassthroughDxbc), &iid, (void **)&r), "reflect VS");
    CHECK_HR(r->lpVtbl->GetInputParameterDesc(r, 0, &param), "VS input");
    CHECK_COND(!strcmp(param.SemanticName, "POSITION") && param.SemanticIndex == 0 && param.Register == 0
               && param.ComponentType == D3D_REGISTER_COMPONENT_FLOAT32 && param.Mask == 15
               && param.ReadWriteMask == 15, "original VS input signature");
    CHECK_HR(r->lpVtbl->GetOutputParameterDesc(r, 0, &param), "VS output");
    CHECK_COND(param.SystemValueType == D3D_NAME_POSITION && param.Register == 0 && param.Mask == 15,
               "original VS output signature");
    r->lpVtbl->Release(r);
    CHECK_HR(reflect(kCsWriteCb0Dxbc, sizeof(kCsWriteCb0Dxbc), &iid, (void **)&r), "reflect CS");
    UINT x = 0, y = 0, z = 0;
    CHECK_COND(r->lpVtbl->GetThreadGroupSize(r, &x, &y, &z) == 64 && x == 64 && y == 1 && z == 1,
               "original CS thread group");
    r->lpVtbl->Release(r);
    FreeLibrary(dll);
    puts("D3D11_E2E: original signatures and thread group verified");
}

static int near_u8(uint8_t got, uint8_t expect, int tol) {
    int d = (int)got - (int)expect;
    if (d < 0) d = -d;
    return d <= tol;
}

static LRESULT CALLBACK wnd_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    if (msg == WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wparam, lparam);
}

static void pump_messages(void) {
    MSG msg;
    while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

static void read_pixel(const D3D11_MAPPED_SUBRESOURCE *mapped, UINT x, UINT y,
                       uint8_t *r, uint8_t *g, uint8_t *b, uint8_t *a) {
    const uint8_t *row = (const uint8_t *)mapped->pData + (size_t)y * mapped->RowPitch;
    const uint8_t *px = row + (size_t)x * 4;
    *r = px[0];
    *g = px[1];
    *b = px[2];
    *a = px[3];
}

static void create_depth_and_staging(
    ID3D11Device *dev,
    UINT w,
    UINT h,
    ID3D11Texture2D **out_ds_tex,
    ID3D11DepthStencilView **out_dsv,
    ID3D11Texture2D **out_staging
) {
    D3D11_TEXTURE2D_DESC ds_desc;
    memset(&ds_desc, 0, sizeof(ds_desc));
    ds_desc.Width = w;
    ds_desc.Height = h;
    ds_desc.MipLevels = 1;
    ds_desc.ArraySize = 1;
    ds_desc.Format = DXGI_FORMAT_D32_FLOAT;
    ds_desc.SampleDesc.Count = 1;
    ds_desc.SampleDesc.Quality = 0;
    ds_desc.Usage = D3D11_USAGE_DEFAULT;
    ds_desc.BindFlags = D3D11_BIND_DEPTH_STENCIL;
    CHECK_HR(ID3D11Device_CreateTexture2D(dev, &ds_desc, NULL, out_ds_tex), "CreateTexture2D(depth)");
    CHECK_HR(ID3D11Device_CreateDepthStencilView(dev, (ID3D11Resource *)*out_ds_tex, NULL, out_dsv),
             "CreateDepthStencilView");

    D3D11_TEXTURE2D_DESC stg_desc;
    memset(&stg_desc, 0, sizeof(stg_desc));
    stg_desc.Width = w;
    stg_desc.Height = h;
    stg_desc.MipLevels = 1;
    stg_desc.ArraySize = 1;
    stg_desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    stg_desc.SampleDesc.Count = 1;
    stg_desc.SampleDesc.Quality = 0;
    stg_desc.Usage = D3D11_USAGE_STAGING;
    stg_desc.BindFlags = 0;
    stg_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    CHECK_HR(ID3D11Device_CreateTexture2D(dev, &stg_desc, NULL, out_staging), "CreateTexture2D(staging)");
}

int main(void) {
    check_reflection();
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = wnd_proc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"PortRunnerD3D11E2EClass";
    ATOM cls = RegisterClassExW(&wc);
    CHECK_COND(cls != 0, "RegisterClassExW");

    RECT rc = {0, 0, 256, 256};
    DWORD style = WS_OVERLAPPEDWINDOW;
    AdjustWindowRectEx(&rc, style, FALSE, 0);
    HWND hwnd = CreateWindowExW(
        0,
        wc.lpszClassName,
        L"D3D11 E2E Test",
        style,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        rc.right - rc.left,
        rc.bottom - rc.top,
        NULL,
        NULL,
        hinst,
        NULL
    );
    CHECK_COND(hwnd != NULL, "CreateWindowExW");
    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);
    pump_messages();
    printf("D3D11_E2E: window created hwnd=%p\n", (void *)hwnd);
    fflush(stdout);

    /* 1. D3D11CreateDeviceAndSwapChain */
    DXGI_SWAP_CHAIN_DESC scd;
    memset(&scd, 0, sizeof(scd));
    scd.BufferDesc.Width = 256;
    scd.BufferDesc.Height = 256;
    scd.BufferDesc.RefreshRate.Numerator = 60;
    scd.BufferDesc.RefreshRate.Denominator = 1;
    scd.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    scd.SampleDesc.Count = 1;
    scd.SampleDesc.Quality = 0;
    scd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    scd.BufferCount = 2;
    scd.OutputWindow = hwnd;
    scd.Windowed = TRUE;
    scd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    scd.Flags = 0;

    IDXGISwapChain *sc = NULL;
    ID3D11Device *dev = NULL;
    ID3D11DeviceContext *ctx = NULL;
    D3D_FEATURE_LEVEL fl = 0;
    CHECK_HR(
        D3D11CreateDeviceAndSwapChain(
            NULL,
            D3D_DRIVER_TYPE_HARDWARE,
            NULL,
            0,
            NULL,
            0,
            D3D11_SDK_VERSION,
            &scd,
            &sc,
            &dev,
            &fl,
            &ctx
        ),
        "D3D11CreateDeviceAndSwapChain"
    );
    CHECK_COND(sc && dev && ctx, "device/swapchain/context non-null");
    CHECK_COND(fl >= D3D_FEATURE_LEVEL_11_0, "feature level >= 11_0");
    CHECK_COND(ID3D11Device_GetFeatureLevel(dev) == fl, "GetFeatureLevel matches");
    printf("D3D11_E2E: device+swapchain created FL=0x%x\n", (unsigned)fl);
    fflush(stdout);

    /* 2. QueryInterface chain: ID3D11Device1, IDXGIDevice1/3, IDXGIAdapter, IDXGIFactory2 */
    ID3D11Device1 *dev1 = NULL;
    CHECK_HR(ID3D11Device_QueryInterface(dev, &MY_IID_ID3D11Device1, (void **)&dev1), "QI ID3D11Device1");
    ID3D11DeviceContext1 *ctx1 = NULL;
    ID3D11Device1_GetImmediateContext1(dev1, &ctx1);
    CHECK_COND(ctx1 != NULL, "GetImmediateContext1");
    ID3D11DeviceContext1_Release(ctx1);
    ID3D11Device1_Release(dev1);

    IDXGIDevice1 *dxgi_dev = NULL;
    CHECK_HR(ID3D11Device_QueryInterface(dev, &MY_IID_IDXGIDevice1, (void **)&dxgi_dev), "QI IDXGIDevice1");
    CHECK_HR(IDXGIDevice1_SetMaximumFrameLatency(dxgi_dev, 2), "SetMaximumFrameLatency");
    UINT got_lat = 0;
    CHECK_HR(IDXGIDevice1_GetMaximumFrameLatency(dxgi_dev, &got_lat), "GetMaximumFrameLatency");
    CHECK_COND(got_lat == 2, "GetMaximumFrameLatency == 2");

    IDXGIDevice3 *dxgi_dev3 = NULL;
    CHECK_HR(ID3D11Device_QueryInterface(dev, &MY_IID_IDXGIDevice3, (void **)&dxgi_dev3), "QI IDXGIDevice3");
    CHECK_HR(IDXGIDevice3_OfferResources(dxgi_dev3, 0, NULL, DXGI_OFFER_RESOURCE_PRIORITY_NORMAL), "OfferResources");
    BOOL discarded = TRUE;
    CHECK_HR(IDXGIDevice3_ReclaimResources(dxgi_dev3, 1, NULL, &discarded), "ReclaimResources");
    CHECK_COND(discarded == FALSE, "ReclaimResources discarded == FALSE");
    HANDLE gpu_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK_COND(gpu_ev != NULL, "CreateEventW");
    CHECK_HR(IDXGIDevice3_EnqueueSetEvent(dxgi_dev3, gpu_ev), "EnqueueSetEvent");
    CHECK_COND(WaitForSingleObject(gpu_ev, 5000) == WAIT_OBJECT_0, "EnqueueSetEvent signaled");
    CloseHandle(gpu_ev);
    IDXGIDevice3_Trim(dxgi_dev3);
    IDXGIDevice3_Release(dxgi_dev3);

    ID3D11Device *dev_roundtrip = NULL;
    CHECK_HR(IDXGIDevice1_QueryInterface(dxgi_dev, &MY_IID_ID3D11Device, (void **)&dev_roundtrip),
             "IDXGIDevice1 QI back to ID3D11Device");
    CHECK_COND(dev_roundtrip == dev, "COM identity preserved across IDXGIDevice1 -> ID3D11Device");
    ID3D11Device_Release(dev_roundtrip);

    IDXGIAdapter *adapter = NULL;
    CHECK_HR(IDXGIDevice1_GetAdapter(dxgi_dev, &adapter), "IDXGIDevice1::GetAdapter");
    DXGI_ADAPTER_DESC adp_desc;
    memset(&adp_desc, 0, sizeof(adp_desc));
    CHECK_HR(IDXGIAdapter_GetDesc(adapter, &adp_desc), "IDXGIAdapter::GetDesc");
    CHECK_COND(adp_desc.VendorId != 0, "IDXGIAdapter VendorId != 0");

    IDXGIFactory2 *factory2 = NULL;
    CHECK_HR(IDXGIAdapter_GetParent(adapter, &MY_IID_IDXGIFactory2, (void **)&factory2),
             "IDXGIAdapter::GetParent(IDXGIFactory2)");
    CHECK_COND(IDXGIFactory2_IsCurrent(factory2) == TRUE, "IDXGIFactory2::IsCurrent");
    IDXGIFactory2_Release(factory2);
    IDXGIAdapter_Release(adapter);
    IDXGIDevice1_Release(dxgi_dev);
    printf("D3D11_E2E: QI chain verified (VendorId=0x%04x)\n", adp_desc.VendorId);
    fflush(stdout);

    /* 3. Backbuffer + IDXGISurface2 check + RTV + DSV + Staging at 256x256 */
    ID3D11Texture2D *backbuf = NULL;
    CHECK_HR(IDXGISwapChain_GetBuffer(sc, 0, &MY_IID_ID3D11Texture2D, (void **)&backbuf), "GetBuffer(0)");
    D3D11_TEXTURE2D_DESC bb_desc;
    ID3D11Texture2D_GetDesc(backbuf, &bb_desc);
    CHECK_COND(bb_desc.Width == 256 && bb_desc.Height == 256 && bb_desc.Format == DXGI_FORMAT_R8G8B8A8_UNORM,
               "backbuffer 256x256 RGBA8");

    IDXGISurface2 *surf2 = NULL;
    CHECK_HR(ID3D11Texture2D_QueryInterface(backbuf, &MY_IID_IDXGISurface2, (void **)&surf2), "QI IDXGISurface2");
    DXGI_SURFACE_DESC sdesc;
    memset(&sdesc, 0, sizeof(sdesc));
    CHECK_HR(IDXGISurface2_GetDesc(surf2, &sdesc), "IDXGISurface2::GetDesc");
    CHECK_COND(sdesc.Width == 256 && sdesc.Height == 256 && sdesc.Format == DXGI_FORMAT_R8G8B8A8_UNORM,
               "IDXGISurface2 desc 256x256 RGBA8");
    ID3D11Texture2D *surf_parent = NULL;
    UINT surf_sub = 99;
    CHECK_HR(IDXGISurface2_GetResource(surf2, &MY_IID_ID3D11Texture2D, (void **)&surf_parent, &surf_sub),
             "IDXGISurface2::GetResource");
    CHECK_COND(surf_parent == backbuf && surf_sub == 0, "IDXGISurface2::GetResource identity");
    ID3D11Texture2D_Release(surf_parent);
    IDXGISurface2_Release(surf2);

    ID3D11RenderTargetView *rtv = NULL;
    CHECK_HR(ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)backbuf, NULL, &rtv),
             "CreateRenderTargetView");

    ID3D11Texture2D *ds_tex = NULL;
    ID3D11DepthStencilView *dsv = NULL;
    ID3D11Texture2D *staging = NULL;
    create_depth_and_staging(dev, 256, 256, &ds_tex, &dsv, &staging);

    /* 4. Pipeline state objects & shaders */
    D3D11_DEPTH_STENCIL_DESC dss_desc;
    memset(&dss_desc, 0, sizeof(dss_desc));
    dss_desc.DepthEnable = TRUE;
    dss_desc.DepthWriteMask = D3D11_DEPTH_WRITE_MASK_ALL;
    dss_desc.DepthFunc = D3D11_COMPARISON_LESS;
    dss_desc.StencilEnable = FALSE;
    dss_desc.StencilReadMask = 0xFF;
    dss_desc.StencilWriteMask = 0xFF;
    ID3D11DepthStencilState *dss = NULL;
    CHECK_HR(ID3D11Device_CreateDepthStencilState(dev, &dss_desc, &dss), "CreateDepthStencilState");

    D3D11_RASTERIZER_DESC rs_desc;
    memset(&rs_desc, 0, sizeof(rs_desc));
    rs_desc.FillMode = D3D11_FILL_SOLID;
    rs_desc.CullMode = D3D11_CULL_NONE;
    rs_desc.DepthClipEnable = TRUE;
    ID3D11RasterizerState *rs = NULL;
    CHECK_HR(ID3D11Device_CreateRasterizerState(dev, &rs_desc, &rs), "CreateRasterizerState");

    D3D11_BLEND_DESC bs_desc;
    memset(&bs_desc, 0, sizeof(bs_desc));
    bs_desc.RenderTarget[0].BlendEnable = FALSE;
    bs_desc.RenderTarget[0].SrcBlend = D3D11_BLEND_ONE;
    bs_desc.RenderTarget[0].DestBlend = D3D11_BLEND_ZERO;
    bs_desc.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
    bs_desc.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
    bs_desc.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_ZERO;
    bs_desc.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    bs_desc.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL;
    ID3D11BlendState *bs = NULL;
    CHECK_HR(ID3D11Device_CreateBlendState(dev, &bs_desc, &bs), "CreateBlendState");

    ID3D11VertexShader *vs = NULL;
    ID3D11PixelShader *ps = NULL;
    CHECK_HR(ID3D11Device_CreateVertexShader(dev, kVsPassthroughDxbc, sizeof(kVsPassthroughDxbc), NULL, &vs),
             "CreateVertexShader");
    CHECK_HR(ID3D11Device_CreatePixelShader(dev, kPsCb0ColorDxbc, sizeof(kPsCb0ColorDxbc), NULL, &ps),
             "CreatePixelShader");

    D3D11_INPUT_ELEMENT_DESC ied;
    memset(&ied, 0, sizeof(ied));
    ied.SemanticName = "POSITION";
    ied.SemanticIndex = 0;
    ied.Format = DXGI_FORMAT_R32G32B32A32_FLOAT;
    ied.InputSlot = 0;
    ied.AlignedByteOffset = 0;
    ied.InputSlotClass = D3D11_INPUT_PER_VERTEX_DATA;
    ied.InstanceDataStepRate = 0;
    ID3D11InputLayout *il = NULL;
    CHECK_HR(ID3D11Device_CreateInputLayout(dev, &ied, 1, kVsPassthroughDxbc, sizeof(kVsPassthroughDxbc), &il),
             "CreateInputLayout");

    /* Dynamic vertex buffer (Map WRITE_DISCARD + Unmap):
     * Vertices 0..5: center quad [-0.5..0.5]^2 at z = 0.25 (near)
     * Vertices 6..11: center quad [-0.5..0.5]^2 at z = 0.75 (far, must fail LESS depth test)
     */
    static const float kVerts[12][4] = {
        {-0.5f, -0.5f, 0.25f, 1.0f}, {-0.5f,  0.5f, 0.25f, 1.0f}, { 0.5f,  0.5f, 0.25f, 1.0f},
        {-0.5f, -0.5f, 0.25f, 1.0f}, { 0.5f,  0.5f, 0.25f, 1.0f}, { 0.5f, -0.5f, 0.25f, 1.0f},
        {-0.5f, -0.5f, 0.75f, 1.0f}, {-0.5f,  0.5f, 0.75f, 1.0f}, { 0.5f,  0.5f, 0.75f, 1.0f},
        {-0.5f, -0.5f, 0.75f, 1.0f}, { 0.5f,  0.5f, 0.75f, 1.0f}, { 0.5f, -0.5f, 0.75f, 1.0f},
    };
    D3D11_BUFFER_DESC vb_desc;
    memset(&vb_desc, 0, sizeof(vb_desc));
    vb_desc.ByteWidth = sizeof(kVerts);
    vb_desc.Usage = D3D11_USAGE_DYNAMIC;
    vb_desc.BindFlags = D3D11_BIND_VERTEX_BUFFER;
    vb_desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    ID3D11Buffer *vb = NULL;
    CHECK_HR(ID3D11Device_CreateBuffer(dev, &vb_desc, NULL, &vb), "CreateBuffer(dynamic VB)");

    D3D11_MAPPED_SUBRESOURCE vb_map;
    memset(&vb_map, 0, sizeof(vb_map));
    CHECK_HR(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)vb, 0, D3D11_MAP_WRITE_DISCARD, 0, &vb_map),
             "Map(VB WRITE_DISCARD)");
    CHECK_COND(vb_map.pData != NULL, "VB mapped ptr non-null");
    memcpy(vb_map.pData, kVerts, sizeof(kVerts));
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)vb, 0);

    D3D11_BUFFER_DESC cb_desc;
    memset(&cb_desc, 0, sizeof(cb_desc));
    cb_desc.ByteWidth = 16;
    cb_desc.Usage = D3D11_USAGE_DEFAULT;
    cb_desc.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    ID3D11Buffer *cb = NULL;
    CHECK_HR(ID3D11Device_CreateBuffer(dev, &cb_desc, NULL, &cb), "CreateBuffer(CB)");

    /* 5. Render 3 frames at 256x256 (verifying BOTH odd and even rotated backbuffers) */
    const float clear_blue[4] = {0.0f, 0.25f, 1.0f, 1.0f};
    const float color_green[4] = {0.0f, 1.0f, 0.0f, 1.0f};
    const float color_red[4] = {1.0f, 0.0f, 0.0f, 1.0f};
    const float blend_factor[4] = {1.0f, 1.0f, 1.0f, 1.0f};
    UINT stride = 16, offset = 0;

    for (int frame = 0; frame < 3; ++frame) {
        pump_messages();
        ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, clear_blue);
        ID3D11DeviceContext_ClearDepthStencilView(ctx, dsv, D3D11_CLEAR_DEPTH, 1.0f, 0);
        ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, dsv);
        ID3D11DeviceContext_OMSetDepthStencilState(ctx, dss, 0);
        ID3D11DeviceContext_OMSetBlendState(ctx, bs, blend_factor, 0xFFFFFFFF);
        ID3D11DeviceContext_RSSetState(ctx, rs);
        D3D11_VIEWPORT vp = {0.0f, 0.0f, 256.0f, 256.0f, 0.0f, 1.0f};
        ID3D11DeviceContext_RSSetViewports(ctx, 1, &vp);
        ID3D11DeviceContext_IASetInputLayout(ctx, il);
        ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 1, &vb, &stride, &offset);
        ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ID3D11DeviceContext_VSSetShader(ctx, vs, NULL, 0);
        ID3D11DeviceContext_PSSetShader(ctx, ps, NULL, 0);
        ID3D11DeviceContext_PSSetConstantBuffers(ctx, 0, 1, &cb);

        /* Near quad (z=0.25) in green (also tests UpdateSubresource with 0,0 pitches) */
        ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)cb, 0, NULL, color_green, 0, 0);
        ID3D11DeviceContext_Draw(ctx, 6, 0);

        /* Far quad (z=0.75) in red -> rejected by LESS depth test */
        ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)cb, 0, NULL, color_red, 0, 0);
        ID3D11DeviceContext_Draw(ctx, 6, 6);

        if (frame == 1 || frame == 2) {
            ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)staging, (ID3D11Resource *)backbuf);
            D3D11_MAPPED_SUBRESOURCE rb_map;
            memset(&rb_map, 0, sizeof(rb_map));
            CHECK_HR(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &rb_map),
                     "Map(staging256 READ)");
            CHECK_COND(rb_map.RowPitch >= 256 * 4, "staging256 RowPitch >= 1024");
            uint8_t br, bg, bb, ba, cr, cg, cb_px, ca;
            read_pixel(&rb_map, 8, 8, &br, &bg, &bb, &ba);
            read_pixel(&rb_map, 128, 128, &cr, &cg, &cb_px, &ca);
            ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)staging, 0);

            printf("D3D11_E2E: 256x256 frame%d corner=(%u,%u,%u,%u) center=(%u,%u,%u,%u)\n",
                   frame, br, bg, bb, ba, cr, cg, cb_px, ca);
            fflush(stdout);
            CHECK_COND(br == 0 && near_u8(bg, 64, 1) && bb == 255 && ba == 255,
                       "256x256 corner pixel == clear blue");
            CHECK_COND(cr == 0 && cg == 255 && cb_px == 0 && ca == 255,
                       "256x256 center pixel == near green (depth test rejected far red)");
        }

        /* Exercise both sync=0 async present and sync=1 vsync present */
        UINT sync_interval = (frame == 2) ? 1 : 0;
        HRESULT phr = IDXGISwapChain_Present(sc, sync_interval, 0);
        CHECK_COND(phr == S_OK || phr == DXGI_STATUS_OCCLUDED, "Present(256x256)");
    }

    /* 6. Window resize + ResizeBuffers to 320x200 */
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 0, NULL, NULL);
    ID3D11RenderTargetView_Release(rtv); rtv = NULL;
    ID3D11DepthStencilView_Release(dsv); dsv = NULL;
    ID3D11Texture2D_Release(ds_tex); ds_tex = NULL;
    ID3D11Texture2D_Release(staging); staging = NULL;
    ID3D11Texture2D_Release(backbuf); backbuf = NULL;
    ID3D11DeviceContext_Flush(ctx);

    RECT rc2 = {0, 0, 320, 200};
    AdjustWindowRectEx(&rc2, style, FALSE, 0);
    SetWindowPos(hwnd, NULL, 0, 0, rc2.right - rc2.left, rc2.bottom - rc2.top,
                 SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    pump_messages();

    CHECK_HR(IDXGISwapChain_ResizeBuffers(sc, 0, 320, 200, DXGI_FORMAT_UNKNOWN, 0),
             "ResizeBuffers(0, 320, 200, UNKNOWN, 0)");

    DXGI_SWAP_CHAIN_DESC scd_after;
    memset(&scd_after, 0, sizeof(scd_after));
    CHECK_HR(IDXGISwapChain_GetDesc(sc, &scd_after), "GetDesc after ResizeBuffers");
    CHECK_COND(scd_after.BufferDesc.Width == 320 && scd_after.BufferDesc.Height == 200
                   && scd_after.BufferDesc.Format == DXGI_FORMAT_R8G8B8A8_UNORM,
               "SwapChain GetDesc reports 320x200 RGBA8");

    CHECK_HR(IDXGISwapChain_GetBuffer(sc, 0, &MY_IID_ID3D11Texture2D, (void **)&backbuf),
             "GetBuffer(0) after ResizeBuffers");
    ID3D11Texture2D_GetDesc(backbuf, &bb_desc);
    CHECK_COND(bb_desc.Width == 320 && bb_desc.Height == 200 && bb_desc.Format == DXGI_FORMAT_R8G8B8A8_UNORM,
               "resized backbuffer GetDesc reports 320x200 RGBA8");

    CHECK_HR(ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)backbuf, NULL, &rtv),
             "CreateRenderTargetView(320x200)");
    create_depth_and_staging(dev, 320, 200, &ds_tex, &dsv, &staging);

    const float clear_purple[4] = {0.5f, 0.0f, 0.5f, 1.0f};
    const float color_yellow[4] = {1.0f, 1.0f, 0.0f, 1.0f};
    /* The SHDR vertex shader halves the width via VS b0. PS b0 holds color.
     * If either stage resolves the other table, the pixel checks below fail. */
    const float scale[4] = {0.5f, 1.0f, 1.0f, 1.0f};
    D3D11_SUBRESOURCE_DATA scale_init = {scale, 16, 16};
    ID3D11Buffer *scale_cb = NULL;
    ID3D11VertexShader *scale_vs = NULL;
    CHECK_HR(ID3D11Device_CreateBuffer(dev, &cb_desc, &scale_init, &scale_cb), "CreateBuffer(VS b0)");
    CHECK_HR(ID3D11Device_CreateVertexShader(dev, kVsScale, sizeof(kVsScale), NULL, &scale_vs),
             "CreateVertexShader(SHDR)");

    for (int frame = 0; frame < 3; ++frame) {
        pump_messages();
        ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, clear_purple);
        /* Clear depth to 0.5f to also verify non-1.0 float depth clear over Win64 ABI */
        ID3D11DeviceContext_ClearDepthStencilView(ctx, dsv, D3D11_CLEAR_DEPTH, 0.5f, 0);
        ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, dsv);
        ID3D11DeviceContext_OMSetDepthStencilState(ctx, dss, 0);
        ID3D11DeviceContext_OMSetBlendState(ctx, bs, blend_factor, 0xFFFFFFFF);
        ID3D11DeviceContext_RSSetState(ctx, rs);
        D3D11_VIEWPORT vp = {0.0f, 0.0f, 320.0f, 200.0f, 0.0f, 1.0f};
        ID3D11DeviceContext_RSSetViewports(ctx, 1, &vp);
        ID3D11DeviceContext_IASetInputLayout(ctx, il);
        ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 1, &vb, &stride, &offset);
        ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ID3D11DeviceContext_VSSetShader(ctx, scale_vs, NULL, 0);
        ID3D11DeviceContext_VSSetConstantBuffers(ctx, 0, 1, &scale_cb);
        ID3D11DeviceContext_PSSetShader(ctx, ps, NULL, 0);
        ID3D11DeviceContext_PSSetConstantBuffers(ctx, 0, 1, &cb);

        /* Near quad (z=0.25 < 0.5) passes -> yellow */
        ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)cb, 0, NULL, color_yellow, 0, 0);
        ID3D11DeviceContext_Draw(ctx, 6, 0);
        /* Far quad (z=0.75 > 0.25) rejected */
        ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)cb, 0, NULL, color_red, 0, 0);
        ID3D11DeviceContext_Draw(ctx, 6, 6);

        if (frame == 2) {
            ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)staging, (ID3D11Resource *)backbuf);
            D3D11_MAPPED_SUBRESOURCE rb_map;
            memset(&rb_map, 0, sizeof(rb_map));
            CHECK_HR(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &rb_map),
                     "Map(staging320 READ)");
            CHECK_COND(rb_map.RowPitch >= 320 * 4, "staging320 RowPitch >= 1280");
            uint8_t br, bg, bb, ba, cr, cg, cb_px, ca, fr, fg, fb, fa;
            read_pixel(&rb_map, 8, 8, &br, &bg, &bb, &ba);
            read_pixel(&rb_map, 160, 100, &cr, &cg, &cb_px, &ca);
            read_pixel(&rb_map, 310, 190, &fr, &fg, &fb, &fa);
            uint8_t sr, sg, sb, sa;
            read_pixel(&rb_map, 100, 100, &sr, &sg, &sb, &sa);
            ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)staging, 0);

            printf("D3D11_E2E: 320x200 corner=(%u,%u,%u,%u) center=(%u,%u,%u,%u) far=(%u,%u,%u,%u)\n",
                   br, bg, bb, ba, cr, cg, cb_px, ca, fr, fg, fb, fa);
            fflush(stdout);
            CHECK_COND(near_u8(br, 128, 1) && bg == 0 && near_u8(bb, 128, 1) && ba == 255,
                       "320x200 corner pixel == clear purple");
            CHECK_COND(cr == 255 && cg == 255 && cb_px == 0 && ca == 255,
                       "320x200 center pixel == near yellow");
            CHECK_COND(near_u8(fr, 128, 1) && fg == 0 && near_u8(fb, 128, 1) && fa == 255,
                       "320x200 far-right pixel (310,190) == clear purple");
            CHECK_COND(near_u8(sr, 128, 1) && sg == 0 && near_u8(sb, 128, 1) && sa == 255,
                       "VS b0 scaled edge at (100,100) == clear purple");
            puts("D3D11_E2E: separate VS and PS b0 verified");
        }

        HRESULT phr = IDXGISwapChain_Present(sc, 0, 0);
        CHECK_COND(phr == S_OK || phr == DXGI_STATUS_OCCLUDED, "Present(320x200)");
    }

    ID3D11VertexShader_Release(scale_vs);
    ID3D11Buffer_Release(scale_cb);

    /* 6b. Auto-size ResizeBuffers(0, 0, 0, DXGI_FORMAT_UNKNOWN, 0) tracks SetWindowPos client size */
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 0, NULL, NULL);
    ID3D11RenderTargetView_Release(rtv); rtv = NULL;
    ID3D11DepthStencilView_Release(dsv); dsv = NULL;
    ID3D11Texture2D_Release(ds_tex); ds_tex = NULL;
    ID3D11Texture2D_Release(staging); staging = NULL;
    ID3D11Texture2D_Release(backbuf); backbuf = NULL;
    ID3D11DeviceContext_Flush(ctx);

    RECT rc3 = {0, 0, 192, 160};
    AdjustWindowRectEx(&rc3, style, FALSE, 0);
    SetWindowPos(hwnd, NULL, 0, 0, rc3.right - rc3.left, rc3.bottom - rc3.top,
                 SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    pump_messages();

    CHECK_HR(IDXGISwapChain_ResizeBuffers(sc, 0, 0, 0, DXGI_FORMAT_UNKNOWN, 0),
             "ResizeBuffers(0, 0, 0, UNKNOWN, 0)");
    memset(&scd_after, 0, sizeof(scd_after));
    CHECK_HR(IDXGISwapChain_GetDesc(sc, &scd_after), "GetDesc after auto ResizeBuffers");
    CHECK_COND(scd_after.BufferDesc.Width == 192 && scd_after.BufferDesc.Height == 160,
               "auto ResizeBuffers(0, 0, 0) picked up 192x160 HWND client size");
    printf("D3D11_E2E: auto-resize 192x160 verified\n");
    fflush(stdout);

    /* 7. SM 5.0 Compute shader dispatch + staging readback */
    ID3D11ComputeShader *cs = NULL;
    CHECK_HR(ID3D11Device_CreateComputeShader(dev, kCsWriteCb0Dxbc, sizeof(kCsWriteCb0Dxbc), NULL, &cs),
             "CreateComputeShader");

    const float cs_vals[4] = {0.25f, 0.5f, 0.75f, 1.0f};
    D3D11_SUBRESOURCE_DATA cs_cb_init = {cs_vals, 16, 16};
    ID3D11Buffer *cs_cb = NULL;
    CHECK_HR(ID3D11Device_CreateBuffer(dev, &cb_desc, &cs_cb_init, &cs_cb), "CreateBuffer(CS CB)");

    D3D11_BUFFER_DESC uav_buf_desc;
    memset(&uav_buf_desc, 0, sizeof(uav_buf_desc));
    uav_buf_desc.ByteWidth = 64 * 16;
    uav_buf_desc.Usage = D3D11_USAGE_DEFAULT;
    uav_buf_desc.BindFlags = D3D11_BIND_UNORDERED_ACCESS;
    ID3D11Buffer *cs_out = NULL;
    CHECK_HR(ID3D11Device_CreateBuffer(dev, &uav_buf_desc, NULL, &cs_out), "CreateBuffer(CS UAV out)");

    D3D11_BUFFER_DESC rb_buf_desc;
    memset(&rb_buf_desc, 0, sizeof(rb_buf_desc));
    rb_buf_desc.ByteWidth = 64 * 16;
    rb_buf_desc.Usage = D3D11_USAGE_STAGING;
    rb_buf_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    ID3D11Buffer *cs_rb = NULL;
    CHECK_HR(ID3D11Device_CreateBuffer(dev, &rb_buf_desc, NULL, &cs_rb), "CreateBuffer(CS staging)");

    D3D11_UNORDERED_ACCESS_VIEW_DESC uav_desc;
    memset(&uav_desc, 0, sizeof(uav_desc));
    uav_desc.Format = DXGI_FORMAT_R32G32B32A32_FLOAT;
    uav_desc.ViewDimension = D3D11_UAV_DIMENSION_BUFFER;
    uav_desc.Buffer.FirstElement = 0;
    uav_desc.Buffer.NumElements = 64;
    ID3D11UnorderedAccessView *cs_uav = NULL;
    CHECK_HR(ID3D11Device_CreateUnorderedAccessView(dev, (ID3D11Resource *)cs_out, &uav_desc, &cs_uav),
             "CreateUnorderedAccessView");

    ID3D11DeviceContext_CSSetShader(ctx, cs, NULL, 0);
    ID3D11DeviceContext_CSSetConstantBuffers(ctx, 0, 1, &cs_cb);
    ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 0, 1, &cs_uav, NULL);
    ID3D11DeviceContext_Dispatch(ctx, 1, 1, 1);

    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)cs_rb, (ID3D11Resource *)cs_out);
    D3D11_MAPPED_SUBRESOURCE cs_map;
    memset(&cs_map, 0, sizeof(cs_map));
    CHECK_HR(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)cs_rb, 0, D3D11_MAP_READ, 0, &cs_map),
             "Map(CS staging READ)");
    const float *got_f = (const float *)cs_map.pData;
    for (int i = 0; i < 64; ++i) {
        CHECK_COND(got_f[i * 4 + 0] == cs_vals[0]
                       && got_f[i * 4 + 1] == cs_vals[1]
                       && got_f[i * 4 + 2] == cs_vals[2]
                       && got_f[i * 4 + 3] == cs_vals[3],
                   "CS output float4 matches cb0[0]");
    }
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)cs_rb, 0);
    printf("D3D11_E2E: compute dispatch verified (64/64 float4 exact match)\n");
    fflush(stdout);

    /* 8. Clean COM Release() teardown */
    ID3D11DeviceContext_ClearState(ctx);
    ID3D11DeviceContext_Flush(ctx);

    ID3D11UnorderedAccessView_Release(cs_uav);
    ID3D11Buffer_Release(cs_rb);
    ID3D11Buffer_Release(cs_out);
    ID3D11Buffer_Release(cs_cb);
    ID3D11ComputeShader_Release(cs);

    ID3D11Buffer_Release(cb);
    ID3D11Buffer_Release(vb);
    ID3D11InputLayout_Release(il);
    ID3D11PixelShader_Release(ps);
    ID3D11VertexShader_Release(vs);
    ID3D11BlendState_Release(bs);
    ID3D11RasterizerState_Release(rs);
    ID3D11DepthStencilState_Release(dss);

    IDXGISwapChain_Release(sc);
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(dev);

    DestroyWindow(hwnd);
    pump_messages();

    printf("D3D11_E2E: PASS ALL\n");
    fflush(stdout);
    ExitProcess(0);
    return 0;
}
