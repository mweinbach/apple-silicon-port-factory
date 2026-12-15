// Verified Win64 dynamic guest test for win32u.dll!NtDCompositionCreateSharedResourceHandle
// (win32u/share286.rs) and connected DirectComposition shared-resource producer/consumer flows:
// - win32kbase.sys 10.0.26100.863 NtDCompositionCreateSharedResourceHandle (RVA 0xab2b0,
//   SEH scope 0xab34c..0xab367 -> 0xab367 STATUS_INVALID_PARAMETER; accepts only 0x13, 0x80, 0xb5)
// - win32u.dll 26100 ord 24 RVA 0x3650 syscall 0x111f; 22621 ord 21 RVA 0x3880 syscall 0x111f
// - win32kbase.sys 10.0.26100.863 ProcessCommandBufferIterator:
//   * cmd 2 CreateResource (shared != 0 -> CreateExternalSharedResource 0xa96fc)
//   * cmd 3 OpenSharedResource (0x60786 -> OpenExternalSharedWriteResource 0xab6f4 /
//     OpenExternalSharedReadResource 0xab7c8)
//   * cmd 9 OpenSharedResourceHandle (0x60a1e -> 0x150fa0 -> writes handle to batch buffer +8)
//   * cmd 15 SetResourceBufferProperty (0x5f90a -> CLegacyAnimationTriggerMarshaler 0x247aa0)
// - NtDCompositionDuplicateHandleToProcess (0x239785..0x2397be: CompositionObjectType 1 & 3)
// - Cross-layer desktop shared CAnimationTrigger (0x5c) interop with dcomp/trigger283.rs and
//   dwmapi.dll #155 (DwmpGetAnimationClockToken).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define STATUS_SUCCESS_VAL             ((LONG)0x00000000L)
#define STATUS_ACCESS_VIOLATION_VAL    ((LONG)0xC0000005L)
#define STATUS_INVALID_HANDLE_VAL      ((LONG)0xC0000008L)
#define STATUS_INVALID_PARAMETER_VAL   ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED_VAL       ((LONG)0xC0000022L)
#define STATUS_OBJECT_TYPE_MISMATCH_VAL ((LONG)0xC0000024L)
#define STATUS_NOT_SUPPORTED_VAL       ((LONG)0xC00000BBL)

#define HR_E_HANDLE                    ((HRESULT)0x80070006L)
#define HR_E_ACCESSDENIED              ((HRESULT)0x80070005L)

#define CMD_CREATE_RESOURCE            2u
#define CMD_OPEN_SHARED_RESOURCE       3u
#define CMD_RELEASE_RESOURCE           4u
#define CMD_OPEN_SHARED_HANDLE         9u
#define CMD_SET_BUFFER_PROPERTY        15u
#define CMD_SET_DELETED_TAG            19u
#define CMD_ADD_VISUAL_CHILD           20u
#define CMD_REMOVE_VISUAL_CHILD        23u

#define MIL_TYPE_CAPTURE_CONTROLLER    0x13u
#define MIL_TYPE_LEGACY_ANIM_TRIGGER   0x5Cu
#define MIL_TYPE_REGION_GEOMETRY       0x80u
#define MIL_TYPE_VISUAL                0xB5u

typedef LONG (WINAPI *PFN_NtDCompositionCreateSharedResourceHandle)(ULONG, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionDuplicateHandleToProcess)(HANDLE, LONG, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateSynchronizationObject)(HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionGetDeletedResources)(ULONG, ULONG, uint64_t *, ULONG *);

typedef HRESULT (WINAPI *PFN_DwmpCreateAnimationClock)(const GUID *, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpGetAnimationClockToken)(const GUID *, HANDLE *);

typedef HRESULT (WINAPI *PFN_DCompositionCreateDevice2)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_DCompositionCreateSurfaceHandle)(DWORD, void *, HANDLE *);

typedef HRESULT (WINAPI *PFN_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *PFN_Release)(void *);
typedef HRESULT (WINAPI *PFN_CreateAnim)(void *, void **);
typedef HRESULT (WINAPI *PFN_CreateSurfaceFromHandle)(void *, HANDLE, void **);
typedef HRESULT (WINAPI *PFN_CreateSharedResource)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_OpenSharedResourceHandle)(void *, void *, HANDLE *);
typedef HRESULT (WINAPI *PFN_OpenSharedResource)(void *, HANDLE, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_SetTriggerTime)(void *, const LONGLONG *);
typedef HRESULT (WINAPI *PFN_AnimReset)(void *);
typedef HRESULT (WINAPI *PFN_AnimSetTrigger)(void *, void *);

static const GUID IID_IDCompositionDesktopDevicePartner_v =
    {0xd14b6158, 0xc3fa, 0x4bce, {0x9c, 0x1f, 0xb6, 0x1d, 0x86, 0x65, 0xea, 0xb0}};
static const GUID IID_IDCompositionAnimationTrigger_v =
    {0x64217f82, 0xb1ca, 0x430c, {0x8a, 0x88, 0x6c, 0xed, 0xec, 0x74, 0xc8, 0x60}};
static const GUID IID_IDCompositionAnimationInternal_v =
    {0xcadfc221, 0x2187, 0x4f55, {0xb2, 0x89, 0x01, 0x54, 0x48, 0x17, 0xb1, 0x58}};

static void *vtbl_slot(void *obj, size_t slot) {
    void **vtbl = *(void ***)obj;
    return vtbl[slot];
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

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    CHECK(w32u && dcomp && dwm);
    CHECK(is_port_builtin(w32u) && is_port_builtin(dcomp) && is_port_builtin(dwm));

    BIND(w32u, NtDCompositionCreateSharedResourceHandle, PFN_NtDCompositionCreateSharedResourceHandle);
    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    BIND(w32u, NtDCompositionDuplicateHandleToProcess, PFN_NtDCompositionDuplicateHandleToProcess);
    BIND(w32u, NtDCompositionCreateSynchronizationObject, PFN_NtDCompositionCreateSynchronizationObject);
    BIND(w32u, NtDCompositionGetDeletedResources, PFN_NtDCompositionGetDeletedResources);

    BIND(dcomp, DCompositionCreateDevice2, PFN_DCompositionCreateDevice2);
    BIND(dcomp, DCompositionCreateSurfaceHandle, PFN_DCompositionCreateSurfaceHandle);

    PFN_DwmpCreateAnimationClock pCreateClock =
        (PFN_DwmpCreateAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(150));
    PFN_DwmpGetAnimationClockToken pGetToken =
        (PFN_DwmpGetAnimationClockToken)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(155));
    CHECK(pCreateClock && pGetToken);

    BYTE *pair = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0;
    CHECK(pair && ro);
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // 1. Scoped first probe: NtDCompositionCreateSharedResourceHandle validation & SEH copyout.
    const DWORD sentinel_err = 0x2860CAFEu;
    SetLastError(sentinel_err);
    HANDLE sentinel_h = (HANDLE)(uintptr_t)0xDEADBEEFCAFEBABEULL;
    HANDLE h_out = sentinel_h;

    const ULONG bad_types[] = {0u, 1u, MIL_TYPE_LEGACY_ANIM_TRIGGER, 0xBBu, 0xBFu, 0xFFFFFFFFu};
    for (size_t i = 0; i < sizeof(bad_types) / sizeof(bad_types[0]); ++i) {
        CHECK(pNtDCompositionCreateSharedResourceHandle(bad_types[i], &h_out) == STATUS_INVALID_PARAMETER_VAL);
        CHECK(h_out == sentinel_h);
        CHECK(pNtDCompositionCreateSharedResourceHandle(bad_types[i], NULL) == STATUS_INVALID_PARAMETER_VAL);
    }
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, (HANDLE *)(void *)(pair + PAGE_STRIDE)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, (HANDLE *)(void *)(pair + PAGE_STRIDE - 4u)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, (HANDLE *)(void *)ro) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(GetLastError() == sentinel_err);

    // 2. Positive creation for all three verified types at odd +1 alignment with guard bytes.
    BYTE unaligned_buf[sizeof(HANDLE) + 2];
    memset(unaligned_buf, 0x5A, sizeof(unaligned_buf));
    HANDLE *u_handle = (HANDLE *)(void *)(unaligned_buf + 1);

    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, u_handle) == STATUS_SUCCESS_VAL);
    CHECK(unaligned_buf[0] == 0x5A && unaligned_buf[sizeof(unaligned_buf) - 1] == 0x5A);
    HANDLE h_vis = rd_handle(unaligned_buf + 1);
    CHECK(h_vis != NULL);

    HANDLE h_reg = NULL;
    HANDLE h_cap = NULL;
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_REGION_GEOMETRY, &h_reg) == STATUS_SUCCESS_VAL && h_reg != NULL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_CAPTURE_CONTROLLER, &h_cap) == STATUS_SUCCESS_VAL && h_cap != NULL);
    CHECK(h_vis != h_reg && h_reg != h_cap && h_vis != h_cap);
    CHECK(GetLastError() == sentinel_err);

    // 3. NtDCompositionDuplicateHandleToProcess for CompositionObjectType 1 & 3 + negative checks.
    LONG pid = (LONG)GetCurrentProcessId();
    HANDLE h_vis_dup = NULL;
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_vis, pid, &h_vis_dup) == STATUS_SUCCESS_VAL);
    CHECK(h_vis_dup != NULL && h_vis_dup != h_vis);
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_vis, pid ^ 1, &h_out) == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDCompositionDuplicateHandleToProcess(NULL, pid, &h_out) == STATUS_INVALID_HANDLE_VAL);

    HANDLE h_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(h_ev != NULL);
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_ev, pid, &h_out) == STATUS_OBJECT_TYPE_MISMATCH_VAL);

    HANDLE h_sync = NULL;
    HANDLE h_sync_dup = NULL;
    CHECK(pNtDCompositionCreateSynchronizationObject(&h_sync) == STATUS_SUCCESS_VAL && h_sync != NULL);
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_sync, pid, &h_sync_dup) == STATUS_SUCCESS_VAL);
    CHECK(h_sync_dup != NULL && h_sync_dup != h_sync);

    // 4. Open 3 channels to test Win32u batch producer/consumer shared-resource lifecycle.
    HANDLE ch1_h = NULL, ch2_h = NULL, ch3_h = NULL;
    SIZE_T sz1 = 0x4000u, sz2 = 0x4000u, sz3 = 0x4000u;
    void *map1 = NULL, *map2 = NULL, *map3 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch1_h, &sz1, &map1) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch2_h, &sz2, &map2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch3_h, &sz3, &map3) == STATUS_SUCCESS_VAL);
    ULONG ch1 = (ULONG)(uintptr_t)ch1_h;
    ULONG ch2 = (ULONG)(uintptr_t)ch2_h;
    ULONG ch3 = (ULONG)(uintptr_t)ch3_h;

    uint32_t vis_lo = (uint32_t)(uintptr_t)h_vis;
    uint32_t vis_hi = (uint32_t)((uintptr_t)h_vis >> 32);
    uint32_t dup_lo = (uint32_t)(uintptr_t)h_vis_dup;
    uint32_t dup_hi = (uint32_t)((uintptr_t)h_vis_dup >> 32);

    // Type mismatch on cmd 3 -> STATUS_INVALID_PARAMETER.
    {
        const uint32_t w[] = {CMD_OPEN_SHARED_RESOURCE, 1u, vis_lo, vis_hi, MIL_TYPE_REGION_GEOMETRY, 1u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w, 6u, NULL, NULL) == STATUS_INVALID_PARAMETER_VAL);
    }
    // Open 0xb5 for write (CHostVisualMarshaler) on ch1; second write on ch2 -> STATUS_ACCESS_DENIED.
    {
        const uint32_t w[] = {CMD_OPEN_SHARED_RESOURCE, 1u, vis_lo, vis_hi, MIL_TYPE_VISUAL, 1u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w, 6u, NULL, NULL) == STATUS_SUCCESS_VAL);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w, 6u, NULL, NULL) == STATUS_ACCESS_DENIED_VAL);
    }
    // CHostVisualMarshaler participates in AddVisualChild / RemoveVisualChild.
    {
        const uint32_t w[] = {
            CMD_CREATE_RESOURCE, 2u, MIL_TYPE_VISUAL, 0u,
            CMD_ADD_VISUAL_CHILD, 1u, 2u, 1u, 0u,
            CMD_REMOVE_VISUAL_CHILD, 1u, 2u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w, 12u, NULL, NULL) == STATUS_SUCCESS_VAL);
    }
    // 0xb5 read-open is exclusive single-reader (0->2->3); second reader on ch3 -> STATUS_ACCESS_DENIED.
    {
        const uint32_t w[] = {CMD_OPEN_SHARED_RESOURCE, 2u, dup_lo, dup_hi, MIL_TYPE_VISUAL, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w, 6u, NULL, NULL) == STATUS_SUCCESS_VAL);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch3, map3, w, 6u, NULL, NULL) == STATUS_ACCESS_DENIED_VAL);
    }
    // cmd 9 OpenSharedResourceHandle: non-shared visual slot 2 -> NOT_SUPPORTED; shared slot 1 -> fresh handle.
    {
        const uint32_t w_bad[] = {CMD_OPEN_SHARED_HANDLE, 2u, 0u, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_bad, 4u, NULL, NULL) == STATUS_NOT_SUPPORTED_VAL);
    }
    HANDLE h_vis_re = NULL;
    {
        const uint32_t w_ok[] = {CMD_OPEN_SHARED_HANDLE, 1u, 0u, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_ok, 4u, NULL, NULL) == STATUS_SUCCESS_VAL);
        h_vis_re = rd_handle((const uint8_t *)map1 + 8u);
        CHECK(h_vis_re != NULL && h_vis_re != h_vis && h_vis_re != h_vis_dup);
    }
    // Tag + release ch1 writer and ch2 reader; verify deletion notification and lease handoff to ch3.
    {
        const uint64_t tag = 0x2860AABBCCDDEEFFULL;
        const uint32_t w_rel1[] = {
            CMD_SET_DELETED_TAG, 1u, (uint32_t)tag, (uint32_t)(tag >> 32),
            CMD_RELEASE_RESOURCE, 1u
        };
        BYTE has_del = 0u;
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_rel1, 6u, NULL, &has_del) == STATUS_SUCCESS_VAL);
        CHECK(has_del == 1u);
        uint64_t tags[2] = {0, 0};
        ULONG got = 0u;
        CHECK(pNtDCompositionGetDeletedResources(ch1, 2u, tags, &got) == STATUS_SUCCESS_VAL);
        CHECK(got == 1u && tags[0] == tag);

        const uint32_t w_rel2[] = {CMD_RELEASE_RESOURCE, 2u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_rel2, 2u, NULL, NULL) == STATUS_SUCCESS_VAL);

        uint32_t re_lo = (uint32_t)(uintptr_t)h_vis_re;
        uint32_t re_hi = (uint32_t)((uintptr_t)h_vis_re >> 32);
        const uint32_t w_reacq[] = {
            CMD_OPEN_SHARED_RESOURCE, 10u, re_lo, re_hi, MIL_TYPE_VISUAL, 1u,
            CMD_OPEN_SHARED_RESOURCE, 11u, re_lo, re_hi, MIL_TYPE_VISUAL, 0u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch3, map3, w_reacq, 12u, NULL, NULL) == STATUS_SUCCESS_VAL);
    }

    // 5. Non-visual 0x80 & 0x13: single-writer exclusive, multi-reader concurrent, read-only SetBufferProperty -> INVALID_PARAMETER.
    {
        uint32_t reg_lo = (uint32_t)(uintptr_t)h_reg;
        uint32_t reg_hi = (uint32_t)((uintptr_t)h_reg >> 32);
        uint32_t cap_lo = (uint32_t)(uintptr_t)h_cap;
        uint32_t cap_hi = (uint32_t)((uintptr_t)h_cap >> 32);
        const uint32_t w_reg_r[] = {CMD_OPEN_SHARED_RESOURCE, 20u, reg_lo, reg_hi, MIL_TYPE_REGION_GEOMETRY, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_reg_r, 6u, NULL, NULL) == STATUS_SUCCESS_VAL);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_reg_r, 6u, NULL, NULL) == STATUS_SUCCESS_VAL);

        const uint32_t w_ro_buf[] = {CMD_SET_BUFFER_PROPERTY, 20u, 0u, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_ro_buf, 4u, NULL, NULL) == STATUS_INVALID_PARAMETER_VAL);

        const uint32_t w_cap_w[] = {CMD_OPEN_SHARED_RESOURCE, 21u, cap_lo, cap_hi, MIL_TYPE_CAPTURE_CONTROLLER, 1u};
        const uint32_t w_cap_r[] = {CMD_OPEN_SHARED_RESOURCE, 22u, cap_lo, cap_hi, MIL_TYPE_CAPTURE_CONTROLLER, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_cap_w, 6u, NULL, NULL) == STATUS_SUCCESS_VAL);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_cap_w, 6u, NULL, NULL) == STATUS_ACCESS_DENIED_VAL);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_cap_r, 6u, NULL, NULL) == STATUS_SUCCESS_VAL);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch3, map3, w_cap_r, 6u, NULL, NULL) == STATUS_SUCCESS_VAL);
    }

    // Foreign kernel handles (Event, CompositionSurfaceHandle) rejected by cmd 3 with STATUS_OBJECT_TYPE_MISMATCH.
    HANDLE h_surf = NULL;
    CHECK(pDCompositionCreateSurfaceHandle(3u, NULL, &h_surf) == S_OK && h_surf != NULL);
    {
        uint32_t ev_lo = (uint32_t)(uintptr_t)h_ev;
        uint32_t ev_hi = (uint32_t)((uintptr_t)h_ev >> 32);
        uint32_t sf_lo = (uint32_t)(uintptr_t)h_surf;
        uint32_t sf_hi = (uint32_t)((uintptr_t)h_surf >> 32);
        const uint32_t w_ev[] = {CMD_OPEN_SHARED_RESOURCE, 80u, ev_lo, ev_hi, MIL_TYPE_VISUAL, 0u};
        const uint32_t w_sf[] = {CMD_OPEN_SHARED_RESOURCE, 81u, sf_lo, sf_hi, MIL_TYPE_VISUAL, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_ev, 6u, NULL, NULL) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_sf, 6u, NULL, NULL) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    }

    // 6. Desktop shared CAnimationTrigger (0x5c) cross-layer round-trip with dcomp & dwmapi #155.
    void *dev_a = NULL;
    void *dev_b = NULL;
    CHECK(pDCompositionCreateDevice2(NULL, &IID_IDCompositionDesktopDevicePartner_v, &dev_a) == S_OK && dev_a != NULL);
    CHECK(pDCompositionCreateDevice2(NULL, &IID_IDCompositionDesktopDevicePartner_v, &dev_b) == S_OK && dev_b != NULL);

    PFN_CreateAnim pCreateAnimB = (PFN_CreateAnim)vtbl_slot(dev_b, 23);
    PFN_CreateSurfaceFromHandle pCreateSurfFromH = (PFN_CreateSurfaceFromHandle)vtbl_slot(dev_b, 25);
    PFN_CreateSharedResource pCreateSharedA = (PFN_CreateSharedResource)vtbl_slot(dev_a, 27);
    PFN_OpenSharedResourceHandle pOpenHandleA = (PFN_OpenSharedResourceHandle)vtbl_slot(dev_a, 28);
    PFN_OpenSharedResource pOpenSharedB = (PFN_OpenSharedResource)vtbl_slot(dev_b, 29);

    // Non-trigger shared handles must NOT alias CAnimationTrigger or CompositionSurfaceHandle.
    void *bad_obj = (void *)(uintptr_t)1u;
    CHECK(pOpenSharedB(dev_b, h_vis, &IID_IDCompositionAnimationTrigger_v, &bad_obj) == HR_E_HANDLE && bad_obj == NULL);
    CHECK(pOpenSharedB(dev_b, h_reg, &IID_IDCompositionAnimationTrigger_v, &bad_obj) == HR_E_HANDLE && bad_obj == NULL);
    CHECK(pCreateSurfFromH(dev_b, h_vis, &bad_obj) == HR_E_HANDLE);

    // Direction A: DwmpGetAnimationClockToken (#155) -> DuplicateHandleToProcess -> cmd 3 (0x5c read) -> cmd 9 -> OpenSharedResource -> SetAnimationTrigger.
    const GUID clock_id = {0x28601550, 0x5348, 0x4152, {0x45, 0x32, 0x38, 0x36, 0x00, 0x00, 0x00, 0x01}};
    CHECK(pCreateClock(&clock_id, 500u) == S_OK);
    HANDLE h_clk = NULL;
    HANDLE h_clk_dup = NULL;
    CHECK(pGetToken(&clock_id, &h_clk) == S_OK && h_clk != NULL);
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_clk, pid, &h_clk_dup) == STATUS_SUCCESS_VAL && h_clk_dup != NULL);

    uint32_t clk_lo = (uint32_t)(uintptr_t)h_clk_dup;
    uint32_t clk_hi = (uint32_t)((uintptr_t)h_clk_dup >> 32);
    {
        const uint32_t w_clk_w[] = {CMD_OPEN_SHARED_RESOURCE, 30u, clk_lo, clk_hi, MIL_TYPE_LEGACY_ANIM_TRIGGER, 1u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_clk_w, 6u, NULL, NULL) == STATUS_ACCESS_DENIED_VAL);

        const uint32_t w_clk_r[] = {
            CMD_OPEN_SHARED_RESOURCE, 30u, clk_lo, clk_hi, MIL_TYPE_LEGACY_ANIM_TRIGGER, 0u,
            CMD_OPEN_SHARED_HANDLE, 30u, 0u, 0u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_clk_r, 10u, NULL, NULL) == STATUS_SUCCESS_VAL);
    }
    HANDLE h_clk_re = rd_handle((const uint8_t *)map1 + 8u * 4u);
    CHECK(h_clk_re != NULL && h_clk_re != h_clk && h_clk_re != h_clk_dup);

    void *trig_clk = NULL;
    CHECK(pOpenSharedB(dev_b, h_clk_re, &IID_IDCompositionAnimationTrigger_v, &trig_clk) == S_OK && trig_clk != NULL);

    void *anim_b = NULL;
    void *anim_b_int = NULL;
    CHECK(pCreateAnimB(dev_b, &anim_b) == S_OK && anim_b != NULL);
    CHECK(((PFN_QI)vtbl_slot(anim_b, 0))(anim_b, &IID_IDCompositionAnimationInternal_v, &anim_b_int) == S_OK);
    PFN_AnimReset pAnimReset = (PFN_AnimReset)vtbl_slot(anim_b, 3);
    PFN_AnimSetTrigger pAnimSetTrig = (PFN_AnimSetTrigger)vtbl_slot(anim_b_int, 9);
    CHECK(pAnimSetTrig(anim_b_int, trig_clk) == S_OK);
    CHECK(pAnimSetTrig(anim_b_int, trig_clk) == HR_E_ACCESSDENIED);
    CHECK(pAnimReset(anim_b) == S_OK);

    // Direction B: Desktop CreateSharedResource (+0xd8) -> OpenSharedResourceHandle (+0xe0) -> cmd 3 (read) -> SetTriggerTime.
    void *trig_a = NULL;
    HANDLE h_trig_a = NULL;
    CHECK(pCreateSharedA(dev_a, &IID_IDCompositionAnimationTrigger_v, &trig_a) == S_OK && trig_a != NULL);
    CHECK(pOpenHandleA(dev_a, trig_a, &h_trig_a) == S_OK && h_trig_a != NULL);
    LONGLONG qpc_t1 = 123456789LL;
    CHECK(((PFN_SetTriggerTime)vtbl_slot(trig_a, 3))(trig_a, &qpc_t1) == S_OK);
    {
        uint32_t ta_lo = (uint32_t)(uintptr_t)h_trig_a;
        uint32_t ta_hi = (uint32_t)((uintptr_t)h_trig_a >> 32);
        const uint32_t w_ta[] = {CMD_OPEN_SHARED_RESOURCE, 31u, ta_lo, ta_hi, MIL_TYPE_LEGACY_ANIM_TRIGGER, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_ta, 6u, NULL, NULL) == STATUS_SUCCESS_VAL);
    }

    // Direction C: Win32u cmd 2 (shared 0x5c) -> cmd 15 (SetBufferProperty) -> cmd 9 -> Desktop OpenSharedResource -> release & writer handoff.
    HANDLE h_trig_w = NULL;
    {
        const uint64_t qpc_t2 = 0x0102030405060708ULL;
        const uint32_t w_create[] = {
            CMD_CREATE_RESOURCE, 40u, MIL_TYPE_LEGACY_ANIM_TRIGGER, 1u,
            CMD_SET_BUFFER_PROPERTY, 40u, 0u, 8u, (uint32_t)qpc_t2, (uint32_t)(qpc_t2 >> 32),
            CMD_OPEN_SHARED_HANDLE, 40u, 0u, 0u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_create, 14u, NULL, NULL) == STATUS_SUCCESS_VAL);
        h_trig_w = rd_handle((const uint8_t *)map1 + 12u * 4u);
        CHECK(h_trig_w != NULL);

        // Second SetBufferProperty on same marshaler -> STATUS_ACCESS_DENIED (0x247ab1); bad property -> INVALID_PARAMETER.
        const uint32_t w_dup_set[] = {CMD_SET_BUFFER_PROPERTY, 40u, 0u, 0u};
        const uint32_t w_bad_prop[] = {CMD_SET_BUFFER_PROPERTY, 40u, 1u, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_dup_set, 4u, NULL, NULL) == STATUS_ACCESS_DENIED_VAL);
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_bad_prop, 4u, NULL, NULL) == STATUS_INVALID_PARAMETER_VAL);
    }
    void *trig_from_w = NULL;
    CHECK(pOpenSharedB(dev_b, h_trig_w, &IID_IDCompositionAnimationTrigger_v, &trig_from_w) == S_OK && trig_from_w != NULL);
    CHECK(pAnimSetTrig(anim_b_int, trig_from_w) == S_OK);

    // Release ch1 slot 40 so ch2 acquires exclusive writer lease and clears via cmd 15 (0 bytes).
    {
        const uint32_t w_rel[] = {CMD_RELEASE_RESOURCE, 40u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_rel, 2u, NULL, NULL) == STATUS_SUCCESS_VAL);

        uint32_t tw_lo = (uint32_t)(uintptr_t)h_trig_w;
        uint32_t tw_hi = (uint32_t)((uintptr_t)h_trig_w >> 32);
        const uint32_t w_takeover[] = {
            CMD_OPEN_SHARED_RESOURCE, 41u, tw_lo, tw_hi, MIL_TYPE_LEGACY_ANIM_TRIGGER, 1u,
            CMD_SET_BUFFER_PROPERTY, 41u, 0u, 0u
        };
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_takeover, 10u, NULL, NULL) == STATUS_SUCCESS_VAL);
        const uint32_t w_again[] = {CMD_SET_BUFFER_PROPERTY, 41u, 0u, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, w_again, 4u, NULL, NULL) == STATUS_ACCESS_DENIED_VAL);
    }

    // 7. Batch output copyout AV rollback leaves channel state untouched.
    {
        const uint32_t w_av[] = {CMD_OPEN_SHARED_HANDLE, 20u, 0u, 0u};
        for (size_t i = 0; i < 4u; ++i) {
            wr_u32((uint8_t *)map1 + i * 4u, w_av[i]);
        }
        BYTE del_out = 0u;
        CHECK(pNtDCompositionProcessChannelBatchBuffer(
            ch1, 16u, (ULONG *)(void *)(pair + PAGE_STRIDE - 2u), &del_out) == STATUS_ACCESS_VIOLATION_VAL);
    }

    // Cleanup everything cleanly.
    CHECK(pNtDCompositionDestroyChannel(ch3_h) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDestroyChannel(ch2_h) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDestroyChannel(ch1_h) == STATUS_SUCCESS_VAL);
    CHECK(CloseHandle(h_trig_w));
    CHECK(CloseHandle(h_trig_a));
    CHECK(CloseHandle(h_clk_re));
    CHECK(CloseHandle(h_clk_dup));
    CHECK(CloseHandle(h_clk));
    CHECK(CloseHandle(h_surf));
    CHECK(CloseHandle(h_sync_dup));
    CHECK(CloseHandle(h_sync));
    CHECK(CloseHandle(h_ev));
    CHECK(CloseHandle(h_vis_re));
    CHECK(CloseHandle(h_vis_dup));
    CHECK(CloseHandle(h_cap));
    CHECK(CloseHandle(h_reg));
    CHECK(CloseHandle(h_vis));
    ((PFN_Release)vtbl_slot(trig_from_w, 2))(trig_from_w);
    ((PFN_Release)vtbl_slot(trig_a, 2))(trig_a);
    ((PFN_Release)vtbl_slot(anim_b_int, 2))(anim_b_int);
    ((PFN_Release)vtbl_slot(anim_b, 2))(anim_b);
    ((PFN_Release)vtbl_slot(trig_clk, 2))(trig_clk);
    ((PFN_Release)vtbl_slot(dev_b, 2))(dev_b);
    ((PFN_Release)vtbl_slot(dev_a, 2))(dev_a);
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    puts("PASS zero_share286");
    return 0;
}
