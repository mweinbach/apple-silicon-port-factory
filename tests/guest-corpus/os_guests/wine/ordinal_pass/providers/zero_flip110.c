// Verified Win64 dynamic guest test for win32u FlipManager syscalls backed by
// win32u/flip110.rs (15 exports):
//   NtFlipObjectCreate, NtFlipObjectOpen, NtFlipObjectDisconnectEndpoint,
//   NtFlipObjectQueryEndpointConnected, NtFlipObjectQueryLostEvent,
//   NtFlipObjectAddPoolBuffer, NtFlipObjectRemovePoolBuffer,
//   NtFlipObjectQueryBufferAvailableEvent, NtFlipObjectAddContent,
//   NtFlipObjectRemoveContent, NtFlipObjectSetContent,
//   NtFlipObjectEnablePresentStatisticsType, NtFlipObjectConsumerPostMessage,
//   NtFlipObjectQueryNextMessageToProducer, NtFlipObjectReadNextMessageToProducer.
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
#define NT_STATUS_INTEGER_OVERFLOW     ((NTSTATUS)0xC0000095L)

#ifndef DUPLICATE_SAME_ACCESS
#define DUPLICATE_SAME_ACCESS 0x00000002u
#endif

#define PAGE_STRIDE 0x4000u

#define COMPOSITIONOBJECT_READ       0x0001u
#define COMPOSITIONOBJECT_ALL_ACCESS 0x0003u

typedef struct {
    uint8_t     guid[16];
    uint32_t    size;
    uint32_t    pad;
    const void *data;
} FLIP_PROPERTY_ITEM;

_Static_assert(sizeof(FLIP_PROPERTY_ITEM) == 32, "FlipPropertyItem size");
_Static_assert(offsetof(FLIP_PROPERTY_ITEM, size) == 16, "size offset");
_Static_assert(offsetof(FLIP_PROPERTY_ITEM, data) == 24, "data offset");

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

typedef NTSTATUS (WINAPI *PFN_NtFlipObjectCreate)(HANDLE, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectOpen)(HANDLE, uint32_t, HANDLE *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectDisconnectEndpoint)(HANDLE, uint32_t);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectQueryEndpointConnected)(HANDLE, uint32_t, uint32_t *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectQueryLostEvent)(HANDLE, HANDLE *);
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
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectEnablePresentStatisticsType)(HANDLE, uint32_t, uint32_t);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectConsumerPostMessage)(HANDLE, uint32_t, const void *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectQueryNextMessageToProducer)(HANDLE, uint32_t *);
typedef NTSTATUS (WINAPI *PFN_NtFlipObjectReadNextMessageToProducer)(HANDLE, uint32_t, void *);

// _GUID_c61fb26f_e968_4c5e_9baa_e64d8c4362a8 (KernelPresentStatisticsType).
static const uint8_t kGuidStatsType[16] = {
    0x6f, 0xb2, 0x1f, 0xc6, 0x68, 0xe9, 0x5e, 0x4c,
    0x9b, 0xaa, 0xe6, 0x4d, 0x8c, 0x43, 0x62, 0xa8
};

// _GUID_13c96810_4fe9_4762_9d34_5b7b5a28a5c4 (FlipContentHCompSurf).
static const uint8_t kGuidCompSurf[16] = {
    0x10, 0x68, 0xc9, 0x13, 0xe9, 0x4f, 0x62, 0x47,
    0x9d, 0x34, 0x5b, 0x7b, 0x5a, 0x28, 0xa5, 0xc4
};

static const uint8_t kGuidPayload[16] = {
    0x21, 0x43, 0x65, 0x87, 0xa9, 0xcb, 0xed, 0x0f,
    0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe
};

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
    CHECK(share_objects(1u, out_res, NULL, 0x10000000u, &h_nt) == NT_STATUS_SUCCESS);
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
    CHECK(share_objects(1u, out_sync, NULL, 0x10000000u, &h_nt) == NT_STATUS_SUCCESS);
    CHECK(h_nt != NULL);
    *out_nt = h_nt;
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);

    BIND(win32u, NtFlipObjectCreate, PFN_NtFlipObjectCreate);
    BIND(win32u, NtFlipObjectOpen, PFN_NtFlipObjectOpen);
    BIND(win32u, NtFlipObjectDisconnectEndpoint, PFN_NtFlipObjectDisconnectEndpoint);
    BIND(win32u, NtFlipObjectQueryEndpointConnected, PFN_NtFlipObjectQueryEndpointConnected);
    BIND(win32u, NtFlipObjectQueryLostEvent, PFN_NtFlipObjectQueryLostEvent);
    BIND(win32u, NtFlipObjectAddPoolBuffer, PFN_NtFlipObjectAddPoolBuffer);
    BIND(win32u, NtFlipObjectRemovePoolBuffer, PFN_NtFlipObjectRemovePoolBuffer);
    BIND(win32u, NtFlipObjectQueryBufferAvailableEvent, PFN_NtFlipObjectQueryBufferAvailableEvent);
    BIND(win32u, NtFlipObjectAddContent, PFN_NtFlipObjectAddContent);
    BIND(win32u, NtFlipObjectRemoveContent, PFN_NtFlipObjectRemoveContent);
    BIND(win32u, NtFlipObjectSetContent, PFN_NtFlipObjectSetContent);
    BIND(win32u, NtFlipObjectEnablePresentStatisticsType, PFN_NtFlipObjectEnablePresentStatisticsType);
    BIND(win32u, NtFlipObjectConsumerPostMessage, PFN_NtFlipObjectConsumerPostMessage);
    BIND(win32u, NtFlipObjectQueryNextMessageToProducer, PFN_NtFlipObjectQueryNextMessageToProducer);
    BIND(win32u, NtFlipObjectReadNextMessageToProducer, PFN_NtFlipObjectReadNextMessageToProducer);

    BIND(win32u, NtGdiDdDDIEnumAdapters2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICloseAdapter, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyDevice, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroyAllocation2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDICreateSynchronizationObject2, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIDestroySynchronizationObject, PFN_Kmt);
    BIND(win32u, NtGdiDdDDIShareObjects, PFN_ShareObjects);
    BIND(win32u, NtCreateCompositionSurfaceHandle, PFN_NtCreateCompositionSurfaceHandle);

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

    // Create live KMT adapter, device, two shared resources, and one shared sync object.
    ADAPTER_INFO ad_info;
    memset(&ad_info, 0, sizeof(ad_info));
    ENUM_ADAPTERS2_DESC ea = {1u, &ad_info};
    CHECK(pNtGdiDdDDIEnumAdapters2(&ea) == NT_STATUS_SUCCESS);
    CHECK(ad_info.handle != 0u);
    uint64_t adapter_luid = ((uint64_t)(uint32_t)ad_info.luid.HighPart << 32)
        | (uint64_t)(uint32_t)ad_info.luid.LowPart;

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

    // 1. Create, endpoint open/query, access enforcement, lost event, and backchannel messages.
    SetLastError(0x1100cafeu);

    HANDLE h_base = NULL;
    CHECK(pNtFlipObjectCreate(h_res1, &h_base) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectCreate(INVALID_HANDLE_VALUE, &h_base) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtFlipObjectCreate(h_sync, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectCreate(h_sync, &h_base) == NT_STATUS_SUCCESS);
    CHECK(h_base != NULL);

    uint32_t connected = 99u;
    CHECK(pNtFlipObjectQueryEndpointConnected(h_base, 0u, &connected) == NT_STATUS_SUCCESS);
    CHECK(connected == 0u);
    CHECK(pNtFlipObjectQueryEndpointConnected(h_base, 1u, &connected) == NT_STATUS_SUCCESS);
    CHECK(connected == 0u);

    // Base handle (0xf0000) cannot perform producer or consumer operations.
    CHECK(pNtFlipObjectDisconnectEndpoint(h_base, 0u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectDisconnectEndpoint(h_base, 1u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_base, 1u, 1u) == NT_STATUS_ACCESS_DENIED);

    HANDLE h_lost = NULL;
    CHECK(pNtFlipObjectQueryLostEvent(h_base, &h_lost) == NT_STATUS_SUCCESS);
    CHECK(h_lost != NULL);
    CHECK(WaitForSingleObject(h_lost, 0u) == WAIT_TIMEOUT);

    HANDLE h_cons = NULL, h_cons_ev = NULL;
    HANDLE h_prod = NULL, h_prod_ev = NULL;
    CHECK(pNtFlipObjectOpen(h_base, 0u, &h_cons, &h_cons_ev) == NT_STATUS_SUCCESS);
    CHECK(h_cons != NULL && h_cons_ev != NULL);
    CHECK(pNtFlipObjectOpen(h_base, 1u, &h_prod, &h_prod_ev) == NT_STATUS_SUCCESS);
    CHECK(h_prod != NULL && h_prod_ev != NULL);

    CHECK(pNtFlipObjectQueryEndpointConnected(h_base, 0u, &connected) == NT_STATUS_SUCCESS);
    CHECK(connected == 1u);
    CHECK(pNtFlipObjectQueryEndpointConnected(h_base, 1u, &connected) == NT_STATUS_SUCCESS);
    CHECK(connected == 1u);
    CHECK(WaitForSingleObject(h_cons_ev, 0u) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);

    // Same-process re-open succeeds and yields distinct handles.
    HANDLE h_prod2 = NULL, h_prod_ev2 = NULL;
    CHECK(pNtFlipObjectOpen(h_base, 1u, &h_prod2, &h_prod_ev2) == NT_STATUS_SUCCESS);
    CHECK(h_prod2 != NULL && h_prod2 != h_prod && h_prod_ev2 != NULL && h_prod_ev2 != h_prod_ev);
    CHECK(CloseHandle(h_prod2));
    CHECK(CloseHandle(h_prod_ev2));

    // Cross-endpoint access rejected.
    uint32_t next_sz = 0u;
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_cons, &next_sz) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_cons, 1u, 1u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectDisconnectEndpoint(h_cons, 1u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectDisconnectEndpoint(h_prod, 0u) == NT_STATUS_ACCESS_DENIED);

    // Empty backchannel returns STATUS_UNSUCCESSFUL.
    uint8_t msg_buf[128];
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod, &next_sz) == NT_STATUS_UNSUCCESSFUL);
    CHECK(pNtFlipObjectReadNextMessageToProducer(h_prod, 24u, msg_buf) == NT_STATUS_UNSUCCESSFUL);

    // Consumer message filtering (types 1..=3): disabled type is dropped without signaling.
    uint32_t kind2 = 2u;
    const uint8_t payload_bytes[6] = {0x10, 0x20, 0x30, 0x40, 0x50, 0x60};
    FLIP_PROPERTY_ITEM msg_items[2];
    memcpy(msg_items[0].guid, kGuidStatsType, 16);
    msg_items[0].size = 4u;
    msg_items[0].pad = 0u;
    msg_items[0].data = &kind2;
    memcpy(msg_items[1].guid, kGuidPayload, 16);
    msg_items[1].size = sizeof(payload_bytes);
    msg_items[1].pad = 0u;
    msg_items[1].data = payload_bytes;

    CHECK(pNtFlipObjectConsumerPostMessage(h_prod, 2u, msg_items) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectConsumerPostMessage(h_cons, 2u, msg_items) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod, &next_sz) == NT_STATUS_UNSUCCESSFUL);

    // Invalid stats types rejected; enabling type 2 permits real delivery (no synthetic messages).
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_prod, 0u, 1u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_prod, 4u, 1u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_prod, 2u, 1u) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);

    CHECK(pNtFlipObjectConsumerPostMessage(h_cons, 2u, msg_items) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_OBJECT_0);
    CHECK(pNtFlipObjectConsumerPostMessage(h_cons, 1u, msg_items) == NT_STATUS_SUCCESS);

    uint32_t expected_sz = (20u + 4u) + (20u + (uint32_t)sizeof(payload_bytes));
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod, &next_sz) == NT_STATUS_SUCCESS);
    CHECK(next_sz == expected_sz);

    // Read into unaligned buffer with sentinel guard bytes.
    uint8_t u_msg[128];
    memset(u_msg, 0x5Au, sizeof(u_msg));
    CHECK(pNtFlipObjectReadNextMessageToProducer(h_prod, expected_sz, u_msg + 1) == NT_STATUS_SUCCESS);
    CHECK(u_msg[0] == 0x5Au && u_msg[expected_sz + 1u] == 0x5Au);
    CHECK(memcmp(u_msg + 1, kGuidStatsType, 16) == 0);
    uint32_t wire_len = 0u, wire_kind = 0u;
    memcpy(&wire_len, u_msg + 17, 4);
    memcpy(&wire_kind, u_msg + 21, 4);
    CHECK(wire_len == 4u && wire_kind == 2u);
    CHECK(memcmp(u_msg + 25, kGuidPayload, 16) == 0);
    memcpy(&wire_len, u_msg + 41, 4);
    CHECK(wire_len == sizeof(payload_bytes));
    CHECK(memcmp(u_msg + 45, payload_bytes, sizeof(payload_bytes)) == 0);

    // Second message remains queued -> event still signaled; mismatched size dequeues & drains.
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_OBJECT_0);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod, &next_sz) == NT_STATUS_SUCCESS);
    CHECK(next_sz == 24u);
    CHECK(pNtFlipObjectReadNextMessageToProducer(h_prod, 16u, msg_buf) == NT_STATUS_INVALID_PARAMETER);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_prod, &next_sz) == NT_STATUS_UNSUCCESSFUL);

    // Disabling type 2 stops further messages.
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_prod, 2u, 0u) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerPostMessage(h_cons, 1u, msg_items) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);

    // 2. Pool buffers, content binding, and waitable buffer-availability transitions.
    uint64_t buf1 = 0x101ull, buf2 = 0x202ull;
    uint64_t cid1 = 0x1001ull, cid2 = 0x1002ull;

    CHECK(pNtFlipObjectAddPoolBuffer(h_cons, &buf1, h_res1, &adapter_luid, 0u, NULL) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectAddPoolBuffer(h_prod, &buf1, h_sync, &adapter_luid, 0u, NULL) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectAddPoolBuffer(h_prod, &buf1, h_res1, &adapter_luid, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectAddPoolBuffer(h_prod, &buf1, h_res1, &adapter_luid, 0u, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectAddPoolBuffer(h_prod, &buf2, h_res2, &adapter_luid, 0u, NULL) == NT_STATUS_SUCCESS);

    HANDLE h_avail1 = NULL, h_avail2 = NULL;
    CHECK(pNtFlipObjectQueryBufferAvailableEvent(h_prod, &buf1, &h_avail1) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectQueryBufferAvailableEvent(h_prod, &buf2, &h_avail2) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_OBJECT_0);

    CHECK(pNtFlipObjectAddContent(h_prod, &cid1, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectAddContent(h_prod, &cid1, 0u, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectAddContent(h_prod, &cid2, 0u, NULL) == NT_STATUS_SUCCESS);

    // Binding buf1 resets avail1 and blocks concurrent binding of busy buf1 to cid2.
    CHECK(pNtFlipObjectSetContent(h_prod, &cid1, &buf1, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectSetContent(h_prod, &cid2, &buf1, 0u, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectSetContent(h_prod, &cid1, NULL, 0u, NULL) == NT_STATUS_INVALID_PARAMETER);

    // Rebinding cid1 -> buf2 signals avail1 and resets avail2.
    CHECK(pNtFlipObjectSetContent(h_prod, &cid1, &buf2, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_TIMEOUT);

    // Removing cid1 releases buf2 -> avail2 signaled.
    CHECK(pNtFlipObjectRemoveContent(h_prod, &cid1) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_OBJECT_0);
    CHECK(pNtFlipObjectRemoveContent(h_prod, &cid1) == NT_STATUS_INVALID_PARAMETER);

    // Bind buf2 to cid2, then remove pool buffer buf2 -> unbinds cid2 and signals avail2.
    CHECK(pNtFlipObjectSetContent(h_prod, &cid2, &buf2, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectRemovePoolBuffer(h_prod, &buf2) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail2, 0u) == WAIT_OBJECT_0);
    CHECK(pNtFlipObjectRemovePoolBuffer(h_prod, &buf2) == NT_STATUS_INVALID_PARAMETER);

    // 3. Composition surface content (FlipContentHCompSurf) + consumer disconnect interaction.
    HANDLE h_surf_ro = NULL, h_surf_rw = NULL;
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_READ, &h_surf_ro) == NT_STATUS_SUCCESS);
    CHECK(pNtCreateCompositionSurfaceHandle(0, COMPOSITIONOBJECT_ALL_ACCESS, &h_surf_rw) == NT_STATUS_SUCCESS);

    uint64_t surf_ro_u64 = (uint64_t)(uintptr_t)h_surf_ro;
    uint64_t surf_rw_u64 = (uint64_t)(uintptr_t)h_surf_rw;
    FLIP_PROPERTY_ITEM surf_item;
    memcpy(surf_item.guid, kGuidCompSurf, 16);
    surf_item.size = 8u;
    surf_item.pad = 0u;

    uint64_t cid_dwm = 0x2001ull;
    // Read-only surface rejected.
    surf_item.data = &surf_ro_u64;
    CHECK(pNtFlipObjectAddContent(h_prod, &cid_dwm, 1u, &surf_item) == NT_STATUS_ACCESS_DENIED);
    // Writable surface rejected while non-DWM consumer is connected.
    surf_item.data = &surf_rw_u64;
    CHECK(pNtFlipObjectAddContent(h_prod, &cid_dwm, 1u, &surf_item) == NT_STATUS_ACCESS_DENIED);

    // Disconnect consumer -> consumer_connected becomes 0 -> DWM-bound AddContent succeeds!
    CHECK(pNtFlipObjectDisconnectEndpoint(h_cons, 0u) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectQueryEndpointConnected(h_base, 0u, &connected) == NT_STATUS_SUCCESS);
    CHECK(connected == 0u);
    CHECK(pNtFlipObjectAddContent(h_prod, &cid_dwm, 1u, &surf_item) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectQueryEndpointConnected(h_base, 0u, &connected) == NT_STATUS_SUCCESS);
    CHECK(connected == 1u);

    // Non-DWM consumer open is now rejected with STATUS_ACCESS_DENIED.
    HANDLE h_tmp_ep = NULL, h_tmp_ev = NULL;
    CHECK(pNtFlipObjectOpen(h_base, 0u, &h_tmp_ep, &h_tmp_ev) == NT_STATUS_ACCESS_DENIED);

    // On DWM-bound FlipManager, NULL pool_buffer_id unbinds content and signals avail1.
    CHECK(pNtFlipObjectSetContent(h_prod, &cid_dwm, &buf1, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectSetContent(h_prod, &cid_dwm, NULL, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_OBJECT_0);

    // 4. Last-handle kernel lifetime: DuplicateHandle preserves state; closing last handle cleans up.
    CHECK(pNtFlipObjectSetContent(h_prod, &cid_dwm, &buf1, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_prod, 2u, 1u) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerPostMessage(h_cons, 1u, msg_items) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_OBJECT_0);

    HANDLE h_dup = NULL;
    HANDLE cur_proc = GetCurrentProcess();
    CHECK(DuplicateHandle(cur_proc, h_prod, cur_proc, &h_dup, 0u, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(CloseHandle(h_base));
    CHECK(CloseHandle(h_cons));
    CHECK(CloseHandle(h_prod));
    // Still alive via h_dup: buffer still busy and message still signaled.
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_OBJECT_0);
    // Close last FlipManager handle -> producer disconnect releases buf1 and resets producer_event.
    CHECK(CloseHandle(h_dup));
    CHECK(WaitForSingleObject(h_avail1, 0u) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_prod_ev, 0u) == WAIT_TIMEOUT);
    CHECK(pNtFlipObjectQueryEndpointConnected(h_dup, 1u, &connected) == NT_STATUS_INVALID_HANDLE);

    CHECK(CloseHandle(h_surf_ro));
    CHECK(CloseHandle(h_surf_rw));
    CHECK(CloseHandle(h_avail1));
    CHECK(CloseHandle(h_avail2));
    CHECK(CloseHandle(h_prod_ev));
    CHECK(CloseHandle(h_cons_ev));
    CHECK(CloseHandle(h_lost));

    // 5. Unaligned inputs/outputs, guard pages (0x4000 stride), RO pages, overflow & foreign handles.
    uint8_t u_h[sizeof(HANDLE) + 2];
    memset(u_h, 0xABu, sizeof(u_h));
    CHECK(pNtFlipObjectCreate(NULL, (HANDLE *)(u_h + 1)) == NT_STATUS_SUCCESS);
    CHECK(u_h[0] == 0xABu && u_h[sizeof(HANDLE) + 1] == 0xABu);
    HANDLE h_u = NULL;
    memcpy(&h_u, u_h + 1, sizeof(h_u));
    CHECK(h_u != NULL);

    uint8_t u_ep[sizeof(HANDLE) + 2], u_ev[sizeof(HANDLE) + 2];
    memset(u_ep, 0xCDu, sizeof(u_ep));
    memset(u_ev, 0xEFu, sizeof(u_ev));
    CHECK(pNtFlipObjectOpen(h_u, 1u, (HANDLE *)(u_ep + 1), (HANDLE *)(u_ev + 1)) == NT_STATUS_SUCCESS);
    CHECK(u_ep[0] == 0xCDu && u_ep[sizeof(HANDLE) + 1] == 0xCDu);
    CHECK(u_ev[0] == 0xEFu && u_ev[sizeof(HANDLE) + 1] == 0xEFu);
    HANDLE h_up = NULL, h_upev = NULL;
    memcpy(&h_up, u_ep + 1, sizeof(h_up));
    memcpy(&h_upev, u_ev + 1, sizeof(h_upev));

    uint8_t u_conn[sizeof(uint32_t) + 2];
    memset(u_conn, 0x77u, sizeof(u_conn));
    CHECK(pNtFlipObjectQueryEndpointConnected(h_u, 1u, (uint32_t *)(u_conn + 1)) == NT_STATUS_SUCCESS);
    CHECK(u_conn[0] == 0x77u && u_conn[sizeof(uint32_t) + 1] == 0x77u);
    memcpy(&connected, u_conn + 1, sizeof(connected));
    CHECK(connected == 1u);

    // Unaligned u64 IDs and unaligned FlipPropertyItem array.
    uint8_t u_id[sizeof(uint64_t) + 2];
    uint64_t raw_id = 0x5555ull;
    memcpy(u_id + 1, &raw_id, sizeof(raw_id));
    uint8_t u_item[sizeof(FLIP_PROPERTY_ITEM) + 2];
    memcpy(u_item + 1, &msg_items[1], sizeof(FLIP_PROPERTY_ITEM));
    CHECK(pNtFlipObjectAddContent(h_up, (const uint64_t *)(u_id + 1), 1u, u_item + 1) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectRemoveContent(h_up, (const uint64_t *)(u_id + 1)) == NT_STATUS_SUCCESS);

    // Guard-straddling and read-only pages -> STATUS_ACCESS_VIOLATION.
    CHECK(pNtFlipObjectCreate(NULL, (HANDLE *)(guard_pair + PAGE_STRIDE - 4u)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectCreate(NULL, (HANDLE *)ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectOpen(h_u, 0u, (HANDLE *)(guard_pair + PAGE_STRIDE - 4u), &h_tmp_ev) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectOpen(h_u, 0u, &h_tmp_ep, (HANDLE *)(guard_pair + PAGE_STRIDE - 4u)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectQueryEndpointConnected(h_u, 0u, &connected) == NT_STATUS_SUCCESS);
    CHECK(connected == 0u);
    CHECK(pNtFlipObjectQueryEndpointConnected(h_u, 1u, (uint32_t *)(guard_pair + PAGE_STRIDE - 2u)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectQueryLostEvent(h_u, (HANDLE *)(guard_pair + PAGE_STRIDE - 4u)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectAddPoolBuffer(h_up, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), h_res1, &adapter_luid, 0u, NULL) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectAddPoolBuffer(h_up, &buf1, h_res1, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), 0u, NULL) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectRemovePoolBuffer(h_up, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectQueryBufferAvailableEvent(h_up, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), &h_tmp_ev) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectAddContent(h_up, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), 0u, NULL) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectRemoveContent(h_up, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectSetContent(h_up, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4u), NULL, 0u, NULL) == NT_STATUS_ACCESS_VIOLATION);

    // Guard-straddling property item array and payload pointer -> STATUS_ACCESS_VIOLATION.
    CHECK(pNtFlipObjectAddContent(h_up, &cid1, 1u, guard_pair + PAGE_STRIDE - 16u) == NT_STATUS_ACCESS_VIOLATION);
    FLIP_PROPERTY_ITEM guard_payload_item = msg_items[1];
    guard_payload_item.size = 8u;
    guard_payload_item.data = guard_pair + PAGE_STRIDE - 4u;
    CHECK(pNtFlipObjectAddContent(h_up, &cid1, 1u, &guard_payload_item) == NT_STATUS_ACCESS_VIOLATION);

    // Guard-straddling message query and read outputs.
    HANDLE h_uc = NULL, h_ucev = NULL;
    CHECK(pNtFlipObjectOpen(h_u, 0u, &h_uc, &h_ucev) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_up, 2u, 1u) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectConsumerPostMessage(h_uc, 1u, msg_items) == NT_STATUS_SUCCESS);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_up, (uint32_t *)(guard_pair + PAGE_STRIDE - 2u)) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtFlipObjectReadNextMessageToProducer(h_up, 24u, guard_pair + PAGE_STRIDE - 12u) == NT_STATUS_ACCESS_VIOLATION);

    // Zero-size property item, NULL data, and count overflow.
    FLIP_PROPERTY_ITEM bad_item = msg_items[0];
    bad_item.size = 0u;
    CHECK(pNtFlipObjectAddContent(h_up, &cid1, 1u, &bad_item) == NT_STATUS_INVALID_PARAMETER);
    bad_item.size = 4u;
    bad_item.data = NULL;
    CHECK(pNtFlipObjectAddContent(h_up, &cid1, 1u, &bad_item) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectAddContent(h_up, &cid1, 0x10000000u, ro_page) == NT_STATUS_INTEGER_OVERFLOW);

    // Foreign handle -> STATUS_OBJECT_TYPE_MISMATCH.
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(pNtFlipObjectOpen(ev, 0u, &h_tmp_ep, &h_tmp_ev) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectQueryEndpointConnected(ev, 0u, &connected) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectQueryLostEvent(ev, &h_tmp_ev) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtFlipObjectDisconnectEndpoint(ev, 1u) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(CloseHandle(ev));

    // LastError is preserved across NtFlipObject* success and error paths.
    SetLastError(0x1100cafeu);
    CHECK(pNtFlipObjectQueryEndpointConnected(h_u, 1u, &connected) == NT_STATUS_SUCCESS);
    CHECK(connected == 1u);
    CHECK(pNtFlipObjectQueryNextMessageToProducer(h_up, &next_sz) == NT_STATUS_UNSUCCESSFUL);
    CHECK(pNtFlipObjectEnablePresentStatisticsType(h_up, 99u, 1u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtFlipObjectDisconnectEndpoint(h_up, 0u) == NT_STATUS_ACCESS_DENIED);
    CHECK(pNtFlipObjectQueryLostEvent(h_u, (HANDLE *)ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == 0x1100cafeu);

    CHECK(CloseHandle(h_ucev));
    CHECK(CloseHandle(h_uc));
    CHECK(CloseHandle(h_upev));
    CHECK(CloseHandle(h_up));
    CHECK(CloseHandle(h_u));

    // Clean up KMT objects and VM allocations.
    CHECK(CloseHandle(h_res1));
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

    puts("PASS zero_flip110");
    return 0;
}
