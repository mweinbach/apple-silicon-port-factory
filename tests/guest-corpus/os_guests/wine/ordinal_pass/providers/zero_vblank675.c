// Verified Win64 guest regression for DWM vertical-blank event and sync
// refresh-count wait target syscalls on win32u.dll:
//   - win32u!NtGdiDdDDIGetDWMVerticalBlankEvent (24 B: {hAdapter, hDevice?, VidPnSourceId, phEvent})
//   - win32u!NtGdiDdDDISetSyncRefreshCountWaitTarget (16 B: {hAdapter, hDevice?, VidPnSourceId, TargetSyncRefreshCount})
//
// Retail Win11 26100.863 dxgkrnl.sys verification:
//   - NtGdiDdDDIGetDWMVerticalBlankEvent (0x1c0412c20) ->
//     DxgkGetDWMVerticalBlankEventInternal (0x1c0412d4c) ->
//     ADAPTER_DISPLAY::GetVBlankEvent (0x1c018b6f0), event created in
//     DISPLAY_SOURCE::Initialize (0x1c018b7ac, NotificationEvent=0, FALSE):
//     reads 24 B packet, gates on DWM process (PeerLease; STATUS_ACCESS_DENIED),
//     validates adapter, optional device (STATUS_DEVICE_REMOVED when stopped),
//     and VidPnSourceId (< source count, else STATUS_INVALID_PARAMETER), opens a
//     fresh handle via ObOpenObjectByPointer with access 0x00100002
//     (SYNCHRONIZE | EVENT_MODIFY_STATE), and stores it into *phEvent.
//   - NtGdiDdDDISetSyncRefreshCountWaitTarget (0x1c028c690) ->
//     DxgkSetSyncRefreshCountWaitTargetInternal (0x1c028c7ec) ->
//     ADAPTER_DISPLAY::SetSyncRefreshCountWaitTarget (0x1c028d228) ->
//     SetSyncRefreshCountWaitTargetNonPaged (0x1c003c5d4) /
//     SignalVerticalBlankEvent (0x1c000fcb8):
//     reads 16 B packet, gates on DWM process (STATUS_ACCESS_DENIED), validates
//     adapter, optional device, and VidPnSourceId, calls KeResetEvent on the
//     per-source event, arms for next refresh when TargetSyncRefreshCount == 0
//     or Target > current, and immediately calls KeSetEvent when Target != 0
//     and Target <= current.
//
// Link requirements: none (default CRT + kernel32 only); win32u.dll and
// ntdll.dll are resolved dynamically via LoadLibraryW / GetModuleHandleW.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define NT_STATUS_SUCCESS           ((LONG)0x00000000L)
#define NT_STATUS_INVALID_PARAMETER ((LONG)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED     ((LONG)0xC0000022L)
#define NT_STATUS_DEVICE_REMOVED    ((LONG)0xC00002B6L)

#define VBLANK_EVENT_ACCESS         0x00100002u
#define EV_QUERY_STATE              0x00000001u
#define EV_MODIFY_STATE             0x00000002u
#define EV_ALL_ACCESS               0x001F0003u

#define OBJ_INFO_BASIC              0u
#define OBJ_INFO_TYPE               2u

#define WAIT_BOUND_MS               3000u
#define MARK_ERROR_RESET            0x80000000u

typedef struct {
    UINT32 handle;
    LUID luid;
    UINT32 sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT32 count;
    AdapterInfo *items;
} EnumAdapters2Desc;

typedef struct {
    union {
        UINT32 adapter;
        void *pointer;
    };
    UINT32 flags;
    UINT32 device;
    void *commands;
    UINT32 size;
    void *allocations;
    UINT32 count;
    void *patches;
    UINT32 entries;
} CreateDeviceDesc;

typedef struct {
    UINT32 hDevice;
    UINT32 Reason;
} MarkDeviceAsErrorDesc;

typedef struct {
    UINT32 hAdapter;
    UINT32 hDevice;
    UINT32 VidPnSourceId;
    UINT32 Pad;
    HANDLE *phEvent;
} GetDwmVBlankDesc;

typedef struct {
    UINT32 hAdapter;
    UINT32 hDevice;
    UINT32 VidPnSourceId;
    UINT32 TargetSyncRefreshCount;
} SetSyncRefreshTargetDesc;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    ULONG Pad;
    WCHAR *Buffer;
} NtUnicodeString;

typedef struct {
    ULONG Attributes;
    ULONG GrantedAccess;
    ULONG HandleCount;
    ULONG PointerCount;
    ULONG PagedPoolCharge;
    ULONG NonPagedPoolCharge;
    ULONG Reserved[3];
    ULONG NameInfoSize;
    ULONG TypeInfoSize;
    ULONG SecurityDescriptorSize;
    LARGE_INTEGER CreationTime;
} NtObjectBasicInfo;

_Static_assert(sizeof(AdapterInfo) == 20, "D3DKMT_ADAPTERINFO size");
_Static_assert(sizeof(EnumAdapters2Desc) == 16, "D3DKMT_ENUMADAPTERS2 size");
_Static_assert(sizeof(CreateDeviceDesc) == 64 && offsetof(CreateDeviceDesc, device) == 12,
               "D3DKMT_CREATEDEVICE layout");
_Static_assert(sizeof(MarkDeviceAsErrorDesc) == 8, "D3DKMT_MARKDEVICEASERROR size");
_Static_assert(sizeof(GetDwmVBlankDesc) == 24, "D3DKMT_GETDWMVERTICALBLANKEVENT size");
_Static_assert(offsetof(GetDwmVBlankDesc, hAdapter) == 0, "GetDWMVBlank hAdapter offset");
_Static_assert(offsetof(GetDwmVBlankDesc, hDevice) == 4, "GetDWMVBlank hDevice offset");
_Static_assert(offsetof(GetDwmVBlankDesc, VidPnSourceId) == 8, "GetDWMVBlank VidPnSourceId offset");
_Static_assert(offsetof(GetDwmVBlankDesc, phEvent) == 16, "GetDWMVBlank phEvent offset");
_Static_assert(sizeof(SetSyncRefreshTargetDesc) == 16, "D3DKMT_SETSYNCREFRESHCOUNTWAITTARGET size");
_Static_assert(offsetof(SetSyncRefreshTargetDesc, hAdapter) == 0, "SetSync hAdapter offset");
_Static_assert(offsetof(SetSyncRefreshTargetDesc, hDevice) == 4, "SetSync hDevice offset");
_Static_assert(offsetof(SetSyncRefreshTargetDesc, VidPnSourceId) == 8, "SetSync VidPnSourceId offset");
_Static_assert(offsetof(SetSyncRefreshTargetDesc, TargetSyncRefreshCount) == 12,
               "SetSync TargetSyncRefreshCount offset");
_Static_assert(sizeof(NtUnicodeString) == 16, "UNICODE_STRING size");
_Static_assert(sizeof(NtObjectBasicInfo) == 56, "OBJECT_BASIC_INFORMATION size");

typedef LONG (WINAPI *PFN_KmtMut)(void *);
typedef LONG (WINAPI *PFN_KmtConst)(const void *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateConnection)(BOOL, HANDLE, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyConnection)(HANDLE);
typedef LONG (WINAPI *PFN_NtQueryObject)(HANDLE, ULONG, void *, ULONG, ULONG *);
typedef LONG (WINAPI *PFN_NtQueryEvent)(HANDLE, ULONG, void *, ULONG, ULONG *);
typedef LONG (WINAPI *PFN_NtDuplicateObject)(HANDLE, HANDLE, HANDLE, HANDLE *, ULONG, ULONG, ULONG);
typedef LONG (WINAPI *PFN_NtCompareObjects)(HANDLE, HANDLE);

typedef struct {
    HANDLE event_handle;
    DWORD wait_result;
} EventWaitCtx;

static DWORD WINAPI wait_event_thread(LPVOID param) {
    EventWaitCtx *ctx = (EventWaitCtx *)param;
    ctx->wait_result = WaitForSingleObject(ctx->event_handle, WAIT_BOUND_MS);
    return 0;
}

static int check_event_basic_and_type(
    PFN_NtQueryObject query_obj,
    HANDLE h,
    ULONG exp_access
) {
    NtObjectBasicInfo basic;
    ULONG ret_len = 0;
    memset(&basic, 0xCC, sizeof(basic));
    CHECK(query_obj(h, OBJ_INFO_BASIC, &basic, (ULONG)sizeof(basic), &ret_len) == NT_STATUS_SUCCESS);
    CHECK(ret_len == (ULONG)sizeof(basic));
    CHECK(basic.Attributes == 0u);
    CHECK(basic.GrantedAccess == exp_access);

    DWORD hflags = 0xDEADBEEFu;
    CHECK(GetHandleInformation(h, &hflags) != FALSE && hflags == 0u);

    static const WCHAR kEventType[] = L"Event";
    const USHORT exp_bytes = (USHORT)(sizeof(kEventType) - sizeof(WCHAR));
    uint64_t type_buf[64];
    memset(type_buf, 0xCC, sizeof(type_buf));
    ret_len = 0;
    CHECK(query_obj(h, OBJ_INFO_TYPE, type_buf, (ULONG)sizeof(type_buf), &ret_len)
          == NT_STATUS_SUCCESS);
    CHECK(ret_len >= 104u + (ULONG)exp_bytes);
    NtUnicodeString type_us;
    memcpy(&type_us, type_buf, sizeof(type_us));
    CHECK(type_us.Length == exp_bytes && type_us.Buffer != NULL);
    CHECK(memcmp(type_us.Buffer, kEventType, exp_bytes) == 0);
    return 0;
}

static int probe_current_refresh_count(
    PFN_KmtConst set_target,
    UINT32 h_adapter,
    UINT32 source_id,
    HANDLE h_event,
    UINT32 *out_current
) {
    // Requires at least one tick already observed so target == 1 <= current.
    SetSyncRefreshTargetDesc req = { h_adapter, 0u, source_id, 1u };
    CHECK(set_target(&req) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_event, 0) == WAIT_OBJECT_0);

    UINT32 lo = 1u;
    UINT32 hi = 0u;
    UINT32 probe = 2u;
    for (;;) {
        req.TargetSyncRefreshCount = probe;
        CHECK(set_target(&req) == NT_STATUS_SUCCESS);
        DWORD w = WaitForSingleObject(h_event, 0);
        if (w == WAIT_OBJECT_0) {
            lo = probe;
            if (probe >= 0x80000000u) {
                hi = 0xFFFFFFFFu;
                req.TargetSyncRefreshCount = hi;
                CHECK(set_target(&req) == NT_STATUS_SUCCESS);
                CHECK(WaitForSingleObject(h_event, 0) == WAIT_TIMEOUT);
                break;
            }
            probe <<= 1;
        } else {
            CHECK(w == WAIT_TIMEOUT);
            hi = probe;
            break;
        }
    }

    CHECK(hi > lo);
    while (hi - lo > 1u) {
        UINT32 mid = lo + (hi - lo) / 2u;
        req.TargetSyncRefreshCount = mid;
        CHECK(set_target(&req) == NT_STATUS_SUCCESS);
        DWORD w = WaitForSingleObject(h_event, 0);
        if (w == WAIT_OBJECT_0) {
            lo = mid;
        } else {
            CHECK(w == WAIT_TIMEOUT);
            hi = mid;
        }
    }

    *out_current = lo;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(k32 != NULL && ntdll != NULL && w32u != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ntdll) && is_port_builtin(w32u));

    BIND(w32u, NtGdiDdDDIGetDWMVerticalBlankEvent, PFN_KmtConst);
    BIND(w32u, NtGdiDdDDISetSyncRefreshCountWaitTarget, PFN_KmtConst);
    BIND(w32u, NtGdiDdDDIEnumAdapters2, PFN_KmtMut);
    BIND(w32u, NtGdiDdDDICloseAdapter, PFN_KmtConst);
    BIND(w32u, NtGdiDdDDICreateDevice, PFN_KmtMut);
    BIND(w32u, NtGdiDdDDIDestroyDevice, PFN_KmtConst);
    BIND(w32u, NtGdiDdDDIMarkDeviceAsError, PFN_KmtConst);
    BIND(w32u, NtDCompositionCreateConnection, PFN_NtDCompositionCreateConnection);
    BIND(w32u, NtDCompositionDestroyConnection, PFN_NtDCompositionDestroyConnection);

    BIND(ntdll, NtQueryObject, PFN_NtQueryObject);
    BIND(ntdll, NtQueryEvent, PFN_NtQueryEvent);
    BIND(ntdll, NtDuplicateObject, PFN_NtDuplicateObject);
    BIND(ntdll, NtCompareObjects, PFN_NtCompareObjects);

    // Open primary adapter, a second handle to the same adapter, and a handle to close.
    AdapterInfo info1 = {0}, info2 = {0}, info_closed = {0};
    EnumAdapters2Desc e1 = { 1u, &info1 };
    EnumAdapters2Desc e2 = { 1u, &info2 };
    EnumAdapters2Desc e3 = { 1u, &info_closed };
    CHECK(pNtGdiDdDDIEnumAdapters2(&e1) == NT_STATUS_SUCCESS && e1.count == 1u);
    CHECK(info1.handle != 0u && info1.sources >= 1u);
    CHECK(pNtGdiDdDDIEnumAdapters2(&e2) == NT_STATUS_SUCCESS && e2.count == 1u && info2.handle != 0u);
    CHECK(pNtGdiDdDDIEnumAdapters2(&e3) == NT_STATUS_SUCCESS && e3.count == 1u && info_closed.handle != 0u);
    CHECK(pNtGdiDdDDICloseAdapter(&info_closed.handle) == NT_STATUS_SUCCESS);

    const UINT32 h_adapter = info1.handle;
    const UINT32 h_adapter2 = info2.handle;
    const UINT32 closed_adapter = info_closed.handle;
    const UINT32 bad_source = info1.sources;

    // Create a live device, a destroyed device, and a stopped/error-marked device.
    CreateDeviceDesc d_live = {0}, d_dead = {0}, d_err = {0};
    d_live.adapter = h_adapter;
    d_dead.adapter = h_adapter;
    d_err.adapter = h_adapter;
    CHECK(pNtGdiDdDDICreateDevice(&d_live) == NT_STATUS_SUCCESS && d_live.device != 0u);
    CHECK(pNtGdiDdDDICreateDevice(&d_dead) == NT_STATUS_SUCCESS && d_dead.device != 0u);
    CHECK(pNtGdiDdDDICreateDevice(&d_err) == NT_STATUS_SUCCESS && d_err.device != 0u);
    const UINT32 live_dev = d_live.device;
    const UINT32 dead_dev = d_dead.device;
    const UINT32 err_dev = d_err.device;
    CHECK(pNtGdiDdDDIDestroyDevice(&dead_dev) == NT_STATUS_SUCCESS);
    MarkDeviceAsErrorDesc mark_err = { err_dev, MARK_ERROR_RESET };
    CHECK(pNtGdiDdDDIMarkDeviceAsError(&mark_err) == NT_STATUS_SUCCESS);

    // Prepare 3-page guard layout: [PAGE_READWRITE | PAGE_NOACCESS | PAGE_READONLY].
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, 3u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *noaccess_page = pages + PAGE_STRIDE;
    BYTE *ro_page = pages + 2u * PAGE_STRIDE;

    const HANDLE sentinel_h = (HANDLE)(uintptr_t)0xDEADBEEF12345678ULL;
    HANDLE ro_target_ev = sentinel_h;
    GetDwmVBlankDesc ro_get_pkt = { h_adapter, 0u, 0u, 0u, &ro_target_ev };
    SetSyncRefreshTargetDesc ro_set_pkt = { h_adapter, 0u, 0u, 0xFFFFFFFFu };
    const UINT64 ro_sentinel = 0x55AA33CC669911EEULL;
    memcpy(ro_page + 0, &ro_sentinel, sizeof(ro_sentinel));
    memcpy(ro_page + 64, &ro_get_pkt, sizeof(ro_get_pkt));
    memcpy(ro_page + 128, &ro_set_pkt, sizeof(ro_set_pkt));

    DWORD old_prot = 0;
    CHECK(VirtualProtect(noaccess_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // 1. Pre-connection checks: NULL packet is INVALID_PARAMETER (copy-in precedes
    //    DWM gate in dxgkrnl 0x1c0412c5d / 0x1c028c6fb); valid packets return
    //    STATUS_ACCESS_DENIED without touching *phEvent or LastError.
    SetLastError(0x67501111u);
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(NULL) == NT_STATUS_INVALID_PARAMETER);

    HANDLE out_ev = sentinel_h;
    GetDwmVBlankDesc get_pkt = { h_adapter, 0u, 0u, 0u, &out_ev };
    SetSyncRefreshTargetDesc set_pkt = { h_adapter, 0u, 0u, 0u };
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&get_pkt) == NT_STATUS_ACCESS_DENIED);
    CHECK(out_ev == sentinel_h);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&set_pkt) == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x67501111u);

    // 2. Establish guest-local DWM connection.
    HANDLE peer = NULL;
    CHECK(pNtDCompositionCreateConnection(TRUE, NULL, &peer) == NT_STATUS_SUCCESS && peer != NULL);

    // 3. Wrong outputs, inaccessible/straddling buffers, read-only input packets,
    //    and odd-aligned packets/outputs.
    SetLastError(0x67502222u);
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent((const void *)(uintptr_t)1)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(noaccess_page) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(noaccess_page - 16) == NT_STATUS_INVALID_PARAMETER);

    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget((const void *)(uintptr_t)1)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(noaccess_page) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(noaccess_page - 8)
          == NT_STATUS_INVALID_PARAMETER);

    // Wrong phEvent destinations: NULL, unaligned fault, READONLY, NOACCESS, straddling.
    GetDwmVBlankDesc bad_out = { h_adapter, 0u, 0u, 0u, NULL };
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&bad_out) == NT_STATUS_INVALID_PARAMETER);
    bad_out.phEvent = (HANDLE *)(uintptr_t)1;
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&bad_out) == NT_STATUS_INVALID_PARAMETER);
    bad_out.phEvent = (HANDLE *)ro_page;
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&bad_out) == NT_STATUS_INVALID_PARAMETER);
    CHECK(memcmp(ro_page + 0, &ro_sentinel, sizeof(ro_sentinel)) == 0);
    bad_out.phEvent = (HANDLE *)noaccess_page;
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&bad_out) == NT_STATUS_INVALID_PARAMETER);

    const UINT32 straddle_guard = 0xA55A1234u;
    memcpy(noaccess_page - 4, &straddle_guard, sizeof(straddle_guard));
    bad_out.phEvent = (HANDLE *)(noaccess_page - 4);
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&bad_out) == NT_STATUS_INVALID_PARAMETER);
    CHECK(memcmp(noaccess_page - 4, &straddle_guard, sizeof(straddle_guard)) == 0);
    CHECK(GetLastError() == 0x67502222u);

    // 4. Bad adapter, device (bogus/destroyed/stopped), and VidPnSourceId on both syscalls.
    SetLastError(0x67503333u);
    const UINT32 bad_adapters[3] = { 0u, 0xDEADBEEFu, closed_adapter };
    for (size_t i = 0; i < 3; ++i) {
        out_ev = sentinel_h;
        GetDwmVBlankDesc gp = { bad_adapters[i], 0u, 0u, 0u, &out_ev };
        SetSyncRefreshTargetDesc sp = { bad_adapters[i], 0u, 0u, 0u };
        CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&gp) == NT_STATUS_INVALID_PARAMETER);
        CHECK(out_ev == sentinel_h);
        CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&sp) == NT_STATUS_INVALID_PARAMETER);
    }

    const UINT32 bad_devices[2] = { 0xDEADBEEFu, dead_dev };
    for (size_t i = 0; i < 2; ++i) {
        out_ev = sentinel_h;
        GetDwmVBlankDesc gp = { h_adapter, bad_devices[i], 0u, 0u, &out_ev };
        SetSyncRefreshTargetDesc sp = { h_adapter, bad_devices[i], 0u, 0u };
        CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&gp) == NT_STATUS_INVALID_PARAMETER);
        CHECK(out_ev == sentinel_h);
        CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&sp) == NT_STATUS_INVALID_PARAMETER);
    }

    // Stopped/errored device -> STATUS_DEVICE_REMOVED (0xC00002B6).
    out_ev = sentinel_h;
    GetDwmVBlankDesc err_gp = { h_adapter, err_dev, 0u, 0u, &out_ev };
    SetSyncRefreshTargetDesc err_sp = { h_adapter, err_dev, 0u, 0u };
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&err_gp) == NT_STATUS_DEVICE_REMOVED);
    CHECK(out_ev == sentinel_h);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&err_sp) == NT_STATUS_DEVICE_REMOVED);

    // Out-of-range VidPnSourceId (both hDevice == 0 and live hDevice).
    const UINT32 bad_sources[2] = { bad_source, 0xFFFFFFFFu };
    const UINT32 devs_for_src[2] = { 0u, live_dev };
    for (size_t di = 0; di < 2; ++di) {
        for (size_t si = 0; si < 2; ++si) {
            out_ev = sentinel_h;
            GetDwmVBlankDesc gp = { h_adapter, devs_for_src[di], bad_sources[si], 0u, &out_ev };
            SetSyncRefreshTargetDesc sp = { h_adapter, devs_for_src[di], bad_sources[si], 0u };
            CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&gp) == NT_STATUS_INVALID_PARAMETER);
            CHECK(out_ev == sentinel_h);
            CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&sp) == NT_STATUS_INVALID_PARAMETER);
        }
    }
    CHECK(GetLastError() == 0x67503333u);

    // 5. Positive acquisition: fresh handles to the SAME underlying manual-reset
    //    NotificationEvent, including read-only input packet and odd-aligned I/O.
    SetLastError(0x67504444u);
    HANDLE h1 = sentinel_h;
    HANDLE h2 = sentinel_h;
    HANDLE h3 = sentinel_h;

    // h1 via hDevice == 0 on odd-aligned packet and odd-aligned output slot.
    BYTE unaligned_pkt[sizeof(GetDwmVBlankDesc) + 2];
    BYTE unaligned_out[sizeof(HANDLE) + 2];
    memset(unaligned_pkt, 0xAA, sizeof(unaligned_pkt));
    memset(unaligned_out, 0xBB, sizeof(unaligned_out));
    memcpy(unaligned_out + 1, &sentinel_h, sizeof(sentinel_h));
    GetDwmVBlankDesc gp1 = { h_adapter, 0u, 0u, 0u, (HANDLE *)(unaligned_out + 1) };
    memcpy(unaligned_pkt + 1, &gp1, sizeof(gp1));
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(unaligned_pkt + 1) == NT_STATUS_SUCCESS);
    CHECK(unaligned_pkt[0] == 0xAA && unaligned_pkt[sizeof(unaligned_pkt) - 1] == 0xAA);
    CHECK(unaligned_out[0] == 0xBB && unaligned_out[sizeof(unaligned_out) - 1] == 0xBB);
    memcpy(&h1, unaligned_out + 1, sizeof(h1));
    CHECK(h1 != NULL && h1 != sentinel_h);

    // h2 via live hDevice on the same adapter.
    GetDwmVBlankDesc gp2 = { h_adapter, live_dev, 0u, 0u, &h2 };
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&gp2) == NT_STATUS_SUCCESS);
    CHECK(h2 != NULL && h2 != sentinel_h && h2 != h1);

    // h3 via PAGE_READONLY input packet (and second adapter handle to same LUID -> h4).
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(ro_page + 64) == NT_STATUS_SUCCESS);
    h3 = ro_target_ev;
    CHECK(h3 != NULL && h3 != sentinel_h && h3 != h1 && h3 != h2);

    HANDLE h4 = sentinel_h;
    GetDwmVBlankDesc gp4 = { h_adapter2, 0u, 0u, 0u, &h4 };
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&gp4) == NT_STATUS_SUCCESS);
    CHECK(h4 != NULL && h4 != sentinel_h && h4 != h1 && h4 != h2 && h4 != h3);
    CHECK(GetLastError() == 0x67504444u);

    // Same kernel Event identity across all fresh handles, distinct from unrelated event.
    HANDLE unrelated_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(unrelated_ev != NULL);
    CHECK(pNtCompareObjects(h1, h2) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(h1, h3) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(h1, h4) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(h1, unrelated_ev) != NT_STATUS_SUCCESS);

    if (info1.sources >= 2u) {
        HANDLE h_src1 = sentinel_h;
        GetDwmVBlankDesc gp_src1 = { h_adapter, 0u, 1u, 0u, &h_src1 };
        CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&gp_src1) == NT_STATUS_SUCCESS);
        CHECK(h_src1 != NULL && h_src1 != sentinel_h && h_src1 != h1);
        CHECK(pNtCompareObjects(h1, h_src1) != NT_STATUS_SUCCESS);
        CHECK(CloseHandle(h_src1));
    }

    // Initial state is unsignaled NotificationEvent (manual-reset); Set/Reset share state.
    CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(h1) != FALSE);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h3, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(h2) != FALSE);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_TIMEOUT);

    // Closing extra fresh handles leaves remaining handles fully functional.
    CHECK(CloseHandle(h3) && CloseHandle(h4));
    h3 = NULL;
    h4 = NULL;

    // 6. Access grants: exactly 0x00100002 (SYNCHRONIZE | EVENT_MODIFY_STATE).
    //    EVENT_QUERY_STATE is NOT granted; narrowing succeeds; widening is denied.
    CHECK(check_event_basic_and_type(pNtQueryObject, h1, VBLANK_EVENT_ACCESS) == 0);
    CHECK(check_event_basic_and_type(pNtQueryObject, h2, VBLANK_EVENT_ACCESS) == 0);

    UINT32 ev_info[2] = { 0xCAFEBABEu, 0xCAFEBABEu };
    ULONG ret_len = 0;
    CHECK(pNtQueryEvent(h1, 0u, ev_info, (ULONG)sizeof(ev_info), &ret_len)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(ev_info[0] == 0xCAFEBABEu && ev_info[1] == 0xCAFEBABEu);

    HANDLE h_dup_same = NULL;
    CHECK(pNtDuplicateObject(
              GetCurrentProcess(), h1, GetCurrentProcess(), &h_dup_same,
              0u, 0u, DUPLICATE_SAME_ACCESS)
          == NT_STATUS_SUCCESS && h_dup_same != NULL && h_dup_same != h1);
    CHECK(pNtCompareObjects(h1, h_dup_same) == NT_STATUS_SUCCESS);
    CHECK(check_event_basic_and_type(pNtQueryObject, h_dup_same, VBLANK_EVENT_ACCESS) == 0);
    CHECK(CloseHandle(h_dup_same));

    HANDLE h_sync_only = NULL;
    CHECK(pNtDuplicateObject(
              GetCurrentProcess(), h1, GetCurrentProcess(), &h_sync_only,
              SYNCHRONIZE, 0u, 0u)
          == NT_STATUS_SUCCESS && h_sync_only != NULL);
    CHECK(check_event_basic_and_type(pNtQueryObject, h_sync_only, SYNCHRONIZE) == 0);
    CHECK(WaitForSingleObject(h_sync_only, 0) == WAIT_TIMEOUT);
    SetLastError(0u);
    CHECK(SetEvent(h_sync_only) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0u);
    CHECK(ResetEvent(h_sync_only) == FALSE && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pNtQueryEvent(h_sync_only, 0u, ev_info, (ULONG)sizeof(ev_info), &ret_len)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(CloseHandle(h_sync_only));

    HANDLE h_wide = sentinel_h;
    CHECK(pNtDuplicateObject(
              GetCurrentProcess(), h1, GetCurrentProcess(), &h_wide,
              EV_QUERY_STATE, 0u, 0u)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(h_wide == NULL);
    h_wide = sentinel_h;
    CHECK(pNtDuplicateObject(
              GetCurrentProcess(), h1, GetCurrentProcess(), &h_wide,
              EV_ALL_ACCESS, 0u, 0u)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(h_wide == NULL);
    h_wide = sentinel_h;
    CHECK(pNtDuplicateObject(
              GetCurrentProcess(), h1, GetCurrentProcess(), &h_wide,
              SYNCHRONIZE | EV_MODIFY_STATE | EV_QUERY_STATE, 0u, 0u)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(h_wide == NULL);

    // 7. Reset and rearm + bounded wait for next refresh (Target == 0), including
    //    read-only and odd-aligned SetSyncRefreshCountWaitTarget input packets.
    CHECK(SetEvent(h1) != FALSE);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);

    // PAGE_READONLY packet with far-future target 0xFFFFFFFF deterministically resets
    // the event via KeResetEvent and does not fire prematurely across 40 ms.
    SetLastError(0x67505555u);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(ro_page + 128) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x67505555u);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h1, 40) == WAIT_TIMEOUT);

    // Rearm with Target == 0 (next tick) via odd-aligned 16-byte packet.
    BYTE unaligned_set[sizeof(SetSyncRefreshTargetDesc) + 2];
    memset(unaligned_set, 0xCC, sizeof(unaligned_set));
    SetSyncRefreshTargetDesc next_tick = { h_adapter, 0u, 0u, 0u };
    memcpy(unaligned_set + 1, &next_tick, sizeof(next_tick));
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(unaligned_set + 1) == NT_STATUS_SUCCESS);
    CHECK(unaligned_set[0] == 0xCC && unaligned_set[sizeof(unaligned_set) - 1] == 0xCC);
    CHECK(WaitForSingleObject(h1, WAIT_BOUND_MS) == WAIT_OBJECT_0);
    // Manual-reset event stays signaled across repeated queries and sibling handle h2.
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_OBJECT_0);

    // Reset + rearm with optional live hDevice and cross-thread bounded wait on h2.
    SetSyncRefreshTargetDesc far_req = { h_adapter, 0u, 0u, 0xFFFFFFFFu };
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&far_req) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_TIMEOUT);

    EventWaitCtx wctx = { h2, 0xFFFFFFFFu };
    HANDLE waiter_th = CreateThread(NULL, 0, wait_event_thread, &wctx, 0, NULL);
    CHECK(waiter_th != NULL);

    SetSyncRefreshTargetDesc dev_tick = { h_adapter, live_dev, 0u, 0u };
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&dev_tick) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(waiter_th, 5000) == WAIT_OBJECT_0);
    CHECK(wctx.wait_result == WAIT_OBJECT_0);
    CHECK(CloseHandle(waiter_th));
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);

    // 8. Explicit TargetSyncRefreshCount: past target signals immediately; future
    //    target resets, waits boundedly until reached, then immediately satisfies.
    CHECK(ResetEvent(h1) != FALSE);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);
    SetSyncRefreshTargetDesc past_req = { h_adapter, 0u, 0u, 1u };
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&past_req) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_OBJECT_0);

    UINT32 current_count = 0u;
    CHECK(probe_current_refresh_count(
              pNtGdiDdDDISetSyncRefreshCountWaitTarget, h_adapter, 0u, h1, &current_count)
          == 0);
    CHECK(current_count >= 1u && current_count < 0xFFFFFFF0u);

    const UINT32 future_target = current_count + 4u;
    CHECK(SetEvent(h1) != FALSE);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);

    SetSyncRefreshTargetDesc fut_req = { h_adapter, live_dev, 0u, future_target };
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&fut_req) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(h1, WAIT_BOUND_MS) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h2, 0) == WAIT_OBJECT_0);

    // Once reached, resetting and re-targeting future_target signals immediately.
    CHECK(ResetEvent(h1) != FALSE);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&fut_req) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);

    // Target == 0 still waits for a subsequent tick even when current >= future_target.
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&next_tick) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h1, WAIT_BOUND_MS) == WAIT_OBJECT_0);
    CHECK(ResetEvent(h1) != FALSE);
    SetSyncRefreshTargetDesc next_check = { h_adapter, 0u, 0u, future_target + 1u };
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&next_check) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);

    // 9. Disconnect / reconnect: DestroyConnection revokes DWM gate; reconnect
    //    restores it; duplicated peer keeps gate alive until final CloseHandle.
    CHECK(pNtDCompositionDestroyConnection(peer) == NT_STATUS_SUCCESS);
    peer = NULL;

    SetLastError(0x67506666u);
    out_ev = sentinel_h;
    GetDwmVBlankDesc post_disc_get = { h_adapter, 0u, 0u, 0u, &out_ev };
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&post_disc_get) == NT_STATUS_ACCESS_DENIED);
    CHECK(out_ev == sentinel_h);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&next_tick) == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x67506666u);

    // Previously opened handle h1 remains a valid OS event handle after disconnect.
    CHECK(ResetEvent(h1) != FALSE && WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(h1) != FALSE && WaitForSingleObject(h1, 0) == WAIT_OBJECT_0);
    CHECK(ResetEvent(h1) != FALSE && WaitForSingleObject(h1, 0) == WAIT_TIMEOUT);

    // Reconnect and verify peer handle duplication retains PeerLease across original close.
    CHECK(pNtDCompositionCreateConnection(TRUE, NULL, &peer) == NT_STATUS_SUCCESS && peer != NULL);
    HANDLE peer_dup = NULL;
    CHECK(DuplicateHandle(
              GetCurrentProcess(), peer, GetCurrentProcess(), &peer_dup,
              0u, FALSE, DUPLICATE_SAME_ACCESS)
          != FALSE && peer_dup != NULL && peer_dup != peer);
    CHECK(CloseHandle(peer));
    peer = NULL;

    HANDLE h_reconn1 = sentinel_h;
    HANDLE h_reconn2 = sentinel_h;
    GetDwmVBlankDesc rget1 = { h_adapter, 0u, 0u, 0u, &h_reconn1 };
    GetDwmVBlankDesc rget2 = { h_adapter, live_dev, 0u, 0u, &h_reconn2 };
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&rget1) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&rget2) == NT_STATUS_SUCCESS);
    CHECK(h_reconn1 != NULL && h_reconn1 != sentinel_h && h_reconn1 != h1 && h_reconn1 != h2);
    CHECK(h_reconn2 != NULL && h_reconn2 != sentinel_h && h_reconn2 != h_reconn1);
    CHECK(pNtCompareObjects(h_reconn1, h_reconn2) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(h_reconn1, h1) == NT_STATUS_SUCCESS);
    CHECK(check_event_basic_and_type(pNtQueryObject, h_reconn1, VBLANK_EVENT_ACCESS) == 0);

    CHECK(SetEvent(h_reconn1) != FALSE);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&far_req) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_reconn1, 0) == WAIT_TIMEOUT);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&next_tick) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(h_reconn1, WAIT_BOUND_MS) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(h_reconn2, 0) == WAIT_OBJECT_0);

    // Final CloseHandle on duplicated connection revokes DWM gate.
    CHECK(CloseHandle(peer_dup));
    peer_dup = NULL;

    SetLastError(0x67507777u);
    out_ev = sentinel_h;
    CHECK(pNtGdiDdDDIGetDWMVerticalBlankEvent(&post_disc_get) == NT_STATUS_ACCESS_DENIED);
    CHECK(out_ev == sentinel_h);
    CHECK(pNtGdiDdDDISetSyncRefreshCountWaitTarget(&next_tick) == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x67507777u);

    // 10. Cleanup all guest resources.
    CHECK(CloseHandle(h_reconn2));
    CHECK(CloseHandle(h_reconn1));
    CHECK(CloseHandle(h2));
    CHECK(CloseHandle(h1));
    CHECK(CloseHandle(unrelated_ev));
    CHECK(pNtGdiDdDDIDestroyDevice(&live_dev) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDIDestroyDevice(&err_dev) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDICloseAdapter(&h_adapter2) == NT_STATUS_SUCCESS);
    CHECK(pNtGdiDdDDICloseAdapter(&h_adapter) == NT_STATUS_SUCCESS);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE) != FALSE);

    puts("PASS zero_vblank675");
    return 0;
}
