// Verified Win64 dynamic guest test for guest-local WDDM display enumeration
// and display-child polling syscalls (win32u/kmt/children485.rs):
//   - NtGdiDdDDIDDisplayEnum
//   - NtGdiDdDDIPollDisplayChildren
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

typedef LONG NTSTATUS;
typedef NTSTATUS (WINAPI *PFN_KmtMut)(void *);
typedef NTSTATUS (WINAPI *PFN_KmtConst)(const void *);
typedef LONG (WINAPI *PFN_DisplayConfigGetDeviceInfo)(void *);
typedef LONG (WINAPI *PFN_DisplayConfigSetDeviceInfo)(const void *);

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define NT_STATUS_SUCCESS                       ((NTSTATUS)0x00000000L)
#define NT_STATUS_GRAPHICS_POLLING_TOO_FREQUENT ((NTSTATUS)0x401E0439L)
#define NT_STATUS_INVALID_PARAMETER             ((NTSTATUS)0xC000000DL)
#define NT_STATUS_BUFFER_TOO_SMALL              ((NTSTATUS)0xC0000023L)

#define PAGE_STRIDE 0x4000u

#define DDISPLAY_ENUM_SIZE         0x20u
#define DDISPLAY_ADAPTER_INFO_SIZE 0x238u
#define DDISPLAY_TARGET_INFO_SIZE  0x440u
#define POLL_DISPLAY_CHILDREN_SIZE 0x08u

#define DDISPLAY_TARGET_FLAG_CONNECTED    0x01u
#define DDISPLAY_TARGET_FLAG_VIRTUAL_MODE 0x06u

#define POLL_NON_DESTRUCTIVE_ONLY 0x01u
#define POLL_SYNCHRONOUS_POLLING  0x02u
#define POLL_DISABLE_MODE_RESET   0x04u
#define POLL_ALL_ADAPTERS         0x08u
#define POLL_INTERRUPTIBLE        0x10u

#define DC_GET_TARGET_NAME              2u
#define DC_GET_ADAPTER_NAME             4u
#define DC_GET_SUPPORT_VIRTUAL_RES      7u
#define DC_SET_SUPPORT_VIRTUAL_RES      8u

typedef struct {
    uint32_t NumAdaptersOut;
    uint32_t NumAdaptersIn;
    void    *pAdapters;
    uint32_t NumTargetsOut;
    uint32_t NumTargetsIn;
    void    *pTargets;
} D3DKMT_DDISPLAY_ENUM_PKT;

_Static_assert(sizeof(D3DKMT_DDISPLAY_ENUM_PKT) == DDISPLAY_ENUM_SIZE, "DDISPLAY_ENUM size");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ENUM_PKT, NumAdaptersOut) == 0x00u, "NumAdaptersOut off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ENUM_PKT, NumAdaptersIn) == 0x04u, "NumAdaptersIn off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ENUM_PKT, pAdapters) == 0x08u, "pAdapters off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ENUM_PKT, NumTargetsOut) == 0x10u, "NumTargetsOut off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ENUM_PKT, NumTargetsIn) == 0x14u, "NumTargetsIn off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ENUM_PKT, pTargets) == 0x18u, "pTargets off");

typedef struct {
    uint64_t AdapterLuid;
    uint64_t PairedRenderAdapterLuid;
    uint16_t DeviceName[260];
    uint32_t DriverVersion;
    uint32_t NumVidPnSources;
    uint32_t VendorId;
    uint32_t DeviceId;
    uint32_t SubVendorId;
    uint32_t SubSystemId;
    uint32_t RevisionId;
    uint32_t Flags;
} D3DKMT_DDISPLAY_ADAPTER_REC;

_Static_assert(sizeof(D3DKMT_DDISPLAY_ADAPTER_REC) == DDISPLAY_ADAPTER_INFO_SIZE, "AdapterRec size");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ADAPTER_REC, DeviceName) == 0x010u, "DeviceName off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ADAPTER_REC, DriverVersion) == 0x218u, "DriverVersion off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ADAPTER_REC, NumVidPnSources) == 0x21Cu, "NumVidPnSources off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ADAPTER_REC, VendorId) == 0x220u, "VendorId off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_ADAPTER_REC, Flags) == 0x234u, "Adapter Flags off");

typedef struct {
    uint64_t AdapterLuid;
    uint32_t VidPnTargetId;
    uint16_t MonitorId[260];
    uint16_t MonitorDevicePath[260];
    uint32_t UsageClass;
    uint32_t MonitorType;
    uint32_t ParentTargetId;
    uint32_t JoinedTargetId;
    uint32_t ConnectionId;
    uint32_t HpdAwareness;
    uint32_t NativeOrientation;
    uint32_t PhysicalOrientation;
    uint32_t Flags;
} D3DKMT_DDISPLAY_TARGET_REC;

_Static_assert(sizeof(D3DKMT_DDISPLAY_TARGET_REC) == DDISPLAY_TARGET_INFO_SIZE, "TargetRec size");
_Static_assert(offsetof(D3DKMT_DDISPLAY_TARGET_REC, VidPnTargetId) == 0x008u, "VidPnTargetId off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_TARGET_REC, MonitorId) == 0x00Cu, "MonitorId off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_TARGET_REC, MonitorDevicePath) == 0x214u, "MonitorDevicePath off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_TARGET_REC, UsageClass) == 0x41Cu, "UsageClass off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_TARGET_REC, MonitorType) == 0x420u, "MonitorType off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_TARGET_REC, ConnectionId) == 0x42Cu, "ConnectionId off");
_Static_assert(offsetof(D3DKMT_DDISPLAY_TARGET_REC, Flags) == 0x43Cu, "Target Flags off");

typedef struct {
    uint32_t hAdapter;
    uint32_t Flags;
} D3DKMT_POLLDISPLAYCHILDREN_PKT;

_Static_assert(sizeof(D3DKMT_POLLDISPLAYCHILDREN_PKT) == POLL_DISPLAY_CHILDREN_SIZE, "Poll size");
_Static_assert(offsetof(D3DKMT_POLLDISPLAYCHILDREN_PKT, hAdapter) == 0x00u, "hAdapter off");
_Static_assert(offsetof(D3DKMT_POLLDISPLAYCHILDREN_PKT, Flags) == 0x04u, "Flags off");

typedef struct {
    uint32_t hAdapter;
    uint32_t LuidLow;
    uint32_t LuidHigh;
    uint32_t NumOfSources;
    uint32_t bPresentMoveRegionsPreferred;
} ADAPTER_INFO_20;

typedef struct {
    uint32_t NumAdapters;
    uint32_t Pad;
    ADAPTER_INFO_20 *pAdapters;
} ENUM_ADAPTERS2_PKT;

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

int main(void) {
    HMODULE win32u = LoadLibraryA("win32u.dll");
    HMODULE user32 = LoadLibraryA("user32.dll");
    CHECK(win32u != NULL);
    CHECK(user32 != NULL);

    BIND(win32u, NtGdiDdDDIDDisplayEnum, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDIPollDisplayChildren, PFN_KmtConst);
    BIND(win32u, NtGdiDdDDIEnumAdapters2, PFN_KmtMut);
    BIND(win32u, NtGdiDdDDICloseAdapter, PFN_KmtConst);
    BIND(user32, DisplayConfigGetDeviceInfo, PFN_DisplayConfigGetDeviceInfo);
    BIND(user32, DisplayConfigSetDeviceInfo, PFN_DisplayConfigSetDeviceInfo);

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    CHECK(guard_pair != NULL);

    DWORD old_prot = 0u;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // 1. Negative memory, alignment, and LastError checks.
    SetLastError(0x13572468u);
    CHECK(pNtGdiDdDDIDDisplayEnum(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIDDisplayEnum(ro_page) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIDDisplayEnum(guard_pair + PAGE_STRIDE - 0x10u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIPollDisplayChildren(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIPollDisplayChildren(guard_pair + PAGE_STRIDE - 4u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x13572468u);

    uint8_t aligned_ad[DDISPLAY_ADAPTER_INFO_SIZE + 8u];
    uint8_t aligned_tg[DDISPLAY_TARGET_INFO_SIZE * 4u + 8u];
    uint8_t *ad_base = (uint8_t *)(((uintptr_t)aligned_ad + 7u) & ~(uintptr_t)7u);
    uint8_t *tg_base = (uint8_t *)(((uintptr_t)aligned_tg + 7u) & ~(uintptr_t)7u);

    D3DKMT_DDISPLAY_ENUM_PKT bad_enum;
    memset(&bad_enum, 0, sizeof(bad_enum));
    bad_enum.NumAdaptersIn = 1u;
    bad_enum.pAdapters = NULL;
    CHECK(pNtGdiDdDDIDDisplayEnum(&bad_enum) == NT_STATUS_INVALID_PARAMETER);

    memset(&bad_enum, 0, sizeof(bad_enum));
    bad_enum.NumAdaptersIn = 1u;
    bad_enum.pAdapters = ad_base + 1u; // misaligned
    CHECK(pNtGdiDdDDIDDisplayEnum(&bad_enum) == NT_STATUS_INVALID_PARAMETER);

    memset(&bad_enum, 0, sizeof(bad_enum));
    bad_enum.NumTargetsIn = 1u;
    bad_enum.pTargets = tg_base + 2u; // misaligned
    CHECK(pNtGdiDdDDIDDisplayEnum(&bad_enum) == NT_STATUS_INVALID_PARAMETER);

    memset(&bad_enum, 0, sizeof(bad_enum));
    bad_enum.NumTargetsIn = 1u;
    bad_enum.pTargets = ro_page; // read-only
    CHECK(pNtGdiDdDDIDDisplayEnum(&bad_enum) == NT_STATUS_INVALID_PARAMETER);

    memset(&bad_enum, 0, sizeof(bad_enum));
    bad_enum.NumAdaptersIn = 0xFFFFFFFFu;
    bad_enum.pAdapters = ad_base;
    CHECK(pNtGdiDdDDIDDisplayEnum(&bad_enum) == NT_STATUS_INVALID_PARAMETER);

    // 2. Discover live guest adapter via NtGdiDdDDIEnumAdapters2.
    ADAPTER_INFO_20 ad2_list[4];
    memset(ad2_list, 0, sizeof(ad2_list));
    ENUM_ADAPTERS2_PKT enum2;
    enum2.NumAdapters = 4u;
    enum2.Pad = 0u;
    enum2.pAdapters = ad2_list;
    CHECK(pNtGdiDdDDIEnumAdapters2(&enum2) == NT_STATUS_SUCCESS);
    CHECK(enum2.NumAdapters >= 1u);
    uint32_t h_adapter = ad2_list[0].hAdapter;
    uint64_t live_luid = (uint64_t)ad2_list[0].LuidLow | ((uint64_t)ad2_list[0].LuidHigh << 32u);
    uint32_t live_sources = ad2_list[0].NumOfSources;
    CHECK(h_adapter != 0u);
    CHECK(live_luid != 0u);
    CHECK(live_sources >= 1u);

    // 3. NtGdiDdDDIDDisplayEnum two-phase sizing and partial-buffer canary preservation.
    D3DKMT_DDISPLAY_ENUM_PKT de;
    memset(&de, 0, sizeof(de));
    CHECK(pNtGdiDdDDIDDisplayEnum(&de) == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(de.NumAdaptersOut == 1u);
    CHECK(de.NumTargetsOut == live_sources);

    memset(ad_base, 0xA5, DDISPLAY_ADAPTER_INFO_SIZE);
    memset(&de, 0, sizeof(de));
    de.NumAdaptersIn = 1u;
    de.pAdapters = ad_base;
    de.NumTargetsIn = 0u;
    de.pTargets = NULL;
    CHECK(pNtGdiDdDDIDDisplayEnum(&de) == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(de.NumAdaptersOut == 1u);
    CHECK(de.NumTargetsOut == live_sources);
    CHECK(ad_base[0] == 0xA5u && ad_base[DDISPLAY_ADAPTER_INFO_SIZE - 1u] == 0xA5u);

    // 4. Full enumeration with an unaligned header (+1) and cross-check vs CCD.
    size_t tg_alloc_bytes = (size_t)live_sources * DDISPLAY_TARGET_INFO_SIZE;
    uint8_t *live_tg = (uint8_t *)VirtualAlloc(NULL, tg_alloc_bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(live_tg != NULL);

    uint8_t unaligned_hdr[DDISPLAY_ENUM_SIZE + 4u];
    memset(unaligned_hdr, 0, sizeof(unaligned_hdr));
    D3DKMT_DDISPLAY_ENUM_PKT req;
    memset(&req, 0, sizeof(req));
    req.NumAdaptersIn = 1u;
    req.pAdapters = ad_base;
    req.NumTargetsIn = live_sources;
    req.pTargets = live_tg;
    memcpy(unaligned_hdr + 1u, &req, sizeof(req));
    SetLastError(0x13572468u);
    CHECK(pNtGdiDdDDIDDisplayEnum(unaligned_hdr + 1u) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x13572468u);
    memcpy(&req, unaligned_hdr + 1u, sizeof(req));
    CHECK(req.NumAdaptersOut == 1u);
    CHECK(req.NumTargetsOut == live_sources);

    D3DKMT_DDISPLAY_ADAPTER_REC ad_rec;
    memcpy(&ad_rec, ad_base, sizeof(ad_rec));
    CHECK(ad_rec.AdapterLuid == live_luid);
    CHECK(ad_rec.PairedRenderAdapterLuid == 0u);
    CHECK(ad_rec.DriverVersion == 3200u);
    CHECK(ad_rec.NumVidPnSources == live_sources);
    CHECK(ad_rec.VendorId != 0u);
    CHECK(ad_rec.DeviceId != 0u);
    CHECK(ad_rec.RevisionId != 0u);
    CHECK((ad_rec.Flags & 0x0Fu) == 0x0Fu);

    // Cross-check adapter device path with DisplayConfigGetDeviceInfo(GET_ADAPTER_NAME).
    _Alignas(8) uint8_t ccd_ad[276];
    memset(ccd_ad, 0, sizeof(ccd_ad));
    wr_u32(ccd_ad, 0u, DC_GET_ADAPTER_NAME);
    wr_u32(ccd_ad, 4u, (uint32_t)sizeof(ccd_ad));
    wr_u64(ccd_ad, 8u, live_luid);
    CHECK(pDisplayConfigGetDeviceInfo(ccd_ad) == 0L);
    CHECK(wcscmp((const wchar_t *)ad_rec.DeviceName, (const wchar_t *)(ccd_ad + 20u)) == 0);

    // Cross-check target 0 with DisplayConfigGetDeviceInfo(GET_TARGET_NAME).
    D3DKMT_DDISPLAY_TARGET_REC tg_rec;
    memcpy(&tg_rec, live_tg, sizeof(tg_rec));
    CHECK(tg_rec.AdapterLuid == live_luid);
    CHECK(tg_rec.VidPnTargetId == 0u);
    CHECK(wcscmp((const wchar_t *)tg_rec.MonitorId, L"APP0001_UID1") == 0);
    CHECK(tg_rec.UsageClass == 0u);
    CHECK(tg_rec.MonitorType == 1u);
    CHECK(tg_rec.ParentTargetId == 0xFFFFFFFFu);
    CHECK(tg_rec.JoinedTargetId == 0xFFFFFFFFu);
    CHECK(tg_rec.ConnectionId != 0u);
    CHECK(tg_rec.HpdAwareness == 1u);
    CHECK(tg_rec.NativeOrientation == 1u);
    CHECK(tg_rec.PhysicalOrientation == 1u);
    CHECK((tg_rec.Flags & DDISPLAY_TARGET_FLAG_CONNECTED) != 0u);

    _Alignas(8) uint8_t ccd_tg[420];
    memset(ccd_tg, 0, sizeof(ccd_tg));
    wr_u32(ccd_tg, 0u, DC_GET_TARGET_NAME);
    wr_u32(ccd_tg, 4u, (uint32_t)sizeof(ccd_tg));
    wr_u64(ccd_tg, 8u, live_luid);
    wr_u32(ccd_tg, 16u, 0u);
    CHECK(pDisplayConfigGetDeviceInfo(ccd_tg) == 0L);
    CHECK(wcscmp((const wchar_t *)tg_rec.MonitorDevicePath, (const wchar_t *)(ccd_tg + 164u)) == 0);

    // 5. Live CCD transaction: toggle virtual resolution support and observe target flags.
    _Alignas(8) uint8_t ccd_vr[24];
    memset(ccd_vr, 0, sizeof(ccd_vr));
    wr_u32(ccd_vr, 0u, DC_GET_SUPPORT_VIRTUAL_RES);
    wr_u32(ccd_vr, 4u, (uint32_t)sizeof(ccd_vr));
    wr_u64(ccd_vr, 8u, live_luid);
    wr_u32(ccd_vr, 16u, 0u);
    CHECK(pDisplayConfigGetDeviceInfo(ccd_vr) == 0L);
    uint32_t orig_vr_disabled = rd_u32(ccd_vr, 20u) & 1u;

    wr_u32(ccd_vr, 0u, DC_SET_SUPPORT_VIRTUAL_RES);
    wr_u32(ccd_vr, 20u, 1u);
    CHECK(pDisplayConfigSetDeviceInfo(ccd_vr) == 0L);
    CHECK(pNtGdiDdDDIDDisplayEnum(unaligned_hdr + 1u) == NT_STATUS_SUCCESS);
    memcpy(&tg_rec, live_tg, sizeof(tg_rec));
    CHECK(tg_rec.Flags == DDISPLAY_TARGET_FLAG_CONNECTED);

    wr_u32(ccd_vr, 20u, 0u);
    CHECK(pDisplayConfigSetDeviceInfo(ccd_vr) == 0L);
    CHECK(pNtGdiDdDDIDDisplayEnum(unaligned_hdr + 1u) == NT_STATUS_SUCCESS);
    memcpy(&tg_rec, live_tg, sizeof(tg_rec));
    CHECK(tg_rec.Flags == (DDISPLAY_TARGET_FLAG_CONNECTED | DDISPLAY_TARGET_FLAG_VIRTUAL_MODE));

    if (orig_vr_disabled) {
        wr_u32(ccd_vr, 20u, 1u);
        CHECK(pDisplayConfigSetDeviceInfo(ccd_vr) == 0L);
    }

    // 6. NtGdiDdDDIPollDisplayChildren validation, flag collapse, throttling, escalation.
    SetLastError(0x24681357u);
    D3DKMT_POLLDISPLAYCHILDREN_PKT poll_pkt;
    poll_pkt.hAdapter = 0u;
    poll_pkt.Flags = 0u;
    CHECK(pNtGdiDdDDIPollDisplayChildren(&poll_pkt) == NT_STATUS_INVALID_PARAMETER);

    poll_pkt.hAdapter = 0xDEADBEEFu;
    poll_pkt.Flags = POLL_NON_DESTRUCTIVE_ONLY;
    CHECK(pNtGdiDdDDIPollDisplayChildren(&poll_pkt) == NT_STATUS_INVALID_PARAMETER);

    // PollAllAdapters requires hAdapter == 0.
    poll_pkt.hAdapter = h_adapter;
    poll_pkt.Flags = POLL_ALL_ADAPTERS;
    CHECK(pNtGdiDdDDIPollDisplayChildren(&poll_pkt) == NT_STATUS_INVALID_PARAMETER);

    // Reserved bits >= 0x20 collapse flags to bit 0 (clearing PollAllAdapters).
    poll_pkt.hAdapter = 0u;
    poll_pkt.Flags = 0x20u | POLL_ALL_ADAPTERS;
    CHECK(pNtGdiDdDDIPollDisplayChildren(&poll_pkt) == NT_STATUS_INVALID_PARAMETER);

    // Single-adapter poll escalation ladder inside 1s window using unaligned packet (+1).
    const uint32_t ladder[4] = {
        POLL_NON_DESTRUCTIVE_ONLY,
        POLL_NON_DESTRUCTIVE_ONLY | POLL_INTERRUPTIBLE,
        0u,
        POLL_INTERRUPTIBLE,
    };
    for (size_t i = 0u; i < 4u; ++i) {
        uint8_t unaligned_poll[POLL_DISPLAY_CHILDREN_SIZE + 4u];
        memset(unaligned_poll, 0, sizeof(unaligned_poll));
        poll_pkt.hAdapter = h_adapter;
        poll_pkt.Flags = ladder[i];
        memcpy(unaligned_poll + 1u, &poll_pkt, sizeof(poll_pkt));
        CHECK(pNtGdiDdDDIPollDisplayChildren(unaligned_poll + 1u) == NT_STATUS_SUCCESS);
        CHECK(pNtGdiDdDDIPollDisplayChildren(unaligned_poll + 1u) == NT_STATUS_GRAPHICS_POLLING_TOO_FREQUENT);
    }

    // PollAllAdapters with hAdapter == 0 succeeds even while throttled.
    poll_pkt.hAdapter = 0u;
    poll_pkt.Flags = POLL_ALL_ADAPTERS | POLL_SYNCHRONOUS_POLLING | POLL_DISABLE_MODE_RESET;
    CHECK(pNtGdiDdDDIPollDisplayChildren(&poll_pkt) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x24681357u);

    // Close adapter and confirm stale handle is rejected.
    CHECK(pNtGdiDdDDICloseAdapter(&h_adapter) == NT_STATUS_SUCCESS);
    poll_pkt.hAdapter = h_adapter;
    poll_pkt.Flags = 0u;
    CHECK(pNtGdiDdDDIPollDisplayChildren(&poll_pkt) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x24681357u);

    CHECK(VirtualFree(live_tg, 0u, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));

    puts("PASS zero_children485");
    return 0;
}
