// Win64 guest test for win32u D3DKMT hardware contexts/queues + sync submission,
// process offer info, cache invalidation, and shared primary lock notifications.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);

#define INVALID_PARAM ((LONG)0xc000000d)
#define INVALID_HANDLE_ST ((LONG)0xc0000008)
#define NOT_SUPPORTED ((LONG)0xc00000bb)
#define ALLOC_BUSY ((LONG)0xc01e0102)
#define INVALID_SOURCE ((LONG)0xc01e0304)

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
    UINT Flags;
    ULONG BroadcastHwQueueCount;
    const UINT *BroadcastHwQueueArray;
    UINT ObjectCount;
    const UINT *ObjectHandleArray;
    const UINT64 *FenceValueArray;
} SubmitSignalHwQueueDesc;

typedef struct {
    ULONG cbSize;
    HANDLE hProcess;
    UINT64 DecommitUniqueness;
    UINT64 DecommittableBytes;
} QueryProcessOfferInfoDesc;

typedef struct {
    UINT hDevice;
    UINT hAllocation;
    SIZE_T Offset;
    SIZE_T Length;
} InvalidateCacheDesc;

typedef struct {
    LUID AdapterLuid;
    UINT VidPnSourceId;
    RECT LockRect;
} SharedPrimaryLockDesc;

typedef struct {
    LUID AdapterLuid;
    UINT VidPnSourceId;
} SharedPrimaryUnlockDesc;

typedef struct {
    UINT device;
    UINT count;
    const UINT *handles;
    const UINT64 *values;
    UINT flags;
} SignalCpuDesc;

_Static_assert(sizeof(CreateHwContextDesc) == 40, "D3DKMT_CREATEHWCONTEXT size");
_Static_assert(offsetof(CreateHwContextDesc, pPrivateDriverData) == 24, "CREATEHWCONTEXT pdd offset");
_Static_assert(offsetof(CreateHwContextDesc, hHwContext) == 32, "CREATEHWCONTEXT out offset");
_Static_assert(sizeof(CreateHwQueueDesc) == 48, "D3DKMT_CREATEHWQUEUE size");
_Static_assert(offsetof(CreateHwQueueDesc, pPrivateDriverData) == 16, "CREATEHWQUEUE pdd offset");
_Static_assert(offsetof(CreateHwQueueDesc, hHwQueue) == 24, "CREATEHWQUEUE out offset");
_Static_assert(offsetof(CreateHwQueueDesc, HwQueueProgressFenceCPUVirtualAddress) == 32, "CREATEHWQUEUE cpuva offset");
_Static_assert(offsetof(CreateHwQueueDesc, HwQueueProgressFenceGPUVirtualAddress) == 40, "CREATEHWQUEUE gpuva offset");
_Static_assert(sizeof(SubmitWaitHwQueueDesc) == 24, "D3DKMT_SUBMITWAITFORSYNCOBJECTSTOHWQUEUE size");
_Static_assert(sizeof(SubmitSignalHwQueueDesc) == 40, "D3DKMT_SUBMITSIGNALSYNCOBJECTSTOHWQUEUE size");
_Static_assert(offsetof(SubmitSignalHwQueueDesc, ObjectHandleArray) == 24, "SUBMITSIGNAL handles offset");
_Static_assert(sizeof(QueryProcessOfferInfoDesc) == 32, "D3DKMT_QUERYPROCESSOFFERINFO size");
_Static_assert(offsetof(QueryProcessOfferInfoDesc, hProcess) == 8, "OFFERINFO hProcess offset");
_Static_assert(offsetof(QueryProcessOfferInfoDesc, DecommitUniqueness) == 16, "OFFERINFO uniqueness offset");
_Static_assert(offsetof(QueryProcessOfferInfoDesc, DecommittableBytes) == 24, "OFFERINFO bytes offset");
_Static_assert(sizeof(InvalidateCacheDesc) == 24, "D3DKMT_INVALIDATECACHE size");
_Static_assert(offsetof(InvalidateCacheDesc, Offset) == 8, "INVALIDATECACHE offset");
_Static_assert(sizeof(SharedPrimaryLockDesc) == 28, "D3DKMT_SHAREDPRIMARYLOCKNOTIFICATION size");
_Static_assert(offsetof(SharedPrimaryLockDesc, LockRect) == 12, "LOCKNOTIF rect offset");
_Static_assert(sizeof(SharedPrimaryUnlockDesc) == 12, "D3DKMT_SHAREDPRIMARYUNLOCKNOTIFICATION size");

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

static int make_existing_heap(KmtFn create_alloc2, UINT device, void *page,
                               UINT *out_res, UINT *out_alloc) {
    UINT64 standard[3] = {1, 4096, 0};
    BYTE info[96];
    memset(info, 0, sizeof(info));
    memcpy(info + 8, &page, 8);
    BYTE desc[72];
    memset(desc, 0, sizeof(desc));
    memcpy(desc + 0, &device, 4);
    const void *std_ptr = standard;
    void *info_ptr = info;
    UINT one = 1;
    UINT flags = 0x10023;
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

    KmtFn create_hw_ctx = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateHwContext");
    KmtFn destroy_hw_ctx = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyHwContext");
    KmtFn create_hw_q = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateHwQueue");
    KmtFn destroy_hw_q = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyHwQueue");
    KmtFn submit_wait_hw = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue");
    KmtFn submit_sig_hw = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISubmitSignalSyncObjectsToHwQueue");
    KmtFn query_offer = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIQueryProcessOfferInfo");
    KmtFn inv_cache = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIInvalidateCache");
    KmtFn pri_lock = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISharedPrimaryLockNotification");
    KmtFn pri_unlock = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISharedPrimaryUnLockNotification");

    KmtFn enum2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIEnumAdapters2");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICloseAdapter");
    KmtFn create_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateDevice");
    KmtFn destroy_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyDevice");
    KmtFn create_alloc2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateAllocation2");
    KmtFn destroy_alloc2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyAllocation2");
    KmtFn offer_allocs = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIOfferAllocations");
    KmtFn reclaim_allocs = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIReclaimAllocations");
    KmtFn create_sync2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateSynchronizationObject2");
    KmtFn destroy_sync = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroySynchronizationObject");
    KmtFn signal_cpu = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDISignalSynchronizationObjectFromCpu");
    KmtFn wait_idle = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIWaitForIdle");

    CHECK(create_hw_ctx && destroy_hw_ctx && create_hw_q && destroy_hw_q);
    CHECK(submit_wait_hw && submit_sig_hw && query_offer && inv_cache);
    CHECK(pri_lock && pri_unlock);
    CHECK(enum2 && close_adapter && create_device && destroy_device);
    CHECK(create_alloc2 && destroy_alloc2 && offer_allocs && reclaim_allocs);
    CHECK(create_sync2 && destroy_sync && signal_cpu && wait_idle);

    SetLastError(0x6161);

    // Null pointer rejection on all 10 syscalls.
    CHECK(create_hw_ctx(NULL) == INVALID_PARAM);
    CHECK(destroy_hw_ctx(NULL) == INVALID_PARAM);
    CHECK(create_hw_q(NULL) == INVALID_PARAM);
    CHECK(destroy_hw_q(NULL) == INVALID_PARAM);
    CHECK(submit_wait_hw(NULL) == INVALID_PARAM);
    CHECK(submit_sig_hw(NULL) == INVALID_PARAM);
    CHECK(query_offer(NULL) == INVALID_PARAM);
    CHECK(inv_cache(NULL) == INVALID_PARAM);
    CHECK(pri_lock(NULL) == INVALID_PARAM);
    CHECK(pri_unlock(NULL) == INVALID_PARAM);

    AdapterInfo info = {0};
    EnumAdapters2Desc e2 = {1, &info};
    LONG es = enum2(&e2);
    CHECK(es == 0);
    if (e2.count == 1) {
        CHECK(info.handle != 0 && (info.luid.LowPart | info.luid.HighPart) != 0);

        CreateDeviceDesc d1 = {0}, d2 = {0};
        d1.adapter = info.handle;
        d2.adapter = info.handle;
        CHECK(create_device(&d1) == 0 && d1.device != 0);
        CHECK(create_device(&d2) == 0 && d2.device != 0);

        // 1. Hardware context & queue creation, validation, and unaligned buffers.
        BYTE ctx_raw[42];
        memset(ctx_raw, 0xab, sizeof(ctx_raw));
        CreateHwContextDesc hc = {0};
        hc.hDevice = d1.device;
        hc.NodeOrdinal = 1;
        memcpy(ctx_raw + 1, &hc, sizeof(hc));
        CHECK(create_hw_ctx(ctx_raw + 1) == INVALID_PARAM);
        hc.NodeOrdinal = 0;
        hc.Flags = 1;
        memcpy(ctx_raw + 1, &hc, sizeof(hc));
        CHECK(create_hw_ctx(ctx_raw + 1) == INVALID_PARAM);
        hc.Flags = 0;
        hc.PrivateDriverDataSize = 16;
        memcpy(ctx_raw + 1, &hc, sizeof(hc));
        CHECK(create_hw_ctx(ctx_raw + 1) == NOT_SUPPORTED);
        hc.PrivateDriverDataSize = 0;
        hc.EngineAffinity = 1;
        memset(ctx_raw, 0xab, sizeof(ctx_raw));
        memcpy(ctx_raw + 1, &hc, sizeof(hc));
        ctx_raw[1 + 20] = 0x55;
        ctx_raw[1 + 36] = 0x66;
        CHECK(create_hw_ctx(ctx_raw + 1) == 0);
        CHECK(ctx_raw[0] == 0xab && ctx_raw[41] == 0xab);
        CHECK(ctx_raw[1 + 20] == 0x55 && ctx_raw[1 + 36] == 0x66);
        memcpy(&hc, ctx_raw + 1, sizeof(hc));
        UINT hw_ctx1 = hc.hHwContext;
        CHECK(hw_ctx1 != 0 && (hw_ctx1 & 63) == 0);

        CreateHwContextDesc hc2 = {0};
        hc2.hDevice = d2.device;
        CHECK(create_hw_ctx(&hc2) == 0 && hc2.hHwContext != 0);

        BYTE q_raw[50];
        memset(q_raw, 0xcd, sizeof(q_raw));
        CreateHwQueueDesc hq = {0};
        hq.hHwContext = hw_ctx1;
        hq.Flags = 0x80;
        memcpy(q_raw + 1, &hq, sizeof(hq));
        CHECK(create_hw_q(q_raw + 1) == INVALID_PARAM);
        hq.Flags = 0x10; // UserModeSubmission unsupported
        memcpy(q_raw + 1, &hq, sizeof(hq));
        CHECK(create_hw_q(q_raw + 1) == NOT_SUPPORTED);
        hq.Flags = 0;
        hq.PrivateDriverDataSize = 4;
        memcpy(q_raw + 1, &hq, sizeof(hq));
        CHECK(create_hw_q(q_raw + 1) == NOT_SUPPORTED);
        hq.PrivateDriverDataSize = 0;
        hq.Flags = 8; // NoKmdAccess
        memset(q_raw, 0xcd, sizeof(q_raw));
        memcpy(q_raw + 1, &hq, sizeof(hq));
        q_raw[1 + 12] = 0x77;
        CHECK(create_hw_q(q_raw + 1) == 0);
        CHECK(q_raw[0] == 0xcd && q_raw[49] == 0xcd && q_raw[1 + 12] == 0x77);
        memcpy(&hq, q_raw + 1, sizeof(hq));
        UINT qa = hq.hHwQueue;
        UINT pfa = hq.hHwQueueProgressFence;
        CHECK(qa != 0 && pfa != 0);
        CHECK(hq.HwQueueProgressFenceCPUVirtualAddress != NULL);
        CHECK(*(volatile UINT64 *)hq.HwQueueProgressFenceCPUVirtualAddress == 0);
        CHECK(hq.HwQueueProgressFenceGPUVirtualAddress == 0);
        CHECK(destroy_sync(&pfa) == INVALID_PARAM);

        CreateHwQueueDesc hqb = {0}, hq_nb = {0}, hq_other = {0};
        hqb.hHwContext = hw_ctx1;
        CHECK(create_hw_q(&hqb) == 0 && hqb.hHwQueue != 0);
        hq_nb.hHwContext = hw_ctx1;
        hq_nb.Flags = 2; // NoBroadcastSignal
        CHECK(create_hw_q(&hq_nb) == 0 && hq_nb.hHwQueue != 0);
        hq_other.hHwContext = hc2.hHwContext;
        CHECK(create_hw_q(&hq_other) == 0 && hq_other.hHwQueue != 0);

        // 2. Hardware queue FIFO wait + broadcast signal + negative checks.
        UINT f1 = 0, f2 = 0;
        volatile UINT64 *cpu1 = NULL, *cpu2 = NULL;
        CHECK(!make_monitored_fence(create_sync2, d1.device, 1, &f1, &cpu1));
        CHECK(!make_monitored_fence(create_sync2, d1.device, 5, &f2, &cpu2));

        UINT64 target1 = 10;
        BYTE w_raw[26];
        memset(w_raw, 0x33, sizeof(w_raw));
        SubmitWaitHwQueueDesc sw = {qa, 1, &f1, &target1};
        memcpy(w_raw + 1, &sw, sizeof(sw));
        CHECK(submit_wait_hw(w_raw + 1) == 0);
        CHECK(w_raw[0] == 0x33 && w_raw[25] == 0x33);

        UINT64 target2 = 20;
        UINT dup_q[2] = {qa, qa};
        UINT cross_q[2] = {qa, hq_other.hHwQueue};
        UINT nb_q[2] = {qa, hq_nb.hHwQueue};
        UINT pair_q[2] = {qa, hqb.hHwQueue};

        SubmitSignalHwQueueDesc ss = {2, 1, &qa, 1, &f2, &target2}; // EnqueueCpuEvent invalid
        CHECK(submit_sig_hw(&ss) == INVALID_PARAM);
        ss.Flags = 0;
        ss.BroadcastHwQueueCount = 2;
        ss.BroadcastHwQueueArray = dup_q;
        CHECK(submit_sig_hw(&ss) == INVALID_PARAM);
        ss.BroadcastHwQueueArray = cross_q;
        CHECK(submit_sig_hw(&ss) == INVALID_PARAM);
        ss.BroadcastHwQueueArray = nb_q;
        CHECK(submit_sig_hw(&ss) == INVALID_PARAM);

        // Single-queue signal on NoBroadcastSignal + rewind test.
        UINT64 v6 = 6, v4 = 4;
        ss.BroadcastHwQueueCount = 1;
        ss.BroadcastHwQueueArray = &hq_nb.hHwQueue;
        ss.FenceValueArray = &v6;
        CHECK(submit_sig_hw(&ss) == 0 && *cpu2 == 6);
        ss.FenceValueArray = &v4;
        CHECK(submit_sig_hw(&ss) == INVALID_PARAM);
        ss.Flags = 4; // AllowFenceRewind
        CHECK(submit_sig_hw(&ss) == 0 && *cpu2 == 4);

        // Broadcast signal on [qa, hqb] waits behind qa's f1 >= 10 wait.
        BYTE s_raw[42];
        memset(s_raw, 0x44, sizeof(s_raw));
        ss.Flags = 0;
        ss.BroadcastHwQueueCount = 2;
        ss.BroadcastHwQueueArray = pair_q;
        ss.FenceValueArray = &target2;
        memcpy(s_raw + 1, &ss, sizeof(ss));
        CHECK(submit_sig_hw(s_raw + 1) == 0);
        CHECK(s_raw[0] == 0x44 && s_raw[41] == 0x44);
        CHECK(*cpu2 == 4);

        UINT64 v9 = 9, v10 = 10;
        SignalCpuDesc sc = {d1.device, 1, &f1, &v9, 0};
        CHECK(signal_cpu(&sc) == 0 && *cpu2 == 4);
        sc.values = &v10;
        CHECK(signal_cpu(&sc) == 0 && *cpu1 == 10 && *cpu2 == 20);
        CHECK(wait_idle(&d1.device) == 0);

        CHECK(destroy_hw_q(&qa) == 0);
        CHECK(destroy_hw_q(&qa) == INVALID_PARAM);
        CHECK(destroy_sync(&pfa) == INVALID_PARAM);
        CHECK(destroy_hw_ctx(&hw_ctx1) == 0);
        CHECK(destroy_hw_ctx(&hw_ctx1) == INVALID_PARAM);
        CHECK(destroy_hw_q(&hqb.hHwQueue) == INVALID_PARAM);
        CHECK(destroy_hw_q(&hq_nb.hHwQueue) == INVALID_PARAM);
        CHECK(destroy_sync(&f1) == 0 && destroy_sync(&f2) == 0);

        // 3. QueryProcessOfferInfo + InvalidateCache with EXISTINGHEAP allocation.
        void *page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(page != NULL);
        UINT res = 0, alloc = 0;
        CHECK(!make_existing_heap(create_alloc2, d1.device, page, &res, &alloc));

        BYTE oi_raw[34];
        memset(oi_raw, 0xee, sizeof(oi_raw));
        QueryProcessOfferInfoDesc oi = {24, GetCurrentProcess(), 0, 0};
        memcpy(oi_raw + 1, &oi, sizeof(oi));
        CHECK(query_offer(oi_raw + 1) == INVALID_PARAM);
        oi.cbSize = sizeof(oi);
        oi.hProcess = (HANDLE)(ULONG_PTR)0xdeadbeef;
        memcpy(oi_raw + 1, &oi, sizeof(oi));
        CHECK(query_offer(oi_raw + 1) == INVALID_HANDLE_ST);
        oi.hProcess = GetCurrentProcess();
        memset(oi_raw, 0xee, sizeof(oi_raw));
        memcpy(oi_raw + 1, &oi, sizeof(oi));
        oi_raw[1 + 4] = 0x99;
        CHECK(query_offer(oi_raw + 1) == 0);
        CHECK(oi_raw[0] == 0xee && oi_raw[33] == 0xee && oi_raw[1 + 4] == 0x99);
        memcpy(&oi, oi_raw + 1, sizeof(oi));
        UINT64 u0 = oi.DecommitUniqueness;
        UINT64 b0 = oi.DecommittableBytes;

        BYTE ic_raw[26];
        memset(ic_raw, 0x22, sizeof(ic_raw));
        InvalidateCacheDesc ic = {d2.device, alloc, 0, 4096};
        memcpy(ic_raw + 1, &ic, sizeof(ic));
        CHECK(inv_cache(ic_raw + 1) == INVALID_PARAM);
        ic.hDevice = d1.device;
        ic.Offset = 4096;
        ic.Length = 1;
        memcpy(ic_raw + 1, &ic, sizeof(ic));
        CHECK(inv_cache(ic_raw + 1) == INVALID_PARAM);
        ic.Offset = (SIZE_T)-1;
        ic.Length = 16;
        memcpy(ic_raw + 1, &ic, sizeof(ic));
        CHECK(inv_cache(ic_raw + 1) == INVALID_PARAM);
        ic.Offset = 128;
        ic.Length = 512;
        memcpy(ic_raw + 1, &ic, sizeof(ic));
        CHECK(inv_cache(ic_raw + 1) == 0);
        CHECK(ic_raw[0] == 0x22 && ic_raw[25] == 0x22);

        BYTE offer_buf[40];
        memset(offer_buf, 0, sizeof(offer_buf));
        const UINT *alloc_ptr = &alloc;
        UINT cnt = 1, pri = 2;
        memcpy(offer_buf + 0, &d1.device, 4);
        memcpy(offer_buf + 16, &alloc_ptr, 8);
        memcpy(offer_buf + 24, &cnt, 4);
        memcpy(offer_buf + 28, &pri, 4);
        CHECK(offer_allocs(offer_buf) == 0);
        CHECK(inv_cache(ic_raw + 1) == ALLOC_BUSY);
        CHECK(query_offer(oi_raw + 1) == 0);
        memcpy(&oi, oi_raw + 1, sizeof(oi));
        CHECK(oi.DecommitUniqueness != u0 && oi.DecommittableBytes == b0 + 4096);
        UINT64 u1 = oi.DecommitUniqueness;

        UINT discarded = 1;
        UINT *disc_ptr = &discarded;
        BYTE reclaim_buf[40];
        memset(reclaim_buf, 0, sizeof(reclaim_buf));
        memcpy(reclaim_buf + 0, &d1.device, 4);
        memcpy(reclaim_buf + 16, &alloc_ptr, 8);
        memcpy(reclaim_buf + 24, &disc_ptr, 8);
        memcpy(reclaim_buf + 32, &cnt, 4);
        CHECK(reclaim_allocs(reclaim_buf) == 0 && discarded == 0);
        CHECK(query_offer(oi_raw + 1) == 0);
        memcpy(&oi, oi_raw + 1, sizeof(oi));
        CHECK(oi.DecommitUniqueness != u1 && oi.DecommittableBytes == b0);
        CHECK(inv_cache(ic_raw + 1) == 0);

        UINT destroy_a[6] = {d1.device, res, 0, 0, 0, 0};
        CHECK(destroy_alloc2(destroy_a) == 0);
        CHECK(VirtualFree(page, 0, MEM_RELEASE));

        // 4. SharedPrimaryLockNotification & SharedPrimaryUnLockNotification.
        if (info.sources > 0) {
            BYTE lk_raw[30], ul_raw[14];
            memset(lk_raw, 0x88, sizeof(lk_raw));
            memset(ul_raw, 0x77, sizeof(ul_raw));

            SharedPrimaryUnlockDesc ul = {info.luid, 0};
            memcpy(ul_raw + 1, &ul, sizeof(ul));
            CHECK(pri_unlock(ul_raw + 1) == INVALID_PARAM);
            ul.VidPnSourceId = 0xffffffffu;
            memcpy(ul_raw + 1, &ul, sizeof(ul));
            CHECK(pri_unlock(ul_raw + 1) == INVALID_SOURCE);

            SharedPrimaryLockDesc lk = {info.luid, 0, {10, 10, 5, 20}};
            memcpy(lk_raw + 1, &lk, sizeof(lk));
            CHECK(pri_lock(lk_raw + 1) == INVALID_PARAM);
            lk.AdapterLuid.LowPart ^= 1;
            lk.LockRect.left = 0; lk.LockRect.top = 0; lk.LockRect.right = 0; lk.LockRect.bottom = 0;
            memcpy(lk_raw + 1, &lk, sizeof(lk));
            CHECK(pri_lock(lk_raw + 1) == INVALID_PARAM);
            lk.AdapterLuid = info.luid;
            lk.VidPnSourceId = 0xffffffffu;
            memcpy(lk_raw + 1, &lk, sizeof(lk));
            CHECK(pri_lock(lk_raw + 1) == INVALID_SOURCE);

            lk.VidPnSourceId = 0;
            memcpy(lk_raw + 1, &lk, sizeof(lk));
            CHECK(pri_lock(lk_raw + 1) == 0);
            lk.LockRect.right = 16;
            lk.LockRect.bottom = 16;
            memcpy(lk_raw + 1, &lk, sizeof(lk));
            CHECK(pri_lock(lk_raw + 1) == 0);
            CHECK(lk_raw[0] == 0x88 && lk_raw[29] == 0x88);

            ul.VidPnSourceId = 0;
            memcpy(ul_raw + 1, &ul, sizeof(ul));
            CHECK(pri_unlock(ul_raw + 1) == 0);
            CHECK(pri_unlock(ul_raw + 1) == 0);
            CHECK(pri_unlock(ul_raw + 1) == INVALID_PARAM);
            CHECK(ul_raw[0] == 0x77 && ul_raw[13] == 0x77);
        }

        CHECK(destroy_device(&d2.device) == 0);
        CHECK(destroy_hw_ctx(&hc2.hHwContext) == INVALID_PARAM);
        CHECK(destroy_hw_q(&hq_other.hHwQueue) == INVALID_PARAM);
        CHECK(destroy_device(&d1.device) == 0);
        CHECK(close_adapter(&info.handle) == 0);
    }

    CHECK(GetLastError() == 0x6161);
    puts("PASS zero_kmt");
    return 0;
}
