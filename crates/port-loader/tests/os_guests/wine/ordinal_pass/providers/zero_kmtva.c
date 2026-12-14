// Win64 guest test for win32u D3DKMT GPU virtual address management, allocation
// property updates, heap transition flushes, commitment trimming, and virtual /
// hardware-queue command submissions.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);

#define INVALID_PARAM ((LONG)0xc000000d)
#define INVALID_HANDLE_ST ((LONG)0xc0000008)
#define ACCESS_DENIED_ST ((LONG)0xc0000022)
#define NOT_SUPPORTED ((LONG)0xc00000bb)
#define ALLOC_BUSY ((LONG)0xc01e0102)

#define PROT_WRITE     (1ULL << 0)
#define PROT_EXECUTE   (1ULL << 1)
#define PROT_ZERO      (1ULL << 2)
#define PROT_NO_ACCESS (1ULL << 3)
#define PROT_SYS_ONLY  (1ULL << 4)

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
    int Priority;
    UINT hPagingQueue;
    UINT hSyncObject;
    void *FenceValueCPUVirtualAddress;
    UINT PhysicalAdapterIndex;
} CreatePagingQueueDesc;

typedef struct {
    union {
        UINT hPagingQueue;
        UINT hAdapter;
    };
    UINT64 BaseAddress;
    UINT64 MinimumAddress;
    UINT64 MaximumAddress;
    UINT64 Size;
    union {
        UINT ReservationType;
        UINT Reserved0;
    };
    union {
        UINT64 DriverProtection;
        UINT64 Reserved1;
    };
    UINT64 VirtualAddress;
    union {
        UINT64 PagingFenceValue;
        UINT64 Reserved2;
    };
} ReserveGpuVaDesc;

typedef struct {
    UINT hPagingQueue;
    UINT64 BaseAddress;
    UINT64 MinimumAddress;
    UINT64 MaximumAddress;
    UINT hAllocation;
    UINT64 OffsetInPages;
    UINT64 SizeInPages;
    UINT64 Protection;
    UINT64 DriverProtection;
    UINT Reserved0;
    UINT64 Reserved1;
    UINT64 VirtualAddress;
    UINT64 PagingFenceValue;
} MapGpuVaDesc;

typedef struct {
    UINT hAdapter;
    UINT64 BaseAddress;
    UINT64 Size;
} FreeGpuVaDesc;

typedef struct {
    UINT OperationType;
    union {
        struct {
            UINT64 BaseAddress;
            UINT64 SizeInBytes;
            UINT hAllocation;
            UINT64 AllocationOffsetInBytes;
            UINT64 AllocationSizeInBytes;
        } Map;
        struct {
            UINT64 BaseAddress;
            UINT64 SizeInBytes;
            UINT hAllocation;
            UINT64 AllocationOffsetInBytes;
            UINT64 AllocationSizeInBytes;
            UINT64 Protection;
            UINT64 DriverProtection;
        } MapProtect;
        struct {
            UINT64 BaseAddress;
            UINT64 SizeInBytes;
            UINT64 Protection;
        } Unmap;
        struct {
            UINT64 SourceAddress;
            UINT64 SizeInBytes;
            UINT64 DestAddress;
        } Copy;
    };
} UpdateGpuVaOp;

typedef struct {
    UINT hDevice;
    UINT hContext;
    UINT hFenceObject;
    UINT NumOperations;
    UpdateGpuVaOp *Operations;
    UINT Reserved0;
    UINT64 Reserved1;
    UINT64 FenceValue;
    UINT Flags;
} UpdateGpuVaDesc;

typedef struct {
    UINT hPagingQueue;
    UINT hAllocation;
    UINT SupportedSegmentSet;
    UINT PreferredSegment;
    UINT Flags;
    UINT64 PagingFenceValue;
    UINT PropertyMaskValue;
} UpdateAllocPropertyDesc;

typedef struct {
    UINT hAdapter;
} FlushHeapTransitionsDesc;

typedef struct {
    ULONG cbSize;
    HANDLE hProcess;
    UINT Flags;
    UINT64 DecommitRequested;
    UINT64 NumBytesDecommitted;
} TrimProcessCommitmentDesc;

typedef struct {
    ULONG cbSize;
    HANDLE hProcess;
    UINT64 DecommitUniqueness;
    UINT64 DecommittableBytes;
} QueryProcessOfferInfoDesc;

typedef struct {
    UINT64 Commands;
    UINT CommandLength;
    UINT Flags;
    UINT64 PresentHistoryToken;
    UINT BroadcastContextCount;
    UINT BroadcastContext[64];
    void *pPrivateDriverData;
    UINT PrivateDriverDataSize;
    UINT NumPrimaries;
    UINT WrittenPrimaries[16];
    UINT NumHistoryBuffers;
    UINT *HistoryBufferArray;
} SubmitCommandDesc;

typedef struct {
    UINT hHwQueue;
    UINT64 HwQueueProgressFenceId;
    UINT64 CommandBuffer;
    UINT CommandLength;
    UINT PrivateDriverDataSize;
    void *pPrivateDriverData;
    UINT NumPrimaries;
    const UINT *WrittenPrimaries;
} SubmitCommandToHwQueueDesc;

typedef struct {
    UINT hDevice;
    UINT NodeOrdinal;
    UINT EngineAffinity;
    UINT Flags;
    UINT PrivateDriverDataSize;
    void *pPrivateDriverData;
    UINT hHwContext;
} CreateHwContextDesc;

typedef struct {
    UINT hHwContext;
    UINT Flags;
    UINT PrivateDriverDataSize;
    void *pPrivateDriverData;
    UINT hHwQueue;
    UINT hHwQueueProgressFence;
    void *HwQueueProgressFenceCPUVirtualAddress;
    UINT64 HwQueueProgressFenceGPUVirtualAddress;
} CreateHwQueueDesc;

typedef struct {
    UINT hHwQueue;
    UINT ObjectCount;
    const UINT *ObjectHandleArray;
    const UINT64 *FenceValueArray;
} SubmitWaitHwQueueDesc;

typedef struct {
    UINT device;
    UINT count;
    const UINT *handles;
    const UINT64 *values;
    UINT flags;
} SignalCpuDesc;

_Static_assert(sizeof(ReserveGpuVaDesc) == 72, "D3DDDI_RESERVEGPUVIRTUALADDRESS size");
_Static_assert(offsetof(ReserveGpuVaDesc, BaseAddress) == 8, "RESERVEGPUVA BaseAddress offset");
_Static_assert(offsetof(ReserveGpuVaDesc, Size) == 32, "RESERVEGPUVA Size offset");
_Static_assert(offsetof(ReserveGpuVaDesc, ReservationType) == 40, "RESERVEGPUVA ReservationType offset");
_Static_assert(offsetof(ReserveGpuVaDesc, DriverProtection) == 48, "RESERVEGPUVA DriverProtection offset");
_Static_assert(offsetof(ReserveGpuVaDesc, VirtualAddress) == 56, "RESERVEGPUVA VirtualAddress offset");
_Static_assert(offsetof(ReserveGpuVaDesc, PagingFenceValue) == 64, "RESERVEGPUVA PagingFenceValue offset");

_Static_assert(sizeof(MapGpuVaDesc) == 104, "D3DDDI_MAPGPUVIRTUALADDRESS size");
_Static_assert(offsetof(MapGpuVaDesc, hAllocation) == 32, "MAPGPUVA hAllocation offset");
_Static_assert(offsetof(MapGpuVaDesc, OffsetInPages) == 40, "MAPGPUVA OffsetInPages offset");
_Static_assert(offsetof(MapGpuVaDesc, Protection) == 56, "MAPGPUVA Protection offset");
_Static_assert(offsetof(MapGpuVaDesc, Reserved0) == 72, "MAPGPUVA Reserved0 offset");
_Static_assert(offsetof(MapGpuVaDesc, Reserved1) == 80, "MAPGPUVA Reserved1 offset");
_Static_assert(offsetof(MapGpuVaDesc, VirtualAddress) == 88, "MAPGPUVA VirtualAddress offset");
_Static_assert(offsetof(MapGpuVaDesc, PagingFenceValue) == 96, "MAPGPUVA PagingFenceValue offset");

_Static_assert(sizeof(FreeGpuVaDesc) == 24, "D3DKMT_FREEGPUVIRTUALADDRESS size");
_Static_assert(offsetof(FreeGpuVaDesc, BaseAddress) == 8, "FREEGPUVA BaseAddress offset");
_Static_assert(offsetof(FreeGpuVaDesc, Size) == 16, "FREEGPUVA Size offset");

_Static_assert(sizeof(UpdateGpuVaOp) == 64, "D3DDDI_UPDATEGPUVIRTUALADDRESS_OPERATION size");
_Static_assert(offsetof(UpdateGpuVaOp, Map.BaseAddress) == 8, "UPDATEOP Map.BaseAddress offset");
_Static_assert(offsetof(UpdateGpuVaOp, Map.hAllocation) == 24, "UPDATEOP Map.hAllocation offset");
_Static_assert(offsetof(UpdateGpuVaOp, Map.AllocationOffsetInBytes) == 32, "UPDATEOP Map.AllocOff offset");
_Static_assert(offsetof(UpdateGpuVaOp, MapProtect.Protection) == 48, "UPDATEOP MapProtect.Protection offset");
_Static_assert(offsetof(UpdateGpuVaOp, MapProtect.DriverProtection) == 56, "UPDATEOP MapProtect.DriverProt offset");
_Static_assert(offsetof(UpdateGpuVaOp, Unmap.Protection) == 24, "UPDATEOP Unmap.Protection offset");
_Static_assert(offsetof(UpdateGpuVaOp, Copy.SourceAddress) == 8, "UPDATEOP Copy.SourceAddress offset");
_Static_assert(offsetof(UpdateGpuVaOp, Copy.DestAddress) == 24, "UPDATEOP Copy.DestAddress offset");

_Static_assert(sizeof(UpdateGpuVaDesc) == 56, "D3DKMT_UPDATEGPUVIRTUALADDRESS size");
_Static_assert(offsetof(UpdateGpuVaDesc, Operations) == 16, "UPDATEGPUVA Operations offset");
_Static_assert(offsetof(UpdateGpuVaDesc, Reserved0) == 24, "UPDATEGPUVA Reserved0 offset");
_Static_assert(offsetof(UpdateGpuVaDesc, Reserved1) == 32, "UPDATEGPUVA Reserved1 offset");
_Static_assert(offsetof(UpdateGpuVaDesc, FenceValue) == 40, "UPDATEGPUVA FenceValue offset");
_Static_assert(offsetof(UpdateGpuVaDesc, Flags) == 48, "UPDATEGPUVA Flags offset");

_Static_assert(sizeof(UpdateAllocPropertyDesc) == 40, "D3DDDI_UPDATEALLOCPROPERTY size");
_Static_assert(offsetof(UpdateAllocPropertyDesc, Flags) == 16, "UPDATEALLOCPROP Flags offset");
_Static_assert(offsetof(UpdateAllocPropertyDesc, PagingFenceValue) == 24, "UPDATEALLOCPROP Fence offset");
_Static_assert(offsetof(UpdateAllocPropertyDesc, PropertyMaskValue) == 32, "UPDATEALLOCPROP Mask offset");

_Static_assert(sizeof(FlushHeapTransitionsDesc) == 4, "D3DKMT_FLUSHHEAPTRANSITIONS size");

_Static_assert(sizeof(TrimProcessCommitmentDesc) == 40, "D3DKMT_TRIMPROCESSCOMMITMENT size");
_Static_assert(offsetof(TrimProcessCommitmentDesc, hProcess) == 8, "TRIM hProcess offset");
_Static_assert(offsetof(TrimProcessCommitmentDesc, Flags) == 16, "TRIM Flags offset");
_Static_assert(offsetof(TrimProcessCommitmentDesc, DecommitRequested) == 24, "TRIM Requested offset");
_Static_assert(offsetof(TrimProcessCommitmentDesc, NumBytesDecommitted) == 32, "TRIM Decommitted offset");

_Static_assert(sizeof(SubmitCommandDesc) == 384, "D3DKMT_SUBMITCOMMAND size");
_Static_assert(offsetof(SubmitCommandDesc, BroadcastContextCount) == 24, "SUBMITCMD ctx count offset");
_Static_assert(offsetof(SubmitCommandDesc, BroadcastContext) == 28, "SUBMITCMD ctx array offset");
_Static_assert(offsetof(SubmitCommandDesc, pPrivateDriverData) == 288, "SUBMITCMD pdd offset");
_Static_assert(offsetof(SubmitCommandDesc, WrittenPrimaries) == 304, "SUBMITCMD primaries offset");
_Static_assert(offsetof(SubmitCommandDesc, HistoryBufferArray) == 376, "SUBMITCMD history offset");

_Static_assert(sizeof(SubmitCommandToHwQueueDesc) == 56, "D3DKMT_SUBMITCOMMANDTOHWQUEUE size");
_Static_assert(offsetof(SubmitCommandToHwQueueDesc, HwQueueProgressFenceId) == 8, "SUBMITCMDHQ fence offset");
_Static_assert(offsetof(SubmitCommandToHwQueueDesc, CommandBuffer) == 16, "SUBMITCMDHQ cmdbuf offset");
_Static_assert(offsetof(SubmitCommandToHwQueueDesc, pPrivateDriverData) == 32, "SUBMITCMDHQ pdd offset");
_Static_assert(offsetof(SubmitCommandToHwQueueDesc, WrittenPrimaries) == 48, "SUBMITCMDHQ primaries offset");

static int make_monitored_fence(KmtFn create_sync2, UINT device, UINT64 initial,
                                 UINT *out_handle, volatile UINT64 **out_cpu) {
    BYTE buf[96];
    memset(buf, 0, sizeof(buf));
    memcpy(buf + 0, &device, 4);
    UINT ty = 5;
    memcpy(buf + 8, &ty, 4);
    memcpy(buf + 16, &initial, 8);
    CHECK(create_sync2(buf) == 0);
    memcpy(out_handle, buf + 88, 4);
    void *cpu = NULL;
    memcpy(&cpu, buf + 24, 8);
    CHECK(*out_handle != 0 && cpu != NULL);
    *out_cpu = (volatile UINT64 *)cpu;
    CHECK(**out_cpu == initial);
    return 0;
}

static int make_existing_heap(KmtFn create_alloc2, UINT device, void *pages,
                               SIZE_T bytes, BOOL read_only,
                               UINT *out_res, UINT *out_alloc) {
    UINT64 standard[3] = {1, (UINT64)bytes, 0};
    BYTE info[96];
    memset(info, 0, sizeof(info));
    memcpy(info + 8, &pages, 8);
    BYTE desc[72];
    memset(desc, 0, sizeof(desc));
    memcpy(desc + 0, &device, 4);
    const void *std_ptr = standard;
    void *info_ptr = info;
    UINT one = 1;
    UINT flags = 0x10021u | (read_only ? 0x80u : 0u);
    memcpy(desc + 32, &std_ptr, 8);
    memcpy(desc + 44, &one, 4);
    memcpy(desc + 48, &info_ptr, 8);
    memcpy(desc + 56, &flags, 4);
    CHECK(create_alloc2(desc) == 0);
    memcpy(out_res, desc + 4, 4);
    memcpy(out_alloc, info + 0, 4);
    CHECK(*out_res != 0 && *out_alloc != 0);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);

    KmtFn reserve_va = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIReserveGpuVirtualAddress");
    KmtFn map_va = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIMapGpuVirtualAddress");
    KmtFn free_va = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIFreeGpuVirtualAddress");
    KmtFn update_va = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIUpdateGpuVirtualAddress");
    KmtFn update_prop = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIUpdateAllocationProperty");
    KmtFn flush_heap = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIFlushHeapTransitions");
    KmtFn trim_commit = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDITrimProcessCommitment");
    KmtFn submit_cmd = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISubmitCommand");
    KmtFn submit_cmd_hq = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISubmitCommandToHwQueue");

    KmtFn enum2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIEnumAdapters2");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICloseAdapter");
    KmtFn create_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateDevice");
    KmtFn destroy_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyDevice");
    KmtFn create_pq = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreatePagingQueue");
    KmtFn create_ctx = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateContext");
    KmtFn create_ctx_v = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateContextVirtual");
    KmtFn create_hw_ctx = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateHwContext");
    KmtFn create_hw_q = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateHwQueue");
    KmtFn submit_wait_hq = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue");
    KmtFn create_alloc2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateAllocation2");
    KmtFn destroy_alloc2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyAllocation2");
    KmtFn offer_allocs = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIOfferAllocations");
    KmtFn reclaim_allocs = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIReclaimAllocations");
    KmtFn query_offer = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIQueryProcessOfferInfo");
    KmtFn lock2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDILock2");
    KmtFn unlock2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIUnlock2");
    KmtFn create_sync2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateSynchronizationObject2");
    KmtFn signal_cpu = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISignalSynchronizationObjectFromCpu");

    CHECK(reserve_va && map_va && free_va && update_va);
    CHECK(update_prop && flush_heap && trim_commit && submit_cmd && submit_cmd_hq);
    CHECK(enum2 && close_adapter && create_device && destroy_device && create_pq);
    CHECK(create_ctx && create_ctx_v && create_hw_ctx && create_hw_q && submit_wait_hq);
    CHECK(create_alloc2 && destroy_alloc2 && offer_allocs && reclaim_allocs && query_offer);
    CHECK(lock2 && unlock2 && create_sync2 && signal_cpu);

    SetLastError(0x7373);

    // Null-pointer rejection on all 9 exports.
    CHECK(reserve_va(NULL) == INVALID_PARAM);
    CHECK(map_va(NULL) == INVALID_PARAM);
    CHECK(free_va(NULL) == INVALID_PARAM);
    CHECK(update_va(NULL) == INVALID_PARAM);
    CHECK(update_prop(NULL) == INVALID_PARAM);
    CHECK(flush_heap(NULL) == INVALID_PARAM);
    CHECK(trim_commit(NULL) == INVALID_PARAM);
    CHECK(submit_cmd(NULL) == INVALID_PARAM);
    CHECK(submit_cmd_hq(NULL) == INVALID_PARAM);

    AdapterInfo info = {0};
    EnumAdapters2Desc e2 = {1, &info};
    CHECK(enum2(&e2) == 0);
    if (e2.count == 1) {
        CHECK(info.handle != 0);

        CreateDeviceDesc d1 = {0}, d2 = {0};
        d1.adapter = info.handle;
        d2.adapter = info.handle;
        CHECK(create_device(&d1) == 0 && d1.device != 0);
        CHECK(create_device(&d2) == 0 && d2.device != 0);

        CreatePagingQueueDesc pq = {0};
        pq.hDevice = d1.device;
        CHECK(create_pq(&pq) == 0 && pq.hPagingQueue != 0 && pq.FenceValueCPUVirtualAddress != NULL);
        volatile UINT64 *pq_fence = (volatile UINT64 *)pq.FenceValueCPUVirtualAddress;

        void *pages = VirtualAlloc(NULL, 4 * 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        UINT res_rw = 0, alloc_rw = 0, res_ro = 0, alloc_ro = 0, res_other = 0, alloc_other = 0;
        CHECK(!make_existing_heap(create_alloc2, d1.device, pages, 4 * 4096, FALSE, &res_rw, &alloc_rw));
        CHECK(!make_existing_heap(create_alloc2, d1.device, pages, 2 * 4096, TRUE, &res_ro, &alloc_ro));
        CHECK(!make_existing_heap(create_alloc2, d2.device, pages, 4096, FALSE, &res_other, &alloc_other));

        // 1. ReserveGpuVirtualAddress (unaligned packet + negative + positive).
        BYTE res_raw[sizeof(ReserveGpuVaDesc) + 2];
        memset(res_raw, 0xab, sizeof(res_raw));
        ReserveGpuVaDesc rv = {0};
        rv.hAdapter = info.handle;
        rv.MinimumAddress = 0x00100000ULL;
        rv.MaximumAddress = 0x00400000ULL;
        rv.Size = 4096ULL; // invalid: not 64KB aligned
        rv.ReservationType = 1; // ZERO
        memcpy(res_raw + 1, &rv, sizeof(rv));
        CHECK(reserve_va(res_raw + 1) == INVALID_PARAM);
        rv.Size = 128 * 1024ULL;
        rv.ReservationType = 2; // NO_COMMIT reserved for system
        memcpy(res_raw + 1, &rv, sizeof(rv));
        CHECK(reserve_va(res_raw + 1) == INVALID_PARAM);
        rv.ReservationType = 1;
        memset(res_raw, 0xab, sizeof(res_raw));
        memcpy(res_raw + 1, &rv, sizeof(rv));
        res_raw[1 + 4] = 0x55;
        res_raw[1 + 44] = 0x66;
        CHECK(reserve_va(res_raw + 1) == 0);
        CHECK(res_raw[0] == 0xab && res_raw[sizeof(res_raw) - 1] == 0xab);
        CHECK(res_raw[1 + 4] == 0x55 && res_raw[1 + 44] == 0x66);
        memcpy(&rv, res_raw + 1, sizeof(rv));
        UINT64 va_src = rv.VirtualAddress;
        CHECK(va_src >= 0x00100000ULL && va_src + 128 * 1024ULL <= 0x00400000ULL);
        CHECK((va_src & 0xffffULL) == 0 && rv.PagingFenceValue == 0);

        // Overlapping explicit reservation fails.
        ReserveGpuVaDesc rv_dup = {0};
        rv_dup.hAdapter = info.handle;
        rv_dup.BaseAddress = va_src + 64 * 1024ULL;
        rv_dup.Size = 64 * 1024ULL;
        CHECK(reserve_va(&rv_dup) == INVALID_PARAM);

        // Second reservation for cross-reservation Copy tests (using hPagingQueue union).
        ReserveGpuVaDesc rv2 = {0};
        rv2.hPagingQueue = pq.hPagingQueue;
        rv2.Size = 64 * 1024ULL;
        rv2.ReservationType = 1;
        UINT64 pq_before = *pq_fence;
        CHECK(reserve_va(&rv2) == 0);
        UINT64 va_dst = rv2.VirtualAddress;
        CHECK(va_dst != 0 && va_dst != va_src && rv2.PagingFenceValue == pq_before + 1);
        CHECK(*pq_fence == pq_before + 1);

        // 2. MapGpuVirtualAddress (reserved subrange + DirectMap + negative checks).
        BYTE map_raw[sizeof(MapGpuVaDesc) + 2];
        memset(map_raw, 0xcd, sizeof(map_raw));
        MapGpuVaDesc mv = {0};
        mv.hPagingQueue = pq.hPagingQueue;
        mv.BaseAddress = va_src;
        mv.hAllocation = alloc_other; // wrong device
        mv.SizeInPages = 1;
        mv.Protection = PROT_WRITE;
        memcpy(map_raw + 1, &mv, sizeof(mv));
        CHECK(map_va(map_raw + 1) == INVALID_PARAM);

        mv.hAllocation = alloc_ro; // read-only rejects PROT_WRITE
        memcpy(map_raw + 1, &mv, sizeof(mv));
        CHECK(map_va(map_raw + 1) == ACCESS_DENIED_ST);

        mv.Protection = PROT_SYS_ONLY;
        memcpy(map_raw + 1, &mv, sizeof(mv));
        CHECK(map_va(map_raw + 1) == INVALID_PARAM);

        mv.Protection = 0; // read-only mapping of read-only allocation succeeds
        memcpy(map_raw + 1, &mv, sizeof(mv));
        CHECK(map_va(map_raw + 1) == 0);
        CHECK(map_raw[0] == 0xcd && map_raw[sizeof(map_raw) - 1] == 0xcd);
        memcpy(&mv, map_raw + 1, sizeof(mv));
        CHECK(mv.VirtualAddress == va_src && mv.PagingFenceValue == *pq_fence);

        // DirectMap auto-allocation for alloc_rw (2 pages from page 1).
        MapGpuVaDesc dmv = {0};
        dmv.hPagingQueue = pq.hPagingQueue;
        dmv.hAllocation = alloc_rw;
        dmv.OffsetInPages = 1;
        dmv.SizeInPages = 2;
        dmv.Protection = PROT_WRITE;
        dmv.DriverProtection = 0x42ULL;
        CHECK(map_va(&dmv) == 0 && dmv.VirtualAddress != 0 && (dmv.VirtualAddress & 0xfffULL) == 0);
        UINT64 direct_va = dmv.VirtualAddress;

        // Zero/NoAccess cannot target a DirectMap range.
        MapGpuVaDesc bad_zero = {0};
        bad_zero.hPagingQueue = pq.hPagingQueue;
        bad_zero.BaseAddress = direct_va;
        bad_zero.SizeInPages = 1;
        bad_zero.Protection = PROT_ZERO;
        CHECK(map_va(&bad_zero) == INVALID_PARAM);

        // 3. UpdateGpuVirtualAddress (Map tiling, Unmap, Copy, MapProtect, fence interlock).
        BYTE vctx_buf[40], lctx_buf[96];
        memset(vctx_buf, 0, sizeof(vctx_buf));
        memset(lctx_buf, 0, sizeof(lctx_buf));
        memcpy(vctx_buf, &d1.device, 4);
        memcpy(lctx_buf, &d1.device, 4);
        CHECK(create_ctx_v(vctx_buf) == 0);
        CHECK(create_ctx(lctx_buf) == 0);
        UINT vctx = 0, lctx = 0;
        memcpy(&vctx, vctx_buf + 32, 4);
        memcpy(&lctx, lctx_buf + 32, 4);
        CHECK(vctx != 0 && lctx != 0);

        UINT fence = 0;
        volatile UINT64 *fence_cpu = NULL;
        CHECK(!make_monitored_fence(create_sync2, d1.device, 5, &fence, &fence_cpu));

        UpdateGpuVaOp ops1[2];
        memset(ops1, 0, sizeof(ops1));
        ops1[0].OperationType = 0; // MAP (16KB tiled from 4KB)
        ops1[0].Map.BaseAddress = va_src;
        ops1[0].Map.SizeInBytes = 16 * 1024ULL;
        ops1[0].Map.hAllocation = alloc_rw;
        ops1[0].Map.AllocationOffsetInBytes = 4096ULL;
        ops1[0].Map.AllocationSizeInBytes = 4096ULL;
        ops1[1].OperationType = 1; // UNMAP middle 4KB -> ZERO
        ops1[1].Unmap.BaseAddress = va_src + 4096ULL;
        ops1[1].Unmap.SizeInBytes = 4096ULL;
        ops1[1].Unmap.Protection = PROT_ZERO;

        UpdateGpuVaDesc upd = {0};
        upd.hDevice = d1.device;
        upd.hContext = vctx;
        upd.hFenceObject = fence;
        upd.NumOperations = 2;
        upd.Operations = ops1;
        upd.FenceValue = 6;
        upd.Flags = 1; // DoNotWait
        CHECK(update_va(&upd) == 0 && *fence_cpu == 7);

        // Deferred batch (DoNotWait = 0, FenceValue = 10 > 7): Copy va_src -> va_dst + overlap Copy.
        UpdateGpuVaOp ops2[2];
        memset(ops2, 0, sizeof(ops2));
        ops2[0].OperationType = 2; // COPY
        ops2[0].Copy.SourceAddress = va_src;
        ops2[0].Copy.SizeInBytes = 16 * 1024ULL;
        ops2[0].Copy.DestAddress = va_dst;
        ops2[1].OperationType = 2; // overlapping COPY
        ops2[1].Copy.SourceAddress = va_dst;
        ops2[1].Copy.SizeInBytes = 8192ULL;
        ops2[1].Copy.DestAddress = va_dst + 4096ULL;

        upd.Operations = ops2;
        upd.FenceValue = 10;
        upd.Flags = 0; // must wait for fence >= 10
        CHECK(update_va(&upd) == INVALID_PARAM && *fence_cpu == 7);
        upd.NumOperations = 1; // one source reservation per batch
        CHECK(update_va(&upd) == 0 && *fence_cpu == 7);

        // Signal fence to 10 -> deferred batch runs and advances fence to 11.
        UINT64 v10 = 10;
        SignalCpuDesc sc = {d1.device, 1, &fence, &v10, 0};
        CHECK(signal_cpu(&sc) == 0 && *fence_cpu == 11);
        upd.Operations = &ops2[1];
        upd.FenceValue = 11;
        CHECK(update_va(&upd) == 0 && *fence_cpu == 12);

        // Negative: mixing two destination reservations in one batch fails.
        UpdateGpuVaOp bad_ops[2];
        memset(bad_ops, 0, sizeof(bad_ops));
        bad_ops[0].OperationType = 1;
        bad_ops[0].Unmap.BaseAddress = va_src;
        bad_ops[0].Unmap.SizeInBytes = 4096ULL;
        bad_ops[0].Unmap.Protection = PROT_NO_ACCESS;
        bad_ops[1].OperationType = 1;
        bad_ops[1].Unmap.BaseAddress = va_dst;
        bad_ops[1].Unmap.SizeInBytes = 4096ULL;
        bad_ops[1].Unmap.Protection = PROT_NO_ACCESS;
        upd.Operations = bad_ops;
        upd.NumOperations = 2;
        upd.FenceValue = 12;
        upd.Flags = 1;
        CHECK(update_va(&upd) == INVALID_PARAM && *fence_cpu == 12);

        // 4. SubmitCommand (virtual context vs legacy context + mapped vs unmapped VA).
        SubmitCommandDesc sub = {0};
        sub.BroadcastContextCount = 1;
        sub.BroadcastContext[0] = lctx; // legacy rejected
        CHECK(submit_cmd(&sub) == INVALID_PARAM);
        sub.BroadcastContext[0] = vctx;
        CHECK(submit_cmd(&sub) == 0); // empty succeeds
        sub.Commands = va_dst + 8192ULL; // ZERO page (unbacked)
        sub.CommandLength = 256;
        sub.Flags = 1; // NullRendering
        CHECK(submit_cmd(&sub) == INVALID_PARAM);
        sub.Commands = va_dst + 64ULL; // backed page (from Copy!)
        CHECK(submit_cmd(&sub) == 0);
        sub.Flags = 0; // non-null execution -> NOT_SUPPORTED
        CHECK(submit_cmd(&sub) == NOT_SUPPORTED);

        // 5. SubmitCommandToHwQueue (FIFO progress fence behind hw-queue wait).
        CreateHwContextDesc hc = {0};
        hc.hDevice = d1.device;
        CHECK(create_hw_ctx(&hc) == 0 && hc.hHwContext != 0);
        CreateHwQueueDesc hq = {0};
        hq.hHwContext = hc.hHwContext;
        CHECK(create_hw_q(&hq) == 0 && hq.hHwQueue != 0);
        volatile UINT64 *hq_pf = (volatile UINT64 *)hq.HwQueueProgressFenceCPUVirtualAddress;
        CHECK(hq_pf != NULL && *hq_pf == 0);

        UINT gate_f = 0;
        volatile UINT64 *gate_cpu = NULL;
        CHECK(!make_monitored_fence(create_sync2, d1.device, 0, &gate_f, &gate_cpu));
        UINT64 gate_target = 3;
        SubmitWaitHwQueueDesc swh = {hq.hHwQueue, 1, &gate_f, &gate_target};
        CHECK(submit_wait_hq(&swh) == 0);

        SubmitCommandToHwQueueDesc sh = {0};
        sh.hHwQueue = hq.hHwQueue;
        sh.HwQueueProgressFenceId = 5;
        sh.CommandBuffer = va_dst + 8192ULL; // unbacked
        sh.CommandLength = 64;
        CHECK(submit_cmd_hq(&sh) == INVALID_PARAM);
        sh.CommandBuffer = direct_va; // backed
        CHECK(submit_cmd_hq(&sh) == NOT_SUPPORTED);
        sh.CommandBuffer = 0;
        sh.CommandLength = 0;
        CHECK(submit_cmd_hq(&sh) == 0 && *hq_pf == 0);

        SignalCpuDesc sg = {d1.device, 1, &gate_f, &gate_target, 0};
        CHECK(signal_cpu(&sg) == 0 && *hq_pf == 5);
        sh.HwQueueProgressFenceId = 4; // regressing progress fence rejected
        CHECK(submit_cmd_hq(&sh) == INVALID_PARAM);

        // 6. UpdateAllocationProperty + FlushHeapTransitions + TrimProcessCommitment.
        BYTE uap_raw[sizeof(UpdateAllocPropertyDesc) + 2];
        memset(uap_raw, 0x5a, sizeof(uap_raw));
        UpdateAllocPropertyDesc uap = {0};
        uap.hPagingQueue = pq.hPagingQueue;
        uap.hAllocation = alloc_rw;
        uap.SupportedSegmentSet = 2; // invalid segment
        uap.PropertyMaskValue = 2;
        memcpy(uap_raw + 1, &uap, sizeof(uap));
        CHECK(update_prop(uap_raw + 1) == INVALID_PARAM);

        uap.SupportedSegmentSet = 1;
        uap.Flags = 1; // AccessedPhysically = 1 unsupported
        uap.PropertyMaskValue = 1;
        memcpy(uap_raw + 1, &uap, sizeof(uap));
        CHECK(update_prop(uap_raw + 1) == NOT_SUPPORTED);

        uap.PreferredSegment = 0x21; // seg 1, dir 1
        uap.Flags = 2; // Unmoveable = 1
        uap.PropertyMaskValue = 0x0e;
        UINT64 pf_before_uap = *pq_fence;
        memset(uap_raw, 0x5a, sizeof(uap_raw));
        memcpy(uap_raw + 1, &uap, sizeof(uap));
        CHECK(update_prop(uap_raw + 1) == 0);
        CHECK(uap_raw[0] == 0x5a && uap_raw[sizeof(uap_raw) - 1] == 0x5a);
        memcpy(&uap, uap_raw + 1, sizeof(uap));
        CHECK(uap.PagingFenceValue == pf_before_uap + 1 && *pq_fence == pf_before_uap + 1);
        // Repeating identical properties is a no-op (PagingFenceValue == 0).
        CHECK(update_prop(uap_raw + 1) == 0);
        memcpy(&uap, uap_raw + 1, sizeof(uap));
        CHECK(uap.PagingFenceValue == 0 && *pq_fence == pf_before_uap + 1);

        // Locked allocation rejects UpdateAllocationProperty with ALLOC_BUSY.
        BYTE lk2[24] = {0}, ulk2[8] = {0};
        memcpy(lk2 + 0, &d1.device, 4);
        memcpy(lk2 + 4, &alloc_rw, 4);
        memcpy(ulk2 + 0, &d1.device, 4);
        memcpy(ulk2 + 4, &alloc_rw, 4);
        CHECK(lock2(lk2) == 0);
        CHECK(update_prop(uap_raw + 1) == ALLOC_BUSY);
        CHECK(unlock2(ulk2) == 0);

        FlushHeapTransitionsDesc fht = {0xdeadbeefu};
        CHECK(flush_heap(&fht) == INVALID_PARAM);
        fht.hAdapter = info.handle;
        CHECK(flush_heap(&fht) == 0);

        // Offer -> QueryProcessOfferInfo -> TrimProcessCommitment -> Reclaim (DISCARDED).
        BYTE offer_buf[40] = {0};
        const UINT *ap = &alloc_rw;
        UINT one = 1, pri = 2;
        memcpy(offer_buf + 0, &d1.device, 4);
        memcpy(offer_buf + 16, &ap, 8);
        memcpy(offer_buf + 24, &one, 4);
        memcpy(offer_buf + 28, &pri, 4);
        CHECK(offer_allocs(offer_buf) == 0);

        QueryProcessOfferInfoDesc qoi = {sizeof(qoi), GetCurrentProcess(), 0, 0};
        CHECK(query_offer(&qoi) == 0 && qoi.DecommittableBytes >= 4 * 4096ULL);
        UINT64 u_before = qoi.DecommitUniqueness;
        UINT64 b_before = qoi.DecommittableBytes;

        TrimProcessCommitmentDesc trim = {32, GetCurrentProcess(), 0, 4096, 0};
        CHECK(trim_commit(&trim) == INVALID_PARAM);
        trim.cbSize = sizeof(trim);
        trim.hProcess = (HANDLE)(ULONG_PTR)0xdeadbeef;
        CHECK(trim_commit(&trim) == INVALID_HANDLE_ST);
        trim.hProcess = GetCurrentProcess();
        trim.Flags = 2; // OnlyRepurposed -> 0 decommitted
        CHECK(trim_commit(&trim) == 0 && trim.NumBytesDecommitted == 0);
        trim.Flags = 0;
        CHECK(trim_commit(&trim) == 0 && trim.NumBytesDecommitted >= 4 * 4096ULL);
        CHECK(query_offer(&qoi) == 0);
        CHECK(qoi.DecommitUniqueness != u_before);
        CHECK(qoi.DecommittableBytes == b_before - trim.NumBytesDecommitted);

        UINT discarded = 0;
        UINT *dp = &discarded;
        BYTE reclaim_buf[40] = {0};
        memcpy(reclaim_buf + 0, &d1.device, 4);
        memcpy(reclaim_buf + 16, &ap, 8);
        memcpy(reclaim_buf + 24, &dp, 8);
        memcpy(reclaim_buf + 32, &one, 4);
        CHECK(reclaim_allocs(reclaim_buf) == 0 && discarded == 1);

        // 7. Destroying alloc_rw auto-frees direct_va; FreeGpuVirtualAddress frees reservations.
        UINT destroy_rw[6] = {d1.device, res_rw, 0, 0, 0, 0};
        CHECK(destroy_alloc2(destroy_rw) == 0);
        FreeGpuVaDesc fv = {info.handle, direct_va, 2 * 4096ULL};
        CHECK(free_va(&fv) == INVALID_PARAM); // already auto-freed

        fv.BaseAddress = va_src;
        fv.Size = 128 * 1024ULL;
        CHECK(free_va(&fv) == 0);
        CHECK(free_va(&fv) == INVALID_PARAM);
        fv.BaseAddress = va_dst;
        fv.Size = 64 * 1024ULL;
        CHECK(free_va(&fv) == 0);

        UINT destroy_ro[6] = {d1.device, res_ro, 0, 0, 0, 0};
        UINT destroy_other[6] = {d2.device, res_other, 0, 0, 0, 0};
        CHECK(destroy_alloc2(destroy_ro) == 0);
        CHECK(destroy_alloc2(destroy_other) == 0);
        CHECK(VirtualFree(pages, 0, MEM_RELEASE));
        CHECK(destroy_device(&d2.device) == 0);
        CHECK(destroy_device(&d1.device) == 0);
        CHECK(close_adapter(&info.handle) == 0);
    }

    CHECK(GetLastError() == 0x7373);
    puts("PASS zero_kmtva");
    return 0;
}
