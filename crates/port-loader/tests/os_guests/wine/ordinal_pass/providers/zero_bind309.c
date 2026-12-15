// Verified Win64 dynamic guest test for win32u CompositionSurface binding syscalls
// backed by win32u/bind309.rs (3 exports) and FlipManager integration in flip110.rs:
//   NtBindCompositionSurface, NtUnBindCompositionSurface, NtQueryCompositionSurfaceBinding.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS               ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_VIOLATION      ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_HANDLE        ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER     ((NTSTATUS)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED         ((NTSTATUS)0xC0000022L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH  ((NTSTATUS)0xC0000024L)
#define NT_STATUS_NOT_SUPPORTED         ((NTSTATUS)0xC00000BBL)
#define NT_STATUS_NOT_FOUND             ((NTSTATUS)0xC0000225L)
#define NT_STATUS_SURFACE_ALREADY_BOUND ((NTSTATUS)0xC0000510L)

#ifndef DUPLICATE_SAME_ACCESS
#define DUPLICATE_SAME_ACCESS 0x00000002u
#endif

#define PAGE_STRIDE 0x4000u

#define COMPOSITIONOBJECT_READ       0x0001u
#define COMPOSITIONOBJECT_WRITE      0x0002u
#define COMPOSITIONOBJECT_ALL_ACCESS 0x0003u

#define CSM_BUFFER_INFO_SIZE    0x520u
#define CSM_ATTRS_OFFSET        0x010u
#define CSM_SWAPCHAIN_OFFSET    0x0a0u
#define CSM_REALIZATIONS_OFFSET 0x0a8u
#define CSM_HWND_OFFSET         0x488u
#define CSM_SEMAPHORE_OFFSET    0x490u
#define CSM_SHARED_SYNC_OFFSET  0x498u

typedef struct {
    uint8_t     guid[16];
    uint32_t    size;
    uint32_t    pad;
    const void *data;
} FLIP_PROPERTY_ITEM;

_Static_assert(sizeof(FLIP_PROPERTY_ITEM) == 32, "FlipPropertyItem size");

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} ADAPTER_INFO;

typedef struct {
    UINT          count;
    ADAPTER_INFO *items;
} ENUM_ADAPTERS2_DESC;

typedef NTSTATUS (WINAPI *PFN_Kmt)(void *);
typedef NTSTATUS (WINAPI *PFN_ShareObjects)(UINT, const UINT *, const void *, DWORD, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtCreateCompositionSurfaceHandle)(intptr_t, DWORD, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionDuplicateHandleToProcess)(HANDLE, int32_t, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtValidateCompositionSurfaceHandle)(HANDLE, uint64_t *);
typedef HRESULT  (WINAPI *PFN_DCompositionCreateSurfaceHandle)(DWORD, const void *, HANDLE *);

typedef NTSTATUS (WINAPI *PFN_NtBindCompositionSurface)(
    HANDLE, uint32_t, uint32_t, uint32_t, const void *, uint64_t *);
typedef NTSTATUS (WINAPI *PFN_NtUnBindCompositionSurface)(HANDLE, uint32_t);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionSurfaceBinding)(HANDLE, const uint64_t *, void *);

typedef NTSTATUS (WINAPI *PFN_NtFlipObjectCreate)(HANDLE, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectOpen)(HANDLE, uint32_t, HANDLE *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectAddContent)(
    HANDLE, const uint64_t *, uint32_t, const void *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectRemoveContent)(HANDLE, const uint64_t *);

// _GUID_13c96810_4fe9_4762_9d34_5b7b5a28a5c4 (FlipContentHCompSurf).
static const uint8_t kGuidCompSurf[16] = {
    0x10, 0x68, 0xc9, 0x13, 0xe9, 0x4f, 0x62, 0x47,
    0x9d, 0x34, 0x5b, 0x7b, 0x5a, 0x28, 0xa5, 0xc4
};

static uint32_t rd_u32(const uint8_t *p, size_t off) {
    uint32_t v = 0u;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const uint8_t *p, size_t off) {
    uint64_t v = 0u;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(uint8_t *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(uint8_t *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static int bytes_all_zero(const uint8_t *p, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        if (p[i] != 0u) {
            return 0;
        }
    }
    return 1;
}

static void fill_csm_info(
    uint8_t *buf,
    HANDLE h_resource,
    uint32_t alpha_mode,
    uint32_t scaling,
    uint32_t rotation,
    uint32_t flags,
    uint32_t realization_type,
    uint8_t tag
) {
    memset(buf, 0, CSM_BUFFER_INFO_SIZE);
    wr_u32(buf, 0x000u, 2u);
    wr_u32(buf, CSM_ATTRS_OFFSET + 0x00u, alpha_mode);
    wr_u32(buf, CSM_ATTRS_OFFSET + 0x10u, scaling);
    buf[CSM_ATTRS_OFFSET + 0x20u] = tag;
    wr_u32(buf, CSM_ATTRS_OFFSET + 0x44u, rotation);
    wr_u32(buf, CSM_ATTRS_OFFSET + 0x88u, flags);
    wr_u32(buf, CSM_SWAPCHAIN_OFFSET + 0x00u, realization_type);
    wr_u32(buf, CSM_SWAPCHAIN_OFFSET + 0x04u, 1u);
    wr_u64(buf, CSM_REALIZATIONS_OFFSET, (uint64_t)(uintptr_t)h_resource);
}

static int make_shared_resource(
    PFN_Kmt create_alloc2,
    PFN_ShareObjects share_objects,
    UINT device,
    void *page,
    UINT *out_res,
    HANDLE *out_nt
) {
    uint64_t standard[3] = {1u, 4096u, 0u};
    uint8_t info[96];
    memset(info, 0, sizeof(info));
    memcpy(info + 8, &page, 8);

    uint8_t desc[72];
    memset(desc, 0, sizeof(desc));
    memcpy(desc + 0, &device, 4);
    const void *std_ptr = standard;
    memcpy(desc + 32, &std_ptr, 8);
    UINT count = 1u;
    memcpy(desc + 44, &count, 4);
    void *info_ptr = info;
    memcpy(desc + 48, &info_ptr, 8);
    UINT flags = 0x10063u; // STANDARD | EXISTING_SYS_MEM | CREATE_RESOURCE | CREATE_SHARED | NT_SHARING
    memcpy(desc + 56, &flags, 4);

    CHECK(create_alloc2(desc) == NT_STATUS_SUCCESS);
    memcpy(out_res, desc + 4, 4);
    CHECK(*out_res != 0u);

    HANDLE h_nt = NULL;
    CHECK(share_objects(1u, out_res, NULL, 0x000f0000u, &h_nt) == NT_STATUS_SUCCESS);
    CHECK(h_nt != NULL);
    *out_nt = h_nt;
    return 0;
}

static int make_shared_sync(
    PFN_Kmt create_sync2,
    PFN_ShareObjects share_objects,
    UINT device,
    UINT *out_sync,
    HANDLE *out_nt
) {
    uint8_t buf[96];
    memset(buf, 0, sizeof(buf));
    memcpy(buf + 0, &device, 4);
    UINT ty = 5u;    // MonitoredFence
    UINT flags = 3u; // SHARED | NT_ONLY
    memcpy(buf + 8, &ty, 4);
    memcpy(buf + 12, &flags, 4);

    CHECK(create_sync2(buf) == NT_STATUS_SUCCESS);
    memcpy(out_sync, buf + 88, 4);
    CHECK(*out_sync != 0u);

    HANDLE h_nt = NULL;
    CHECK(share_objects(1u, out_sync, NULL, 0x001f0000u, &h_nt) == NT_STATUS_SUCCESS);
    CHECK(h_nt != NULL);
    *out_nt = h_nt;
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    CHECK(win32u != NULL && dcomp != NULL);

    BIND(win32u, NtBindCompositionSurface, PFN_NtBindCompositionSurface);
    BIND(win32u, NtUnBindCompositionSurface, PFN_NtUnBindCompositionSurface);
    BIND(win32u, NtQueryCompositionSurfaceBinding, PFN_NtQueryCompositionSurfaceBinding);
    BIND(win32u, NtCreateCompositionSurfaceHandle, PFN_NtCreateCompositionSurfaceHandle);
    BIND(win32u, NtDCompositionDuplicateHandleToProcess, PFN_NtDCompositionDuplicateHandleToProcess);
    BIND(win32u, NtValidateCompositionSurfaceHandle, PFN_NtValidateCompositionSurfaceHandle);
    BIND(dcomp, DCompositionCreateSurfaceHandle, PFN_DCompositionCreateSurfaceHandle);

    BIND(win32u, NtFlipObjectCreate, PFN_NtFlipObjectCreate);
    BIND(win32u, NtFlipObjectOpen, PFN_NtFlipObjectOpen);
    BIND(win32u, NtFlipObjectAddContent, PFN_NtFlipObjectAddContent);
    BIND(win32u, NtFlipObjectRemoveContent, PFN_NtFlipObjectRemoveContent);

    BIND(win32u, NtGdiDdDDIEnumAdapters2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICloseAdapter, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateSynchronizationObject2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroySynchronizationObject, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIShareObjects, PFN_ShareObjects);

    // Prepare guard-page pair (0x4000 stride) and read-only page.
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Create live KMT adapter, device, shared resources (0xf0000), and shared sync.
    ADAPTER_INFO ad_info;
    memset(&ad_info, 0, sizeof(ad_info));
    ENUM_ADAPTERS2_DESC ea = {1u, &ad_info};
    CHECK(pNtGdiDdDDIEnumAdapters2(&ea) == NT_STATUS_SUCCESS);
    CHECK(ad_info.handle != 0u);

    uint8_t dev_desc[64];
    memset(dev_desc, 0, sizeof(dev_desc));
    memcpy(dev_desc, &ad_info.handle, 4);
    CHECK(pNtGdiDdDDICreateDevice(dev_desc) == NT_STATUS_SUCCESS);
    UINT device = 0u;
    memcpy(&device, dev_desc + 12, 4);
    CHECK(device != 0u);

    void *mem1 = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    void *mem2 = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(mem1 != NULL && mem2 != NULL);

    UINT res1 = 0u, res2 = 0u, sync_tok = 0u;
    HANDLE h_res1 = NULL, h_res2 = NULL, h_sync = NULL;
    CHECK(make_shared_resource(pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects, device, mem1, &res1, &h_res1) == 0);
    CHECK(make_shared_resource(pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects, device, mem2, &res2, &h_res2) == 0);
    CHECK(make_shared_sync(pNtGdiDdDDICreateSynchronizationObject2, pNtGdiDdDDIShareObjects, device, &sync_tok, &h_sync) == 0);

    // 1. Bind, query, resource lifetime after CloseHandle(h_res), duplicates,
    //    UnBind(h, 1) inactive history, UnBind(h, 0) clear, and monotonic IDs.
    SetLastError(0x3090cafeu);

    HANDLE h_surf = NULL;
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_ALL_ACCESS, &h_surf) == NT_STATUS_SUCCESS);
    CHECK(h_surf != NULL);

    uint64_t surf_luid = 0u;
    CHECK(pNtValidateCompositionSurfaceHandle(h_surf, &surf_luid) == NT_STATUS_SUCCESS);
    CHECK(surf_luid != 0u);

    uint8_t out[CSM_BUFFER_INFO_SIZE];
    memset(out, 0xAA, sizeof(out));
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, NULL, out) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(out, sizeof(out)));

    // UnBind on unbound surface succeeds (both 1 and 0).
    CHECK(pNtUnBindCompositionSurface(h_surf, 1u) == NT_STATUS_SUCCESS);
    CHECK(pNtUnBindCompositionSurface(h_surf, 0u) == NT_STATUS_SUCCESS);

    uint8_t in1[CSM_BUFFER_INFO_SIZE];
    fill_csm_info(in1, h_res1, 1u, 2u, 3u, 0x50u, 2u, 0x41u);
    uint64_t id1 = 0xfeedfacecafebabeULL;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, in1, &id1) == NT_STATUS_SUCCESS);
    CHECK(id1 == 1u);

    // Close h_res1 immediately; bound buffer keeps the DxgkSharedResource alive.
    CHECK(CloseHandle(h_res1));
    h_res1 = NULL;

    // Duplicate bind while active fails with 0xC0000510 and zeros out_binding_id.
    uint64_t dup_id = 0x123456789abcdef0ULL;
    CHECK(pNtBindCompositionSurface(h_surf, 1u, 0u, 0u, in1, &dup_id) == NT_STATUS_SURFACE_ALREADY_BOUND);
    CHECK(dup_id == 0u);

    // Duplicate surface handle via both NtDCompositionDuplicateHandleToProcess and DuplicateHandle.
    HANDLE h_dup_dcomp = NULL, h_dup_win32 = NULL;
    int32_t pid = (int32_t)GetCurrentProcessId();
    HANDLE cur_proc = GetCurrentProcess();
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_surf, pid, &h_dup_dcomp) == NT_STATUS_SUCCESS);
    CHECK(DuplicateHandle(cur_proc, h_surf, cur_proc, &h_dup_win32, 0u, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(h_dup_dcomp != NULL && h_dup_win32 != NULL && h_dup_dcomp != h_surf && h_dup_win32 != h_surf);

    HANDLE aliases[3] = {h_surf, h_dup_dcomp, h_dup_win32};
    for (int i = 0; i < 3; ++i) {
        memset(out, 0xCC, sizeof(out));
        CHECK(pNtQueryCompositionSurfaceBinding(aliases[i], NULL, out) == NT_STATUS_SUCCESS);
        CHECK(rd_u32(out, 0x000u) == 2u);
        CHECK(rd_u64(out, 0x008u) == id1);
        CHECK(rd_u32(out, CSM_ATTRS_OFFSET + 0x00u) == 1u);
        CHECK(rd_u32(out, CSM_ATTRS_OFFSET + 0x10u) == 2u);
        CHECK(out[CSM_ATTRS_OFFSET + 0x20u] == 0x41u);
        CHECK(rd_u32(out, CSM_ATTRS_OFFSET + 0x44u) == 3u);
        CHECK(rd_u32(out, CSM_ATTRS_OFFSET + 0x88u) == 0x10u); // non-DWM clears 0x40 when 0x80 unset
        CHECK(rd_u32(out, CSM_SWAPCHAIN_OFFSET + 0x00u) == 2u);
        CHECK(rd_u32(out, CSM_SWAPCHAIN_OFFSET + 0x04u) == 1u);
        CHECK(rd_u64(out, CSM_REALIZATIONS_OFFSET) == 0u); // realization handles never leaked
        CHECK(rd_u64(out, CSM_HWND_OFFSET) == 0u);
    }

    // UnBind(h, 1) marks binding inactive while keeping history queryable (NULL, &0, &id1).
    CHECK(pNtUnBindCompositionSurface(h_dup_dcomp, 1u) == NT_STATUS_SUCCESS);
    uint64_t zero_id = 0u;
    memset(out, 0x55, sizeof(out));
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, &zero_id, out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(out, 0x008u) == id1);
    CHECK(out[CSM_ATTRS_OFFSET + 0x20u] == 0x41u);

    // Failing Bind while inactive history exists must NOT clear inactive history.
    uint8_t bad_in[CSM_BUFFER_INFO_SIZE];
    fill_csm_info(bad_in, h_res2, 2u, 0u, 0u, 0u, 2u, 0x99u); // alpha_mode=2 invalid
    uint64_t fail_id = 0x9999u;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, bad_in, &fail_id) == NT_STATUS_INVALID_PARAMETER);
    CHECK(fail_id == 0u);
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, &id1, out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(out, 0x008u) == id1);

    // Re-bind with keep_history=1 preserves id1 and adds id2 (flags=0xD0 retains 0x40).
    uint8_t in2[CSM_BUFFER_INFO_SIZE];
    fill_csm_info(in2, h_res2, 3u, 0u, 4u, 0xD0u, 4u, 0x52u);
    uint64_t id2 = 0u;
    CHECK(pNtBindCompositionSurface(h_dup_win32, 1u, 0u, 0u, in2, &id2) == NT_STATUS_SUCCESS);
    CHECK(id2 == 2u);

    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, NULL, out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(out, 0x008u) == id2);
    CHECK(rd_u32(out, CSM_ATTRS_OFFSET + 0x88u) == 0xD0u);
    CHECK(rd_u32(out, CSM_SWAPCHAIN_OFFSET) == 4u);
    CHECK(out[CSM_ATTRS_OFFSET + 0x20u] == 0x52u);

    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, &id1, out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(out, 0x008u) == id1);
    CHECK(out[CSM_ATTRS_OFFSET + 0x20u] == 0x41u);

    // UnBind(h, 1) then Bind(h, 0, ...) clears old history (id1, id2) and allocates id3 == 3.
    CHECK(pNtUnBindCompositionSurface(h_surf, 1u) == NT_STATUS_SUCCESS);
    uint8_t in3[CSM_BUFFER_INFO_SIZE];
    fill_csm_info(in3, h_res2, 0u, 1u, 0u, 0u, 3u, 0x63u);
    uint64_t id3 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, in3, &id3) == NT_STATUS_SUCCESS);
    CHECK(id3 == 3u);

    memset(out, 0xBB, sizeof(out));
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, &id1, out) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(out, sizeof(out)));
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, &id2, out) == NT_STATUS_NOT_FOUND);
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, &id3, out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(out, 0x008u) == id3);
    CHECK(out[CSM_ATTRS_OFFSET + 0x20u] == 0x63u);

    // UnBind(h, 0) clears all bindings; subsequent Bind allocates monotonic id4 == 4.
    CHECK(pNtUnBindCompositionSurface(h_surf, 0u) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, NULL, out) == NT_STATUS_NOT_FOUND);
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, &id3, out) == NT_STATUS_NOT_FOUND);

    uint64_t id4 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, in3, &id4) == NT_STATUS_SUCCESS);
    CHECK(id4 == 4u);

    // 2. Exclusive FlipManager NtFlipObjectAddContent vs active surface binding.
    HANDLE h_flip = NULL, h_prod = NULL, h_prod_ev = NULL;
    CHECK(pNtFlipObjectCreate(NULL, &h_flip) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectOpen(h_flip, 1u, &h_prod, &h_prod_ev) == NT_STATUS_SUCCESS);

    uint64_t h_surf_u64 = (uint64_t)(uintptr_t)h_surf;
    uint64_t h_dup_u64 = (uint64_t)(uintptr_t)h_dup_dcomp;
    FLIP_PROPERTY_ITEM surf_prop;
    memcpy(surf_prop.guid, kGuidCompSurf, 16);
    surf_prop.size = 8u;
    surf_prop.pad = 0u;
    uint64_t cid1 = 0x3091ull;

    // Active binding blocks NtFlipObjectAddContent via both original and duplicate handles.
    surf_prop.data = &h_surf_u64;
    CHECK(pNtFlipObjectAddContent(h_prod, &cid1, 1u, &surf_prop) == NT_STATUS_INVALID_PARAMETER);
    surf_prop.data = &h_dup_u64;
    CHECK(pNtFlipObjectAddContent(h_prod, &cid1, 1u, &surf_prop) == NT_STATUS_INVALID_PARAMETER);

    // UnBind(h, 1) leaves inactive history queryable while allowing NtFlipObjectAddContent.
    CHECK(pNtUnBindCompositionSurface(h_surf, 1u) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionSurfaceBinding(h_dup_win32, NULL, out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(out, 0x008u) == id4);
    surf_prop.data = &h_surf_u64;
    CHECK(pNtFlipObjectAddContent(h_prod, &cid1, 1u, &surf_prop) == NT_STATUS_SUCCESS);

    // Removing the Flip content unbinds any active buffer to inactive history (0x65140 -> 0x1d1e8(1)).
    uint64_t id5 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 1u, 0u, 0u, in3, &id5) == NT_STATUS_SUCCESS);
    CHECK(id5 == 5u);
    CHECK(pNtFlipObjectRemoveContent(h_prod, &cid1) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, &id5, out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(out, 0x008u) == id5);
    // Surface is now inactive so a fresh Bind succeeds with id6 == 6.
    uint64_t id6 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, in3, &id6) == NT_STATUS_SUCCESS);
    CHECK(id6 == 6u);

    // Closing original and first alias keeps surface & binding alive through second alias.
    CHECK(CloseHandle(h_surf));
    CHECK(CloseHandle(h_dup_dcomp));
    CHECK(pNtQueryCompositionSurfaceBinding(h_surf, NULL, out) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtQueryCompositionSurfaceBinding(h_dup_win32, NULL, out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(out, 0x008u) == id6);
    CHECK(CloseHandle(h_dup_win32));
    CHECK(pNtQueryCompositionSurfaceBinding(h_dup_win32, NULL, out) == NT_STATUS_INVALID_HANDLE);

    CHECK(CloseHandle(h_prod_ev));
    CHECK(CloseHandle(h_prod));
    CHECK(CloseHandle(h_flip));

    // 3. Access rights (READ=1, WRITE=2, ALL=3), foreign/invalid handles, and field validation.
    HANDLE h_ro = NULL, h_wo = NULL, h_rw = NULL;
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_READ, &h_ro) == NT_STATUS_SUCCESS);
    CHECK(pDCompositionCreateSurfaceHandle(COMPOSITIONOBJECT_WRITE, NULL, &h_wo) == S_OK);
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_ALL_ACCESS, &h_rw) == NT_STATUS_SUCCESS);

    uint64_t tmp_id = 0xabcdULL;
    CHECK(pNtBindCompositionSurface(h_ro, 0u, 0u, 0u, in3, &tmp_id) == NT_STATUS_ACCESS_DENIED);
    CHECK(tmp_id == 0u);
    CHECK(pNtUnBindCompositionSurface(h_ro, 0u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtQueryCompositionSurfaceBinding(h_ro, NULL, out) == NT_STATUS_NOT_FOUND);

    CHECK(pNtBindCompositionSurface(h_wo, 0u, 0u, 0u, in3, &tmp_id) == NT_STATUS_SUCCESS);
    CHECK(tmp_id == 1u);
    memset(out, 0xDD, sizeof(out));
    CHECK(pNtQueryCompositionSurfaceBinding(h_wo, NULL, out) == NT_STATUS_ACCESS_DENIED);
    CHECK(bytes_all_zero(out, sizeof(out)));
    CHECK(pNtUnBindCompositionSurface(h_wo, 0u) == NT_STATUS_SUCCESS);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(pNtBindCompositionSurface(ev, 0u, 0u, 0u, in3, &tmp_id) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtUnBindCompositionSurface(ev, 0u) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtQueryCompositionSurfaceBinding(ev, NULL, out) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtBindCompositionSurface(NULL, 0u, 0u, 0u, in3, &tmp_id) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtUnBindCompositionSurface(GetCurrentProcess(), 0u) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtQueryCompositionSurfaceBinding(GetCurrentThread(), NULL, out) == NT_STATUS_INVALID_HANDLE);

    // Structural validation and documented minimal-single-resource restrictions.
    memcpy(bad_in, in3, sizeof(bad_in));
    wr_u32(bad_in, 0x000u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    wr_u32(bad_in, 0x000u, 1u); // legacy section type rejected in Win11
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    wr_u32(bad_in, 0x000u, 3u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);

    fill_csm_info(bad_in, h_res2, 4u, 0u, 0u, 0u, 2u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    fill_csm_info(bad_in, h_res2, 0u, 3u, 0u, 0u, 2u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    fill_csm_info(bad_in, h_res2, 0u, 0u, 5u, 0x10u, 2u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    fill_csm_info(bad_in, h_res2, 0u, 0u, 0u, 0u, 1u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    fill_csm_info(bad_in, h_res2, 0u, 0u, 0u, 0u, 5u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);

    memcpy(bad_in, in3, sizeof(bad_in));
    wr_u32(bad_in, CSM_SWAPCHAIN_OFFSET + 4u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    wr_u32(bad_in, CSM_SWAPCHAIN_OFFSET + 4u, 32u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    wr_u32(bad_in, CSM_SWAPCHAIN_OFFSET + 4u, 2u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_NOT_SUPPORTED);

    memcpy(bad_in, in3, sizeof(bad_in));
    wr_u64(bad_in, CSM_HWND_OFFSET, 0x10040u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_NOT_SUPPORTED);
    memcpy(bad_in, in3, sizeof(bad_in));
    wr_u64(bad_in, CSM_SEMAPHORE_OFFSET, (uint64_t)(uintptr_t)ev);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_NOT_SUPPORTED);
    memcpy(bad_in, in3, sizeof(bad_in));
    wr_u64(bad_in, CSM_SHARED_SYNC_OFFSET, (uint64_t)(uintptr_t)h_sync);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_NOT_SUPPORTED);

    // Realization resource handle validation: NULL -> INVALID_PARAMETER, wrong type -> TYPE_MISMATCH, bogus -> INVALID_HANDLE.
    fill_csm_info(bad_in, NULL, 0u, 0u, 0u, 0u, 2u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_PARAMETER);
    fill_csm_info(bad_in, h_sync, 0u, 0u, 0u, 0u, 2u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    fill_csm_info(bad_in, ev, 0u, 0u, 0u, 0u, 2u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    fill_csm_info(bad_in, (HANDLE)(uintptr_t)0x77774440u, 0u, 0u, 0u, 0u, 2u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_HANDLE);
    fill_csm_info(bad_in, GetCurrentProcess(), 0u, 0u, 0u, 0u, 2u, 0u);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, bad_in, &tmp_id) == NT_STATUS_INVALID_HANDLE);

    // 4. Checked guest memory: unaligned buffers, guard pages (0x4000), RO pages, NULL precedence, LastError.
    uint8_t u_in[CSM_BUFFER_INFO_SIZE + 2];
    memset(u_in, 0x5A, sizeof(u_in));
    memcpy(u_in + 1, in3, CSM_BUFFER_INFO_SIZE);

    uint8_t u_id[10];
    memset(u_id, 0x6B, sizeof(u_id));
    uint8_t u_out[CSM_BUFFER_INFO_SIZE + 2];
    memset(u_out, 0x7C, sizeof(u_out));

    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, in3, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, NULL, (uint64_t *)ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, in3, (uint64_t *)ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, in3, (uint64_t *)(guard_pair + PAGE_STRIDE - 4u)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, guard_pair + PAGE_STRIDE - 0x200u, (uint64_t *)(u_id + 1)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(rd_u64(u_id, 1u) == 0u);
    CHECK(u_id[0] == 0x6Bu && u_id[9] == 0x6Bu);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, NULL, (uint64_t *)(u_id + 1)) == NT_STATUS_INVALID_PARAMETER);
    CHECK(rd_u64(u_id, 1u) == 0u);

    // Unaligned Bind & Query succeed without touching guard sentinels.
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, u_in + 1, (uint64_t *)(u_id + 1)) == NT_STATUS_SUCCESS);
    CHECK(u_id[0] == 0x6Bu && u_id[9] == 0x6Bu);
    CHECK(rd_u64(u_id, 1u) == 1u);

    CHECK(pNtQueryCompositionSurfaceBinding(h_rw, (const uint64_t *)(u_id + 1), u_out + 1) == NT_STATUS_SUCCESS);
    CHECK(u_out[0] == 0x7Cu && u_out[CSM_BUFFER_INFO_SIZE + 1] == 0x7Cu);
    CHECK(rd_u64(u_out + 1, 0x008u) == 1u);
    CHECK(u_out[1 + CSM_ATTRS_OFFSET + 0x20u] == 0x63u);

    // Query output/input fault precedence.
    CHECK(pNtQueryCompositionSurfaceBinding(NULL, NULL, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtQueryCompositionSurfaceBinding(h_rw, NULL, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtQueryCompositionSurfaceBinding(NULL, NULL, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionSurfaceBinding(h_rw, NULL, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionSurfaceBinding(h_rw, NULL, guard_pair + PAGE_STRIDE - 0x200u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionSurfaceBinding(h_rw, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), u_out + 1) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(bytes_all_zero(u_out + 1, CSM_BUFFER_INFO_SIZE));
    CHECK(u_out[0] == 0x7Cu && u_out[CSM_BUFFER_INFO_SIZE + 1] == 0x7Cu);

    // LastError must remain untouched across all three syscalls (success & error).
    SetLastError(0x3090cafeu);
    CHECK(pNtQueryCompositionSurfaceBinding(h_rw, NULL, out) == NT_STATUS_SUCCESS);
    CHECK(pNtBindCompositionSurface(h_rw, 0u, 0u, 0u, in3, &tmp_id) == NT_STATUS_SURFACE_ALREADY_BOUND);
    CHECK(pNtUnBindCompositionSurface(h_rw, 1u) == NT_STATUS_SUCCESS);
    CHECK(pNtUnBindCompositionSurface(h_ro, 0u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtQueryCompositionSurfaceBinding(h_wo, NULL, out) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtUnBindCompositionSurface(h_rw, 0u) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionSurfaceBinding(h_rw, NULL, out) == NT_STATUS_NOT_FOUND);
    CHECK(pNtQueryCompositionSurfaceBinding(h_rw, NULL, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == 0x3090cafeu);

    // Clean up handles, KMT objects, and virtual memory.
    CHECK(CloseHandle(ev));
    CHECK(CloseHandle(h_rw));
    CHECK(CloseHandle(h_wo));
    CHECK(CloseHandle(h_ro));
    CHECK(CloseHandle(h_res2));
    CHECK(CloseHandle(h_sync));

    uint8_t dpkt[24];
    memset(dpkt, 0, sizeof(dpkt));
    memcpy(dpkt, &device, 4);
    memcpy(dpkt + 4, &res1, 4);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    memcpy(dpkt + 4, &res2, 4);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroySynchronizationObject(&sync_tok) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroyDevice(&device) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDICloseAdapter(&ad_info.handle) == NT_STATUS_SUCCESS);

    CHECK(VirtualFree(mem1, 0u, MEM_RELEASE));
    CHECK(VirtualFree(mem2, 0u, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));

    puts("PASS zero_bind309");
    return 0;
}
