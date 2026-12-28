// Verified Win64 dynamic guest test for win32u NtDxgk* adapter process
// enumeration and single-plane MPO queries (win32u/display74.rs):
// - NtDxgkEnumProcesses
// - NtDxgkGetProcessList
// - NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);

#define NT_STATUS_SUCCESS           ((LONG)0x00000000L)
#define NT_STATUS_INVALID_PARAMETER ((LONG)0xC000000DL)
#define NT_STATUS_BUFFER_TOO_SMALL  ((LONG)0xC0000023L)
#define NT_STATUS_DEVICE_REMOVED    ((LONG)0xC00002B6L)

#define MPO_SINGLE_PLANE_FLAG 0x4u

typedef struct {
    UINT handle;
    LUID luid;
    UINT sources;
    BOOL precise;
} AdapterInfo;

typedef struct {
    UINT64 filter;
    UINT count;
    AdapterInfo *items;
} EnumAdapters3Desc;

typedef struct {
    LUID luid;
    UINT handle;
} OpenAdapterFromLuidDesc;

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
    UINT device;
    UINT reason;
} MarkDeviceAsErrorDesc;

typedef struct {
    LUID AdapterLuid;
    UINT *pProcessIds;
    SIZE_T Count;
} EnumProcessesDesc;

typedef struct {
    LUID AdapterLuid;
    UINT DesiredAccess;
    UINT Count;
    HANDLE *pProcessList;
} GetProcessListDesc;

typedef struct {
    UINT Flags;
    RECT SrcRect;
    RECT DstRect;
    RECT ClipRect;
    UINT Rotation;
    UINT Blend;
    UINT DirtyRectCount;
    RECT *pDirtyRects;
    UINT ColorSpace;
    UINT StretchQuality;
    UINT SDRWhiteLevel;
} MpoAttrs3;

typedef struct {
    UINT LayerIndex;
    UINT hResource;
    LUID CompSurfaceLuid;
    UINT VidPnSourceId;
    MpoAttrs3 *pPlaneAttributes;
} MpoPlane3;

typedef struct {
    UINT hAdapter;
    UINT hDevice;
    UINT PlaneCount;
    MpoPlane3 **ppOverlayPlanes;
    UINT PostCompositionCount;
    void **ppPostComposition;
    BOOL Supported;
    UINT ReturnInfo;
} CheckSinglePlaneMpoDesc;

_Static_assert(sizeof(AdapterInfo) == 20, "D3DKMT_ADAPTERINFO size");
_Static_assert(sizeof(EnumAdapters3Desc) == 24, "D3DKMT_ENUMADAPTERS3 size");
_Static_assert(sizeof(OpenAdapterFromLuidDesc) == 12, "D3DKMT_OPENADAPTERFROMLUID size");
_Static_assert(sizeof(CreateDeviceDesc) == 64, "D3DKMT_CREATEDEVICE size");
_Static_assert(sizeof(MarkDeviceAsErrorDesc) == 8, "D3DKMT_MARKDEVICEASERROR size");
_Static_assert(sizeof(EnumProcessesDesc) == 24, "D3DKMT_ENUMPROCESSES size");
_Static_assert(offsetof(EnumProcessesDesc, pProcessIds) == 8, "EnumProcesses pProcessIds offset");
_Static_assert(offsetof(EnumProcessesDesc, Count) == 16, "EnumProcesses Count offset");
_Static_assert(sizeof(GetProcessListDesc) == 24, "D3DKMT_GETPROCESSLIST size");
_Static_assert(offsetof(GetProcessListDesc, DesiredAccess) == 8, "GetProcessList DesiredAccess offset");
_Static_assert(offsetof(GetProcessListDesc, Count) == 12, "GetProcessList Count offset");
_Static_assert(offsetof(GetProcessListDesc, pProcessList) == 16, "GetProcessList pProcessList offset");
_Static_assert(sizeof(MpoAttrs3) == 88, "D3DKMT_MULTIPLANE_OVERLAY_ATTRIBUTES3 size");
_Static_assert(sizeof(MpoPlane3) == 32 && offsetof(MpoPlane3, pPlaneAttributes) == 24, "MpoPlane3 layout");
_Static_assert(sizeof(CheckSinglePlaneMpoDesc) == 48, "CheckSinglePlaneMpo size");
_Static_assert(offsetof(CheckSinglePlaneMpoDesc, hDevice) == 4, "hDevice offset");
_Static_assert(offsetof(CheckSinglePlaneMpoDesc, PlaneCount) == 8, "PlaneCount offset");
_Static_assert(offsetof(CheckSinglePlaneMpoDesc, ppOverlayPlanes) == 16, "ppOverlayPlanes offset");
_Static_assert(offsetof(CheckSinglePlaneMpoDesc, PostCompositionCount) == 24, "PostCompositionCount offset");
_Static_assert(offsetof(CheckSinglePlaneMpoDesc, Supported) == 40, "Supported offset");
_Static_assert(offsetof(CheckSinglePlaneMpoDesc, ReturnInfo) == 44, "ReturnInfo offset");

static int all_bytes_eq(const BYTE *buf, size_t len, BYTE val) {
    for (size_t i = 0; i < len; i++) {
        if (buf[i] != val) {
            return 0;
        }
    }
    return 1;
}

static UINT open_adapter_luid(KmtFn open_luid, LUID luid) {
    OpenAdapterFromLuidDesc d;
    memset(&d, 0, sizeof(d));
    d.luid = luid;
    if (open_luid(&d) != NT_STATUS_SUCCESS) {
        return 0;
    }
    return d.handle;
}

static UINT create_kmt_device(KmtFn create_dev, UINT h_adapter) {
    CreateDeviceDesc d;
    memset(&d, 0, sizeof(d));
    d.adapter = h_adapter;
    if (create_dev(&d) != NT_STATUS_SUCCESS) {
        return 0;
    }
    return d.device;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(w32u != NULL);

    KmtFn enum_adapters3 = (KmtFn)(void *)GetProcAddress(w32u, "NtDxgkEnumAdapters3");
    KmtFn open_from_luid = (KmtFn)(void *)GetProcAddress(w32u, "NtGdiDdDDIOpenAdapterFromLuid");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(w32u, "NtGdiDdDDICloseAdapter");
    KmtFn create_device = (KmtFn)(void *)GetProcAddress(w32u, "NtGdiDdDDICreateDevice");
    KmtFn destroy_device = (KmtFn)(void *)GetProcAddress(w32u, "NtGdiDdDDIDestroyDevice");
    KmtFn mark_error = (KmtFn)(void *)GetProcAddress(w32u, "NtGdiDdDDIMarkDeviceAsError");

    KmtFn enum_processes = (KmtFn)(void *)GetProcAddress(w32u, "NtDxgkEnumProcesses");
    KmtFn get_process_list = (KmtFn)(void *)GetProcAddress(w32u, "NtDxgkGetProcessList");
    KmtFn check_single_mpo = (KmtFn)(void *)GetProcAddress(
        w32u, "NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport");

    CHECK(enum_adapters3 && open_from_luid && close_adapter);
    CHECK(create_device && destroy_device && mark_error);
    CHECK(enum_processes && get_process_list && check_single_mpo);

    // Null and low-address rejection across all 3 exports works even without an adapter.
    SetLastError(0x7410);
    CHECK(enum_processes(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(enum_processes((void *)(uintptr_t)0x100) == NT_STATUS_INVALID_PARAMETER);
    CHECK(get_process_list(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(get_process_list((void *)(uintptr_t)0x200) == NT_STATUS_INVALID_PARAMETER);
    CHECK(check_single_mpo(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(check_single_mpo((void *)(uintptr_t)0x300) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x7410);

    // Discover the live guest adapter LUID and immediately close the discovery handle
    // so we begin from a clean 0-open-adapter process baseline.
    AdapterInfo info;
    memset(&info, 0, sizeof(info));
    EnumAdapters3Desc ea3;
    memset(&ea3, 0, sizeof(ea3));
    ea3.count = 1;
    ea3.items = &info;
    LONG ea_status = enum_adapters3(&ea3);
    CHECK(ea_status == NT_STATUS_SUCCESS);
    if (ea3.count == 0 || info.handle == 0) {
        return 0;
    }
    LUID adapter_luid = info.luid;
    CHECK(adapter_luid.LowPart != 0 || adapter_luid.HighPart != 0);
    CHECK(close_adapter(&info.handle) == NT_STATUS_SUCCESS);

    DWORD self_pid = GetCurrentProcessId();
    CHECK(self_pid != 0);

    // ------------------------------------------------------------------
    // 1. NtDxgkEnumProcesses
    // ------------------------------------------------------------------
    SetLastError(0x7411);
    CHECK(enum_processes(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(enum_processes((void *)(uintptr_t)0x100) == NT_STATUS_INVALID_PARAMETER);

    BYTE ep_raw[sizeof(EnumProcessesDesc) + 2];
    memset(ep_raw, 0xAB, sizeof(ep_raw));
    BYTE pids_raw[2 * sizeof(UINT) + 2];
    memset(pids_raw, 0xCD, sizeof(pids_raw));

    // Zero LUID, unknown LUID, and Count > 0x3fffffff fail without modifying Count.
    EnumProcessesDesc ep;
    memset(&ep, 0, sizeof(ep));
    ep.Count = 0x11223344u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_INVALID_PARAMETER);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 0x11223344u);

    ep.AdapterLuid = adapter_luid;
    ep.AdapterLuid.LowPart ^= 0x55AAu;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_INVALID_PARAMETER);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 0x11223344u);

    ep.AdapterLuid = adapter_luid;
    ep.Count = 0x40000000u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_INVALID_PARAMETER);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 0x40000000u);

    // Clean detached baseline: NULL pProcessIds -> BUFFER_TOO_SMALL (Count = 0),
    // non-NULL pProcessIds with Count = 0 -> SUCCESS (Count = 0, buffer untouched).
    ep.pProcessIds = NULL;
    ep.Count = 77u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_BUFFER_TOO_SMALL);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 0u);

    ep.pProcessIds = (UINT *)(void *)(pids_raw + 1);
    ep.Count = 0u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 0u && all_bytes_eq(pids_raw, sizeof(pids_raw), 0xCD));

    // Open adapter -> current PID appears in NtDxgkEnumProcesses.
    UINT h_adapter = open_adapter_luid(open_from_luid, adapter_luid);
    CHECK(h_adapter != 0);

    ep.pProcessIds = NULL;
    ep.Count = 0u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_BUFFER_TOO_SMALL);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 1u);

    ep.pProcessIds = (UINT *)(void *)(pids_raw + 1);
    ep.Count = 0u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_BUFFER_TOO_SMALL);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 1u && all_bytes_eq(pids_raw, sizeof(pids_raw), 0xCD));

    ep.Count = 2u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    UINT got_pid = 0, untouched_slot = 0;
    memcpy(&got_pid, pids_raw + 1, sizeof(UINT));
    memcpy(&untouched_slot, pids_raw + 1 + sizeof(UINT), sizeof(UINT));
    CHECK(ep.Count == 1u && got_pid == self_pid && untouched_slot == 0xCDCDCDCDu);
    CHECK(pids_raw[0] == 0xCD && pids_raw[sizeof(pids_raw) - 1] == 0xCD);

    // Read-only descriptor and read-only PID output page fail cleanly.
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    EnumProcessesDesc ro_ep;
    ro_ep.AdapterLuid = adapter_luid;
    ro_ep.pProcessIds = (UINT *)(void *)(pids_raw + 1);
    ro_ep.Count = 1u;
    memcpy(ro_page, &ro_ep, sizeof(ro_ep));
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    CHECK(enum_processes(ro_page) == NT_STATUS_INVALID_PARAMETER);

    ep.pProcessIds = (UINT *)ro_page;
    ep.Count = 1u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_INVALID_PARAMETER);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 1u);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // Live device keeps attachment after adapter handle closes.
    UINT h_device = create_kmt_device(create_device, h_adapter);
    CHECK(h_device != 0);
    CHECK(close_adapter(&h_adapter) == NT_STATUS_SUCCESS);

    memset(pids_raw, 0xCD, sizeof(pids_raw));
    ep.pProcessIds = (UINT *)(void *)(pids_raw + 1);
    ep.Count = 2u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    memcpy(&got_pid, pids_raw + 1, sizeof(UINT));
    CHECK(ep.Count == 1u && got_pid == self_pid);

    CHECK(destroy_device(&h_device) == NT_STATUS_SUCCESS);
    ep.Count = 2u;
    memcpy(ep_raw + 1, &ep, sizeof(ep));
    CHECK(enum_processes(ep_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&ep, ep_raw + 1, sizeof(ep));
    CHECK(ep.Count == 0u);
    CHECK(ep_raw[0] == 0xAB && ep_raw[sizeof(ep_raw) - 1] == 0xAB);
    CHECK(GetLastError() == 0x7411);

    // ------------------------------------------------------------------
    // 2. NtDxgkGetProcessList
    // ------------------------------------------------------------------
    SetLastError(0x7412);
    CHECK(get_process_list(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(get_process_list((void *)(uintptr_t)0x200) == NT_STATUS_INVALID_PARAMETER);

    BYTE gpl_raw[sizeof(GetProcessListDesc) + 2];
    memset(gpl_raw, 0x5A, sizeof(gpl_raw));
    BYTE h_raw[2 * sizeof(HANDLE) + 2];
    memset(h_raw, 0x3C, sizeof(h_raw));

    GetProcessListDesc gpl;
    memset(&gpl, 0, sizeof(gpl));
    const UINT bad_accesses[] = {0u, 0x1000u, 0x0401u, 0x001FFFFFu};
    for (size_t i = 0; i < sizeof(bad_accesses) / sizeof(bad_accesses[0]); i++) {
        gpl.AdapterLuid = adapter_luid;
        gpl.DesiredAccess = bad_accesses[i];
        gpl.Count = 0x7777u;
        gpl.pProcessList = (HANDLE *)(void *)(h_raw + 1);
        memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
        CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_INVALID_PARAMETER);
        memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
        CHECK(gpl.Count == 0x7777u);
    }

    // Unknown LUID fails.
    gpl.AdapterLuid = adapter_luid;
    gpl.AdapterLuid.LowPart ^= 0x1234u;
    gpl.DesiredAccess = PROCESS_QUERY_INFORMATION;
    gpl.Count = 1u;
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_INVALID_PARAMETER);

    // Clean detached baseline.
    gpl.AdapterLuid = adapter_luid;
    gpl.Count = 5u;
    gpl.pProcessList = NULL;
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_BUFFER_TOO_SMALL);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 0u);

    gpl.Count = 0u;
    gpl.pProcessList = (HANDLE *)(void *)(h_raw + 1);
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 0u && all_bytes_eq(h_raw, sizeof(h_raw), 0x3C));

    // Adapter open without render device: capacity query returns 1, fill returns 0.
    h_adapter = open_adapter_luid(open_from_luid, adapter_luid);
    CHECK(h_adapter != 0);

    gpl.Count = 0u;
    gpl.pProcessList = NULL;
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_BUFFER_TOO_SMALL);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 1u);

    gpl.Count = 2u;
    gpl.pProcessList = (HANDLE *)(void *)(h_raw + 1);
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 0u && all_bytes_eq(h_raw, sizeof(h_raw), 0x3C));

    // Create render device -> GetProcessList opens a real closeable process HANDLE.
    h_device = create_kmt_device(create_device, h_adapter);
    CHECK(h_device != 0);

    gpl.Count = 0u;
    gpl.pProcessList = (HANDLE *)(void *)(h_raw + 1);
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_BUFFER_TOO_SMALL);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 1u && all_bytes_eq(h_raw, sizeof(h_raw), 0x3C));

    gpl.Count = 2u;
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 1u);
    HANDLE h_proc = NULL;
    UINT64 untouched_h = 0;
    memcpy(&h_proc, h_raw + 1, sizeof(HANDLE));
    memcpy(&untouched_h, h_raw + 1 + sizeof(HANDLE), sizeof(UINT64));
    CHECK(h_proc != NULL && h_proc != GetCurrentProcess());
    CHECK(GetProcessId(h_proc) == self_pid);
    CHECK(untouched_h == 0x3C3C3C3C3C3C3C3CULL);
    CHECK(h_raw[0] == 0x3C && h_raw[sizeof(h_raw) - 1] == 0x3C);
    CHECK(CloseHandle(h_proc));
    CHECK(!CloseHandle(h_proc));
    SetLastError(0x7412);

    // Read-only handle output page fails cleanly without modifying Count.
    ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    gpl.Count = 2u;
    gpl.pProcessList = (HANDLE *)ro_page;
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_INVALID_PARAMETER);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 2u);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // Close adapter first while device remains live -> still opens valid handle.
    CHECK(close_adapter(&h_adapter) == NT_STATUS_SUCCESS);
    memset(h_raw, 0x3C, sizeof(h_raw));
    gpl.Count = 1u;
    gpl.pProcessList = (HANDLE *)(void *)(h_raw + 1);
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 1u);
    HANDLE h_proc2 = NULL;
    memcpy(&h_proc2, h_raw + 1, sizeof(HANDLE));
    CHECK(h_proc2 != NULL && GetProcessId(h_proc2) == self_pid);
    CHECK(CloseHandle(h_proc2));

    CHECK(destroy_device(&h_device) == NT_STATUS_SUCCESS);
    gpl.Count = 1u;
    memcpy(gpl_raw + 1, &gpl, sizeof(gpl));
    CHECK(get_process_list(gpl_raw + 1) == NT_STATUS_SUCCESS);
    memcpy(&gpl, gpl_raw + 1, sizeof(gpl));
    CHECK(gpl.Count == 0u);
    CHECK(gpl_raw[0] == 0x5A && gpl_raw[sizeof(gpl_raw) - 1] == 0x5A);
    CHECK(GetLastError() == 0x7412);

    // ------------------------------------------------------------------
    // 3. NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport
    // ------------------------------------------------------------------
    SetLastError(0x7413);
    CHECK(check_single_mpo(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(check_single_mpo((void *)(uintptr_t)0x300) == NT_STATUS_INVALID_PARAMETER);

    h_adapter = open_adapter_luid(open_from_luid, adapter_luid);
    CHECK(h_adapter != 0);
    h_device = create_kmt_device(create_device, h_adapter);
    CHECK(h_device != 0);

    BYTE attrs_raw[sizeof(MpoAttrs3) + 2];
    BYTE plane_raw[sizeof(MpoPlane3) + 2];
    BYTE ptrs_raw[sizeof(MpoPlane3 *) + 2];
    BYTE mpo_raw[sizeof(CheckSinglePlaneMpoDesc) + 2];
    memset(attrs_raw, 0x11, sizeof(attrs_raw));
    memset(plane_raw, 0x22, sizeof(plane_raw));
    memset(ptrs_raw, 0x33, sizeof(ptrs_raw));
    memset(mpo_raw, 0x44, sizeof(mpo_raw));

    MpoAttrs3 attrs;
    memset(&attrs, 0, sizeof(attrs));
    attrs.Flags = MPO_SINGLE_PLANE_FLAG;
    memcpy(attrs_raw + 1, &attrs, sizeof(attrs));

    MpoPlane3 plane;
    memset(&plane, 0, sizeof(plane));
    plane.pPlaneAttributes = (MpoAttrs3 *)(void *)(attrs_raw + 1);
    memcpy(plane_raw + 1, &plane, sizeof(plane));

    MpoPlane3 *plane_ptr = (MpoPlane3 *)(void *)(plane_raw + 1);
    memcpy(ptrs_raw + 1, &plane_ptr, sizeof(plane_ptr));

    // Invalid PlaneCount / PostCompositionCount fail without modifying outputs.
    const UINT bad_counts[3][2] = {{0u, 0u}, {2u, 0u}, {1u, 1u}};
    for (size_t i = 0; i < 3; i++) {
        CheckSinglePlaneMpoDesc mpo;
        memset(&mpo, 0, sizeof(mpo));
        mpo.hDevice = h_device;
        mpo.PlaneCount = bad_counts[i][0];
        mpo.ppOverlayPlanes = (MpoPlane3 **)(void *)(ptrs_raw + 1);
        mpo.PostCompositionCount = bad_counts[i][1];
        mpo.Supported = (BOOL)0xDEADBEEFu;
        mpo.ReturnInfo = 0xCAFEBABEu;
        memcpy(mpo_raw + 1, &mpo, sizeof(mpo));
        CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);
        memcpy(&mpo, mpo_raw + 1, sizeof(mpo));
        CHECK((UINT)mpo.Supported == 0xDEADBEEFu && mpo.ReturnInfo == 0xCAFEBABEu);
    }

    // NULL nested pointers fail cleanly.
    CheckSinglePlaneMpoDesc mpo;
    memset(&mpo, 0, sizeof(mpo));
    mpo.hDevice = h_device;
    mpo.PlaneCount = 1u;
    mpo.ppOverlayPlanes = NULL;
    memcpy(mpo_raw + 1, &mpo, sizeof(mpo));
    CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);

    MpoPlane3 *null_plane = NULL;
    memcpy(ptrs_raw + 1, &null_plane, sizeof(null_plane));
    mpo.ppOverlayPlanes = (MpoPlane3 **)(void *)(ptrs_raw + 1);
    memcpy(mpo_raw + 1, &mpo, sizeof(mpo));
    CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);
    memcpy(ptrs_raw + 1, &plane_ptr, sizeof(plane_ptr));

    plane.pPlaneAttributes = NULL;
    memcpy(plane_raw + 1, &plane, sizeof(plane));
    CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);

    // Inaccessible PAGE_NOACCESS pPlaneAttributes fails cleanly.
    void *no_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    CHECK(no_page != NULL);
    plane.pPlaneAttributes = (MpoAttrs3 *)no_page;
    memcpy(plane_raw + 1, &plane, sizeof(plane));
    CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);
    CHECK(VirtualFree(no_page, 0, MEM_RELEASE));

    plane.pPlaneAttributes = (MpoAttrs3 *)(void *)(attrs_raw + 1);
    memcpy(plane_raw + 1, &plane, sizeof(plane));

    // Missing required flag bit 0x4 fails cleanly.
    const UINT bad_flags[] = {0u, 1u, 2u, 3u};
    for (size_t i = 0; i < sizeof(bad_flags) / sizeof(bad_flags[0]); i++) {
        attrs.Flags = bad_flags[i];
        memcpy(attrs_raw + 1, &attrs, sizeof(attrs));
        mpo.Supported = (BOOL)0xDEADBEEFu;
        mpo.ReturnInfo = 0xCAFEBABEu;
        memcpy(mpo_raw + 1, &mpo, sizeof(mpo));
        CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);
        memcpy(&mpo, mpo_raw + 1, sizeof(mpo));
        CHECK((UINT)mpo.Supported == 0xDEADBEEFu && mpo.ReturnInfo == 0xCAFEBABEu);
    }

    // Invalid hDevice fails cleanly.
    attrs.Flags = MPO_SINGLE_PLANE_FLAG;
    memcpy(attrs_raw + 1, &attrs, sizeof(attrs));
    mpo.hDevice = 0u;
    memcpy(mpo_raw + 1, &mpo, sizeof(mpo));
    CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);
    mpo.hDevice = h_device ^ 0x40u;
    memcpy(mpo_raw + 1, &mpo, sizeof(mpo));
    CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);

    // Positive query writes Supported = 0 and ReturnInfo = 0 for valid flag sets.
    const UINT good_flags[] = {MPO_SINGLE_PLANE_FLAG, 0x7u};
    for (size_t i = 0; i < sizeof(good_flags) / sizeof(good_flags[0]); i++) {
        attrs.Flags = good_flags[i];
        memcpy(attrs_raw + 1, &attrs, sizeof(attrs));
        mpo.hDevice = h_device;
        mpo.Supported = (BOOL)0xDEADBEEFu;
        mpo.ReturnInfo = 0xCAFEBABEu;
        memcpy(mpo_raw + 1, &mpo, sizeof(mpo));
        CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_SUCCESS);
        memcpy(&mpo, mpo_raw + 1, sizeof(mpo));
        CHECK(mpo.Supported == FALSE && mpo.ReturnInfo == 0u);
    }

    // Read-only descriptor fails cleanly.
    ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    mpo.hDevice = h_device;
    mpo.Supported = (BOOL)0xDEADBEEFu;
    mpo.ReturnInfo = 0xCAFEBABEu;
    memcpy(ro_page, &mpo, sizeof(mpo));
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    CHECK(check_single_mpo(ro_page) == NT_STATUS_INVALID_PARAMETER);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // Marked-as-error device returns STATUS_DEVICE_REMOVED without touching outputs.
    MarkDeviceAsErrorDesc mark = {h_device, 0x80000000u};
    CHECK(mark_error(&mark) == NT_STATUS_SUCCESS);
    mpo.hDevice = h_device;
    mpo.Supported = (BOOL)0xDEADBEEFu;
    mpo.ReturnInfo = 0xCAFEBABEu;
    memcpy(mpo_raw + 1, &mpo, sizeof(mpo));
    CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_DEVICE_REMOVED);
    memcpy(&mpo, mpo_raw + 1, sizeof(mpo));
    CHECK((UINT)mpo.Supported == 0xDEADBEEFu && mpo.ReturnInfo == 0xCAFEBABEu);

    // Destroyed device returns STATUS_INVALID_PARAMETER.
    CHECK(destroy_device(&h_device) == NT_STATUS_SUCCESS);
    CHECK(close_adapter(&h_adapter) == NT_STATUS_SUCCESS);
    CHECK(check_single_mpo(mpo_raw + 1) == NT_STATUS_INVALID_PARAMETER);

    CHECK(mpo_raw[0] == 0x44 && mpo_raw[sizeof(mpo_raw) - 1] == 0x44);
    CHECK(plane_raw[0] == 0x22 && plane_raw[sizeof(plane_raw) - 1] == 0x22);
    CHECK(attrs_raw[0] == 0x11 && attrs_raw[sizeof(attrs_raw) - 1] == 0x11);
    CHECK(ptrs_raw[0] == 0x33 && ptrs_raw[sizeof(ptrs_raw) - 1] == 0x33);
    CHECK(GetLastError() == 0x7413);

    puts("PASS zero_display74");
    return 0;
}
