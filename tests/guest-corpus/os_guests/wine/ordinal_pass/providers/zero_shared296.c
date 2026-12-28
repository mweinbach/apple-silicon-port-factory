// Verified Win64 dynamic guest test for win32u.dll shared-visual consumers
// (win32u/shared296.rs) built on share286 (0xb5 MIL_RESOURCE_TYPE_VISUAL) and
// deleted278 (cmd 19 / cmd 4 / NtDCompositionReleaseAllResources /
// NtDCompositionGetDeletedResources):
// - NtDCompositionRegisterThumbnailVisual
//   (win32kbase 26100 0x5c1f0, 17763 0x2de0; win32u 26100 ord 45 ssn 0x1133; dwmapi #147 0x7458)
// - NtDCompositionRegisterVirtualDesktopVisual
//   (win32kbase 26100 0x190e80, 17763 0x16dbf0; win32u 26100 ord 46 ssn 0x1134; dwmapi #163 0x891f)
// - NtDCompositionSetChildRootVisual
//   (win32kbase 26100 0x239a50, 17763 0x16dd00; win32u 26100 ord 52 ssn 0x113a; dwmapi #166 0x13327)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define STATUS_SUCCESS_VAL              ((LONG)0x00000000L)
#define STATUS_INVALID_HANDLE_VAL       ((LONG)0xC0000008L)
#define STATUS_INVALID_PARAMETER_VAL    ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED_VAL        ((LONG)0xC0000022L)
#define STATUS_OBJECT_TYPE_MISMATCH_VAL ((LONG)0xC0000024L)
#define STATUS_NOT_SUPPORTED_VAL        ((LONG)0xC00000BBL)

#define HR_S_OK                         ((HRESULT)0x00000000L)
#define HR_E_INVALIDARG                 ((HRESULT)0x80070057L)
#define HR_E_NOTIMPL                    ((HRESULT)0x80004001L)

#define CMD_CREATE_RESOURCE             2u
#define CMD_OPEN_SHARED_RESOURCE        3u
#define CMD_RELEASE_RESOURCE            4u
#define CMD_OPEN_SHARED_HANDLE          9u
#define CMD_SET_DELETED_TAG             19u
#define CMD_ADD_VISUAL_CHILD            20u
#define CMD_REMOVE_VISUAL_CHILD         23u

#define MIL_TYPE_CAPTURE_CONTROLLER     0x13u
#define MIL_TYPE_REGION_GEOMETRY        0x80u
#define MIL_TYPE_VISUAL                 0xB5u

#define DWM_TNP_RECTDESTINATION_VAL     0x00000001u
#define DWM_TNP_RECTSOURCE_VAL          0x00000002u
#define DWM_TNP_OPACITY_VAL             0x00000004u
#define DWM_TNP_VISIBLE_VAL             0x00000008u
#define DWM_TNP_CLIENTONLY_VAL          0x00000010u

#define DWMWA_FORCE_ICONIC_VAL          7u
#define DWMWA_HAS_ICONIC_BITMAP_VAL     10u
#define DWMWA_CLOAK_VAL                 13u
#define PW_CLIENTONLY_VAL               1u

#pragma pack(push, 1)
typedef struct {
    DWORD dwFlags;
    RECT  rcDestination;
    RECT  rcSource;
    BYTE  opacity;
    BOOL  fVisible;
    BOOL  fSourceClientAreaOnly;
} THUMB_PROPS_PACKED;
#pragma pack(pop)

typedef int check_thumb_props_size[(sizeof(THUMB_PROPS_PACKED) == 45) ? 1 : -1];

typedef LONG (WINAPI *PFN_NtDCompositionCreateSharedResourceHandle)(ULONG, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionDuplicateHandleToProcess)(HANDLE, LONG, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateSynchronizationObject)(HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionReleaseAllResources)(ULONG, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionGetDeletedResources)(ULONG, ULONG, uint64_t *, ULONG *);
typedef LONG (WINAPI *PFN_NtDCompositionRegisterThumbnailVisual)(
    HWND, HWND, ULONG, ULONG, const RECT *, const RECT *, BYTE, const uint64_t *, HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionRegisterVirtualDesktopVisual)(
    HWND, const uint64_t *, HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionSetChildRootVisual)(HWND, HANDLE);

typedef HRESULT (WINAPI *PFN_DwmRegisterThumbnail)(HWND, HWND, HANDLE *);
typedef HRESULT (WINAPI *PFN_DwmQueryThumbnailSourceSize)(HANDLE, SIZE *);
typedef HRESULT (WINAPI *PFN_DwmUpdateThumbnailProperties)(HANDLE, const void *);
typedef HRESULT (WINAPI *PFN_DwmUnregisterThumbnail)(HANDLE);
typedef HRESULT (WINAPI *PFN_DwmSetWindowAttribute)(HWND, DWORD, const void *, DWORD);
typedef HRESULT (WINAPI *PFN_DwmSetIconicThumbnail)(HWND, HBITMAP, DWORD);
typedef HRESULT (WINAPI *PFN_DwmInvalidateIconicBitmaps)(HWND);
typedef HRESULT (WINAPI *PFN_DwmpQueryThumbnailType)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *PFN_DwmpUpdateSharedVirtualDesktopVisual)(
    HANDLE, const HWND *, DWORD, const HWND *, DWORD, RECT *, SIZE *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef HDC     (WINAPI *PFN_GetDC)(HWND);
typedef HDC     (WINAPI *PFN_GetWindowDC)(HWND);
typedef int     (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef int     (WINAPI *PFN_FillRect)(HDC, const RECT *, HBRUSH);
typedef BOOL    (WINAPI *PFN_PrintWindow)(HWND, HDC, UINT);

typedef HDC     (WINAPI *PFN_CreateCompatibleDC)(HDC);
typedef BOOL    (WINAPI *PFN_DeleteDC)(HDC);
typedef HBITMAP (WINAPI *PFN_CreateDIBSection)(HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef HBRUSH  (WINAPI *PFN_CreateSolidBrush)(COLORREF);
typedef COLORREF (WINAPI *PFN_GetPixel)(HDC, int, int);

static PFN_DefWindowProcW                    g_DefWindowProcW = NULL;
static PFN_DwmUpdateThumbnailProperties      g_DwmUpdateThumb = NULL;
static PFN_DwmUnregisterThumbnail            g_DwmUnregThumb = NULL;
static PFN_DestroyWindow                     g_DestroyWindow = NULL;
static PFN_NtDCompositionSetChildRootVisual  g_SetChildRoot = NULL;

static HWND     g_cb_target = NULL;
static HWND     g_cb_victim = NULL;
static HWND     g_cb_child  = NULL;
static uint64_t g_cb_tid    = 0u;
static LONG     g_cb_mode   = 0;
static LONG     g_cb_hits   = 0;
static LONG     g_cb_fail   = 0;

static LRESULT CALLBACK shared296_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_PAINT && hwnd == g_cb_target) {
        LONG mode = InterlockedExchange(&g_cb_mode, 0);
        if (mode != 0) {
            InterlockedIncrement(&g_cb_hits);
            HANDLE tid_h = (HANDLE)(uintptr_t)g_cb_tid;
            if (mode == 1) {
                THUMB_PROPS_PACKED props;
                memset(&props, 0, sizeof(props));
                props.dwFlags = DWM_TNP_RECTDESTINATION_VAL | DWM_TNP_VISIBLE_VAL;
                props.rcDestination.left = 8;
                props.rcDestination.top = 8;
                props.rcDestination.right = 16;
                props.rcDestination.bottom = 16;
                props.opacity = 255u;
                props.fVisible = TRUE;
                if (g_DwmUpdateThumb(tid_h, &props) != HR_S_OK) {
                    InterlockedExchange(&g_cb_fail, 1);
                }
            } else if (mode == 2) {
                if (g_DwmUnregThumb(tid_h) != HR_S_OK) {
                    InterlockedExchange(&g_cb_fail, 2);
                }
            } else if (mode == 3) {
                if (!g_DestroyWindow(g_cb_victim)) {
                    InterlockedExchange(&g_cb_fail, 3);
                }
            } else if (mode == 4) {
                if (g_SetChildRoot(g_cb_child, NULL) != STATUS_SUCCESS_VAL) {
                    InterlockedExchange(&g_cb_fail, 4);
                }
            }
        }
    }
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static HANDLE rd_handle(const uint8_t *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return (HANDLE)v;
}

static LONG run_batch(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    const uint32_t *words,
    size_t count,
    ULONG *out_proc,
    BYTE *out_del
) {
    uint8_t *dst = (uint8_t *)map;
    for (size_t i = 0; i < count; ++i) {
        wr_u32(dst + i * 4u, words[i]);
    }
    ULONG proc = 0u;
    BYTE del = 0u;
    LONG st = pBatch(ch_id, (ULONG)(count * 4u), &proc, &del);
    if (out_proc) *out_proc = proc;
    if (out_del) *out_del = del;
    return st;
}

static void paint_solid(
    PFN_GetDC pGetDC,
    PFN_GetWindowDC pGetWindowDC,
    PFN_ReleaseDC pReleaseDC,
    PFN_FillRect pFillRect,
    PFN_CreateSolidBrush pCreateSolidBrush,
    PFN_DeleteObject pDeleteObject,
    HWND hwnd,
    int w,
    int h,
    COLORREF color,
    BOOL client_only
) {
    HDC dc = client_only ? pGetDC(hwnd) : pGetWindowDC(hwnd);
    if (!dc) return;
    HBRUSH br = pCreateSolidBrush(color);
    RECT rc = {0, 0, w, h};
    pFillRect(dc, &rc, br);
    pDeleteObject(br);
    pReleaseDC(hwnd, dc);
}

static HBITMAP create_dib32(
    PFN_CreateDIBSection pCreateDIBSection,
    HDC dc,
    int w,
    int h,
    uint32_t bgra,
    uint32_t **out_bits
) {
    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    void *bits = NULL;
    HBITMAP bmp = pCreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &bits, NULL, 0);
    if (bmp && bits) {
        uint32_t *px = (uint32_t *)bits;
        for (int i = 0; i < w * h; ++i) {
            px[i] = bgra;
        }
        if (out_bits) *out_bits = px;
    }
    return bmp;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE dwm  = LoadLibraryW(L"dwmapi.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    HMODULE g32  = LoadLibraryW(L"gdi32.dll");
    CHECK(w32u && dwm && u32 && g32);
    CHECK(is_port_builtin(w32u) && is_port_builtin(dwm)
          && is_port_builtin(u32) && is_port_builtin(g32));

    BIND(w32u, NtDCompositionCreateSharedResourceHandle, PFN_NtDCompositionCreateSharedResourceHandle);
    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    BIND(w32u, NtDCompositionDuplicateHandleToProcess, PFN_NtDCompositionDuplicateHandleToProcess);
    BIND(w32u, NtDCompositionCreateSynchronizationObject, PFN_NtDCompositionCreateSynchronizationObject);
    BIND(w32u, NtDCompositionReleaseAllResources, PFN_NtDCompositionReleaseAllResources);
    BIND(w32u, NtDCompositionGetDeletedResources, PFN_NtDCompositionGetDeletedResources);
    BIND(w32u, NtDCompositionRegisterThumbnailVisual, PFN_NtDCompositionRegisterThumbnailVisual);
    BIND(w32u, NtDCompositionRegisterVirtualDesktopVisual, PFN_NtDCompositionRegisterVirtualDesktopVisual);
    BIND(w32u, NtDCompositionSetChildRootVisual, PFN_NtDCompositionSetChildRootVisual);

    BIND(dwm, DwmRegisterThumbnail, PFN_DwmRegisterThumbnail);
    BIND(dwm, DwmQueryThumbnailSourceSize, PFN_DwmQueryThumbnailSourceSize);
    BIND(dwm, DwmUpdateThumbnailProperties, PFN_DwmUpdateThumbnailProperties);
    BIND(dwm, DwmUnregisterThumbnail, PFN_DwmUnregisterThumbnail);
    BIND(dwm, DwmSetWindowAttribute, PFN_DwmSetWindowAttribute);
    BIND(dwm, DwmSetIconicThumbnail, PFN_DwmSetIconicThumbnail);
    BIND(dwm, DwmInvalidateIconicBitmaps, PFN_DwmInvalidateIconicBitmaps);
    PFN_DwmpQueryThumbnailType pDwmpQueryThumbnailType =
        (PFN_DwmpQueryThumbnailType)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(114));
    PFN_DwmpUpdateSharedVirtualDesktopVisual pDwmpUpdateSharedVirtualDesktopVisual =
        (PFN_DwmpUpdateSharedVirtualDesktopVisual)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(164));
    CHECK(pDwmpQueryThumbnailType && pDwmpUpdateSharedVirtualDesktopVisual);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, GetDC, PFN_GetDC);
    BIND(u32, GetWindowDC, PFN_GetWindowDC);
    BIND(u32, ReleaseDC, PFN_ReleaseDC);
    BIND(u32, FillRect, PFN_FillRect);
    BIND(u32, PrintWindow, PFN_PrintWindow);

    BIND(g32, CreateCompatibleDC, PFN_CreateCompatibleDC);
    BIND(g32, DeleteDC, PFN_DeleteDC);
    BIND(g32, CreateDIBSection, PFN_CreateDIBSection);
    BIND(g32, SelectObject, PFN_SelectObject);
    BIND(g32, DeleteObject, PFN_DeleteObject);
    BIND(g32, CreateSolidBrush, PFN_CreateSolidBrush);
    BIND(g32, GetPixel, PFN_GetPixel);

    g_DefWindowProcW = pDefWindowProcW;
    g_DwmUpdateThumb = pDwmUpdateThumbnailProperties;
    g_DwmUnregThumb  = pDwmUnregisterThumbnail;
    g_DestroyWindow  = pDestroyWindow;
    g_SetChildRoot   = pNtDCompositionSetChildRootVisual;

    BYTE *pair = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro   = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0u;
    CHECK(pair && ro);
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    const wchar_t *kClass = L"zero_shared296_cls";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = shared296_wndproc;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND dest  = pCreateWindowExW(0, kClass, NULL, WS_POPUP | WS_VISIBLE, 10, 10, 64, 64, NULL, NULL, NULL, NULL);
    HWND src   = pCreateWindowExW(0, kClass, NULL, WS_POPUP | WS_VISIBLE, 90, 10, 24, 16, NULL, NULL, NULL, NULL);
    HWND child = pCreateWindowExW(0, kClass, NULL, WS_CHILD | WS_VISIBLE, 48, 48, 12, 12, dest, NULL, NULL, NULL);
    HWND desktop = pGetDesktopWindow();
    CHECK(dest && src && child && desktop);

    HANDLE h_vis = NULL, h_cap = NULL, h_reg = NULL, h_sync = NULL;
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, &h_vis) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_CAPTURE_CONTROLLER, &h_cap) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_REGION_GEOMETRY, &h_reg) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateSynchronizationObject(&h_sync) == STATUS_SUCCESS_VAL);
    HANDLE h_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(h_ev != NULL);

    // 1. Scoped first probes: validation, SEH guard pages, handle types, LastError preservation.
    const DWORD sentinel_err = 0x2960CAFEu;
    SetLastError(sentinel_err);

    RECT rc_dst = {0, 0, 16, 16};
    RECT rc_src = {0, 0, 12, 12};
    uint64_t tid = 0x5348029600000001ULL;

    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, NULL, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(
              dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u,
              (const uint64_t *)(const void *)(pair + PAGE_STRIDE), h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(
              dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u,
              (const uint64_t *)(const void *)(pair + PAGE_STRIDE - 4u), h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(
              dest, src, 0x4u, 0x9u,
              (const RECT *)(const void *)(pair + PAGE_STRIDE - 8u), &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(
              dest, src, 0x4u, 0x9u, &rc_dst,
              (const RECT *)(const void *)(pair + PAGE_STRIDE - 8u), 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);

    RECT bad_origin = {1, 0, 16, 16};
    RECT bad_order  = {0, 0, -1, 16};
    RECT bad_src    = {-1, 0, 8, 8};
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u | 0x2u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_NOT_SUPPORTED_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u | 0x10u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u | 0x04000000u, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_NOT_SUPPORTED_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u | 0x0C000000u, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, NULL, 0x1u | 0x4u, 0x9u | DWM_TNP_RECTSOURCE_VAL, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_NOT_SUPPORTED_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x1u, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &bad_origin, &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &bad_order, &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0xBu, &rc_dst, &bad_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, dest, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, NULL)
          == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, (HANDLE)(uintptr_t)0xBAD0u)
          == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_ev)
          == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_sync)
          == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_cap)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_reg)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(child, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(GetLastError() == sentinel_err);

    // 1b. Bidirectional collision safety between native THUMBNAILS handles and direct IDs.
    HANDLE h_native = NULL, h_native2 = NULL;
    CHECK(pDwmRegisterThumbnail(dest, src, &h_native) == HR_S_OK && h_native != NULL);
    uint64_t native_tid = (uint64_t)(uintptr_t)h_native;
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &native_tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterVirtualDesktopVisual(dest, &native_tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);
    uint64_t next_tid = native_tid + 1u;
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &next_tid, h_vis)
          == STATUS_SUCCESS_VAL);
    CHECK(pDwmRegisterThumbnail(dest, src, &h_native2) == HR_S_OK && h_native2 != NULL);
    CHECK((uint64_t)(uintptr_t)h_native2 != next_tid);
    SIZE sz_col = {0, 0};
    CHECK(pDwmQueryThumbnailSourceSize(h_native, &sz_col) == HR_S_OK);
    CHECK(pDwmQueryThumbnailSourceSize((HANDLE)(uintptr_t)next_tid, &sz_col) == HR_S_OK);
    CHECK(pDwmQueryThumbnailSourceSize(h_native2, &sz_col) == HR_S_OK);
    CHECK(pDwmUnregisterThumbnail(h_native2) == HR_S_OK);
    CHECK(pDwmUnregisterThumbnail((HANDLE)(uintptr_t)next_tid) == HR_S_OK);
    CHECK(pDwmUnregisterThumbnail(h_native) == HR_S_OK);

    // 2. Positive thumbnail flow using share286 channel cmd 2 + cmd 9 + deleted278 cmd 19 + cmd 4.
    HANDLE ch1_h = NULL, ch2_h = NULL;
    SIZE_T sz1 = PAGE_STRIDE, sz2 = PAGE_STRIDE;
    void *map1 = NULL, *map2 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch1_h, &sz1, &map1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch2_h, &sz2, &map2) == STATUS_SUCCESS_VAL);
    ULONG ch1 = (ULONG)(uintptr_t)ch1_h;
    ULONG ch2 = (ULONG)(uintptr_t)ch2_h;

    const uint32_t w_create_export[] = {
        CMD_CREATE_RESOURCE, 1u, MIL_TYPE_VISUAL, 1u,
        CMD_OPEN_SHARED_HANDLE, 1u, 0u, 0u,
    };
    ULONG proc_cnt = 0u;
    BYTE has_del = 0u;
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_create_export, 8u, &proc_cnt, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc_cnt == 2u && has_del == 0u);
    HANDLE h_ch_vis = rd_handle((const uint8_t *)map1 + 6u * 4u);
    CHECK(h_ch_vis != NULL);

    HANDLE h_ch_dup = NULL;
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_ch_vis, (LONG)GetCurrentProcessId(), &h_ch_dup)
          == STATUS_SUCCESS_VAL);

    // Register via odd (+1) aligned buffers with guard bytes.
    BYTE odd_tid[10], odd_dst[18], odd_src[18];
    memset(odd_tid, 0x5Au, sizeof(odd_tid));
    memset(odd_dst, 0x6Bu, sizeof(odd_dst));
    memset(odd_src, 0x7Cu, sizeof(odd_src));
    RECT reg_dst = {0, 0, 12, 10};
    RECT reg_src = {2, 2, 10, 8};
    memcpy(odd_tid + 1, &tid, sizeof(tid));
    memcpy(odd_dst + 1, &reg_dst, sizeof(reg_dst));
    memcpy(odd_src + 1, &reg_src, sizeof(reg_src));

    SetLastError(sentinel_err);
    CHECK(pNtDCompositionRegisterThumbnailVisual(
              dest, src, 0x4u | 0x8u,
              DWM_TNP_RECTDESTINATION_VAL | DWM_TNP_RECTSOURCE_VAL | DWM_TNP_OPACITY_VAL
                  | DWM_TNP_VISIBLE_VAL | DWM_TNP_CLIENTONLY_VAL,
              (const RECT *)(const void *)(odd_dst + 1),
              (const RECT *)(const void *)(odd_src + 1),
              255u,
              (const uint64_t *)(const void *)(odd_tid + 1),
              h_ch_dup) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == sentinel_err);
    CHECK(odd_tid[0] == 0x5Au && odd_tid[9] == 0x5Au);
    CHECK(odd_dst[0] == 0x6Bu && odd_dst[17] == 0x6Bu);
    CHECK(odd_src[0] == 0x7Cu && odd_src[17] == 0x7Cu);

    // Exclusive 0xb5 reader lease blocks competing channel read-open and second registration.
    uint32_t h_lo = (uint32_t)(uintptr_t)h_ch_vis;
    uint32_t h_hi = (uint32_t)((uintptr_t)h_ch_vis >> 32);
    const uint32_t w_open_r[] = {CMD_OPEN_SHARED_RESOURCE, 1u, h_lo, h_hi, MIL_TYPE_VISUAL, 0u};
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_open_r, 6u, NULL, NULL)
          == STATUS_ACCESS_DENIED_VAL);
    uint64_t tid2 = tid + 1u;
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid2, h_ch_vis)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_vis)
          == STATUS_INVALID_PARAMETER_VAL);

    // Writer channel performs hierarchy ops + cmd 19 tag + cmd 4 release -> deleted278 drains exact tag!
    const uint64_t tag_vis = 0x2960CAFE00000001ULL;
    const uint32_t w_tag_rel[] = {
        CMD_CREATE_RESOURCE, 2u, MIL_TYPE_VISUAL, 0u,
        CMD_ADD_VISUAL_CHILD, 1u, 2u, 1u, 0u,
        CMD_REMOVE_VISUAL_CHILD, 1u, 2u,
        CMD_SET_DELETED_TAG, 1u, (uint32_t)tag_vis, (uint32_t)(tag_vis >> 32),
        CMD_RELEASE_RESOURCE, 1u,
    };
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_tag_rel, 18u, &proc_cnt, &has_del)
          == STATUS_SUCCESS_VAL);
    CHECK(proc_cnt == 5u && has_del == 1u);
    uint64_t drained[8];
    ULONG got = 0u;
    CHECK(pNtDCompositionGetDeletedResources(ch1, 8u, drained, &got) == STATUS_SUCCESS_VAL);
    CHECK(got == 1u && drained[0] == tag_vis);

    // 3. Real dwmapi & PrintWindow consumption (source size, thumbnail type, live GDI + iconic override).
    SIZE sz_out = {0, 0};
    CHECK(pDwmQueryThumbnailSourceSize((HANDLE)(uintptr_t)tid, &sz_out) == HR_S_OK);
    CHECK(sz_out.cx == 24 && sz_out.cy == 16);
    CHECK(pDwmQueryThumbnailSourceSize((HANDLE)(uintptr_t)tid, (SIZE *)(void *)ro) == HR_E_INVALIDARG);

    DWORD thumb_kind = 99u;
    CHECK(pDwmpQueryThumbnailType((HANDLE)(uintptr_t)tid, &thumb_kind) == HR_S_OK);
    CHECK(thumb_kind == 0u);

    const COLORREF paint_color = RGB(0x99, 0x66, 0x33);
    paint_solid(pGetDC, pGetWindowDC, pReleaseDC, pFillRect, pCreateSolidBrush, pDeleteObject,
                src, 24, 16, paint_color, TRUE);

    HDC memdc = pCreateCompatibleDC(NULL);
    uint32_t *bits = NULL;
    HBITMAP dib = create_dib32(pCreateDIBSection, memdc, 64, 64, 0xFF000000u, &bits);
    CHECK(memdc && dib && bits);
    HGDIOBJ old_bmp = pSelectObject(memdc, dib);

    CHECK(pPrintWindow(dest, memdc, PW_CLIENTONLY_VAL));
    CHECK(pGetPixel(memdc, 4, 4) == paint_color);
    CHECK(pGetPixel(memdc, 20, 20) == 0u);

    DWORD one = 1u, zero = 0u;
    CHECK(pDwmSetWindowAttribute(src, DWMWA_FORCE_ICONIC_VAL, &one, sizeof(one)) == HR_S_OK);
    CHECK(pDwmSetWindowAttribute(src, DWMWA_HAS_ICONIC_BITMAP_VAL, &one, sizeof(one)) == HR_S_OK);
    CHECK(pDwmpQueryThumbnailType((HANDLE)(uintptr_t)tid, &thumb_kind) == HR_S_OK);
    CHECK(thumb_kind == 3u);

    HDC icon_dc = pCreateCompatibleDC(NULL);
    HBITMAP icon_bmp = create_dib32(pCreateDIBSection, icon_dc, 4, 4, 0xFFAABBCCu, NULL);
    CHECK(icon_dc && icon_bmp);
    CHECK(pDwmSetIconicThumbnail(src, icon_bmp, 0u) == HR_S_OK);
    CHECK(pDwmpQueryThumbnailType((HANDLE)(uintptr_t)tid, &thumb_kind) == HR_S_OK);
    CHECK(thumb_kind == 4u);

    for (int i = 0; i < 64 * 64; ++i) bits[i] = 0xFF000000u;
    CHECK(pPrintWindow(dest, memdc, PW_CLIENTONLY_VAL));
    CHECK(pGetPixel(memdc, 4, 4) == 0x00CCBBAAu);
    CHECK(pDwmInvalidateIconicBitmaps(src) == HR_S_OK);
    CHECK(pDwmpQueryThumbnailType((HANDLE)(uintptr_t)tid, &thumb_kind) == HR_S_OK);
    CHECK(thumb_kind == 3u);
    CHECK(pDeleteObject(icon_bmp));
    CHECK(pDeleteDC(icon_dc));
    CHECK(pDwmSetWindowAttribute(src, DWMWA_FORCE_ICONIC_VAL, &zero, sizeof(zero)) == HR_S_OK);
    CHECK(pDwmSetWindowAttribute(src, DWMWA_HAS_ICONIC_BITMAP_VAL, &zero, sizeof(zero)) == HR_S_OK);

    // 4. Callback revalidation inside WM_PAINT during PrintWindow.
    g_cb_target = dest;
    g_cb_tid    = tid;
    g_cb_hits   = 0;
    g_cb_fail   = 0;

    // Mode 1: update destination rect to (8,8)-(16,16) in-flight.
    InterlockedExchange(&g_cb_mode, 1);
    for (int i = 0; i < 64 * 64; ++i) bits[i] = 0xFF000000u;
    CHECK(pPrintWindow(dest, memdc, PW_CLIENTONLY_VAL));
    CHECK(g_cb_fail == 0 && g_cb_hits == 1);
    CHECK(pGetPixel(memdc, 2, 2) == 0u);
    CHECK(pGetPixel(memdc, 10, 10) == paint_color);

    // Mode 2: unregister thumbnail inside WM_PAINT -> zero stale draw & reader lease released.
    InterlockedExchange(&g_cb_mode, 2);
    for (int i = 0; i < 64 * 64; ++i) bits[i] = 0xFF000000u;
    CHECK(pPrintWindow(dest, memdc, PW_CLIENTONLY_VAL));
    CHECK(g_cb_fail == 0 && g_cb_hits == 2);
    CHECK(pGetPixel(memdc, 10, 10) == 0u);
    CHECK(pDwmQueryThumbnailSourceSize((HANDLE)(uintptr_t)tid, &sz_out) == HR_E_INVALIDARG);

    const uint64_t tag_r = 0x2960CAFE00000002ULL;
    const uint32_t w_open_tag[] = {
        CMD_OPEN_SHARED_RESOURCE, 3u, h_lo, h_hi, MIL_TYPE_VISUAL, 0u,
        CMD_SET_DELETED_TAG, 3u, (uint32_t)tag_r, (uint32_t)(tag_r >> 32),
    };
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_open_tag, 10u, NULL, NULL)
          == STATUS_SUCCESS_VAL);
    BYTE pending = 0u;
    CHECK(pNtDCompositionReleaseAllResources(ch2, &pending) == STATUS_SUCCESS_VAL);
    CHECK(pending == 1u);
    CHECK(pNtDCompositionGetDeletedResources(ch2, 8u, drained, &got) == STATUS_SUCCESS_VAL);
    CHECK(got == 1u && drained[0] == tag_r);

    // Mode 3: re-register and destroy src inside WM_PAINT -> zero stale draw & lease released.
    tid += 10u;
    CHECK(pNtDCompositionRegisterThumbnailVisual(dest, src, 0x4u, 0x9u, &rc_dst, &rc_src, 255u, &tid, h_ch_vis)
          == STATUS_SUCCESS_VAL);
    g_cb_tid = tid;
    g_cb_victim = src;
    InterlockedExchange(&g_cb_mode, 3);
    for (int i = 0; i < 64 * 64; ++i) bits[i] = 0xFF000000u;
    CHECK(pPrintWindow(dest, memdc, PW_CLIENTONLY_VAL));
    CHECK(g_cb_fail == 0 && g_cb_hits == 3);
    CHECK(pGetPixel(memdc, 4, 4) == 0u);
    CHECK(pDwmQueryThumbnailSourceSize((HANDLE)(uintptr_t)tid, &sz_out) == HR_E_INVALIDARG);
    const uint32_t w_open_rel[] = {
        CMD_OPEN_SHARED_RESOURCE, 4u, h_lo, h_hi, MIL_TYPE_VISUAL, 0u,
        CMD_RELEASE_RESOURCE, 4u,
    };
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_open_rel, 8u, NULL, NULL)
          == STATUS_SUCCESS_VAL);
    g_cb_target = NULL;

    // 5. NtDCompositionRegisterVirtualDesktopVisual + dwmapi!#164 + PrintWindow filtering.
    HANDLE h_vd = NULL;
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, &h_vd) == STATUS_SUCCESS_VAL);
    uint64_t vd_tid = 0x5644029600000001ULL;

    CHECK(pNtDCompositionRegisterVirtualDesktopVisual(dest, NULL, h_vd) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterVirtualDesktopVisual(
              dest, (const uint64_t *)(const void *)(pair + PAGE_STRIDE - 4u), h_vd)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterVirtualDesktopVisual(dest, &vd_tid, NULL) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionRegisterVirtualDesktopVisual(dest, &vd_tid, h_ev) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionRegisterVirtualDesktopVisual(dest, &vd_tid, h_cap) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionRegisterVirtualDesktopVisual(child, &vd_tid, h_vd) == STATUS_INVALID_PARAMETER_VAL);

    BYTE odd_vd_tid[10];
    memset(odd_vd_tid, 0x4Du, sizeof(odd_vd_tid));
    memcpy(odd_vd_tid + 1, &vd_tid, sizeof(vd_tid));
    SetLastError(sentinel_err);
    CHECK(pNtDCompositionRegisterVirtualDesktopVisual(
              dest, (const uint64_t *)(const void *)(odd_vd_tid + 1), h_vd) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == sentinel_err);
    CHECK(odd_vd_tid[0] == 0x4Du && odd_vd_tid[9] == 0x4Du);

    uint32_t vd_lo = (uint32_t)(uintptr_t)h_vd;
    uint32_t vd_hi = (uint32_t)((uintptr_t)h_vd >> 32);
    const uint32_t w_vd_busy[] = {CMD_OPEN_SHARED_RESOURCE, 5u, vd_lo, vd_hi, MIL_TYPE_VISUAL, 0u};
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_vd_busy, 6u, NULL, NULL)
          == STATUS_ACCESS_DENIED_VAL);

    // Query virtual screen via #164 first, then create win_a & win_b covering 1/4 screen panels.
    BYTE odd_src_out[18], odd_sz_out[10];
    memset(odd_src_out, 0x22u, sizeof(odd_src_out));
    memset(odd_sz_out, 0x33u, sizeof(odd_sz_out));
    CHECK(pDwmpUpdateSharedVirtualDesktopVisual(
              (HANDLE)(uintptr_t)vd_tid, NULL, 0u, NULL, 0u,
              (RECT *)(void *)(odd_src_out + 1), (SIZE *)(void *)(odd_sz_out + 1)) == HR_S_OK);
    CHECK(odd_src_out[0] == 0x22u && odd_src_out[17] == 0x22u);
    CHECK(odd_sz_out[0] == 0x33u && odd_sz_out[9] == 0x33u);

    RECT scr = {0, 0, 0, 0};
    SIZE scr_sz = {0, 0};
    memcpy(&scr, odd_src_out + 1, sizeof(scr));
    memcpy(&scr_sz, odd_sz_out + 1, sizeof(scr_sz));
    CHECK(scr_sz.cx > 0 && scr_sz.cy > 0);

    int panel_w = scr_sz.cx / 4;
    if (panel_w < 64) panel_w = 64;
    if (panel_w > 512) panel_w = 512;
    int panel_h = scr_sz.cy / 4;
    if (panel_h < 64) panel_h = 64;
    if (panel_h > 512) panel_h = 512;

    HWND win_a = pCreateWindowExW(
        0, kClass, NULL, WS_POPUP | WS_VISIBLE, scr.left, scr.top, panel_w, panel_h, NULL, NULL, NULL, NULL);
    HWND win_b = pCreateWindowExW(
        0, kClass, NULL, WS_POPUP | WS_VISIBLE, scr.left + panel_w, scr.top, panel_w, panel_h, NULL, NULL, NULL, NULL);
    CHECK(win_a && win_b);

    const COLORREF color_a = RGB(0xEE, 0x88, 0x11);
    const COLORREF color_b = RGB(0x11, 0x22, 0xEE);
    paint_solid(pGetDC, pGetWindowDC, pReleaseDC, pFillRect, pCreateSolidBrush, pDeleteObject,
                win_a, panel_w, panel_h, color_a, FALSE);
    paint_solid(pGetDC, pGetWindowDC, pReleaseDC, pFillRect, pCreateSolidBrush, pDeleteObject,
                win_b, panel_w, panel_h, color_b, FALSE);

    HWND inc_list[2] = {win_a, win_b};
    HWND exc_list[1] = {win_b};
    CHECK(pDwmpUpdateSharedVirtualDesktopVisual(
              (HANDLE)(uintptr_t)vd_tid, inc_list, 2u, exc_list, 1u, &scr, &scr_sz) == HR_S_OK);

    THUMB_PROPS_PACKED vd_props;
    memset(&vd_props, 0, sizeof(vd_props));
    vd_props.dwFlags = DWM_TNP_RECTSOURCE_VAL;
    vd_props.rcSource.right = 10;
    vd_props.rcSource.bottom = 10;
    CHECK(pDwmUpdateThumbnailProperties((HANDLE)(uintptr_t)vd_tid, &vd_props) == HR_E_NOTIMPL);

    memset(&vd_props, 0, sizeof(vd_props));
    vd_props.dwFlags = DWM_TNP_RECTDESTINATION_VAL | DWM_TNP_VISIBLE_VAL;
    vd_props.rcDestination.right = 64;
    vd_props.rcDestination.bottom = 64;
    vd_props.fVisible = TRUE;
    CHECK(pDwmUpdateThumbnailProperties((HANDLE)(uintptr_t)vd_tid, &vd_props) == HR_S_OK);

    int sx_a = (int)((int64_t)(panel_w / 2) * 64 / scr_sz.cx);
    int sx_b = (int)((int64_t)(panel_w + panel_w / 2) * 64 / scr_sz.cx);
    int sy   = (int)((int64_t)(panel_h / 2) * 64 / scr_sz.cy);

    for (int i = 0; i < 64 * 64; ++i) bits[i] = 0xFF000000u;
    CHECK(pPrintWindow(dest, memdc, PW_CLIENTONLY_VAL));
    CHECK(pGetPixel(memdc, sx_a, sy) == color_a);
    CHECK(pGetPixel(memdc, sx_b, sy) == 0u);

    CHECK(pDwmSetWindowAttribute(win_a, DWMWA_CLOAK_VAL, &one, sizeof(one)) == HR_S_OK);
    for (int i = 0; i < 64 * 64; ++i) bits[i] = 0xFF000000u;
    CHECK(pPrintWindow(dest, memdc, PW_CLIENTONLY_VAL));
    CHECK(pGetPixel(memdc, sx_a, sy) == 0u);
    CHECK(pDwmSetWindowAttribute(win_a, DWMWA_CLOAK_VAL, &zero, sizeof(zero)) == HR_S_OK);

    CHECK(pDwmUnregisterThumbnail((HANDLE)(uintptr_t)vd_tid) == HR_S_OK);
    const uint32_t w_vd_free[] = {
        CMD_OPEN_SHARED_RESOURCE, 6u, vd_lo, vd_hi, MIL_TYPE_VISUAL, 0u,
        CMD_RELEASE_RESOURCE, 6u,
    };
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_vd_free, 8u, NULL, NULL)
          == STATUS_SUCCESS_VAL);

    // 6. NtDCompositionSetChildRootVisual: validation, idempotency, replace, callback detach, DestroyWindow.
    HANDLE h_c1 = NULL, h_c2 = NULL, h_c1_dup = NULL;
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, &h_c1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, &h_c2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_c1, (LONG)GetCurrentProcessId(), &h_c1_dup)
          == STATUS_SUCCESS_VAL);

    CHECK(pNtDCompositionSetChildRootVisual(child, (HANDLE)(uintptr_t)0xBAD1u) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionSetChildRootVisual(child, h_ev) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionSetChildRootVisual(child, h_cap) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetChildRootVisual(NULL, h_c1) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetChildRootVisual(desktop, h_c1) == STATUS_INVALID_PARAMETER_VAL);

    SetLastError(sentinel_err);
    CHECK(pNtDCompositionSetChildRootVisual(child, h_c1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionSetChildRootVisual(child, h_c1_dup) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionSetChildRootVisual(win_a, h_c1) == STATUS_ACCESS_DENIED_VAL);
    CHECK(GetLastError() == sentinel_err);

    uint32_t c1_lo = (uint32_t)(uintptr_t)h_c1;
    uint32_t c1_hi = (uint32_t)((uintptr_t)h_c1 >> 32);
    uint32_t c2_lo = (uint32_t)(uintptr_t)h_c2;
    uint32_t c2_hi = (uint32_t)((uintptr_t)h_c2 >> 32);
    const uint32_t w_c1_busy[] = {CMD_OPEN_SHARED_RESOURCE, 7u, c1_lo, c1_hi, MIL_TYPE_VISUAL, 0u};
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_c1_busy, 6u, NULL, NULL)
          == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionSetChildRootVisual(win_a, h_c2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionSetChildRootVisual(child, h_c2) == STATUS_ACCESS_DENIED_VAL);
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_c1_busy, 6u, NULL, NULL)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionSetChildRootVisual(win_a, NULL) == STATUS_SUCCESS_VAL);

    CHECK(pNtDCompositionSetChildRootVisual(child, h_c2) == STATUS_SUCCESS_VAL);
    const uint32_t w_c1_free[] = {
        CMD_OPEN_SHARED_RESOURCE, 8u, c1_lo, c1_hi, MIL_TYPE_VISUAL, 0u,
        CMD_RELEASE_RESOURCE, 8u,
    };
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_c1_free, 8u, NULL, NULL)
          == STATUS_SUCCESS_VAL);
    const uint32_t w_c2_busy[] = {CMD_OPEN_SHARED_RESOURCE, 9u, c2_lo, c2_hi, MIL_TYPE_VISUAL, 0u};
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_c2_busy, 6u, NULL, NULL)
          == STATUS_ACCESS_DENIED_VAL);

    // Re-entrant WM_PAINT Mode 4 detaches child root visual and releases h_c2.
    g_cb_target = dest;
    g_cb_child  = child;
    g_cb_hits   = 0;
    g_cb_fail   = 0;
    InterlockedExchange(&g_cb_mode, 4);
    CHECK(pPrintWindow(dest, memdc, PW_CLIENTONLY_VAL));
    CHECK(g_cb_fail == 0 && g_cb_hits == 1);
    const uint32_t w_c2_free[] = {
        CMD_OPEN_SHARED_RESOURCE, 10u, c2_lo, c2_hi, MIL_TYPE_VISUAL, 0u,
        CMD_RELEASE_RESOURCE, 10u,
    };
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_c2_free, 8u, NULL, NULL)
          == STATUS_SUCCESS_VAL);

    // Re-attach h_c2 then DestroyWindow(child) -> releases h_c2 cleanly.
    SetLastError(sentinel_err);
    CHECK(pNtDCompositionSetChildRootVisual(child, h_c2) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == sentinel_err);
    CHECK(pDestroyWindow(child));
    CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_c2_free, 8u, NULL, NULL)
          == STATUS_SUCCESS_VAL);

    g_cb_target = NULL;
    CHECK(pSelectObject(memdc, old_bmp) != NULL);
    CHECK(pDeleteObject(dib));
    CHECK(pDeleteDC(memdc));
    CHECK(pDestroyWindow(win_b));
    CHECK(pDestroyWindow(win_a));
    CHECK(pDestroyWindow(dest));
    CHECK(pUnregisterClassW(kClass, NULL));
    CHECK(pNtDCompositionDestroyChannel(ch2_h) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDestroyChannel(ch1_h) == STATUS_SUCCESS_VAL);
    CHECK(CloseHandle(h_c1_dup));
    CHECK(CloseHandle(h_c2));
    CHECK(CloseHandle(h_c1));
    CHECK(CloseHandle(h_vd));
    CHECK(CloseHandle(h_ch_dup));
    CHECK(CloseHandle(h_ch_vis));
    CHECK(CloseHandle(h_ev));
    CHECK(CloseHandle(h_sync));
    CHECK(CloseHandle(h_reg));
    CHECK(CloseHandle(h_cap));
    CHECK(CloseHandle(h_vis));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    puts("PASS zero_shared296");
    return 0;
}
