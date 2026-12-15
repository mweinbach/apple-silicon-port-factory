// Verified Win64 dynamic guest test for local FlipManager redirected fence waits,
// FlipManager present/return token handles, consumer present processing, buffer
// re-open, usage reference release, and present cancel syscalls in win32u.dll:
//   NtGdiDdDDIPresentRedirected,
//   NtTokenManagerCreateFlipObjectTokenHandle,
//   NtTokenManagerCreateFlipObjectReturnTokenHandle,
//   NtFlipObjectPresentCancel,
//   NtFlipObjectConsumerBeginProcessPresent,
//   NtFlipObjectConsumerAcquirePresent,
//   NtFlipObjectConsumerEndProcessPresent,
//   NtFlipObjectConsumerQueryBufferInfo,
//   NtFlipObjectConsumerAdjustUsageReference.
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

#define PAGE_STRIDE 0x4000u

#define PRESENT_REDIRECTED_SIZE   0x460u
#define PR_OFF_HSYNCOBJ           0x000u
#define PR_OFF_HDEVICE            0x004u
#define PR_OFF_WAITED_FENCE_VALUE 0x008u
#define PR_OFF_MODEL              0x010u
#define PR_OFF_TOKEN_HANDLE       0x020u
#define PR_OFF_PRESENT_AT_QPC     0x028u
#define PR_OFF_FLIP_FLAGS         0x030u
#define PR_OFF_FLAGS              0x448u
#define PR_OFF_HSOURCE            0x44Cu
#define PR_OFF_PRIVATE_DATA_SIZE  0x450u
#define PR_OFF_PRIVATE_DATA_PTR   0x458u

#define D3DKMT_PM_FLIPMANAGER 9u

#define FLIP_CMD_ADD_POOL_BUFFER 2u
#define FLIP_CMD_ADD_CONTENT     3u
#define FLIP_CMD_SET_CONTENT     4u

#define FLIP_CMD_HDR24_SIZE 24u
#define FLIP_CMD_HDR32_SIZE 32u

typedef struct {
    uint8_t     guid[16];
    uint32_t    size;
    uint32_t    pad;
    const void *data;
} FLIP_PROPERTY_ITEM;

_Static_assert(sizeof(FLIP_PROPERTY_ITEM) == 32, "FlipPropertyItem size");
_Static_assert(offsetof(FLIP_PROPERTY_ITEM, size) == 16, "FlipPropertyItem.size offset");
_Static_assert(offsetof(FLIP_PROPERTY_ITEM, data) == 24, "FlipPropertyItem.data offset");

typedef struct {
    uint32_t hSyncObj;
    uint32_t hDevice;
    uint64_t WaitedFenceValue;
    uint32_t Model;
    uint32_t TokenSize;
    uint64_t CompositionBindingId;
    HANDLE   hPrivateData;
    uint64_t PresentAtQpc;
    uint32_t FlipManagerFlags;
    uint8_t  ReservedToken[0x414];
    uint32_t Flags;
    uint32_t hSource;
    uint32_t PrivateDriverDataSize;
    uint32_t Pad454;
    void    *pPrivateDriverData;
} D3DKMT_PRESENT_REDIRECTED_PKT;

_Static_assert(sizeof(D3DKMT_PRESENT_REDIRECTED_PKT) == PRESENT_REDIRECTED_SIZE, "D3DKMT_PRESENT_REDIRECTED size");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, hSyncObj) == PR_OFF_HSYNCOBJ, "hSyncObj offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, hDevice) == PR_OFF_HDEVICE, "hDevice offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, WaitedFenceValue) == PR_OFF_WAITED_FENCE_VALUE, "waited offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, Model) == PR_OFF_MODEL, "Model offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, hPrivateData) == PR_OFF_TOKEN_HANDLE, "token offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, PresentAtQpc) == PR_OFF_PRESENT_AT_QPC, "PresentAtQpc offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, FlipManagerFlags) == PR_OFF_FLIP_FLAGS, "flip flags offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, Flags) == PR_OFF_FLAGS, "Flags offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, hSource) == PR_OFF_HSOURCE, "hSource offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, PrivateDriverDataSize) == PR_OFF_PRIVATE_DATA_SIZE, "private size offset");
_Static_assert(offsetof(D3DKMT_PRESENT_REDIRECTED_PKT, pPrivateDriverData) == PR_OFF_PRIVATE_DATA_PTR, "private ptr offset");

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
typedef NTSTATUS (WINAPI *PFN_KmtConst)(const void *);
typedef NTSTATUS (WINAPI *PFN_ShareObjects)(UINT, const UINT *, const void *, DWORD, HANDLE *);

typedef NTSTATUS (WINAPI *PFN_NtFlipObjectCreate)(HANDLE, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectOpen)(HANDLE, uint32_t, HANDLE *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectDisconnectEndpoint)(HANDLE, uint32_t);
typedef NTSTATUS (WINAPI *PFN_SurfaceCreate)(intptr_t, DWORD, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_SurfaceRate)(HANDLE, uint32_t *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectAddPoolBuffer)(
    HANDLE, const uint64_t *, HANDLE, const uint64_t *, uint32_t, const void *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectRemovePoolBuffer)(HANDLE, const uint64_t *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectQueryBufferAvailableEvent)(
    HANDLE, const uint64_t *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectAddContent)(
    HANDLE, const uint64_t *, uint32_t, const void *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectRemoveContent)(HANDLE, const uint64_t *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectSetContent)(
    HANDLE, const uint64_t *, const uint64_t *, uint32_t, const void *);

typedef NTSTATUS (WINAPI *PFN_NtTokenManagerCreateFlipObjectTokenHandle)(
    HANDLE, const uint64_t *, BOOL, BOOL, uint32_t, const void *, HANDLE *, uint64_t *);
typedef NTSTATUS (WINAPI *PFN_NtTokenManagerCreateFlipObjectReturnTokenHandle)(
    HANDLE, const uint64_t *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectPresentCancel)(HANDLE, const uint64_t *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectConsumerBeginProcessPresent)(
    HANDLE, uint32_t *, uint32_t *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectConsumerAcquirePresent)(
    HANDLE, uint32_t, uint32_t, void *, void *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectConsumerEndProcessPresent)(HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectConsumerQueryBufferInfo)(
    HANDLE, const uint64_t *, uint64_t *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectConsumerAdjustUsageReference)(
    HANDLE, const uint64_t *, uint32_t);

static const uint8_t kGuidBufProp[16] = {
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x48,
    0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x01
};

static const uint8_t kGuidContentProp[16] = {
    0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x49,
    0x98, 0xa9, 0xba, 0xcb, 0xdc, 0xed, 0xfe, 0x02
};

static const uint8_t kGuidSetProp[16] = {
    0x31, 0x42, 0x53, 0x64, 0x75, 0x86, 0x97, 0x4a,
    0xa8, 0xb9, 0xca, 0xdb, 0xec, 0xfd, 0x0e, 0x03
};

static const uint8_t kGuidPresentProp[16] = {
    0x41, 0x52, 0x63, 0x74, 0x85, 0x96, 0xa7, 0x4b,
    0xb8, 0xc9, 0xda, 0xeb, 0xfc, 0x0d, 0x1e, 0x04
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

static void wr_ptr(uint8_t *p, size_t off, const void *ptr) {
    memcpy(p + off, &ptr, sizeof(ptr));
}

static int make_shared_resource(
    PFN_Kmt create_alloc2,
    PFN_ShareObjects share_objects,
    UINT device,
    void *page,
    const char *rt_tag,
    UINT *out_res,
    HANDLE *out_nt
) {
    uint64_t standard[3] = {1u, 4096u, 0u};
    uint8_t info[96];
    memset(info, 0, sizeof(info));
    memcpy(info + 8, &page, 8);

    uint8_t desc[72];
    memset(desc, 0, sizeof(desc));
    wr_u32(desc, 0u, device);
    UINT tag_len = (UINT)strlen(rt_tag);
    if (tag_len != 0u) {
        wr_ptr(desc, 16u, rt_tag);
        wr_u32(desc, 24u, tag_len);
    }
    wr_ptr(desc, 32u, standard);
    wr_u32(desc, 44u, 1u);
    wr_ptr(desc, 48u, info);
    // STANDARD | EXISTING_SYS_MEM | CREATE_RESOURCE | CREATE_SHARED | NT_SHARING
    wr_u32(desc, 56u, 0x10063u);

    CHECK(create_alloc2(desc) == NT_STATUS_SUCCESS);
    *out_res = rd_u32(desc, 4u);
    CHECK(*out_res != 0u);

    HANDLE h_nt = NULL;
    CHECK(share_objects(1u, out_res, NULL, 0x10000000u, &h_nt) == NT_STATUS_SUCCESS);
    CHECK(h_nt != NULL);
    *out_nt = h_nt;
    return 0;
}

static int make_monitored_fence(
    PFN_Kmt create_sync2,
    PFN_ShareObjects share_objects,
    UINT device,
    uint64_t initial_value,
    UINT *out_sync,
    volatile uint64_t **out_cpu_va,
    HANDLE *out_nt
) {
    uint8_t buf[96];
    memset(buf, 0, sizeof(buf));
    wr_u32(buf, 0u, device);
    wr_u32(buf, 8u, 5u);              // MonitoredFence
    wr_u32(buf, 12u, out_nt ? 3u : 0u); // SHARED | NT_ONLY when sharing
    wr_u64(buf, 16u, initial_value);

    CHECK(create_sync2(buf) == NT_STATUS_SUCCESS);
    *out_sync = rd_u32(buf, 88u);
    CHECK(*out_sync != 0u);

    volatile uint64_t *va = NULL;
    memcpy(&va, buf + 24u, sizeof(va));
    CHECK(va != NULL);
    CHECK(*va == initial_value);
    if (out_cpu_va != NULL) {
        *out_cpu_va = va;
    }

    if (out_nt != NULL) {
        HANDLE h_nt = NULL;
        CHECK(share_objects(1u, out_sync, NULL, 0x10000000u, &h_nt) == NT_STATUS_SUCCESS);
        CHECK(h_nt != NULL);
        *out_nt = h_nt;
    }
    return 0;
}

static int make_legacy_fence(
    PFN_Kmt create_sync2,
    UINT device,
    UINT *out_sync
) {
    uint8_t buf[96];
    memset(buf, 0, sizeof(buf));
    wr_u32(buf, 0u, device);
    wr_u32(buf, 8u, 3u); // Legacy Fence (non-monitored)
    wr_u32(buf, 12u, 0u);
    wr_u64(buf, 16u, 0u);

    CHECK(create_sync2(buf) == NT_STATUS_SUCCESS);
    *out_sync = rd_u32(buf, 88u);
    CHECK(*out_sync != 0u);
    return 0;
}

static int signal_fence_cpu(
    PFN_KmtConst signal_cpu,
    UINT device,
    UINT sync_tok,
    uint64_t value
) {
    uint8_t pkt[32];
    memset(pkt, 0, sizeof(pkt));
    wr_u32(pkt, 0u, device);
    wr_u32(pkt, 4u, 1u);
    wr_ptr(pkt, 8u, &sync_tok);
    wr_ptr(pkt, 16u, &value);
    wr_u32(pkt, 24u, 0u);
    CHECK(signal_cpu(pkt) == NT_STATUS_SUCCESS);
    return 0;
}

static int signal_fence_gpu2(
    PFN_KmtConst signal_gpu2,
    UINT h_ctx,
    UINT sync_tok,
    uint64_t value
) {
    uint8_t pkt[96];
    memset(pkt, 0, sizeof(pkt));
    wr_u32(pkt, 0u, 1u);
    wr_ptr(pkt, 8u, &sync_tok);
    wr_u32(pkt, 16u, 0u);
    wr_u32(pkt, 20u, 1u);
    wr_ptr(pkt, 24u, &h_ctx);
    wr_ptr(pkt, 32u, &value);
    CHECK(signal_gpu2(pkt) == NT_STATUS_SUCCESS);
    return 0;
}

static void fill_present_redirected(
    uint8_t *pkt,
    UINT h_sync_obj,
    UINT h_device,
    uint64_t waited,
    HANDLE token
) {
    memset(pkt, 0, PRESENT_REDIRECTED_SIZE);
    wr_u32(pkt, PR_OFF_HSYNCOBJ, h_sync_obj);
    wr_u32(pkt, PR_OFF_HDEVICE, h_device);
    wr_u64(pkt, PR_OFF_WAITED_FENCE_VALUE, waited);
    wr_u32(pkt, PR_OFF_MODEL, D3DKMT_PM_FLIPMANAGER);
    wr_u64(pkt, PR_OFF_TOKEN_HANDLE, (uint64_t)(uintptr_t)token);
}

static int check_single_serialized_prop(
    const uint8_t *wire,
    uint32_t wire_len,
    const uint8_t expected_guid[16],
    const void *expected_data,
    uint32_t expected_data_len
) {
    CHECK(wire_len == 20u + expected_data_len);
    CHECK(memcmp(wire, expected_guid, 16u) == 0);
    CHECK(rd_u32(wire, 16u) == expected_data_len);
    CHECK(memcmp(wire + 20u, expected_data, expected_data_len) == 0);
    return 0;
}

static int verify_reopen_buffer(
    PFN_Kmt query_res_nt,
    PFN_Kmt open_res_nt,
    PFN_Kmt lock2,
    PFN_Kmt unlock2,
    PFN_Kmt destroy_alloc2,
    UINT device,
    HANDLE h_nt_res,
    const char *expected_rt_tag,
    const char *expected_pixels
) {
    UINT rt_len = (UINT)strlen(expected_rt_tag);

    uint8_t qinfo[40];
    memset(qinfo, 0, sizeof(qinfo));
    wr_u32(qinfo, 0u, device);
    wr_u64(qinfo, 8u, (uint64_t)(uintptr_t)h_nt_res);
    CHECK(query_res_nt(qinfo) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(qinfo, 24u) == rt_len);

    uint8_t open_res[104];
    uint8_t open_alloc_info[80];
    char rt_out[16];
    memset(open_res, 0, sizeof(open_res));
    memset(open_alloc_info, 0, sizeof(open_alloc_info));
    memset(rt_out, 0, sizeof(rt_out));

    wr_u32(open_res, 0u, device);
    wr_u64(open_res, 8u, (uint64_t)(uintptr_t)h_nt_res);
    wr_u32(open_res, 16u, 1u);
    wr_ptr(open_res, 24u, open_alloc_info);
    wr_u32(open_res, 32u, rt_len);
    wr_ptr(open_res, 40u, rt_out);
    CHECK(open_res_nt(open_res) == NT_STATUS_SUCCESS);
    CHECK(memcmp(rt_out, expected_rt_tag, rt_len) == 0);

    UINT opened_res = rd_u32(open_res, 80u);
    UINT opened_alloc = rd_u32(open_alloc_info, 0u);
    CHECK(opened_res != 0u && opened_alloc != 0u);

    uint8_t lock_pkt[24];
    memset(lock_pkt, 0, sizeof(lock_pkt));
    wr_u32(lock_pkt, 0u, device);
    wr_u32(lock_pkt, 4u, opened_alloc);
    CHECK(lock2(lock_pkt) == NT_STATUS_SUCCESS);
    void *locked_ptr = NULL;
    memcpy(&locked_ptr, lock_pkt + 16u, sizeof(locked_ptr));
    CHECK(locked_ptr != NULL);
    CHECK(memcmp(locked_ptr, expected_pixels, strlen(expected_pixels)) == 0);

    uint8_t unlock_pkt[8];
    wr_u32(unlock_pkt, 0u, device);
    wr_u32(unlock_pkt, 4u, opened_alloc);
    CHECK(unlock2(unlock_pkt) == NT_STATUS_SUCCESS);

    uint8_t dpkt[24];
    memset(dpkt, 0, sizeof(dpkt));
    wr_u32(dpkt, 0u, device);
    wr_u32(dpkt, 4u, opened_res);
    CHECK(destroy_alloc2(dpkt) == NT_STATUS_SUCCESS);
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);

    // Existing KMT and FlipManager syscalls.
    BIND(win32u, NtGdiDdDDIEnumAdapters2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICloseAdapter, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateContextVirtual, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyContext, PFN_KmtConst);
    BIND(win32u, NtGdiDdDDICreateAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIQueryResourceInfoFromNtHandle, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIOpenResourceFromNtHandle, PFN_Kmt);
    BIND(win32u, NtGdiDdDDILock2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIUnlock2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateSynchronizationObject2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroySynchronizationObject, PFN_Kmt);
    BIND(win32u, NtGdiDdDDISignalSynchronizationObjectFromCpu, PFN_KmtConst);
    BIND(win32u, NtGdiDdDDISignalSynchronizationObjectFromGpu2, PFN_KmtConst);
    BIND(win32u, NtGdiDdDDIShareObjects, PFN_ShareObjects);

    BIND(win32u, NtFlipObjectCreate, PFN_NtFlipObjectCreate);
    BIND(win32u, NtFlipObjectOpen, PFN_NtFlipObjectOpen);
    BIND(win32u, NtFlipObjectDisconnectEndpoint, PFN_NtFlipObjectDisconnectEndpoint);
    BIND(win32u, NtFlipObjectAddPoolBuffer, PFN_NtFlipObjectAddPoolBuffer);
    BIND(win32u, NtFlipObjectRemovePoolBuffer, PFN_NtFlipObjectRemovePoolBuffer);
    BIND(win32u, NtFlipObjectQueryBufferAvailableEvent, PFN_NtFlipObjectQueryBufferAvailableEvent);
    BIND(win32u, NtFlipObjectAddContent, PFN_NtFlipObjectAddContent);
    BIND(win32u, NtFlipObjectRemoveContent, PFN_NtFlipObjectRemoveContent);
    BIND(win32u, NtFlipObjectSetContent, PFN_NtFlipObjectSetContent);

    // Target FlipManager redirected fence wait & consumer presentation syscalls.
    BIND(win32u, NtGdiDdDDIPresentRedirected, PFN_KmtConst);
    BIND(win32u, NtTokenManagerCreateFlipObjectTokenHandle, PFN_NtTokenManagerCreateFlipObjectTokenHandle);
    BIND(win32u, NtTokenManagerCreateFlipObjectReturnTokenHandle, PFN_NtTokenManagerCreateFlipObjectReturnTokenHandle);
    BIND(win32u, NtFlipObjectPresentCancel, PFN_NtFlipObjectPresentCancel);
    BIND(win32u, NtFlipObjectConsumerBeginProcessPresent, PFN_NtFlipObjectConsumerBeginProcessPresent);
    BIND(win32u, NtFlipObjectConsumerAcquirePresent, PFN_NtFlipObjectConsumerAcquirePresent);
    BIND(win32u, NtFlipObjectConsumerEndProcessPresent, PFN_NtFlipObjectConsumerEndProcessPresent);
    BIND(win32u, NtFlipObjectConsumerQueryBufferInfo, PFN_NtFlipObjectConsumerQueryBufferInfo);
    BIND(win32u, NtFlipObjectConsumerAdjustUsageReference, PFN_NtFlipObjectConsumerAdjustUsageReference);
    BIND(win32u, NtCreateCompositionSurfaceHandle, PFN_SurfaceCreate);
    BIND(win32u, NtQueryCompositionSurfaceFrameRate, PFN_SurfaceRate);
    HANDLE surface = NULL, alias = NULL, write_only = NULL, idle = NULL;
    CHECK(pNtCreateCompositionSurfaceHandle(0, 3, &surface) == NT_STATUS_SUCCESS);
    CHECK(pNtCreateCompositionSurfaceHandle(0, 2, &write_only) == NT_STATUS_SUCCESS);
    CHECK(pNtCreateCompositionSurfaceHandle(0, 3, &idle) == NT_STATUS_SUCCESS);
    CHECK(DuplicateHandle(GetCurrentProcess(), surface, GetCurrentProcess(), &alias,
                          0, FALSE, DUPLICATE_SAME_ACCESS));
    uint32_t fps = 99;
    CHECK(pNtQueryCompositionSurfaceFrameRate(surface, &fps) == NT_STATUS_SUCCESS && !fps);
    fps = 99;
    CHECK(pNtQueryCompositionSurfaceFrameRate(write_only, &fps) == NT_STATUS_ACCESS_DENIED && !fps);
    CHECK(CloseHandle(write_only));
    fps = 99;
    CHECK(pNtQueryCompositionSurfaceFrameRate(write_only, &fps) == NT_STATUS_INVALID_HANDLE && !fps);
    CHECK(pNtQueryCompositionSurfaceFrameRate(NULL, NULL) == NT_STATUS_INVALID_PARAMETER);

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

    // Create live KMT adapter, device, virtual context, shared resources, and monitored fence.
    ADAPTER_INFO ad_info;
    memset(&ad_info, 0, sizeof(ad_info));
    ENUM_ADAPTERS2_DESC ea = {1u, &ad_info};
    CHECK(pNtGdiDdDDIEnumAdapters2(&ea) == NT_STATUS_SUCCESS);
    CHECK(ad_info.handle != 0u);
    uint64_t adapter_luid = ((uint64_t)(uint32_t)ad_info.luid.HighPart << 32)
        | (uint64_t)(uint32_t)ad_info.luid.LowPart;

    uint8_t dev_desc[64];
    memset(dev_desc, 0, sizeof(dev_desc));
    wr_u32(dev_desc, 0u, ad_info.handle);
    CHECK(pNtGdiDdDDICreateDevice(dev_desc) == NT_STATUS_SUCCESS);
    UINT device = rd_u32(dev_desc, 12u);
    CHECK(device != 0u);

    uint8_t ctx_desc[40];
    memset(ctx_desc, 0, sizeof(ctx_desc));
    wr_u32(ctx_desc, 0u, device);
    CHECK(pNtGdiDdDDICreateContextVirtual(ctx_desc) == NT_STATUS_SUCCESS);
    UINT h_ctx = rd_u32(ctx_desc, 32u);
    CHECK(h_ctx != 0u);

    void *mem1 = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    void *mem2 = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    void *mem3 = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(mem1 != NULL && mem2 != NULL && mem3 != NULL);
    memcpy(mem1, "FLIP472-BUF1-PIXELS", 20u);
    memcpy(mem2, "FLIP472-BUF2-PIXELS", 20u);
    memcpy(mem3, "FLIP472-BUF3-PIXELS", 20u);

    UINT res1 = 0u, res2 = 0u, res3 = 0u;
    HANDLE h_res1 = NULL, h_res2 = NULL, h_res3 = NULL;
    CHECK(make_shared_resource(pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects, device, mem1, "rt1", &res1, &h_res1) == 0);
    CHECK(make_shared_resource(pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects, device, mem2, "rt2", &res2, &h_res2) == 0);
    CHECK(make_shared_resource(pNtGdiDdDDICreateAllocation2, pNtGdiDdDDIShareObjects, device, mem3, "rt3", &res3, &h_res3) == 0);

    // Start near the signed 64-bit boundary so unsigned u64 fence comparison is exercised.
    const uint64_t kFenceInit = 0x7FFFFFFFFFFFFFF0ULL;
    UINT sync_tok = 0u, legacy_sync = 0u;
    volatile uint64_t *fence_va = NULL;
    HANDLE h_sync = NULL;
    CHECK(make_monitored_fence(
        pNtGdiDdDDICreateSynchronizationObject2, pNtGdiDdDDIShareObjects,
        device, kFenceInit, &sync_tok, &fence_va, &h_sync) == 0);
    CHECK(make_legacy_fence(pNtGdiDdDDICreateSynchronizationObject2, device, &legacy_sync) == 0);

    // Create FlipManager and open consumer + producer endpoints.
    HANDLE h_base = NULL;
    CHECK(pNtFlipObjectCreate(h_sync, &h_base) == NT_STATUS_SUCCESS);
    CHECK(h_base != NULL);

    HANDLE h_cons = NULL, h_cons_ev = NULL;
    HANDLE h_prod = NULL, h_prod_ev = NULL;
    CHECK(pNtFlipObjectOpen(h_base, 0u, &h_cons, &h_cons_ev) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectOpen(h_base, 1u, &h_prod, &h_prod_ev) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_TIMEOUT);

    // EndProcessPresent is idempotent even before any present has begun.
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_cons) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_cons) == NT_STATUS_SUCCESS);

    uint32_t upd_sz = 0u, prop_sz = 0u;
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, &upd_sz, &prop_sz) != NT_STATUS_SUCCESS);

    // =========================================================================
    // 1. AddPoolBuffer / AddContent / SetContent + Delayed CPU Fence Wait +
    //    Command Stream Tags 2, 3 (24B+N) and 4 (32B+N) + Repeatable Acquire +
    //    Unaligned Outputs + Duplicate Submit + Buffer Re-open.
    // =========================================================================
    const uint64_t bid1 = 0x1010ULL;
    const uint64_t bid2 = 0x2020ULL;
    const uint64_t cid1 = 0x3030ULL;

    uint32_t buf1_val = 0x11223344u;
    uint32_t cnt1_val = 0x55667788u;
    uint32_t set1_val = 0x99AABBCCu;
    const uint8_t pres1_bytes[6] = {0xA1u, 0xB2u, 0xC3u, 0xD4u, 0xE5u, 0xF6u};

    FLIP_PROPERTY_ITEM buf1_prop;
    memcpy(buf1_prop.guid, kGuidBufProp, 16u);
    buf1_prop.size = sizeof(buf1_val);
    buf1_prop.pad = 0u;
    buf1_prop.data = &buf1_val;

    FLIP_PROPERTY_ITEM cnt1_prop;
    memcpy(cnt1_prop.guid, kGuidContentProp, 16u);
    cnt1_prop.size = sizeof(cnt1_val);
    cnt1_prop.pad = 0u;
    cnt1_prop.data = &cnt1_val;

    FLIP_PROPERTY_ITEM set1_prop;
    memcpy(set1_prop.guid, kGuidSetProp, 16u);
    set1_prop.size = sizeof(set1_val);
    set1_prop.pad = 0u;
    set1_prop.data = &set1_val;

    FLIP_PROPERTY_ITEM pres1_prop;
    memcpy(pres1_prop.guid, kGuidPresentProp, 16u);
    pres1_prop.size = sizeof(pres1_bytes);
    pres1_prop.pad = 0u;
    pres1_prop.data = pres1_bytes;

    CHECK(pNtFlipObjectAddPoolBuffer(h_prod, &bid1, h_res1, &adapter_luid, 1u, &buf1_prop) == NT_STATUS_SUCCESS);
    // Close producer's original resource handle immediately; FlipManager retains the object.
    CHECK(CloseHandle(h_res1));
    h_res1 = NULL;

    HANDLE h_avail1 = NULL;
    CHECK(pNtFlipObjectQueryBufferAvailableEvent(h_prod, &bid1, &h_avail1) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_OBJECT_0);

    CHECK(pNtFlipObjectAddContent(h_prod, &cid1, 1u, &cnt1_prop) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectSetContent(h_prod, &cid1, &bid1, 1u, &set1_prop) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);

    // Consumer does not see bid1 before a present is delivered and begun.
    uint64_t q_luid = 0u;
    HANDLE q_res = NULL;
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, &bid1, &q_luid, &q_res) != NT_STATUS_SUCCESS);

    // A return stores a buffer ID. It may be queued before the consumer
    // even knows the buffer, provided the hold exists when the fence fires.
    uint8_t u_rtok[sizeof(HANDLE) + 2u], early_id[10];
    wr_u64(early_id, 1, bid1);
    memset(u_rtok, 0xC4u, sizeof(u_rtok));
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(
        h_cons, (const uint64_t *)(early_id + 1u), (HANDLE *)(u_rtok + 1u)) == NT_STATUS_SUCCESS);
    CHECK(u_rtok[0] == 0xC4u && u_rtok[sizeof(HANDLE) + 1u] == 0xC4u);
    HANDLE h_ret_tok = NULL;
    memcpy(&h_ret_tok, u_rtok + 1u, sizeof(h_ret_tok));
    CHECK(h_ret_tok != NULL);
    const uint64_t kWait2 = 0x8000000000000020ULL;
    uint8_t pr_pkt[PRESENT_REDIRECTED_SIZE];
    fill_present_redirected(pr_pkt, sync_tok, device, kWait2, h_ret_tok);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    CHECK(CloseHandle(h_ret_tok));

    // Create present token #1 with present-level property; optionalPresentId starts at 1.
    HANDLE tok1 = NULL;
    uint64_t pid1 = 0xDEADu;
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
        h_prod, NULL, FALSE, FALSE, 1u, &pres1_prop, &tok1, &pid1) == NT_STATUS_SUCCESS);
    CHECK(tok1 != NULL);
    CHECK(pid1 == 1ULL);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_TIMEOUT);

    // Submit tok1 with delayed unsigned fence target > kFenceInit (crosses 2^63).
    const uint64_t kWait1 = 0x8000000000000010ULL;
    fill_present_redirected(pr_pkt, sync_tok, device, kWait1, tok1);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);

    // PresentRedirected must never signal the monitored fence itself.
    CHECK(*fence_va == kFenceInit);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, &upd_sz, &prop_sz) != NT_STATUS_SUCCESS);

    // Duplicate submit of the same token handle while pending must fail.
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    CHECK(*fence_va == kFenceInit);

    // Partial CPU signal below kWait1 must keep the wait pending.
    CHECK(signal_fence_cpu(pNtGdiDdDDISignalSynchronizationObjectFromCpu, device, sync_tok, kWait1 - 1ULL) == 0);
    CHECK(*fence_va == kWait1 - 1ULL);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_TIMEOUT);

    // CPU signal reaching kWait1 completes the wait and signals consumer event without modifying fence.
    CHECK(signal_fence_cpu(pNtGdiDdDDISignalSynchronizationObjectFromCpu, device, sync_tok, kWait1) == 0);
    CHECK(*fence_va == kWait1);
    CHECK(WaitForSingleObject(h_cons_ev, 5000u) == WAIT_OBJECT_0);

    // Duplicate submit of the same token handle after completion must also fail.
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    CHECK(CloseHandle(tok1));
    tok1 = NULL;

    // AcquirePresent before BeginProcessPresent fails.
    uint8_t tmp_upd[256];
    uint8_t tmp_props[64];
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, 152u, 26u, tmp_upd, tmp_props) != NT_STATUS_SUCCESS);

    // BeginProcessPresent into unaligned output buffers with sentinel guard bytes.
    uint8_t u_upd_sz[sizeof(uint32_t) + 2u];
    uint8_t u_prop_sz[sizeof(uint32_t) + 2u];
    memset(u_upd_sz, 0x5Au, sizeof(u_upd_sz));
    memset(u_prop_sz, 0x6Bu, sizeof(u_prop_sz));
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(
        h_cons, (uint32_t *)(u_upd_sz + 1u), (uint32_t *)(u_prop_sz + 1u)) == NT_STATUS_SUCCESS);
    CHECK(u_upd_sz[0] == 0x5Au && u_upd_sz[sizeof(uint32_t) + 1u] == 0x5Au);
    CHECK(u_prop_sz[0] == 0x6Bu && u_prop_sz[sizeof(uint32_t) + 1u] == 0x6Bu);
    upd_sz = rd_u32(u_upd_sz, 1u);
    prop_sz = rd_u32(u_prop_sz, 1u);

    // Expected command stream:
    //   Tag 2 (AddPoolBuffer): 24B + 24B = 48B
    //   Tag 3 (AddContent):    24B + 24B = 48B
    //   Tag 4 (SetContent):    32B + 24B = 56B
    //   Total updateBytes = 152B; present propBytes = 20 + 6 = 26B.
    CHECK(upd_sz == (FLIP_CMD_HDR24_SIZE + 24u) + (FLIP_CMD_HDR24_SIZE + 24u) + (FLIP_CMD_HDR32_SIZE + 24u));
    CHECK(prop_sz == 20u + (uint32_t)sizeof(pres1_bytes));

    // Exact-size enforcement on AcquirePresent (mismatched sizes fail without consuming active present).
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz - 1u, prop_sz, tmp_upd, tmp_props) != NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz + 1u, prop_sz, tmp_upd, tmp_props) != NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, prop_sz - 1u, tmp_upd, tmp_props) != NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, prop_sz + 1u, tmp_upd, tmp_props) != NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, prop_sz, NULL, tmp_props) != NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, prop_sz, tmp_upd, NULL) != NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, prop_sz, ro_page, tmp_props) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, prop_sz, tmp_upd, ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectConsumerAcquirePresent(
        h_cons, upd_sz, prop_sz, guard_pair + PAGE_STRIDE - 16u, tmp_props) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectConsumerAcquirePresent(
        h_cons, upd_sz, prop_sz, tmp_upd, guard_pair + PAGE_STRIDE - 8u) == NT_STATUS_ACCESS_VIOLATION);

    // First AcquirePresent (aligned buffers) succeeds and emits exact command stream & properties.
    memset(tmp_upd, 0xCC, sizeof(tmp_upd));
    memset(tmp_props, 0xDD, sizeof(tmp_props));
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, prop_sz, tmp_upd, tmp_props) == NT_STATUS_SUCCESS);

    // Verify command stream records: tags 2, 3 (24B header + N) and 4 (32B header + N).
    int saw_tag2 = 0, saw_tag3 = 0, saw_tag4 = 0;
    uint32_t off = 0u;
    while (off < upd_sz) {
        CHECK(off + FLIP_CMD_HDR24_SIZE <= upd_sz);
        uint32_t tag = rd_u32(tmp_upd, off);
        if (tag == FLIP_CMD_ADD_POOL_BUFFER) {
            uint64_t id = rd_u64(tmp_upd, off + 8u);
            uint32_t n = rd_u32(tmp_upd, off + 16u);
            CHECK(id == bid1 && n == 24u);
            CHECK(off + FLIP_CMD_HDR24_SIZE + n <= upd_sz);
            CHECK(check_single_serialized_prop(
                tmp_upd + off + FLIP_CMD_HDR24_SIZE, n, kGuidBufProp, &buf1_val, sizeof(buf1_val)) == 0);
            saw_tag2++;
            off += FLIP_CMD_HDR24_SIZE + n;
        } else if (tag == FLIP_CMD_ADD_CONTENT) {
            uint64_t id = rd_u64(tmp_upd, off + 8u);
            uint32_t n = rd_u32(tmp_upd, off + 16u);
            CHECK(id == cid1 && n == 24u);
            CHECK(off + FLIP_CMD_HDR24_SIZE + n <= upd_sz);
            CHECK(check_single_serialized_prop(
                tmp_upd + off + FLIP_CMD_HDR24_SIZE, n, kGuidContentProp, &cnt1_val, sizeof(cnt1_val)) == 0);
            saw_tag3++;
            off += FLIP_CMD_HDR24_SIZE + n;
        } else if (tag == FLIP_CMD_SET_CONTENT) {
            CHECK(off + FLIP_CMD_HDR32_SIZE <= upd_sz);
            uint64_t cid = rd_u64(tmp_upd, off + 8u);
            uint64_t bid = rd_u64(tmp_upd, off + 16u);
            uint32_t n = rd_u32(tmp_upd, off + 24u);
            CHECK(cid == cid1 && bid == bid1 && n == 24u);
            CHECK(off + FLIP_CMD_HDR32_SIZE + n <= upd_sz);
            CHECK(check_single_serialized_prop(
                tmp_upd + off + FLIP_CMD_HDR32_SIZE, n, kGuidSetProp, &set1_val, sizeof(set1_val)) == 0);
            saw_tag4++;
            off += FLIP_CMD_HDR32_SIZE + n;
        } else {
            CHECK(0 && "unexpected FlipManager command stream tag");
        }
    }
    CHECK(off == upd_sz);
    CHECK(saw_tag2 == 1 && saw_tag3 == 1 && saw_tag4 == 1);
    CHECK(check_single_serialized_prop(
        tmp_props, prop_sz, kGuidPresentProp, pres1_bytes, (uint32_t)sizeof(pres1_bytes)) == 0);

    // Second AcquirePresent (repeatable!) into unaligned buffers with sentinel guard bytes.
    uint8_t u_upd[256];
    uint8_t u_props[64];
    memset(u_upd, 0x7Cu, sizeof(u_upd));
    memset(u_props, 0x8Du, sizeof(u_props));
    CHECK(pNtFlipObjectConsumerAcquirePresent(
        h_cons, upd_sz, prop_sz, u_upd + 1u, u_props + 1u) == NT_STATUS_SUCCESS);
    CHECK(u_upd[0] == 0x7Cu && u_upd[upd_sz + 1u] == 0x7Cu);
    CHECK(u_props[0] == 0x8Du && u_props[prop_sz + 1u] == 0x8Du);
    CHECK(memcmp(u_upd + 1u, tmp_upd, upd_sz) == 0);
    CHECK(memcmp(u_props + 1u, tmp_props, prop_sz) == 0);

    // EndProcessPresent finishes present (and is idempotent); consumer event resets.
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_cons) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_cons) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, prop_sz, tmp_upd, tmp_props) != NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, &upd_sz, &prop_sz) != NT_STATUS_SUCCESS);

    // ConsumerQueryBufferInfo with unaligned input/output + real KMT buffer re-open (twice).
    uint8_t u_bid1[sizeof(uint64_t) + 2u];
    uint8_t u_luid[sizeof(uint64_t) + 2u];
    uint8_t u_res[sizeof(HANDLE) + 2u];
    memset(u_bid1, 0x33u, sizeof(u_bid1));
    memset(u_luid, 0x44u, sizeof(u_luid));
    memset(u_res, 0x55u, sizeof(u_res));
    wr_u64(u_bid1, 1u, bid1);

    CHECK(pNtFlipObjectConsumerQueryBufferInfo(
        h_cons,
        (const uint64_t *)(u_bid1 + 1u),
        (uint64_t *)(u_luid + 1u),
        (HANDLE *)(u_res + 1u)) == NT_STATUS_SUCCESS);
    CHECK(u_luid[0] == 0x44u && u_luid[sizeof(uint64_t) + 1u] == 0x44u);
    CHECK(u_res[0] == 0x55u && u_res[sizeof(HANDLE) + 1u] == 0x55u);
    q_luid = rd_u64(u_luid, 1u);
    memcpy(&q_res, u_res + 1u, sizeof(q_res));
    CHECK(q_luid == adapter_luid);
    CHECK(q_res != NULL);

    CHECK(verify_reopen_buffer(
        pNtGdiDdDDIQueryResourceInfoFromNtHandle,
        pNtGdiDdDDIOpenResourceFromNtHandle,
        pNtGdiDdDDILock2,
        pNtGdiDdDDIUnlock2,
        pNtGdiDdDDIDestroyAllocation2,
        device, q_res, "rt1", "FLIP472-BUF1-PIXELS") == 0);

    // Re-query same pool buffer -> distinct valid NT resource handle that also re-opens cleanly.
    uint64_t q_luid2 = 0u;
    HANDLE q_res2 = NULL;
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, &bid1, &q_luid2, &q_res2) == NT_STATUS_SUCCESS);
    CHECK(q_luid2 == adapter_luid);
    CHECK(q_res2 != NULL && q_res2 != q_res);
    CHECK(verify_reopen_buffer(
        pNtGdiDdDDIQueryResourceInfoFromNtHandle,
        pNtGdiDdDDIOpenResourceFromNtHandle,
        pNtGdiDdDDILock2,
        pNtGdiDdDDIUnlock2,
        pNtGdiDdDDIDestroyAllocation2,
        device, q_res2, "rt1", "FLIP472-BUF1-PIXELS") == 0);
    CHECK(CloseHandle(q_res));
    CHECK(CloseHandle(q_res2));

    // =========================================================================
    // 2. Immediate Completion (current >= waited) + Consumer Hold + Delayed GPU
    //    Return Token Usage Release + Direct AdjustUsageReference(0).
    // =========================================================================
    // End released the update. Retain an explicit hold across the next rebind.
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_cons, (const uint64_t *)(u_bid1 + 1u), 1u) == NT_STATUS_SUCCESS);

    // Producer adds bid2 and switches cid1 -> bid2.
    CHECK(pNtFlipObjectAddPoolBuffer(h_prod, &bid2, h_res2, &adapter_luid, 0u, NULL) == NT_STATUS_SUCCESS);
    HANDLE h_avail2 = NULL;
    CHECK(pNtFlipObjectQueryBufferAvailableEvent(h_prod, &bid2, &h_avail2) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_OBJECT_0);

    CHECK(pNtFlipObjectSetContent(h_prod, &cid1, &bid2, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_TIMEOUT);
    // Consumer still holds bid1 -> avail1 stays nonsignaled.
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);

    // Create Present #2 into unaligned outToken and optionalPresentId -> presentId advances to 2.
    uint8_t u_tok[sizeof(HANDLE) + 2u];
    uint8_t u_pid[sizeof(uint64_t) + 2u];
    memset(u_tok, 0x91u, sizeof(u_tok));
    memset(u_pid, 0xA2u, sizeof(u_pid));
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
        h_prod, NULL, FALSE, FALSE, 0u, NULL,
        (HANDLE *)(u_tok + 1u), (uint64_t *)(u_pid + 1u)) == NT_STATUS_SUCCESS);
    CHECK(u_tok[0] == 0x91u && u_tok[sizeof(HANDLE) + 1u] == 0x91u);
    CHECK(u_pid[0] == 0xA2u && u_pid[sizeof(uint64_t) + 1u] == 0xA2u);
    HANDLE tok2 = NULL;
    memcpy(&tok2, u_tok + 1u, sizeof(tok2));
    uint64_t pid2 = rd_u64(u_pid, 1u);
    CHECK(tok2 != NULL);
    CHECK(pid2 == 2ULL);

    // Submit Present #2 via unaligned packet with waited < current -> immediate completion.
    uint8_t u_pr[PRESENT_REDIRECTED_SIZE + 2u];
    memset(u_pr, 0xB3u, sizeof(u_pr));
    fill_present_redirected(u_pr + 1u, sync_tok, device, kWait1 - 4ULL, tok2);
    CHECK(pNtGdiDdDDIPresentRedirected(u_pr + 1u) == NT_STATUS_SUCCESS);
    CHECK(u_pr[0] == 0xB3u && u_pr[PRESENT_REDIRECTED_SIZE + 1u] == 0xB3u);
    CHECK(*fence_va == kWait1);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_OBJECT_0);
    CHECK(CloseHandle(tok2));
    tok2 = NULL;

    // Consumer processes Present #2: Tag 2 (bid2, 0 props) + Tag 4 (cid1->bid2, 0 props).
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
    CHECK(upd_sz == FLIP_CMD_HDR24_SIZE + FLIP_CMD_HDR32_SIZE);
    CHECK(prop_sz == 0u);
    memset(tmp_upd, 0xEE, sizeof(tmp_upd));
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, 0u, tmp_upd, NULL) == NT_STATUS_SUCCESS);
    saw_tag2 = 0;
    saw_tag4 = 0;
    off = 0u;
    while (off < upd_sz) {
        uint32_t tag = rd_u32(tmp_upd, off);
        if (tag == FLIP_CMD_ADD_POOL_BUFFER) {
            CHECK(off + FLIP_CMD_HDR24_SIZE <= upd_sz);
            CHECK(rd_u64(tmp_upd, off + 8u) == bid2);
            CHECK(rd_u32(tmp_upd, off + 16u) == 0u);
            saw_tag2++;
            off += FLIP_CMD_HDR24_SIZE;
        } else if (tag == FLIP_CMD_SET_CONTENT) {
            CHECK(off + FLIP_CMD_HDR32_SIZE <= upd_sz);
            CHECK(rd_u64(tmp_upd, off + 8u) == cid1);
            CHECK(rd_u64(tmp_upd, off + 16u) == bid2);
            CHECK(rd_u32(tmp_upd, off + 24u) == 0u);
            saw_tag4++;
            off += FLIP_CMD_HDR32_SIZE;
        } else {
            CHECK(0 && "unexpected tag in present #2");
        }
    }
    CHECK(off == upd_sz && saw_tag2 == 1 && saw_tag4 == 1);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_cons) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_TIMEOUT);

    // Consumer content switched to bid2, but explicit consumer hold keeps bid1 busy!
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);

    // Abandoning an unsubmitted return must leave that hold intact.
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_cons, &bid1, &h_ret_tok) == NT_STATUS_SUCCESS);
    CHECK(CloseHandle(h_ret_tok));
    CHECK(*fence_va == kWait1);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);

    // Signal monitored fence via GPU broadcast signal -> completes return token & signals avail1!
    CHECK(signal_fence_gpu2(pNtGdiDdDDISignalSynchronizationObjectFromGpu2, h_ctx, sync_tok, kWait2) == 0);
    CHECK(*fence_va == kWait2);
    CHECK(WaitForSingleObject(h_avail1, 5000u) == WAIT_OBJECT_0);

    // Retain bid2 beyond the next rebind, then release it directly below.
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_cons, &bid2, 1u) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectSetContent(h_prod, &cid1, &bid1, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_TIMEOUT);

    // Present #3 with optionalPresentId == NULL and waited == current (immediate completion).
    HANDLE tok3 = NULL;
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
        h_prod, NULL, FALSE, FALSE, 0u, NULL, &tok3, NULL) == NT_STATUS_SUCCESS);
    CHECK(tok3 != NULL);
    fill_present_redirected(pr_pkt, sync_tok, device, kWait2, tok3);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
    CHECK(*fence_va == kWait2);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_OBJECT_0);
    CHECK(CloseHandle(tok3));
    tok3 = NULL;

    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
    CHECK(upd_sz == FLIP_CMD_HDR32_SIZE && prop_sz == 0u);
    memset(u_upd, 0xD5u, sizeof(u_upd));
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_cons, upd_sz, 0u, u_upd + 1u, NULL) == NT_STATUS_SUCCESS);
    CHECK(u_upd[0] == 0xD5u && u_upd[upd_sz + 1u] == 0xD5u);
    CHECK(rd_u32(u_upd + 1u, 0u) == FLIP_CMD_SET_CONTENT);
    CHECK(rd_u64(u_upd + 1u, 8u) == cid1);
    CHECK(rd_u64(u_upd + 1u, 16u) == bid1);
    CHECK(rd_u32(u_upd + 1u, 24u) == 0u);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_cons) == NT_STATUS_SUCCESS);

    // bid2 still held by explicit AdjustUsageReference(1), then released by AdjustUsageReference(0).
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_cons, &bid2, 0u) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail2, 5000u) == WAIT_OBJECT_0);

    // =========================================================================
    // 3. NtFlipObjectPresentCancel on a real pending delayed present (isolated
    //    FlipManager so no assumption is made about full update discard).
    // =========================================================================
    HANDLE h_cbase = NULL, h_ccons = NULL, h_ccons_ev = NULL, h_cprod = NULL, h_cprod_ev = NULL;
    CHECK(pNtFlipObjectCreate(h_sync, &h_cbase) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectOpen(h_cbase, 0u, &h_ccons, &h_ccons_ev) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectOpen(h_cbase, 1u, &h_cprod, &h_cprod_ev) == NT_STATUS_SUCCESS);

    const uint64_t bid3 = 0x4040ULL;
    const uint64_t cid3 = 0x5050ULL;
    CHECK(pNtFlipObjectAddPoolBuffer(h_cprod, &bid3, h_res3, &adapter_luid, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectAddContent(h_cprod, &cid3, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectSetContent(h_cprod, &cid3, &bid3, 0u, NULL) == NT_STATUS_SUCCESS);

    HANDLE tok_c = NULL;
    uint64_t pid_c = 0u;
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
        h_cprod, NULL, FALSE, FALSE, 0u, NULL, &tok_c, &pid_c) == NT_STATUS_SUCCESS);
    CHECK(tok_c != NULL && pid_c == 1ULL);

    const uint64_t kWait3 = 0x8000000000000030ULL;
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_c);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
    CHECK(*fence_va == kWait2);

    // The optional argument is a QPC target, not an ID. A local consumer
    // must still receive the structural update that is waiting on the fence.
    uint8_t u_pid_c[sizeof(uint64_t) + 2u];
    memset(u_pid_c, 0xE6u, sizeof(u_pid_c));
    wr_u64(u_pid_c, 1u, 0x123456789ULL);
    CHECK(pNtFlipObjectPresentCancel(h_cprod, (const uint64_t *)(u_pid_c + 1u)) == NT_STATUS_SUCCESS);

    CHECK(signal_fence_cpu(pNtGdiDdDDISignalSynchronizationObjectFromCpu, device, sync_tok, kWait3) == 0);
    CHECK(*fence_va == kWait3);
    CHECK(CloseHandle(tok_c));
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_ccons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
    CHECK(upd_sz == 80 && prop_sz == 0);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_ccons) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_ccons, &bid3, 0) == NT_STATUS_SUCCESS);

    // First commit the cleared binding, then queue three discardable updates.
    // Equal targets collapse the first pair. Resetting the target separates
    // the last one. Check both property streams and the event on partial drain.
    for (int i = 0; i < 4; ++i) {
        if (i == 3) CHECK(pNtFlipObjectPresentCancel(h_cprod, NULL) == NT_STATUS_SUCCESS);
        CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
            h_cprod, NULL, FALSE, i != 0, i == 2, i == 2 ? &pres1_prop : NULL,
            &tok_c, &pid_c) == NT_STATUS_SUCCESS);
        CHECK(pid_c == (uint64_t)i + 2);
        fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_c);
        CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
        CHECK(CloseHandle(tok_c));
    }
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_ccons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
    CHECK(upd_sz == 32 && prop_sz == 0);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_ccons, 32, 0, tmp_upd, NULL) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(tmp_upd, 0) == 4 && rd_u64(tmp_upd, 8) == cid3 && rd_u64(tmp_upd, 16) == 0);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_ccons) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_ccons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
    CHECK(upd_sz == 0 && prop_sz == 20 + sizeof(pres1_bytes));
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_ccons, 0, prop_sz, NULL, tmp_props) == NT_STATUS_SUCCESS);
    CHECK(memcmp(tmp_props + 20, pres1_bytes, sizeof(pres1_bytes)) == 0);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_ccons) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_ccons_ev, 0) == WAIT_OBJECT_0);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_ccons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
    CHECK(upd_sz == 0 && prop_sz == 0);
    CHECK(WaitForSingleObject(h_ccons_ev, 0) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_ccons) == NT_STATUS_SUCCESS);
    // A property-only successor still needs the binding from a discarded
    // predecessor. Keep it for two coalesces, then release the producer hold.
    HANDLE h_avail3 = NULL;
    CHECK(pNtFlipObjectQueryBufferAvailableEvent(h_cprod, &bid3, &h_avail3) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectSetContent(h_cprod, &cid3, &bid3, 0, NULL) == NT_STATUS_SUCCESS);
    for (int i = 0; i < 3; ++i) {
        CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
            h_cprod, NULL, i < 2, TRUE, 1, &pres1_prop, &tok_c, NULL) == NT_STATUS_SUCCESS);
        fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_c);
        CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
        CHECK(CloseHandle(tok_c));
    }
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_ccons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
    CHECK(upd_sz == 32 && prop_sz == 20 + sizeof(pres1_bytes));
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_ccons, upd_sz, prop_sz, tmp_upd, tmp_props) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(tmp_upd, 0) == 4 && rd_u64(tmp_upd, 8) == cid3 && rd_u64(tmp_upd, 16) == bid3);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_ccons) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_ccons_ev, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_avail3, 0) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_ccons, &bid3, 0) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail3, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(h_avail3));

    // A retained local consumer can process a surface-bound update. Only
    // Begin applies it. Neither completion nor a failed Begin counts a frame.
    CHECK(pNtFlipObjectDisconnectEndpoint(h_ccons, 0) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectRemoveContent(h_cprod, &cid3) == NT_STATUS_SUCCESS);
    FLIP_PROPERTY_ITEM surf_prop = {
        {0x10,0x68,0xc9,0x13,0xe9,0x4f,0x62,0x47,0x9d,0x34,0x5b,0x7b,0x5a,0x28,0xa5,0xc4},
        8, 0, &surface
    };
    CHECK(pNtFlipObjectAddContent(h_cprod, &cid3, 1, &surf_prop) == NT_STATUS_SUCCESS);
    CHECK(CloseHandle(surface));
    CHECK(pNtFlipObjectSetContent(h_cprod, &cid3, &bid3, 0, NULL) == NT_STATUS_SUCCESS);
    uint64_t target = 42, earlier = 41;
    CHECK(pNtFlipObjectPresentCancel(h_cprod, &earlier) == NT_STATUS_SUCCESS);
    for (int i = 0; i < 3; ++i) {
        if (i == 1) {
            CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
                h_cprod, &earlier, TRUE, FALSE, 0, NULL, &tok_c, NULL) == NT_STATUS_INVALID_PARAMETER);
            CHECK(pNtFlipObjectSetContent(h_cprod, &cid3, &bid3, 0, NULL) == NT_STATUS_SUCCESS);
        }
        if (i == 2) CHECK(pNtFlipObjectSetContent(h_cprod, &cid3, NULL, 0, NULL) == NT_STATUS_SUCCESS);
        CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
            h_cprod, i == 0 ? &target : NULL, TRUE, FALSE, 0, NULL, &tok_c, NULL) == NT_STATUS_SUCCESS);
        fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_c);
        CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
        CHECK(CloseHandle(tok_c));
        if (!i) {
            CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_ccons, (uint32_t *)ro_page, &prop_sz) == NT_STATUS_ACCESS_VIOLATION);
            Sleep(15);
            CHECK(pNtQueryCompositionSurfaceFrameRate(alias, &fps) == NT_STATUS_SUCCESS && fps == 0);
        }
        CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_ccons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
        CHECK(upd_sz == (i == 0 ? 108u : i == 1 ? 0u : 32u) && !prop_sz);
        CHECK(pNtFlipObjectConsumerEndProcessPresent(h_ccons) == NT_STATUS_SUCCESS);
        if (!i) CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_ccons, &bid3, 0) == NT_STATUS_SUCCESS);
        Sleep(20);
        uint8_t raw[6] = {0x61,0,0,0,0,0x62};
        SetLastError(0x417);
        CHECK(pNtQueryCompositionSurfaceFrameRate(alias, (uint32_t *)(raw+1)) == NT_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x417 && raw[0] == 0x61 && raw[5] == 0x62);
        CHECK(rd_u32(raw, 1) > 0 && rd_u32(raw, 1) <= 1000);
        CHECK(pNtQueryCompositionSurfaceFrameRate(idle, &fps) == NT_STATUS_SUCCESS && !fps);
    }
    CHECK(pNtQueryCompositionSurfaceFrameRate(alias, (uint32_t *)(guard_pair + PAGE_STRIDE - 2)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionSurfaceFrameRate(NULL, (uint32_t *)ro_page) == NT_STATUS_ACCESS_VIOLATION);
    fps = 99;
    CHECK(pNtQueryCompositionSurfaceFrameRate(h_ccons, &fps) == NT_STATUS_OBJECT_TYPE_MISMATCH && !fps);
    Sleep(1050);
    CHECK(pNtQueryCompositionSurfaceFrameRate(alias, &fps) == NT_STATUS_SUCCESS && !fps);
    // A queued binding owns one usage reference until the last reader closes.
    HANDLE reader = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), h_ccons, GetCurrentProcess(), &reader,
                          0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(pNtFlipObjectQueryBufferAvailableEvent(h_cprod, &bid3, &h_avail3) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectSetContent(h_cprod, &cid3, &bid3, 0, NULL) == NT_STATUS_SUCCESS);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
        h_cprod, NULL, FALSE, FALSE, 0, NULL, &tok_c, NULL) == NT_STATUS_SUCCESS);
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_c);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
    HANDLE late_return = NULL;
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_ccons, &bid3, &late_return) == NT_STATUS_SUCCESS);
    CHECK(CloseHandle(tok_c) && CloseHandle(h_ccons));
    CHECK(WaitForSingleObject(h_avail3, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(reader));
    CHECK(WaitForSingleObject(h_avail3, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(h_avail3));
    CHECK(pNtQueryCompositionSurfaceFrameRate(alias, &fps) == NT_STATUS_SUCCESS && !fps);
    CHECK(CloseHandle(alias) && CloseHandle(idle));
    CHECK(CloseHandle(h_cprod_ev));
    CHECK(CloseHandle(h_cprod));
    CHECK(CloseHandle(h_ccons_ev));
    CHECK(CloseHandle(h_cbase));
    // Closing the last endpoint disconnects it, but a return operation
    // keeps the manager alive and can still be submitted once.
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, late_return);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_UNSUCCESSFUL);
    CHECK(CloseHandle(late_return));

    // =========================================================================
    // 4. Invalid inputs, access enforcement, foreign handles, fault checks,
    //    and LastError preservation across all 9 syscalls.
    // =========================================================================
    HANDLE foreign_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(foreign_ev != NULL);
    HANDLE dummy_tok = NULL;
    uint64_t dummy_pid = 0u;
    uint64_t bogus_id = 0x999999ULL;

    // 4a. NtTokenManagerCreateFlipObjectTokenHandle negative checks.
    NTSTATUS st = pNtTokenManagerCreateFlipObjectTokenHandle(NULL, NULL, FALSE, FALSE, 0u, NULL, &dummy_tok, &dummy_pid);
    CHECK(st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(GetCurrentProcess(), NULL, FALSE, FALSE, 0u, NULL, &dummy_tok, NULL) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(foreign_ev, NULL, FALSE, FALSE, 0u, NULL, &dummy_tok, NULL) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(h_base, NULL, FALSE, FALSE, 0u, NULL, &dummy_tok, NULL) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(h_cons, NULL, FALSE, FALSE, 0u, NULL, &dummy_tok, NULL) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(h_prod, NULL, FALSE, FALSE, 1u, &pres1_prop, NULL, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(h_prod, NULL, FALSE, FALSE, 1u, &pres1_prop, (HANDLE *)ro_page, NULL) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
        h_prod, NULL, FALSE, FALSE, 1u, &pres1_prop, (HANDLE *)(guard_pair + PAGE_STRIDE - 4u), NULL) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
        h_prod, NULL, FALSE, FALSE, 1u, &pres1_prop, &dummy_tok, (uint64_t *)ro_page) == NT_STATUS_ACCESS_VIOLATION);

    FLIP_PROPERTY_ITEM bad_prop = pres1_prop;
    bad_prop.size = 0u;
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(h_prod, NULL, FALSE, FALSE, 1u, &bad_prop, &dummy_tok, NULL) == NT_STATUS_INVALID_PARAMETER);
    bad_prop.size = 4u;
    bad_prop.data = NULL;
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(h_prod, NULL, FALSE, FALSE, 1u, &bad_prop, &dummy_tok, NULL) == NT_STATUS_INVALID_PARAMETER);

    // 4b. NtTokenManagerCreateFlipObjectReturnTokenHandle negative checks.
    st = pNtTokenManagerCreateFlipObjectReturnTokenHandle(NULL, &bid1, &dummy_tok);
    CHECK(st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(GetCurrentProcess(), &bid1, &dummy_tok) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(foreign_ev, &bid1, &dummy_tok) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_base, &bid1, &dummy_tok) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_prod, &bid1, &dummy_tok) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_cons, NULL, &dummy_tok) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_cons, &bid1, NULL) == NT_STATUS_INVALID_PARAMETER);
    // A failed completion-time lookup is not a submission error.
    HANDLE bogus_ret_tok = NULL;
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_cons, &bogus_id, &bogus_ret_tok) == NT_STATUS_SUCCESS);
    CHECK(bogus_ret_tok != NULL);
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, bogus_ret_tok);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    CHECK(CloseHandle(bogus_ret_tok));
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(foreign_ev, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), &dummy_tok) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_cons, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), &dummy_tok) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtTokenManagerCreateFlipObjectReturnTokenHandle(h_cons, &bid1, (HANDLE *)ro_page) == NT_STATUS_ACCESS_VIOLATION);

    // 4c. NtFlipObjectPresentCancel negative checks.
    st = pNtFlipObjectPresentCancel(NULL, &pid1);
    CHECK(st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectPresentCancel(GetCurrentProcess(), &pid1) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectPresentCancel(foreign_ev, &pid1) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectPresentCancel(h_base, &pid1) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectPresentCancel(h_cons, &pid1) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectPresentCancel(h_prod, NULL) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectPresentCancel(h_prod, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u)) == NT_STATUS_ACCESS_VIOLATION);

    // 4d. NtFlipObjectConsumerBeginProcessPresent / AcquirePresent / EndProcessPresent negative checks.
    st = pNtFlipObjectConsumerBeginProcessPresent(NULL, &upd_sz, &prop_sz);
    CHECK(st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(GetCurrentProcess(), &upd_sz, &prop_sz) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(foreign_ev, &upd_sz, &prop_sz) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_base, &upd_sz, &prop_sz) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_prod, &upd_sz, &prop_sz) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, NULL, &prop_sz) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, &upd_sz, NULL) == NT_STATUS_INVALID_PARAMETER);

    st = pNtFlipObjectConsumerAcquirePresent(NULL, 0u, 0u, NULL, NULL);
    CHECK(st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerAcquirePresent(GetCurrentProcess(), 0u, 0u, NULL, NULL) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerAcquirePresent(foreign_ev, 0u, 0u, NULL, NULL) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_base, 0u, 0u, NULL, NULL) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerAcquirePresent(h_prod, 0u, 0u, NULL, NULL) == NT_STATUS_ACCESS_DENIED);

    st = pNtFlipObjectConsumerEndProcessPresent(NULL);
    CHECK(st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(GetCurrentProcess()) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(foreign_ev) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_base) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_prod) == NT_STATUS_ACCESS_DENIED);

    // 4e. NtFlipObjectConsumerQueryBufferInfo negative checks.
    st = pNtFlipObjectConsumerQueryBufferInfo(NULL, &bid1, &q_luid, &q_res);
    CHECK(st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(GetCurrentProcess(), &bid1, &q_luid, &q_res) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(foreign_ev, &bid1, &q_luid, &q_res) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_base, &bid1, &q_luid, &q_res) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_prod, &bid1, &q_luid, &q_res) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, NULL, &q_luid, &q_res) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, &bid1, NULL, &q_res) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, &bid1, &q_luid, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, &bogus_id, &q_luid, &q_res) != NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), &q_luid, &q_res) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, &bid1, (uint64_t *)ro_page, &q_res) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectConsumerQueryBufferInfo(h_cons, &bid1, &q_luid, (HANDLE *)ro_page) == NT_STATUS_ACCESS_VIOLATION);

    // 4f. NtFlipObjectConsumerAdjustUsageReference negative checks.
    st = pNtFlipObjectConsumerAdjustUsageReference(NULL, &bid1, 1u);
    CHECK(st == NT_STATUS_INVALID_PARAMETER || st == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(GetCurrentProcess(), &bid1, 1u) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(foreign_ev, &bid1, 1u) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_base, &bid1, 1u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_prod, &bid1, 1u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_cons, NULL, 1u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_cons, &bogus_id, 1u) != NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_cons, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), 1u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(foreign_ev, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), 1u) == NT_STATUS_ACCESS_VIOLATION);

    // 4g. NtGdiDdDDIPresentRedirected negative checks (bad packet, model, sync, device, token, non-zero fields).
    CHECK(pNtGdiDdDDIPresentRedirected(NULL) != NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIPresentRedirected(guard_pair + PAGE_STRIDE - 0x100u) != NT_STATUS_SUCCESS);

    // Create a fresh valid token to test invalid PresentRedirected packet fields.
    CHECK(pNtFlipObjectSetContent(h_prod, &cid1, &bid2, 0u, NULL) == NT_STATUS_SUCCESS);
    HANDLE tok_neg = NULL;
    CHECK(pNtTokenManagerCreateFlipObjectTokenHandle(
        h_prod, NULL, FALSE, FALSE, 0u, NULL, &tok_neg, NULL) == NT_STATUS_SUCCESS);
    CHECK(tok_neg != NULL);

    // Wrong Model (not 9).
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_neg);
    wr_u32(pr_pkt, PR_OFF_MODEL, 0u);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    wr_u32(pr_pkt, PR_OFF_MODEL, 7u);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);

    // Invalid device / invalid sync / non-monitored legacy fence.
    fill_present_redirected(pr_pkt, sync_tok, 0u, kWait3, tok_neg);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    fill_present_redirected(pr_pkt, sync_tok, 0xDEADBEEFu, kWait3, tok_neg);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    fill_present_redirected(pr_pkt, 0u, device, kWait3, tok_neg);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    fill_present_redirected(pr_pkt, legacy_sync, device, kWait3, tok_neg);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);

    // Invalid / foreign token handles.
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, NULL);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, INVALID_HANDLE_VALUE);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, foreign_ev);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);

    // Non-zero unsupported fields (+0x28 PresentAtQpc, +0x30 flags, +0x448 Flags, +0x44c source, +0x450 private size).
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_neg);
    wr_u64(pr_pkt, PR_OFF_PRESENT_AT_QPC, 12345ULL);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);

    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_neg);
    wr_u32(pr_pkt, PR_OFF_FLIP_FLAGS, 1u);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);

    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_neg);
    wr_u32(pr_pkt, PR_OFF_FLAGS, 1u);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);

    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_neg);
    wr_u32(pr_pkt, PR_OFF_HSOURCE, res1);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);

    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_neg);
    wr_u32(pr_pkt, PR_OFF_PRIVATE_DATA_SIZE, 16u);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) != NT_STATUS_SUCCESS);

    // None of those rejected calls consumed tok_neg or signaled the fence.
    CHECK(*fence_va == kWait3);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_TIMEOUT);

    // LastError preservation across direct syscalls (success + error).
    SetLastError(0x4720cafeu);
    fill_present_redirected(pr_pkt, sync_tok, device, kWait3, tok_neg);
    CHECK(pNtGdiDdDDIPresentRedirected(pr_pkt) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, (uint32_t *)ro_page, &prop_sz) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectConsumerBeginProcessPresent(h_cons, &upd_sz, &prop_sz) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerEndProcessPresent(h_cons) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerAdjustUsageReference(h_prod, &bid1, 1u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectPresentCancel(h_cons, &pid1) == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x4720cafeu);

    CHECK(CloseHandle(tok_neg));
    CHECK(CloseHandle(foreign_ev));

    // Clean up handles, KMT objects, and VM allocations.
    CHECK(CloseHandle(h_avail2));
    CHECK(CloseHandle(h_avail1));
    CHECK(CloseHandle(h_prod_ev));
    CHECK(CloseHandle(h_prod));
    CHECK(CloseHandle(h_cons_ev));
    CHECK(CloseHandle(h_cons));
    CHECK(CloseHandle(h_base));

    CHECK(CloseHandle(h_res2));
    CHECK(CloseHandle(h_res3));
    CHECK(CloseHandle(h_sync));

    uint8_t dpkt[24];
    memset(dpkt, 0, sizeof(dpkt));
    wr_u32(dpkt, 0u, device);
    wr_u32(dpkt, 4u, res1);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    wr_u32(dpkt, 4u, res2);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    wr_u32(dpkt, 4u, res3);
    CHECK(pNtGdiDdDDIDestroyAllocation2(dpkt) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroySynchronizationObject(&legacy_sync) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroySynchronizationObject(&sync_tok) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroyContext(&h_ctx) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroyDevice(&device) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDICloseAdapter(&ad_info.handle) == NT_STATUS_SUCCESS);

    CHECK(VirtualFree(mem1, 0u, MEM_RELEASE));
    CHECK(VirtualFree(mem2, 0u, MEM_RELEASE));
    CHECK(VirtualFree(mem3, 0u, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));

    puts("PASS zero_flip472");
    return 0;
}
