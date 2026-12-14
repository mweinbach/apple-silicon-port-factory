// Dynamic Win64 guest verification for remaining verified dcomp.dll ordinals
// (crates/win32-rt/src/misc/dcomp/visual53.rs):
//   #1017 (RVA 0x061b20): DCompositionCreateDevice2 ordinal alias
//   #1031 (RVA 0x062020): DCompositionGetFrameStatistics
//   #1038 (RVA 0x008180): Open shared visual HANDLE as IDCompositionTarget
//   #1039 (RVA 0x0ae620): Create shared visual + bound IDCompositionTarget
//   #1041 (RVA 0x005c40): Create shared visual + kernel HANDLE
//
// Exercises odd-aligned guest I/O with sentinel guard bytes, live committed
// frame statistics, real visual-tree attachment/detachment, cycle rejection,
// handle duplication/closure, and validated guest COM callbacks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define D3D_FL_11_0 0xB000u
#define D3D_FL_12_0 0xC000u

#define HR_E_NOINTERFACE ((HRESULT)0x80004002L)
#define HR_E_POINTER     ((HRESULT)0x80004003L)
#define HR_E_HANDLE      ((HRESULT)0x80070006L)
#define HR_E_INVALIDARG  ((HRESULT)0x80070057L)
#define HR_NT_AV         ((HRESULT)0xD0000005L)

typedef struct {
    UINT32 numerator;
    UINT32 denominator;
} LocalDxgiRational;

typedef struct {
    INT64 last_frame_time;
    LocalDxgiRational current_composition_rate;
    INT64 current_time;
    INT64 time_frequency;
    INT64 next_estimated_frame_time;
} LocalDcompFrameStats;

_Static_assert(sizeof(LocalDcompFrameStats) == 40, "DCOMPOSITION_FRAME_STATISTICS size");

typedef HRESULT (WINAPI *Ord1017Fn)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *Ord1031Fn)(void *, UINT32 *, UINT32 *);
typedef HRESULT (WINAPI *Ord1038Fn)(HANDLE, void **);
typedef HRESULT (WINAPI *Ord1039Fn)(void *, void **, void **);
typedef HRESULT (WINAPI *Ord1041Fn)(void *, void **, HANDLE *);
typedef HRESULT (WINAPI *CreateSurfaceHandleFn)(DWORD, const void *, HANDLE *);

typedef HRESULT (WINAPI *ComQiFn)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *ComAddRefFn)(void *);
typedef ULONG   (WINAPI *ComReleaseFn)(void *);
typedef HRESULT (WINAPI *DevCommitFn)(void *);
typedef HRESULT (WINAPI *DevCreateVisualFn)(void *, void **);
typedef HRESULT (WINAPI *TargetSetRootFn)(void *, void *);
typedef HRESULT (WINAPI *VisAddVisualFn)(void *, void *, BOOL, void *);
typedef HRESULT (WINAPI *VisRemoveVisualFn)(void *, void *);

static const GUID kIID_IUnknown = {
    0x00000000, 0x0000, 0x0000,
    { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID kIID_IDCompositionDevice = {
    0xc37ea93a, 0xe7aa, 0x450d,
    { 0xb1, 0x6f, 0x97, 0x46, 0xcb, 0x04, 0x07, 0xf3 }
};
static const GUID kIID_IDCompositionDevice2 = {
    0x75f6468d, 0x1b8e, 0x447c,
    { 0x9b, 0xc6, 0x75, 0xfe, 0xa8, 0x0b, 0x5b, 0x25 }
};
static const GUID kIID_IDCompositionDesktopDevice = {
    0x5f4633fe, 0x1e08, 0x4cb8,
    { 0x8c, 0x75, 0xce, 0x24, 0x33, 0x3f, 0x56, 0x02 }
};
static const GUID kIID_IDCompositionDevice3 = {
    0x0987cb06, 0xf916, 0x48bf,
    { 0x8d, 0x35, 0xce, 0x76, 0x41, 0x78, 0x1b, 0xd9 }
};
static const GUID kIID_IDCompositionTarget = {
    0xeacdd04c, 0x117e, 0x4e17,
    { 0x88, 0xf4, 0xd1, 0xb1, 0x2b, 0x0e, 0x3d, 0x89 }
};
static const GUID kIID_IDCompositionVisual = {
    0x4d93059d, 0x097b, 0x4651,
    { 0x9a, 0x60, 0xf0, 0xf2, 0x51, 0x16, 0xe2, 0xf3 }
};

static void *vtbl_slot(void *obj, size_t slot) {
    void **vtbl = *(void ***)obj;
    return vtbl[slot];
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    return ((ComQiFn)vtbl_slot(obj, 0))(obj, iid, out);
}

static ULONG com_release(void *obj) {
    return ((ComReleaseFn)vtbl_slot(obj, 2))(obj);
}

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

typedef struct {
    void **vtbl;
    LONG refs;
    LONG qi_calls;
    LONG addref_calls;
    LONG release_calls;
    void *inner;
    GUID expected_iid;
} GuestComWrapper;

static HRESULT WINAPI wrap_qi(void *this_ptr, const GUID *riid, void **ppv) {
    GuestComWrapper *w = (GuestComWrapper *)this_ptr;
    if (!ppv || !riid) {
        return HR_E_POINTER;
    }
    *ppv = NULL;
    w->qi_calls++;
    if (w->inner && guid_eq(riid, &w->expected_iid)) {
        return com_qi(w->inner, riid, ppv);
    }
    return HR_E_NOINTERFACE;
}

static ULONG WINAPI wrap_addref(void *this_ptr) {
    GuestComWrapper *w = (GuestComWrapper *)this_ptr;
    w->addref_calls++;
    return (ULONG)(++w->refs);
}

static ULONG WINAPI wrap_release(void *this_ptr) {
    GuestComWrapper *w = (GuestComWrapper *)this_ptr;
    w->release_calls++;
    if (w->refs > 0) {
        w->refs--;
    }
    return (ULONG)w->refs;
}

static void *kGuestWrapperVtbl[3] = {
    (void *)wrap_qi,
    (void *)wrap_addref,
    (void *)wrap_release,
};

static UINT32 rd_u32_le(const BYTE *p) {
    return (UINT32)p[0]
        | ((UINT32)p[1] << 8)
        | ((UINT32)p[2] << 16)
        | ((UINT32)p[3] << 24);
}

static INT64 rd_i64_le(const BYTE *p) {
    UINT64 lo = (UINT64)rd_u32_le(p);
    UINT64 hi = (UINT64)rd_u32_le(p + 4);
    return (INT64)(lo | (hi << 32));
}

static void *rd_ptr_le(const BYTE *p) {
    UINT64 v = (UINT64)rd_u32_le(p) | ((UINT64)rd_u32_le(p + 4) << 32);
    return (void *)(ULONG_PTR)v;
}

int main(void) {
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    CHECK(dcomp != NULL);

    Ord1017Fn p1017 = (Ord1017Fn)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1017));
    Ord1031Fn p1031 = (Ord1031Fn)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1031));
    Ord1038Fn p1038 = (Ord1038Fn)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1038));
    Ord1039Fn p1039 = (Ord1039Fn)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1039));
    Ord1041Fn p1041 = (Ord1041Fn)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1041));
    CreateSurfaceHandleFn pCreateSurfHandle =
        (CreateSurfaceHandleFn)(void *)GetProcAddress(dcomp, "DCompositionCreateSurfaceHandle");
    CHECK(p1017 && p1031 && p1038 && p1039 && p1041 && pCreateSurfHandle);

    // -----------------------------------------------------------------------
    // 1. #1017 (DCompositionCreateDevice2 ordinal alias)
    // -----------------------------------------------------------------------
    CHECK(p1017(NULL, &kIID_IDCompositionDesktopDevice, NULL) == HR_E_INVALIDARG);

    void *bad_out = (void *)(ULONG_PTR)0x1234;
    CHECK(p1017(NULL, &kIID_IUnknown, &bad_out) == HR_E_NOINTERFACE);
    CHECK(bad_out == NULL);

    // Reject bogus renderingDevice with null vtable or low invalid method pointer.
    void *null_vtbl_obj = NULL;
    bad_out = (void *)(ULONG_PTR)0x5678;
    CHECK(p1017(&null_vtbl_obj, &kIID_IDCompositionDevice2, &bad_out) == HR_E_INVALIDARG);
    CHECK(bad_out == NULL);

    void *bad_vtbl[3] = {
        (void *)(ULONG_PTR)0x42,
        (void *)(ULONG_PTR)0x42,
        (void *)(ULONG_PTR)0x42,
    };
    void *bad_method_obj = bad_vtbl;
    bad_out = (void *)(ULONG_PTR)0x5678;
    CHECK(p1017(&bad_method_obj, &kIID_IDCompositionDevice2, &bad_out) == HR_E_INVALIDARG);
    CHECK(bad_out == NULL);

    // Odd-aligned GUID + odd-aligned output pointer with guard bytes.
    BYTE guid_guard[sizeof(GUID) + 2];
    BYTE ptr_guard[sizeof(void *) + 2];
    memset(guid_guard, 0xA5, sizeof(guid_guard));
    memset(ptr_guard, 0x5A, sizeof(ptr_guard));
    memcpy(guid_guard + 1, &kIID_IDCompositionDesktopDevice, sizeof(GUID));
    CHECK(p1017(NULL, (const GUID *)(guid_guard + 1), (void **)(ptr_guard + 1)) == S_OK);
    CHECK(guid_guard[0] == 0xA5 && guid_guard[sizeof(guid_guard) - 1] == 0xA5);
    CHECK(ptr_guard[0] == 0x5A && ptr_guard[sizeof(ptr_guard) - 1] == 0x5A);
    void *dev1 = rd_ptr_le(ptr_guard + 1);
    CHECK(dev1 != NULL);

    void *dev2 = NULL;
    CHECK(p1017(NULL, &kIID_IDCompositionDevice, &dev2) == S_OK);
    CHECK(dev2 != NULL);

    // Validated guest COM renderingDevice is AddRef'd on create and Released on device drop.
    GuestComWrapper rdev_wrap;
    memset(&rdev_wrap, 0, sizeof(rdev_wrap));
    rdev_wrap.vtbl = kGuestWrapperVtbl;
    rdev_wrap.refs = 1;
    void *dev3 = NULL;
    CHECK(p1017(&rdev_wrap, &kIID_IDCompositionDevice3, &dev3) == S_OK);
    CHECK(dev3 != NULL);
    CHECK(rdev_wrap.addref_calls == 1);
    CHECK(rdev_wrap.refs == 2);
    CHECK(com_release(dev3) == 0);
    CHECK(rdev_wrap.release_calls == 1);
    CHECK(rdev_wrap.refs == 1);

    // -----------------------------------------------------------------------
    // 2. #1031 (DCompositionGetFrameStatistics)
    // -----------------------------------------------------------------------
    CHECK(p1031(NULL, NULL, NULL) == HR_NT_AV);

    DevCommitFn commit2 = (DevCommitFn)vtbl_slot(dev2, 3);
    CHECK(commit2(dev2) == S_OK);

    BYTE stats_guard[sizeof(LocalDcompFrameStats) + 2];
    BYTE min_guard[sizeof(UINT32) + 2];
    BYTE max_guard[sizeof(UINT32) + 2];
    memset(stats_guard, 0xCC, sizeof(stats_guard));
    memset(min_guard, 0xD1, sizeof(min_guard));
    memset(max_guard, 0xE2, sizeof(max_guard));

    CHECK(p1031(
        stats_guard + 1,
        (UINT32 *)(min_guard + 1),
        (UINT32 *)(max_guard + 1)) == S_OK);
    CHECK(stats_guard[0] == 0xCC && stats_guard[sizeof(stats_guard) - 1] == 0xCC);
    CHECK(min_guard[0] == 0xD1 && min_guard[sizeof(min_guard) - 1] == 0xD1);
    CHECK(max_guard[0] == 0xE2 && max_guard[sizeof(max_guard) - 1] == 0xE2);

    INT64 last1 = rd_i64_le(stats_guard + 1);
    UINT32 rate_num = rd_u32_le(stats_guard + 9);
    UINT32 rate_den = rd_u32_le(stats_guard + 13);
    INT64 cur_time = rd_i64_le(stats_guard + 17);
    INT64 time_freq = rd_i64_le(stats_guard + 25);
    INT64 next_est = rd_i64_le(stats_guard + 33);
    UINT32 min_fl = rd_u32_le(min_guard + 1);
    UINT32 max_fl = rd_u32_le(max_guard + 1);

    CHECK(last1 > 0);
    CHECK(rate_num >= 1u);
    CHECK(rate_den == 1u);
    CHECK(time_freq > 0);
    CHECK(next_est > cur_time);
    CHECK(min_fl == D3D_FL_11_0);
    CHECK(max_fl == D3D_FL_12_0);

    // Second commit updates monotonic last_frame_time; NULL feature pointers succeed.
    CHECK(commit2(dev2) == S_OK);
    LocalDcompFrameStats stats2;
    memset(&stats2, 0x33, sizeof(stats2));
    CHECK(p1031(&stats2, NULL, NULL) == S_OK);
    CHECK(stats2.last_frame_time >= last1);
    CHECK(stats2.time_frequency == time_freq);

    // Invalid optional feature level pointer returns E_POINTER and zeroes stats.
    CHECK(p1031(&stats2, (UINT32 *)(ULONG_PTR)0x10, NULL) == HR_E_POINTER);
    CHECK(stats2.last_frame_time == 0);
    CHECK(stats2.time_frequency == 0);

    // -----------------------------------------------------------------------
    // 3. #1041 + #1038 + #1039 (shared visual, handle, target, real tree state)
    // -----------------------------------------------------------------------
    void *bad_vis = (void *)(ULONG_PTR)0x11;
    HANDLE bad_h = (HANDLE)(ULONG_PTR)0x22;
    CHECK(p1041(&bad_method_obj, &bad_vis, &bad_h) == HR_E_INVALIDARG);
    CHECK(bad_vis == NULL);
    CHECK(bad_h == INVALID_HANDLE_VALUE);

    // Create shared visual + kernel handle on dev1 via #1041 (odd-aligned outputs).
    BYTE vis_guard[sizeof(void *) + 2];
    BYTE h_guard[sizeof(HANDLE) + 2];
    memset(vis_guard, 0xA1, sizeof(vis_guard));
    memset(h_guard, 0xB2, sizeof(h_guard));
    CHECK(p1041(dev1, (void **)(vis_guard + 1), (HANDLE *)(h_guard + 1)) == S_OK);
    CHECK(vis_guard[0] == 0xA1 && vis_guard[sizeof(vis_guard) - 1] == 0xA1);
    CHECK(h_guard[0] == 0xB2 && h_guard[sizeof(h_guard) - 1] == 0xB2);
    void *host_vis = rd_ptr_le(vis_guard + 1);
    HANDLE h_shared = (HANDLE)rd_ptr_le(h_guard + 1);
    CHECK(host_vis != NULL);
    CHECK(h_shared != NULL && h_shared != INVALID_HANDLE_VALUE);

    // #1038 rejects NULL, INVALID_HANDLE_VALUE, event handle, and surface handle.
    void *bad_tgt = (void *)(ULONG_PTR)0x99;
    CHECK(p1038(NULL, &bad_tgt) == HR_E_INVALIDARG);
    CHECK(p1038(INVALID_HANDLE_VALUE, &bad_tgt) == HR_E_INVALIDARG);

    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ev != NULL);
    bad_tgt = (void *)(ULONG_PTR)0x99;
    CHECK(p1038(ev, &bad_tgt) == HR_E_HANDLE);
    CHECK(bad_tgt == NULL);
    CHECK(CloseHandle(ev));

    HANDLE surf_h = NULL;
    CHECK(pCreateSurfHandle(3u, NULL, &surf_h) == S_OK);
    CHECK(surf_h != NULL);
    bad_tgt = (void *)(ULONG_PTR)0x99;
    CHECK(p1038(surf_h, &bad_tgt) == HR_E_HANDLE);
    CHECK(bad_tgt == NULL);
    CHECK(CloseHandle(surf_h));

    // #1038 duplicates h_shared and returns IDCompositionTarget (odd-aligned out).
    BYTE tgt_guard[sizeof(void *) + 2];
    memset(tgt_guard, 0x7E, sizeof(tgt_guard));
    CHECK(p1038(h_shared, (void **)(tgt_guard + 1)) == S_OK);
    CHECK(tgt_guard[0] == 0x7E && tgt_guard[sizeof(tgt_guard) - 1] == 0x7E);
    void *target = rd_ptr_le(tgt_guard + 1);
    CHECK(target != NULL);

    // Close caller's original handle; target keeps its duplicate handle alive.
    CHECK(CloseHandle(h_shared));
    bad_tgt = (void *)(ULONG_PTR)0x99;
    CHECK(p1038(h_shared, &bad_tgt) == HR_E_HANDLE);
    CHECK(bad_tgt == NULL);

    // QI on target: IID_IDCompositionTarget & IID_IUnknown succeed; unrelated fails.
    void *qi_out = NULL;
    CHECK(com_qi(target, &kIID_IDCompositionTarget, &qi_out) == S_OK);
    CHECK(qi_out == target);
    com_release(qi_out);
    CHECK(com_qi(target, &kIID_IUnknown, &qi_out) == S_OK);
    CHECK(qi_out == target);
    com_release(qi_out);
    qi_out = (void *)(ULONG_PTR)0x55;
    CHECK(com_qi(target, &kIID_IDCompositionVisual, &qi_out) == HR_E_NOINTERFACE);
    CHECK(qi_out == NULL);
    CHECK(com_qi(target, &kIID_IUnknown, NULL) == HR_E_INVALIDARG);

    // Create two root visuals on dev2.
    DevCreateVisualFn create_vis2 = (DevCreateVisualFn)vtbl_slot(dev2, 7);
    void *root1 = NULL;
    void *root2 = NULL;
    CHECK(create_vis2(dev2, &root1) == S_OK && root1 != NULL);
    CHECK(create_vis2(dev2, &root2) == S_OK && root2 != NULL);

    TargetSetRootFn set_root = (TargetSetRootFn)vtbl_slot(target, 3);
    VisAddVisualFn host_add = (VisAddVisualFn)vtbl_slot(host_vis, 16);
    VisRemoveVisualFn host_rem = (VisRemoveVisualFn)vtbl_slot(host_vis, 17);

    // Self-cycle and bogus visual callback are rejected.
    CHECK(set_root(target, host_vis) == HR_E_INVALIDARG);
    CHECK(set_root(target, &bad_method_obj) == HR_E_INVALIDARG);

    // Bind root1: real VisualState::children reflects attachment (duplicate AddVisual fails).
    CHECK(set_root(target, root1) == S_OK);
    CHECK(host_add(host_vis, root1, TRUE, NULL) == HR_E_INVALIDARG);
    CHECK(set_root(target, root1) == S_OK); // idempotent

    // Rebind to root2 via validated guest COM visual wrapper.
    GuestComWrapper vis_wrap;
    memset(&vis_wrap, 0, sizeof(vis_wrap));
    vis_wrap.vtbl = kGuestWrapperVtbl;
    vis_wrap.refs = 1;
    vis_wrap.inner = root2;
    vis_wrap.expected_iid = kIID_IDCompositionVisual;
    CHECK(set_root(target, &vis_wrap) == S_OK);
    CHECK(vis_wrap.qi_calls == 1);
    // root1 was detached, root2 is now attached.
    CHECK(host_add(host_vis, root1, TRUE, NULL) == S_OK);
    CHECK(host_rem(host_vis, root1) == S_OK);
    CHECK(host_add(host_vis, root2, TRUE, NULL) == HR_E_INVALIDARG);

    // Detach via SetRoot(NULL): root2 is removed from host_vis.
    CHECK(set_root(target, NULL) == S_OK);
    CHECK(host_add(host_vis, root2, TRUE, NULL) == S_OK);
    CHECK(host_rem(host_vis, root2) == S_OK);

    // 2-hop cycle check: root1 -> host_vis, then target->SetRoot(root1) rejected.
    VisAddVisualFn root1_add = (VisAddVisualFn)vtbl_slot(root1, 16);
    VisRemoveVisualFn root1_rem = (VisRemoveVisualFn)vtbl_slot(root1, 17);
    CHECK(root1_add(root1, host_vis, TRUE, NULL) == S_OK);
    CHECK(set_root(target, root1) == HR_E_INVALIDARG);
    CHECK(root1_rem(root1, host_vis) == S_OK);

    // Bind root1 again, then Release target -> auto-detaches root1 from host_vis.
    CHECK(set_root(target, root1) == S_OK);
    CHECK(host_add(host_vis, root1, TRUE, NULL) == HR_E_INVALIDARG);
    CHECK(com_release(target) == 0);
    CHECK(host_add(host_vis, root1, TRUE, NULL) == S_OK);
    CHECK(host_rem(host_vis, root1) == S_OK);

    // #1039 with validated guest COM device wrapper creates shared visual + bound target.
    GuestComWrapper dev_wrap;
    memset(&dev_wrap, 0, sizeof(dev_wrap));
    dev_wrap.vtbl = kGuestWrapperVtbl;
    dev_wrap.refs = 1;
    dev_wrap.inner = dev1;
    dev_wrap.expected_iid = kIID_IDCompositionDesktopDevice;

    void *vis2 = NULL;
    void *tgt2 = NULL;
    CHECK(p1039(&bad_method_obj, &vis2, &tgt2) == HR_E_INVALIDARG);
    CHECK(vis2 == NULL && tgt2 == NULL);

    CHECK(p1039(&dev_wrap, &vis2, &tgt2) == S_OK);
    CHECK(dev_wrap.qi_calls >= 1);
    CHECK(vis2 != NULL && tgt2 != NULL);

    TargetSetRootFn set_root2 = (TargetSetRootFn)vtbl_slot(tgt2, 3);
    VisAddVisualFn vis2_add = (VisAddVisualFn)vtbl_slot(vis2, 16);
    CHECK(set_root2(tgt2, root2) == S_OK);
    CHECK(vis2_add(vis2, root2, TRUE, NULL) == HR_E_INVALIDARG);

    // #1041 accepts shared visual (`vis2`) to resolve owning device.
    void *vis3 = NULL;
    HANDLE h3 = NULL;
    CHECK(p1041(vis2, &vis3, &h3) == S_OK);
    CHECK(vis3 != NULL && h3 != NULL && h3 != INVALID_HANDLE_VALUE);
    CHECK(CloseHandle(h3));

    com_release(vis3);
    com_release(tgt2);
    com_release(vis2);
    com_release(root2);
    com_release(root1);
    com_release(host_vis);
    com_release(dev2);
    com_release(dev1);

    puts("PASS zero_visual53");
    return 0;
}
