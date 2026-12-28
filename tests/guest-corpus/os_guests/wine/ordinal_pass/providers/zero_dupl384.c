// Verified Win64 dynamic guest regression for the six live win32u output
// duplication syscalls (first-frame live D3D11 keyed NT BGRA Texture2D and
// initial-frame guest cursor snapshot scope):
//   - NtGdiDdDDICreateOutputDupl
//   - NtGdiDdDDIDestroyOutputDupl
//   - NtGdiDdDDIOutputDuplGetFrameInfo
//   - NtGdiDdDDIOutputDuplGetMetaData
//   - NtGdiDdDDIOutputDuplGetPointerShapeData
//   - NtGdiDdDDIOutputDuplReleaseFrame
//
// Link requirements: none (default CRT + kernel32 only). win32u.dll, d3d11.dll,
// user32.dll, and gdi32.dll are resolved dynamically via LoadLibraryW and
// GetProcAddress, and COM IIDs are defined statically.
#define COBJMACROS
#define CINTERFACE
#undef _WIN32_WINNT
#include "check.h"
#include <d3d11.h>
#include <d3d11_1.h>
#include <dxgi.h>
#include <dxgi1_2.h>
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define NT_STATUS_SUCCESS                     ((LONG)0x00000000L)
#define NT_STATUS_INVALID_HANDLE              ((LONG)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER           ((LONG)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED               ((LONG)0xC0000022L)
#define NT_STATUS_BUFFER_TOO_SMALL            ((LONG)0xC0000023L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH        ((LONG)0xC0000024L)
#define NT_STATUS_NOT_FOUND                   ((LONG)0xC0000225L)
#define NT_STATUS_ALREADY_REGISTERED          ((LONG)0xC0000718L)
#define NT_STATUS_GRAPHICS_INVALID_VIDPN_SRC  ((LONG)0xC01E0304L)

#define OUTPUTDUPL_METADATATYPE_DIRTY_RECTS        0
#define OUTPUTDUPL_METADATATYPE_MOVE_RECTS         1

#define OUTPUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME   1u
#define OUTPUTDUPL_POINTER_SHAPE_TYPE_COLOR        2u
#define OUTPUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR 4u

#define CURSOR_W           4u
#define CURSOR_H           5u
#define CURSOR_HOT_X       1u
#define CURSOR_HOT_Y       2u
#define CURSOR_PITCH       (CURSOR_W * 4u)
#define CURSOR_SHAPE_BYTES (CURSOR_W * CURSOR_H * 4u)

#define KEYED_NT_MISC_FLAGS \
    ((UINT)(D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX | D3D11_RESOURCE_MISC_SHARED_NTHANDLE))

_Static_assert(KEYED_NT_MISC_FLAGS == 0x900u,
    "SHARED_KEYEDMUTEX | SHARED_NTHANDLE must equal 0x900");

// Explicit COM IIDs matching Windows SDK headers (avoids -luuid dependency).
static const GUID kIID_ID3D11Device1 = {
    0xa04bfb29u, 0x08efu, 0x43d6u, { 0xa4, 0x9c, 0xa9, 0xbd, 0xbd, 0xcb, 0xe6, 0x86 }
};
static const GUID kIID_ID3D11Texture2D = {
    0x6f15aaf2u, 0xd208u, 0x4e89u, { 0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c }
};
static const GUID kIID_IDXGIResource1 = {
    0x30961379u, 0x4609u, 0x4a41u, { 0x99, 0x8e, 0x54, 0xfe, 0x56, 0x7e, 0xe0, 0xc1 }
};
static const GUID kIID_IDXGIKeyedMutex = {
    0x9d8e1289u, 0xd7b3u, 0x465fu, { 0x81, 0x26, 0x25, 0x0e, 0x34, 0x9a, 0xf8, 0x5d }
};

typedef LONG (WINAPI *PFN_KmtMut)(void *);
typedef LONG (WINAPI *PFN_KmtConst)(const void *);

typedef int     (WINAPI *PFN_GetSystemMetrics)(int);
typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef HDC     (WINAPI *PFN_GetWindowDC)(HWND);
typedef int     (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HICON   (WINAPI *PFN_CreateIconIndirect)(PICONINFO);
typedef BOOL    (WINAPI *PFN_DestroyCursor)(HCURSOR);
typedef HCURSOR (WINAPI *PFN_SetCursor)(HCURSOR);
typedef BOOL    (WINAPI *PFN_SetCursorPos)(int, int);

typedef HBRUSH  (WINAPI *PFN_CreateSolidBrush)(COLORREF);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *PFN_PatBlt)(HDC, int, int, int, int, DWORD);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef HBITMAP (WINAPI *PFN_CreateDIBSection)(
    HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HBITMAP (WINAPI *PFN_CreateBitmap)(int, int, UINT, UINT, const void *);

// ---------------------------------------------------------------------------
// Exact Windows WDK / SDK x64 D3DKMT packet layouts
// ---------------------------------------------------------------------------

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} KmtAdapterInfo;

typedef struct {
    UINT64 filter;
    UINT count;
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
    UINT                    hAdapter;                // +0x00
    UINT                    VidPnSourceId;           // +0x04
    UINT                    KeyedMutexCount;         // +0x08
    UINT                    RequiredKeyedMutexCount; // +0x0c
    KmtOutputDuplKeyedMutex KeyedMutexs[3];          // +0x10..+0x28
    UINT                    Flags;                   // +0x28
    UINT                    _pad;                    // +0x2c
} KmtCreateOutputDupl;

typedef struct {
    UINT hAdapter;            // +0x00
    UINT VidPnSourceId;       // +0x04
    BOOL bDestroyAllContexts; // +0x08
} KmtDestroyOutputDupl;

typedef struct {
    POINT Position; // +0x00
    BOOL  Visible;  // +0x08
} KmtOutputDuplPointerPosition;

typedef struct {
    LARGE_INTEGER                LastPresentTime;           // +0x00
    LARGE_INTEGER                LastMouseUpdateTime;       // +0x08
    UINT                         AccumulatedFrames;         // +0x10
    BOOL                         RectsCoalesced;            // +0x14
    BOOL                         ProtectedContentMaskedOut; // +0x18
    KmtOutputDuplPointerPosition PointerPosition;           // +0x1c
    UINT                         TotalMetadataBufferSize;   // +0x28
    UINT                         PointerShapeBufferSize;    // +0x2c
} KmtOutputDuplFrameInfo;

typedef struct {
    UINT                   hAdapter;      // +0x00
    UINT                   VidPnSourceId; // +0x04
    KmtOutputDuplFrameInfo FrameInfo;     // +0x08
} KmtOutputDuplGetFrameInfo;

typedef struct {
    UINT  hAdapter;           // +0x00
    UINT  VidPnSourceId;      // +0x04
    INT   Type;               // +0x08
    UINT  BufferSizeSupplied; // +0x0c
    void *pBuffer;            // +0x10
    UINT  BufferSizeRequired; // +0x18
    UINT  _pad;               // +0x1c
} KmtOutputDuplMetaData;

typedef struct {
    POINT SourcePoint; // +0x00
    RECT  DestRect;    // +0x08
} KmtMoveRect;

typedef struct {
    UINT hAdapter;        // +0x00
    UINT VidPnSourceId;   // +0x04
    UINT NextKeyMutexIdx; // +0x08
} KmtOutputDuplReleaseFrame;

typedef struct {
    UINT  Type;    // +0x00 (packet +0x1c)
    UINT  Width;   // +0x04 (packet +0x20)
    UINT  Height;  // +0x08 (packet +0x24)
    UINT  Pitch;   // +0x0c (packet +0x28)
    POINT HotSpot; // +0x10 (packet +0x2c..+0x34)
} KmtOutduplPointerShapeInfo;

typedef struct {
    UINT                       hAdapter;           // +0x00
    UINT                       VidPnSourceId;      // +0x04
    UINT                       BufferSizeSupplied; // +0x08
    UINT                       _pad0;              // +0x0c
    void                      *pShapeBuffer;       // +0x10
    UINT                       BufferSizeRequired; // +0x18
    KmtOutduplPointerShapeInfo ShapeInfo;          // +0x1c..+0x34
    UINT                       _pad1;              // +0x34..+0x38
} KmtOutputDuplGetPointerShapeData;

_Static_assert(sizeof(KmtAdapterInfo) == 20, "D3DKMT_ADAPTERINFO size");
_Static_assert(sizeof(KmtEnumAdapters3) == 24, "D3DKMT_ENUMADAPTERS3 size");
_Static_assert(sizeof(KmtOpenAdapterFromLuid) == 12, "D3DKMT_OPENADAPTERFROMLUID size");
_Static_assert(sizeof(KmtOutputDuplKeyedMutex) == 8, "D3DKMT_OUTPUTDUPL_KEYEDMUTEX size");

_Static_assert(sizeof(KmtCreateOutputDupl) == 0x30, "D3DKMT_CREATE_OUTPUTDUPL size");
_Static_assert(offsetof(KmtCreateOutputDupl, hAdapter) == 0x00, "Create.hAdapter");
_Static_assert(offsetof(KmtCreateOutputDupl, VidPnSourceId) == 0x04, "Create.VidPnSourceId");
_Static_assert(offsetof(KmtCreateOutputDupl, KeyedMutexCount) == 0x08, "Create.KeyedMutexCount");
_Static_assert(offsetof(KmtCreateOutputDupl, RequiredKeyedMutexCount) == 0x0c, "Create.RequiredKeyedMutexCount");
_Static_assert(offsetof(KmtCreateOutputDupl, KeyedMutexs) == 0x10, "Create.KeyedMutexs");
_Static_assert(offsetof(KmtCreateOutputDupl, Flags) == 0x28, "Create.Flags");

_Static_assert(sizeof(KmtDestroyOutputDupl) == 0x0c, "D3DKMT_DESTROY_OUTPUTDUPL size");
_Static_assert(offsetof(KmtDestroyOutputDupl, bDestroyAllContexts) == 0x08, "Destroy.bDestroyAllContexts");

_Static_assert(sizeof(KmtOutputDuplPointerPosition) == 0x0c, "D3DKMT_OUTPUTDUPL_POINTER_POSITION size");
_Static_assert(sizeof(KmtOutputDuplFrameInfo) == 0x30, "D3DKMT_OUTPUTDUPL_FRAMEINFO size");
_Static_assert(sizeof(KmtOutputDuplGetFrameInfo) == 0x38, "D3DKMT_OUTPUTDUPL_GET_FRAMEINFO size");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo) == 0x08, "GetFrameInfo.FrameInfo");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.LastPresentTime) == 0x08, "LastPresentTime");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.LastMouseUpdateTime) == 0x10, "LastMouseUpdateTime");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.AccumulatedFrames) == 0x18, "AccumulatedFrames");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.RectsCoalesced) == 0x1c, "RectsCoalesced");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.ProtectedContentMaskedOut) == 0x20, "ProtectedContentMaskedOut");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.PointerPosition.Position.x) == 0x24, "PointerPosition.x");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.PointerPosition.Position.y) == 0x28, "PointerPosition.y");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.PointerPosition.Visible) == 0x2c, "PointerPosition.Visible");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.TotalMetadataBufferSize) == 0x30, "TotalMetadataBufferSize");
_Static_assert(offsetof(KmtOutputDuplGetFrameInfo, FrameInfo.PointerShapeBufferSize) == 0x34, "PointerShapeBufferSize");

_Static_assert(sizeof(KmtOutputDuplMetaData) == 0x20, "D3DKMT_OUTPUTDUPL_METADATA size");
_Static_assert(offsetof(KmtOutputDuplMetaData, Type) == 0x08, "MetaData.Type");
_Static_assert(offsetof(KmtOutputDuplMetaData, BufferSizeSupplied) == 0x0c, "MetaData.BufferSizeSupplied");
_Static_assert(offsetof(KmtOutputDuplMetaData, pBuffer) == 0x10, "MetaData.pBuffer");
_Static_assert(offsetof(KmtOutputDuplMetaData, BufferSizeRequired) == 0x18, "MetaData.BufferSizeRequired");
_Static_assert(sizeof(KmtMoveRect) == 24, "D3DKMT_MOVE_RECT size");

_Static_assert(sizeof(KmtOutputDuplReleaseFrame) == 0x0c, "D3DKMT_OUTPUTDUPL_RELEASE_FRAME size");
_Static_assert(offsetof(KmtOutputDuplReleaseFrame, NextKeyMutexIdx) == 0x08, "ReleaseFrame.NextKeyMutexIdx");

_Static_assert(sizeof(KmtOutduplPointerShapeInfo) == 0x18, "D3DKMT_OUTDUPL_POINTER_SHAPE_INFO size");
_Static_assert(sizeof(KmtOutputDuplGetPointerShapeData) == 0x38, "D3DKMT_OUTPUTDUPL_GET_POINTER_SHAPE_DATA size");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, hAdapter) == 0x00, "GetPointerShapeData.hAdapter");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, VidPnSourceId) == 0x04, "GetPointerShapeData.VidPnSourceId");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, BufferSizeSupplied) == 0x08, "GetPointerShapeData.BufferSizeSupplied");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, pShapeBuffer) == 0x10, "GetPointerShapeData.pShapeBuffer");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, BufferSizeRequired) == 0x18, "GetPointerShapeData.BufferSizeRequired");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, ShapeInfo) == 0x1c, "GetPointerShapeData.ShapeInfo");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, ShapeInfo.Type) == 0x1c, "GetPointerShapeData.ShapeInfo.Type");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, ShapeInfo.Width) == 0x20, "GetPointerShapeData.ShapeInfo.Width");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, ShapeInfo.Height) == 0x24, "GetPointerShapeData.ShapeInfo.Height");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, ShapeInfo.Pitch) == 0x28, "GetPointerShapeData.ShapeInfo.Pitch");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, ShapeInfo.HotSpot.x) == 0x2c, "GetPointerShapeData.ShapeInfo.HotSpot.x");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, ShapeInfo.HotSpot.y) == 0x30, "GetPointerShapeData.ShapeInfo.HotSpot.y");
_Static_assert(offsetof(KmtOutputDuplGetPointerShapeData, _pad1) == 0x34, "GetPointerShapeData._pad1");

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

static int is_bad_vidpn_status(LONG st) {
    return st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_GRAPHICS_INVALID_VIDPN_SRC;
}

static void fill_sentinel_shape_info(KmtOutduplPointerShapeInfo *si) {
    si->Type = 0x11111111u;
    si->Width = 0x22222222u;
    si->Height = 0x33333333u;
    si->Pitch = 0x44444444u;
    si->HotSpot.x = 0x55555555L;
    si->HotSpot.y = 0x66666666L;
}

static int shape_info_is_sentinel(const KmtOutduplPointerShapeInfo *si) {
    return si->Type == 0x11111111u
        && si->Width == 0x22222222u
        && si->Height == 0x33333333u
        && si->Pitch == 0x44444444u
        && si->HotSpot.x == 0x55555555L
        && si->HotSpot.y == 0x66666666L;
}

static int create_shared_tex2d(
    ID3D11Device *dev,
    UINT width,
    UINT height,
    DXGI_FORMAT fmt,
    UINT misc_flags,
    DWORD share_access,
    ID3D11Texture2D **out_tex,
    IDXGIKeyedMutex **out_km,
    HANDLE *out_nt
) {
    *out_tex = NULL;
    if (out_km != NULL) {
        *out_km = NULL;
    }
    *out_nt = NULL;

    D3D11_TEXTURE2D_DESC td;
    memset(&td, 0, sizeof(td));
    td.Width = width;
    td.Height = height;
    td.MipLevels = 1u;
    td.ArraySize = 1u;
    td.Format = fmt;
    td.SampleDesc.Count = 1u;
    td.SampleDesc.Quality = 0u;
    td.Usage = D3D11_USAGE_DEFAULT;
    td.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
    td.CPUAccessFlags = 0u;
    td.MiscFlags = misc_flags;

    ID3D11Texture2D *tex = NULL;
    CHECK(ID3D11Device_CreateTexture2D(dev, &td, NULL, &tex) == S_OK && tex != NULL);

    IDXGIResource1 *res1 = NULL;
    CHECK(ID3D11Texture2D_QueryInterface(tex, &kIID_IDXGIResource1, (void **)&res1) == S_OK);
    CHECK(res1 != NULL);

    HANDLE h_nt = NULL;
    CHECK(IDXGIResource1_CreateSharedHandle(res1, NULL, share_access, NULL, &h_nt) == S_OK);
    CHECK(h_nt != NULL);
    IDXGIResource1_Release(res1);

    if (out_km != NULL) {
        IDXGIKeyedMutex *km = NULL;
        CHECK(ID3D11Texture2D_QueryInterface(tex, &kIID_IDXGIKeyedMutex, (void **)&km) == S_OK);
        CHECK(km != NULL);
        *out_km = km;
    }

    *out_tex = tex;
    *out_nt = h_nt;
    return 0;
}

static HWND make_painted_window(
    PFN_RegisterClassExW pReg,
    PFN_CreateWindowExW pCreate,
    PFN_GetWindowDC pGetWindowDC,
    PFN_ReleaseDC pReleaseDC,
    PFN_DefWindowProcW pDefProc,
    PFN_CreateSolidBrush pBrush,
    PFN_SelectObject pSelect,
    PFN_PatBlt pPatBlt,
    PFN_DeleteObject pDelObj,
    const WCHAR *cls,
    int x, int y, int w, int h,
    COLORREF color
) {
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = pDefProc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = cls;
    if (!pReg(&wc)) {
        fprintf(stderr, "FAIL: RegisterClassExW err=%lu\n", GetLastError());
        ExitProcess(1);
    }

    HWND hwnd = pCreate(
        0u, cls, L"", WS_POPUP | WS_VISIBLE,
        x, y, w, h, NULL, NULL, wc.hInstance, NULL);
    if (!hwnd) {
        fprintf(stderr, "FAIL: CreateWindowExW err=%lu\n", GetLastError());
        ExitProcess(1);
    }

    HDC hdc = pGetWindowDC(hwnd);
    if (!hdc) {
        fprintf(stderr, "FAIL: GetWindowDC err=%lu\n", GetLastError());
        ExitProcess(1);
    }

    HBRUSH br = pBrush(color);
    if (!br) {
        fprintf(stderr, "FAIL: CreateSolidBrush err=%lu\n", GetLastError());
        ExitProcess(1);
    }
    HGDIOBJ old = pSelect(hdc, br);
    if (!pPatBlt(hdc, 0, 0, w, h, PATCOPY)) {
        fprintf(stderr, "FAIL: PatBlt err=%lu\n", GetLastError());
        ExitProcess(1);
    }
    pSelect(hdc, old);
    pDelObj(br);
    pReleaseDC(hwnd, hdc);
    return hwnd;
}

typedef struct {
    IDXGIKeyedMutex *km;
    HANDLE ready_ev;
    HRESULT hr;
} AbandonWaitCtx;

static DWORD WINAPI abandon_waiter_proc(LPVOID arg) {
    AbandonWaitCtx *ctx = (AbandonWaitCtx *)arg;
    SetEvent(ctx->ready_ev);
    ctx->hr = IDXGIKeyedMutex_AcquireSync(ctx->km, 1ull, 5000u);
    return 0u;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE d3d11  = LoadLibraryW(L"d3d11.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE gdi32  = LoadLibraryW(L"gdi32.dll");
    CHECK(win32u != NULL && is_port_builtin(win32u));
    CHECK(d3d11 != NULL && is_port_builtin(d3d11));
    CHECK(user32 != NULL && gdi32 != NULL);

    // Bind the 6 scoped OutputDupl operations.
    BIND(win32u, NtGdiDdDDICreateOutputDupl, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIDestroyOutputDupl, PFN_KmtConst);
    BIND(win32u, NtGdiDdDDIOutputDuplGetFrameInfo, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIOutputDuplGetMetaData, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIOutputDuplGetPointerShapeData, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIOutputDuplReleaseFrame, PFN_KmtMut);

    // Adapter discovery helpers.
    BIND(win32u, NtDxgkEnumAdapters3, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIOpenAdapterFromLuid, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDICloseAdapter, PFN_KmtConst);

    // Headless GPU D3D11 entry point.
    BIND(d3d11, D3D11CreateDevice, PFN_D3D11_CREATE_DEVICE);

    // User32 / GDI32 helpers for virtual monitor size, live painted windows, and custom cursor.
    BIND(user32, GetSystemMetrics, PFN_GetSystemMetrics);
    BIND(user32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, GetWindowDC, PFN_GetWindowDC);
    BIND(user32, ReleaseDC, PFN_ReleaseDC);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(user32, CreateIconIndirect, PFN_CreateIconIndirect);
    BIND(user32, DestroyCursor, PFN_DestroyCursor);
    BIND(user32, SetCursor, PFN_SetCursor);
    BIND(user32, SetCursorPos, PFN_SetCursorPos);

    BIND(gdi32, CreateSolidBrush, PFN_CreateSolidBrush);
    BIND(gdi32, SelectObject, PFN_SelectObject);
    BIND(gdi32, PatBlt, PFN_PatBlt);
    BIND(gdi32, DeleteObject, PFN_DeleteObject);
    BIND(gdi32, CreateDIBSection, PFN_CreateDIBSection);
    BIND(gdi32, CreateBitmap, PFN_CreateBitmap);

    // Guard-page fixtures (0x4000 stride for Apple Silicon 16 KiB pages).
    BYTE *rw_guard = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(rw_guard != NULL && ro_page != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(rw_guard + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // -----------------------------------------------------------------------
    // 1. NULL, guard-page, and straddling packet rejections + LastError check
    // -----------------------------------------------------------------------
    SetLastError(0x13572468u);
    CHECK(pNtGdiDdDDICreateOutputDupl(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIDestroyOutputDupl(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetMetaData(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(NULL) == NT_STATUS_INVALID_PARAMETER);

    CHECK(pNtGdiDdDDICreateOutputDupl(rw_guard + PAGE_STRIDE) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIDestroyOutputDupl(rw_guard + PAGE_STRIDE) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(rw_guard + PAGE_STRIDE) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetMetaData(rw_guard + PAGE_STRIDE) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(rw_guard + PAGE_STRIDE) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(rw_guard + PAGE_STRIDE) == NT_STATUS_INVALID_PARAMETER);

    CHECK(pNtGdiDdDDICreateOutputDupl(rw_guard + PAGE_STRIDE - 4u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIDestroyOutputDupl(rw_guard + PAGE_STRIDE - 4u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(rw_guard + PAGE_STRIDE - 4u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetMetaData(rw_guard + PAGE_STRIDE - 4u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(rw_guard + PAGE_STRIDE - 4u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(rw_guard + PAGE_STRIDE - 4u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x13572468u);

    // -----------------------------------------------------------------------
    // 2. Discover live guest adapter, virtual monitor size, and pre-create rules
    // -----------------------------------------------------------------------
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

    // Invalid adapter asymmetry: Create -> INVALID_PARAMETER; others -> NOT_FOUND.
    {
        KmtCreateOutputDupl c;
        memset(&c, 0, sizeof(c));
        c.hAdapter = 0u;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_INVALID_PARAMETER);
        c.hAdapter = 0x40FF0000u;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_INVALID_PARAMETER);

        KmtDestroyOutputDupl d;
        memset(&d, 0, sizeof(d));
        d.hAdapter = 0x40FF0000u;
        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_NOT_FOUND);

        KmtOutputDuplGetFrameInfo fi;
        memset(&fi, 0, sizeof(fi));
        fi.hAdapter = 0x40FF0000u;
        CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi) == NT_STATUS_NOT_FOUND);

        KmtOutputDuplMetaData md;
        memset(&md, 0, sizeof(md));
        md.hAdapter = 0x40FF0000u;
        md.Type = OUTPUTDUPL_METADATATYPE_DIRTY_RECTS;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_NOT_FOUND);

        KmtOutputDuplGetPointerShapeData ps;
        memset(&ps, 0, sizeof(ps));
        ps.hAdapter = 0x40FF0000u;
        CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps) == NT_STATUS_NOT_FOUND);

        KmtOutputDuplReleaseFrame rf;
        memset(&rf, 0, sizeof(rf));
        rf.hAdapter = 0x40FF0000u;
        CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(&rf) == NT_STATUS_NOT_FOUND);
    }

    // Out-of-range VidPnSourceId on all 6 operations.
    {
        KmtCreateOutputDupl c;
        memset(&c, 0, sizeof(c));
        c.hAdapter = h_adapter;
        c.VidPnSourceId = num_sources;
        CHECK(is_bad_vidpn_status(pNtGdiDdDDICreateOutputDupl(&c)));

        KmtDestroyOutputDupl d;
        memset(&d, 0, sizeof(d));
        d.hAdapter = h_adapter;
        d.VidPnSourceId = num_sources;
        CHECK(is_bad_vidpn_status(pNtGdiDdDDIDestroyOutputDupl(&d)));

        KmtOutputDuplGetFrameInfo fi;
        memset(&fi, 0, sizeof(fi));
        fi.hAdapter = h_adapter;
        fi.VidPnSourceId = num_sources;
        CHECK(is_bad_vidpn_status(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi)));

        KmtOutputDuplMetaData md;
        memset(&md, 0, sizeof(md));
        md.hAdapter = h_adapter;
        md.VidPnSourceId = num_sources;
        md.Type = OUTPUTDUPL_METADATATYPE_DIRTY_RECTS;
        CHECK(is_bad_vidpn_status(pNtGdiDdDDIOutputDuplGetMetaData(&md)));

        KmtOutputDuplGetPointerShapeData ps;
        memset(&ps, 0, sizeof(ps));
        ps.hAdapter = h_adapter;
        ps.VidPnSourceId = num_sources;
        CHECK(is_bad_vidpn_status(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps)));

        KmtOutputDuplReleaseFrame rf;
        memset(&rf, 0, sizeof(rf));
        rf.hAdapter = h_adapter;
        rf.VidPnSourceId = num_sources;
        CHECK(is_bad_vidpn_status(pNtGdiDdDDIOutputDuplReleaseFrame(&rf)));
    }

    // Valid (hAdapter, 0) with no active context: query/release -> NOT_FOUND, destroy -> idempotent SUCCESS.
    {
        KmtOutputDuplGetFrameInfo fi;
        memset(&fi, 0, sizeof(fi));
        fi.hAdapter = h_adapter;
        CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi) == NT_STATUS_NOT_FOUND);

        KmtOutputDuplMetaData md;
        memset(&md, 0, sizeof(md));
        md.hAdapter = h_adapter;
        md.Type = OUTPUTDUPL_METADATATYPE_DIRTY_RECTS;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_NOT_FOUND);

        KmtOutputDuplGetPointerShapeData ps;
        memset(&ps, 0, sizeof(ps));
        ps.hAdapter = h_adapter;
        CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps) == NT_STATUS_NOT_FOUND);

        KmtOutputDuplReleaseFrame rf;
        memset(&rf, 0, sizeof(rf));
        rf.hAdapter = h_adapter;
        CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(&rf) == NT_STATUS_NOT_FOUND);

        KmtDestroyOutputDupl d;
        memset(&d, 0, sizeof(d));
        d.hAdapter = h_adapter;
        d.bDestroyAllContexts = FALSE;
        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);
        d.bDestroyAllContexts = TRUE;
        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);
    }

    // Probe-only Create (KeyedMutexCount == 0): unaligned +1 buffer, guard bytes,
    // ignores KeyedMutexs[], writes RequiredKeyedMutexCount == 1, does NOT create context.
    {
        BYTE raw[sizeof(KmtCreateOutputDupl) + 2u];
        memset(raw, 0x5Au, sizeof(raw));
        KmtCreateOutputDupl probe;
        memset(&probe, 0, sizeof(probe));
        probe.hAdapter = h_adapter;
        probe.VidPnSourceId = 0u;
        probe.KeyedMutexCount = 0u;
        probe.RequiredKeyedMutexCount = 0xDEADBEEFu;
        probe.KeyedMutexs[0].hSharedSurfaceNt = (HANDLE)(uintptr_t)0xBAADF00Du;
        probe.Flags = 0u;
        probe._pad = 0xA1B2C3D4u;
        memcpy(raw + 1u, &probe, sizeof(probe));

        CHECK(pNtGdiDdDDICreateOutputDupl(raw + 1u) == NT_STATUS_SUCCESS);
        CHECK(raw[0] == 0x5Au && raw[sizeof(raw) - 1u] == 0x5Au);
        memcpy(&probe, raw + 1u, sizeof(probe));
        CHECK(probe.RequiredKeyedMutexCount == 1u);
        CHECK(probe.KeyedMutexs[0].hSharedSurfaceNt == (HANDLE)(uintptr_t)0xBAADF00Du);
        CHECK(probe._pad == 0xA1B2C3D4u);

        // CompositionUiCaptureOnly = 1 also succeeds in composited desktop mode.
        probe.RequiredKeyedMutexCount = 0xCAFEBABEu;
        probe.Flags = 1u;
        CHECK(pNtGdiDdDDICreateOutputDupl(&probe) == NT_STATUS_SUCCESS);
        CHECK(probe.RequiredKeyedMutexCount == 1u);

        // KeyedMutexCount > 3 rejected.
        probe.KeyedMutexCount = 4u;
        CHECK(pNtGdiDdDDICreateOutputDupl(&probe) == NT_STATUS_INVALID_PARAMETER);
        probe.KeyedMutexCount = 0xFFFFFFFFu;
        CHECK(pNtGdiDdDDICreateOutputDupl(&probe) == NT_STATUS_INVALID_PARAMETER);

        // Read-only packet page rejected on Create (output +0x0c unwritable).
        KmtCreateOutputDupl ro_probe;
        memset(&ro_probe, 0, sizeof(ro_probe));
        ro_probe.hAdapter = h_adapter;
        ro_probe.VidPnSourceId = 0u;
        ro_probe.KeyedMutexCount = 0u;
        memcpy(ro_page, &ro_probe, sizeof(ro_probe));
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(pNtGdiDdDDICreateOutputDupl(ro_page) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

        // Probe must not have created a context.
        KmtOutputDuplGetFrameInfo fi;
        memset(&fi, 0, sizeof(fi));
        fi.hAdapter = h_adapter;
        CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi) == NT_STATUS_NOT_FOUND);
    }

    // -----------------------------------------------------------------------
    // 3. Create two real headless GPU D3D11 devices and test handle/surface rejections
    // -----------------------------------------------------------------------
    const D3D_FEATURE_LEVEL fl_req = D3D_FEATURE_LEVEL_11_0;
    D3D_FEATURE_LEVEL fl_a = (D3D_FEATURE_LEVEL)0;
    D3D_FEATURE_LEVEL fl_b = (D3D_FEATURE_LEVEL)0;
    ID3D11Device *dev_a = NULL;
    ID3D11DeviceContext *ctx_a = NULL;
    ID3D11Device *dev_b = NULL;
    ID3D11DeviceContext *ctx_b = NULL;
    ID3D11Device1 *dev1_b = NULL;

    CHECK(pD3D11CreateDevice(
        NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        &fl_req, 1u, D3D11_SDK_VERSION, &dev_a, &fl_a, &ctx_a) == S_OK);
    CHECK(dev_a != NULL && ctx_a != NULL && fl_a == D3D_FEATURE_LEVEL_11_0);

    CHECK(pD3D11CreateDevice(
        NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        &fl_req, 1u, D3D11_SDK_VERSION, &dev_b, &fl_b, &ctx_b) == S_OK);
    CHECK(dev_b != NULL && ctx_b != NULL && fl_b == D3D_FEATURE_LEVEL_11_0);
    CHECK(ID3D11Device_QueryInterface(dev_b, &kIID_ID3D11Device1, (void **)&dev1_b) == S_OK);
    CHECK(dev1_b != NULL);

    // Reject NULL, bogus, wrong-type, non-keyed, wrong-access, wrong-size, wrong-format, closed handles.
    {
        KmtCreateOutputDupl c;
        memset(&c, 0, sizeof(c));
        c.hAdapter = h_adapter;
        c.VidPnSourceId = 0u;
        c.KeyedMutexCount = 1u;

        // NULL and bogus NT handle.
        c.KeyedMutexs[0].hSharedSurfaceNt = NULL;
        LONG st_null = pNtGdiDdDDICreateOutputDupl(&c);
        CHECK(st_null == NT_STATUS_INVALID_HANDLE || st_null == NT_STATUS_INVALID_PARAMETER);

        c.KeyedMutexs[0].hSharedSurfaceNt = (HANDLE)(uintptr_t)0xDEADBEEFu;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_INVALID_HANDLE);

        // Wrong NT object type (Event).
        HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ev != NULL);
        c.KeyedMutexs[0].hSharedSurfaceNt = ev;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_OBJECT_TYPE_MISMATCH);
        CHECK(CloseHandle(ev));

        // Non-keyed NT shared Texture2D (SHARED | SHARED_NTHANDLE = 0x802).
        ID3D11Texture2D *tex_nokey = NULL;
        HANDLE h_nokey = NULL;
        CHECK(create_shared_tex2d(
            dev_a, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
            DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
            &tex_nokey, NULL, &h_nokey) == 0);
        IDXGIKeyedMutex *no_km = (IDXGIKeyedMutex *)(uintptr_t)1;
        CHECK(ID3D11Texture2D_QueryInterface(tex_nokey, &kIID_IDXGIKeyedMutex, (void **)&no_km)
              == E_NOINTERFACE);
        CHECK(no_km == NULL);
        c.KeyedMutexs[0].hSharedSurfaceNt = h_nokey;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_INVALID_PARAMETER);
        CHECK(CloseHandle(h_nokey));
        ID3D11Texture2D_Release(tex_nokey);

        // Keyed NT shared Texture2D with read-only or write-only handle access.
        ID3D11Texture2D *tex_perm = NULL;
        IDXGIKeyedMutex *km_perm = NULL;
        HANDLE h_ro = NULL;
        CHECK(create_shared_tex2d(
            dev_a, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM,
            KEYED_NT_MISC_FLAGS, DXGI_SHARED_RESOURCE_READ,
            &tex_perm, &km_perm, &h_ro) == 0);
        c.KeyedMutexs[0].hSharedSurfaceNt = h_ro;
        LONG st_ro = pNtGdiDdDDICreateOutputDupl(&c);
        CHECK(st_ro == NT_STATUS_ACCESS_DENIED || st_ro == NT_STATUS_INVALID_PARAMETER);
        CHECK(CloseHandle(h_ro));

        IDXGIResource1 *res_perm = NULL;
        HANDLE h_wo = NULL;
        CHECK(ID3D11Texture2D_QueryInterface(tex_perm, &kIID_IDXGIResource1, (void **)&res_perm) == S_OK);
        CHECK(IDXGIResource1_CreateSharedHandle(res_perm, NULL, DXGI_SHARED_RESOURCE_WRITE, NULL, &h_wo)
              == S_OK && h_wo != NULL);
        IDXGIResource1_Release(res_perm);
        c.KeyedMutexs[0].hSharedSurfaceNt = h_wo;
        LONG st_wo = pNtGdiDdDDICreateOutputDupl(&c);
        CHECK(st_wo == NT_STATUS_ACCESS_DENIED || st_wo == NT_STATUS_INVALID_PARAMETER);
        CHECK(CloseHandle(h_wo));
        IDXGIKeyedMutex_Release(km_perm);
        ID3D11Texture2D_Release(tex_perm);

        // Wrong dimensions (64x64 != virtual monitor size).
        UINT bad_w = (mon_w == 64u) ? 32u : 64u;
        UINT bad_h = (mon_h == 64u) ? 32u : 64u;
        ID3D11Texture2D *tex_bad_sz = NULL;
        IDXGIKeyedMutex *km_bad_sz = NULL;
        HANDLE h_bad_sz = NULL;
        CHECK(create_shared_tex2d(
            dev_a, bad_w, bad_h, DXGI_FORMAT_B8G8R8A8_UNORM,
            KEYED_NT_MISC_FLAGS, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
            &tex_bad_sz, &km_bad_sz, &h_bad_sz) == 0);
        c.KeyedMutexs[0].hSharedSurfaceNt = h_bad_sz;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_INVALID_PARAMETER);
        CHECK(CloseHandle(h_bad_sz));
        IDXGIKeyedMutex_Release(km_bad_sz);
        ID3D11Texture2D_Release(tex_bad_sz);

        // Wrong format (RGBA instead of BGRA).
        ID3D11Texture2D *tex_rgba = NULL;
        IDXGIKeyedMutex *km_rgba = NULL;
        HANDLE h_rgba = NULL;
        CHECK(create_shared_tex2d(
            dev_a, mon_w, mon_h, DXGI_FORMAT_R8G8B8A8_UNORM,
            KEYED_NT_MISC_FLAGS, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
            &tex_rgba, &km_rgba, &h_rgba) == 0);
        c.KeyedMutexs[0].hSharedSurfaceNt = h_rgba;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_INVALID_PARAMETER);
        CHECK(CloseHandle(h_rgba));
        IDXGIKeyedMutex_Release(km_rgba);
        ID3D11Texture2D_Release(tex_rgba);

        // Closed/stale NT handle rejected + multi-slot rollback leaves slot 0 untouched at key 0.
        ID3D11Texture2D *tex_rb = NULL;
        IDXGIKeyedMutex *km_rb = NULL;
        HANDLE h_rb = NULL;
        CHECK(create_shared_tex2d(
            dev_a, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM,
            KEYED_NT_MISC_FLAGS, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
            &tex_rb, &km_rb, &h_rb) == 0);
        c.KeyedMutexCount = 2u;
        c.KeyedMutexs[0].hSharedSurfaceNt = h_rb;
        c.KeyedMutexs[1].hSharedSurfaceNt = (HANDLE)(uintptr_t)0xDEADBEEFu;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_INVALID_HANDLE);
        // Rollback must not have flipped key 0->1 or abandoned km_rb.
        CHECK(IDXGIKeyedMutex_AcquireSync(km_rb, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_rb, 0ull, 0u) == S_OK);
        CHECK(IDXGIKeyedMutex_ReleaseSync(km_rb, 0ull) == S_OK);

        // Close h_rb and verify stale handle is rejected.
        CHECK(CloseHandle(h_rb));
        c.KeyedMutexCount = 1u;
        c.KeyedMutexs[0].hSharedSurfaceNt = h_rb;
        c.KeyedMutexs[1].hSharedSurfaceNt = NULL;
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_INVALID_HANDLE);
        IDXGIKeyedMutex_Release(km_rb);
        ID3D11Texture2D_Release(tex_rb);
    }

    // -----------------------------------------------------------------------
    // 4. Paint two overlapping visible GDI guest desktop windows
    //    back  at (16, 16, 32x24): RGB(0x22, 0x66, 0xAA) -> BGRA (AA, 66, 22, FF)
    //    front at (32, 16, 16x24): RGB(0xE4, 0x38, 0x5C) -> BGRA (5C, 38, E4, FF)
    // -----------------------------------------------------------------------
    HWND w_back = make_painted_window(
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroDupl384Back", 16, 16, 32, 24, RGB(0x22, 0x66, 0xAA));
    HWND w_front = make_painted_window(
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroDupl384Front", 32, 16, 16, 24, RGB(0xE4, 0x38, 0x5C));

    // -----------------------------------------------------------------------
    // 5. Live keyed NT BGRA Texture2D, cross-open exclusivity, first-frame
    //    capture (key 0 -> 1 -> 0), GPU readback of painted GDI pixels,
    //    pointer-free GetFrameInfo, GetMetaData, and ReleaseFrame
    // -----------------------------------------------------------------------
    ID3D11Texture2D *tex_a0 = NULL;
    IDXGIKeyedMutex *km_a0 = NULL;
    HANDLE h_nt0 = NULL;
    CHECK(create_shared_tex2d(
        dev_a, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM,
        KEYED_NT_MISC_FLAGS, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
        &tex_a0, &km_a0, &h_nt0) == 0);

    // Cross-open the shared NT surface on dev_b via ID3D11Device1::OpenSharedResource1.
    ID3D11Texture2D *tex_b0 = NULL;
    IDXGIKeyedMutex *km_b0 = NULL;
    CHECK(ID3D11Device1_OpenSharedResource1(
        dev1_b, h_nt0, &kIID_ID3D11Texture2D, (void **)&tex_b0) == S_OK && tex_b0 != NULL);
    D3D11_TEXTURE2D_DESC got_td;
    memset(&got_td, 0, sizeof(got_td));
    ID3D11Texture2D_GetDesc(tex_b0, &got_td);
    CHECK(got_td.Width == mon_w && got_td.Height == mon_h);
    CHECK(got_td.Format == DXGI_FORMAT_B8G8R8A8_UNORM);
    CHECK(got_td.MiscFlags == KEYED_NT_MISC_FLAGS);
    CHECK(ID3D11Texture2D_QueryInterface(tex_b0, &kIID_IDXGIKeyedMutex, (void **)&km_b0) == S_OK);
    CHECK(km_b0 != NULL);

    // Cross-open exclusivity at initial Key 0 before CreateOutputDupl.
    CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
    CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 0ull, 0u) == S_OK);
    CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 0ull, 0u) == DXGI_ERROR_INVALID_CALL);
    CHECK(IDXGIKeyedMutex_AcquireSync(km_b0, 0ull, 0u) == (HRESULT)WAIT_TIMEOUT);
    CHECK(IDXGIKeyedMutex_ReleaseSync(km_b0, 0ull) == DXGI_ERROR_INVALID_CALL);
    CHECK(IDXGIKeyedMutex_ReleaseSync(km_a0, 0ull) == S_OK);

    // Ensure this initial context has no active guest cursor before CreateOutputDupl.
    pSetCursor(NULL);

    // Create live OutputDupl context on (h_adapter, 0) with 1 keyed NT surface.
    {
        BYTE raw[sizeof(KmtCreateOutputDupl) + 2u];
        memset(raw, 0x6Bu, sizeof(raw));
        KmtCreateOutputDupl c;
        memset(&c, 0, sizeof(c));
        c.hAdapter = h_adapter;
        c.VidPnSourceId = 0u;
        c.KeyedMutexCount = 1u;
        c.KeyedMutexs[0].hSharedSurfaceNt = h_nt0;
        c.Flags = 0u;
        c._pad = 0x11223344u;
        memcpy(raw + 1u, &c, sizeof(c));

        CHECK(pNtGdiDdDDICreateOutputDupl(raw + 1u) == NT_STATUS_SUCCESS);
        CHECK(raw[0] == 0x6Bu && raw[sizeof(raw) - 1u] == 0x6Bu);
        memcpy(&c, raw + 1u, sizeof(c));
        CHECK(c.KeyedMutexs[0].hSharedSurfaceNt == h_nt0);
        CHECK(c._pad == 0x11223344u);
    }

    // Duplicate create on same (hAdapter, VidPnSourceId) rejected even for probe (count=0).
    {
        KmtCreateOutputDupl dup;
        memset(&dup, 0, sizeof(dup));
        dup.hAdapter = h_adapter;
        dup.VidPnSourceId = 0u;
        dup.KeyedMutexCount = 0u;
        CHECK(pNtGdiDdDDICreateOutputDupl(&dup) == NT_STATUS_ALREADY_REGISTERED);
        dup.KeyedMutexCount = 1u;
        dup.KeyedMutexs[0].hSharedSurfaceNt = h_nt0;
        CHECK(pNtGdiDdDDICreateOutputDupl(&dup) == NT_STATUS_ALREADY_REGISTERED);
    }

    // Close caller's NT handle now; active context must keep its retained reference alive.
    CHECK(CloseHandle(h_nt0));
    h_nt0 = NULL;

    // Producer published frame 1: key transitioned 0 -> 1.
    // Acquire Key 1 on cross-opened km_b0 and verify exclusivity against km_a0.
    CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 0ull, 0u) == (HRESULT)WAIT_TIMEOUT);
    CHECK(IDXGIKeyedMutex_AcquireSync(km_b0, 1ull, 2000u) == S_OK);
    CHECK(IDXGIKeyedMutex_AcquireSync(km_b0, 1ull, 0u) == DXGI_ERROR_INVALID_CALL);
    CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
    CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 0ull, 0u) == (HRESULT)WAIT_TIMEOUT);
    CHECK(IDXGIKeyedMutex_ReleaseSync(km_a0, 0ull) == DXGI_ERROR_INVALID_CALL);

    // GPU readback via real D3D11 staging copy on dev_b to verify painted GDI pixels.
    D3D11_TEXTURE2D_DESC stg_desc;
    memset(&stg_desc, 0, sizeof(stg_desc));
    stg_desc.Width = mon_w;
    stg_desc.Height = mon_h;
    stg_desc.MipLevels = 1u;
    stg_desc.ArraySize = 1u;
    stg_desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    stg_desc.SampleDesc.Count = 1u;
    stg_desc.SampleDesc.Quality = 0u;
    stg_desc.Usage = D3D11_USAGE_STAGING;
    stg_desc.BindFlags = 0u;
    stg_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    stg_desc.MiscFlags = 0u;

    ID3D11Texture2D *staging_b = NULL;
    CHECK(ID3D11Device_CreateTexture2D(dev_b, &stg_desc, NULL, &staging_b) == S_OK);
    CHECK(staging_b != NULL);

    ID3D11DeviceContext_CopyResource(
        ctx_b, (ID3D11Resource *)staging_b, (ID3D11Resource *)tex_b0);
    D3D11_MAPPED_SUBRESOURCE mapped;
    memset(&mapped, 0, sizeof(mapped));
    CHECK(ID3D11DeviceContext_Map(
        ctx_b, (ID3D11Resource *)staging_b, 0u, D3D11_MAP_READ, 0u, &mapped) == S_OK);
    CHECK(mapped.pData != NULL && mapped.RowPitch >= mon_w * 4u);

    {
        const uint8_t *base = (const uint8_t *)mapped.pData;
        // Back window visible at (20, 24) and (28, 36): BGRA = (AA, 66, 22, FF).
        const uint8_t *p_back1 = base + (size_t)24u * mapped.RowPitch + (size_t)20u * 4u;
        const uint8_t *p_back2 = base + (size_t)36u * mapped.RowPitch + (size_t)28u * 4u;
        CHECK(p_back1[0] == 0xAAu && p_back1[1] == 0x66u &&
              p_back1[2] == 0x22u && p_back1[3] == 0xFFu);
        CHECK(p_back2[0] == 0xAAu && p_back2[1] == 0x66u &&
              p_back2[2] == 0x22u && p_back2[3] == 0xFFu);

        // Front window overlapping at (40, 24) and (44, 36): BGRA = (5C, 38, E4, FF).
        const uint8_t *p_front1 = base + (size_t)24u * mapped.RowPitch + (size_t)40u * 4u;
        const uint8_t *p_front2 = base + (size_t)36u * mapped.RowPitch + (size_t)44u * 4u;
        CHECK(p_front1[0] == 0x5Cu && p_front1[1] == 0x38u &&
              p_front1[2] == 0xE4u && p_front1[3] == 0xFFu);
        CHECK(p_front2[0] == 0x5Cu && p_front2[1] == 0x38u &&
              p_front2[2] == 0xE4u && p_front2[3] == 0xFFu);
    }
    ID3D11DeviceContext_Unmap(ctx_b, (ID3D11Resource *)staging_b, 0u);
    ID3D11Texture2D_Release(staging_b);

    // GetFrameInfo: unaligned +1 packet, full first-frame info, strictly pointer-free.
    {
        BYTE raw[sizeof(KmtOutputDuplGetFrameInfo) + 2u];
        memset(raw, 0xA5u, sizeof(raw));
        KmtOutputDuplGetFrameInfo fi;
        memset(&fi, 0xCC, sizeof(fi));
        fi.hAdapter = h_adapter;
        fi.VidPnSourceId = 0u;
        memcpy(raw + 1u, &fi, sizeof(fi));

        CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(raw + 1u) == NT_STATUS_SUCCESS);
        CHECK(raw[0] == 0xA5u && raw[sizeof(raw) - 1u] == 0xA5u);
        memcpy(&fi, raw + 1u, sizeof(fi));
        CHECK(fi.hAdapter == h_adapter && fi.VidPnSourceId == 0u);
        CHECK(fi.FrameInfo.LastPresentTime.QuadPart > 0LL);
        CHECK(fi.FrameInfo.AccumulatedFrames == 1u);
        CHECK(fi.FrameInfo.RectsCoalesced == FALSE);
        CHECK(fi.FrameInfo.ProtectedContentMaskedOut == FALSE);
        CHECK(fi.FrameInfo.TotalMetadataBufferSize == (UINT)sizeof(RECT));
        // Pointer-free metadata assertions.
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == 0LL);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == 0);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == 0);
        CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);
    }

    // GetMetaData: invalid type, packet/buffer overlap, unwritable buffer,
    // two-call dirty rect probe + exact full-monitor RECT copy, empty move rects.
    {
        KmtOutputDuplMetaData md;
        memset(&md, 0, sizeof(md));
        md.hAdapter = h_adapter;
        md.VidPnSourceId = 0u;

        // Invalid metadata types.
        md.Type = -1;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_INVALID_PARAMETER);
        md.Type = 2;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_INVALID_PARAMETER);

        // Overlap between packet and pBuffer.
        md.Type = OUTPUTDUPL_METADATATYPE_DIRTY_RECTS;
        md.BufferSizeSupplied = 16u;
        md.pBuffer = &md;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_INVALID_PARAMETER);

        // Two-call probe #1: BufferSizeSupplied = 0, pBuffer = NULL -> BUFFER_TOO_SMALL + required = 16.
        memset(&md, 0, sizeof(md));
        md.hAdapter = h_adapter;
        md.VidPnSourceId = 0u;
        md.Type = OUTPUTDUPL_METADATATYPE_DIRTY_RECTS;
        md.BufferSizeSupplied = 0u;
        md.pBuffer = NULL;
        md.BufferSizeRequired = 0xDEADBEEFu;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_BUFFER_TOO_SMALL);
        CHECK(md.BufferSizeRequired == (UINT)sizeof(RECT));
        CHECK(md.pBuffer == NULL);

        // Two-call probe #2: short non-null buffer -> BUFFER_TOO_SMALL, pBuffer preserved and untouched.
        BYTE small_buf[16];
        memset(small_buf, 0x77u, sizeof(small_buf));
        md.BufferSizeSupplied = 8u;
        md.pBuffer = small_buf;
        md.BufferSizeRequired = 0u;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_BUFFER_TOO_SMALL);
        CHECK(md.BufferSizeRequired == (UINT)sizeof(RECT));
        CHECK(md.pBuffer == small_buf);
        for (size_t i = 0; i < sizeof(small_buf); ++i) {
            CHECK(small_buf[i] == 0x77u);
        }

        // Unwritable pBuffer when BufferSizeSupplied >= BufferSizeRequired -> INVALID_PARAMETER.
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        md.BufferSizeSupplied = 16u;
        md.pBuffer = ro_page;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_INVALID_PARAMETER);
        md.pBuffer = rw_guard + PAGE_STRIDE;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_INVALID_PARAMETER);
        md.pBuffer = rw_guard + PAGE_STRIDE - 8u;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

        // Full dirty rect copy into unaligned +1 buffer, using unaligned +1 packet.
        BYTE pkt_raw[sizeof(KmtOutputDuplMetaData) + 2u];
        BYTE rect_raw[32];
        memset(pkt_raw, 0x4Cu, sizeof(pkt_raw));
        memset(rect_raw, 0x77u, sizeof(rect_raw));
        memset(&md, 0, sizeof(md));
        md.hAdapter = h_adapter;
        md.VidPnSourceId = 0u;
        md.Type = OUTPUTDUPL_METADATATYPE_DIRTY_RECTS;
        md.BufferSizeSupplied = 24u;
        md.pBuffer = rect_raw + 1u;
        memcpy(pkt_raw + 1u, &md, sizeof(md));

        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(pkt_raw + 1u) == NT_STATUS_SUCCESS);
        CHECK(pkt_raw[0] == 0x4Cu && pkt_raw[sizeof(pkt_raw) - 1u] == 0x4Cu);
        memcpy(&md, pkt_raw + 1u, sizeof(md));
        CHECK(md.BufferSizeRequired == (UINT)sizeof(RECT));
        CHECK(md.pBuffer == rect_raw + 1u);

        RECT dirty;
        memcpy(&dirty, rect_raw + 1u, sizeof(dirty));
        CHECK(dirty.left == 0 && dirty.top == 0 &&
              dirty.right == (LONG)mon_w && dirty.bottom == (LONG)mon_h);
        CHECK(rect_raw[0] == 0x77u);
        for (size_t i = 1u + sizeof(RECT); i < sizeof(rect_raw); ++i) {
            CHECK(rect_raw[i] == 0x77u);
        }

        // MOVE_RECTS (1): empty on first frame; NULL and non-NULL buffers both succeed untouched.
        memset(&md, 0, sizeof(md));
        md.hAdapter = h_adapter;
        md.VidPnSourceId = 0u;
        md.Type = OUTPUTDUPL_METADATATYPE_MOVE_RECTS;
        md.BufferSizeSupplied = 0u;
        md.pBuffer = NULL;
        md.BufferSizeRequired = 0xDEADBEEFu;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_SUCCESS);
        CHECK(md.BufferSizeRequired == 0u);

        BYTE move_buf[sizeof(KmtMoveRect)];
        memset(move_buf, 0x66u, sizeof(move_buf));
        md.BufferSizeSupplied = (UINT)sizeof(move_buf);
        md.pBuffer = move_buf;
        md.BufferSizeRequired = 0x12345678u;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_SUCCESS);
        CHECK(md.BufferSizeRequired == 0u);
        for (size_t i = 0; i < sizeof(move_buf); ++i) {
            CHECK(move_buf[i] == 0x66u);
        }
    }

    // Read-only packet page rejections while context is active.
    {
        KmtOutputDuplGetFrameInfo ro_fi;
        memset(&ro_fi, 0, sizeof(ro_fi));
        ro_fi.hAdapter = h_adapter;
        memcpy(ro_page, &ro_fi, sizeof(ro_fi));
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(ro_page) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

        KmtOutputDuplMetaData ro_md;
        memset(&ro_md, 0, sizeof(ro_md));
        ro_md.hAdapter = h_adapter;
        ro_md.Type = OUTPUTDUPL_METADATATYPE_MOVE_RECTS;
        memcpy(ro_page, &ro_md, sizeof(ro_md));
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(ro_page) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

        KmtOutputDuplGetPointerShapeData ro_ps;
        memset(&ro_ps, 0, sizeof(ro_ps));
        ro_ps.hAdapter = h_adapter;
        memcpy(ro_page, &ro_ps, sizeof(ro_ps));
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(ro_page) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

        KmtOutputDuplReleaseFrame ro_rf;
        memset(&ro_rf, 0, sizeof(ro_rf));
        ro_rf.hAdapter = h_adapter;
        memcpy(ro_page, &ro_rf, sizeof(ro_rf));
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(ro_page) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
    }

    // Consumer finishes frame 1: ReleaseSync key 1 -> 0, then ReleaseFrame.
    CHECK(IDXGIKeyedMutex_ReleaseSync(km_b0, 0ull) == S_OK);
    CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
    // Confirm key is back at 0 by roundtripping 0 -> 0 on km_a0.
    CHECK(IDXGIKeyedMutex_AcquireSync(km_a0, 0ull, 0u) == S_OK);
    CHECK(IDXGIKeyedMutex_ReleaseSync(km_a0, 0ull) == S_OK);

    // ReleaseFrame (unaligned +1 packet): NextKeyMutexIdx = (0 + 1) % 1 == 0.
    {
        BYTE raw[sizeof(KmtOutputDuplReleaseFrame) + 2u];
        memset(raw, 0x3Eu, sizeof(raw));
        KmtOutputDuplReleaseFrame rf;
        memset(&rf, 0, sizeof(rf));
        rf.hAdapter = h_adapter;
        rf.VidPnSourceId = 0u;
        rf.NextKeyMutexIdx = 0xDEADBEEFu;
        memcpy(raw + 1u, &rf, sizeof(rf));

        CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(raw + 1u) == NT_STATUS_SUCCESS);
        CHECK(raw[0] == 0x3Eu && raw[sizeof(raw) - 1u] == 0x3Eu);
        memcpy(&rf, raw + 1u, sizeof(rf));
        CHECK(rf.NextKeyMutexIdx == 0u);
    }

    // Post-release: first-frame-only scope has no pending second frame; metadata and frame info reset.
    {
        KmtOutputDuplGetFrameInfo fi;
        memset(&fi, 0xFF, sizeof(fi));
        fi.hAdapter = h_adapter;
        fi.VidPnSourceId = 0u;
        CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi) == NT_STATUS_SUCCESS);
        CHECK(fi.FrameInfo.LastPresentTime.QuadPart == 0LL);
        CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == 0LL);
        CHECK(fi.FrameInfo.AccumulatedFrames == 0u);
        CHECK(fi.FrameInfo.RectsCoalesced == FALSE);
        CHECK(fi.FrameInfo.ProtectedContentMaskedOut == FALSE);
        CHECK(fi.FrameInfo.PointerPosition.Position.x == 0);
        CHECK(fi.FrameInfo.PointerPosition.Position.y == 0);
        CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
        CHECK(fi.FrameInfo.TotalMetadataBufferSize == 0u);
        CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);

        KmtOutputDuplMetaData md;
        memset(&md, 0, sizeof(md));
        md.hAdapter = h_adapter;
        md.VidPnSourceId = 0u;
        md.Type = OUTPUTDUPL_METADATATYPE_DIRTY_RECTS;
        md.BufferSizeRequired = 99u;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_SUCCESS);
        CHECK(md.BufferSizeRequired == 0u);

        md.Type = OUTPUTDUPL_METADATATYPE_MOVE_RECTS;
        md.BufferSizeRequired = 99u;
        CHECK(pNtGdiDdDDIOutputDuplGetMetaData(&md) == NT_STATUS_SUCCESS);
        CHECK(md.BufferSizeRequired == 0u);

        CHECK(IDXGIKeyedMutex_AcquireSync(km_b0, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
    }

    // -----------------------------------------------------------------------
    // 6. DestroyOutputDupl + keyed-mutex abandonment (waking a blocked waiter)
    // -----------------------------------------------------------------------
    {
        AbandonWaitCtx wctx;
        memset(&wctx, 0, sizeof(wctx));
        wctx.km = km_a0;
        wctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        wctx.hr = E_FAIL;
        CHECK(wctx.ready_ev != NULL);

        HANDLE waiter = CreateThread(NULL, 0u, abandon_waiter_proc, &wctx, 0u, NULL);
        CHECK(waiter != NULL);
        CHECK(WaitForSingleObject(wctx.ready_ev, 5000u) == WAIT_OBJECT_0);
        Sleep(40u);

        KmtDestroyOutputDupl d;
        memset(&d, 0, sizeof(d));
        d.hAdapter = h_adapter;
        d.VidPnSourceId = 0u;
        d.bDestroyAllContexts = FALSE;
        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);

        CHECK(WaitForSingleObject(waiter, 5000u) == WAIT_OBJECT_0);
        CHECK(wctx.hr == (HRESULT)WAIT_ABANDONED);
        CHECK(CloseHandle(waiter));
        CHECK(CloseHandle(wctx.ready_ev));

        // Cross-opened km_b0 also observes abandonment immediately.
        CHECK(IDXGIKeyedMutex_AcquireSync(km_b0, 0ull, 0u) == (HRESULT)WAIT_ABANDONED);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_b0, 1ull, 0u) == (HRESULT)WAIT_ABANDONED);

        // Context is gone; Destroy is idempotent; slot is free for re-probe.
        KmtOutputDuplGetFrameInfo fi;
        memset(&fi, 0, sizeof(fi));
        fi.hAdapter = h_adapter;
        CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi) == NT_STATUS_NOT_FOUND);

        KmtOutputDuplReleaseFrame rf;
        memset(&rf, 0, sizeof(rf));
        rf.hAdapter = h_adapter;
        CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(&rf) == NT_STATUS_NOT_FOUND);

        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);
    }

    IDXGIKeyedMutex_Release(km_b0);
    ID3D11Texture2D_Release(tex_b0);
    IDXGIKeyedMutex_Release(km_a0);
    ID3D11Texture2D_Release(tex_a0);

    // -----------------------------------------------------------------------
    // 7. 2-surface ring + live guest custom 32bpp DIB alpha cursor snapshot:
    //    initial-frame cursor metadata & GetPointerShapeData (small buffer,
    //    bad spans, exact BGRA pixels, post-create mutation isolation),
    //    NextKeyMutexIdx advances 0 -> 1 on ready frame, post-ReleaseFrame
    //    no-shape behavior, empty release stays at 1, and bDestroyAllContexts
    //    abandons both slots
    // -----------------------------------------------------------------------
    {
        ID3D11Texture2D *tex_r0 = NULL, *tex_r1 = NULL;
        IDXGIKeyedMutex *km_r0 = NULL, *km_r1 = NULL;
        HANDLE h_r0 = NULL, h_r1 = NULL;
        CHECK(create_shared_tex2d(
            dev_a, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM,
            KEYED_NT_MISC_FLAGS, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
            &tex_r0, &km_r0, &h_r0) == 0);
        CHECK(create_shared_tex2d(
            dev_a, mon_w, mon_h, DXGI_FORMAT_B8G8R8A8_UNORM,
            KEYED_NT_MISC_FLAGS, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
            &tex_r1, &km_r1, &h_r1) == 0);

        // Build a genuine 32bpp top-down DIB custom alpha cursor with opaque
        // known BGRA pixels and hotspot (1, 2).
        uint8_t expected_shape[CURSOR_SHAPE_BYTES];
        for (UINT y = 0u; y < CURSOR_H; ++y) {
            for (UINT x = 0u; x < CURSOR_W; ++x) {
                size_t off = ((size_t)y * CURSOR_W + (size_t)x) * 4u;
                expected_shape[off + 0u] = (uint8_t)(0x10u + x * 0x23u + y * 0x07u);
                expected_shape[off + 1u] = (uint8_t)(0x25u + x * 0x11u + y * 0x1Du);
                expected_shape[off + 2u] = (uint8_t)(0x40u + x * 0x17u + y * 0x29u);
                expected_shape[off + 3u] = 0xFFu;
            }
        }

        BITMAPINFO bmi;
        memset(&bmi, 0, sizeof(bmi));
        bmi.bmiHeader.biSize = (DWORD)sizeof(BITMAPINFOHEADER);
        bmi.bmiHeader.biWidth = (LONG)CURSOR_W;
        bmi.bmiHeader.biHeight = -(LONG)CURSOR_H;
        bmi.bmiHeader.biPlanes = 1u;
        bmi.bmiHeader.biBitCount = 32u;
        bmi.bmiHeader.biCompression = BI_RGB;
        void *dib_bits = NULL;
        HBITMAP hbm_color = pCreateDIBSection(
            NULL, &bmi, DIB_RGB_COLORS, &dib_bits, NULL, 0u);
        CHECK(hbm_color != NULL && dib_bits != NULL);
        memcpy(dib_bits, expected_shape, sizeof(expected_shape));

        BYTE mask_bits[CURSOR_H * 2u];
        memset(mask_bits, 0, sizeof(mask_bits));
        HBITMAP hbm_mask = pCreateBitmap((int)CURSOR_W, (int)CURSOR_H, 1u, 1u, mask_bits);
        CHECK(hbm_mask != NULL);

        ICONINFO ii;
        memset(&ii, 0, sizeof(ii));
        ii.fIcon = FALSE;
        ii.xHotspot = CURSOR_HOT_X;
        ii.yHotspot = CURSOR_HOT_Y;
        ii.hbmMask = hbm_mask;
        ii.hbmColor = hbm_color;
        HCURSOR hcur = (HCURSOR)pCreateIconIndirect(&ii);
        CHECK(hcur != NULL);
        CHECK(pDeleteObject(hbm_color));
        CHECK(pDeleteObject(hbm_mask));

        // Make the custom cursor visible and place it strictly inside monitor 0.
        const int cur_x = 25;
        const int cur_y = 30;
        pSetCursor(hcur);
        CHECK(pSetCursorPos(cur_x, cur_y));

        KmtCreateOutputDupl c;
        memset(&c, 0, sizeof(c));
        c.hAdapter = h_adapter;
        c.VidPnSourceId = 0u;
        c.KeyedMutexCount = 2u;
        c.KeyedMutexs[0].hSharedSurfaceNt = h_r0;
        c.KeyedMutexs[1].hSharedSurfaceNt = h_r1;
        c.Flags = 1u; // CompositionUiCaptureOnly
        CHECK(pNtGdiDdDDICreateOutputDupl(&c) == NT_STATUS_SUCCESS);
        CHECK(CloseHandle(h_r0) && CloseHandle(h_r1));

        // Slot 0 received initial frame (key 0 -> 1); slot 1 stays at key 0.
        CHECK(IDXGIKeyedMutex_AcquireSync(km_r0, 1ull, 2000u) == S_OK);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_r1, 1ull, 0u) == (HRESULT)WAIT_TIMEOUT);
        CHECK(IDXGIKeyedMutex_ReleaseSync(km_r0, 0ull) == S_OK);

        // Initial-frame GetFrameInfo reports cursor snapshot:
        // top-left = (cur_x - hot_x, cur_y - hot_y), Visible = TRUE,
        // LastMouseUpdateTime nonzero, PointerShapeBufferSize = width * height * 4.
        LONGLONG initial_mouse_ts = 0LL;
        {
            BYTE raw[sizeof(KmtOutputDuplGetFrameInfo) + 2u];
            memset(raw, 0xA5u, sizeof(raw));
            KmtOutputDuplGetFrameInfo fi;
            memset(&fi, 0xCC, sizeof(fi));
            fi.hAdapter = h_adapter;
            fi.VidPnSourceId = 0u;
            memcpy(raw + 1u, &fi, sizeof(fi));

            CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(raw + 1u) == NT_STATUS_SUCCESS);
            CHECK(raw[0] == 0xA5u && raw[sizeof(raw) - 1u] == 0xA5u);
            memcpy(&fi, raw + 1u, sizeof(fi));
            CHECK(fi.hAdapter == h_adapter && fi.VidPnSourceId == 0u);
            CHECK(fi.FrameInfo.LastPresentTime.QuadPart > 0LL);
            CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart > 0LL);
            initial_mouse_ts = fi.FrameInfo.LastMouseUpdateTime.QuadPart;
            CHECK(fi.FrameInfo.AccumulatedFrames == 1u);
            CHECK(fi.FrameInfo.RectsCoalesced == FALSE);
            CHECK(fi.FrameInfo.ProtectedContentMaskedOut == FALSE);
            CHECK(fi.FrameInfo.PointerPosition.Position.x == (LONG)(cur_x - (int)CURSOR_HOT_X));
            CHECK(fi.FrameInfo.PointerPosition.Position.y == (LONG)(cur_y - (int)CURSOR_HOT_Y));
            CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
            CHECK(fi.FrameInfo.TotalMetadataBufferSize == (UINT)sizeof(RECT));
            CHECK(fi.FrameInfo.PointerShapeBufferSize == CURSOR_SHAPE_BYTES);
        }

        // Mutate live cursor after CreateOutputDupl; initial-frame snapshot must remain unchanged.
        CHECK(pSetCursorPos(cur_x + 11, cur_y + 9));
        pSetCursor(NULL);
        {
            KmtOutputDuplGetFrameInfo fi;
            memset(&fi, 0, sizeof(fi));
            fi.hAdapter = h_adapter;
            fi.VidPnSourceId = 0u;
            CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi) == NT_STATUS_SUCCESS);
            CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == initial_mouse_ts);
            CHECK(fi.FrameInfo.PointerPosition.Position.x == (LONG)(cur_x - (int)CURSOR_HOT_X));
            CHECK(fi.FrameInfo.PointerPosition.Position.y == (LONG)(cur_y - (int)CURSOR_HOT_Y));
            CHECK(fi.FrameInfo.PointerPosition.Visible == TRUE);
            CHECK(fi.FrameInfo.PointerShapeBufferSize == CURSOR_SHAPE_BYTES);
        }

        // GetPointerShapeData: small-buffer probes, bad spans, and actual BGRA pixel copy.
        {
            // Small buffer #1 (0 / NULL, unaligned +1 packet): STATUS_BUFFER_TOO_SMALL,
            // writes BufferSizeRequired only, preserves ShapeInfo.
            BYTE pkt_raw[sizeof(KmtOutputDuplGetPointerShapeData) + 2u];
            memset(pkt_raw, 0x4Cu, sizeof(pkt_raw));
            KmtOutputDuplGetPointerShapeData ps;
            memset(&ps, 0, sizeof(ps));
            ps.hAdapter = h_adapter;
            ps.VidPnSourceId = 0u;
            ps.BufferSizeSupplied = 0u;
            ps.pShapeBuffer = NULL;
            ps.BufferSizeRequired = 0xDEADBEEFu;
            fill_sentinel_shape_info(&ps.ShapeInfo);
            memcpy(pkt_raw + 1u, &ps, sizeof(ps));

            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(pkt_raw + 1u)
                  == NT_STATUS_BUFFER_TOO_SMALL);
            CHECK(pkt_raw[0] == 0x4Cu && pkt_raw[sizeof(pkt_raw) - 1u] == 0x4Cu);
            memcpy(&ps, pkt_raw + 1u, sizeof(ps));
            CHECK(ps.BufferSizeRequired == CURSOR_SHAPE_BYTES);
            CHECK(ps.pShapeBuffer == NULL);
            CHECK(shape_info_is_sentinel(&ps.ShapeInfo));

            // Small buffer #2 (short non-NULL): STATUS_BUFFER_TOO_SMALL, writes required only,
            // preserves ShapeInfo and leaves pShapeBuffer untouched.
            BYTE small_buf[CURSOR_SHAPE_BYTES];
            memset(small_buf, 0x77u, sizeof(small_buf));
            memset(&ps, 0, sizeof(ps));
            ps.hAdapter = h_adapter;
            ps.VidPnSourceId = 0u;
            ps.BufferSizeSupplied = CURSOR_SHAPE_BYTES - 1u;
            ps.pShapeBuffer = small_buf;
            ps.BufferSizeRequired = 0xCAFEBABEu;
            fill_sentinel_shape_info(&ps.ShapeInfo);
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps) == NT_STATUS_BUFFER_TOO_SMALL);
            CHECK(ps.BufferSizeRequired == CURSOR_SHAPE_BYTES);
            CHECK(ps.pShapeBuffer == small_buf);
            CHECK(shape_info_is_sentinel(&ps.ShapeInfo));
            for (size_t i = 0; i < sizeof(small_buf); ++i) {
                CHECK(small_buf[i] == 0x77u);
            }

            // Bad spans while shape is ready:
            // (a) Read-only packet page with valid writable shape buffer.
            BYTE untouched_buf[CURSOR_SHAPE_BYTES];
            memset(untouched_buf, 0x55u, sizeof(untouched_buf));
            memset(&ps, 0, sizeof(ps));
            ps.hAdapter = h_adapter;
            ps.VidPnSourceId = 0u;
            ps.BufferSizeSupplied = CURSOR_SHAPE_BYTES;
            ps.pShapeBuffer = untouched_buf;
            memcpy(ro_page, &ps, sizeof(ps));
            CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(ro_page)
                  == NT_STATUS_INVALID_PARAMETER);
            CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
            for (size_t i = 0; i < sizeof(untouched_buf); ++i) {
                CHECK(untouched_buf[i] == 0x55u);
            }

            // (b) Straddling packet tail across guard page.
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(rw_guard + PAGE_STRIDE - 0x10u)
                  == NT_STATUS_INVALID_PARAMETER);

            // (c) NULL, read-only, guard-page, and straddling pShapeBuffer when supplied >= required.
            memset(&ps, 0, sizeof(ps));
            ps.hAdapter = h_adapter;
            ps.VidPnSourceId = 0u;
            ps.BufferSizeSupplied = CURSOR_SHAPE_BYTES;
            ps.pShapeBuffer = NULL;
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps) == NT_STATUS_INVALID_PARAMETER);

            CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
            ps.pShapeBuffer = ro_page;
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps) == NT_STATUS_INVALID_PARAMETER);
            ps.pShapeBuffer = rw_guard + PAGE_STRIDE;
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps) == NT_STATUS_INVALID_PARAMETER);
            ps.pShapeBuffer = rw_guard + PAGE_STRIDE - 8u;
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps) == NT_STATUS_INVALID_PARAMETER);
            CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));

            // (d) Packet and pShapeBuffer overlap.
            BYTE overlap_buf[256];
            memset(overlap_buf, 0, sizeof(overlap_buf));
            memset(&ps, 0, sizeof(ps));
            ps.hAdapter = h_adapter;
            ps.VidPnSourceId = 0u;
            ps.BufferSizeSupplied = CURSOR_SHAPE_BYTES;
            ps.pShapeBuffer = overlap_buf + 8u;
            memcpy(overlap_buf, &ps, sizeof(ps));
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(overlap_buf)
                  == NT_STATUS_INVALID_PARAMETER);

            // Success: unaligned +1 packet and unaligned +1 pShapeBuffer copy actual BGRA pixels.
            BYTE shape_raw[CURSOR_SHAPE_BYTES + 16u];
            memset(pkt_raw, 0x4Cu, sizeof(pkt_raw));
            memset(shape_raw, 0x77u, sizeof(shape_raw));
            memset(&ps, 0, sizeof(ps));
            ps.hAdapter = h_adapter;
            ps.VidPnSourceId = 0u;
            ps.BufferSizeSupplied = CURSOR_SHAPE_BYTES + 8u;
            ps.pShapeBuffer = shape_raw + 1u;
            ps.BufferSizeRequired = 0xDEADBEEFu;
            fill_sentinel_shape_info(&ps.ShapeInfo);
            memcpy(pkt_raw + 1u, &ps, sizeof(ps));

            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(pkt_raw + 1u) == NT_STATUS_SUCCESS);
            CHECK(pkt_raw[0] == 0x4Cu && pkt_raw[sizeof(pkt_raw) - 1u] == 0x4Cu);
            memcpy(&ps, pkt_raw + 1u, sizeof(ps));
            CHECK(ps.hAdapter == h_adapter && ps.VidPnSourceId == 0u);
            CHECK(ps.BufferSizeSupplied == CURSOR_SHAPE_BYTES + 8u);
            CHECK(ps.pShapeBuffer == shape_raw + 1u);
            CHECK(ps.BufferSizeRequired == CURSOR_SHAPE_BYTES);
            CHECK(ps.ShapeInfo.Type == OUTPUTDUPL_POINTER_SHAPE_TYPE_COLOR);
            CHECK(ps.ShapeInfo.Width == CURSOR_W);
            CHECK(ps.ShapeInfo.Height == CURSOR_H);
            CHECK(ps.ShapeInfo.Pitch == CURSOR_PITCH);
            CHECK(ps.ShapeInfo.HotSpot.x == (LONG)CURSOR_HOT_X);
            CHECK(ps.ShapeInfo.HotSpot.y == (LONG)CURSOR_HOT_Y);
            CHECK(shape_raw[0] == 0x77u);
            CHECK(memcmp(shape_raw + 1u, expected_shape, CURSOR_SHAPE_BYTES) == 0);
            for (size_t i = 1u + CURSOR_SHAPE_BYTES; i < sizeof(shape_raw); ++i) {
                CHECK(shape_raw[i] == 0x77u);
            }
        }

        // First ReleaseFrame (ready) advances NextKeyMutexIdx: 0 -> 1.
        KmtOutputDuplReleaseFrame rf;
        memset(&rf, 0, sizeof(rf));
        rf.hAdapter = h_adapter;
        rf.VidPnSourceId = 0u;
        rf.NextKeyMutexIdx = 0xDEADBEEFu;
        CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(&rf) == NT_STATUS_SUCCESS);
        CHECK(rf.NextKeyMutexIdx == 1u);

        // Post-ReleaseFrame: even with an active visible cursor, initial-frame-only scope
        // produces no new frame or pointer shape; GetPointerShapeData writes required = 0
        // and preserves ShapeInfo and pShapeBuffer.
        pSetCursor(hcur);
        CHECK(pSetCursorPos(cur_x + 7, cur_y + 5));
        {
            KmtOutputDuplGetFrameInfo fi;
            memset(&fi, 0xFF, sizeof(fi));
            fi.hAdapter = h_adapter;
            fi.VidPnSourceId = 0u;
            CHECK(pNtGdiDdDDIOutputDuplGetFrameInfo(&fi) == NT_STATUS_SUCCESS);
            CHECK(fi.FrameInfo.LastPresentTime.QuadPart == 0LL);
            CHECK(fi.FrameInfo.LastMouseUpdateTime.QuadPart == 0LL);
            CHECK(fi.FrameInfo.AccumulatedFrames == 0u);
            CHECK(fi.FrameInfo.PointerPosition.Position.x == 0);
            CHECK(fi.FrameInfo.PointerPosition.Position.y == 0);
            CHECK(fi.FrameInfo.PointerPosition.Visible == FALSE);
            CHECK(fi.FrameInfo.TotalMetadataBufferSize == 0u);
            CHECK(fi.FrameInfo.PointerShapeBufferSize == 0u);

            KmtOutputDuplGetPointerShapeData ps;
            memset(&ps, 0, sizeof(ps));
            ps.hAdapter = h_adapter;
            ps.VidPnSourceId = 0u;
            ps.BufferSizeSupplied = 0u;
            ps.pShapeBuffer = NULL;
            ps.BufferSizeRequired = 0xDEADBEEFu;
            fill_sentinel_shape_info(&ps.ShapeInfo);
            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps) == NT_STATUS_SUCCESS);
            CHECK(ps.BufferSizeRequired == 0u);
            CHECK(ps.pShapeBuffer == NULL);
            CHECK(shape_info_is_sentinel(&ps.ShapeInfo));

            BYTE pkt_raw[sizeof(KmtOutputDuplGetPointerShapeData) + 2u];
            BYTE post_buf[CURSOR_SHAPE_BYTES];
            memset(pkt_raw, 0x3Au, sizeof(pkt_raw));
            memset(post_buf, 0x66u, sizeof(post_buf));
            memset(&ps, 0, sizeof(ps));
            ps.hAdapter = h_adapter;
            ps.VidPnSourceId = 0u;
            ps.BufferSizeSupplied = CURSOR_SHAPE_BYTES;
            ps.pShapeBuffer = post_buf;
            ps.BufferSizeRequired = 0x12345678u;
            fill_sentinel_shape_info(&ps.ShapeInfo);
            memcpy(pkt_raw + 1u, &ps, sizeof(ps));

            CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(pkt_raw + 1u) == NT_STATUS_SUCCESS);
            CHECK(pkt_raw[0] == 0x3Au && pkt_raw[sizeof(pkt_raw) - 1u] == 0x3Au);
            memcpy(&ps, pkt_raw + 1u, sizeof(ps));
            CHECK(ps.BufferSizeRequired == 0u);
            CHECK(ps.pShapeBuffer == post_buf);
            CHECK(shape_info_is_sentinel(&ps.ShapeInfo));
            for (size_t i = 0; i < sizeof(post_buf); ++i) {
                CHECK(post_buf[i] == 0x66u);
            }
        }

        // Second ReleaseFrame (no ready frame) keeps NextKeyMutexIdx == 1.
        rf.NextKeyMutexIdx = 0xDEADBEEFu;
        CHECK(pNtGdiDdDDIOutputDuplReleaseFrame(&rf) == NT_STATUS_SUCCESS);
        CHECK(rf.NextKeyMutexIdx == 1u);

        // Destroy with bDestroyAllContexts = TRUE abandons both registered surfaces.
        KmtDestroyOutputDupl d;
        memset(&d, 0, sizeof(d));
        d.hAdapter = h_adapter;
        d.VidPnSourceId = 0u;
        d.bDestroyAllContexts = TRUE;
        CHECK(pNtGdiDdDDIDestroyOutputDupl(&d) == NT_STATUS_SUCCESS);

        KmtOutputDuplGetPointerShapeData ps_gone;
        memset(&ps_gone, 0, sizeof(ps_gone));
        ps_gone.hAdapter = h_adapter;
        CHECK(pNtGdiDdDDIOutputDuplGetPointerShapeData(&ps_gone) == NT_STATUS_NOT_FOUND);

        CHECK(IDXGIKeyedMutex_AcquireSync(km_r0, 0ull, 0u) == (HRESULT)WAIT_ABANDONED);
        CHECK(IDXGIKeyedMutex_AcquireSync(km_r1, 0ull, 0u) == (HRESULT)WAIT_ABANDONED);

        pSetCursor(NULL);
        CHECK(pDestroyCursor(hcur));

        IDXGIKeyedMutex_Release(km_r1);
        ID3D11Texture2D_Release(tex_r1);
        IDXGIKeyedMutex_Release(km_r0);
        ID3D11Texture2D_Release(tex_r0);
    }

    // Cleanup.
    CHECK(pDestroyWindow(w_front));
    CHECK(pDestroyWindow(w_back));
    ID3D11Device1_Release(dev1_b);
    ID3D11DeviceContext_Release(ctx_b);
    ID3D11Device_Release(dev_b);
    ID3D11DeviceContext_Release(ctx_a);
    ID3D11Device_Release(dev_a);
    CHECK(pNtGdiDdDDICloseAdapter(&h_adapter) == NT_STATUS_SUCCESS);
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(rw_guard, 0u, MEM_RELEASE));

    puts("PASS zero_dupl384");
    return 0;
}
