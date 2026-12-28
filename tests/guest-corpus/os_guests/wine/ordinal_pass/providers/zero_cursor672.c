// Win11 26100.863 NtHWCursorUpdatePointer (win32kbase 0x16cd60..0x16d07d;
// dxgkrnl 0x3d8ba0, 0x3f87a0, 0x29d650, 0x296e80) verified via active KMT
// OutputDuplGetFrameInfo + OutputDuplGetPointerShapeData.
// Link requirements: none (default CRT + kernel32; DLLs loaded dynamically).
#define COBJMACROS
#define CINTERFACE
#undef _WIN32_WINNT
#include "check.h"
#include <d3d11.h>
#include <dxgi.h>
#include <dxgi1_2.h>
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define NT_STATUS_SUCCESS           ((LONG)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL      ((LONG)0xC0000001L)
#define NT_STATUS_INVALID_PARAMETER ((LONG)0xC000000DL)
#define NT_STATUS_BUFFER_TOO_SMALL  ((LONG)0xC0000023L)
#define NT_STATUS_NOT_FOUND         ((LONG)0xC0000225L)

#define OUTDUPL_SHAPE_COLOR         2u
#define OUTDUPL_SHAPE_MASKED_COLOR  4u

#define KEYED_NT_MISC_FLAGS \
    ((UINT)(D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX | D3D11_RESOURCE_MISC_SHARED_NTHANDLE))

static const GUID kIID_IDXGIResource1 = {
    0x30961379u, 0x4609u, 0x4a41u, { 0x99, 0x8e, 0x54, 0xfe, 0x56, 0x7e, 0xe0, 0xc1 }
};
static const GUID kIID_IDXGIKeyedMutex = {
    0x9d8e1289u, 0xd7b3u, 0x465fu, { 0x81, 0x26, 0x25, 0x0e, 0x34, 0x9a, 0xf8, 0x5d }
};

typedef LONG    (WINAPI *PFN_NtHWCursorUpdatePointer)(const void *, const void *);
typedef LONG    (WINAPI *PFN_KmtMut)(void *);
typedef LONG    (WINAPI *PFN_KmtConst)(const void *);
typedef BOOL    (WINAPI *PFN_EnableSoftwareCursor)(BOOL);
typedef LONG    (WINAPI *PFN_NtDCompositionCreateConnection)(BOOL, HANDLE, HANDLE *);
typedef LONG    (WINAPI *PFN_NtDCompositionDestroyConnection)(HANDLE);
typedef int     (WINAPI *PFN_GetSystemMetrics)(int);
typedef HCURSOR (WINAPI *PFN_SetCursor)(HCURSOR);
typedef HICON   (WINAPI *PFN_CreateIconIndirect)(PICONINFO);
typedef BOOL    (WINAPI *PFN_DestroyCursor)(HCURSOR);
typedef BOOL    (WINAPI *PFN_SetCursorPos)(int, int);
typedef BOOL    (WINAPI *PFN_GetCursorPos)(LPPOINT);
typedef HBITMAP (WINAPI *PFN_CreateDIBSection)(
    HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HBITMAP (WINAPI *PFN_CreateBitmap)(int, int, UINT, UINT, const void *);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);

typedef struct {
    LUID AdapterLuid;   // +0x00
    UINT VidPnSourceId; // +0x08
    INT  X;             // +0x0c
    INT  Y;             // +0x10
    UINT Flags;         // +0x14 (bit 0 = visible)
} HwCursorPos;

typedef struct {
    UINT        Type;   // +0x00 (1 -> Color(2), 2 -> MaskedColor(4))
    UINT        Width;  // +0x04
    UINT        Height; // +0x08
    UINT        Pitch;  // +0x0c
    const void *Pixels; // +0x10
} HwCursorShape;

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} KmtAdapterInfo;

typedef struct {
    UINT64          filter;
    UINT            count;
    KmtAdapterInfo *items;
} KmtEnumAdapters3;

typedef struct {
    LUID luid;
    UINT handle;
} KmtOpenAdapterFromLuid;

typedef struct {
    HANDLE hSharedSurfaceNt;
} KmtOutputDuplKeyedMutex;

typedef struct {
    UINT                    hAdapter;
    UINT                    VidPnSourceId;
    UINT                    KeyedMutexCount;
    UINT                    RequiredKeyedMutexCount;
    KmtOutputDuplKeyedMutex KeyedMutexs[3];
    UINT                    Flags;
    UINT                    _pad;
} KmtCreateOutputDupl;

typedef struct {
    UINT hAdapter;
    UINT VidPnSourceId;
    BOOL bDestroyAllContexts;
} KmtDestroyOutputDupl;

typedef struct {
    POINT Position;
    BOOL  Visible;
} KmtOutputDuplPointerPosition;

typedef struct {
    LARGE_INTEGER                LastPresentTime;
    LARGE_INTEGER                LastMouseUpdateTime;
    UINT                         AccumulatedFrames;
    BOOL                         RectsCoalesced;
    BOOL                         ProtectedContentMaskedOut;
    KmtOutputDuplPointerPosition PointerPosition;
    UINT                         TotalMetadataBufferSize;
    UINT                         PointerShapeBufferSize;
} KmtOutputDuplFrameInfo;

typedef struct {
    UINT                   hAdapter;
    UINT                   VidPnSourceId;
    KmtOutputDuplFrameInfo FrameInfo;
} KmtOutputDuplGetFrameInfo;

typedef struct {
    UINT hAdapter;
    UINT VidPnSourceId;
    UINT NextKeyMutexIdx;
} KmtOutputDuplReleaseFrame;

typedef struct {
    UINT  Type;
    UINT  Width;
    UINT  Height;
    UINT  Pitch;
    POINT HotSpot;
} KmtOutduplPointerShapeInfo;

typedef struct {
    UINT                       hAdapter;
    UINT                       VidPnSourceId;
    UINT                       BufferSizeSupplied;
    UINT                       _pad0;
    void                      *pShapeBuffer;
    UINT                       BufferSizeRequired;
    KmtOutduplPointerShapeInfo ShapeInfo;
    UINT                       _pad1;
} KmtOutputDuplGetPointerShapeData;

_Static_assert(sizeof(HwCursorPos) == 0x18, "HwCursorPos size");
_Static_assert(offsetof(HwCursorPos, AdapterLuid) == 0x00, "Pos.AdapterLuid");
_Static_assert(offsetof(HwCursorPos, VidPnSourceId) == 0x08, "Pos.VidPnSourceId");
_Static_assert(offsetof(HwCursorPos, X) == 0x0c, "Pos.X");
_Static_assert(offsetof(HwCursorPos, Y) == 0x10, "Pos.Y");
_Static_assert(offsetof(HwCursorPos, Flags) == 0x14, "Pos.Flags");

_Static_assert(sizeof(HwCursorShape) == 0x18, "HwCursorShape size");
_Static_assert(offsetof(HwCursorShape, Type) == 0x00, "Shape.Type");
_Static_assert(offsetof(HwCursorShape, Width) == 0x04, "Shape.Width");
_Static_assert(offsetof(HwCursorShape, Height) == 0x08, "Shape.Height");
_Static_assert(offsetof(HwCursorShape, Pitch) == 0x0c, "Shape.Pitch");
_Static_assert(offsetof(HwCursorShape, Pixels) == 0x10, "Shape.Pixels");

_Static_assert(sizeof(KmtCreateOutputDupl) == 0x30, "CreateOutputDupl size");
_Static_assert(sizeof(KmtDestroyOutputDupl) == 0x0c, "DestroyOutputDupl size");
_Static_assert(sizeof(KmtOutputDuplGetFrameInfo) == 0x38, "GetFrameInfo size");
_Static_assert(sizeof(KmtOutputDuplReleaseFrame) == 0x0c, "ReleaseFrame size");
_Static_assert(sizeof(KmtOutputDuplGetPointerShapeData) == 0x38, "GetPointerShapeData size");

static void fill_sentinel_shape(KmtOutduplPointerShapeInfo *si) {
    si->Type = 0x11111111u;
    si->Width = 0x22222222u;
    si->Height = 0x33333333u;
    si->Pitch = 0x44444444u;
    si->HotSpot.x = 0x55555555L;
    si->HotSpot.y = 0x66666666L;
}

static int is_sentinel_shape(const KmtOutduplPointerShapeInfo *si) {
    return si->Type == 0x11111111u
        && si->Width == 0x22222222u
        && si->Height == 0x33333333u
        && si->Pitch == 0x44444444u
        && si->HotSpot.x == 0x55555555L
        && si->HotSpot.y == 0x66666666L;
}

static void fill_padded_pixels(
    uint8_t *padded,
    uint8_t *packed,
    UINT w,
    UINT h,
    UINT pitch,
    uint8_t pad_byte,
    uint8_t seed
) {
    memset(padded, pad_byte, (size_t)pitch * h);
    for (UINT y = 0u; y < h; ++y) {
        for (UINT x = 0u; x < w; ++x) {
            uint8_t px[4] = {
                (uint8_t)(seed + x * 0x17u + y * 0x0Bu),
                (uint8_t)(seed ^ 0x35u ^ (x * 0x0Du + y * 0x1Fu)),
                (uint8_t)(seed + 0x51u + x * 0x29u + y * 0x13u),
                (uint8_t)((y & 1u) ? 0xFFu : 0x80u)
            };
            memcpy(padded + (size_t)y * pitch + (size_t)x * 4u, px, 4u);
            memcpy(packed + ((size_t)y * w + (size_t)x) * 4u, px, 4u);
        }
    }
}

static int create_dupl_surface(
    ID3D11Device *dev,
    UINT w,
    UINT h,
    ID3D11Texture2D **out_tex,
    IDXGIKeyedMutex **out_km,
    HANDLE *out_nt
) {
    D3D11_TEXTURE2D_DESC td;
    memset(&td, 0, sizeof(td));
    td.Width = w;
    td.Height = h;
    td.MipLevels = 1u;
    td.ArraySize = 1u;
    td.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    td.SampleDesc.Count = 1u;
    td.Usage = D3D11_USAGE_DEFAULT;
    td.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
    td.MiscFlags = KEYED_NT_MISC_FLAGS;

    ID3D11Texture2D *tex = NULL;
    IDXGIResource1 *res1 = NULL;
    IDXGIKeyedMutex *km = NULL;
    HANDLE h_nt = NULL;
    CHECK(ID3D11Device_CreateTexture2D(dev, &td, NULL, &tex) == S_OK && tex != NULL);
    CHECK(ID3D11Texture2D_QueryInterface(tex, &kIID_IDXGIResource1, (void **)&res1) == S_OK);
    CHECK(IDXGIResource1_CreateSharedHandle(
        res1, NULL, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE, NULL, &h_nt) == S_OK);
    CHECK(h_nt != NULL);
    IDXGIResource1_Release(res1);
    CHECK(ID3D11Texture2D_QueryInterface(tex, &kIID_IDXGIKeyedMutex, (void **)&km) == S_OK);
    CHECK(km != NULL);
    *out_tex = tex;
    *out_km = km;
    *out_nt = h_nt;
    return 0;
}

static int get_frame_info_unaligned(
    PFN_KmtMut pGetFrameInfo,
    UINT h_adapter,
    KmtOutputDuplGetFrameInfo *out_fi
) {
    BYTE raw[sizeof(*out_fi) + 2u];
    memset(raw, 0xA5u, sizeof(raw));
    KmtOutputDuplGetFrameInfo fi;
    memset(&fi, 0xCC, sizeof(fi));
    fi.hAdapter = h_adapter;
    fi.VidPnSourceId = 0u;
    memcpy(raw + 1u, &fi, sizeof(fi));
    CHECK(pGetFrameInfo(raw + 1u) == NT_STATUS_SUCCESS);
    CHECK(raw[0] == 0xA5u && raw[sizeof(raw) - 1u] == 0xA5u);
    memcpy(out_fi, raw + 1u, sizeof(*out_fi));
    CHECK(out_fi->hAdapter == h_adapter && out_fi->VidPnSourceId == 0u);
    return 0;
}

static int check_no_shape(PFN_KmtMut pGetShape, UINT h_adapter) {
    BYTE buf[64];
    memset(buf, 0x66u, sizeof(buf));
    KmtOutputDuplGetPointerShapeData ps;
    memset(&ps, 0, sizeof(ps));
    ps.hAdapter = h_adapter;
    ps.VidPnSourceId = 0u;
    ps.BufferSizeSupplied = (UINT)sizeof(buf);
    ps.pShapeBuffer = buf;
    ps.BufferSizeRequired = 0xDEADBEEFu;
    fill_sentinel_shape(&ps.ShapeInfo);
    CHECK(pGetShape(&ps) == NT_STATUS_SUCCESS);
    CHECK(ps.BufferSizeRequired == 0u);
    CHECK(is_sentinel_shape(&ps.ShapeInfo));
    for (size_t i = 0; i < sizeof(buf); ++i) {
        CHECK(buf[i] == 0x66u);
    }
    return 0;
}

static int check_shape_exact_hotspot(
    PFN_KmtMut pGetShape,
    UINT h_adapter,
    UINT expect_type,
    UINT expect_w,
    UINT expect_h,
    LONG expect_hot_x,
    LONG expect_hot_y,
    const uint8_t *expect_bytes
) {
    UINT expect_pitch = expect_w * 4u;
    UINT expect_len = expect_pitch * expect_h;

    // Small-buffer probe: BUFFER_TOO_SMALL, writes BufferSizeRequired only.
    KmtOutputDuplGetPointerShapeData ps;
    memset(&ps, 0, sizeof(ps));
    ps.hAdapter = h_adapter;
    ps.VidPnSourceId = 0u;
    ps.BufferSizeSupplied = expect_len - 1u;
    ps.pShapeBuffer = NULL;
    ps.BufferSizeRequired = 0xDEADBEEFu;
    fill_sentinel_shape(&ps.ShapeInfo);
    CHECK(pGetShape(&ps) == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(ps.BufferSizeRequired == expect_len);
    CHECK(is_sentinel_shape(&ps.ShapeInfo));

    // Full unaligned +1 packet and +1 shape buffer readback.
    BYTE pkt_raw[sizeof(ps) + 2u];
    BYTE shape_raw[256];
    CHECK(expect_len + 8u <= sizeof(shape_raw));
    memset(pkt_raw, 0x4Cu, sizeof(pkt_raw));
    memset(shape_raw, 0x77u, sizeof(shape_raw));
    memset(&ps, 0, sizeof(ps));
    ps.hAdapter = h_adapter;
    ps.VidPnSourceId = 0u;
    ps.BufferSizeSupplied = expect_len + 4u;
    ps.pShapeBuffer = shape_raw + 1u;
    ps.BufferSizeRequired = 0xCAFEBABEu;
    fill_sentinel_shape(&ps.ShapeInfo);
    memcpy(pkt_raw + 1u, &ps, sizeof(ps));

    CHECK(pGetShape(pkt_raw + 1u) == NT_STATUS_SUCCESS);
    CHECK(pkt_raw[0] == 0x4Cu && pkt_raw[sizeof(pkt_raw) - 1u] == 0x4Cu);
    memcpy(&ps, pkt_raw + 1u, sizeof(ps));
    CHECK(ps.BufferSizeRequired == expect_len);
    CHECK(ps.ShapeInfo.Type == expect_type);
    CHECK(ps.ShapeInfo.Width == expect_w);
    CHECK(ps.ShapeInfo.Height == expect_h);
    CHECK(ps.ShapeInfo.Pitch == expect_pitch);
    CHECK(ps.ShapeInfo.HotSpot.x == expect_hot_x && ps.ShapeInfo.HotSpot.y == expect_hot_y);
    CHECK(shape_raw[0] == 0x77u);
    CHECK(memcmp(shape_raw + 1u, expect_bytes, expect_len) == 0);
    for (size_t i = 1u + expect_len; i < sizeof(shape_raw); ++i) {
        CHECK(shape_raw[i] == 0x77u);
    }
    return 0;
}

static int check_shape_exact(
    PFN_KmtMut pGetShape,
    UINT h_adapter,
    UINT expect_type,
    UINT expect_w,
    UINT expect_h,
    const uint8_t *expect_bytes
) {
    return check_shape_exact_hotspot(
        pGetShape, h_adapter, expect_type, expect_w, expect_h, 0L, 0L, expect_bytes);
}

static int check_empty_frame(
    PFN_KmtMut pGetFrameInfo,
    PFN_KmtMut pGetShape,
    UINT h_adapter
) {
    KmtOutputDuplGetFrameInfo fi;
    CHECK(get_frame_info_unaligned(pGetFrameInfo, h_adapter, &fi) == 0);
    CHECK(fi.FrameInfo.LastPresentTime.QuadPart == 0LL);
    CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == 0LL);
    CHECK(fi.FrameInfo.AccumulatedFrames == 0u);
    CHECK(fi.FrameInfo.TotalMetadataBufferSize == 0u);
    CHECK(fi.FrameInfo.PointerPosition.Position.x == 0);
    CHECK(fi.FrameInfo.PointerPosition.Position.y == 0);
    CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
    CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);
    CHECK(check_no_shape(pGetShape, h_adapter) == 0);
    return 0;
}

static int release_dupl_frame(
    PFN_KmtMut pReleaseFrame,
    UINT h_adapter,
    IDXGIKeyedMutex *km
) {
    if (IDXGIKeyedMutex_AcquireSync(km, 1ull, 0u) == S_OK) {
        CHECK(IDXGIKeyedMutex_ReleaseSync(km, 0ull) == S_OK);
    }
    KmtOutputDuplReleaseFrame rf;
    memset(&rf, 0, sizeof(rf));
    rf.hAdapter = h_adapter;
    rf.VidPnSourceId = 0u;
    CHECK(pReleaseFrame(&rf) == NT_STATUS_SUCCESS);
    return 0;
}

static int release_held_frame(
    PFN_KmtMut pReleaseFrame,
    UINT h_adapter,
    IDXGIKeyedMutex *held_km,
    UINT expect_next_idx
) {
    CHECK(IDXGIKeyedMutex_ReleaseSync(held_km, 0ull) == S_OK);
    KmtOutputDuplReleaseFrame rf;
    memset(&rf, 0, sizeof(rf));
    rf.hAdapter = h_adapter;
    rf.VidPnSourceId = 0u;
    rf.NextKeyMutexIdx = 0xDEADBEEFu;
    CHECK(pReleaseFrame(&rf) == NT_STATUS_SUCCESS);
    CHECK(rf.NextKeyMutexIdx == expect_next_idx);
    return 0;
}

static int create_gdi_alpha_cursor(
    PFN_CreateDIBSection pCreateDIBSection,
    PFN_CreateBitmap pCreateBitmap,
    PFN_CreateIconIndirect pCreateIconIndirect,
    PFN_DeleteObject pDeleteObject,
    UINT w,
    UINT h,
    UINT hot_x,
    UINT hot_y,
    const uint8_t *bgra,
    HCURSOR *out_cur
) {
    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = (DWORD)sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = (LONG)w;
    bmi.bmiHeader.biHeight = -(LONG)h;
    bmi.bmiHeader.biPlanes = 1u;
    bmi.bmiHeader.biBitCount = 32u;
    bmi.bmiHeader.biCompression = BI_RGB;

    void *dib_bits = NULL;
    HBITMAP hbm_color = pCreateDIBSection(
        NULL, &bmi, DIB_RGB_COLORS, &dib_bits, NULL, 0u);
    CHECK(hbm_color != NULL && dib_bits != NULL);
    memcpy(dib_bits, bgra, (size_t)w * (size_t)h * 4u);

    UINT mask_stride = ((w + 15u) & ~15u) / 8u;
    BYTE mask_bits[64];
    CHECK((size_t)mask_stride * (size_t)h <= sizeof(mask_bits));
    memset(mask_bits, 0, (size_t)mask_stride * (size_t)h);
    HBITMAP hbm_mask = pCreateBitmap((int)w, (int)h, 1u, 1u, mask_bits);
    CHECK(hbm_mask != NULL);

    ICONINFO ii;
    memset(&ii, 0, sizeof(ii));
    ii.fIcon = FALSE;
    ii.xHotspot = hot_x;
    ii.yHotspot = hot_y;
    ii.hbmMask = hbm_mask;
    ii.hbmColor = hbm_color;
    HCURSOR hcur = (HCURSOR)pCreateIconIndirect(&ii);
    CHECK(hcur != NULL);
    CHECK(pDeleteObject(hbm_color));
    CHECK(pDeleteObject(hbm_mask));
    *out_cur = hcur;
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE d3d11  = LoadLibraryW(L"d3d11.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE gdi32  = LoadLibraryW(L"gdi32.dll");
    CHECK(win32u != NULL && d3d11 != NULL && user32 != NULL && gdi32 != NULL);

    BIND(win32u, NtHWCursorUpdatePointer, PFN_NtHWCursorUpdatePointer);
    BIND(win32u, NtDxgkEnumAdapters3, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIOpenAdapterFromLuid, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDICloseAdapter, PFN_KmtConst);
    BIND(win32u, NtGdiDdDDICreateOutputDupl, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIDestroyOutputDupl, PFN_KmtConst);
    BIND(win32u, NtGdiDdDDIOutputDuplGetFrameInfo, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIOutputDuplGetPointerShapeData, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIOutputDuplReleaseFrame, PFN_KmtMut);
    BIND(win32u, NtUserEnableSoftwareCursorForScreenCapture, PFN_EnableSoftwareCursor);
    BIND(win32u, NtDCompositionCreateConnection, PFN_NtDCompositionCreateConnection);
    BIND(win32u, NtDCompositionDestroyConnection, PFN_NtDCompositionDestroyConnection);
    BIND(d3d11, D3D11CreateDevice, PFN_D3D11_CREATE_DEVICE);
    BIND(user32, GetSystemMetrics, PFN_GetSystemMetrics);
    BIND(user32, SetCursor, PFN_SetCursor);
    BIND(user32, CreateIconIndirect, PFN_CreateIconIndirect);
    BIND(user32, DestroyCursor, PFN_DestroyCursor);
    BIND(user32, SetCursorPos, PFN_SetCursorPos);
    BIND(user32, GetCursorPos, PFN_GetCursorPos);
    BIND(gdi32, CreateDIBSection, PFN_CreateDIBSection);
    BIND(gdi32, CreateBitmap, PFN_CreateBitmap);
    BIND(gdi32, DeleteObject, PFN_DeleteObject);

    BYTE *rw_guard = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(rw_guard != NULL && ro_page != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(rw_guard + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // Discover live adapter LUID, source count, and virtual monitor dimensions.
    KmtAdapterInfo ainfo;
    memset(&ainfo, 0, sizeof(ainfo));
    KmtEnumAdapters3 ea3;
    memset(&ea3, 0, sizeof(ea3));
    ea3.count = 1u;
    ea3.items = &ainfo;
    CHECK(pNtDxgkEnumAdapters3(&ea3) == NT_STATUS_SUCCESS);
    CHECK(ea3.count >= 1u && ainfo.handle != 0u && ainfo.sources >= 1u);
    LUID adapter_luid = ainfo.luid;
    UINT num_sources = ainfo.sources;
    CHECK(pNtGdiDdDDICloseAdapter(&ainfo.handle) == NT_STATUS_SUCCESS);

    KmtOpenAdapterFromLuid oa;
    memset(&oa, 0, sizeof(oa));
    oa.luid = adapter_luid;
    CHECK(pNtGdiDdDDIOpenAdapterFromLuid(&oa) == NT_STATUS_SUCCESS && oa.handle != 0u);
    UINT h_adapter = oa.handle;

    UINT mon_w = (UINT)pGetSystemMetrics(SM_CXSCREEN);
    UINT mon_h = (UINT)pGetSystemMetrics(SM_CYSCREEN);
    CHECK(mon_w >= 64u && mon_h >= 64u);

    const D3D_FEATURE_LEVEL fl_req = D3D_FEATURE_LEVEL_11_0;
    D3D_FEATURE_LEVEL fl_got = (D3D_FEATURE_LEVEL)0;
    ID3D11Device *dev = NULL;
    ID3D11DeviceContext *dctx = NULL;
    CHECK(pD3D11CreateDevice(
        NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        &fl_req, 1u, D3D11_SDK_VERSION, &dev, &fl_got, &dctx) == S_OK);
    CHECK(dev != NULL && dctx != NULL && fl_got == D3D_FEATURE_LEVEL_11_0);

    // -----------------------------------------------------------------------
    // 1. Faults, invalid parameters/bounds (0xC000000D), bad source/LUID,
    //    zero W/H, and invisible shape (0xC0000001) + LastError preservation
    // -----------------------------------------------------------------------
    uint8_t px_small[16];
    memset(px_small, 0xA1u, sizeof(px_small));
    HwCursorPos pos_ok = { adapter_luid, 0u, 10, 12, 1u };
    HwCursorShape shape_ok = { 1u, 2u, 2u, 8u, px_small };

    SetLastError(0x13572468u);

    // NULL and guard-page / straddling Pos24 and Shape24 -> INVALID_PARAMETER.
    CHECK(pNtHWCursorUpdatePointer(NULL, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtHWCursorUpdatePointer(NULL, &shape_ok) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtHWCursorUpdatePointer(rw_guard + PAGE_STRIDE, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtHWCursorUpdatePointer(rw_guard + PAGE_STRIDE - 8u, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtHWCursorUpdatePointer(&pos_ok, rw_guard + PAGE_STRIDE) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtHWCursorUpdatePointer(&pos_ok, rw_guard + PAGE_STRIDE - 8u) == NT_STATUS_INVALID_PARAMETER);

    // Invalid Shape24 Type, NULL Pixels, Pitch > 0x1000, W > Pitch>>2, H > 0x400 -> 0xC000000D.
    {
        HwCursorShape bad = shape_ok;
        bad.Type = 0u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
        bad.Type = 3u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
        bad.Type = 4u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
        bad.Type = 0xFFFFFFFFu;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);

        // Pixels == NULL checked before zero-size PALLOCMEM -> 0xC000000D.
        bad = shape_ok;
        bad.Width = 0u;
        bad.Pixels = NULL;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);

        bad = shape_ok;
        bad.Pitch = 0x1001u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
        bad.Pitch = 0x1004u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);

        bad = shape_ok;
        bad.Width = 1u;
        bad.Pitch = 3u; // 3 >> 2 == 0 < 1
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
        bad.Width = 4u;
        bad.Pitch = 15u; // 15 >> 2 == 3 < 4
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
        bad.Width = 5u;
        bad.Pitch = 16u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);

        bad = shape_ok;
        bad.Height = 0x401u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);

        // Pixel buffer faults: tight guard, tight straddle, padded row-1 fault -> 0xC000000D.
        bad = shape_ok;
        bad.Pixels = rw_guard + PAGE_STRIDE;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
        bad.Pixels = rw_guard + PAGE_STRIDE - 4u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
        bad.Pitch = 16u;
        bad.Pixels = rw_guard + PAGE_STRIDE - 16u; // row 0 valid, row 1 in guard page
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad) == NT_STATUS_INVALID_PARAMETER);
    }

    // Zero W/H (PALLOCMEM(0) -> NULL), bad LUID, bad VidPnSourceId, invisible shape -> 0xC0000001.
    {
        HwCursorShape z = shape_ok;
        z.Width = 0u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &z) == NT_STATUS_UNSUCCESSFUL);
        z = shape_ok;
        z.Height = 0u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &z) == NT_STATUS_UNSUCCESSFUL);
        z.Width = 0u;
        z.Height = 0u;
        z.Pitch = 0u;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &z) == NT_STATUS_UNSUCCESSFUL);

        HwCursorPos bad_pos = pos_ok;
        bad_pos.AdapterLuid.LowPart = 0u;
        bad_pos.AdapterLuid.HighPart = 0L;
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, NULL) == NT_STATUS_UNSUCCESSFUL);
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, &shape_ok) == NT_STATUS_UNSUCCESSFUL);
        bad_pos.AdapterLuid.LowPart = adapter_luid.LowPart ^ 1u;
        bad_pos.AdapterLuid.HighPart = adapter_luid.HighPart;
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, NULL) == NT_STATUS_UNSUCCESSFUL);
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, &shape_ok) == NT_STATUS_UNSUCCESSFUL);

        bad_pos = pos_ok;
        bad_pos.VidPnSourceId = num_sources;
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, NULL) == NT_STATUS_UNSUCCESSFUL);
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, &shape_ok) == NT_STATUS_UNSUCCESSFUL);
        bad_pos.VidPnSourceId = 0xFFFFFFFFu;
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, NULL) == NT_STATUS_UNSUCCESSFUL);

        // DxgkWin32kSetPointerShape (0x3f8984) rejects shape when (Flags & 1) == 0.
        bad_pos = pos_ok;
        bad_pos.Flags = 0u;
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, &shape_ok) == NT_STATUS_UNSUCCESSFUL);
        bad_pos.Flags = 0xFFFFFFFEu;
        CHECK(pNtHWCursorUpdatePointer(&bad_pos, &shape_ok) == NT_STATUS_UNSUCCESSFUL);
    }

    // No DWM gate: non-DWM process succeeds even before any OutputDupl context exists.
    CHECK(pNtHWCursorUpdatePointer(&pos_ok, &shape_ok) == NT_STATUS_SUCCESS);
    CHECK(pNtHWCursorUpdatePointer(&pos_ok, NULL) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x13572468u);

    // -----------------------------------------------------------------------
    // 2. Active KMT OutputDupl: padded Type 1->2, ReleaseFrame stale generation,
    //    position-only visible/hidden, unaligned/RO padded Type 2->4, fault isolation
    // -----------------------------------------------------------------------
    pSetCursor(NULL);
    ID3D11Texture2D *tex1 = NULL;
    IDXGIKeyedMutex *km1 = NULL;
    HANDLE h_nt1 = NULL;
    CHECK(create_dupl_surface(dev, mon_w, mon_h, &tex1, &km1, &h_nt1) == 0);

    KmtCreateOutputDupl c;
    memset(&c, 0, sizeof(c));
    c.hAdapter = h_adapter;
    c.VidPnSourceId = 0u;
    c.KeyedMutexCount = 1u;
    c.KeyedMutexs[0].hSharedSurfaceNt = h_nt1;
    CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_SUCCESS);
    CHECK(CloseHandle(h_nt1));

    // Initial frame starts clean (pre-create NtHWCursorUpdatePointer must not leak).
    CHECK(IDXGIKeyedMutex_AcquireSync(km1, 1ull, 2000u) == S_OK);
    CHECK(IDXGIKeyedMutex_ReleaseSync(km1, 0ull) == S_OK);
    KmtOutputDuplGetFrameInfo fi;
    CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
    CHECK(fi.FrameInfo.LastPresentTime.QuadPart > 0LL);
    CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == 0LL);
    CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
    CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);
    CHECK(check_no_shape(pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter) == 0);
    CHECK(release_dupl_frame(pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km1) == 0);

    // 2a. Type 1 => COLOR(2), W=4 H=3 Pitch=24 (8 B row padding), unaligned Pos/Shape/Pixels.
    {
        const UINT w1 = 4u, h1 = 3u, pitch1 = 24u;
        uint8_t padded_raw[24u * 3u + 8u];
        uint8_t packed1[4u * 3u * 4u];
        memset(padded_raw, 0x5Du, sizeof(padded_raw));
        fill_padded_pixels(padded_raw + 1u, packed1, w1, h1, pitch1, 0xEEu, 0x11u);

        BYTE raw_pos[sizeof(HwCursorPos) + 4u];
        BYTE raw_shape[sizeof(HwCursorShape) + 6u];
        memset(raw_pos, 0x5Au, sizeof(raw_pos));
        memset(raw_shape, 0x6Bu, sizeof(raw_shape));

        HwCursorPos pos1 = { adapter_luid, 0u, 22, 31, 0x80000001u }; // Flags & 1 == 1
        HwCursorShape shape1 = { 1u, w1, h1, pitch1, padded_raw + 1u };
        memcpy(raw_pos + 1u, &pos1, sizeof(pos1));
        memcpy(raw_shape + 3u, &shape1, sizeof(shape1));

        CHECK(pNtHWCursorUpdatePointer(raw_pos + 1u, raw_shape + 3u) == NT_STATUS_SUCCESS);
        CHECK(raw_pos[0] == 0x5Au && raw_pos[1u + sizeof(pos1)] == 0x5Au);
        CHECK(raw_shape[2] == 0x6Bu && raw_shape[3u + sizeof(shape1)] == 0x6Bu);
        CHECK(padded_raw[0] == 0x5Du && padded_raw[1u + pitch1 * h1] == 0x5Du);

        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastPresentTime.QuadPart == 0LL);
        CHECK(fi.FrameInfo.AccumulatedFrames == 0u);
        CHECK(fi.FrameInfo.TotalMetadataBufferSize == 0u);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == 22);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == 31);
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(packed1));

        CHECK(check_shape_exact(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_COLOR, w1, h1, packed1) == 0);
    }

    // 2b. ReleaseFrame clears stale generation; position-only visible & hidden carry no shape.
    CHECK(release_dupl_frame(pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km1) == 0);
    CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
    CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == 0LL);
    CHECK(fi.FrameInfo.PointerPosition.Position.x == 0 && fi.FrameInfo.PointerPosition.Position.y == 0);
    CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
    CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);
    CHECK(check_no_shape(pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter) == 0);

    {
        HwCursorPos pos_vis = { adapter_luid, 0u, 37, 45, 0xFFFFFFFDu }; // & 1 == 1
        CHECK(pNtHWCursorUpdatePointer(&pos_vis, NULL) == NT_STATUS_SUCCESS);
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == 37);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == 45);
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);
        CHECK(check_no_shape(pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter) == 0);
    }
    CHECK(release_dupl_frame(pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km1) == 0);

    {
        HwCursorPos pos_hide = { adapter_luid, 0u, 14, 19, 0xFFFFFFFEu }; // & 1 == 0
        CHECK(pNtHWCursorUpdatePointer(&pos_hide, NULL) == NT_STATUS_SUCCESS);
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == 14);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == 19);
        CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);
        CHECK(check_no_shape(pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter) == 0);
    }
    CHECK(release_dupl_frame(pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km1) == 0);

    // 2c. Type 2 => MASKED_COLOR(4), W=3 H=2 Pitch=19 (19>>2 == 4 >= 3), all inputs on RO page.
    {
        const UINT w2 = 3u, h2 = 2u, pitch2 = 19u;
        uint8_t packed2[3u * 2u * 4u];
        BYTE *ro_pos = ro_page + 1u;
        BYTE *ro_shape = ro_page + 67u;
        BYTE *ro_pixels = ro_page + 131u;
        fill_padded_pixels(ro_pixels, packed2, w2, h2, pitch2, 0xDDu, 0x47u);

        HwCursorPos pos2 = { adapter_luid, 0u, 29, 41, 1u };
        HwCursorShape shape2 = { 2u, w2, h2, pitch2, ro_pixels };
        memcpy(ro_pos, &pos2, sizeof(pos2));
        memcpy(ro_shape, &shape2, sizeof(shape2));
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(pNtHWCursorUpdatePointer(ro_pos, ro_shape) == NT_STATUS_SUCCESS);
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

        // 2d. Failed updates must not clobber the active pointer state.
        HwCursorShape bad_s = { 3u, 2u, 2u, 8u, px_small };
        HwCursorPos bad_p = { adapter_luid, 0u, 9, 9, 0u };
        CHECK(pNtHWCursorUpdatePointer(NULL, NULL) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad_s) == NT_STATUS_INVALID_PARAMETER);
        bad_s.Type = 1u;
        bad_s.Pixels = rw_guard + PAGE_STRIDE;
        CHECK(pNtHWCursorUpdatePointer(&pos_ok, &bad_s) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pNtHWCursorUpdatePointer(&bad_p, &shape_ok) == NT_STATUS_UNSUCCESSFUL);
        bad_p.Flags = 1u;
        bad_p.VidPnSourceId = num_sources;
        CHECK(pNtHWCursorUpdatePointer(&bad_p, &shape_ok) == NT_STATUS_UNSUCCESSFUL);

        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == 29);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == 41);
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(packed2));

        CHECK(check_shape_exact(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_MASKED_COLOR, w2, h2, packed2) == 0);
    }

    // -----------------------------------------------------------------------
    // 3. Stale generation across DestroyOutputDupl -> idle update -> new context
    // -----------------------------------------------------------------------
    KmtDestroyOutputDupl d;
    memset(&d, 0, sizeof(d));
    d.hAdapter = h_adapter;
    d.VidPnSourceId = 0u;
    d.bDestroyAllContexts = FALSE;
    CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi) == NT_STATUS_NOT_FOUND);
    IDXGIKeyedMutex_Release(km1);
    ID3D11Texture2D_Release(tex1);

    // Update while no OutputDupl context is active succeeds, and must not seed ctx2.
    CHECK(pNtHWCursorUpdatePointer(&pos_ok, &shape_ok) == NT_STATUS_SUCCESS);

    ID3D11Texture2D *tex2 = NULL;
    IDXGIKeyedMutex *km2 = NULL;
    HANDLE h_nt2 = NULL;
    CHECK(create_dupl_surface(dev, mon_w, mon_h, &tex2, &km2, &h_nt2) == 0);
    memset(&c, 0, sizeof(c));
    c.hAdapter = h_adapter;
    c.VidPnSourceId = 0u;
    c.KeyedMutexCount = 1u;
    c.KeyedMutexs[0].hSharedSurfaceNt = h_nt2;
    CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_SUCCESS);
    CHECK(CloseHandle(h_nt2));

    CHECK(IDXGIKeyedMutex_AcquireSync(km2, 1ull, 2000u) == S_OK);
    CHECK(IDXGIKeyedMutex_ReleaseSync(km2, 0ull) == S_OK);
    CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
    CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == 0LL);
    CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
    CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);
    CHECK(check_no_shape(pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter) == 0);
    CHECK(release_dupl_frame(pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km2) == 0);

    // Tight-pitch fast path (Pitch == W * 4) delivers live bytes to ctx2.
    {
        uint8_t tight_src[2u * 2u * 4u];
        uint8_t tight[2u * 2u * 4u];
        fill_padded_pixels(tight_src, tight, 2u, 2u, 8u, 0x00u, 0x91u);
        HwCursorPos pos3 = { adapter_luid, 0u, 5, 7, 1u };
        HwCursorShape shape3 = { 1u, 2u, 2u, 8u, tight_src };
        CHECK(pNtHWCursorUpdatePointer(&pos3, &shape3) == NT_STATUS_SUCCESS);

        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == 5);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == 7);
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(tight));
        CHECK(check_shape_exact(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_COLOR, 2u, 2u, tight) == 0);
    }

    CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);
    IDXGIKeyedMutex_Release(km2);
    ID3D11Texture2D_Release(tex2);

    // -----------------------------------------------------------------------
    // 4. Software cursor mode via NtUserEnableSoftwareCursorForScreenCapture
    //    and a local connected DComposition peer:
    //    - initial real GDI cursor shape metadata suppressed for new dupl
    //    - hardware pointer updates suppressed while in software mode
    //    - delivery restored on disable and on peer disconnect
    //    - queued (accumulated) and unread pending updates retired on switch
    //    - already acquired desktop & pointer frames remain stable across switch
    //    - strict slot/key release ordering (ReleaseSync(0) before ReleaseFrame)
    // -----------------------------------------------------------------------
    {
        const UINT gdi_w = 4u, gdi_h = 3u, gdi_hot_x = 1u, gdi_hot_y = 2u;
        const int gdi_pos_x = 25, gdi_pos_y = 30;
        uint8_t gdi_bgra[4u * 3u * 4u];
        for (UINT y = 0u; y < gdi_h; ++y) {
            for (UINT x = 0u; x < gdi_w; ++x) {
                size_t off = ((size_t)y * gdi_w + (size_t)x) * 4u;
                gdi_bgra[off + 0u] = (uint8_t)(0x12u + x * 0x19u + y * 0x0Du);
                gdi_bgra[off + 1u] = (uint8_t)(0x34u + x * 0x15u + y * 0x1Bu);
                gdi_bgra[off + 2u] = (uint8_t)(0x56u + x * 0x21u + y * 0x07u);
                gdi_bgra[off + 3u] = 0xFFu;
            }
        }
        HCURSOR hcur = NULL;
        CHECK(create_gdi_alpha_cursor(
            pCreateDIBSection, pCreateBitmap, pCreateIconIndirect, pDeleteObject,
            gdi_w, gdi_h, gdi_hot_x, gdi_hot_y, gdi_bgra, &hcur) == 0);
        pSetCursor(hcur);
        CHECK(pSetCursorPos(gdi_pos_x, gdi_pos_y));
        POINT pt = { 0, 0 };
        CHECK(pGetCursorPos(&pt) && pt.x == gdi_pos_x && pt.y == gdi_pos_y);

        // Without a connected local peer, software cursor toggle fails preserving LastError.
        SetLastError(0x67204001u);
        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == FALSE);
        CHECK(GetLastError() == 0x67204001u);

        HANDLE peer = NULL;
        CHECK(pNtDCompositionCreateConnection(TRUE, NULL, &peer) == NT_STATUS_SUCCESS &&
              peer != NULL);

        uint8_t hw_src_a[2u * 2u * 4u], hw_pack_a[2u * 2u * 4u];
        uint8_t hw_src_b[3u * 2u * 4u], hw_pack_b[3u * 2u * 4u];
        uint8_t hw_src_c[2u * 3u * 4u], hw_pack_c[2u * 3u * 4u];
        fill_padded_pixels(hw_src_a, hw_pack_a, 2u, 2u, 8u, 0x00u, 0x23u);
        fill_padded_pixels(hw_src_b, hw_pack_b, 3u, 2u, 12u, 0x00u, 0x57u);
        fill_padded_pixels(hw_src_c, hw_pack_c, 2u, 3u, 8u, 0x00u, 0x8Bu);

        HwCursorPos pos_q1 = { adapter_luid, 0u, 11, 13, 1u };
        HwCursorShape shp_q1 = { 1u, 2u, 2u, 8u, hw_src_a };
        HwCursorPos pos_sup = { adapter_luid, 0u, 17, 19, 1u };
        HwCursorShape shp_sup = { 2u, 3u, 2u, 12u, hw_src_b };
        HwCursorPos pos_r1 = { adapter_luid, 0u, 23, 29, 1u };
        HwCursorShape shp_r1 = { 2u, 3u, 2u, 12u, hw_src_b };
        HwCursorPos pos_q2 = { adapter_luid, 0u, 31, 37, 1u };
        HwCursorShape shp_q2 = { 1u, 2u, 3u, 8u, hw_src_c };
        HwCursorPos pos_unr = { adapter_luid, 0u, 41, 43, 1u };
        HwCursorShape shp_unr = { 1u, 2u, 2u, 8u, hw_src_a };
        HwCursorPos pos_r2 = { adapter_luid, 0u, 47, 53, 1u };
        HwCursorShape shp_r2 = { 1u, 2u, 3u, 8u, hw_src_c };
        HwCursorPos pos_r3 = { adapter_luid, 0u, 59, 61, 1u };
        HwCursorShape shp_r3 = { 2u, 3u, 2u, 12u, hw_src_b };

        // 4a. Positive baseline (software mode OFF) on 2-slot ring:
        //     initial real GDI cursor metadata arrives on slot 0; holding slot 0
        //     keeps the acquired desktop frame stable while a queued HW update is
        //     retired on switching to software mode, and ReleaseSync(0) -> ReleaseFrame
        //     rotates cleanly to slot 1 with no stale signal.
        ID3D11Texture2D *tex_a0 = NULL, *tex_a1 = NULL;
        IDXGIKeyedMutex *km_a0 = NULL, *km_a1 = NULL;
        HANDLE h_a0 = NULL, h_a1 = NULL;
        CHECK(create_dupl_surface(dev, mon_w, mon_h, &tex_a0, &km_a0, &h_a0) == 0);
        CHECK(create_dupl_surface(dev, mon_w, mon_h, &tex_a1, &km_a1, &h_a1) == 0);

        memset(&c, 0, sizeof(c));
        c.hAdapter = h_adapter;
        c.VidPnSourceId = 0u;
        c.KeyedMutexCount = 2u;
        c.KeyedMutexs[0].hSharedSurfaceNt = h_a0;
        c.KeyedMutexs[1].hSharedSurfaceNt = h_a1;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_SUCCESS);
        CHECK(CloseHandle(h_a0) && CloseHandle(h_a1));

        CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 1ull, 2000u) == S_OK);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a1, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        LONGLONG desk_present_ts = fi.FrameInfo.LastPresentTime.QuadPart;
        LONGLONG desk_mouse_ts = fi.FrameInfo.LastMouseUpdateTime.QuadPart;
        CHECK(desk_present_ts > 0LL && desk_mouse_ts > 0LL);
        CHECK(fi.FrameInfo.AccumulatedFrames == 1u);
        CHECK(fi.FrameInfo.TotalMetadataBufferSize == (UINT)sizeof(RECT));
        CHECK(fi.FrameInfo.PointerPosition.Position.x == (LONG)(gdi_pos_x - (int)gdi_hot_x));
        CHECK(fi.FrameInfo.PointerPosition.Position.y == (LONG)(gdi_pos_y - (int)gdi_hot_y));
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(gdi_bgra));
        CHECK(check_shape_exact_hotspot(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_COLOR, gdi_w, gdi_h, (LONG)gdi_hot_x, (LONG)gdi_hot_y, gdi_bgra) == 0);

        // Queue a pending HW pointer update while slot 0 frame is acquired, then enable
        // software cursor mode and send another suppressed HW update.
        CHECK(pNtHWCursorUpdatePointer(&pos_q1, &shp_q1) == NT_STATUS_SUCCESS);
        SetLastError(0x67204002u);
        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == TRUE);
        CHECK(GetLastError() == 0x67204002u);
        CHECK(pNtHWCursorUpdatePointer(&pos_sup, &shp_sup) == NT_STATUS_SUCCESS);

        // Already acquired desktop frame + initial GDI cursor metadata must stay stable.
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastPresentTime.QuadPart == desk_present_ts);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == desk_mouse_ts);
        CHECK(fi.FrameInfo.AccumulatedFrames == 1u);
        CHECK(fi.FrameInfo.TotalMetadataBufferSize == (UINT)sizeof(RECT));
        CHECK(fi.FrameInfo.PointerPosition.Position.x == (LONG)(gdi_pos_x - (int)gdi_hot_x));
        CHECK(fi.FrameInfo.PointerPosition.Position.y == (LONG)(gdi_pos_y - (int)gdi_hot_y));
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(gdi_bgra));
        CHECK(check_shape_exact_hotspot(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_COLOR, gdi_w, gdi_h, (LONG)gdi_hot_x, (LONG)gdi_hot_y, gdi_bgra) == 0);

        // ReleaseSync(0) before ReleaseFrame -> rotates 0 -> 1; queued update was retired.
        CHECK(release_held_frame(
            pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km_a0, 1u) == 0);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a1, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(check_empty_frame(
            pNtGdiDdDDIOutputDuplGetFrameInfo, pNtGdiDdDDIOutputDuplGetPointerShapeData,
            h_adapter) == 0);

        // 4b. Hardware pointer updates (shape + position-only) suppressed while in software mode.
        CHECK(pNtHWCursorUpdatePointer(&pos_sup, &shp_sup) == NT_STATUS_SUCCESS);
        CHECK(pNtHWCursorUpdatePointer(&pos_sup, NULL) == NT_STATUS_SUCCESS);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a1, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(check_empty_frame(
            pNtGdiDdDDIOutputDuplGetFrameInfo, pNtGdiDdDDIOutputDuplGetPointerShapeData,
            h_adapter) == 0);

        // 4c. Restored on disable; already acquired HW pointer frame stays stable while
        //     a second queued HW update is retired on re-enabling software mode.
        SetLastError(0x67204003u);
        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(FALSE) == TRUE);
        CHECK(GetLastError() == 0x67204003u);

        CHECK(pNtHWCursorUpdatePointer(&pos_r1, &shp_r1) == NT_STATUS_SUCCESS);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a1, 1ull, 0u) == S_OK);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        LONGLONG hw_mouse_ts = fi.FrameInfo.LastMouseUpdateTime.QuadPart;
        CHECK(fi.FrameInfo.LastPresentTime.QuadPart == 0LL);
        CHECK(hw_mouse_ts > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == pos_r1.X);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == pos_r1.Y);
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(hw_pack_b));
        CHECK(check_shape_exact(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_MASKED_COLOR, 3u, 2u, hw_pack_b) == 0);

        // Queue pending update while slot 1 is held, then switch to software mode.
        CHECK(pNtHWCursorUpdatePointer(&pos_q2, &shp_q2) == NT_STATUS_SUCCESS);
        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == TRUE);
        CHECK(pNtHWCursorUpdatePointer(&pos_sup, &shp_sup) == NT_STATUS_SUCCESS);

        // Acquired HW pointer frame remains intact.
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastPresentTime.QuadPart == 0LL);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == hw_mouse_ts);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == pos_r1.X);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == pos_r1.Y);
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(hw_pack_b));
        CHECK(check_shape_exact(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_MASKED_COLOR, 3u, 2u, hw_pack_b) == 0);

        // Pointer-only release keeps slot 1; queued update pos_q2 was retired on switch.
        CHECK(release_held_frame(
            pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km_a1, 1u) == 0);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a1, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(check_empty_frame(
            pNtGdiDdDDIOutputDuplGetFrameInfo, pNtGdiDdDDIOutputDuplGetPointerShapeData,
            h_adapter) == 0);

        // 4d. Unread pending HW pointer update (!frame_info_read) retired on switch;
        //     drain the already-signaled slot 1 key back to 0 before ReleaseFrame.
        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(FALSE) == TRUE);
        CHECK(pNtHWCursorUpdatePointer(&pos_unr, &shp_unr) == NT_STATUS_SUCCESS);
        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == TRUE);
        CHECK(check_empty_frame(
            pNtGdiDdDDIOutputDuplGetFrameInfo, pNtGdiDdDDIOutputDuplGetPointerShapeData,
            h_adapter) == 0);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a1, 1ull, 0u) == S_OK);
        CHECK(release_held_frame(
            pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km_a1, 1u) == 0);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_a1, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);

        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);
        IDXGIKeyedMutex_Release(km_a1);
        ID3D11Texture2D_Release(tex_a1);
        IDXGIKeyedMutex_Release(km_a0);
        ID3D11Texture2D_Release(tex_a0);

        // 4e. New 2-slot OutputDupl created while in software mode suppresses initial
        //     real GDI cursor shape metadata (while keeping desktop frame intact),
        //     suppresses HW updates until disabled, then restores HW delivery on disable.
        ID3D11Texture2D *tex_b0 = NULL, *tex_b1 = NULL;
        IDXGIKeyedMutex *km_b0 = NULL, *km_b1 = NULL;
        HANDLE h_b0 = NULL, h_b1 = NULL;
        CHECK(create_dupl_surface(dev, mon_w, mon_h, &tex_b0, &km_b0, &h_b0) == 0);
        CHECK(create_dupl_surface(dev, mon_w, mon_h, &tex_b1, &km_b1, &h_b1) == 0);

        memset(&c, 0, sizeof(c));
        c.hAdapter = h_adapter;
        c.VidPnSourceId = 0u;
        c.KeyedMutexCount = 2u;
        c.KeyedMutexs[0].hSharedSurfaceNt = h_b0;
        c.KeyedMutexs[1].hSharedSurfaceNt = h_b1;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_SUCCESS);
        CHECK(CloseHandle(h_b0) && CloseHandle(h_b1));

        CHECK(IDXGIKeyedMutex_AcquireSync(km_b0, 1ull, 2000u) == S_OK);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_b1, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastPresentTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.AccumulatedFrames == 1u);
        CHECK(fi.FrameInfo.TotalMetadataBufferSize == (UINT)sizeof(RECT));
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == 0);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == 0);
        CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);
        CHECK(check_no_shape(pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter) == 0);

        CHECK(release_held_frame(
            pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km_b0, 1u) == 0);
        CHECK(pNtHWCursorUpdatePointer(&pos_sup, &shp_sup) == NT_STATUS_SUCCESS);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_b1, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(check_empty_frame(
            pNtGdiDdDDIOutputDuplGetFrameInfo, pNtGdiDdDDIOutputDuplGetPointerShapeData,
            h_adapter) == 0);

        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(FALSE) == TRUE);
        CHECK(pNtHWCursorUpdatePointer(&pos_r2, &shp_r2) == NT_STATUS_SUCCESS);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_b1, 1ull, 0u) == S_OK);
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == pos_r2.X);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == pos_r2.Y);
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(hw_pack_c));
        CHECK(check_shape_exact(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_COLOR, 2u, 3u, hw_pack_c) == 0);
        CHECK(release_held_frame(
            pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km_b1, 1u) == 0);

        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);
        IDXGIKeyedMutex_Release(km_b1);
        ID3D11Texture2D_Release(tex_b1);
        IDXGIKeyedMutex_Release(km_b0);
        ID3D11Texture2D_Release(tex_b0);

        // 4f. Peer disconnect resets active software cursor mode and restores both
        //     initial real GDI cursor metadata on a new dupl and HW pointer updates.
        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == TRUE);
        CHECK(pNtDCompositionDestroyConnection(peer) == NT_STATUS_SUCCESS);
        peer = NULL;
        CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == FALSE);

        ID3D11Texture2D *tex_c0 = NULL;
        IDXGIKeyedMutex *km_c0 = NULL;
        HANDLE h_c0 = NULL;
        CHECK(create_dupl_surface(dev, mon_w, mon_h, &tex_c0, &km_c0, &h_c0) == 0);

        memset(&c, 0, sizeof(c));
        c.hAdapter = h_adapter;
        c.VidPnSourceId = 0u;
        c.KeyedMutexCount = 1u;
        c.KeyedMutexs[0].hSharedSurfaceNt = h_c0;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_SUCCESS);
        CHECK(CloseHandle(h_c0));

        CHECK(IDXGIKeyedMutex_AcquireSync(km_c0, 1ull, 2000u) == S_OK);
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastPresentTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == (LONG)(gdi_pos_x - (int)gdi_hot_x));
        CHECK(fi.FrameInfo.PointerPosition.Position.y == (LONG)(gdi_pos_y - (int)gdi_hot_y));
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(gdi_bgra));
        CHECK(check_shape_exact_hotspot(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_COLOR, gdi_w, gdi_h, (LONG)gdi_hot_x, (LONG)gdi_hot_y, gdi_bgra) == 0);
        CHECK(release_held_frame(
            pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km_c0, 0u) == 0);

        CHECK(pNtHWCursorUpdatePointer(&pos_r3, &shp_r3) == NT_STATUS_SUCCESS);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_c0, 1ull, 0u) == S_OK);
        CHECK(get_frame_info_unaligned(pNtGdiDdDDIOutputDuplGetFrameInfo, h_adapter, &fi) == 0);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == pos_r3.X);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == pos_r3.Y);
        CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == (UINT)sizeof(hw_pack_b));
        CHECK(check_shape_exact(
            pNtGdiDdDDIOutputDuplGetPointerShapeData, h_adapter,
            OUTDUPL_SHAPE_MASKED_COLOR, 3u, 2u, hw_pack_b) == 0);
        CHECK(release_held_frame(
            pNtGdiDdDDIOutputDuplReleaseFrame, h_adapter, km_c0, 0u) == 0);

        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);
        IDXGIKeyedMutex_Release(km_c0);
        ID3D11Texture2D_Release(tex_c0);

        pSetCursor(NULL);
        CHECK(pDestroyCursor(hcur));
    }
    ID3D11DeviceContext_Release(dctx);
    ID3D11Device_Release(dev);
    CHECK(pNtGdiDdDDICloseAdapter(&h_adapter) == NT_STATUS_SUCCESS);
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(rw_guard, 0u, MEM_RELEASE));

    puts("PASS zero_cursor672");
    return 0;
}
