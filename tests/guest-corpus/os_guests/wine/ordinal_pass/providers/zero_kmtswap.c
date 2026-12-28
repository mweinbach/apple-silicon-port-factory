// Win64 guest test for win32u D3DKMT indirect/shared swapchain syscalls:
// CreateSwapChain, OpenSwapChain, AddSurfaceToSwapChain,
// RemoveSurfaceFromSwapChain, AbandonSwapChain, AcquireSwapChain,
// ReleaseSwapChain, UnOrderedPresentSwapChain, and GetSetSwapChainMetadata.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);
typedef LONG (WINAPI *ShareObjectsFn)(UINT, const UINT *, const void *, DWORD, HANDLE *);

#define INVALID_PARAM     ((LONG)0xc000000d)
#define INVALID_HANDLE_ST ((LONG)0xc0000008)
#define ACCESS_DENIED_ST  ((LONG)0xc0000022)
#define BUFFER_TOO_SMALL  ((LONG)0xc0000023)
#define TYPE_MISMATCH     ((LONG)0xc0000024)
#define NAME_NOT_FOUND    ((LONG)0xc0000034)
#define NAME_COLLISION    ((LONG)0xc0000035)
#define NOT_SUPPORTED     ((LONG)0xc00000bb)
#define ABANDONED_SC      ((LONG)0xc01e0012)
#define ALLOC_BUSY        ((LONG)0xc01e0102)

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    UINT Pad;
    WCHAR *Buffer;
} KmtUnicodeString;

typedef struct {
    ULONG Length;
    ULONG Pad0;
    HANDLE RootDirectory;
    KmtUnicodeString *ObjectName;
    ULONG Attributes;
    ULONG Pad1;
    void *SecurityDescriptor;
    void *SecurityQualityOfService;
} KmtObjectAttributes;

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
    BOOL bProducer;
    UINT hDevice;
    KmtObjectAttributes *pObjectAttributes;
    DWORD DesiredAccess;
    UINT SurfaceCount;
    HANDLE *pNtSurfaceHandles;
    BOOL bFailAcquireIfSurfaceBusy;
    HANDLE BufferAvailableEvent;
    HANDLE hNtSwapChain;
} CreateSwapChainDesc;

typedef struct {
    HANDLE hNtSwapChain;
    KmtObjectAttributes *pObjectAttributes;
    BOOL bProducer;
    UINT hDevice;
    BOOL bFailAcquireIfSurfaceBusy;
    DWORD DesiredAccess;
    DWORD DesiredAccessTextures;
    HANDLE BufferAvailableEvent;
    UINT SurfaceCount;
    HANDLE *pNtSurfaceHandles;
} OpenSwapChainDesc;

typedef struct {
    HANDLE hNtSwapChain;
    BOOL bProducer;
    HANDLE hNtSurfaceHandle;
    UINT BufferIdx;
} AddSurfaceDesc;

typedef struct {
    HANDLE hNtSwapChain;
    BOOL bProducer;
    HANDLE hNtSurfaceHandle;
    UINT BufferIdx;
} RemoveSurfaceDesc;

typedef struct {
    HANDLE hNtSwapChain;
} AbandonSwapChainDesc;

typedef struct {
    HANDLE hNtSwapChain;
    BOOL bProducer;
    UINT PresentBufferIdx;
    UINT MetaDataSize;
    void *pMetaData;
} UnOrderedPresentDesc;

typedef struct {
    HANDLE hNtSwapChain;
    BOOL bProducer;
    UINT MetaDataSize;
    void *pMetaData;
} ReleaseSwapChainDesc;

typedef struct {
    HANDLE hNtSwapChain;
    BOOL bReleaseBeforeAcquire;
    BOOL bProducer;
    ReleaseSwapChainDesc ReleaseInfo;
    UINT AcquiredBufferIdx;
    UINT AcquireMetadataSize;
} AcquireSwapChainDesc;

typedef struct {
    HANDLE hNtSwapChain;
    BOOL bSetMetaData;
    BOOL bProducer;
    BOOL bGlobalMetaData;
    UINT BufferSize;
    void *pBuffer;
    UINT DataCopied;
} GetSetMetadataDesc;

_Static_assert(sizeof(KmtUnicodeString) == 16, "UNICODE_STRING size");
_Static_assert(sizeof(KmtObjectAttributes) == 48, "OBJECT_ATTRIBUTES size");

_Static_assert(sizeof(CreateSwapChainDesc) == 56, "D3DKMT_CREATESWAPCHAIN size");
_Static_assert(offsetof(CreateSwapChainDesc, hDevice) == 4, "CREATESWAPCHAIN hDevice");
_Static_assert(offsetof(CreateSwapChainDesc, pObjectAttributes) == 8, "CREATESWAPCHAIN OA");
_Static_assert(offsetof(CreateSwapChainDesc, DesiredAccess) == 16, "CREATESWAPCHAIN DesiredAccess");
_Static_assert(offsetof(CreateSwapChainDesc, SurfaceCount) == 20, "CREATESWAPCHAIN SurfaceCount");
_Static_assert(offsetof(CreateSwapChainDesc, pNtSurfaceHandles) == 24, "CREATESWAPCHAIN handles");
_Static_assert(offsetof(CreateSwapChainDesc, bFailAcquireIfSurfaceBusy) == 32, "CREATESWAPCHAIN busy");
_Static_assert(offsetof(CreateSwapChainDesc, BufferAvailableEvent) == 40, "CREATESWAPCHAIN event");
_Static_assert(offsetof(CreateSwapChainDesc, hNtSwapChain) == 48, "CREATESWAPCHAIN out");

_Static_assert(sizeof(OpenSwapChainDesc) == 64, "D3DKMT_OPENSWAPCHAIN size");
_Static_assert(offsetof(OpenSwapChainDesc, pObjectAttributes) == 8, "OPENSWAPCHAIN OA");
_Static_assert(offsetof(OpenSwapChainDesc, bProducer) == 16, "OPENSWAPCHAIN bProducer");
_Static_assert(offsetof(OpenSwapChainDesc, hDevice) == 20, "OPENSWAPCHAIN hDevice");
_Static_assert(offsetof(OpenSwapChainDesc, bFailAcquireIfSurfaceBusy) == 24, "OPENSWAPCHAIN busy");
_Static_assert(offsetof(OpenSwapChainDesc, DesiredAccess) == 28, "OPENSWAPCHAIN access");
_Static_assert(offsetof(OpenSwapChainDesc, DesiredAccessTextures) == 32, "OPENSWAPCHAIN texAccess");
_Static_assert(offsetof(OpenSwapChainDesc, BufferAvailableEvent) == 40, "OPENSWAPCHAIN event");
_Static_assert(offsetof(OpenSwapChainDesc, SurfaceCount) == 48, "OPENSWAPCHAIN SurfaceCount");
_Static_assert(offsetof(OpenSwapChainDesc, pNtSurfaceHandles) == 56, "OPENSWAPCHAIN handles");

_Static_assert(sizeof(AddSurfaceDesc) == 32, "D3DKMT_ADDSURFACETOSWAPCHAIN size");
_Static_assert(offsetof(AddSurfaceDesc, bProducer) == 8, "ADDSURFACE bProducer");
_Static_assert(offsetof(AddSurfaceDesc, hNtSurfaceHandle) == 16, "ADDSURFACE handle");
_Static_assert(offsetof(AddSurfaceDesc, BufferIdx) == 24, "ADDSURFACE BufferIdx");

_Static_assert(sizeof(RemoveSurfaceDesc) == 32, "D3DKMT_REMOVESURFACEFROMSWAPCHAIN size");
_Static_assert(offsetof(RemoveSurfaceDesc, bProducer) == 8, "REMOVESURFACE bProducer");
_Static_assert(offsetof(RemoveSurfaceDesc, hNtSurfaceHandle) == 16, "REMOVESURFACE handle");
_Static_assert(offsetof(RemoveSurfaceDesc, BufferIdx) == 24, "REMOVESURFACE BufferIdx");

_Static_assert(sizeof(AbandonSwapChainDesc) == 8, "D3DKMT_ABANDONSWAPCHAIN size");

_Static_assert(sizeof(UnOrderedPresentDesc) == 32, "D3DKMT_UNORDEREDPRESENTSWAPCHAIN size");
_Static_assert(offsetof(UnOrderedPresentDesc, bProducer) == 8, "UNORDERED bProducer");
_Static_assert(offsetof(UnOrderedPresentDesc, PresentBufferIdx) == 12, "UNORDERED idx");
_Static_assert(offsetof(UnOrderedPresentDesc, MetaDataSize) == 16, "UNORDERED metaSize");
_Static_assert(offsetof(UnOrderedPresentDesc, pMetaData) == 24, "UNORDERED pMetaData");

_Static_assert(sizeof(ReleaseSwapChainDesc) == 24, "D3DKMT_RELEASESWAPCHAIN size");
_Static_assert(offsetof(ReleaseSwapChainDesc, bProducer) == 8, "RELEASE bProducer");
_Static_assert(offsetof(ReleaseSwapChainDesc, MetaDataSize) == 12, "RELEASE metaSize");
_Static_assert(offsetof(ReleaseSwapChainDesc, pMetaData) == 16, "RELEASE pMetaData");

_Static_assert(sizeof(AcquireSwapChainDesc) == 48, "D3DKMT_ACQUIRESWAPCHAIN size");
_Static_assert(offsetof(AcquireSwapChainDesc, bReleaseBeforeAcquire) == 8, "ACQUIRE relBefore");
_Static_assert(offsetof(AcquireSwapChainDesc, bProducer) == 12, "ACQUIRE bProducer");
_Static_assert(offsetof(AcquireSwapChainDesc, ReleaseInfo) == 16, "ACQUIRE ReleaseInfo");
_Static_assert(offsetof(AcquireSwapChainDesc, AcquiredBufferIdx) == 40, "ACQUIRE idx");
_Static_assert(offsetof(AcquireSwapChainDesc, AcquireMetadataSize) == 44, "ACQUIRE metaSize");

_Static_assert(sizeof(GetSetMetadataDesc) == 40, "D3DKMT_GETSETSWAPCHAINMETADATA size");
_Static_assert(offsetof(GetSetMetadataDesc, bSetMetaData) == 8, "META bSetMetaData");
_Static_assert(offsetof(GetSetMetadataDesc, bProducer) == 12, "META bProducer");
_Static_assert(offsetof(GetSetMetadataDesc, bGlobalMetaData) == 16, "META bGlobalMetaData");
_Static_assert(offsetof(GetSetMetadataDesc, BufferSize) == 20, "META BufferSize");
_Static_assert(offsetof(GetSetMetadataDesc, pBuffer) == 24, "META pBuffer");
_Static_assert(offsetof(GetSetMetadataDesc, DataCopied) == 32, "META DataCopied");

static int make_shared_surface(KmtFn create_alloc2, ShareObjectsFn share_objects,
                               UINT device, void *page, const char *tag,
                               UINT *out_res, HANDLE *out_nt) {
    UINT64 standard[3] = {1, 4096, 0};
    BYTE info[96];
    memset(info, 0, sizeof(info));
    memcpy(info + 8, &page, 8);

    BYTE desc[72];
    memset(desc, 0, sizeof(desc));
    memcpy(desc + 0, &device, 4);
    UINT tag_len = (UINT)strlen(tag);
    if (tag_len != 0) {
        const void *tag_ptr = tag;
        memcpy(desc + 16, &tag_ptr, 8);
        memcpy(desc + 24, &tag_len, 4);
    }
    const void *std_ptr = standard;
    void *info_ptr = info;
    UINT one = 1;
    // STANDARD | EXISTING_SYS_MEM | CREATE_RESOURCE | CREATE_SHARED | NT_SHARING
    UINT flags = 0x10063u;
    memcpy(desc + 32, &std_ptr, 8);
    memcpy(desc + 44, &one, 4);
    memcpy(desc + 48, &info_ptr, 8);
    memcpy(desc + 56, &flags, 4);

    CHECK(create_alloc2(desc) == 0);
    UINT res = 0;
    memcpy(&res, desc + 4, 4);
    CHECK(res != 0);

    HANDLE nt = NULL;
    CHECK(share_objects(1, &res, NULL, GENERIC_ALL, &nt) == 0);
    CHECK(nt != NULL);
    *out_res = res;
    *out_nt = nt;
    return 0;
}

static int destroy_resource(KmtFn destroy_alloc2, UINT device, UINT res) {
    BYTE pkt[24];
    memset(pkt, 0, sizeof(pkt));
    memcpy(pkt + 0, &device, 4);
    memcpy(pkt + 4, &res, 4);
    CHECK(destroy_alloc2(pkt) == 0);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);

    KmtFn create_sc = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateSwapChain");
    KmtFn open_sc = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIOpenSwapChain");
    KmtFn add_surf = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIAddSurfaceToSwapChain");
    KmtFn rem_surf = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIRemoveSurfaceFromSwapChain");
    KmtFn abandon_sc = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIAbandonSwapChain");
    KmtFn acquire_sc = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIAcquireSwapChain");
    KmtFn release_sc = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIReleaseSwapChain");
    KmtFn unord_present = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIUnOrderedPresentSwapChain");
    KmtFn getset_meta = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIGetSetSwapChainMetadata");

    KmtFn enum2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIEnumAdapters2");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICloseAdapter");
    KmtFn create_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateDevice");
    KmtFn destroy_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyDevice");
    KmtFn create_alloc2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateAllocation2");
    KmtFn destroy_alloc2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyAllocation2");
    ShareObjectsFn share_objects =
        (ShareObjectsFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIShareObjects");
    KmtFn query_res_nt = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIQueryResourceInfoFromNtHandle");
    KmtFn open_res_nt = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIOpenResourceFromNtHandle");
    KmtFn lock2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDILock2");
    KmtFn unlock2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIUnlock2");

    CHECK(create_sc && open_sc && add_surf && rem_surf && abandon_sc);
    CHECK(acquire_sc && release_sc && unord_present && getset_meta);
    CHECK(enum2 && close_adapter && create_device && destroy_device);
    CHECK(create_alloc2 && destroy_alloc2 && share_objects);
    CHECK(query_res_nt && open_res_nt && lock2 && unlock2);

    // Null-pointer rejection across all 9 exports.
    CHECK(create_sc(NULL) == INVALID_PARAM);
    CHECK(open_sc(NULL) == INVALID_PARAM);
    CHECK(add_surf(NULL) == INVALID_PARAM);
    CHECK(rem_surf(NULL) == INVALID_PARAM);
    CHECK(abandon_sc(NULL) == INVALID_PARAM);
    CHECK(acquire_sc(NULL) == INVALID_PARAM);
    CHECK(release_sc(NULL) == INVALID_PARAM);
    CHECK(unord_present(NULL) == INVALID_PARAM);
    CHECK(getset_meta(NULL) == INVALID_PARAM);

    AdapterInfo info = {0};
    EnumAdapters2Desc e2 = {1, &info};
    CHECK(enum2(&e2) == 0);
    if (e2.count == 1) {
        CHECK(info.handle != 0);

        CreateDeviceDesc prod_dev = {0}, cons_dev = {0};
        prod_dev.adapter = info.handle;
        cons_dev.adapter = info.handle;
        CHECK(create_device(&prod_dev) == 0 && prod_dev.device != 0);
        CHECK(create_device(&cons_dev) == 0 && cons_dev.device != 0);

        BYTE *page0 = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        BYTE *page1 = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        BYTE *page2 = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(page0 && page1 && page2);
        memcpy(page0, "SURFACE-0-PIXELS", 16);
        memcpy(page1, "SURFACE-1-PIXELS", 16);
        memcpy(page2, "SURFACE-2-PIXELS", 16);

        UINT res0 = 0, res1 = 0, res2 = 0;
        HANDLE h_s0 = NULL, h_s1 = NULL, h_s2 = NULL;
        CHECK(make_shared_surface(create_alloc2, share_objects, prod_dev.device, page0, "rt0", &res0, &h_s0) == 0);
        CHECK(make_shared_surface(create_alloc2, share_objects, prod_dev.device, page1, "rt1", &res1, &h_s1) == 0);
        CHECK(make_shared_surface(create_alloc2, share_objects, prod_dev.device, page2, "rt2", &res2, &h_s2) == 0);

        HANDLE prod_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        HANDLE cons_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(prod_ev && cons_ev);

        // Wrong handle type / bogus handle checks.
        AbandonSwapChainDesc bad_ab = { (HANDLE)(uintptr_t)0x55550000u };
        CHECK(abandon_sc(&bad_ab) == INVALID_HANDLE_ST);
        bad_ab.hNtSwapChain = prod_ev;
        CHECK(abandon_sc(&bad_ab) == TYPE_MISMATCH);
        bad_ab.hNtSwapChain = h_s0;
        CHECK(abandon_sc(&bad_ab) == TYPE_MISMATCH);

        // Named CreateSwapChain via unaligned buffer with guard sentinels.
        WCHAR sc_name[] = L"\\BaseNamedObjects\\ZeroKmtSwapGuest";
        KmtUnicodeString name_us = {0};
        name_us.Length = (USHORT)(wcslen(sc_name) * sizeof(WCHAR));
        name_us.MaximumLength = name_us.Length;
        name_us.Buffer = sc_name;
        KmtObjectAttributes oa = {0};
        oa.Length = sizeof(KmtObjectAttributes);
        oa.ObjectName = &name_us;
        oa.Attributes = 0x40; // OBJ_CASE_INSENSITIVE

        HANDLE init_surfaces[2] = { h_s0, h_s1 };
        BYTE create_raw[sizeof(CreateSwapChainDesc) + 2];
        memset(create_raw, 0x5a, sizeof(create_raw));
        CreateSwapChainDesc cdesc = {0};
        cdesc.bProducer = TRUE;
        cdesc.hDevice = prod_dev.device;
        cdesc.pObjectAttributes = &oa;
        cdesc.DesiredAccess = 0; // rejected
        cdesc.SurfaceCount = 2;
        cdesc.pNtSurfaceHandles = init_surfaces;
        cdesc.bFailAcquireIfSurfaceBusy = TRUE;
        cdesc.BufferAvailableEvent = prod_ev;
        memcpy(create_raw + 1, &cdesc, sizeof(cdesc));
        CHECK(create_sc(create_raw + 1) == ACCESS_DENIED_ST);

        // Duplicate initial surface rejected.
        HANDLE dup_surf[2] = { h_s0, h_s0 };
        cdesc.DesiredAccess = GENERIC_ALL;
        cdesc.pNtSurfaceHandles = dup_surf;
        memcpy(create_raw + 1, &cdesc, sizeof(cdesc));
        CHECK(create_sc(create_raw + 1) == INVALID_PARAM);

        // Real named producer creation.
        cdesc.pNtSurfaceHandles = init_surfaces;
        memcpy(create_raw + 1, &cdesc, sizeof(cdesc));
        CHECK(create_sc(create_raw + 1) == 0);
        memcpy(&cdesc, create_raw + 1, sizeof(cdesc));
        CHECK(cdesc.hNtSwapChain != NULL);
        CHECK(create_raw[0] == 0x5a && create_raw[sizeof(create_raw) - 1] == 0x5a);
        HANDLE prod_sc = cdesc.hNtSwapChain;
        CHECK(WaitForSingleObject(prod_ev, 0) == WAIT_OBJECT_0);

        // Transfer a real producer grant to the guest compositor, then run
        // the remaining metadata and presentation checks through that grant.
        typedef LONG (WINAPI *ConnectFn)(BOOL, HANDLE, HANDLE *);
        typedef LONG (WINAPI *DuplicateFn)(HANDLE, HANDLE *);
        typedef LONG (WINAPI *DisconnectFn)(HANDLE);
        ConnectFn connect_dwm = (ConnectFn)(void *)GetProcAddress(win32u, "NtDCompositionCreateConnection");
        DuplicateFn duplicate = (DuplicateFn)(void *)GetProcAddress(win32u, "NtDCompositionDuplicateSwapchainHandleToDwm");
        DisconnectFn disconnect = (DisconnectFn)(void *)GetProcAddress(win32u, "NtDCompositionDestroyConnection");
        CHECK(connect_dwm && duplicate && disconnect);
        HANDLE peer = NULL;
        BYTE result[sizeof(HANDLE) + 2];
        memset(result, 0x5a, sizeof(result));
        HANDLE *odd = (HANDLE *)(void *)(result + 1);
        CHECK(duplicate(prod_sc, odd) == INVALID_PARAM);
        CHECK(connect_dwm(TRUE, NULL, &peer) == 0 && peer);
        CHECK(duplicate(prod_sc, (HANDLE *)(uintptr_t)1) == INVALID_PARAM);
        CHECK(duplicate(prod_sc, odd) == 0);
        CHECK(result[0] == 0x5a && result[sizeof(result) - 1] == 0x5a);
        HANDLE copy = NULL;
        memcpy(&copy, result + 1, sizeof(copy));
        CHECK(copy && copy != prod_sc && CloseHandle(prod_sc));
        prod_sc = copy;
        CHECK(disconnect(peer) == 0);
        CHECK(duplicate(prod_sc, odd) == INVALID_PARAM);

        // Duplicate named create returns NAME_COLLISION.
        CHECK(create_sc(create_raw + 1) == NAME_COLLISION);

        // Consumer two-call OpenSwapChain by name (unaligned).
        BYTE open_raw[sizeof(OpenSwapChainDesc) + 2];
        memset(open_raw, 0x6b, sizeof(open_raw));
        OpenSwapChainDesc odesc = {0};
        odesc.pObjectAttributes = &oa;
        odesc.bProducer = FALSE;
        odesc.hDevice = cons_dev.device;
        odesc.bFailAcquireIfSurfaceBusy = TRUE;
        odesc.DesiredAccess = GENERIC_ALL;
        odesc.DesiredAccessTextures = GENERIC_ALL;
        odesc.BufferAvailableEvent = cons_ev;
        odesc.SurfaceCount = 0;
        odesc.pNtSurfaceHandles = NULL;
        memcpy(open_raw + 1, &odesc, sizeof(odesc));
        CHECK(open_sc(open_raw + 1) == BUFFER_TOO_SMALL);
        memcpy(&odesc, open_raw + 1, sizeof(odesc));
        CHECK(odesc.SurfaceCount == 2 && odesc.hNtSwapChain == NULL);

        HANDLE cons_surfaces[2] = { NULL, NULL };
        odesc.pNtSurfaceHandles = cons_surfaces;
        memcpy(open_raw + 1, &odesc, sizeof(odesc));
        CHECK(open_sc(open_raw + 1) == 0);
        memcpy(&odesc, open_raw + 1, sizeof(odesc));
        CHECK(odesc.hNtSwapChain != NULL && odesc.hNtSwapChain != prod_sc);
        CHECK(odesc.SurfaceCount == 2 && cons_surfaces[0] != NULL && cons_surfaces[1] != NULL);
        CHECK(open_raw[0] == 0x6b && open_raw[sizeof(open_raw) - 1] == 0x6b);
        HANDLE cons_sc = odesc.hNtSwapChain;
        CHECK(WaitForSingleObject(cons_ev, 0) == WAIT_TIMEOUT);

        // Verify consumer's returned NT surface handle works with QueryResourceInfoFromNtHandle
        // and OpenResourceFromNtHandle + Lock2 to read producer's guest bytes.
        BYTE qinfo[40];
        memset(qinfo, 0, sizeof(qinfo));
        memcpy(qinfo + 0, &cons_dev.device, 4);
        memcpy(qinfo + 8, &cons_surfaces[0], 8);
        CHECK(query_res_nt(qinfo) == 0);
        UINT queried_rt_len = 0;
        memcpy(&queried_rt_len, qinfo + 24, 4);
        CHECK(queried_rt_len == 3);

        BYTE open_res[104];
        BYTE open_alloc_info[80];
        char rt_out[8];
        memset(open_res, 0, sizeof(open_res));
        memset(open_alloc_info, 0, sizeof(open_alloc_info));
        memset(rt_out, 0, sizeof(rt_out));
        UINT one = 1;
        UINT rt_len = 3;
        void *ai_ptr = open_alloc_info;
        void *rt_ptr = rt_out;
        memcpy(open_res + 0, &cons_dev.device, 4);
        memcpy(open_res + 8, &cons_surfaces[0], 8);
        memcpy(open_res + 16, &one, 4);
        memcpy(open_res + 24, &ai_ptr, 8);
        memcpy(open_res + 32, &rt_len, 4);
        memcpy(open_res + 40, &rt_ptr, 8);
        CHECK(open_res_nt(open_res) == 0);
        CHECK(memcmp(rt_out, "rt0", 3) == 0);
        UINT cons_res0 = 0, cons_alloc0 = 0;
        memcpy(&cons_res0, open_res + 80, 4);
        memcpy(&cons_alloc0, open_alloc_info + 0, 4);
        CHECK(cons_res0 != 0 && cons_alloc0 != 0);

        BYTE lock_pkt[24];
        memset(lock_pkt, 0, sizeof(lock_pkt));
        memcpy(lock_pkt + 0, &cons_dev.device, 4);
        memcpy(lock_pkt + 4, &cons_alloc0, 4);
        CHECK(lock2(lock_pkt) == 0);
        void *locked_ptr = NULL;
        memcpy(&locked_ptr, lock_pkt + 16, 8);
        CHECK(locked_ptr != NULL && memcmp(locked_ptr, "SURFACE-0-PIXELS", 16) == 0);
        BYTE unlock_pkt[8];
        memcpy(unlock_pkt + 0, &cons_dev.device, 4);
        memcpy(unlock_pkt + 4, &cons_alloc0, 4);
        CHECK(unlock2(unlock_pkt) == 0);
        CHECK(destroy_resource(destroy_alloc2, cons_dev.device, cons_res0) == 0);

        // Global metadata set/get + BUFFER_TOO_SMALL.
        char gmeta[] = "GLOBAL-HDR-V1";
        char mbuf[32];
        memset(mbuf, 0, sizeof(mbuf));
        GetSetMetadataDesc mdesc = {0};
        mdesc.hNtSwapChain = prod_sc;
        mdesc.bSetMetaData = TRUE;
        mdesc.bProducer = TRUE;
        mdesc.bGlobalMetaData = TRUE;
        mdesc.BufferSize = (UINT)strlen(gmeta);
        mdesc.pBuffer = gmeta;
        CHECK(getset_meta(&mdesc) == 0 && mdesc.DataCopied == strlen(gmeta));

        mdesc.hNtSwapChain = cons_sc;
        mdesc.bSetMetaData = FALSE;
        mdesc.bProducer = FALSE;
        mdesc.BufferSize = 4;
        mdesc.pBuffer = mbuf;
        CHECK(getset_meta(&mdesc) == BUFFER_TOO_SMALL && mdesc.DataCopied == strlen(gmeta));
        mdesc.BufferSize = sizeof(mbuf);
        CHECK(getset_meta(&mdesc) == 0 && mdesc.DataCopied == strlen(gmeta));
        CHECK(memcmp(mbuf, gmeta, strlen(gmeta)) == 0);

        // Producer acquire -> release ("frame-0") -> acquire -> release ("frame-1") -> busy.
        AcquireSwapChainDesc adesc = {0};
        adesc.hNtSwapChain = prod_sc;
        adesc.bProducer = TRUE;
        CHECK(acquire_sc(&adesc) == 0 && adesc.AcquiredBufferIdx == 0 && adesc.AcquireMetadataSize == 0);

        char f0[] = "frame-0";
        ReleaseSwapChainDesc rdesc = {0};
        rdesc.hNtSwapChain = prod_sc;
        rdesc.bProducer = TRUE;
        rdesc.MetaDataSize = (UINT)strlen(f0);
        rdesc.pMetaData = f0;
        CHECK(release_sc(&rdesc) == 0);
        CHECK(WaitForSingleObject(cons_ev, 0) == WAIT_OBJECT_0);

        CHECK(acquire_sc(&adesc) == 0 && adesc.AcquiredBufferIdx == 1);
        CHECK(WaitForSingleObject(prod_ev, 0) == WAIT_TIMEOUT);

        char f1[] = "frame-1";
        rdesc.MetaDataSize = (UINT)strlen(f1);
        rdesc.pMetaData = f1;
        CHECK(release_sc(&rdesc) == 0);
        CHECK(acquire_sc(&adesc) == ALLOC_BUSY);

        // Consumer acquires buffer 0, reads "frame-0", then ReleaseBeforeAcquire -> buffer 1.
        memset(&adesc, 0, sizeof(adesc));
        adesc.hNtSwapChain = cons_sc;
        adesc.bProducer = FALSE;
        CHECK(acquire_sc(&adesc) == 0 && adesc.AcquiredBufferIdx == 0 && adesc.AcquireMetadataSize == strlen(f0));

        memset(mbuf, 0, sizeof(mbuf));
        mdesc.hNtSwapChain = cons_sc;
        mdesc.bSetMetaData = FALSE;
        mdesc.bProducer = FALSE;
        mdesc.bGlobalMetaData = FALSE;
        mdesc.BufferSize = sizeof(mbuf);
        mdesc.pBuffer = mbuf;
        CHECK(getset_meta(&mdesc) == 0 && mdesc.DataCopied == strlen(f0));
        CHECK(memcmp(mbuf, f0, strlen(f0)) == 0);

        char ack0[] = "ack0";
        adesc.bReleaseBeforeAcquire = TRUE;
        adesc.ReleaseInfo.hNtSwapChain = cons_sc;
        adesc.ReleaseInfo.bProducer = FALSE;
        adesc.ReleaseInfo.MetaDataSize = (UINT)strlen(ack0);
        adesc.ReleaseInfo.pMetaData = ack0;
        CHECK(acquire_sc(&adesc) == 0 && adesc.AcquiredBufferIdx == 1 && adesc.AcquireMetadataSize == strlen(f1));
        CHECK(WaitForSingleObject(prod_ev, 0) == WAIT_OBJECT_0);

        rdesc.hNtSwapChain = cons_sc;
        rdesc.bProducer = FALSE;
        rdesc.MetaDataSize = 0;
        rdesc.pMetaData = NULL;
        CHECK(release_sc(&rdesc) == 0);

        // AddSurface -> idx 2, UnOrderedPresent -> consumer acquires idx 2, RemoveSurface busy/ok.
        AddSurfaceDesc add = { prod_sc, TRUE, h_s2, 0xffffffffu };
        CHECK(add_surf(&add) == 0 && add.BufferIdx == 2);
        CHECK(add_surf(&add) == INVALID_PARAM); // duplicate

        char u2[] = "unord-2";
        UnOrderedPresentDesc up = { prod_sc, TRUE, 2, (UINT)strlen(u2), u2 };
        CHECK(unord_present(&up) == 0);

        memset(&adesc, 0, sizeof(adesc));
        adesc.hNtSwapChain = cons_sc;
        adesc.bProducer = FALSE;
        CHECK(acquire_sc(&adesc) == 0 && adesc.AcquiredBufferIdx == 2 && adesc.AcquireMetadataSize == strlen(u2));

        RemoveSurfaceDesc rem = { prod_sc, TRUE, h_s2, 2 };
        CHECK(rem_surf(&rem) == ALLOC_BUSY);
        CHECK(release_sc(&rdesc) == 0);
        CHECK(rem_surf(&rem) == 0);
        CHECK(rem_surf(&rem) == INVALID_PARAM);

        // AbandonSwapChain wakes both events and blocks further operations.
        AbandonSwapChainDesc ab = { prod_sc };
        CHECK(abandon_sc(&ab) == 0);
        CHECK(WaitForSingleObject(prod_ev, 0) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(cons_ev, 0) == WAIT_OBJECT_0);
        CHECK(acquire_sc(&adesc) == ABANDONED_SC);
        CHECK(release_sc(&rdesc) == ABANDONED_SC);
        CHECK(add_surf(&add) == ABANDONED_SC);
        CHECK(rem_surf(&rem) == ABANDONED_SC);
        CHECK(unord_present(&up) == ABANDONED_SC);
        CHECK(getset_meta(&mdesc) == ABANDONED_SC);

        // Close handles and verify named swapchain is removed from namespace.
        CHECK(CloseHandle(cons_surfaces[0]));
        CHECK(CloseHandle(cons_surfaces[1]));
        CHECK(CloseHandle(cons_sc));
        CHECK(CloseHandle(prod_sc));

        memset(&odesc, 0, sizeof(odesc));
        odesc.pObjectAttributes = &oa;
        odesc.bProducer = FALSE;
        odesc.hDevice = cons_dev.device;
        odesc.DesiredAccess = GENERIC_ALL;
        odesc.DesiredAccessTextures = GENERIC_ALL;
        CHECK(open_sc(&odesc) == NAME_NOT_FOUND);

        CHECK(CloseHandle(prod_ev));
        CHECK(CloseHandle(cons_ev));
        CHECK(CloseHandle(h_s0));
        CHECK(CloseHandle(h_s1));
        CHECK(CloseHandle(h_s2));
        CHECK(destroy_resource(destroy_alloc2, prod_dev.device, res0) == 0);
        CHECK(destroy_resource(destroy_alloc2, prod_dev.device, res1) == 0);
        CHECK(destroy_resource(destroy_alloc2, prod_dev.device, res2) == 0);
        CHECK(destroy_device(&cons_dev.device) == 0);
        CHECK(destroy_device(&prod_dev.device) == 0);
        CHECK(VirtualFree(page0, 0, MEM_RELEASE));
        CHECK(VirtualFree(page1, 0, MEM_RELEASE));
        CHECK(VirtualFree(page2, 0, MEM_RELEASE));
        CHECK(close_adapter(&info.handle) == 0);
    }

    puts("PASS zero_kmtswap");
    return 0;
}
