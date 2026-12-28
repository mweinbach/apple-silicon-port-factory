// Win64 guest test for win32u DX surface GDI bitmap interop syscalls:
//   - NtGdiCreateBitmapFromDxSurface  (win32kfull.sys 26100 x64 RVA 0x3271b0)
//   - NtGdiCreateBitmapFromDxSurface2 (win32kfull.sys 26100 x64 RVA 0x212490)
//   - NtGdiBeginGdiRendering          (win32kfull.sys 26100 x64 RVA 0xa8490)
//   - NtGdiEndGdiRendering            (win32kfull.sys 26100 x64 RVA 0xa8610)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                     0x4000u
#define NT_STATUS_SUCCESS               ((LONG)0x00000000L)
#define DXGI_FORMAT_UNKNOWN             0u
#define DXGI_FORMAT_R16G16B16A16_FLOAT  10u
#define DXGI_FORMAT_R8G8B8A8_UNORM      28u
#define DXGI_FORMAT_B8G8R8A8_UNORM      87u
#define DXGI_FORMAT_B8G8R8X8_UNORM      88u
#define DXGI_FORMAT_B8G8R8A8_TYPELESS   90u
#define DXGI_FORMAT_B8G8R8A8_UNORM_SRGB 91u
#define DXGI_FORMAT_B8G8R8X8_UNORM_SRGB 93u

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var != NULL)

typedef LONG    (WINAPI *KmtFn)(void *);
typedef LONG    (WINAPI *KmtConstFn)(const void *);
typedef LONG    (WINAPI *ShareObjectsFn)(UINT, const UINT *, const void *, UINT, HANDLE *);
typedef HBITMAP (WINAPI *CreateDxBitmapFn)(HDC, UINT, UINT, DWORD, HANDLE);
typedef HBITMAP (WINAPI *CreateDxBitmap2Fn)(HDC, UINT, UINT, DWORD, UINT, BOOL, HANDLE);
typedef BOOL    (WINAPI *BeginGdiRenderingFn)(HBITMAP, BOOL, HANDLE);
typedef BOOL    (WINAPI *EndGdiRenderingFn)(HBITMAP, BOOL, BOOL *, HANDLE);

typedef HDC      (WINAPI *CreateCompatibleDCFn)(HDC);
typedef HBITMAP  (WINAPI *CreateCompatibleBitmapFn)(HDC, int, int);
typedef HDC      (WINAPI *CreateICWFn)(LPCWSTR, LPCWSTR, LPCWSTR, const void *);
typedef HGDIOBJ  (WINAPI *SelectObjectFn)(HDC, HGDIOBJ);
typedef COLORREF (WINAPI *SetPixelFn)(HDC, int, int, COLORREF);
typedef COLORREF (WINAPI *GetPixelFn)(HDC, int, int);
typedef BOOL     (WINAPI *DeleteObjectFn)(HGDIOBJ);
typedef BOOL     (WINAPI *DeleteDCFn)(HDC);
typedef int      (WINAPI *GetSystemMetricsFn)(int);

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT64 filter;
    UINT count;
    AdapterInfo *items;
} EnumAdapters3Desc;

typedef struct {
    LUID luid;
    UINT handle;
} OpenAdapterFromLuidDesc;

typedef struct {
    union {
        UINT adapter;
        void *pointer;
    };
    UINT flags;
    UINT device;
    void *commands;
    UINT size;
    void *allocations;
    UINT count;
    void *patches;
    UINT entries;
} CreateDeviceDesc;

typedef struct {
    UINT64 type;
    UINT64 size;
    UINT64 flags;
} ExistingHeapDesc;

typedef struct {
    UINT hAllocation;
    UINT _pad0;
    void *pSystemMem;
    void *pPrivateDriverData;
    UINT PrivateDriverDataSize;
    UINT VidPnSourceId;
    UINT Flags;
    UINT _pad1;
    UINT64 GpuVirtualAddress;
    UINT Priority;
    UINT _pad2;
    UINT64 Reserved[5];
} AllocInfo2Desc;

typedef struct {
    UINT hDevice;
    UINT hResource;
    UINT hGlobalShare;
    UINT _pad0;
    const void *pPrivateRuntimeData;
    UINT PrivateRuntimeDataSize;
    UINT _pad1;
    const void *pPrivateDriverData;
    UINT PrivateDriverDataSize;
    UINT NumAllocations;
    void *pAllocationInfo2;
    UINT Flags;
    UINT _pad2;
    HANDLE hPrivateRuntimeResourceHandle;
} CreateAllocDesc;

typedef struct {
    UINT hDevice;
    UINT hResource;
    const UINT *phAllocationList;
    UINT AllocationCount;
    UINT Flags;
} DestroyAlloc2Desc;

typedef struct {
    UINT hDevice;
    UINT hResource;
    BYTE IsDwm;
    BYTE _pad0[7];
    HANDLE hProcess;
    BYTE AllowAccess;
    BYTE _pad1[7];
} ConfigSharedDesc;

_Static_assert(sizeof(AdapterInfo) == 20, "AdapterInfo size");
_Static_assert(sizeof(EnumAdapters3Desc) == 24, "EnumAdapters3Desc size");
_Static_assert(sizeof(OpenAdapterFromLuidDesc) == 12, "OpenAdapterFromLuidDesc size");
_Static_assert(sizeof(CreateDeviceDesc) == 64, "CreateDeviceDesc size");
_Static_assert(sizeof(ExistingHeapDesc) == 24, "ExistingHeapDesc size");
_Static_assert(sizeof(AllocInfo2Desc) == 96, "AllocInfo2Desc size");
_Static_assert(offsetof(AllocInfo2Desc, pSystemMem) == 8, "pSystemMem offset");
_Static_assert(offsetof(AllocInfo2Desc, PrivateDriverDataSize) == 24, "PrivateDriverDataSize offset");
_Static_assert(offsetof(AllocInfo2Desc, VidPnSourceId) == 28, "VidPnSourceId offset");
_Static_assert(offsetof(AllocInfo2Desc, Flags) == 32, "Flags offset");
_Static_assert(sizeof(CreateAllocDesc) == 72, "CreateAllocDesc size");
_Static_assert(offsetof(CreateAllocDesc, hGlobalShare) == 8, "hGlobalShare offset");
_Static_assert(offsetof(CreateAllocDesc, pPrivateDriverData) == 32, "pPrivateDriverData offset");
_Static_assert(offsetof(CreateAllocDesc, NumAllocations) == 44, "NumAllocations offset");
_Static_assert(offsetof(CreateAllocDesc, pAllocationInfo2) == 48, "pAllocationInfo2 offset");
_Static_assert(offsetof(CreateAllocDesc, Flags) == 56, "Flags offset");
_Static_assert(sizeof(DestroyAlloc2Desc) == 24, "DestroyAlloc2Desc size");
_Static_assert(sizeof(ConfigSharedDesc) == 32, "ConfigSharedDesc size");
_Static_assert(offsetof(ConfigSharedDesc, hProcess) == 16, "hProcess offset");
_Static_assert(offsetof(ConfigSharedDesc, AllowAccess) == 24, "AllowAccess offset");

static int make_alloc(
    KmtFn create_alloc2,
    UINT device,
    void *mem,
    SIZE_T len,
    BOOL nt,
    BOOL primary,
    const void *priv_data,
    UINT priv_size,
    UINT *out_res,
    UINT *out_global,
    UINT *out_alloc
) {
    ExistingHeapDesc std_desc;
    memset(&std_desc, 0, sizeof(std_desc));
    std_desc.type = 1;
    std_desc.size = (UINT64)len;

    AllocInfo2Desc info;
    memset(&info, 0, sizeof(info));
    info.pSystemMem = mem;
    info.pPrivateDriverData = (void *)(uintptr_t)priv_data;
    info.PrivateDriverDataSize = priv_size;
    info.VidPnSourceId = 0;
    info.Flags = primary ? 1u : 0u;

    CreateAllocDesc pkt;
    memset(&pkt, 0, sizeof(pkt));
    pkt.hDevice = device;
    pkt.pPrivateDriverData = &std_desc;
    pkt.NumAllocations = 1;
    pkt.pAllocationInfo2 = &info;
    pkt.Flags = 0x10023u | (nt ? 0x40u : 0u);

    if (create_alloc2(&pkt) != NT_STATUS_SUCCESS) {
        return 0;
    }
    *out_res = pkt.hResource;
    *out_global = pkt.hGlobalShare;
    *out_alloc = info.hAllocation;
    return 1;
}

static int destroy_res(KmtConstFn destroy_alloc2, UINT device, UINT resource) {
    DestroyAlloc2Desc d;
    memset(&d, 0, sizeof(d));
    d.hDevice = device;
    d.hResource = resource;
    return destroy_alloc2(&d) == NT_STATUS_SUCCESS;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE gdi32 = LoadLibraryW(L"gdi32.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(win32u != NULL && is_port_builtin(win32u));
    CHECK(gdi32 != NULL && user32 != NULL);

    GET(win32u, CreateDxBitmapFn, pCreateDx1, NtGdiCreateBitmapFromDxSurface);
    GET(win32u, CreateDxBitmap2Fn, pCreateDx2, NtGdiCreateBitmapFromDxSurface2);
    GET(win32u, BeginGdiRenderingFn, pBeginGdi, NtGdiBeginGdiRendering);
    GET(win32u, EndGdiRenderingFn, pEndGdi, NtGdiEndGdiRendering);

    GET(win32u, KmtFn, pEnumAdapters3, NtDxgkEnumAdapters3);
    GET(win32u, KmtFn, pOpenAdapterLuid, NtGdiDdDDIOpenAdapterFromLuid);
    GET(win32u, KmtConstFn, pCloseAdapter, NtGdiDdDDICloseAdapter);
    GET(win32u, KmtFn, pCreateDevice, NtGdiDdDDICreateDevice);
    GET(win32u, KmtConstFn, pDestroyDevice, NtGdiDdDDIDestroyDevice);
    GET(win32u, KmtFn, pCreateAlloc2, NtGdiDdDDICreateAllocation2);
    GET(win32u, KmtConstFn, pDestroyAlloc2, NtGdiDdDDIDestroyAllocation2);
    GET(win32u, KmtConstFn, pConfigShared, NtGdiDdDDIConfigureSharedResource);
    GET(win32u, ShareObjectsFn, pShareObjects, NtGdiDdDDIShareObjects);

    GET(gdi32, CreateCompatibleDCFn, pCreateCompatibleDC, CreateCompatibleDC);
    GET(gdi32, CreateCompatibleBitmapFn, pCreateCompatibleBitmap, CreateCompatibleBitmap);
    GET(gdi32, CreateICWFn, pCreateICW, CreateICW);
    GET(gdi32, SelectObjectFn, pSelectObject, SelectObject);
    GET(gdi32, SetPixelFn, pSetPixel, SetPixel);
    GET(gdi32, GetPixelFn, pGetPixel, GetPixel);
    GET(gdi32, DeleteObjectFn, pDeleteObject, DeleteObject);
    GET(gdi32, DeleteDCFn, pDeleteDC, DeleteDC);
    GET(user32, GetSystemMetricsFn, pGetSystemMetrics, GetSystemMetrics);

    // Discover the live guest adapter LUID and create a KMT device.
    AdapterInfo info;
    memset(&info, 0, sizeof(info));
    EnumAdapters3Desc ea;
    memset(&ea, 0, sizeof(ea));
    ea.count = 1;
    ea.items = &info;
    CHECK(pEnumAdapters3(&ea) == NT_STATUS_SUCCESS);
    CHECK(ea.count == 1 && info.handle != 0);
    LUID adapter_luid = info.luid;
    CHECK(pCloseAdapter(&info.handle) == NT_STATUS_SUCCESS);

    OpenAdapterFromLuidDesc oa;
    memset(&oa, 0, sizeof(oa));
    oa.luid = adapter_luid;
    CHECK(pOpenAdapterLuid(&oa) == NT_STATUS_SUCCESS && oa.handle != 0);

    CreateDeviceDesc cd;
    memset(&cd, 0, sizeof(cd));
    cd.adapter = oa.handle;
    CHECK(pCreateDevice(&cd) == NT_STATUS_SUCCESS && cd.device != 0);
    UINT device = cd.device;

    UINT width = (UINT)pGetSystemMetrics(0 /* SM_CXSCREEN */);
    UINT height = (UINT)pGetSystemMetrics(1 /* SM_CYSCREEN */);
    CHECK(width >= 8 && height >= 8);
    SIZE_T bytes = (((SIZE_T)width * (SIZE_T)height * 4u) + 4095u) & ~(SIZE_T)4095u;

    BYTE *pixels = (BYTE *)VirtualAlloc(
        NULL, bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pixels != NULL);

    // Verify primary + legacy global share creation works, alongside negative variants.
    UINT prim_res = 0, prim_global = 0, prim_alloc = 0;
    CHECK(make_alloc(
        pCreateAlloc2, device, pixels, bytes, FALSE, TRUE, NULL, 0,
        &prim_res, &prim_global, &prim_alloc));
    CHECK(prim_global != 0 && (prim_global & 63u) == 2u);

    UINT nonprim_res = 0, nonprim_global = 0, nonprim_alloc = 0;
    CHECK(make_alloc(
        pCreateAlloc2, device, pixels, bytes, FALSE, FALSE, NULL, 0,
        &nonprim_res, &nonprim_global, &nonprim_alloc));
    CHECK(nonprim_global != 0);

    BYTE fake_priv[16];
    memset(fake_priv, 0x33, sizeof(fake_priv));
    UINT priv_res = 0, priv_global = 0, priv_alloc = 0;
    CHECK(make_alloc(
        pCreateAlloc2, device, pixels, bytes, FALSE, FALSE, fake_priv, sizeof(fake_priv),
        &priv_res, &priv_global, &priv_alloc));

    UINT nt_res = 0, nt_global = 0, nt_alloc = 0;
    CHECK(make_alloc(
        pCreateAlloc2, device, pixels, bytes, TRUE, FALSE, NULL, 0,
        &nt_res, &nt_global, &nt_alloc));
    CHECK(nt_global == 0);
    HANDLE nt_handle = NULL;
    CHECK(pShareObjects(1, &nt_res, NULL, 0x10000000u, &nt_handle) == NT_STATUS_SUCCESS);
    CHECK(nt_handle != NULL);

    HDC dc = pCreateCompatibleDC(NULL);
    HDC ic = pCreateICW(L"DISPLAY", NULL, NULL, NULL);
    CHECK(dc != NULL && ic != NULL);
    HANDLE h_prim = (HANDLE)(uintptr_t)prim_global;

    // 1. Creation rejections: bad DC, info DC, dimensions, format, subresource, NT-sharing,
    //    non-primary, unknown pitch, non-global tokens, high bits, revoked access.
    SetLastError(0);
    CHECK(pCreateDx1(NULL, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pCreateDx1((HDC)(uintptr_t)0x1234, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pCreateDx1(ic, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pCreateDx1(dc, 0, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
    CHECK(pCreateDx1(dc, width, 0, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
    CHECK(pCreateDx1(dc, 0x10000u, 0x10000u, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
    CHECK(pCreateDx1(dc, width - 1u, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
    CHECK(pCreateDx1(dc, width, height - 1u, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);

    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_UNKNOWN, h_prim) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_R8G8B8A8_UNORM, h_prim) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_TYPELESS, h_prim) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_R16G16B16A16_FLOAT, h_prim) == NULL);

    SetLastError(0);
    CHECK(pCreateDx2(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, 1u, FALSE, h_prim) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pCreateDx2(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, 0u, TRUE, nt_handle) == NULL);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    SetLastError(0);
    CHECK(pCreateDx2(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, 0u, TRUE, h_prim) == NULL);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, NULL) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM,
        (HANDLE)((uintptr_t)prim_global | ((uintptr_t)1u << 32))) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, (HANDLE)(uintptr_t)prim_res) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, (HANDLE)(uintptr_t)prim_alloc) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, nt_handle) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, (HANDLE)(uintptr_t)nonprim_global) == NULL);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, (HANDLE)(uintptr_t)priv_global) == NULL);

    // Revoking shared access blocks new bitmap creation until re-enabled.
    ConfigSharedDesc cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.hDevice = device;
    cfg.hResource = prim_res;
    cfg.hProcess = GetCurrentProcess();
    cfg.AllowAccess = 0;
    CHECK(pConfigShared(&cfg) == NT_STATUS_SUCCESS);
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
    cfg.AllowAccess = 1;
    CHECK(pConfigShared(&cfg) == NT_STATUS_SUCCESS);

    // 2. Positive creation across all 4 concrete BGRA/BGRX DXGI formats.
    const DWORD valid_formats[4] = {
        DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8X8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_B8G8R8X8_UNORM_SRGB,
    };
    for (int i = 0; i < 4; i++) {
        HBITMAP b1 = pCreateDx1(dc, width, height, valid_formats[i], h_prim);
        CHECK(b1 != NULL);
        CHECK(pDeleteObject(b1));
        HBITMAP b2 = pCreateDx2(dc, width, height, valid_formats[i], 0u, FALSE, h_prim);
        CHECK(b2 != NULL);
        CHECK(pDeleteObject(b2));
    }

    // 3. Unselected rejection + write-gating + live SetPixel/GetPixel roundtrip.
    HBITMAP hbm = pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim);
    CHECK(hbm != NULL);

    // Unselected DX bitmap must reject BeginGdiRendering.
    CHECK(pBeginGdi(hbm, FALSE, NULL) == FALSE);

    // Regular (non-DX) bitmap selected into a DC must reject Begin/EndGdiRendering.
    HBITMAP plain_bm = pCreateCompatibleBitmap(dc, 8, 8);
    CHECK(plain_bm != NULL);
    HGDIOBJ old_bm = pSelectObject(dc, plain_bm);
    CHECK(old_bm != NULL);
    CHECK(pBeginGdi(plain_bm, FALSE, NULL) == FALSE);
    BOOL plain_disc = TRUE;
    CHECK(pEndGdi(plain_bm, FALSE, &plain_disc, NULL) == FALSE);
    CHECK(pBeginGdi(NULL, FALSE, NULL) == FALSE);
    CHECK(pEndGdi(NULL, FALSE, &plain_disc, NULL) == FALSE);

    // Select the DX bitmap into dc.
    CHECK(pSelectObject(dc, hbm) == plain_bm);

    // Write-gated before BeginGdiRendering: SetPixel must fail and leave pixels untouched.
    CHECK(pSetPixel(dc, 3, 2, RGB(0x12, 0x34, 0x56)) == CLR_INVALID);
    SIZE_T px_off = ((SIZE_T)2u * (SIZE_T)width + 3u) * 4u;
    CHECK(pixels[px_off + 0] == 0 && pixels[px_off + 1] == 0 &&
          pixels[px_off + 2] == 0 && pixels[px_off + 3] == 0);

    // Reject discard and non-null device in BeginGdiRendering.
    CHECK(pBeginGdi(hbm, TRUE, NULL) == FALSE);
    CHECK(pBeginGdi(hbm, FALSE, (HANDLE)(uintptr_t)device) == FALSE);
    CHECK(pBeginGdi(hbm, FALSE, (HANDLE)(uintptr_t)0x1234) == FALSE);
    CHECK(pSetPixel(dc, 3, 2, RGB(0x12, 0x34, 0x56)) == CLR_INVALID);

    // Begin imports guest pixels. End publishes GDI changes.
    SIZE_T px2_off = ((SIZE_T)4u * (SIZE_T)width + 5u) * 4u;
    pixels[px2_off + 0] = 0xaau;
    pixels[px2_off + 1] = 0xbbu;
    pixels[px2_off + 2] = 0xccu;
    pixels[px2_off + 3] = 0xffu;
    CHECK(pBeginGdi(hbm, FALSE, NULL) == TRUE);
    CHECK(!pBeginGdi(hbm, FALSE, NULL));
    CHECK(!pDeleteDC(dc));
    CHECK(!pSelectObject(dc, plain_bm));
    HDC alias_dc = pCreateCompatibleDC(NULL);
    HBITMAP alias = pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8X8_UNORM, h_prim);
    CHECK(alias_dc && alias);
    HGDIOBJ alias_old = pSelectObject(alias_dc, alias);
    CHECK(alias_old && !pBeginGdi(alias, FALSE, NULL));
    CHECK(pSetPixel(dc, 3, 2, RGB(0x12, 0x34, 0x56)) == RGB(0x12, 0x34, 0x56));
    CHECK(pGetPixel(dc, 3, 2) == RGB(0x12, 0x34, 0x56));
    CHECK(pGetPixel(dc, 5, 4) == RGB(0xcc, 0xbb, 0xaa));

    // 4. EndGdiRendering boundary validation (unwritable/straddling/discard/device) & unaligned out.
    BYTE *ro_pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    BYTE *rw_pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(ro_pages != NULL && rw_pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_pages, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(ro_pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(rw_pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pEndGdi(hbm, FALSE, (BOOL *)ro_pages, NULL) == FALSE);
    CHECK(pEndGdi(hbm, FALSE, (BOOL *)(rw_pages + PAGE_STRIDE), NULL) == FALSE);
    CHECK(pEndGdi(hbm, FALSE, (BOOL *)(rw_pages + PAGE_STRIDE - 2u), NULL) == FALSE);
    CHECK(pEndGdi(hbm, TRUE, (BOOL *)rw_pages, NULL) == FALSE);
    CHECK(pEndGdi(hbm, FALSE, (BOOL *)rw_pages, (HANDLE)(uintptr_t)device) == FALSE);

    // Rejected EndGdiRendering calls must not close GDI rendering.
    CHECK(pSetPixel(dc, 2, 1, RGB(0x21, 0x43, 0x65)) == RGB(0x21, 0x43, 0x65));

    // Valid unaligned reset receives FALSE without touching guard bytes.
    BYTE out_buf[8];
    memset(out_buf, 0x5a, sizeof(out_buf));
    BOOL initial_true = TRUE;
    memcpy(out_buf + 1, &initial_true, sizeof(BOOL));
    CHECK(pEndGdi(hbm, FALSE, (BOOL *)(out_buf + 1), NULL) == TRUE);
    BOOL got_disc = TRUE;
    memcpy(&got_disc, out_buf + 1, sizeof(BOOL));
    CHECK(got_disc == FALSE);
    CHECK(out_buf[0] == 0x5au && out_buf[5] == 0x5au);

    // Write-gating re-engaged after EndGdiRendering.
    CHECK(pSetPixel(dc, 3, 2, RGB(0x77, 0x88, 0x99)) == CLR_INVALID);
    CHECK(pixels[px_off + 0] == 0x56u && pixels[px_off + 1] == 0x34u &&
          pixels[px_off + 2] == 0x12u && pixels[px_off + 3] == 0xffu);

    CHECK(pBeginGdi(alias, FALSE, NULL));
    CHECK(pGetPixel(alias_dc, 3, 2) == RGB(0x12, 0x34, 0x56));
    CHECK(!pBeginGdi(hbm, FALSE, NULL));
    CHECK(pEndGdi(alias, FALSE, NULL, NULL));
    CHECK(pSelectObject(alias_dc, alias_old) == alias);
    CHECK(pDeleteObject(alias) && pDeleteDC(alias_dc));
    // Re-begin, write, and end with NULL reset.
    CHECK(pBeginGdi(hbm, FALSE, NULL) == TRUE);
    CHECK(pSetPixel(dc, 3, 2, RGB(0x10, 0x20, 0x30)) == RGB(0x10, 0x20, 0x30));
    CHECK(pEndGdi(hbm, FALSE, NULL, NULL) == TRUE);
    CHECK(pixels[px_off + 0] == 0x30u && pixels[px_off + 1] == 0x20u &&
          pixels[px_off + 2] == 0x10u);

    // Unselecting the DX bitmap makes BeginGdiRendering fail again.
    CHECK(pSelectObject(dc, old_bm) == hbm);
    CHECK(pBeginGdi(hbm, FALSE, NULL) == FALSE);

    // 5. Protection loss, freed VM, and stale VM address reuse protection.
    CHECK(pSelectObject(dc, hbm) == old_bm);
    CHECK(pBeginGdi(hbm, FALSE, NULL) == TRUE);

    CHECK(VirtualProtect(pixels, bytes, PAGE_READONLY, &old_prot));
    CHECK(pSetPixel(dc, 3, 2, RGB(0xaa, 0xbb, 0xcc)) == CLR_INVALID);
    CHECK(pBeginGdi(hbm, FALSE, NULL) == FALSE);
    CHECK(pEndGdi(hbm, FALSE, NULL, NULL) == FALSE);
    CHECK(VirtualProtect(pixels, bytes, PAGE_READWRITE, &old_prot));
    CHECK(pBeginGdi(hbm, FALSE, NULL) == TRUE);
    CHECK(pSetPixel(dc, 3, 2, RGB(0x44, 0x55, 0x66)) == RGB(0x44, 0x55, 0x66));

    // Free backing memory while DX bitmap is selected and rendering is active.
    CHECK(VirtualFree(pixels, 0, MEM_RELEASE));
    CHECK(pSetPixel(dc, 3, 2, RGB(0x01, 0x02, 0x03)) == CLR_INVALID);
    CHECK(pGetPixel(dc, 3, 2) == CLR_INVALID);
    CHECK(pBeginGdi(hbm, FALSE, NULL) == FALSE);

    // Reallocate at the exact same address; live VM identity must reject stale reuse.
    BYTE *reused = (BYTE *)VirtualAlloc(
        pixels, bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (reused == pixels) {
        memset(reused, 0xa5, 64);
        CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);
        CHECK(!pEndGdi(hbm, FALSE, NULL, NULL));
        CHECK(pBeginGdi(hbm, FALSE, NULL) == FALSE);
        CHECK(pSetPixel(dc, 0, 0, RGB(0x11, 0x22, 0x33)) == CLR_INVALID);
        for (int i = 0; i < 64; i++) {
            CHECK(reused[i] == 0xa5u);
        }
    }
    CHECK(!pEndGdi(hbm, FALSE, NULL, NULL));
    if (reused != NULL) {
        CHECK(VirtualFree(reused, 0, MEM_RELEASE));
    }

    // Destroying the KMT resource prevents creating new bitmaps from its global handle.
    CHECK(destroy_res(pDestroyAlloc2, device, prim_res));
    CHECK(pCreateDx1(dc, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, h_prim) == NULL);

    // Cleanup.
    CHECK(pSelectObject(dc, old_bm) == hbm);
    CHECK(pDeleteObject(hbm));
    CHECK(pDeleteObject(plain_bm));
    CHECK(pDeleteDC(dc));
    CHECK(pDeleteDC(ic));
    CHECK(CloseHandle(nt_handle));
    CHECK(destroy_res(pDestroyAlloc2, device, nt_res));
    CHECK(destroy_res(pDestroyAlloc2, device, priv_res));
    CHECK(destroy_res(pDestroyAlloc2, device, nonprim_res));
    CHECK(pDestroyDevice(&device) == NT_STATUS_SUCCESS);
    CHECK(pCloseAdapter(&oa.handle) == NT_STATUS_SUCCESS);
    CHECK(VirtualFree(ro_pages, 0, MEM_RELEASE));
    CHECK(VirtualFree(rw_pages, 0, MEM_RELEASE));

    puts("PASS zero_dx_bitmap344");
    return 0;
}
