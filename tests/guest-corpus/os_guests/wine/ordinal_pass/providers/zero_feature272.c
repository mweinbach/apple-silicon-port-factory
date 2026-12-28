// Win64 guest test for win32u WDDM 3.2 feature query syscall:
//   - NtDxgkIsFeatureEnabled (D3DKMT_ISFEATUREENABLED / DXGK_ISFEATUREENABLED_RESULT)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);

#define STATUS_OK      ((LONG)0x00000000)
#define INVALID_PARAM  ((LONG)0xc000000d)
#define ACCESS_DENIED  ((LONG)0xc0000022)
#define NOT_SUPPORTED  ((LONG)0xc00000bb)

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var != NULL)

// Verified Microsoft WDK 10.0.26100.6584 / 10.0.28000.3231 shared/d3dukmdt.h constants.
#define DXGK_CAT_DRIVER 0u
#define DXGK_CAT_OS     1u
#define DXGK_FID(cat, sub) (((UINT32)(cat) << 28) | (UINT32)(sub))

#define FID_HWSCH                            DXGK_FID(DXGK_CAT_DRIVER, 0)
#define FID_HWFLIPQUEUE                      DXGK_FID(DXGK_CAT_DRIVER, 1)
#define FID_LDA_GPUPV                        DXGK_FID(DXGK_CAT_DRIVER, 2)
#define FID_KMD_SIGNAL_CPU_EVENT             DXGK_FID(DXGK_CAT_DRIVER, 3)
#define FID_USER_MODE_SUBMISSION             DXGK_FID(DXGK_CAT_DRIVER, 4)
#define FID_SHARE_BACKING_STORE_WITH_KMD     DXGK_FID(DXGK_CAT_DRIVER, 5)
#define FID_SAMPLE                           DXGK_FID(DXGK_CAT_DRIVER, 31)
#define FID_PAGE_BASED_MEMORY_MANAGER        DXGK_FID(DXGK_CAT_DRIVER, 32)
#define FID_KERNEL_MODE_TESTING              DXGK_FID(DXGK_CAT_DRIVER, 33)
#define FID_64K_PT_DEMOTION_FIX              DXGK_FID(DXGK_CAT_DRIVER, 34)
#define FID_GPUPV_PRESENT_HWQUEUE            DXGK_FID(DXGK_CAT_DRIVER, 35)
#define FID_GPUVAIOMMU                       DXGK_FID(DXGK_CAT_DRIVER, 36)
#define FID_NATIVE_FENCE                     DXGK_FID(DXGK_CAT_DRIVER, 37)

#define FID_QUERYSTATISTICS_EXTENSIONS       DXGK_FID(DXGK_CAT_OS, 0)
#define FID_RESERVE_GPUVA_ZERO_BASE_ADDRESS  DXGK_FID(DXGK_CAT_OS, 1)
#define FID_PER_PTE_PAGE_SIZE                DXGK_FID(DXGK_CAT_OS, 2)
#define FID_FENCE_SIGNAL_FROM_SWS_NODE       DXGK_FID(DXGK_CAT_OS, 3)
#define FID_SUPPRESSVSYNC_INTERRUPTS         DXGK_FID(DXGK_CAT_OS, 4)
#define FID_FEATURE_INTERFACE_EXTENSIONS     DXGK_FID(DXGK_CAT_OS, 5)
#define FID_READONLY_EXISTINGSYSMEM          DXGK_FID(DXGK_CAT_OS, 6)
#define FID_OPPORTUNISTIC_64KB_PAGES         DXGK_FID(DXGK_CAT_OS, 7)
#define FID_IOMMU_ATS_SUPPORT                DXGK_FID(DXGK_CAT_OS, 8)
#define FID_EXCLUSIVE_ENGINE_ACCESS          DXGK_FID(DXGK_CAT_OS, 9)
#define FID_INTELLIGENT_CARVEOUT_OS          DXGK_FID(DXGK_CAT_OS, 11)

#define RES_ENABLED                  ((UINT16)(1u << 0))
#define RES_KNOWN_FEATURE            ((UINT16)(1u << 1))
#define RES_SUPPORTED_BY_DRIVER      ((UINT16)(1u << 2))
#define RES_SUPPORTED_ON_CONFIG      ((UINT16)(1u << 3))

typedef struct {
    UINT16 Version;
    union {
        struct {
            UINT16 Enabled                  : 1;
            UINT16 KnownFeature             : 1;
            UINT16 SupportedByDriver        : 1;
            UINT16 SupportedOnCurrentConfig : 1;
            UINT16 Reserved                 : 12;
        };
        UINT16 Value;
    };
} IsFeatureEnabledResult;

typedef struct {
    UINT32 hAdapter;
    UINT32 FeatureId;
    IsFeatureEnabledResult Result;
} IsFeatureEnabledDesc;

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT count;
    AdapterInfo *items;
} EnumAdapters2Desc;

typedef struct {
    union {
        UINT adapter;
        void *pointer;
    };
    UINT flags;
    UINT device;
    void *commands;
    UINT size;
    void *allocations;
    UINT count;
    void *patches;
    UINT entries;
} CreateDeviceDesc;

typedef struct {
    UINT hDevice;
    UINT NodeOrdinal;
    UINT EngineAffinity;
    UINT Flags;
    UINT PrivateDriverDataSize;
    UINT Pad0;
    void *pPrivateDriverData;
    UINT hHwContext;
    UINT Pad1;
} CreateHwContextDesc;

typedef struct {
    UINT hHwContext;
    UINT Flags;
    UINT PrivateDriverDataSize;
    UINT Pad0;
    void *pPrivateDriverData;
    UINT hHwQueue;
    UINT hHwQueueProgressFence;
    void *HwQueueProgressFenceCPUVirtualAddress;
    UINT64 HwQueueProgressFenceGPUVirtualAddress;
} CreateHwQueueDesc;

typedef struct {
    UINT hDevice;
    INT Priority;
    UINT hPagingQueue;
    UINT hSyncObject;
    void *FenceValueCPUVirtualAddress;
    UINT PhysicalAdapterIndex;
    UINT Pad0;
} CreatePagingQueueDesc;

typedef struct {
    UINT hAdapterOrPagingQueue;
    UINT Pad0;
    UINT64 BaseAddress;
    UINT64 MinimumAddress;
    UINT64 MaximumAddress;
    UINT64 Size;
    UINT ReservationType;
    UINT Pad1;
    UINT64 DriverProtection;
    UINT64 VirtualAddress;
    UINT64 PagingFenceValue;
} ReserveGpuVaDesc;

typedef struct {
    UINT hPagingQueue;
    UINT Pad0;
    UINT64 BaseAddress;
    UINT64 MinimumAddress;
    UINT64 MaximumAddress;
    UINT hAllocation;
    UINT Pad1;
    UINT64 OffsetInPages;
    UINT64 SizeInPages;
    UINT64 Protection;
    UINT64 DriverProtection;
    UINT Reserved0;
    UINT Pad2;
    UINT64 Reserved1;
    UINT64 VirtualAddress;
    UINT64 PagingFenceValue;
} MapGpuVaDesc;

typedef struct {
    UINT hAdapter;
    UINT Pad0;
    UINT64 BaseAddress;
    UINT64 Size;
} FreeGpuVaDesc;

typedef struct {
    UINT Type;
    UINT Pad0;
    SIZE_T Size;
    UINT Flags;
    UINT Pad1;
} StandardAllocDesc;

typedef struct {
    UINT hAllocation;
    UINT Pad0;
    void *pSystemMem;
    void *pPrivateDriverData;
    UINT VidPnSourceId;
    UINT PrivateDriverDataSize;
    UINT Flags;
    UINT Pad1;
} AllocInfoDesc;

typedef struct {
    UINT hDevice;
    UINT hResource;
    UINT hGlobalShare;
    UINT Pad0;
    const void *pPrivateRuntimeData;
    UINT PrivateRuntimeDataSize;
    UINT Pad1;
    const StandardAllocDesc *pStandardAllocation;
    UINT PrivateDriverDataSize;
    UINT NumAllocations;
    AllocInfoDesc *pAllocationInfo;
    UINT Flags;
    UINT Pad2;
    HANDLE hPrivateRuntimeResourceHandle;
} CreateAllocationDesc;

_Static_assert(sizeof(IsFeatureEnabledResult) == 4, "DXGK_ISFEATUREENABLED_RESULT size");
_Static_assert(offsetof(IsFeatureEnabledResult, Version) == 0, "Version offset");
_Static_assert(offsetof(IsFeatureEnabledResult, Value) == 2, "Value offset");
_Static_assert(sizeof(IsFeatureEnabledDesc) == 12, "D3DKMT_ISFEATUREENABLED size");
_Static_assert(offsetof(IsFeatureEnabledDesc, hAdapter) == 0, "hAdapter offset");
_Static_assert(offsetof(IsFeatureEnabledDesc, FeatureId) == 4, "FeatureId offset");
_Static_assert(offsetof(IsFeatureEnabledDesc, Result) == 8, "Result offset");
_Static_assert(sizeof(CreatePagingQueueDesc) == 32, "D3DKMT_CREATEPAGINGQUEUE size");
_Static_assert(sizeof(ReserveGpuVaDesc) == 72, "D3DDDI_RESERVEGPUVIRTUALADDRESS size");
_Static_assert(sizeof(MapGpuVaDesc) == 104, "D3DDDI_MAPGPUVIRTUALADDRESS size");
_Static_assert(sizeof(FreeGpuVaDesc) == 24, "D3DKMT_FREEGPUVIRTUALADDRESS size");
_Static_assert(sizeof(StandardAllocDesc) == 24, "D3DKMT_CREATESTANDARDALLOCATION size");
_Static_assert(sizeof(AllocInfoDesc) == 40, "D3DDDI_ALLOCATIONINFO size");
_Static_assert(sizeof(CreateAllocationDesc) == 72, "D3DKMT_CREATEALLOCATION size");

static LONG query_unaligned(KmtFn fn, UINT32 h_adapter, UINT32 feature_id, IsFeatureEnabledResult *out) {
    BYTE raw[sizeof(IsFeatureEnabledDesc) + 2];
    memset(raw, 0x5a, sizeof(raw));
    IsFeatureEnabledDesc desc;
    desc.hAdapter = h_adapter;
    desc.FeatureId = feature_id;
    desc.Result.Version = 0xbeefu;
    desc.Result.Value = 0xcafeu;
    memcpy(raw + 1, &desc, sizeof(desc));

    LONG st = fn(raw + 1);
    IsFeatureEnabledDesc after;
    memcpy(&after, raw + 1, sizeof(after));
    if (raw[0] != 0x5a || raw[sizeof(raw) - 1] != 0x5a) {
        return -1;
    }
    if (after.hAdapter != h_adapter || after.FeatureId != feature_id) {
        return -2;
    }
    *out = after.Result;
    return st;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);
    CHECK(is_port_builtin(win32u));

    GET(win32u, KmtFn, is_feature_enabled, NtDxgkIsFeatureEnabled);
    GET(win32u, KmtFn, enum2, NtGdiDdDDIEnumAdapters2);
    GET(win32u, KmtFn, close_adapter, NtGdiDdDDICloseAdapter);
    GET(win32u, KmtFn, create_device, NtGdiDdDDICreateDevice);
    GET(win32u, KmtFn, destroy_device, NtGdiDdDDIDestroyDevice);
    GET(win32u, KmtFn, create_hw_ctx, NtGdiDdDDICreateHwContext);
    GET(win32u, KmtFn, destroy_hw_ctx, NtGdiDdDDIDestroyHwContext);
    GET(win32u, KmtFn, create_hw_q, NtGdiDdDDICreateHwQueue);
    GET(win32u, KmtFn, destroy_hw_q, NtGdiDdDDIDestroyHwQueue);
    GET(win32u, KmtFn, create_pq, NtGdiDdDDICreatePagingQueue);
    GET(win32u, KmtFn, destroy_pq, NtGdiDdDDIDestroyPagingQueue);
    GET(win32u, KmtFn, create_alloc, NtGdiDdDDICreateAllocation);
    GET(win32u, KmtFn, reserve_va, NtGdiDdDDIReserveGpuVirtualAddress);
    GET(win32u, KmtFn, map_va, NtGdiDdDDIMapGpuVirtualAddress);
    GET(win32u, KmtFn, free_va, NtGdiDdDDIFreeGpuVirtualAddress);
    GET(win32u, KmtFn, query_stats, NtGdiDdDDIQueryStatistics);

    // 1. Null, unmapped, guard-page straddle, and read-only packet checks.
    SetLastError(0x7272u);
    CHECK(is_feature_enabled(NULL) == INVALID_PARAM);
    CHECK(is_feature_enabled((void *)(uintptr_t)0x1000u) == INVALID_PARAM);
    CHECK(GetLastError() == 0x7272u);

    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old_prot) != 0);
    CHECK(is_feature_enabled(pages + 0x4000 - 4) == INVALID_PARAM);
    CHECK(is_feature_enabled(pages + 0x4000 - 8) == INVALID_PARAM);

    IsFeatureEnabledDesc *ro_desc = (IsFeatureEnabledDesc *)pages;
    ro_desc->hAdapter = 0;
    ro_desc->FeatureId = FID_GPUVAIOMMU;
    ro_desc->Result.Version = 0x1111u;
    ro_desc->Result.Value = 0x2222u;
    CHECK(VirtualProtect(pages, 0x4000, PAGE_READONLY, &old_prot) != 0);
    CHECK(is_feature_enabled(ro_desc) == INVALID_PARAM);
    CHECK(ro_desc->Result.Version == 0x1111u && ro_desc->Result.Value == 0x2222u);
    CHECK(GetLastError() == 0x7272u);

    // 2. Bogus adapter handle fails across all categories without modifying Result.
    IsFeatureEnabledResult res;
    const UINT32 probe_ids[] = {
        FID_HWSCH,
        FID_PAGE_BASED_MEMORY_MANAGER,
        FID_64K_PT_DEMOTION_FIX,
        FID_GPUVAIOMMU,
        FID_READONLY_EXISTINGSYSMEM,
        0x00000999u,
    };
    for (size_t i = 0; i < sizeof(probe_ids) / sizeof(probe_ids[0]); ++i) {
        CHECK(query_unaligned(is_feature_enabled, 0x12345678u, probe_ids[i], &res) == INVALID_PARAM);
        CHECK(res.Version == 0xbeefu && res.Value == 0xcafeu);
    }

    // 3. Per-adapter driver features reject hAdapter == 0.
    const UINT32 adapter_only_ids[] = {
        FID_HWSCH,
        FID_HWFLIPQUEUE,
        FID_USER_MODE_SUBMISSION,
        FID_PAGE_BASED_MEMORY_MANAGER,
        FID_KERNEL_MODE_TESTING,
        FID_NATIVE_FENCE,
    };
    for (size_t i = 0; i < sizeof(adapter_only_ids) / sizeof(adapter_only_ids[0]); ++i) {
        CHECK(query_unaligned(is_feature_enabled, 0, adapter_only_ids[i], &res) == INVALID_PARAM);
        CHECK(res.Version == 0xbeefu && res.Value == 0xcafeu);
    }

    // 4. Global & OS-level queries with hAdapter == 0.
    CHECK(query_unaligned(is_feature_enabled, 0, FID_GPUVAIOMMU, &res) == STATUS_OK);
    CHECK(res.Version == 0 && res.Value == RES_KNOWN_FEATURE);
    CHECK(res.KnownFeature == 1 && res.Enabled == 0 && res.SupportedByDriver == 0 && res.SupportedOnCurrentConfig == 0);

    const UINT16 expected_os_enabled = (UINT16)(RES_ENABLED | RES_KNOWN_FEATURE | RES_SUPPORTED_ON_CONFIG);
    CHECK(query_unaligned(is_feature_enabled, 0, FID_64K_PT_DEMOTION_FIX, &res) == STATUS_OK);
    CHECK(res.Version == 1 && res.Value == expected_os_enabled);
    CHECK(res.Enabled == 1 && res.KnownFeature == 1 && res.SupportedByDriver == 0 && res.SupportedOnCurrentConfig == 1);

    CHECK(query_unaligned(is_feature_enabled, 0, FID_READONLY_EXISTINGSYSMEM, &res) == STATUS_OK);
    CHECK(res.Version == 1 && res.Value == expected_os_enabled);

    const UINT32 disabled_os_ids[] = {
        FID_GPUPV_PRESENT_HWQUEUE,
        FID_QUERYSTATISTICS_EXTENSIONS,
        FID_RESERVE_GPUVA_ZERO_BASE_ADDRESS,
        FID_PER_PTE_PAGE_SIZE,
        FID_FENCE_SIGNAL_FROM_SWS_NODE,
        FID_SUPPRESSVSYNC_INTERRUPTS,
        FID_FEATURE_INTERFACE_EXTENSIONS,
        FID_OPPORTUNISTIC_64KB_PAGES,
        FID_IOMMU_ATS_SUPPORT,
        FID_EXCLUSIVE_ENGINE_ACCESS,
        FID_INTELLIGENT_CARVEOUT_OS,
    };
    for (size_t i = 0; i < sizeof(disabled_os_ids) / sizeof(disabled_os_ids[0]); ++i) {
        CHECK(query_unaligned(is_feature_enabled, 0, disabled_os_ids[i], &res) == STATUS_OK);
        CHECK(res.Version == 0 && res.Value == RES_KNOWN_FEATURE);
    }

    // 5. Unknown feature IDs report KnownFeature == 0, Enabled == 0, Version == 0.
    const UINT32 unknown_ids[] = { 6u, 30u, 44u, 50u, 0x1000000au, 0x100000ffu, 0x20000000u, 0xffffffffu };
    for (size_t i = 0; i < sizeof(unknown_ids) / sizeof(unknown_ids[0]); ++i) {
        CHECK(query_unaligned(is_feature_enabled, 0, unknown_ids[i], &res) == STATUS_OK);
        CHECK(res.Version == 0 && res.Value == 0);
    }
    CHECK(GetLastError() == 0x7272u);

    // 6. Live adapter queries + cross-checks against real runtime consumers.
    AdapterInfo adapter_info;
    memset(&adapter_info, 0, sizeof(adapter_info));
    EnumAdapters2Desc e2 = { 1, &adapter_info };
    CHECK(enum2(&e2) == STATUS_OK);
    if (e2.count == 1) {
        UINT32 h_adapter = adapter_info.handle;
        CHECK(h_adapter != 0);

        // Global-only GPUVAIOMMU rejects non-zero hAdapter.
        CHECK(query_unaligned(is_feature_enabled, h_adapter, FID_GPUVAIOMMU, &res) == INVALID_PARAM);
        CHECK(res.Version == 0xbeefu && res.Value == 0xcafeu);

        // Disabled known driver features.
        const UINT32 disabled_drv_ids[] = {
            FID_HWSCH,
            FID_PAGE_BASED_MEMORY_MANAGER,
            FID_HWFLIPQUEUE,
            FID_LDA_GPUPV,
            FID_KMD_SIGNAL_CPU_EVENT,
            FID_USER_MODE_SUBMISSION,
            FID_SHARE_BACKING_STORE_WITH_KMD,
            FID_SAMPLE,
            FID_KERNEL_MODE_TESTING,
            FID_NATIVE_FENCE,
        };
        for (size_t i = 0; i < sizeof(disabled_drv_ids) / sizeof(disabled_drv_ids[0]); ++i) {
            CHECK(query_unaligned(is_feature_enabled, h_adapter, disabled_drv_ids[i], &res) == STATUS_OK);
            CHECK(res.Version == 0 && res.Value == RES_KNOWN_FEATURE);
        }

        // OS features & unknown IDs with live adapter handle.
        CHECK(query_unaligned(is_feature_enabled, h_adapter, FID_64K_PT_DEMOTION_FIX, &res) == STATUS_OK);
        CHECK(res.Version == 1 && res.Value == expected_os_enabled);
        CHECK(query_unaligned(is_feature_enabled, h_adapter, FID_READONLY_EXISTINGSYSMEM, &res) == STATUS_OK);
        CHECK(res.Version == 1 && res.Value == expected_os_enabled);
        CHECK(query_unaligned(is_feature_enabled, h_adapter, FID_QUERYSTATISTICS_EXTENSIONS, &res) == STATUS_OK);
        CHECK(res.Version == 0 && res.Value == RES_KNOWN_FEATURE);
        CHECK(query_unaligned(is_feature_enabled, h_adapter, FID_RESERVE_GPUVA_ZERO_BASE_ADDRESS, &res) == STATUS_OK);
        CHECK(res.Version == 0 && res.Value == RES_KNOWN_FEATURE);
        CHECK(query_unaligned(is_feature_enabled, h_adapter, 0x100000ffu, &res) == STATUS_OK);
        CHECK(res.Version == 0 && res.Value == 0);

        // CPU-backed queues remain usable without hardware scheduling.
        // UMS/NativeFence/KernelModeTesting disabled <-> corresponding flags return NOT_SUPPORTED.
        CreateDeviceDesc dev;
        memset(&dev, 0, sizeof(dev));
        dev.adapter = h_adapter;
        CHECK(create_device(&dev) == STATUS_OK && dev.device != 0);

        CreateHwContextDesc hc;
        memset(&hc, 0, sizeof(hc));
        hc.hDevice = dev.device;
        CHECK(create_hw_ctx(&hc) == STATUS_OK && hc.hHwContext != 0);

        CreateHwQueueDesc hq;
        memset(&hq, 0, sizeof(hq));
        hq.hHwContext = hc.hHwContext;
        CHECK(create_hw_q(&hq) == STATUS_OK && hq.hHwQueue != 0);
        CHECK(destroy_hw_q(&hq.hHwQueue) == STATUS_OK);

        const UINT bad_hq_flags[] = { 1u << 4, 1u << 5, 1u << 6 };
        for (size_t i = 0; i < sizeof(bad_hq_flags) / sizeof(bad_hq_flags[0]); ++i) {
            memset(&hq, 0, sizeof(hq));
            hq.hHwContext = hc.hHwContext;
            hq.Flags = bad_hq_flags[i];
            CHECK(create_hw_q(&hq) == NOT_SUPPORTED);
        }
        CHECK(destroy_hw_ctx(&hc.hHwContext) == STATUS_OK);

        // Consumer check B: PAGE_BASED_MEMORY_MANAGER + 64K_PT_DEMOTION_FIX + READONLY_EXISTINGSYSMEM
        // enabled, RESERVE_GPUVA_ZERO_BASE_ADDRESS disabled.
        CreatePagingQueueDesc pq;
        memset(&pq, 0, sizeof(pq));
        pq.hDevice = dev.device;
        CHECK(create_pq(&pq) == STATUS_OK && pq.hPagingQueue != 0);

        ReserveGpuVaDesc rva;
        memset(&rva, 0, sizeof(rva));
        rva.hAdapterOrPagingQueue = pq.hPagingQueue;
        rva.Size = 0x10000ULL;
        rva.DriverProtection = 0x1234ULL;
        CHECK(reserve_va(&rva) == STATUS_OK);
        CHECK(rva.VirtualAddress >= 0x10000ULL);

        BYTE *ro_mem = (BYTE *)VirtualAlloc(NULL, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_mem != NULL);
        ro_mem[0] = 0x42;
        CHECK(VirtualProtect(ro_mem, 0x10000, PAGE_READONLY, &old_prot) != 0);

        StandardAllocDesc std_alloc;
        memset(&std_alloc, 0, sizeof(std_alloc));
        std_alloc.Type = 1; // D3DKMT_STANDARDALLOCATIONTYPE_EXISTINGHEAP
        std_alloc.Size = 0x10000;

        AllocInfoDesc alloc_info;
        memset(&alloc_info, 0, sizeof(alloc_info));
        alloc_info.pSystemMem = ro_mem;

        CreateAllocationDesc ca;
        memset(&ca, 0, sizeof(ca));
        ca.hDevice = dev.device;
        ca.pStandardAllocation = &std_alloc;
        ca.NumAllocations = 1;
        ca.pAllocationInfo = &alloc_info;
        ca.Flags = 0x000100a1u; // STANDARD | READ_ONLY | EXISTING_SYS_MEM | CREATE_RESOURCE
        CHECK(create_alloc(&ca) == STATUS_OK && alloc_info.hAllocation != 0);

        MapGpuVaDesc mva;
        memset(&mva, 0, sizeof(mva));
        mva.hPagingQueue = pq.hPagingQueue;
        mva.BaseAddress = rva.VirtualAddress;
        mva.hAllocation = alloc_info.hAllocation;
        mva.SizeInPages = 16;
        mva.Protection = 1; // PROT_WRITE -> rejected on read-only allocation
        CHECK(map_va(&mva) == ACCESS_DENIED);

        // Read-only 64 KB map + partial 4 KB subrange demotion inside the 64 KB reservation.
        mva.Protection = 0;
        mva.DriverProtection = 0x5678ULL;
        CHECK(map_va(&mva) == STATUS_OK);
        mva.BaseAddress = rva.VirtualAddress + 0x2000ULL;
        mva.OffsetInPages = 2;
        mva.SizeInPages = 1;
        mva.DriverProtection = 0x9abcULL;
        CHECK(map_va(&mva) == STATUS_OK);

        FreeGpuVaDesc fva;
        memset(&fva, 0, sizeof(fva));
        fva.hAdapter = h_adapter;
        fva.BaseAddress = rva.VirtualAddress;
        fva.Size = 0x10000ULL;
        CHECK(free_va(&fva) == STATUS_OK);

        CHECK(destroy_pq(&pq.hPagingQueue) == STATUS_OK);
        CHECK(destroy_device(&dev.device) == STATUS_OK);
        CHECK(VirtualFree(ro_mem, 0, MEM_RELEASE) != 0);

        // Consumer check C: QUERYSTATISTICS_EXTENSIONS disabled <-> extended query returns NOT_SUPPORTED.
        BYTE stats[0x328];
        memset(stats, 0, sizeof(stats));
        UINT32 stats_type = 9u;
        memcpy(stats + 0, &stats_type, 4);
        memcpy(stats + 4, &adapter_info.luid, 8);
        CHECK(query_stats(stats) == NOT_SUPPORTED);

        // Teardown: closing the adapter rejects further queries on the stale handle.
        CHECK(close_adapter(&h_adapter) == STATUS_OK);
        CHECK(query_unaligned(is_feature_enabled, h_adapter, FID_HWSCH, &res) == INVALID_PARAM);
        CHECK(res.Version == 0xbeefu && res.Value == 0xcafeu);
        CHECK(query_unaligned(is_feature_enabled, h_adapter, FID_READONLY_EXISTINGSYSMEM, &res) == INVALID_PARAM);
        CHECK(res.Version == 0xbeefu && res.Value == 0xcafeu);
        CHECK(query_unaligned(is_feature_enabled, h_adapter, 0x100000ffu, &res) == INVALID_PARAM);
        CHECK(res.Version == 0xbeefu && res.Value == 0xcafeu);
        CHECK(GetLastError() == 0x7272u);
    }

    CHECK(VirtualFree(pages, 0, MEM_RELEASE) != 0);
    puts("PASS zero_feature272");
    return 0;
}
