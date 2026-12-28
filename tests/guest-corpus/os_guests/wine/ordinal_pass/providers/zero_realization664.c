// Verified Win64 dynamic guest test for Win11 26100.863 win32u composition
// surface realization-info and lifetime dirty-region syscalls:
//   NtOpenCompositionSurfaceRealizationInfo,
//   NtOpenCompositionSurfaceDirtyRegion.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS              ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_VIOLATION     ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_HANDLE       ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER    ((NTSTATUS)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED        ((NTSTATUS)0xC0000022L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH ((NTSTATUS)0xC0000024L)
#define NT_STATUS_NO_MEMORY            ((NTSTATUS)0xC0000017L)
#define NT_STATUS_NOT_FOUND            ((NTSTATUS)0xC0000225L)

#ifndef DUPLICATE_SAME_ACCESS
#define DUPLICATE_SAME_ACCESS 0x00000002u
#endif

#define PAGE_STRIDE 0x4000u

#define COMPOSITIONOBJECT_READ       0x0001u
#define COMPOSITIONOBJECT_WRITE      0x0002u
#define COMPOSITIONOBJECT_ALL_ACCESS 0x0003u

#define CSM_BUFFER_INFO_SIZE        0x520u
#define CSM_ATTRS_FLAGS_OFFSET      0x098u
#define CSM_SWAPCHAIN_OFFSET        0x0a0u
#define CSM_REALIZATIONS_OFFSET     0x0a8u
#define CSM_REALIZATION_META_OFFSET 0x0b0u
#define CSM_REALIZATION_META_SIZE   0x18u

#define CSM_REALIZATION_INFO_SIZE   0x28u
#define CSM_RGNDATA_SIZE            0xa4u
#define CSM_RGNDATA_RECTS_SIZE      0xa0u
#define CSM_RGNDATA_COUNT_OFFSET    0xa0u
#define CSM_RGNDATA_FULL_REGION     0xFFFFFFFFu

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
typedef NTSTATUS (WINAPI *PFN_NtDCompositionCreateConnection)(BOOL, HANDLE, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtCreateCompositionSurfaceHandle)(intptr_t, DWORD, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionDuplicateHandleToProcess)(HANDLE, int32_t, HANDLE *);
typedef HRESULT  (WINAPI *PFN_DCompositionCreateSurfaceHandle)(DWORD, const void *, HANDLE *);

typedef NTSTATUS (WINAPI *PFN_NtBindCompositionSurface)(
    HANDLE, uint32_t, uint32_t, uint32_t, const void *, uint64_t *);
typedef NTSTATUS (WINAPI *PFN_NtUnBindCompositionSurface)(HANDLE, uint32_t);

// Win11 26100.863 dxgkrnl.sys RVAs:
//   0x1e6b0 NtOpenCompositionSurfaceRealizationInfo(HANDLE, const UINT64 *, UINT32 *, void *)
//   0x1f3f0 NtOpenCompositionSurfaceDirtyRegion(HANDLE, const UINT64 *, const void *[0x28], void *[0xa4])
typedef NTSTATUS (WINAPI *PFN_NtOpenCompositionSurfaceRealizationInfo)(
    HANDLE, const uint64_t *, uint32_t *, void *);
typedef NTSTATUS (WINAPI *PFN_NtOpenCompositionSurfaceDirtyRegion)(
    HANDLE, const uint64_t *, const void *, void *);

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

static int bytes_all_eq(const uint8_t *p, size_t n, uint8_t val) {
    for (size_t i = 0; i < n; ++i) {
        if (p[i] != val) {
            return 0;
        }
    }
    return 1;
}

static void fill_csm_info(
    uint8_t *buf,
    uint32_t realization_type,
    uint32_t attrs_flags,
    HANDLE h_resource,
    const uint8_t meta[CSM_REALIZATION_META_SIZE]
) {
    memset(buf, 0, CSM_BUFFER_INFO_SIZE);
    wr_u32(buf, 0x000u, 2u);
    wr_u32(buf, CSM_ATTRS_FLAGS_OFFSET, attrs_flags);
    wr_u32(buf, CSM_SWAPCHAIN_OFFSET + 0x00u, realization_type);
    wr_u32(buf, CSM_SWAPCHAIN_OFFSET + 0x04u, 1u);
    wr_u64(buf, CSM_REALIZATIONS_OFFSET, (uint64_t)(uintptr_t)h_resource);
    memcpy(buf + CSM_REALIZATION_META_OFFSET, meta, CSM_REALIZATION_META_SIZE);
}

static int make_shared_resource(
    PFN_Kmt create_alloc2,
    PFN_ShareObjects share_objects,
    UINT device,
    void *page,
    const uint8_t *rt_data,
    uint32_t rt_len,
    const uint8_t *drv_data,
    uint32_t drv_len,
    UINT *out_res,
    HANDLE *out_nt
) {
    uint64_t standard[3] = {1u, 4096u, 0u};
    uint8_t info[96];
    memset(info, 0, sizeof(info));
    memcpy(info + 8, &page, 8);
    memcpy(info + 16, &drv_data, 8);
    memcpy(info + 24, &drv_len, 4);

    uint8_t desc[72];
    memset(desc, 0, sizeof(desc));
    memcpy(desc + 0, &device, 4);
    memcpy(desc + 16, &rt_data, 8);
    memcpy(desc + 24, &rt_len, 4);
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

static int verify_kmt_nt_handle(
    PFN_Kmt get_shared_luid,
    PFN_Kmt query_from_nt,
    PFN_Kmt open_from_nt,
    PFN_Kmt destroy_alloc2,
    UINT device,
    uint64_t expected_luid,
    HANDLE h_nt,
    UINT orig_res,
    const uint8_t *expected_rt,
    uint32_t expected_rt_len,
    const uint8_t *expected_drv,
    uint32_t expected_drv_len
) {
    uint8_t luid_pkt[24];
    memset(luid_pkt, 0, sizeof(luid_pkt));
    wr_u64(luid_pkt, 8u, (uint64_t)(uintptr_t)h_nt);
    wr_u64(luid_pkt, 16u, 0xDEADCAFEBEEF1234ull);
    CHECK(get_shared_luid(luid_pkt) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(luid_pkt, 16u) == expected_luid);

    uint8_t qpkt[40];
    memset(qpkt, 0, sizeof(qpkt));
    wr_u32(qpkt, 0u, device);
    wr_u64(qpkt, 8u, (uint64_t)(uintptr_t)h_nt);
    CHECK(query_from_nt(qpkt) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(qpkt, 24u) == expected_rt_len);
    CHECK(rd_u32(qpkt, 28u) == expected_drv_len);
    CHECK(rd_u32(qpkt, 32u) == 0u);
    CHECK(rd_u32(qpkt, 36u) == 1u);

    uint8_t open_info[80];
    uint8_t rt_out[32];
    uint8_t drv_out[32];
    memset(open_info, 0xCD, sizeof(open_info));
    memset(rt_out, 0x5A, sizeof(rt_out));
    memset(drv_out, 0xA5, sizeof(drv_out));

    uint8_t opkt[104];
    memset(opkt, 0, sizeof(opkt));
    wr_u32(opkt, 0u, device);
    wr_u64(opkt, 8u, (uint64_t)(uintptr_t)h_nt);
    wr_u32(opkt, 16u, 1u);
    wr_u64(opkt, 24u, (uint64_t)(uintptr_t)open_info);
    wr_u32(opkt, 32u, expected_rt_len);
    wr_u64(opkt, 40u, (uint64_t)(uintptr_t)rt_out);
    wr_u32(opkt, 48u, 0u);
    wr_u32(opkt, 64u, expected_drv_len);
    wr_u64(opkt, 72u, (uint64_t)(uintptr_t)drv_out);

    CHECK(open_from_nt(opkt) == NT_STATUS_SUCCESS);
    CHECK(memcmp(rt_out, expected_rt, expected_rt_len) == 0);
    CHECK(memcmp(drv_out, expected_drv, expected_drv_len) == 0);
    CHECK(rd_u32(opkt, 64u) == expected_drv_len);
    CHECK(rd_u32(open_info, 0u) != 0u);
    CHECK(rd_u32(open_info, 16u) == expected_drv_len);
    CHECK(rd_u32(opkt, 84u) == 0u);
    CHECK(rd_u32(opkt, 100u) == 0u);

    UINT opened_res = rd_u32(opkt, 80u);
    CHECK(opened_res != 0u && opened_res != orig_res);

    uint8_t dpkt[24];
    memset(dpkt, 0, sizeof(dpkt));
    wr_u32(dpkt, 0u, device);
    wr_u32(dpkt, 4u, opened_res);
    CHECK(destroy_alloc2(dpkt) == NT_STATUS_SUCCESS);
    return 0;
}

static int verify_realization_entry(
    const uint8_t *raw,
    uint32_t expected_type,
    const uint8_t expected_meta[CSM_REALIZATION_META_SIZE],
    HANDLE *out_handle
) {
    CHECK(rd_u32(raw, 0x00u) == expected_type);
    CHECK(rd_u32(raw, 0x04u) == 0u);
    HANDLE h_opened = (HANDLE)(uintptr_t)rd_u64(raw, 0x08u);
    CHECK(h_opened != NULL);
    CHECK(memcmp(raw + 0x10u, expected_meta, CSM_REALIZATION_META_SIZE) == 0);
    *out_handle = h_opened;
    return 0;
}

static int verify_full_dirty_region(const uint8_t *raw) {
    CHECK(bytes_all_zero(raw, CSM_RGNDATA_RECTS_SIZE));
    CHECK(rd_u32(raw, CSM_RGNDATA_COUNT_OFFSET) == CSM_RGNDATA_FULL_REGION);
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    CHECK(win32u != NULL && dcomp != NULL);

    BIND(win32u, NtDCompositionCreateConnection, PFN_NtDCompositionCreateConnection);
    BIND(win32u, NtCreateCompositionSurfaceHandle, PFN_NtCreateCompositionSurfaceHandle);
    BIND(win32u, NtDCompositionDuplicateHandleToProcess, PFN_NtDCompositionDuplicateHandleToProcess);
    BIND(dcomp, DCompositionCreateSurfaceHandle, PFN_DCompositionCreateSurfaceHandle);

    BIND(win32u, NtBindCompositionSurface, PFN_NtBindCompositionSurface);
    BIND(win32u, NtUnBindCompositionSurface, PFN_NtUnBindCompositionSurface);

    BIND(win32u, NtOpenCompositionSurfaceRealizationInfo, PFN_NtOpenCompositionSurfaceRealizationInfo);
    BIND(win32u, NtOpenCompositionSurfaceDirtyRegion, PFN_NtOpenCompositionSurfaceDirtyRegion);

    BIND(win32u, NtGdiDdDDIEnumAdapters2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICloseAdapter, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIShareObjects, PFN_ShareObjects);
    BIND(win32u, NtGdiDdDDIGetSharedResourceAdapterLuid, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIQueryResourceInfoFromNtHandle, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIOpenResourceFromNtHandle, PFN_Kmt);

    uint8_t meta1[CSM_REALIZATION_META_SIZE];
    uint8_t meta2[CSM_REALIZATION_META_SIZE];
    uint8_t meta3[CSM_REALIZATION_META_SIZE];
    for (size_t i = 0; i < CSM_REALIZATION_META_SIZE; ++i) {
        meta1[i] = (uint8_t)(0x13u + i * 7u);
        meta2[i] = (uint8_t)(0xE9u - i * 5u);
        meta3[i] = (uint8_t)(0x40u ^ (uint8_t)(i * 11u));
    }

    uint8_t rt1[16], drv1[12];
    uint8_t rt2[24], drv2[20];
    for (size_t i = 0; i < sizeof(rt1); ++i) rt1[i] = (uint8_t)(0x21u + i * 3u);
    for (size_t i = 0; i < sizeof(drv1); ++i) drv1[i] = (uint8_t)(0x91u + i * 5u);
    for (size_t i = 0; i < sizeof(rt2); ++i) rt2[i] = (uint8_t)(0xC2u - i * 3u);
    for (size_t i = 0; i < sizeof(drv2); ++i) drv2[i] = (uint8_t)(0x37u + i * 7u);

    // Prepare guard-page pair (0x4000 stride) and read-only page seeded with valid inputs.
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    uint8_t *noaccess = guard_pair + PAGE_STRIDE;

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    wr_u64(ro_page, 0x00u, 1u);
    wr_u64(ro_page, 0x08u, 3u);
    wr_u32(ro_page, 0x10u, 0u);
    wr_u32(ro_page, 0x14u, 1u);
    memset(ro_page + 0x20u, 0, CSM_REALIZATION_INFO_SIZE);
    wr_u32(ro_page + 0x20u, 0x00u, 2u);
    wr_u32(ro_page + 0x20u, 0x04u, 0u);
    memcpy(ro_page + 0x20u + 0x10u, meta1, CSM_REALIZATION_META_SIZE);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Create live KMT adapter, device, and shared resources with distinct runtime/driver data.
    ADAPTER_INFO ad_info;
    memset(&ad_info, 0, sizeof(ad_info));
    ENUM_ADAPTERS2_DESC ea = {1u, &ad_info};
    CHECK(pNtGdiDdDDIEnumAdapters2(&ea) == NT_STATUS_SUCCESS);
    CHECK(ad_info.handle != 0u);
    uint64_t adapter_luid = 0u;
    memcpy(&adapter_luid, &ad_info.luid, sizeof(adapter_luid));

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

    UINT res1 = 0u, res2 = 0u;
    HANDLE h_res1 = NULL, h_res2 = NULL;
    CHECK(make_shared_resource(
        pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects,
        device, mem1, rt1, (uint32_t)sizeof(rt1), drv1, (uint32_t)sizeof(drv1),
        &res1, &h_res1) == 0);
    CHECK(make_shared_resource(
        pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects,
        device, mem2, rt2, (uint32_t)sizeof(rt2), drv2, (uint32_t)sizeof(drv2),
        &res2, &h_res2) == 0);

    HANDLE h_surf = NULL;
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_ALL_ACCESS, &h_surf) == NT_STATUS_SUCCESS);
    CHECK(h_surf != NULL);

    uint8_t bind_in1[CSM_BUFFER_INFO_SIZE];
    uint8_t bind_in2[CSM_BUFFER_INFO_SIZE];
    fill_csm_info(bind_in1, 2u, 0u, h_res1, meta1);
    fill_csm_info(bind_in2, 3u, 0x100u, h_res2, meta2);

    uint64_t id1 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, bind_in1, &id1) == NT_STATUS_SUCCESS);
    CHECK(id1 == 1u);

    // Close caller's original shared resource handle immediately after Bind to verify
    // closed-input lifetime retention inside the bound buffer.
    HANDLE closed_h_res1 = h_res1;
    CHECK(CloseHandle(h_res1));
    h_res1 = NULL;
    {
        uint8_t stale_luid_pkt[24];
        memset(stale_luid_pkt, 0, sizeof(stale_luid_pkt));
        wr_u64(stale_luid_pkt, 8u, (uint64_t)(uintptr_t)closed_h_res1);
        CHECK(pNtGdiDdDDIGetSharedResourceAdapterLuid(stale_luid_pkt) == NT_STATUS_INVALID_HANDLE);
    }

    uint8_t id_guard[10];
    uint8_t cnt_guard[6];
    uint8_t info_guard[CSM_REALIZATION_INFO_SIZE + 2];
    uint8_t out3_guard[CSM_REALIZATION_INFO_SIZE * 3u + 2];
    uint8_t rgn_guard[CSM_RGNDATA_SIZE + 2];
    uint8_t *u_info = info_guard + 1;
    uint8_t *u_out3 = out3_guard + 1;
    uint8_t *u_rgn = rgn_guard + 1;
    memset(id_guard, 0x6Bu, sizeof(id_guard));
    memset(cnt_guard, 0x7Cu, sizeof(cnt_guard));

    uint8_t valid_req_info[CSM_REALIZATION_INFO_SIZE];
    memset(valid_req_info, 0, sizeof(valid_req_info));
    wr_u32(valid_req_info, 0x00u, 2u);
    wr_u32(valid_req_info, 0x04u, 0u);
    memcpy(valid_req_info + 0x10u, meta1, CSM_REALIZATION_META_SIZE);

    // 1. Pre-connection gate: both queries are DWM-gated, while input-capture,
    //    realization allocation failure, and dirty-region output writeout still
    //    follow Win11 26100.863 precedence before/around the DWM gate.
    SetLastError(0x6640cafeu);

    uint32_t count = 7u;
    memset(info_guard, 0xA5, sizeof(info_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, NULL, (uint32_t *)1, u_info) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, (const uint64_t *)1, NULL, u_info) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, NULL, &count, u_info) == NT_STATUS_INVALID_PARAMETER);
    CHECK(count == 7u && bytes_all_eq(info_guard, sizeof(info_guard), 0xA5u));

    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, (const uint64_t *)1, &count, u_info) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, (uint32_t *)1, u_info) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(count == 7u && bytes_all_eq(info_guard, sizeof(info_guard), 0xA5u));

    count = 0x06666667u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_info) == NT_STATUS_NO_MEMORY);
    CHECK(count == 0x06666667u && bytes_all_eq(info_guard, sizeof(info_guard), 0xA5u));
    count = 0xFFFFFFFFu;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_info) == NT_STATUS_NO_MEMORY);
    CHECK(count == 0xFFFFFFFFu && bytes_all_eq(info_guard, sizeof(info_guard), 0xA5u));

    // A count-only query never allocates; the DWM gate rejects with ACCESS_DENIED.
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, NULL) == NT_STATUS_ACCESS_DENIED);
    CHECK(count == 0xFFFFFFFFu);
    count = 0u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_info) == NT_STATUS_ACCESS_DENIED);
    CHECK(count == 0u && bytes_all_eq(info_guard, sizeof(info_guard), 0xA5u));
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_info) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(NULL, &id1, &count, u_info) == NT_STATUS_ACCESS_DENIED);
    CHECK(count == 1u && bytes_all_eq(info_guard, sizeof(info_guard), 0xA5u));

    // DirtyRegion: NULL/AV input capture, NULL/AV output override, and zeroing on error.
    memset(rgn_guard, 0xA5, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, NULL, (const void *)1, u_rgn) == NT_STATUS_INVALID_PARAMETER);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    CHECK(rgn_guard[0] == 0xA5u && rgn_guard[CSM_RGNDATA_SIZE + 1] == 0xA5u);

    memset(rgn_guard, 0x5A, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, (const uint64_t *)1, NULL, u_rgn) == NT_STATUS_INVALID_PARAMETER);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    CHECK(rgn_guard[0] == 0x5Au && rgn_guard[CSM_RGNDATA_SIZE + 1] == 0x5Au);

    memset(rgn_guard, 0x33, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, (const uint64_t *)1, valid_req_info, u_rgn) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    memset(rgn_guard, 0x44, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, (const void *)1, u_rgn) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, valid_req_info, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(NULL, (const uint64_t *)1, valid_req_info, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, valid_req_info, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(NULL, NULL, valid_req_info, ro_page) == NT_STATUS_ACCESS_VIOLATION);

    memset(rgn_guard, 0x66, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, valid_req_info, u_rgn) == NT_STATUS_ACCESS_DENIED);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    CHECK(rgn_guard[0] == 0x66u && rgn_guard[CSM_RGNDATA_SIZE + 1] == 0x66u);

    memset(rgn_guard, 0x77, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(NULL, &id1, valid_req_info, u_rgn) == NT_STATUS_ACCESS_DENIED);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    CHECK(GetLastError() == 0x6640cafeu);

    // 2. Activate compositor connection (plus duplicated alias lifetime).
    HANDLE h_conn = NULL;
    CHECK(pNtDCompositionCreateConnection(TRUE, NULL, &h_conn) == NT_STATUS_SUCCESS);
    CHECK(h_conn != NULL);
    HANDLE h_conn_alias = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), h_conn, GetCurrentProcess(), &h_conn_alias,
        0u, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(CloseHandle(h_conn));
    h_conn = h_conn_alias;

    // 3. Positive flow on active binding id1: count sizing, copied 24-byte metadata,
    //    closed-input lifetime, fresh KMT resource handles, and repeated full dirty region.
    count = 0u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, NULL) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);

    count = 5u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, NULL) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);

    count = 0xFFFFFFFFu;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, NULL) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);

    // count == 0 with non-null out (writable, read-only, or no-access) queries count without touching out.
    count = 0u;
    memset(info_guard, 0xA5, sizeof(info_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_info) == NT_STATUS_SUCCESS);
    CHECK(count == 1u && bytes_all_eq(info_guard, sizeof(info_guard), 0xA5u));

    count = 0u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, ro_page) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);

    count = 0u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, noaccess) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);

    // Exact count == 1 into unaligned buffers with unaligned binding_id and count.
    wr_u64(id_guard, 1u, id1);
    wr_u32(cnt_guard, 1u, 1u);
    memset(info_guard, 0xB4, sizeof(info_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_surf,
        (const uint64_t *)(id_guard + 1u),
        (uint32_t *)(cnt_guard + 1u),
        u_info) == NT_STATUS_SUCCESS);
    CHECK(id_guard[0] == 0x6Bu && id_guard[9] == 0x6Bu);
    CHECK(cnt_guard[0] == 0x7Cu && cnt_guard[5] == 0x7Cu);
    CHECK(rd_u32(cnt_guard, 1u) == 1u);
    CHECK(info_guard[0] == 0xB4u && info_guard[CSM_REALIZATION_INFO_SIZE + 1] == 0xB4u);

    HANDLE h_open1a = NULL;
    CHECK(verify_realization_entry(u_info, 2u, meta1, &h_open1a) == 0);
    CHECK(verify_kmt_nt_handle(
        pNtGdiDdDDIGetSharedResourceAdapterLuid,
        pNtGdiDdDDIQueryResourceInfoFromNtHandle,
        pNtGdiDdDDIOpenResourceFromNtHandle,
        pNtGdiDdDDIDestroyAllocation2,
        device, adapter_luid, h_open1a, res1,
        rt1, (uint32_t)sizeof(rt1), drv1, (uint32_t)sizeof(drv1)) == 0);

    // Second query with read-only binding_id page opens a second distinct fresh handle;
    // closing the first leaves the second fully readable via KMT.
    uint8_t info1b[CSM_REALIZATION_INFO_SIZE];
    memset(info1b, 0xC3, sizeof(info1b));
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_surf, (const uint64_t *)ro_page, &count, info1b) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);

    HANDLE h_open1b = NULL;
    CHECK(verify_realization_entry(info1b, 2u, meta1, &h_open1b) == 0);
    CHECK(h_open1b != h_open1a);

    CHECK(CloseHandle(h_open1a));
    {
        uint8_t closed_pkt[24];
        memset(closed_pkt, 0, sizeof(closed_pkt));
        wr_u64(closed_pkt, 8u, (uint64_t)(uintptr_t)h_open1a);
        CHECK(pNtGdiDdDDIGetSharedResourceAdapterLuid(closed_pkt) == NT_STATUS_INVALID_HANDLE);
    }
    CHECK(verify_kmt_nt_handle(
        pNtGdiDdDDIGetSharedResourceAdapterLuid,
        pNtGdiDdDDIQueryResourceInfoFromNtHandle,
        pNtGdiDdDDIOpenResourceFromNtHandle,
        pNtGdiDdDDIDestroyAllocation2,
        device, adapter_luid, h_open1b, res1,
        rt1, (uint32_t)sizeof(rt1), drv1, (uint32_t)sizeof(drv1)) == 0);
    CHECK(CloseHandle(h_open1b));

    // Oversized count == 3 writes *in_out_count = 1, fills entry 0, and copies 3*0x28 bytes.
    count = 3u;
    memset(out3_guard, 0xA5, sizeof(out3_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_out3) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);
    CHECK(out3_guard[0] == 0xA5u && out3_guard[CSM_REALIZATION_INFO_SIZE * 3u + 1] == 0xA5u);
    HANDLE h_open1c = NULL;
    CHECK(verify_realization_entry(u_out3, 2u, meta1, &h_open1c) == 0);
    CHECK(bytes_all_zero(u_out3 + CSM_REALIZATION_INFO_SIZE, CSM_REALIZATION_INFO_SIZE * 2u));
    CHECK(verify_kmt_nt_handle(
        pNtGdiDdDDIGetSharedResourceAdapterLuid,
        pNtGdiDdDDIQueryResourceInfoFromNtHandle,
        pNtGdiDdDDIOpenResourceFromNtHandle,
        pNtGdiDdDDIDestroyAllocation2,
        device, adapter_luid, h_open1c, res1,
        rt1, (uint32_t)sizeof(rt1), drv1, (uint32_t)sizeof(drv1)) == 0);

    // DirtyRegion: OpenLifetimeDirtyRegion is const and returns full region repeatedly
    // for both live realization info and read-only/unaligned inputs.
    for (int iter = 0; iter < 3; ++iter) {
        memset(rgn_guard, (int)(0xD0 + iter), sizeof(rgn_guard));
        const uint64_t *id_ptr = (iter == 1) ? (const uint64_t *)ro_page : (const uint64_t *)(id_guard + 1u);
        const void *in_info_ptr = (iter == 0) ? (const void *)u_out3 :
                                  (iter == 1) ? (const void *)(ro_page + 0x20u) :
                                                (const void *)u_info;
        CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, id_ptr, in_info_ptr, u_rgn) == NT_STATUS_SUCCESS);
        CHECK(verify_full_dirty_region(u_rgn) == 0);
        CHECK(rgn_guard[0] == (uint8_t)(0xD0 + iter) &&
              rgn_guard[CSM_RGNDATA_SIZE + 1] == (uint8_t)(0xD0 + iter));
    }
    CHECK(CloseHandle(h_open1c));

    // Realization index mismatch (!= 0) returns STATUS_NOT_FOUND and zeroes output.
    uint8_t bad_idx_info[CSM_REALIZATION_INFO_SIZE];
    memcpy(bad_idx_info, valid_req_info, sizeof(bad_idx_info));
    wr_u32(bad_idx_info, 0x04u, 1u);
    memset(rgn_guard, 0xE1, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, bad_idx_info, u_rgn) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    wr_u32(bad_idx_info, 0x04u, 0xFFFFFFFFu);
    memset(rgn_guard, 0xE2, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, bad_idx_info, u_rgn) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    // 4. Exact binding vs history: no 0 -> last_binding_id fallback; UnBind(1) retains
    //    inactive id1 alongside new active id2; UnBind(0) drops both.
    uint64_t zero_id = 0u;
    uint64_t missing_id = 999u;
    count = 2u;
    memset(info_guard, 0x9Au, sizeof(info_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &zero_id, &count, u_info) == NT_STATUS_NOT_FOUND);
    CHECK(count == 2u && bytes_all_eq(info_guard, sizeof(info_guard), 0x9Au));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &missing_id, &count, u_info) == NT_STATUS_NOT_FOUND);
    CHECK(count == 2u && bytes_all_eq(info_guard, sizeof(info_guard), 0x9Au));

    memset(rgn_guard, 0x9Bu, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &zero_id, valid_req_info, u_rgn) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    memset(rgn_guard, 0x9Cu, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &missing_id, valid_req_info, u_rgn) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    // UnBind(1): id1 becomes inactive history, still queryable by exact binding ID.
    CHECK(pNtUnBindCompositionSurface(h_surf, 1u) == NT_STATUS_SUCCESS);
    count = 1u;
    memset(info_guard, 0x81, sizeof(info_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_info) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);
    HANDLE h_hist1 = NULL;
    CHECK(verify_realization_entry(u_info, 2u, meta1, &h_hist1) == 0);
    CHECK(verify_kmt_nt_handle(
        pNtGdiDdDDIGetSharedResourceAdapterLuid,
        pNtGdiDdDDIQueryResourceInfoFromNtHandle,
        pNtGdiDdDDIOpenResourceFromNtHandle,
        pNtGdiDdDDIDestroyAllocation2,
        device, adapter_luid, h_hist1, res1,
        rt1, (uint32_t)sizeof(rt1), drv1, (uint32_t)sizeof(drv1)) == 0);
    CHECK(CloseHandle(h_hist1));

    memset(rgn_guard, 0x82, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, valid_req_info, u_rgn) == NT_STATUS_SUCCESS);
    CHECK(verify_full_dirty_region(u_rgn) == 0);

    // Re-bind id2 with keep_history = 1, realization_type = 3, flags = 0x100, distinct meta2/res2.
    uint64_t id2 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 1u, 0u, 0u, bind_in2, &id2) == NT_STATUS_SUCCESS);
    CHECK(id2 == 2u);
    CHECK(CloseHandle(h_res2));
    h_res2 = NULL;

    // Inactive id1 and active id2 remain independently distinguishable by type, meta, and KMT backing.
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_info) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);
    HANDLE h_hist1_again = NULL;
    CHECK(verify_realization_entry(u_info, 2u, meta1, &h_hist1_again) == 0);
    CHECK(verify_kmt_nt_handle(
        pNtGdiDdDDIGetSharedResourceAdapterLuid,
        pNtGdiDdDDIQueryResourceInfoFromNtHandle,
        pNtGdiDdDDIOpenResourceFromNtHandle,
        pNtGdiDdDDIDestroyAllocation2,
        device, adapter_luid, h_hist1_again, res1,
        rt1, (uint32_t)sizeof(rt1), drv1, (uint32_t)sizeof(drv1)) == 0);
    CHECK(CloseHandle(h_hist1_again));

    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id2, &count, u_info) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);
    HANDLE h_open2 = NULL;
    CHECK(verify_realization_entry(u_info, 3u, meta2, &h_open2) == 0);
    CHECK(verify_kmt_nt_handle(
        pNtGdiDdDDIGetSharedResourceAdapterLuid,
        pNtGdiDdDDIQueryResourceInfoFromNtHandle,
        pNtGdiDdDDIOpenResourceFromNtHandle,
        pNtGdiDdDDIDestroyAllocation2,
        device, adapter_luid, h_open2, res2,
        rt2, (uint32_t)sizeof(rt2), drv2, (uint32_t)sizeof(drv2)) == 0);

    for (int iter = 0; iter < 2; ++iter) {
        memset(rgn_guard, 0x83, sizeof(rgn_guard));
        CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id2, u_info, u_rgn) == NT_STATUS_SUCCESS);
        CHECK(verify_full_dirty_region(u_rgn) == 0);
    }
    CHECK(CloseHandle(h_open2));

    // Exact lookup still rejects 0 even with both history and active bindings present.
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &zero_id, &count, u_info) == NT_STATUS_NOT_FOUND);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &zero_id, valid_req_info, u_rgn) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    // UnBind(0) drops all history; both id1 and id2 return NOT_FOUND.
    CHECK(pNtUnBindCompositionSurface(h_surf, 0u) == NT_STATUS_SUCCESS);
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &count, u_info) == NT_STATUS_NOT_FOUND);
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id2, &count, u_info) == NT_STATUS_NOT_FOUND);
    memset(rgn_guard, 0x84, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, valid_req_info, u_rgn) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    memset(rgn_guard, 0x85, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id2, valid_req_info, u_rgn) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    // Fresh re-bind id3 (realization_type = 4, meta3) using a freshly shared handle to res2.
    HANDLE h_res3 = NULL;
    CHECK(pNtGdiDdDDIShareObjects(1u, &res2, NULL, 0x000f0000u, &h_res3) == NT_STATUS_SUCCESS);
    CHECK(h_res3 != NULL);
    uint8_t bind_in3[CSM_BUFFER_INFO_SIZE];
    fill_csm_info(bind_in3, 4u, 0u, h_res3, meta3);
    uint64_t id3 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, bind_in3, &id3) == NT_STATUS_SUCCESS);
    CHECK(id3 == 3u);

    // 5. Duplicated handle aliases share surface state and outlive closing the original.
    HANDLE h_dup_dcomp = NULL, h_dup_win32 = NULL;
    CHECK(pNtDCompositionDuplicateHandleToProcess(
        h_surf, (int32_t)GetCurrentProcessId(), &h_dup_dcomp) == NT_STATUS_SUCCESS);
    CHECK(DuplicateHandle(
        GetCurrentProcess(), h_surf, GetCurrentProcess(), &h_dup_win32,
        0u, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(h_dup_dcomp != NULL && h_dup_win32 != NULL);

    HANDLE aliases[3] = {h_surf, h_dup_dcomp, h_dup_win32};
    for (int i = 0; i < 3; ++i) {
        count = 1u;
        memset(info_guard, 0xBB, sizeof(info_guard));
        CHECK(pNtOpenCompositionSurfaceRealizationInfo(aliases[i], &id3, &count, u_info) == NT_STATUS_SUCCESS);
        CHECK(count == 1u);
        CHECK(info_guard[0] == 0xBBu && info_guard[CSM_REALIZATION_INFO_SIZE + 1] == 0xBBu);
        HANDLE h_open3 = NULL;
        CHECK(verify_realization_entry(u_info, 4u, meta3, &h_open3) == 0);
        CHECK(h_open3 != h_res3);
        CHECK(verify_kmt_nt_handle(
            pNtGdiDdDDIGetSharedResourceAdapterLuid,
            pNtGdiDdDDIQueryResourceInfoFromNtHandle,
            pNtGdiDdDDIOpenResourceFromNtHandle,
            pNtGdiDdDDIDestroyAllocation2,
            device, adapter_luid, h_open3, res2,
            rt2, (uint32_t)sizeof(rt2), drv2, (uint32_t)sizeof(drv2)) == 0);

        memset(rgn_guard, 0xBC, sizeof(rgn_guard));
        CHECK(pNtOpenCompositionSurfaceDirtyRegion(aliases[i], &id3, u_info, u_rgn) == NT_STATUS_SUCCESS);
        CHECK(verify_full_dirty_region(u_rgn) == 0);
        CHECK(rgn_guard[0] == 0xBCu && rgn_guard[CSM_RGNDATA_SIZE + 1] == 0xBCu);
        CHECK(CloseHandle(h_open3));
    }

    CHECK(CloseHandle(h_surf));
    CHECK(CloseHandle(h_dup_dcomp));
    count = 9u;
    memset(info_guard, 0xBD, sizeof(info_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_surf, &id3, &count, u_info) == NT_STATUS_INVALID_HANDLE);
    CHECK(count == 9u && bytes_all_eq(info_guard, sizeof(info_guard), 0xBDu));
    memset(rgn_guard, 0xBE, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_surf, &id3, valid_req_info, u_rgn) == NT_STATUS_INVALID_HANDLE);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_dup_win32, &id3, &count, u_info) == NT_STATUS_SUCCESS);
    HANDLE h_open3_surv = NULL;
    CHECK(verify_realization_entry(u_info, 4u, meta3, &h_open3_surv) == 0);
    CHECK(CloseHandle(h_open3_surv));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_dup_win32, &id3, u_info, u_rgn) == NT_STATUS_SUCCESS);
    CHECK(verify_full_dirty_region(u_rgn) == 0);
    h_surf = NULL;
    h_dup_dcomp = NULL;

    // 6. Access rights (READ=1, WRITE=2), foreign/invalid handles, guard pages, and LastError.
    HANDLE h_ro = NULL, h_wo = NULL;
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_READ, &h_ro) == NT_STATUS_SUCCESS);
    CHECK(pDCompositionCreateSurfaceHandle(COMPOSITIONOBJECT_WRITE, NULL, &h_wo) == S_OK);

    // Read-only unbound surface passes access check and returns NOT_FOUND.
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_ro, &id3, &count, u_info) == NT_STATUS_NOT_FOUND);
    memset(rgn_guard, 0xD1, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_ro, &id3, valid_req_info, u_rgn) == NT_STATUS_NOT_FOUND);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    // Write-only bound surface lacks COMPOSITIONOBJECT_READ -> ACCESS_DENIED.
    uint64_t wo_id = 0u;
    CHECK(pNtBindCompositionSurface(h_wo, 0u, 0u, 0u, bind_in3, &wo_id) == NT_STATUS_SUCCESS);
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_wo, &wo_id, &count, u_info) == NT_STATUS_ACCESS_DENIED);
    memset(rgn_guard, 0xD2, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_wo, &wo_id, valid_req_info, u_rgn) == NT_STATUS_ACCESS_DENIED);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(ev, &id3, &count, u_info) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    memset(rgn_guard, 0xD3, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(ev, &id3, valid_req_info, u_rgn) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    HANDLE bad_handles[4] = {
        NULL,
        GetCurrentProcess(),
        GetCurrentThread(),
        (HANDLE)(uintptr_t)0x77776660u
    };
    for (int i = 0; i < 4; ++i) {
        count = 1u;
        CHECK(pNtOpenCompositionSurfaceRealizationInfo(bad_handles[i], &id3, &count, u_info) == NT_STATUS_INVALID_HANDLE);
        memset(rgn_guard, 0xD4, sizeof(rgn_guard));
        CHECK(pNtOpenCompositionSurfaceDirtyRegion(bad_handles[i], &id3, valid_req_info, u_rgn) == NT_STATUS_INVALID_HANDLE);
        CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    }

    // Guard-page boundaries, straddles, RO/NULL precedence, sizing, and LastError preservation.
    SetLastError(0x6640cafeu);

    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_dup_win32, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), &count, u_info) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_dup_win32, &id3, (uint32_t *)(guard_pair + PAGE_STRIDE - 2u), u_info) == NT_STATUS_ACCESS_VIOLATION);

    // Exact 0x28 fit against guard page succeeds for count=1, straddles for count=2 or -0x24.
    uint8_t *exact_real_out = guard_pair + PAGE_STRIDE - CSM_REALIZATION_INFO_SIZE;
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_dup_win32, (const uint64_t *)(ro_page + 0x08u), &count, exact_real_out) == NT_STATUS_SUCCESS);
    CHECK(count == 1u);
    HANDLE h_exact_edge = NULL;
    CHECK(verify_realization_entry(exact_real_out, 4u, meta3, &h_exact_edge) == 0);
    CHECK(CloseHandle(h_exact_edge));

    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_dup_win32, &id3, &count, guard_pair + PAGE_STRIDE - (CSM_REALIZATION_INFO_SIZE - 4u)) == NT_STATUS_ACCESS_VIOLATION);
    count = 2u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_dup_win32, &id3, &count, exact_real_out) == NT_STATUS_ACCESS_VIOLATION);

    // Read-only in_out_count / out fault on success copyout (without modifying sentinel output).
    memset(info_guard, 0xE7, sizeof(info_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_dup_win32, &id3, (uint32_t *)(ro_page + 0x10u), NULL) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_dup_win32, &id3, (uint32_t *)(ro_page + 0x14u), u_info) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(bytes_all_eq(info_guard, sizeof(info_guard), 0xE7u));
    count = 1u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(
        h_dup_win32, &id3, &count, ro_page) == NT_STATUS_ACCESS_VIOLATION);

    count = 0x06666667u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_dup_win32, &id3, &count, u_info) == NT_STATUS_NO_MEMORY);
    CHECK(count == 0x06666667u);
    count = 0xFFFFFFFFu;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_dup_win32, &id3, &count, u_info) == NT_STATUS_NO_MEMORY);
    CHECK(count == 0xFFFFFFFFu);

    // DirtyRegion guard-page boundaries, straddles, and NULL/RO output precedence.
    memset(rgn_guard, 0xF1, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(
        h_dup_win32, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), valid_req_info, u_rgn) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    uint8_t *exact_info_in = guard_pair + PAGE_STRIDE - CSM_REALIZATION_INFO_SIZE;
    memcpy(exact_info_in, valid_req_info, CSM_REALIZATION_INFO_SIZE);
    memset(rgn_guard, 0xF2, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(
        h_dup_win32, &id3, exact_info_in, u_rgn) == NT_STATUS_SUCCESS);
    CHECK(verify_full_dirty_region(u_rgn) == 0);

    memset(rgn_guard, 0xF3, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(
        h_dup_win32, &id3, guard_pair + PAGE_STRIDE - (CSM_REALIZATION_INFO_SIZE - 4u), u_rgn) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));

    uint8_t *exact_rgn_out = guard_pair + PAGE_STRIDE - CSM_RGNDATA_SIZE;
    memset(exact_rgn_out, 0xF4, CSM_RGNDATA_SIZE);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(
        h_dup_win32, &id3, ro_page + 0x20u, exact_rgn_out) == NT_STATUS_SUCCESS);
    CHECK(verify_full_dirty_region(exact_rgn_out) == 0);

    CHECK(pNtOpenCompositionSurfaceDirtyRegion(
        h_dup_win32, &id3, ro_page + 0x20u,
        guard_pair + PAGE_STRIDE - (CSM_RGNDATA_SIZE - 4u)) == NT_STATUS_ACCESS_VIOLATION);

    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_dup_win32, &id3, valid_req_info, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_wo, &wo_id, valid_req_info, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(ev, &id3, valid_req_info, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(NULL, &id3, valid_req_info, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_dup_win32, &id3, valid_req_info, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(NULL, &id3, valid_req_info, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(ev, &id3, valid_req_info, (void *)1) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == 0x6640cafeu);

    // 7. Closing the active compositor connection re-engages the DWM gate for both queries.
    CHECK(CloseHandle(h_conn));
    h_conn = NULL;

    SetLastError(0x6640beefu);
    count = 1u;
    memset(info_guard, 0xE5, sizeof(info_guard));
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_dup_win32, &id3, &count, u_info) == NT_STATUS_ACCESS_DENIED);
    CHECK(count == 1u && bytes_all_eq(info_guard, sizeof(info_guard), 0xE5u));
    count = 0u;
    CHECK(pNtOpenCompositionSurfaceRealizationInfo(h_dup_win32, &id3, &count, NULL) == NT_STATUS_ACCESS_DENIED);
    CHECK(count == 0u);

    memset(rgn_guard, 0xE6, sizeof(rgn_guard));
    CHECK(pNtOpenCompositionSurfaceDirtyRegion(h_dup_win32, &id3, valid_req_info, u_rgn) == NT_STATUS_ACCESS_DENIED);
    CHECK(bytes_all_zero(u_rgn, CSM_RGNDATA_SIZE));
    CHECK(rgn_guard[0] == 0xE6u && rgn_guard[CSM_RGNDATA_SIZE + 1] == 0xE6u);

    // LastError must remain untouched across all success and error paths.
    CHECK(GetLastError() == 0x6640beefu);

    // Clean up handles, KMT objects, and virtual memory.
    CHECK(CloseHandle(ev));
    CHECK(CloseHandle(h_wo));
    CHECK(CloseHandle(h_ro));
    CHECK(CloseHandle(h_dup_win32));
    CHECK(CloseHandle(h_res3));

    uint8_t dpkt[24];
    memset(dpkt, 0, sizeof(dpkt));
    wr_u32(dpkt, 0u, device);
    wr_u32(dpkt, 4u, res1);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    wr_u32(dpkt, 4u, res2);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroyDevice(&device) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDICloseAdapter(&ad_info.handle) == NT_STATUS_SUCCESS);

    CHECK(VirtualFree(mem1, 0u, MEM_RELEASE));
    CHECK(VirtualFree(mem2, 0u, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));

    puts("PASS zero_realization664");
    return 0;
}
