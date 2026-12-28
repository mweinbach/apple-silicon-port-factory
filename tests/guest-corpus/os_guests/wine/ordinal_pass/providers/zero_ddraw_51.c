// Dynamic Win64 guest test for verified guest-local ddraw.dll retail exports:
//   DDInternalLock    (retail #5, RVA 0x38790)
//   DDInternalUnlock  (retail #6, RVA 0x387b0)
//   DSoundHelp        (retail #7, RVA 0x3d840)
// Exercises positive/negative paths, unaligned (+1 byte) guest DDI structs and
// output pointers, HAL/HEL surface & execute-buffer Lock/Unlock guest callbacks,
// GET_LPDDRAWSURFACE_GBL_MORE dwContentsStamp wraparound, lpRectList validation,
// user32 ANSI & Unicode window subclassing via DSoundHelp, iconic WM_ACTIVATEAPP
// suppression, stacked-subclass deferred unhook, WM_NCDESTROY cleanup, and
// presence of withheld Wine 12 exception stubs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

/* DirectDraw HRESULTs (<ddraw.h>) */
#define LOCAL_DD_OK                     ((HRESULT)0x00000000L)
#define LOCAL_DDERR_INVALIDPARAMS       ((HRESULT)0x80070057L)
#define LOCAL_DDERR_INVALIDRECT         ((HRESULT)0x88760096L)
#define LOCAL_DDERR_SURFACEBUSY         ((HRESULT)0x887601AEL)
#define LOCAL_DDERR_SURFACELOST         ((HRESULT)0x887601C2L)
#define LOCAL_DDERR_WASSTILLDRAWING     ((HRESULT)0x8876021CL)
#define LOCAL_DDERR_NOHWND              ((HRESULT)0x88760239L)
#define LOCAL_DDERR_HWNDALREADYSET      ((HRESULT)0x8876023BL)
#define LOCAL_DDERR_NOTLOCKED           ((HRESULT)0x88760248L)

/* DirectDraw DDI constants (<ddrawi.h>) */
#define LOCAL_DDHAL_DRIVER_NOTHANDLED   0u
#define LOCAL_DDHAL_DRIVER_HANDLED      1u

#define LOCAL_DDSCAPS_SYSTEMMEMORY      0x00000800u
#define LOCAL_DDSCAPS_VIDEOMEMORY       0x00004000u
#define LOCAL_DDSCAPS_EXECUTEBUFFER     0x00800000u

#define LOCAL_DDRAWISURF_HELCB          0x02000000u
#define LOCAL_DDRAWISURF_INVALID        0x10000000u

#define LOCAL_DDRAWISURFGBL_SYSMEMREQ   0x00000002u
#define LOCAL_DDRAWI_DISPLAYDRV         0x00000020u

/* Verified Win64 DDI byte offsets (<ddrawi.h>, retail ddraw.dll) */
#define OFF_SURF_LCL_MORE               0x00u
#define OFF_SURF_LCL_GBL                0x08u
#define OFF_SURF_LCL_FLAGS              0x30u
#define OFF_SURF_LCL_CAPS               0x34u
#define SURF_LCL_SIZE                   0x38u

#define OFF_SURF_MORE_DD_LCL            0x10u
#define SURF_MORE_SIZE                  0x68u

#define OFF_SURF_GBL_FLAGS              0x04u
#define OFF_SURF_GBL_RECT_LIST          0x08u
#define OFF_SURF_GBL_USAGE_COUNT        0x30u
#define SURF_GBL_SIZE                   0x38u

#define OFF_SURF_GBL_MORE_STAMP         0x68u
#define SURF_GBL_MORE_SIZE              0x70u

#define OFF_RECT_LIST_LINK              0x00u
#define OFF_RECT_LIST_OWNER             0x18u
#define OFF_RECT_LIST_FLAGS             0x28u
#define RECT_LIST_SIZE                  0x30u

#define OFF_DD_LCL_GBL                  0x08u
#define OFF_DD_LCL_DDCB                 0x70u
#define OFF_DD_LCL_HDD                  0xa0u
#define DD_LCL_SIZE                     0xa8u

#define OFF_DD_GBL_FLAGS                0x04u
#define OFF_DD_GBL_SURFACE_LOCK_COUNT   0x468u
#define OFF_DD_GBL_HDD                  0x478u
#define OFF_DD_GBL_WIN16_LOCK_CNT       0x4c4u
#define DD_GBL_SIZE                     0x4c8u

#define OFF_DDCB_CB_SURF_LOCK           0x78u
#define OFF_DDCB_CB_SURF_UNLOCK         0x80u
#define OFF_DDCB_HAL_SURF_LOCK          0x160u
#define OFF_DDCB_HAL_SURF_UNLOCK        0x168u
#define OFF_DDCB_HEL_SURF_LOCK          0x248u
#define OFF_DDCB_HEL_SURF_UNLOCK        0x250u
#define OFF_DDCB_CB_EXEBUF_LOCK         0x2d8u
#define OFF_DDCB_CB_EXEBUF_UNLOCK       0x2e0u
#define OFF_DDCB_HAL_EXEBUF_LOCK        0x308u
#define OFF_DDCB_HAL_EXEBUF_UNLOCK      0x310u
#define OFF_DDCB_HEL_EXEBUF_LOCK        0x338u
#define OFF_DDCB_HEL_EXEBUF_UNLOCK      0x340u
#define DDCB_SIZE                       0x348u

/* Verified Win64 DDHAL_LOCKDATA (72 bytes) & DDHAL_UNLOCKDATA (32 bytes) */
typedef struct _LOCAL_DDHAL_LOCKDATA {
    void     *lpDD;
    void     *lpDDSurface;
    DWORD     bHasRect;
    LONG      rArea[4];
    DWORD     _pad0;
    void     *lpSurfData;
    HRESULT   ddRVal;
    DWORD     _pad1;
    uintptr_t Lock;
    DWORD     dwFlags;
    DWORD     _pad2;
} LOCAL_DDHAL_LOCKDATA;

_Static_assert(sizeof(LOCAL_DDHAL_LOCKDATA) == 0x48, "DDHAL_LOCKDATA size");
_Static_assert(offsetof(LOCAL_DDHAL_LOCKDATA, lpDDSurface) == 0x08, "lpDDSurface offset");
_Static_assert(offsetof(LOCAL_DDHAL_LOCKDATA, lpSurfData) == 0x28, "lpSurfData offset");
_Static_assert(offsetof(LOCAL_DDHAL_LOCKDATA, ddRVal) == 0x30, "ddRVal offset");
_Static_assert(offsetof(LOCAL_DDHAL_LOCKDATA, Lock) == 0x38, "Lock offset");
_Static_assert(offsetof(LOCAL_DDHAL_LOCKDATA, dwFlags) == 0x40, "dwFlags offset");

typedef struct _LOCAL_DDHAL_UNLOCKDATA {
    void     *lpDD;
    void     *lpDDSurface;
    HRESULT   ddRVal;
    DWORD     _pad0;
    uintptr_t Unlock;
} LOCAL_DDHAL_UNLOCKDATA;

_Static_assert(sizeof(LOCAL_DDHAL_UNLOCKDATA) == 0x20, "DDHAL_UNLOCKDATA size");
_Static_assert(offsetof(LOCAL_DDHAL_UNLOCKDATA, ddRVal) == 0x10, "ddRVal offset");
_Static_assert(offsetof(LOCAL_DDHAL_UNLOCKDATA, Unlock) == 0x18, "Unlock offset");

/* Export prototypes */
typedef HRESULT (WINAPI *fn_DDInternalLock)(void *, void **);
typedef HRESULT (WINAPI *fn_DDInternalUnlock)(void *);
typedef HRESULT (WINAPI *fn_DSoundHelp)(HWND, WNDPROC, DWORD);

typedef ATOM     (WINAPI *fn_RegisterClassA)(const WNDCLASSA *);
typedef BOOL     (WINAPI *fn_UnregisterClassA)(LPCSTR, HINSTANCE);
typedef ATOM     (WINAPI *fn_RegisterClassW)(const WNDCLASSW *);
typedef BOOL     (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *fn_CreateWindowExA)(DWORD, LPCSTR, LPCSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef HWND     (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT  (WINAPI *fn_DefWindowProcA)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT  (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT  (WINAPI *fn_SendMessageA)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *fn_ShowWindow)(HWND, int);
typedef LONG_PTR (WINAPI *fn_GetWindowLongPtrA)(HWND, int);
typedef LONG_PTR (WINAPI *fn_SetWindowLongPtrA)(HWND, int, LONG_PTR);
typedef LRESULT  (WINAPI *fn_CallWindowProcA)(WNDPROC, HWND, UINT, WPARAM, LPARAM);

/* Unaligned memory helpers */
static void wr_u32(BYTE *base, size_t off, DWORD v) { memcpy(base + off, &v, sizeof(v)); }
static DWORD rd_u32(const BYTE *base, size_t off) { DWORD v = 0; memcpy(&v, base + off, sizeof(v)); return v; }
static void wr_ptr(BYTE *base, size_t off, uintptr_t v) { memcpy(base + off, &v, sizeof(v)); }
static uintptr_t rd_ptr(const BYTE *base, size_t off) { uintptr_t v = 0; memcpy(&v, base + off, sizeof(v)); return v; }

/* DDHAL guest callback state */
static int       g_lock_calls = 0;
static int       g_unlock_calls = 0;
static void     *g_seen_dd = NULL;
static void     *g_seen_surf = NULL;
static uintptr_t g_seen_lock_cb = 0;
static uintptr_t g_seen_unlock_cb = 0;
static DWORD     g_seen_lock_flags = 0xFFFFFFFFu;
static DWORD     g_seen_has_rect = 0xFFFFFFFFu;
static DWORD     g_ret_lock_handled = LOCAL_DDHAL_DRIVER_HANDLED;
static HRESULT   g_ret_lock_rval = LOCAL_DD_OK;
static void     *g_ret_lock_ptr = (void *)(uintptr_t)0x55AA1234u;
static DWORD     g_ret_unlock_handled = LOCAL_DDHAL_DRIVER_HANDLED;
static HRESULT   g_ret_unlock_rval = LOCAL_DD_OK;

static DWORD WINAPI guest_ddhal_lock(LOCAL_DDHAL_LOCKDATA *d) {
    g_lock_calls++;
    g_seen_dd = d->lpDD;
    g_seen_surf = d->lpDDSurface;
    g_seen_lock_cb = d->Lock;
    g_seen_lock_flags = d->dwFlags;
    g_seen_has_rect = d->bHasRect;
    d->lpSurfData = g_ret_lock_ptr;
    d->ddRVal = g_ret_lock_rval;
    return g_ret_lock_handled;
}

static DWORD WINAPI guest_ddhal_unlock(LOCAL_DDHAL_UNLOCKDATA *d) {
    g_unlock_calls++;
    g_seen_dd = d->lpDD;
    g_seen_surf = d->lpDDSurface;
    g_seen_unlock_cb = d->Unlock;
    d->ddRVal = g_ret_unlock_rval;
    return g_ret_unlock_handled;
}

/* DSoundHelp guest WNDPROC state */
#define TEST_MSG_PING (WM_USER + 42u)

static fn_DefWindowProcA  g_pDefWindowProcA = NULL;
static fn_DefWindowProcW  g_pDefWindowProcW = NULL;
static fn_CallWindowProcA g_pCallWindowProcA = NULL;

static int    g_order_seq = 0;
static int    g_dsound_order = 0;
static int    g_base_order = 0;
static int    g_dsound_calls = 0;
static int    g_dsound2_calls = 0;
static int    g_base_a_calls = 0;
static int    g_base_w_calls = 0;
static int    g_top_calls = 0;
static WPARAM g_dsound_seen_wp = 0;
static LPARAM g_dsound_seen_lp = 0;
static WNDPROC g_top_prev = NULL;

static LRESULT CALLBACK guest_base_wndproc_a(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == TEST_MSG_PING) {
        g_base_a_calls++;
        g_base_order = ++g_order_seq;
        return (LRESULT)0x51A1;
    }
    if (msg == WM_ACTIVATEAPP) {
        g_base_a_calls++;
        return (LRESULT)0x7777;
    }
    return g_pDefWindowProcA(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK guest_base_wndproc_w(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == TEST_MSG_PING) {
        g_base_w_calls++;
        return (LRESULT)0x51B2;
    }
    return g_pDefWindowProcW(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK guest_dsound_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    (void)hwnd;
    if (msg == TEST_MSG_PING || msg == WM_ACTIVATEAPP) {
        g_dsound_calls++;
        g_dsound_order = ++g_order_seq;
        g_dsound_seen_wp = wp;
        g_dsound_seen_lp = lp;
    }
    return 0;
}

static LRESULT CALLBACK guest_dsound_wndproc_2(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    (void)hwnd;
    (void)wp;
    (void)lp;
    if (msg == TEST_MSG_PING) {
        g_dsound2_calls++;
    }
    return 0;
}

static LRESULT CALLBACK guest_top_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == TEST_MSG_PING) {
        g_top_calls++;
    }
    return g_pCallWindowProcA(g_top_prev, hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE dd = LoadLibraryW(L"ddraw.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    CHECK(dd && u32 && is_port_builtin(dd) && is_port_builtin(u32));

    GET(dd, fn_DDInternalLock, DDInternalLock);
    GET(dd, fn_DDInternalUnlock, DDInternalUnlock);
    GET(dd, fn_DSoundHelp, DSoundHelp);

    /* Confirm withheld Wine 12 stub rows remain present in the export table. */
    const char *withheld[8] = {
        "VidMemInit", "VidMemFini", "VidMemAmountFree", "VidMemLargestFree",
        "InternalLock", "InternalUnlock", "GetNextMipMap", "LateAllocateSurfaceMem"
    };
    for (int i = 0; i < 8; ++i) {
        CHECK(GetProcAddress(dd, withheld[i]) != NULL);
    }

    GET(u32, fn_RegisterClassA, RegisterClassA);
    GET(u32, fn_UnregisterClassA, UnregisterClassA);
    GET(u32, fn_RegisterClassW, RegisterClassW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExA, CreateWindowExA);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcA, DefWindowProcA);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_SendMessageA, SendMessageA);
    GET(u32, fn_ShowWindow, ShowWindow);
    GET(u32, fn_GetWindowLongPtrA, GetWindowLongPtrA);
    GET(u32, fn_SetWindowLongPtrA, SetWindowLongPtrA);
    GET(u32, fn_CallWindowProcA, CallWindowProcA);
    g_pDefWindowProcA = pDefWindowProcA;
    g_pDefWindowProcW = pDefWindowProcW;
    g_pCallWindowProcA = pCallWindowProcA;

    /* ===================================================================== */
    /* 1. DDInternalLock & DDInternalUnlock                                  */
    /* ===================================================================== */
    void *tmp_bits = NULL;
    CHECK(pDDInternalLock(NULL, &tmp_bits) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pDDInternalLock((void *)(uintptr_t)0x100, &tmp_bits) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pDDInternalUnlock(NULL) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pDDInternalUnlock((void *)(uintptr_t)0x100) == LOCAL_DDERR_INVALIDPARAMS);

    /* Allocate all DDI structs at unaligned +1 byte offsets with canary bytes. */
    BYTE raw_lcl[SURF_LCL_SIZE + 4];
    BYTE raw_more[SURF_MORE_SIZE + 4];
    BYTE raw_gbl_block[sizeof(void *) + SURF_GBL_SIZE + 4];
    BYTE raw_gbl_more[SURF_GBL_MORE_SIZE + 4];
    BYTE raw_dd_lcl[DD_LCL_SIZE + 4];
    BYTE raw_dd_gbl[DD_GBL_SIZE + 4];
    BYTE raw_ddcb[DDCB_SIZE + 4];
    BYTE raw_bits[sizeof(void *) + 4];
    memset(raw_lcl, 0, sizeof(raw_lcl));
    memset(raw_more, 0, sizeof(raw_more));
    memset(raw_gbl_block, 0, sizeof(raw_gbl_block));
    memset(raw_gbl_more, 0, sizeof(raw_gbl_more));
    memset(raw_dd_lcl, 0, sizeof(raw_dd_lcl));
    memset(raw_dd_gbl, 0, sizeof(raw_dd_gbl));
    memset(raw_ddcb, 0, sizeof(raw_ddcb));
    memset(raw_bits, 0xA5, sizeof(raw_bits));

    BYTE *surf_lcl = raw_lcl + 1;
    BYTE *surf_more = raw_more + 1;
    BYTE *surf_gbl = raw_gbl_block + 1 + sizeof(void *);
    BYTE *gbl_more = raw_gbl_more + 1;
    BYTE *dd_lcl = raw_dd_lcl + 1;
    BYTE *dd_gbl = raw_dd_gbl + 1;
    BYTE *ddcb = raw_ddcb + 1;
    void **bits_out = (void **)(void *)(raw_bits + 1);

    /* Wire GET_LPDDRAWSURFACE_GBL_MORE(surf_gbl) at surf_gbl - 8. */
    wr_ptr(surf_gbl - sizeof(void *), 0, (uintptr_t)gbl_more);
    wr_u32(gbl_more, OFF_SURF_GBL_MORE_STAMP, 0xFFFFFFFFu);

    wr_ptr(surf_lcl, OFF_SURF_LCL_MORE, (uintptr_t)surf_more);
    wr_ptr(surf_lcl, OFF_SURF_LCL_GBL, (uintptr_t)surf_gbl);
    wr_u32(surf_lcl, OFF_SURF_LCL_FLAGS, 0u);
    wr_u32(surf_lcl, OFF_SURF_LCL_CAPS, LOCAL_DDSCAPS_VIDEOMEMORY);

    wr_ptr(surf_more, OFF_SURF_MORE_DD_LCL, (uintptr_t)dd_lcl);
    wr_ptr(dd_lcl, OFF_DD_LCL_GBL, (uintptr_t)dd_gbl);
    wr_ptr(dd_lcl, OFF_DD_LCL_DDCB, (uintptr_t)ddcb);
    wr_ptr(dd_lcl, OFF_DD_LCL_HDD, (uintptr_t)0xCAFEBABEu);
    wr_u32(dd_gbl, OFF_DD_GBL_FLAGS, LOCAL_DDRAWI_DISPLAYDRV);

    uintptr_t lock_fn = (uintptr_t)(void *)guest_ddhal_lock;
    uintptr_t unlock_fn = (uintptr_t)(void *)guest_ddhal_unlock;
    uintptr_t cb_tag_lock = (uintptr_t)0x00112233u;
    uintptr_t cb_tag_unlock = (uintptr_t)0x00445566u;
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_LOCK, lock_fn);
    wr_ptr(ddcb, OFF_DDCB_CB_SURF_LOCK, cb_tag_lock);
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, unlock_fn);
    wr_ptr(ddcb, OFF_DDCB_CB_SURF_UNLOCK, cb_tag_unlock);

    /* Unlock before lock fails with DDERR_NOTLOCKED and wraps dwContentsStamp 0xFFFFFFFF -> 1. */
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DDERR_NOTLOCKED);
    CHECK(rd_u32(gbl_more, OFF_SURF_GBL_MORE_STAMP) == 1u);

    /* Lost surface fails with DDERR_SURFACELOST. */
    wr_u32(surf_lcl, OFF_SURF_LCL_FLAGS, LOCAL_DDRAWISURF_INVALID);
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DDERR_SURFACELOST);
    wr_u32(surf_lcl, OFF_SURF_LCL_FLAGS, 0u);

    /* Invalid non-executable callback rejected cleanly with zero count leak. */
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_LOCK, (uintptr_t)0x1234u);
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_LOCK, lock_fn);

    /* Positive HAL surface lock/unlock round-trip. */
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DD_OK);
    CHECK(g_lock_calls == 1);
    CHECK(g_seen_dd == (void *)dd_gbl);
    CHECK(g_seen_surf == (void *)surf_lcl);
    CHECK(g_seen_lock_cb == cb_tag_lock);
    CHECK(g_seen_has_rect == 0u && g_seen_lock_flags == 0u);
    CHECK(rd_ptr(raw_bits, 1) == (uintptr_t)g_ret_lock_ptr);
    CHECK(raw_bits[0] == 0xA5 && raw_bits[1 + sizeof(void *)] == 0xA5);
    CHECK(rd_ptr(dd_gbl, OFF_DD_GBL_HDD) == (uintptr_t)0xCAFEBABEu);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 1u);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT) == 1u);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT) == 1u);

    /* Already-locked surface returns DDERR_SURFACEBUSY. */
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DDERR_SURFACEBUSY);

    /* Invalid unlock callback fails atomically without mutating counts. */
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, (uintptr_t)0x1234u);
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 1u);
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, unlock_fn);
    wr_u32(gbl_more, OFF_SURF_GBL_MORE_STAMP, 1u);

    /* Positive HAL unlock. */
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DD_OK);
    CHECK(g_unlock_calls == 1);
    CHECK(g_seen_unlock_cb == cb_tag_unlock);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT) == 0u);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT) == 0u);
    CHECK(rd_u32(gbl_more, OFF_SURF_GBL_MORE_STAMP) == 2u);

    /* Driver NOTHANDLED writes sentinel 0x80000000 and rolls back counts. */
    g_ret_lock_handled = LOCAL_DDHAL_DRIVER_NOTHANDLED;
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DDERR_SURFACEBUSY);
    CHECK(rd_ptr(raw_bits, 1) == (uintptr_t)0x80000000u);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT) == 0u);

    /* Driver error propagates and rolls back counts. */
    g_ret_lock_handled = LOCAL_DDHAL_DRIVER_HANDLED;
    g_ret_lock_rval = LOCAL_DDERR_WASSTILLDRAWING;
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DDERR_WASSTILLDRAWING);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);
    g_ret_lock_rval = LOCAL_DD_OK;

    /* HEL surface route (DDSCAPS_SYSTEMMEMORY + SYSMEMREQUESTED). */
    wr_u32(surf_lcl, OFF_SURF_LCL_CAPS, LOCAL_DDSCAPS_SYSTEMMEMORY);
    wr_u32(surf_gbl, OFF_SURF_GBL_FLAGS, LOCAL_DDRAWISURFGBL_SYSMEMREQ);
    wr_ptr(ddcb, OFF_DDCB_HEL_SURF_LOCK, lock_fn);
    wr_ptr(ddcb, OFF_DDCB_HEL_SURF_UNLOCK, unlock_fn);
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DD_OK);
    CHECK(g_seen_lock_cb == lock_fn);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 1u);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT) == 0u);
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DD_OK);
    CHECK(g_seen_unlock_cb == unlock_fn);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);

    /* HAL & HEL execute-buffer routes. */
    wr_u32(surf_lcl, OFF_SURF_LCL_CAPS, LOCAL_DDSCAPS_VIDEOMEMORY | LOCAL_DDSCAPS_EXECUTEBUFFER);
    wr_u32(surf_gbl, OFF_SURF_GBL_FLAGS, 0u);
    wr_ptr(ddcb, OFF_DDCB_HAL_EXEBUF_LOCK, lock_fn);
    wr_ptr(ddcb, OFF_DDCB_CB_EXEBUF_LOCK, (uintptr_t)0x00778899u);
    wr_ptr(ddcb, OFF_DDCB_HAL_EXEBUF_UNLOCK, unlock_fn);
    wr_ptr(ddcb, OFF_DDCB_CB_EXEBUF_UNLOCK, (uintptr_t)0x00AABBCCu);
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DD_OK);
    CHECK(g_seen_lock_cb == (uintptr_t)0x00778899u);
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DD_OK);
    CHECK(g_seen_unlock_cb == (uintptr_t)0x00AABBCCu);

    wr_u32(surf_lcl, OFF_SURF_LCL_FLAGS, LOCAL_DDRAWISURF_HELCB);
    wr_ptr(ddcb, OFF_DDCB_HEL_EXEBUF_LOCK, lock_fn);
    wr_ptr(ddcb, OFF_DDCB_HEL_EXEBUF_UNLOCK, unlock_fn);
    CHECK(pDDInternalLock(surf_lcl, bits_out) == LOCAL_DD_OK);
    CHECK(g_seen_lock_cb == lock_fn);
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DD_OK);
    CHECK(g_seen_unlock_cb == unlock_fn);

    /* lpRectList unlock validation paths. */
    BYTE rect1[RECT_LIST_SIZE];
    BYTE rect2[RECT_LIST_SIZE];
    memset(rect1, 0, sizeof(rect1));
    memset(rect2, 0, sizeof(rect2));
    wr_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, 1u);
    wr_ptr(rect1, OFF_RECT_LIST_LINK, (uintptr_t)rect2);
    wr_ptr(rect1, OFF_RECT_LIST_OWNER, (uintptr_t)dd_lcl);
    wr_ptr(surf_gbl, OFF_SURF_GBL_RECT_LIST, (uintptr_t)rect1);
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DDERR_INVALIDRECT);

    wr_ptr(rect1, OFF_RECT_LIST_LINK, 0u);
    wr_ptr(rect1, OFF_RECT_LIST_OWNER, (uintptr_t)(dd_lcl + 4));
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DDERR_NOTLOCKED);

    wr_ptr(rect1, OFF_RECT_LIST_OWNER, (uintptr_t)dd_lcl);
    CHECK(pDDInternalUnlock(surf_lcl) == LOCAL_DD_OK);
    CHECK(rd_ptr(surf_gbl, OFF_SURF_GBL_RECT_LIST) == 0u);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);

    /* ===================================================================== */
    /* 2. DSoundHelp                                                         */
    /* ===================================================================== */
    const DWORD pid1 = 0x51001u;
    const DWORD pid2 = 0x51002u;
    const DWORD pid3 = 0x51003u;

    CHECK(pDSoundHelp(NULL, NULL, pid1) == LOCAL_DDERR_NOHWND);
    CHECK(pDSoundHelp((HWND)(uintptr_t)0xdead, NULL, pid1) == LOCAL_DDERR_INVALIDPARAMS);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSA wca;
    memset(&wca, 0, sizeof(wca));
    wca.lpfnWndProc = guest_base_wndproc_a;
    wca.hInstance = hinst;
    wca.lpszClassName = "ZeroDdraw51ClsA";
    CHECK(pRegisterClassA(&wca) != 0);

    WNDCLASSW wcw;
    memset(&wcw, 0, sizeof(wcw));
    wcw.lpfnWndProc = guest_base_wndproc_w;
    wcw.hInstance = hinst;
    wcw.lpszClassName = L"ZeroDdraw51ClsW";
    CHECK(pRegisterClassW(&wcw) != 0);

    HWND h1 = pCreateWindowExA(
        0, wca.lpszClassName, "DD1", WS_POPUP | WS_VISIBLE,
        0, 0, 64, 64, NULL, NULL, hinst, NULL
    );
    HWND h2 = pCreateWindowExA(
        0, wca.lpszClassName, "DD2", WS_POPUP | WS_VISIBLE,
        0, 0, 64, 64, NULL, NULL, hinst, NULL
    );
    HWND hw = pCreateWindowExW(
        0, wcw.lpszClassName, L"DDW", WS_POPUP | WS_VISIBLE,
        0, 0, 64, 64, NULL, NULL, hinst, NULL
    );
    CHECK(h1 && h2 && hw);
    g_base_a_calls = 0; /* Exclude activation during creation of the visible windows. */

    /* Reject unauthorized non-null callback pointer. */
    CHECK(pDSoundHelp(h1, (WNDPROC)(uintptr_t)0x1234, pid1) == LOCAL_DDERR_INVALIDPARAMS);

    /* Hook ANSI window h1 under pid1. */
    LONG_PTR orig_proc_1 = pGetWindowLongPtrA(h1, GWLP_WNDPROC);
    CHECK(pDSoundHelp(h1, guest_dsound_wndproc, pid1) == LOCAL_DD_OK);
    CHECK(pGetWindowLongPtrA(h1, GWLP_WNDPROC) != orig_proc_1);

    /* Duplicate pid on different HWND -> DDERR_HWNDALREADYSET; duplicate HWND -> INVALIDPARAMS. */
    CHECK(pDSoundHelp(h2, guest_dsound_wndproc, pid1) == LOCAL_DDERR_HWNDALREADYSET);
    CHECK(pDSoundHelp(h1, guest_dsound_wndproc, pid2) == LOCAL_DDERR_INVALIDPARAMS);

    /* Message invokes DSound callback first, then base WNDPROC, returning base LRESULT. */
    CHECK(pSendMessageA(h1, TEST_MSG_PING, 0x111u, 0x222) == (LRESULT)0x51A1);
    CHECK(g_dsound_calls == 1 && g_base_a_calls == 1);
    CHECK(g_dsound_order < g_base_order);
    CHECK(g_dsound_seen_wp == 0x111u && g_dsound_seen_lp == 0x222);

    /* Updating lpWndProc on the same (pid1, h1) succeeds and switches callback. */
    CHECK(pDSoundHelp(h1, guest_dsound_wndproc_2, pid1) == LOCAL_DD_OK);
    CHECK(pSendMessageA(h1, TEST_MSG_PING, 0x333u, 0x444) == (LRESULT)0x51A1);
    CHECK(g_dsound_calls == 1 && g_dsound2_calls == 1 && g_base_a_calls == 2);

    /* Iconic WM_ACTIVATEAPP(TRUE) is suppressed (returns 0 without forwarding). */
    pShowWindow(h1, SW_MINIMIZE);
    CHECK(pSendMessageA(h1, WM_ACTIVATEAPP, 1, 0) == 0);
    CHECK(g_base_a_calls == 2);

    /* Unhook restores original WNDPROC and stops callback delivery. */
    CHECK(pDSoundHelp(NULL, NULL, pid1) == LOCAL_DD_OK);
    CHECK(pGetWindowLongPtrA(h1, GWLP_WNDPROC) == orig_proc_1);
    CHECK(pDSoundHelp(NULL, NULL, pid1) == LOCAL_DDERR_NOHWND);
    CHECK(pSendMessageA(h1, TEST_MSG_PING, 0, 0) == (LRESULT)0x51A1);
    CHECK(g_dsound2_calls == 1 && g_base_a_calls == 3);

    /* Stacked subclass above DSoundHelp defers unlink until WM_NCDESTROY. */
    CHECK(pDSoundHelp(h2, guest_dsound_wndproc, pid2) == LOCAL_DD_OK);
    g_top_prev = (WNDPROC)(uintptr_t)pSetWindowLongPtrA(h2, GWLP_WNDPROC, (LONG_PTR)(uintptr_t)guest_top_wndproc);
    CHECK(pDSoundHelp(NULL, NULL, pid2) == LOCAL_DD_OK);
    CHECK(pSendMessageA(h2, TEST_MSG_PING, 0, 0) == (LRESULT)0x51A1);
    CHECK(g_top_calls == 1 && g_dsound_calls == 1 && g_base_a_calls == 4);
    CHECK(pDestroyWindow(h2));
    CHECK(pDSoundHelp(NULL, NULL, pid2) == LOCAL_DDERR_NOHWND);

    /* Unicode window subclassing & WM_NCDESTROY auto-cleanup. */
    CHECK(pDSoundHelp(hw, guest_dsound_wndproc, pid3) == LOCAL_DD_OK);
    CHECK(pSendMessageA(hw, TEST_MSG_PING, 0x555u, 0x666) == (LRESULT)0x51B2);
    CHECK(g_dsound_calls == 2 && g_base_w_calls == 1);
    CHECK(pDestroyWindow(hw));
    CHECK(pDSoundHelp(NULL, NULL, pid3) == LOCAL_DDERR_NOHWND);

    CHECK(pDestroyWindow(h1));
    CHECK(pUnregisterClassA(wca.lpszClassName, hinst));
    CHECK(pUnregisterClassW(wcw.lpszClassName, hinst));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(dd));

    puts("PASS zero_ddraw_51");
    return 0;
}
