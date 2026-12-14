// Dynamic Win64 guest test for ddraw.dll internal exports backed by ddraw/mip115.rs:
//   GetNextMipMap           (<ddrawi.h>, retail FindAttachedMipMap 0x180056b24)
//   InternalLock            (retail 0x180038ed0 + runtime ComObj<DDrawSurface>)
//   InternalUnlock          (retail 0x180039574 + runtime ComObj<DDrawSurface>)
//   LateAllocateSurfaceMem  (<ddrawi.h>, <ddrawint.h>, retail AllocSurfaceMem)
// Exercises actual runtime DirectDraw COM objects (DirectDrawCreateEx ->
// IDirectDraw7::CreateSurface / AddAttachedSurface / Lock / Unlock / GetSurfaceDesc /
// GetUniquenessValue) and unaligned (+1 byte) Win64 DDRAWI_* structures, private
// ACCESSRECTLIST ownership, callback validation & re-entrancy, DDLOCK_WAIT retry,
// DDLOCK_NOSYSLOCK, 0xFFBADBAD sentinel, VMEMHEAP_LINEAR late allocation, and
// real VirtualProtect RO/NOACCESS cross-page guest span checks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

/* DirectDraw HRESULTs (<ddraw.h>) */
#define LOCAL_DD_OK                     ((HRESULT)0x00000000L)
#define LOCAL_DDERR_INVALIDPARAMS       ((HRESULT)0x80070057L)
#define LOCAL_DDERR_OUTOFMEMORY         ((HRESULT)0x8007000EL)
#define LOCAL_DDERR_INVALIDRECT         ((HRESULT)0x88760096L)
#define LOCAL_DDERR_OUTOFVIDEOMEMORY    ((HRESULT)0x8876017CL)
#define LOCAL_DDERR_SURFACEBUSY         ((HRESULT)0x887601AEL)
#define LOCAL_DDERR_CANTLOCKSURFACE     ((HRESULT)0x887601B3L)
#define LOCAL_DDERR_SURFACELOST         ((HRESULT)0x887601C2L)
#define LOCAL_DDERR_WASSTILLDRAWING     ((HRESULT)0x8876021CL)
#define LOCAL_DDERR_NOTLOCKED           ((HRESULT)0x88760248L)

/* DirectDraw constants (<ddraw.h>, <ddrawi.h>, <ddrawint.h>) */
#define LOCAL_DDHAL_DRIVER_HANDLED      1u

#define LOCAL_DDHAL_PLEASEALLOC_BLOCKSIZE   2u
#define LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE  3u
#define LOCAL_DDHAL_PLEASEALLOC_USERMEM     4u

#define LOCAL_DDSD_CAPS                 0x00000001u
#define LOCAL_DDSD_HEIGHT               0x00000002u
#define LOCAL_DDSD_WIDTH                0x00000004u
#define LOCAL_DDSD_PITCH                0x00000008u
#define LOCAL_DDSD_LINEARSIZE           0x00080000u

#define LOCAL_DDSCAPS_BACKBUFFER        0x00000004u
#define LOCAL_DDSCAPS_SYSTEMMEMORY      0x00000800u
#define LOCAL_DDSCAPS_TEXTURE           0x00001000u
#define LOCAL_DDSCAPS_VIDEOMEMORY       0x00004000u
#define LOCAL_DDSCAPS_MIPMAP            0x00400000u
#define LOCAL_DDSCAPS_LOCALVIDMEM       0x10000000u

#define LOCAL_DDLOCK_WAIT               0x00000001u
#define LOCAL_DDLOCK_READONLY           0x00000010u
#define LOCAL_DDLOCK_NOSYSLOCK          0x00000800u
#define LOCAL_DDILOCK_SURFACE_WIN16     0x00000040u
#define LOCAL_DDILOCK_CHECK_LOST        0x00000100u
#define LOCAL_DDILOCK_CHECK_BADBAD      0x00000400u

#define LOCAL_DDRAWISURF_INVALID        0x10000000u
#define LOCAL_DDRAWISURFGBL_MEMFREE     0x00000001u
#define LOCAL_DDRAWISURFGBL_SYSMEMREQ   0x00000002u
#define LOCAL_DDRAWISURFGBL_LATEALLOC   0x00002000u
#define LOCAL_DDRAWI_DISPLAYDRV         0x00000020u

#define LOCAL_VMEMHEAP_LINEAR           0x00000001u
#define LOCAL_VIDMEM_ISLINEAR           0x00000001u

/* Verified Win64 DDI byte offsets (<ddrawi.h>, retail ddraw.dll) */
#define OFF_SURF_INT_LCL                0x08u
#define SURF_INT_SIZE                   0x10u

#define OFF_ATTACHLIST_LINK             0x08u
#define OFF_ATTACHLIST_IATTACHED        0x18u
#define ATTACHLIST_SIZE                 0x20u

#define OFF_SURF_LCL_MORE               0x00u
#define OFF_SURF_LCL_GBL                0x08u
#define OFF_SURF_LCL_ATTACH_LIST        0x18u
#define OFF_SURF_LCL_FLAGS              0x30u
#define OFF_SURF_LCL_CAPS               0x34u
#define SURF_LCL_SIZE                   0x38u

#define OFF_SURF_MORE_DD_LCL            0x10u
#define SURF_MORE_SIZE                  0x68u

#define OFF_SURF_GBL_FLAGS              0x04u
#define OFF_SURF_GBL_RECT_LIST          0x08u
#define OFF_SURF_GBL_VIDMEM_HEAP        0x10u
#define OFF_SURF_GBL_DD                 0x18u
#define OFF_SURF_GBL_FP_VIDMEM          0x20u
#define OFF_SURF_GBL_PITCH              0x28u
#define OFF_SURF_GBL_USAGE_COUNT        0x30u
#define SURF_GBL_SIZE                   0x38u

#define OFF_RECT_LIST_LINK              0x00u
#define OFF_RECT_LIST_RECT              0x08u
#define OFF_RECT_LIST_OWNER             0x18u
#define OFF_RECT_LIST_SURF_DATA         0x20u
#define OFF_RECT_LIST_FLAGS             0x28u
#define RECT_LIST_SIZE                  0x38u

#define OFF_DD_LCL_GBL                  0x08u
#define OFF_DD_LCL_DDCB                 0x70u
#define OFF_DD_LCL_HDD                  0xa0u
#define DD_LCL_SIZE                     0xa8u

#define OFF_DD_GBL_FLAGS                0x04u
#define OFF_DD_GBL_NUM_HEAPS            1036u
#define OFF_DD_GBL_PVM_LIST             1040u
#define OFF_DD_GBL_SURFACE_LOCK_COUNT   0x468u
#define OFF_DD_GBL_HDD                  0x478u
#define OFF_DD_GBL_WIN16_LOCK_CNT       0x4c4u
#define DD_GBL_SIZE                     0x4c8u

#define OFF_DDCB_CB_SURF_LOCK           0x78u
#define OFF_DDCB_CB_SURF_UNLOCK         0x80u
#define OFF_DDCB_HAL_SURF_LOCK          0x160u
#define OFF_DDCB_HAL_SURF_UNLOCK        0x168u
#define DDCB_SIZE                       0x348u

#define VMEMHEAP_SIZE                   248u
#define OFF_HEAP_FLAGS                  0u
#define OFF_HEAP_FREE_LIST              8u
#define OFF_HEAP_ALLOC_LIST             16u

/* Verified Win64 COM & DDI structures */
typedef struct _LOCAL_DDCOLORKEY {
    DWORD low;
    DWORD high;
} LOCAL_DDCOLORKEY;

typedef struct _LOCAL_DDPIXELFORMAT {
    DWORD dwSize;
    DWORD dwFlags;
    DWORD dwFourCC;
    DWORD dwRGBBitCount;
    DWORD dwRBitMask;
    DWORD dwGBitMask;
    DWORD dwBBitMask;
    DWORD dwRGBAlphaBitMask;
} LOCAL_DDPIXELFORMAT;

typedef struct _LOCAL_DDSCAPS2 {
    DWORD dwCaps;
    DWORD dwCaps2;
    DWORD dwCaps3;
    DWORD dwCaps4;
} LOCAL_DDSCAPS2;

typedef struct _LOCAL_DDSURFACEDESC2 {
    DWORD               dwSize;
    DWORD               dwFlags;
    DWORD               dwHeight;
    DWORD               dwWidth;
    LONG                lPitch;
    DWORD               dwBackBufferCount;
    DWORD               dwMipMapCount;
    DWORD               dwAlphaBitDepth;
    DWORD               dwReserved;
    void               *lpSurface;
    LOCAL_DDCOLORKEY    ddckCKDestOverlay;
    LOCAL_DDCOLORKEY    ddckCKDestBlt;
    LOCAL_DDCOLORKEY    ddckCKSrcOverlay;
    LOCAL_DDCOLORKEY    ddckCKSrcBlt;
    LOCAL_DDPIXELFORMAT ddpfPixelFormat;
    LOCAL_DDSCAPS2      ddsCaps;
    DWORD               dwTextureStage;
} LOCAL_DDSURFACEDESC2;

_Static_assert(sizeof(LOCAL_DDSURFACEDESC2) == 136, "DDSURFACEDESC2 Win64 size");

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

typedef struct _LOCAL_DDHAL_UNLOCKDATA {
    void     *lpDD;
    void     *lpDDSurface;
    HRESULT   ddRVal;
    DWORD     _pad0;
    uintptr_t Unlock;
} LOCAL_DDHAL_UNLOCKDATA;

_Static_assert(sizeof(LOCAL_DDHAL_UNLOCKDATA) == 0x20, "DDHAL_UNLOCKDATA size");

typedef struct _LOCAL_VMEML {
    struct _LOCAL_VMEML *next;
    uintptr_t            ptr;
    DWORD                size;
    int                  bDiscardable;
} LOCAL_VMEML;

_Static_assert(sizeof(LOCAL_VMEML) == 24, "VMEML Win64 size");

typedef struct _LOCAL_VIDMEM {
    DWORD     dwFlags;
    uintptr_t fpStart;
    uintptr_t fpEnd;
    DWORD     ddsCaps;
    DWORD     ddsCapsAlt;
    void     *lpHeap;
} LOCAL_VIDMEM;

_Static_assert(sizeof(LOCAL_VIDMEM) == 40, "VIDMEM Win64 size");

static const GUID kIID_IDirectDraw7 = {
    0x15e65ec0u, 0x3b9cu, 0x11d2u,
    { 0xb9u, 0x2fu, 0x00u, 0x60u, 0x97u, 0x97u, 0xeau, 0x5bu }
};

/* Export & COM method prototypes */
typedef HRESULT (WINAPI *fn_DirectDrawCreateEx)(const GUID *, void **, const GUID *, void *);
typedef void *  (WINAPI *fn_GetNextMipMap)(void *);
typedef HRESULT (WINAPI *fn_InternalLock)(void *, void **, const RECT *, DWORD);
typedef HRESULT (WINAPI *fn_InternalUnlock)(void *, void *, const RECT *, DWORD);
typedef HRESULT (WINAPI *fn_LateAllocateSurfaceMem)(void *, DWORD, DWORD, DWORD);
typedef void    (WINAPI *fn_VidMemFree)(void *, uintptr_t);

typedef ULONG   (WINAPI *com_addref_fn)(void *);
typedef ULONG   (WINAPI *com_release_fn)(void *);
typedef HRESULT (WINAPI *dd_create_surface_fn)(void *, const LOCAL_DDSURFACEDESC2 *, void **, void *);
typedef HRESULT (WINAPI *dds_add_attached_fn)(void *, void *);
typedef HRESULT (WINAPI *dds_get_desc_fn)(void *, LOCAL_DDSURFACEDESC2 *);
typedef HRESULT (WINAPI *dds_lock_fn)(void *, const RECT *, LOCAL_DDSURFACEDESC2 *, DWORD, HANDLE);
typedef HRESULT (WINAPI *dds_unlock_fn)(void *, const RECT *);
typedef HRESULT (WINAPI *dds_get_uniq_fn)(void *, DWORD *);

static void wr_u32(BYTE *base, size_t off, DWORD v) { memcpy(base + off, &v, sizeof(v)); }
static DWORD rd_u32(const BYTE *base, size_t off) { DWORD v = 0; memcpy(&v, base + off, sizeof(v)); return v; }
static void wr_ptr(BYTE *base, size_t off, uintptr_t v) { memcpy(base + off, &v, sizeof(v)); }
static uintptr_t rd_ptr(const BYTE *base, size_t off) { uintptr_t v = 0; memcpy(&v, base + off, sizeof(v)); return v; }

/* Guest HAL callback state for re-entrancy & DDLOCK_WAIT testing */
static fn_InternalLock  g_pInternalLock = NULL;
static fn_GetNextMipMap g_pGetNextMipMap = NULL;
static int              g_lock_calls = 0;
static int              g_unlock_calls = 0;
static int              g_wait_remaining = 0;
static DWORD            g_seen_has_rect = 0;
static DWORD            g_seen_flags = 0;
static void            *g_ret_bits = (void *)(uintptr_t)0x22334455u;
static void            *g_reenter_lcl = NULL;
static void            *g_reenter_mip = NULL;
static HRESULT          g_reenter_lock_hr = 0;
static void            *g_reenter_mip_res = NULL;

static DWORD WINAPI guest_ddhal_lock(LOCAL_DDHAL_LOCKDATA *d) {
    g_lock_calls++;
    g_seen_has_rect = d->bHasRect;
    g_seen_flags = d->dwFlags;

    if (g_reenter_lcl != NULL) {
        void *target = g_reenter_lcl;
        g_reenter_lcl = NULL;
        void *inner_bits = NULL;
        g_reenter_lock_hr = g_pInternalLock(target, &inner_bits, NULL, 0);
        if (g_reenter_mip != NULL) {
            g_reenter_mip_res = g_pGetNextMipMap(g_reenter_mip);
        }
    }

    if (g_wait_remaining > 0) {
        g_wait_remaining--;
        d->ddRVal = LOCAL_DDERR_WASSTILLDRAWING;
        return LOCAL_DDHAL_DRIVER_HANDLED;
    }

    d->lpSurfData = g_ret_bits;
    d->ddRVal = LOCAL_DD_OK;
    return LOCAL_DDHAL_DRIVER_HANDLED;
}

static DWORD WINAPI guest_ddhal_unlock(LOCAL_DDHAL_UNLOCKDATA *d) {
    g_unlock_calls++;
    d->ddRVal = LOCAL_DD_OK;
    return LOCAL_DDHAL_DRIVER_HANDLED;
}

static void *create_surface(void *dd, DWORD w, DWORD h, DWORD caps) {
    void **vtbl = *(void ***)dd;
    dd_create_surface_fn fn = (dd_create_surface_fn)vtbl[6];
    LOCAL_DDSURFACEDESC2 desc;
    memset(&desc, 0, sizeof(desc));
    desc.dwSize = sizeof(desc);
    desc.dwFlags = LOCAL_DDSD_CAPS | LOCAL_DDSD_WIDTH | LOCAL_DDSD_HEIGHT;
    desc.dwWidth = w;
    desc.dwHeight = h;
    desc.ddsCaps.dwCaps = caps;
    void *surf = NULL;
    if (fn(dd, &desc, &surf, NULL) != LOCAL_DD_OK) {
        return NULL;
    }
    return surf;
}

int main(void) {
    HMODULE dd_mod = LoadLibraryW(L"ddraw.dll");
    CHECK(dd_mod && is_port_builtin(dd_mod));

    GET(dd_mod, fn_DirectDrawCreateEx, DirectDrawCreateEx);
    GET(dd_mod, fn_GetNextMipMap, GetNextMipMap);
    GET(dd_mod, fn_InternalLock, InternalLock);
    GET(dd_mod, fn_InternalUnlock, InternalUnlock);
    GET(dd_mod, fn_LateAllocateSurfaceMem, LateAllocateSurfaceMem);
    GET(dd_mod, fn_VidMemFree, VidMemFree);
    g_pInternalLock = pInternalLock;
    g_pGetNextMipMap = pGetNextMipMap;

    /* ===================================================================== */
    /* 1. Actual runtime DirectDraw COM objects                              */
    /* ===================================================================== */
    CHECK(pGetNextMipMap(NULL) == NULL);
    CHECK(pGetNextMipMap((void *)(uintptr_t)0x100u) == NULL);
    void *tmp_bits = NULL;
    CHECK(pInternalLock(NULL, &tmp_bits, NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pInternalLock((void *)(uintptr_t)0x100u, &tmp_bits, NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pInternalUnlock(NULL, NULL, NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pLateAllocateSurfaceMem(NULL, LOCAL_DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 4) == LOCAL_DDERR_INVALIDPARAMS);

    void *dd = NULL;
    CHECK(pDirectDrawCreateEx(NULL, &dd, &kIID_IDirectDraw7, NULL) == LOCAL_DD_OK && dd != NULL);

    void *non_mip = create_surface(dd, 32, 32, LOCAL_DDSCAPS_BACKBUFFER);
    void *mip0 = create_surface(dd, 32, 32, LOCAL_DDSCAPS_TEXTURE | LOCAL_DDSCAPS_MIPMAP);
    void *mip1 = create_surface(dd, 16, 16, LOCAL_DDSCAPS_TEXTURE | LOCAL_DDSCAPS_MIPMAP);
    void *mip2 = create_surface(dd, 8, 8, LOCAL_DDSCAPS_TEXTURE | LOCAL_DDSCAPS_MIPMAP);
    CHECK(non_mip && mip0 && mip1 && mip2);

    void **svt = *(void ***)mip0;
    com_addref_fn surf_addref = (com_addref_fn)svt[1];
    com_release_fn surf_release = (com_release_fn)svt[2];
    dds_add_attached_fn surf_attach = (dds_add_attached_fn)svt[3];
    dds_get_desc_fn surf_get_desc = (dds_get_desc_fn)svt[22];
    dds_lock_fn surf_com_lock = (dds_lock_fn)svt[25];
    dds_unlock_fn surf_com_unlock = (dds_unlock_fn)svt[32];
    dds_get_uniq_fn surf_get_uniq = (dds_get_uniq_fn)svt[43];

    CHECK(surf_attach(mip0, non_mip) == LOCAL_DD_OK);
    CHECK(surf_attach(mip0, mip1) == LOCAL_DD_OK);
    CHECK(surf_attach(mip1, mip2) == LOCAL_DD_OK);

    /* GetNextMipMap skips non-mipmap, walks mip0 -> mip1 -> mip2 -> NULL, preserves refcount. */
    CHECK(pGetNextMipMap(non_mip) == NULL);
    CHECK(pGetNextMipMap(mip0) == mip1);
    CHECK(pGetNextMipMap(mip1) == mip2);
    CHECK(pGetNextMipMap(mip2) == NULL);
    CHECK(surf_addref(mip1) == 3u);
    CHECK(surf_release(mip1) == 2u);

    /* Runtime InternalLock / InternalUnlock with unaligned (+1) output and RECT buffers. */
    BYTE bits_raw[sizeof(void *) + 4];
    memset(bits_raw, 0xA5, sizeof(bits_raw));
    void **unaligned_bits = (void **)(void *)(bits_raw + 1);
    BYTE rect_raw[sizeof(RECT) + 4];
    memset(rect_raw, 0, sizeof(rect_raw));
    RECT *unaligned_rect = (RECT *)(void *)(rect_raw + 1);

    DWORD uniq0 = 0, uniq1 = 0;
    CHECK(surf_get_uniq(mip0, &uniq0) == LOCAL_DD_OK);

    CHECK(pInternalLock(mip0, unaligned_bits, NULL, 0) == LOCAL_DD_OK);
    CHECK(bits_raw[0] == 0xA5 && bits_raw[1 + sizeof(void *)] == 0xA5);
    void *base_px = (void *)rd_ptr(bits_raw, 1);
    CHECK(base_px != NULL);
    wr_u32((BYTE *)base_px, 0, 0x11223344u);

    CHECK(pInternalLock(mip0, unaligned_bits, NULL, 0) == LOCAL_DDERR_SURFACEBUSY);
    CHECK(pLateAllocateSurfaceMem(mip0, LOCAL_DDHAL_PLEASEALLOC_BLOCKSIZE, 256, 16) == LOCAL_DDERR_SURFACEBUSY);
    CHECK(pInternalUnlock(mip0, NULL, NULL, 0) == LOCAL_DD_OK);
    CHECK(pInternalUnlock(mip0, NULL, NULL, 0) == LOCAL_DDERR_NOTLOCKED);

    CHECK(surf_get_uniq(mip0, &uniq1) == LOCAL_DD_OK && uniq1 > uniq0);

    /* Disjoint sub-rect locks, overlap check, out-of-bounds rect, and COM Lock visibility. */
    RECT r1 = { 0, 0, 8, 8 };
    RECT r2 = { 8, 2, 16, 10 };
    RECT r_ov = { 4, 4, 12, 12 };
    RECT r_oob = { 0, 0, 64, 8 };

    memcpy(unaligned_rect, &r_oob, sizeof(RECT));
    CHECK(pInternalLock(mip0, unaligned_bits, unaligned_rect, 0) == LOCAL_DDERR_INVALIDRECT);

    memcpy(unaligned_rect, &r1, sizeof(RECT));
    CHECK(pInternalLock(mip0, unaligned_bits, unaligned_rect, 0) == LOCAL_DD_OK);
    uintptr_t p_r1 = rd_ptr(bits_raw, 1);

    memcpy(unaligned_rect, &r_ov, sizeof(RECT));
    CHECK(pInternalLock(mip0, unaligned_bits, unaligned_rect, 0) == LOCAL_DDERR_SURFACEBUSY);

    memcpy(unaligned_rect, &r2, sizeof(RECT));
    CHECK(pInternalLock(mip0, unaligned_bits, unaligned_rect, LOCAL_DDLOCK_READONLY) == LOCAL_DD_OK);
    uintptr_t p_r2 = rd_ptr(bits_raw, 1);
    CHECK((p_r2 - p_r1) == (size_t)(2u * 128u + 8u * 4u));
    wr_u32((BYTE *)(void *)p_r2, 0, 0xDEADBEEFu);

    CHECK(pInternalUnlock(mip0, NULL, NULL, 0) == LOCAL_DDERR_INVALIDRECT);
    memcpy(unaligned_rect, &r1, sizeof(RECT));
    CHECK(pInternalUnlock(mip0, NULL, unaligned_rect, 0) == LOCAL_DD_OK);
    CHECK(pInternalUnlock(mip0, (void *)p_r2, NULL, 0) == LOCAL_DD_OK);

    LOCAL_DDSURFACEDESC2 com_locked;
    memset(&com_locked, 0, sizeof(com_locked));
    com_locked.dwSize = sizeof(com_locked);
    CHECK(surf_com_lock(mip0, NULL, &com_locked, 0, NULL) == LOCAL_DD_OK);
    CHECK(rd_u32((const BYTE *)com_locked.lpSurface, 0) == 0x11223344u);
    CHECK(rd_u32((const BYTE *)com_locked.lpSurface, 288) == 0xDEADBEEFu);
    CHECK(surf_com_unlock(mip0, NULL) == LOCAL_DD_OK);

    /* Runtime LateAllocateSurfaceMem: BLOCKSIZE, LINEARSIZE, USERMEM + negative checks. */
    CHECK(pLateAllocateSurfaceMem(mip2, 0, 64, 4) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pLateAllocateSurfaceMem(mip2, 5, 64, 4) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pLateAllocateSurfaceMem(mip2, LOCAL_DDHAL_PLEASEALLOC_BLOCKSIZE, 0, 4) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pLateAllocateSurfaceMem(mip2, LOCAL_DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pLateAllocateSurfaceMem(mip2, LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE, 128u * 1024u * 1024u, 1) == LOCAL_DDERR_OUTOFVIDEOMEMORY);
    CHECK(pLateAllocateSurfaceMem(mip2, LOCAL_DDHAL_PLEASEALLOC_USERMEM, 128u * 1024u * 1024u, 1) == LOCAL_DDERR_OUTOFMEMORY);

    LOCAL_DDSURFACEDESC2 d;
    CHECK(pLateAllocateSurfaceMem(mip2, LOCAL_DDHAL_PLEASEALLOC_BLOCKSIZE, 256, 16) == LOCAL_DD_OK);
    memset(&d, 0, sizeof(d));
    d.dwSize = sizeof(d);
    CHECK(surf_get_desc(mip2, &d) == LOCAL_DD_OK);
    CHECK(d.lPitch == 256 && d.dwHeight == 16);
    CHECK((d.dwFlags & LOCAL_DDSD_PITCH) != 0 && (d.dwFlags & LOCAL_DDSD_LINEARSIZE) == 0);
    CHECK((d.ddsCaps.dwCaps & LOCAL_DDSCAPS_VIDEOMEMORY) != 0);

    CHECK(pLateAllocateSurfaceMem(mip2, LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE, 4096, 1) == LOCAL_DD_OK);
    memset(&d, 0, sizeof(d));
    d.dwSize = sizeof(d);
    CHECK(surf_get_desc(mip2, &d) == LOCAL_DD_OK);
    CHECK(d.lPitch == 4096 && (d.dwFlags & LOCAL_DDSD_LINEARSIZE) != 0);

    CHECK(pLateAllocateSurfaceMem(mip2, LOCAL_DDHAL_PLEASEALLOC_USERMEM, 1024, 0) == LOCAL_DD_OK);
    memset(&d, 0, sizeof(d));
    d.dwSize = sizeof(d);
    CHECK(surf_get_desc(mip2, &d) == LOCAL_DD_OK);
    CHECK(d.lPitch == 1024 && (d.ddsCaps.dwCaps & LOCAL_DDSCAPS_SYSTEMMEMORY) != 0);
    CHECK((d.ddsCaps.dwCaps & LOCAL_DDSCAPS_VIDEOMEMORY) == 0);

    CHECK(pInternalLock(mip2, unaligned_bits, NULL, 0) == LOCAL_DD_OK);
    BYTE *late_ptr = (BYTE *)(void *)rd_ptr(bits_raw, 1);
    wr_u32(late_ptr, 1020, 0xCAFE1155u);
    CHECK(rd_u32(late_ptr, 1020) == 0xCAFE1155u);
    CHECK(pInternalUnlock(mip2, NULL, NULL, 0) == LOCAL_DD_OK);

    /* ===================================================================== */
    /* 2. Unaligned (+1 byte) guest DDRAWI_* structures & callback reentry   */
    /* ===================================================================== */
    BYTE raw_int0[SURF_INT_SIZE + 4];
    BYTE raw_int1[SURF_INT_SIZE + 4];
    BYTE raw_int_nm[SURF_INT_SIZE + 4];
    BYTE raw_lcl0[SURF_LCL_SIZE + 4];
    BYTE raw_lcl1[SURF_LCL_SIZE + 4];
    BYTE raw_lcl_nm[SURF_LCL_SIZE + 4];
    BYTE raw_al0[ATTACHLIST_SIZE + 4];
    BYTE raw_al1[ATTACHLIST_SIZE + 4];
    BYTE raw_more[SURF_MORE_SIZE + 4];
    BYTE raw_gbl[SURF_GBL_SIZE + 4];
    BYTE raw_dd_lcl[DD_LCL_SIZE + 4];
    BYTE raw_dd_gbl[DD_GBL_SIZE + 4];
    BYTE raw_ddcb[DDCB_SIZE + 4];
    memset(raw_int0, 0, sizeof(raw_int0));
    memset(raw_int1, 0, sizeof(raw_int1));
    memset(raw_int_nm, 0, sizeof(raw_int_nm));
    memset(raw_lcl0, 0, sizeof(raw_lcl0));
    memset(raw_lcl1, 0, sizeof(raw_lcl1));
    memset(raw_lcl_nm, 0, sizeof(raw_lcl_nm));
    memset(raw_al0, 0, sizeof(raw_al0));
    memset(raw_al1, 0, sizeof(raw_al1));
    memset(raw_more, 0, sizeof(raw_more));
    memset(raw_gbl, 0, sizeof(raw_gbl));
    memset(raw_dd_lcl, 0, sizeof(raw_dd_lcl));
    memset(raw_dd_gbl, 0, sizeof(raw_dd_gbl));
    memset(raw_ddcb, 0, sizeof(raw_ddcb));

    BYTE *int0 = raw_int0 + 1;
    BYTE *int1 = raw_int1 + 1;
    BYTE *int_nm = raw_int_nm + 1;
    BYTE *lcl0 = raw_lcl0 + 1;
    BYTE *lcl1 = raw_lcl1 + 1;
    BYTE *lcl_nm = raw_lcl_nm + 1;
    BYTE *al0 = raw_al0 + 1;
    BYTE *al1 = raw_al1 + 1;
    BYTE *surf_more = raw_more + 1;
    BYTE *surf_gbl = raw_gbl + 1;
    BYTE *dd_lcl = raw_dd_lcl + 1;
    BYTE *dd_gbl = raw_dd_gbl + 1;
    BYTE *ddcb = raw_ddcb + 1;

    wr_ptr(int0, OFF_SURF_INT_LCL, (uintptr_t)lcl0);
    wr_ptr(int1, OFF_SURF_INT_LCL, (uintptr_t)lcl1);
    wr_ptr(int_nm, OFF_SURF_INT_LCL, (uintptr_t)lcl_nm);
    wr_ptr(lcl0, OFF_SURF_LCL_ATTACH_LIST, (uintptr_t)al0);
    wr_u32(lcl_nm, OFF_SURF_LCL_CAPS, LOCAL_DDSCAPS_BACKBUFFER);
    wr_u32(lcl1, OFF_SURF_LCL_CAPS, LOCAL_DDSCAPS_TEXTURE | LOCAL_DDSCAPS_MIPMAP);
    wr_ptr(al0, OFF_ATTACHLIST_IATTACHED, (uintptr_t)int_nm);
    wr_ptr(al0, OFF_ATTACHLIST_LINK, (uintptr_t)al1);
    wr_ptr(al1, OFF_ATTACHLIST_IATTACHED, (uintptr_t)int1);
    wr_ptr(al1, OFF_ATTACHLIST_LINK, 0);
    CHECK(pGetNextMipMap(int0) == (void *)int1);

    /* Cyclic non-mipmap ATTACHLIST terminates cleanly with NULL. */
    wr_ptr(al1, OFF_ATTACHLIST_IATTACHED, (uintptr_t)int_nm);
    wr_ptr(al1, OFF_ATTACHLIST_LINK, (uintptr_t)al0);
    CHECK(pGetNextMipMap(int0) == NULL);
    wr_ptr(al1, OFF_ATTACHLIST_IATTACHED, (uintptr_t)int1);
    wr_ptr(al1, OFF_ATTACHLIST_LINK, 0);

    wr_ptr(lcl0, OFF_SURF_LCL_MORE, (uintptr_t)surf_more);
    wr_ptr(lcl0, OFF_SURF_LCL_GBL, (uintptr_t)surf_gbl);
    wr_u32(lcl0, OFF_SURF_LCL_CAPS, LOCAL_DDSCAPS_VIDEOMEMORY);
    wr_ptr(surf_more, OFF_SURF_MORE_DD_LCL, (uintptr_t)dd_lcl);
    wr_ptr(dd_lcl, OFF_DD_LCL_GBL, (uintptr_t)dd_gbl);
    wr_ptr(dd_lcl, OFF_DD_LCL_DDCB, (uintptr_t)ddcb);
    wr_ptr(dd_lcl, OFF_DD_LCL_HDD, (uintptr_t)0xCAFEBABEu);
    wr_u32(dd_gbl, OFF_DD_GBL_FLAGS, LOCAL_DDRAWI_DISPLAYDRV);
    wr_ptr(surf_gbl, OFF_SURF_GBL_DD, (uintptr_t)dd_gbl);

    uintptr_t lock_fn = (uintptr_t)(void *)guest_ddhal_lock;
    uintptr_t unlock_fn = (uintptr_t)(void *)guest_ddhal_unlock;
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_LOCK, lock_fn);
    wr_ptr(ddcb, OFF_DDCB_CB_SURF_LOCK, (uintptr_t)0x00112233u);
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_UNLOCK, unlock_fn);
    wr_ptr(ddcb, OFF_DDCB_CB_SURF_UNLOCK, (uintptr_t)0x00445566u);

    /* Invalid callback rejected atomically without mutating counts or lpRectList. */
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_LOCK, (uintptr_t)0x1234u);
    memcpy(unaligned_rect, &r1, sizeof(RECT));
    CHECK(pInternalLock(lcl0, unaligned_bits, unaligned_rect, LOCAL_DDILOCK_SURFACE_WIN16) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);
    CHECK(rd_ptr(surf_gbl, OFF_SURF_GBL_RECT_LIST) == 0u);
    wr_ptr(ddcb, OFF_DDCB_HAL_SURF_LOCK, lock_fn);

    /* Lost surface check when 0x100 flag is set. */
    wr_u32(lcl0, OFF_SURF_LCL_FLAGS, LOCAL_DDRAWISURF_INVALID);
    CHECK(pInternalLock(lcl0, unaligned_bits, NULL, LOCAL_DDILOCK_CHECK_LOST) == LOCAL_DDERR_SURFACELOST);
    wr_u32(lcl0, OFF_SURF_LCL_FLAGS, 0u);

    /* DDLOCK_WAIT retry + re-entrant InternalLock & GetNextMipMap inside callback + NOSYSLOCK. */
    g_lock_calls = 0;
    g_unlock_calls = 0;
    g_wait_remaining = 2;
    g_reenter_lcl = lcl0;
    g_reenter_mip = mip0;
    g_reenter_lock_hr = 0;
    g_reenter_mip_res = NULL;
    g_ret_bits = (void *)(uintptr_t)0x22334455u;

    memcpy(unaligned_rect, &r1, sizeof(RECT));
    CHECK(pInternalLock(
        lcl0,
        unaligned_bits,
        unaligned_rect,
        LOCAL_DDLOCK_WAIT | LOCAL_DDLOCK_NOSYSLOCK | LOCAL_DDILOCK_SURFACE_WIN16
    ) == LOCAL_DD_OK);
    CHECK(g_lock_calls == 3);
    CHECK(g_seen_has_rect == 1u && g_seen_flags == LOCAL_DDLOCK_NOSYSLOCK);
    CHECK(g_reenter_lock_hr == LOCAL_DDERR_SURFACEBUSY);
    CHECK(g_reenter_mip_res == mip1);
    CHECK(rd_ptr(bits_raw, 1) == (uintptr_t)0x22334455u);
    CHECK(rd_ptr(dd_gbl, OFF_DD_GBL_HDD) == (uintptr_t)0xCAFEBABEu);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT) == 0u);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 1u);

    /* Second disjoint sub-rect increments win16 lock count; overlap rejected. */
    memcpy(unaligned_rect, &r_ov, sizeof(RECT));
    CHECK(pInternalLock(lcl0, unaligned_bits, unaligned_rect, LOCAL_DDILOCK_SURFACE_WIN16) == LOCAL_DDERR_SURFACEBUSY);
    g_ret_bits = (void *)(uintptr_t)0x33445566u;
    memcpy(unaligned_rect, &r2, sizeof(RECT));
    CHECK(pInternalLock(lcl0, unaligned_bits, unaligned_rect, LOCAL_DDILOCK_SURFACE_WIN16) == LOCAL_DD_OK);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 2u);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT) == 1u);

    /* Unlock r2 by lpSurfaceData, r1 by unaligned lpRect. */
    CHECK(pInternalUnlock(lcl0, (void *)(uintptr_t)0x33445566u, NULL, LOCAL_DDILOCK_SURFACE_WIN16) == LOCAL_DD_OK);
    CHECK(rd_u32(dd_gbl, OFF_DD_GBL_WIN16_LOCK_CNT) == 0u);
    memcpy(unaligned_rect, &r1, sizeof(RECT));
    CHECK(pInternalUnlock(lcl0, NULL, unaligned_rect, LOCAL_DDILOCK_SURFACE_WIN16) == LOCAL_DD_OK);
    CHECK(g_unlock_calls == 2);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);
    CHECK(rd_ptr(surf_gbl, OFF_SURF_GBL_RECT_LIST) == 0u);

    /* 0xFFBADBAD sentinel with DDILOCK_CHECK_BADBAD returns DDERR_CANTLOCKSURFACE & rolls back. */
    g_ret_bits = (void *)(uintptr_t)0xFFBADBADu;
    CHECK(pInternalLock(lcl0, unaligned_bits, NULL, LOCAL_DDILOCK_CHECK_BADBAD) == LOCAL_DDERR_CANTLOCKSURFACE);
    CHECK(rd_ptr(bits_raw, 1) == (uintptr_t)0xFFBADBADu);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 0u);

    /* Private ownership: guest-owned ACCESSRECTLIST node unlinked without Rust freeing it. */
    BYTE guest_node[RECT_LIST_SIZE];
    memset(guest_node, 0, sizeof(guest_node));
    memcpy(guest_node + OFF_RECT_LIST_RECT, &r1, sizeof(RECT));
    wr_ptr(guest_node, OFF_RECT_LIST_OWNER, (uintptr_t)(dd_lcl + 4));
    wr_ptr(surf_gbl, OFF_SURF_GBL_RECT_LIST, (uintptr_t)guest_node);
    wr_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, 1u);
    wr_u32(dd_gbl, OFF_DD_GBL_SURFACE_LOCK_COUNT, 1u);
    memcpy(unaligned_rect, &r1, sizeof(RECT));
    CHECK(pInternalUnlock(lcl0, NULL, unaligned_rect, LOCAL_DDILOCK_SURFACE_WIN16) == LOCAL_DDERR_NOTLOCKED);
    wr_ptr(guest_node, OFF_RECT_LIST_OWNER, (uintptr_t)dd_lcl);
    CHECK(pInternalUnlock(lcl0, NULL, unaligned_rect, LOCAL_DDILOCK_SURFACE_WIN16) == LOCAL_DD_OK);
    CHECK(rd_ptr(surf_gbl, OFF_SURF_GBL_RECT_LIST) == 0u);

    /* DDRAWI LateAllocateSurfaceMem backed by unaligned VMEMHEAP_LINEAR + USERMEM. */
    BYTE heap_raw[VMEMHEAP_SIZE + 8];
    memset(heap_raw, 0, sizeof(heap_raw));
    BYTE *heap = heap_raw + 1;
    LOCAL_VMEML root_free;
    memset(&root_free, 0, sizeof(root_free));
    root_free.ptr = (uintptr_t)0x30000000u;
    root_free.size = 4096u;
    wr_u32(heap, OFF_HEAP_FLAGS, LOCAL_VMEMHEAP_LINEAR);
    wr_ptr(heap, OFF_HEAP_FREE_LIST, (uintptr_t)&root_free);
    wr_ptr(heap, OFF_HEAP_ALLOC_LIST, 0);

    LOCAL_VIDMEM vm;
    memset(&vm, 0, sizeof(vm));
    vm.dwFlags = LOCAL_VIDMEM_ISLINEAR;
    vm.fpStart = root_free.ptr;
    vm.fpEnd = root_free.ptr + 4095u;
    vm.lpHeap = heap;
    wr_u32(dd_gbl, OFF_DD_GBL_NUM_HEAPS, 1u);
    wr_ptr(dd_gbl, OFF_DD_GBL_PVM_LIST, (uintptr_t)&vm);

    wr_ptr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM, LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE);
    wr_u32(surf_gbl, OFF_SURF_GBL_FLAGS, LOCAL_DDRAWISURFGBL_MEMFREE);
    CHECK(pLateAllocateSurfaceMem(int0, LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE, 1024, 1) == LOCAL_DD_OK);
    uintptr_t fp1 = rd_ptr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM);
    CHECK(fp1 == (uintptr_t)0x30000000u);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_PITCH) == 1024u);
    CHECK((rd_u32(surf_gbl, OFF_SURF_GBL_FLAGS) & LOCAL_DDRAWISURFGBL_LATEALLOC) != 0u);
    CHECK((rd_u32(lcl0, OFF_SURF_LCL_CAPS) & LOCAL_DDSCAPS_LOCALVIDMEM) != 0u);

    CHECK(pLateAllocateSurfaceMem(int0, LOCAL_DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 4) == LOCAL_DDERR_INVALIDPARAMS);
    pVidMemFree(heap, fp1);

    wr_ptr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM, 0);
    CHECK(pLateAllocateSurfaceMem(int0, LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE, 8192, 1) == LOCAL_DDERR_OUTOFVIDEOMEMORY);

    CHECK(pLateAllocateSurfaceMem(int0, LOCAL_DDHAL_PLEASEALLOC_USERMEM, 512, 0) == LOCAL_DD_OK);
    uintptr_t umem = rd_ptr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM);
    CHECK(umem != 0);
    CHECK((rd_u32(surf_gbl, OFF_SURF_GBL_FLAGS) & LOCAL_DDRAWISURFGBL_SYSMEMREQ) != 0u);
    CHECK((rd_u32(lcl0, OFF_SURF_LCL_CAPS) & LOCAL_DDSCAPS_SYSTEMMEMORY) != 0u);
    wr_u32((BYTE *)(void *)umem, 508, 0x55AA9966u);
    CHECK(rd_u32((const BYTE *)(void *)umem, 508) == 0x55AA9966u);
    CHECK(LocalFree((HLOCAL)(void *)umem) == NULL);

    /* ===================================================================== */
    /* 3. Forged runtime surface headers (no DDI fallback) & retire cleanup  */
    /* ===================================================================== */
    uintptr_t rt_vtbl = (uintptr_t)(void *)svt;

    /* Plain forged ComObj<DDrawSurface> header with real vtbl, fake refs=1, real dd. */
    BYTE forged_com[512];
    memset(forged_com, 0, sizeof(forged_com));
    wr_ptr(forged_com, 0, rt_vtbl);
    wr_u32(forged_com, sizeof(void *), 1u);
    wr_ptr(forged_com, sizeof(void *) * 2u, (uintptr_t)dd);
    CHECK(pGetNextMipMap(forged_com) == NULL);
    CHECK(pInternalLock(forged_com, unaligned_bits, NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pInternalUnlock(forged_com, NULL, NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pLateAllocateSurfaceMem(forged_com, LOCAL_DDHAL_PLEASEALLOC_BLOCKSIZE, 64, 4) == LOCAL_DDERR_INVALIDPARAMS);

    /* Forged runtime vtbl header carrying valid DDRAWI_* payload must NOT fall back to DDI. */
    wr_ptr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM, LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE);
    wr_u32(surf_gbl, OFF_SURF_GBL_FLAGS, LOCAL_DDRAWISURFGBL_MEMFREE);
    wr_u32(lcl0, OFF_SURF_LCL_CAPS, LOCAL_DDSCAPS_VIDEOMEMORY);
    g_lock_calls = 0;
    g_unlock_calls = 0;

    BYTE forged_int_raw[SURF_INT_SIZE + 4];
    memset(forged_int_raw, 0, sizeof(forged_int_raw));
    for (size_t off = 0; off < 2; ++off) {
        BYTE *forged_int = forged_int_raw + off;
        wr_ptr(forged_int, 0, rt_vtbl);
        wr_ptr(forged_int, OFF_SURF_INT_LCL, (uintptr_t)lcl0);
        CHECK(pGetNextMipMap(forged_int) == NULL);
        CHECK(pLateAllocateSurfaceMem(forged_int, LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE, 256, 1) == LOCAL_DDERR_INVALIDPARAMS);
        CHECK(rd_ptr(surf_gbl, OFF_SURF_GBL_FP_VIDMEM) == LOCAL_DDHAL_PLEASEALLOC_LINEARSIZE);
    }

    BYTE forged_lcl_raw[SURF_LCL_SIZE + 4];
    memset(forged_lcl_raw, 0, sizeof(forged_lcl_raw));
    BYTE *forged_lcl = forged_lcl_raw + 1;
    wr_ptr(forged_lcl, 0, rt_vtbl);
    wr_ptr(forged_lcl, OFF_SURF_LCL_GBL, (uintptr_t)surf_gbl);
    wr_ptr(forged_lcl, OFF_SURF_LCL_ATTACH_LIST, (uintptr_t)al0);
    wr_u32(forged_lcl, OFF_SURF_LCL_CAPS, LOCAL_DDSCAPS_VIDEOMEMORY);
    wr_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT, 1u);
    CHECK(pInternalLock(forged_lcl, unaligned_bits, NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pInternalUnlock(forged_lcl, NULL, NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(g_lock_calls == 0 && g_unlock_calls == 0);
    CHECK(rd_u32(surf_gbl, OFF_SURF_GBL_USAGE_COUNT) == 1u);

    /* Retiring a locked runtime surface without InternalUnlock cleans up lock state. */
    void *retire_s = create_surface(dd, 16, 16, LOCAL_DDSCAPS_TEXTURE);
    CHECK(retire_s != NULL);
    CHECK(pInternalLock(retire_s, unaligned_bits, NULL, 0) == LOCAL_DD_OK);
    CHECK(surf_release(retire_s) == 0u);
    void *fresh_s = create_surface(dd, 16, 16, LOCAL_DDSCAPS_TEXTURE);
    CHECK(fresh_s != NULL);
    CHECK(pInternalLock(fresh_s, unaligned_bits, NULL, 0) == LOCAL_DD_OK);
    CHECK(pInternalUnlock(fresh_s, NULL, NULL, 0) == LOCAL_DD_OK);
    CHECK(surf_release(fresh_s) == 0u);

    /* ===================================================================== */
    /* 4. Real RO / NOACCESS guest page-span & cross-page straddle checks    */
    /* ===================================================================== */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *ro_page = pages + 0x4000;
    wr_u32(ro_page, 0, 0x13579BDFu);
    wr_u32(ro_page - 4, 0, 0x2468ACE0u);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x1000, PAGE_READONLY, &old_prot));

    /* Unwritable lpBits (RO page and RW->RO straddle) fails cleanly with zero mutation. */
    CHECK(pInternalLock(mip0, (void **)(void *)ro_page, NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pInternalLock(mip0, (void **)(void *)(ro_page - 4), NULL, 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(rd_u32(ro_page - 4, 0) == 0x2468ACE0u);
    CHECK(rd_u32(ro_page, 0) == 0x13579BDFu);

    CHECK(VirtualProtect(ro_page, 0x1000, PAGE_NOACCESS, &old_prot));
    CHECK(pInternalLock(mip0, unaligned_bits, (const RECT *)(void *)(ro_page - 8), 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pInternalUnlock(mip0, NULL, (const RECT *)(void *)(ro_page - 8), 0) == LOCAL_DDERR_INVALIDPARAMS);
    CHECK(pGetNextMipMap((void *)ro_page) == NULL);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    /* Clean COM teardown */
    void **dd_vtbl = *(void ***)dd;
    com_release_fn dd_release = (com_release_fn)dd_vtbl[2];
    CHECK(surf_release(mip2) == 1u);
    CHECK(surf_release(mip1) == 1u);
    CHECK(surf_release(non_mip) == 1u);
    CHECK(surf_release(mip0) == 0u);
    CHECK(dd_release(dd) == 0u);

    puts("PASS zero_mip115");
    return 0;
}
