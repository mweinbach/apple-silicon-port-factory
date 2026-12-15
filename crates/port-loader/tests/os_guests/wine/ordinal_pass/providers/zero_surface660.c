// Verified Win64 dynamic guest test for Win11 26100.863 win32u composition
// surface analog-exclusive, buffer-usage, and statistics syscalls:
//   NtSetCompositionSurfaceAnalogExclusive,
//   NtSetCompositionSurfaceStatistics,
//   NtQueryCompositionSurfaceStatistics,
//   NtSetCompositionSurfaceBufferUsage.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS              ((NTSTATUS)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL         ((NTSTATUS)0xC0000001L)
#define NT_STATUS_ACCESS_VIOLATION     ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_HANDLE       ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER    ((NTSTATUS)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED        ((NTSTATUS)0xC0000022L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH ((NTSTATUS)0xC0000024L)

#ifndef DUPLICATE_SAME_ACCESS
#define DUPLICATE_SAME_ACCESS 0x00000002u
#endif

#define PAGE_STRIDE 0x4000u

#define COMPOSITIONOBJECT_READ       0x0001u
#define COMPOSITIONOBJECT_WRITE      0x0002u
#define COMPOSITIONOBJECT_ALL_ACCESS 0x0003u

#define CSM_BUFFER_INFO_SIZE    0x520u
#define CSM_SWAPCHAIN_OFFSET    0x0a0u
#define CSM_REALIZATIONS_OFFSET 0x0a8u

#define CSM_STATS_IN_SIZE  0x20u
#define CSM_STATS_OUT_SIZE 0x40u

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
//   0x97be0 NtSetCompositionSurfaceAnalogExclusive(HANDLE, BOOL)
//   0x97cf0 NtSetCompositionSurfaceStatistics(HANDLE, const UINT64 *, const void *[0x20])
//   0x3b420 NtQueryCompositionSurfaceStatistics(HANDLE, void *[0x40])
//   0x1dc80 NtSetCompositionSurfaceBufferUsage(HANDLE, const UINT64 *, ULONG, BOOL, ULONG)
typedef NTSTATUS (WINAPI *PFN_NtSetCompositionSurfaceAnalogExclusive)(HANDLE, BOOL);
typedef NTSTATUS (WINAPI *PFN_NtSetCompositionSurfaceStatistics)(
    HANDLE, const uint64_t *, const void *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionSurfaceStatistics)(HANDLE, void *);
typedef NTSTATUS (WINAPI *PFN_NtSetCompositionSurfaceBufferUsage)(
    HANDLE, const uint64_t *, uint32_t, BOOL, uint32_t);

static uint32_t rd_u32(const uint8_t *p, size_t off) {
    uint32_t v = 0u;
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

static void fill_csm_info(uint8_t *buf, HANDLE h_resource) {
    memset(buf, 0, CSM_BUFFER_INFO_SIZE);
    wr_u32(buf, 0x000u, 2u);
    wr_u32(buf, CSM_SWAPCHAIN_OFFSET + 0x00u, 2u);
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

static void verify_stats_block(
    const uint8_t *raw,
    uint32_t expected_usage1,
    uint32_t expected_usage2,
    uint32_t expected_usage3,
    const uint8_t *expected_stats32,
    int *ok_out
) {
    *ok_out = (
        rd_u32(raw, 0x00u) == 0u &&
        rd_u32(raw, 0x04u) == expected_usage1 &&
        rd_u32(raw, 0x08u) == expected_usage2 &&
        rd_u32(raw, 0x0cu) == expected_usage3 &&
        rd_u32(raw, 0x10u) == 0u &&
        rd_u32(raw, 0x14u) == 0u &&
        memcmp(raw + 0x18u, expected_stats32, CSM_STATS_IN_SIZE) == 0 &&
        rd_u32(raw, 0x38u) == 0u &&
        rd_u32(raw, 0x3cu) == 0u
    );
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

    BIND(win32u, NtSetCompositionSurfaceAnalogExclusive, PFN_NtSetCompositionSurfaceAnalogExclusive);
    BIND(win32u, NtSetCompositionSurfaceStatistics, PFN_NtSetCompositionSurfaceStatistics);
    BIND(win32u, NtQueryCompositionSurfaceStatistics, PFN_NtQueryCompositionSurfaceStatistics);
    BIND(win32u, NtSetCompositionSurfaceBufferUsage, PFN_NtSetCompositionSurfaceBufferUsage);

    BIND(win32u, NtGdiDdDDIEnumAdapters2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICloseAdapter, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIShareObjects, PFN_ShareObjects);

    uint8_t stats1[CSM_STATS_IN_SIZE];
    uint8_t stats2[CSM_STATS_IN_SIZE];
    for (size_t i = 0; i < CSM_STATS_IN_SIZE; ++i) {
        stats1[i] = (uint8_t)(0x11u + i * 3u);
        stats2[i] = (uint8_t)(0xF0u - i * 5u);
    }

    // Prepare guard-page pair (0x4000 stride) and read-only page seeded with valid inputs.
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    wr_u64(ro_page, 0u, 1u);
    memcpy(ro_page + 16u, stats1, CSM_STATS_IN_SIZE);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Create live KMT adapter, device, and shared resources for real BindCompositionSurface calls.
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

    UINT res1 = 0u, res2 = 0u;
    HANDLE h_res1 = NULL, h_res2 = NULL;
    CHECK(make_shared_resource(pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects, device, mem1, &res1, &h_res1) == 0);
    CHECK(make_shared_resource(pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects, device, mem2, &res2, &h_res2) == 0);

    HANDLE h_surf = NULL;
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_ALL_ACCESS, &h_surf) == NT_STATUS_SUCCESS);
    CHECK(h_surf != NULL);

    uint8_t bind_in1[CSM_BUFFER_INFO_SIZE];
    uint8_t bind_in2[CSM_BUFFER_INFO_SIZE];
    fill_csm_info(bind_in1, h_res1);
    fill_csm_info(bind_in2, h_res2);

    uint64_t id1 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, bind_in1, &id1) == NT_STATUS_SUCCESS);
    CHECK(id1 == 1u);
    CHECK(CloseHandle(h_res1));
    h_res1 = NULL;

    uint8_t out_guard[CSM_STATS_OUT_SIZE + 2];
    uint8_t *u_out = out_guard + 1;
    uint8_t id_guard[10];
    uint8_t stats_guard[CSM_STATS_IN_SIZE + 2];
    memset(id_guard, 0x6Bu, sizeof(id_guard));
    memset(stats_guard, 0x7Cu, sizeof(stats_guard));

    // 1. Pre-connection gate: setters require an active NtDCompositionCreateConnection,
    //    while input-capture validation still runs before the DWM gate per 26100.863.
    SetLastError(0x6600cafeu);

    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_surf, TRUE) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(NULL, FALSE) == NT_STATUS_ACCESS_DENIED);

    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, NULL, 0u, FALSE, 0u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, (const uint64_t *)1, 3u, FALSE, 0u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, &id1, 3u, FALSE, 0u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, &id1, 0xFFFFFFFFu, FALSE, 0u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, &id1, 0u, FALSE, 0u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtSetCompositionSurfaceBufferUsage(NULL, &id1, 2u, TRUE, 0x11u) == NT_STATUS_ACCESS_DENIED);

    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, (const uint64_t *)1, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, NULL, (const void *)1) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, (const uint64_t *)1, stats1) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id1, (const void *)1) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id1, stats1) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtSetCompositionSurfaceStatistics(NULL, &id1, stats1) == NT_STATUS_ACCESS_DENIED);

    // Query is not DWM-gated: fails with STATUS_UNSUCCESSFUL and zeros all 64 output bytes.
    memset(out_guard, 0xA5, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_UNSUCCESSFUL);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));
    CHECK(out_guard[0] == 0xA5u && out_guard[CSM_STATS_OUT_SIZE + 1] == 0xA5u);
    CHECK(GetLastError() == 0x6600cafeu);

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

    // 3. Positive flow on active binding id1: usage without stats, analog-exclusive gate,
    //    unaligned inputs/outputs, read-only input pages, and usage/stats preservation.
    // BufferUsage works with analog_exclusive == 0, but does not mark stats present.
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, &id1, 2u, (BOOL)0xdeadbeefu, 0x13572468u) == NT_STATUS_SUCCESS);
    memset(out_guard, 0x5A, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_UNSUCCESSFUL);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));
    CHECK(out_guard[0] == 0x5Au && out_guard[CSM_STATS_OUT_SIZE + 1] == 0x5Au);

    // SetStatistics fails with STATUS_UNSUCCESSFUL while analog_exclusive is off.
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id1, stats1) == NT_STATUS_UNSUCCESSFUL);

    // Enable analog_exclusive with a non-1 nonzero BOOL value.
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_surf, (BOOL)2) == NT_STATUS_SUCCESS);

    // Missing binding IDs (0 or nonexistent) succeed as silent no-ops without populating id1.
    uint64_t zero_id = 0u;
    uint64_t missing_id = 999u;
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, &zero_id, 0u, FALSE, 0x9999u) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, &missing_id, 1u, FALSE, 0x8888u) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &zero_id, stats2) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &missing_id, stats2) == NT_STATUS_SUCCESS);
    memset(out_guard, 0x33, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_UNSUCCESSFUL);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));

    // Populate stats via unaligned input buffers and read back into unaligned output buffer.
    wr_u64(id_guard, 1u, id1);
    memcpy(stats_guard + 1u, stats1, CSM_STATS_IN_SIZE);
    CHECK(pNtSetCompositionSurfaceStatistics(
        h_surf, (const uint64_t *)(id_guard + 1u), stats_guard + 1u) == NT_STATUS_SUCCESS);

    memset(out_guard, 0xA5, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_SUCCESS);
    CHECK(out_guard[0] == 0xA5u && out_guard[CSM_STATS_OUT_SIZE + 1] == 0xA5u);
    int ok = 0;
    verify_stats_block(u_out, 2u, 1u, 0x13572468u, stats1, &ok);
    CHECK(ok);

    // Read-only pages are accepted for read-only inputs (ro_page holds id=1 and stats1).
    CHECK(pNtSetCompositionSurfaceBufferUsage(
        h_surf, (const uint64_t *)ro_page, 0u, FALSE, 0xCAFEBABEu) == NT_STATUS_SUCCESS);
    memset(out_guard, 0xCC, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_SUCCESS);
    verify_stats_block(u_out, 0u, 0u, 0xCAFEBABEu, stats1, &ok);
    CHECK(ok);
    CHECK(pNtSetCompositionSurfaceStatistics(
        h_surf, (const uint64_t *)ro_page, ro_page + 16u) == NT_STATUS_SUCCESS);

    // Update usage via unaligned binding ID (testing usage1=1) and overwrite stats with stats2.
    CHECK(pNtSetCompositionSurfaceBufferUsage(
        h_surf, (const uint64_t *)(id_guard + 1u), 1u, TRUE, 0x44332211u) == NT_STATUS_SUCCESS);
    memcpy(stats_guard + 1u, stats2, CSM_STATS_IN_SIZE);
    CHECK(pNtSetCompositionSurfaceStatistics(
        h_surf, (const uint64_t *)(id_guard + 1u), stats_guard + 1u) == NT_STATUS_SUCCESS);
    CHECK(id_guard[0] == 0x6Bu && id_guard[9] == 0x6Bu);
    CHECK(stats_guard[0] == 0x7Cu && stats_guard[CSM_STATS_IN_SIZE + 1] == 0x7Cu);

    uint8_t aligned_out[CSM_STATS_OUT_SIZE];
    memset(aligned_out, 0xEE, sizeof(aligned_out));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, aligned_out) == NT_STATUS_SUCCESS);
    verify_stats_block(aligned_out, 1u, 1u, 0x44332211u, stats2, &ok);
    CHECK(ok);

    // Disabling analog_exclusive blocks subsequent SetStatistics without clearing
    // already-populated stats or blocking BufferUsage / QueryStatistics.
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_surf, FALSE) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id1, stats1) == NT_STATUS_UNSUCCESSFUL);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, &id1, 2u, (BOOL)5, 0x99887766u) == NT_STATUS_SUCCESS);
    memset(out_guard, 0x44, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_SUCCESS);
    verify_stats_block(u_out, 2u, 1u, 0x99887766u, stats2, &ok);
    CHECK(ok);

    // 4. UnBind(1) / re-bind history: Query only observes the active buffer, while
    //    SetStatistics/SetBufferUsage still target historical buffers by binding ID.
    CHECK(pNtUnBindCompositionSurface(h_surf, 1u) == NT_STATUS_SUCCESS);
    memset(out_guard, 0x77, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_UNSUCCESSFUL);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));

    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_surf, TRUE) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id1, stats1) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_surf, &id1, 1u, FALSE, 0x1122u) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_UNSUCCESSFUL);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));

    uint64_t id2 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 1u, 0u, 0u, bind_in2, &id2) == NT_STATUS_SUCCESS);
    CHECK(id2 == 2u);
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_UNSUCCESSFUL);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));

    // Mutating inactive id1 does not populate active id2.
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id1, stats2) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_UNSUCCESSFUL);

    // Populating active id2 without calling BufferUsage yields zeroed usage fields.
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id2, stats1) == NT_STATUS_SUCCESS);
    memset(out_guard, 0x99, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_SUCCESS);
    verify_stats_block(u_out, 0u, 0u, 0u, stats1, &ok);
    CHECK(ok);

    // UnBind(0) drops all bindings; fresh re-bind gets id3 == 3.
    CHECK(pNtUnBindCompositionSurface(h_surf, 0u) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_UNSUCCESSFUL);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));

    uint64_t id3 = 0u;
    CHECK(pNtBindCompositionSurface(h_surf, 0u, 0u, 0u, bind_in2, &id3) == NT_STATUS_SUCCESS);
    CHECK(id3 == 3u);

    // 5. Duplicated handle aliases share surface state and outlive closing the original.
    HANDLE h_dup_dcomp = NULL, h_dup_win32 = NULL;
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_surf, (int32_t)GetCurrentProcessId(), &h_dup_dcomp) == NT_STATUS_SUCCESS);
    CHECK(DuplicateHandle(
        GetCurrentProcess(), h_surf, GetCurrentProcess(), &h_dup_win32,
        0u, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(h_dup_dcomp != NULL && h_dup_win32 != NULL);

    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_dup_dcomp, FALSE) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id3, stats2) == NT_STATUS_UNSUCCESSFUL);
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_dup_win32, TRUE) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_dup_dcomp, &id3, 2u, (BOOL)9, 0xABCDEF01u) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceStatistics(h_surf, &id3, stats2) == NT_STATUS_SUCCESS);

    HANDLE aliases[3] = {h_surf, h_dup_dcomp, h_dup_win32};
    for (int i = 0; i < 3; ++i) {
        memset(out_guard, 0xBB, sizeof(out_guard));
        CHECK(pNtQueryCompositionSurfaceStatistics(aliases[i], u_out) == NT_STATUS_SUCCESS);
        verify_stats_block(u_out, 2u, 1u, 0xABCDEF01u, stats2, &ok);
        CHECK(ok);
        CHECK(out_guard[0] == 0xBBu && out_guard[CSM_STATS_OUT_SIZE + 1] == 0xBBu);
    }

    CHECK(CloseHandle(h_surf));
    CHECK(CloseHandle(h_dup_dcomp));
    memset(out_guard, 0xBC, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_surf, u_out) == NT_STATUS_INVALID_HANDLE);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_surf, FALSE) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtQueryCompositionSurfaceStatistics(h_dup_win32, u_out) == NT_STATUS_SUCCESS);
    verify_stats_block(u_out, 2u, 1u, 0xABCDEF01u, stats2, &ok);
    CHECK(ok);
    h_surf = NULL;
    h_dup_dcomp = NULL;

    // 6. Access rights (READ=1, WRITE=2, ALL=3), foreign/invalid handles, and fault precedence.
    HANDLE h_ro = NULL, h_wo = NULL, h_rw = NULL;
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_READ, &h_ro) == NT_STATUS_SUCCESS);
    CHECK(pDCompositionCreateSurfaceHandle(COMPOSITIONOBJECT_WRITE, NULL, &h_wo) == S_OK);
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_ALL_ACCESS, &h_rw) == NT_STATUS_SUCCESS);

    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_ro, TRUE) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_ro, &id3, 0u, FALSE, 0u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtSetCompositionSurfaceStatistics(h_ro, &id3, stats1) == NT_STATUS_ACCESS_DENIED);
    memset(out_guard, 0xD1, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_ro, u_out) == NT_STATUS_UNSUCCESSFUL);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));

    // Write-only surface allows all three setters (and Bind), but denies Query.
    uint64_t wo_id = 0u;
    CHECK(pNtBindCompositionSurface(h_wo, 0u, 0u, 0u, bind_in2, &wo_id) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_wo, TRUE) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_wo, &wo_id, 1u, TRUE, 0x55u) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceStatistics(h_wo, &wo_id, stats1) == NT_STATUS_SUCCESS);
    memset(out_guard, 0xD2, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_wo, u_out) == NT_STATUS_ACCESS_DENIED);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));

    // Unbound all-access surface with analog_exclusive == 0 rejects SetStatistics with UNSUCCESSFUL
    // before buffer lookup, and after enabling analog_exclusive treats missing binding as no-op.
    CHECK(pNtSetCompositionSurfaceStatistics(h_rw, &missing_id, stats1) == NT_STATUS_UNSUCCESSFUL);
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_rw, TRUE) == NT_STATUS_SUCCESS);
    CHECK(pNtSetCompositionSurfaceStatistics(h_rw, &missing_id, stats1) == NT_STATUS_SUCCESS);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(ev, TRUE) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtSetCompositionSurfaceBufferUsage(ev, &id3, 0u, FALSE, 0u) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtSetCompositionSurfaceStatistics(ev, &id3, stats1) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    memset(out_guard, 0xD3, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(ev, u_out) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));

    HANDLE bad_handles[4] = {
        NULL,
        GetCurrentProcess(),
        GetCurrentThread(),
        (HANDLE)(uintptr_t)0x77776660u
    };
    for (int i = 0; i < 4; ++i) {
        CHECK(pNtSetCompositionSurfaceAnalogExclusive(bad_handles[i], TRUE) == NT_STATUS_INVALID_HANDLE);
        CHECK(pNtSetCompositionSurfaceBufferUsage(bad_handles[i], &id3, 0u, FALSE, 0u) == NT_STATUS_INVALID_HANDLE);
        CHECK(pNtSetCompositionSurfaceStatistics(bad_handles[i], &id3, stats1) == NT_STATUS_INVALID_HANDLE);
        memset(out_guard, 0xD4, sizeof(out_guard));
        CHECK(pNtQueryCompositionSurfaceStatistics(bad_handles[i], u_out) == NT_STATUS_INVALID_HANDLE);
        CHECK(bytes_all_zero(u_out, CSM_STATS_OUT_SIZE));
    }

    // Guard-page straddle, RO/NULL precedence, and LastError preservation across all 4 syscalls.
    SetLastError(0x6600cafeu);
    CHECK(pNtSetCompositionSurfaceBufferUsage(
        h_dup_win32, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), 0u, FALSE, 0u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtSetCompositionSurfaceBufferUsage(
        h_dup_win32, &id3, 3u, FALSE, 0u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtSetCompositionSurfaceStatistics(
        h_dup_win32, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), stats1) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtSetCompositionSurfaceStatistics(
        h_dup_win32, &id3, guard_pair + PAGE_STRIDE - 16u) == NT_STATUS_ACCESS_VIOLATION);

    CHECK(pNtQueryCompositionSurfaceStatistics(h_dup_win32, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtQueryCompositionSurfaceStatistics(h_wo, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtQueryCompositionSurfaceStatistics(ev, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtQueryCompositionSurfaceStatistics(NULL, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtQueryCompositionSurfaceStatistics(h_dup_win32, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionSurfaceStatistics(NULL, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionSurfaceStatistics(ev, (void *)1) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionSurfaceStatistics(h_dup_win32, guard_pair + PAGE_STRIDE - 32u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == 0x6600cafeu);

    // 7. Closing the active compositor connection re-engages the DWM gate for all three
    //    setters while Query continues to return the live stats without a connection.
    CHECK(CloseHandle(h_conn));
    h_conn = NULL;

    SetLastError(0x6600beefu);
    CHECK(pNtSetCompositionSurfaceAnalogExclusive(h_dup_win32, FALSE) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtSetCompositionSurfaceBufferUsage(h_dup_win32, &id3, 0u, FALSE, 0u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtSetCompositionSurfaceStatistics(h_dup_win32, &id3, stats1) == NT_STATUS_ACCESS_DENIED);

    memset(out_guard, 0xE5, sizeof(out_guard));
    CHECK(pNtQueryCompositionSurfaceStatistics(h_dup_win32, u_out) == NT_STATUS_SUCCESS);
    verify_stats_block(u_out, 2u, 1u, 0xABCDEF01u, stats2, &ok);
    CHECK(ok);
    CHECK(out_guard[0] == 0xE5u && out_guard[CSM_STATS_OUT_SIZE + 1] == 0xE5u);

    // LastError must remain untouched across all success and error paths.
    CHECK(GetLastError() == 0x6600beefu);

    // Clean up handles, KMT objects, and virtual memory.
    CHECK(CloseHandle(ev));
    CHECK(CloseHandle(h_rw));
    CHECK(CloseHandle(h_wo));
    CHECK(CloseHandle(h_ro));
    CHECK(CloseHandle(h_dup_win32));
    CHECK(CloseHandle(h_res2));

    uint8_t dpkt[24];
    memset(dpkt, 0, sizeof(dpkt));
    memcpy(dpkt, &device, 4);
    memcpy(dpkt + 4, &res1, 4);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    memcpy(dpkt + 4, &res2, 4);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroyDevice(&device) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDICloseAdapter(&ad_info.handle) == NT_STATUS_SUCCESS);

    CHECK(VirtualFree(mem1, 0u, MEM_RELEASE));
    CHECK(VirtualFree(mem2, 0u, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));

    puts("PASS zero_surface660");
    return 0;
}
