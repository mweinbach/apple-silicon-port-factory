// Win64 guest test for win32u D3DKMT FSE block state, NT bundle objects, and
// resource present private-driver-data queries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);

#define INVALID_PARAM ((LONG)0xc000000d)
#define INVALID_HANDLE_ST ((LONG)0xc0000008)
#define ACCESS_DENIED_ST ((LONG)0xc0000022)
#define TYPE_MISMATCH_ST ((LONG)0xc0000024)
#define NAME_NOT_FOUND_ST ((LONG)0xc0000034)
#define NAME_COLLISION_ST ((LONG)0xc0000035)
#define DEVICE_REMOVED_ST ((LONG)0xc00002b6)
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
    LUID AdapterLuid;
    UINT hAdapter;
    UINT VidPnSourceId;
    UINT Flags;
} SetFseBlockDesc;

typedef struct {
    LUID AdapterLuid;
    UINT hAdapter;
    UINT VidPnSourceId;
    UINT Flags;
} QueryFseBlockDesc;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    UINT Pad;
    WCHAR *Buffer;
} GuestUnicodeString;

typedef struct {
    ULONG Length;
    ULONG Pad0;
    HANDLE RootDirectory;
    GuestUnicodeString *ObjectName;
    ULONG Attributes;
    ULONG Pad1;
    void *SecurityDescriptor;
    void *SecurityQualityOfService;
} GuestObjectAttributes;

typedef struct {
    UINT cObjects;
    const UINT *phObjects;
    GuestObjectAttributes *const *ppObjectAttributes;
    GuestObjectAttributes *pBundleObjectAttributes;
    DWORD dwBundleDesiredAccess;
    HANDLE hNtBundleHandle;
} CreateBundleObjectDesc;

typedef struct {
    HANDLE hNtBundleHandle;
    UINT cObjects;
    const DWORD *pdwDesiredAccess;
    HANDLE *phNtHandles;
} ExtractBundleObjectDesc;

typedef struct {
    UINT hResource;
    UINT PrivateDriverDataSize;
    void *pPrivateDriverData;
} GetResourcePresentPrivateDriverDataDesc;

typedef struct {
    UINT hGlobalShare;
    HANDLE hNtHandle;
    LUID AdapterLuid;
} SharedResourceAdapterLuidDesc;

typedef struct {
    DWORD dwDesiredAccess;
    GuestObjectAttributes *pObjAttrib;
    HANDLE hNtHandle;
} OpenNtHandleFromNameDesc;

typedef struct {
    UINT hDevice;
    UINT hResource;
    BYTE IsDwm;
    HANDLE hProcess;
    BYTE AllowAccess;
} ConfigureSharedResourceDesc;

_Static_assert(sizeof(SetFseBlockDesc) == 20, "D3DKMT_SETFSEBLOCK size");
_Static_assert(offsetof(SetFseBlockDesc, hAdapter) == 8, "SETFSEBLOCK hAdapter offset");
_Static_assert(offsetof(SetFseBlockDesc, VidPnSourceId) == 12, "SETFSEBLOCK VidPnSourceId offset");
_Static_assert(offsetof(SetFseBlockDesc, Flags) == 16, "SETFSEBLOCK Flags offset");

_Static_assert(sizeof(QueryFseBlockDesc) == 20, "D3DKMT_QUERYFSEBLOCK size");
_Static_assert(offsetof(QueryFseBlockDesc, hAdapter) == 8, "QUERYFSEBLOCK hAdapter offset");
_Static_assert(offsetof(QueryFseBlockDesc, VidPnSourceId) == 12, "QUERYFSEBLOCK VidPnSourceId offset");
_Static_assert(offsetof(QueryFseBlockDesc, Flags) == 16, "QUERYFSEBLOCK Flags offset");

_Static_assert(sizeof(GuestUnicodeString) == 16, "UNICODE_STRING size");
_Static_assert(sizeof(GuestObjectAttributes) == 48, "OBJECT_ATTRIBUTES size");

_Static_assert(sizeof(CreateBundleObjectDesc) == 48, "D3DKMT_CREATEBUNDLEOBJECT size");
_Static_assert(offsetof(CreateBundleObjectDesc, phObjects) == 8, "CREATEBUNDLE phObjects offset");
_Static_assert(offsetof(CreateBundleObjectDesc, ppObjectAttributes) == 16, "CREATEBUNDLE ppObjectAttributes offset");
_Static_assert(offsetof(CreateBundleObjectDesc, pBundleObjectAttributes) == 24, "CREATEBUNDLE pBundleObjectAttributes offset");
_Static_assert(offsetof(CreateBundleObjectDesc, dwBundleDesiredAccess) == 32, "CREATEBUNDLE dwBundleDesiredAccess offset");
_Static_assert(offsetof(CreateBundleObjectDesc, hNtBundleHandle) == 40, "CREATEBUNDLE hNtBundleHandle offset");

_Static_assert(sizeof(ExtractBundleObjectDesc) == 32, "D3DKMT_EXTRACTBUNDLEOBJECT size");
_Static_assert(offsetof(ExtractBundleObjectDesc, cObjects) == 8, "EXTRACTBUNDLE cObjects offset");
_Static_assert(offsetof(ExtractBundleObjectDesc, pdwDesiredAccess) == 16, "EXTRACTBUNDLE pdwDesiredAccess offset");
_Static_assert(offsetof(ExtractBundleObjectDesc, phNtHandles) == 24, "EXTRACTBUNDLE phNtHandles offset");

_Static_assert(sizeof(GetResourcePresentPrivateDriverDataDesc) == 16, "D3DDDI_GETRESOURCEPRESENTPRIVATEDRIVERDATA size");
_Static_assert(offsetof(GetResourcePresentPrivateDriverDataDesc, PrivateDriverDataSize) == 4, "GETRESPRIV size offset");
_Static_assert(offsetof(GetResourcePresentPrivateDriverDataDesc, pPrivateDriverData) == 8, "GETRESPRIV ptr offset");

_Static_assert(sizeof(SharedResourceAdapterLuidDesc) == 24, "D3DKMT_GETSHAREDRESOURCEADAPTERLUID size");
_Static_assert(sizeof(OpenNtHandleFromNameDesc) == 24, "D3DKMT_OPENNTHANDLEFROMNAME size");
_Static_assert(sizeof(ConfigureSharedResourceDesc) == 32, "D3DKMT_CONFIGURESHAREDRESOURCE size");

static int make_resource(KmtFn create_alloc2, UINT device, void *page, int nt_shared,
                         UINT *out_res, UINT *out_alloc) {
    UINT64 standard[3] = {1, 4096, 0};
    BYTE info[96];
    memset(info, 0, sizeof(info));
    memcpy(info + 8, &page, 8);
    BYTE desc[72];
    memset(desc, 0, sizeof(desc));
    memcpy(desc + 0, &device, 4);
    const void *std_ptr = standard;
    memcpy(desc + 32, &std_ptr, 8);
    UINT count = 1;
    memcpy(desc + 44, &count, 4);
    void *info_ptr = info;
    memcpy(desc + 48, &info_ptr, 8);
    UINT flags = nt_shared ? (0x10000u | 0x20u | 1u | 2u | 0x40u) : (0x10000u | 0x20u | 1u);
    memcpy(desc + 56, &flags, 4);
    CHECK(create_alloc2(desc) == 0);
    memcpy(out_res, desc + 4, 4);
    memcpy(out_alloc, info + 0, 4);
    CHECK(*out_res != 0 && *out_alloc != 0);
    return 0;
}

static int make_fence(KmtFn create_sync2, UINT device, UINT64 initial, int nt_shared,
                      UINT *out_sync, volatile UINT64 **out_cpu) {
    BYTE buf[96];
    memset(buf, 0, sizeof(buf));
    memcpy(buf + 0, &device, 4);
    UINT ty = 5;
    memcpy(buf + 8, &ty, 4);
    UINT flags = nt_shared ? 3u : 0u; // Shared | NtSecuritySharing
    memcpy(buf + 12, &flags, 4);
    memcpy(buf + 16, &initial, 8);
    CHECK(create_sync2(buf) == 0);
    memcpy(out_sync, buf + 88, 4);
    void *cpu = NULL;
    memcpy(&cpu, buf + 24, 8);
    CHECK(*out_sync != 0 && cpu != NULL);
    *out_cpu = (volatile UINT64 *)cpu;
    CHECK(**out_cpu == initial);
    return 0;
}

int main(void) {
    HMODULE mod = LoadLibraryA("win32u.dll");
    CHECK(mod != NULL);

    KmtFn enum_adapters2 = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIEnumAdapters2");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDICloseAdapter");
    KmtFn create_device = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDICreateDevice");
    KmtFn destroy_device = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIDestroyDevice");
    KmtFn mark_error = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIMarkDeviceAsError");
    KmtFn create_alloc2 = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDICreateAllocation2");
    KmtFn destroy_alloc2 = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIDestroyAllocation2");
    KmtFn create_sync2 = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDICreateSynchronizationObject2");
    KmtFn destroy_sync = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIDestroySynchronizationObject");
    KmtFn open_sync_nt2 = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIOpenSyncObjectFromNtHandle2");
    KmtFn get_shared_luid = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIGetSharedResourceAdapterLuid");
    KmtFn open_nt_name = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIOpenNtHandleFromName");
    KmtFn configure_shared = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIConfigureSharedResource");

    KmtFn set_fse_block = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDISetFSEBlock");
    KmtFn query_fse_block = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIQueryFSEBlock");
    KmtFn create_bundle = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDICreateBundleObject");
    KmtFn extract_bundle = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIExtractBundleObject");
    KmtFn get_res_present_priv = (KmtFn)(void *)GetProcAddress(mod, "NtGdiDdDDIGetResourcePresentPrivateDriverData");

    CHECK(enum_adapters2 && close_adapter && create_device && destroy_device && mark_error);
    CHECK(create_alloc2 && destroy_alloc2 && create_sync2 && destroy_sync);
    CHECK(open_sync_nt2 && get_shared_luid && open_nt_name && configure_shared);
    CHECK(set_fse_block && query_fse_block && create_bundle && extract_bundle && get_res_present_priv);

    // 1. Null-pointer validation across all 5 exports.
    SetLastError(0x7474);
    CHECK(set_fse_block(NULL) == INVALID_PARAM);
    CHECK(query_fse_block(NULL) == INVALID_PARAM);
    CHECK(create_bundle(NULL) == INVALID_PARAM);
    CHECK(extract_bundle(NULL) == INVALID_PARAM);
    CHECK(get_res_present_priv(NULL) == INVALID_PARAM);
    CHECK(GetLastError() == 0x7474);

    AdapterInfo info;
    memset(&info, 0, sizeof(info));
    EnumAdapters2Desc ea = {1, &info};
    CHECK(enum_adapters2(&ea) == 0);

    if (ea.count > 0) {
        // 2. NtGdiDdDDISetFSEBlock / NtGdiDdDDIQueryFSEBlock (including unaligned I/O).
        BYTE fse_raw[22];
        memset(fse_raw, 0x5a, sizeof(fse_raw));

        SetFseBlockDesc sfb = {{0, 0}, 0, 0, 1};
        memcpy(fse_raw + 1, &sfb, sizeof(sfb));
        CHECK(set_fse_block(fse_raw + 1) == INVALID_PARAM);
        CHECK(query_fse_block(fse_raw + 1) == INVALID_PARAM);

        // Bad hAdapter.
        sfb.AdapterLuid = info.luid;
        sfb.hAdapter = 0xdeadbeefu;
        memcpy(fse_raw + 1, &sfb, sizeof(sfb));
        CHECK(set_fse_block(fse_raw + 1) == INVALID_PARAM);

        // Mismatched LUID vs hAdapter.
        sfb.AdapterLuid.LowPart = info.luid.LowPart ^ 1u;
        sfb.hAdapter = info.handle;
        memcpy(fse_raw + 1, &sfb, sizeof(sfb));
        CHECK(set_fse_block(fse_raw + 1) == INVALID_PARAM);
        CHECK(query_fse_block(fse_raw + 1) == INVALID_PARAM);

        // Reserved flag bit rejected.
        sfb.AdapterLuid = info.luid;
        sfb.Flags = 2u;
        memcpy(fse_raw + 1, &sfb, sizeof(sfb));
        CHECK(set_fse_block(fse_raw + 1) == INVALID_PARAM);

        // Invalid VidPnSourceId.
        sfb.Flags = 1u;
        sfb.VidPnSourceId = 0xffffffffu;
        memcpy(fse_raw + 1, &sfb, sizeof(sfb));
        CHECK(set_fse_block(fse_raw + 1) == INVALID_SOURCE);
        CHECK(query_fse_block(fse_raw + 1) == INVALID_SOURCE);

        if (info.sources > 0) {
            // Reset via LUID-only, verify 0.
            sfb.AdapterLuid = info.luid;
            sfb.hAdapter = 0;
            sfb.VidPnSourceId = 0;
            sfb.Flags = 0;
            memcpy(fse_raw + 1, &sfb, sizeof(sfb));
            CHECK(set_fse_block(fse_raw + 1) == 0);

            QueryFseBlockDesc qfb = {info.luid, 0, 0, 0xaaaaaaaaU};
            memcpy(fse_raw + 1, &qfb, sizeof(qfb));
            CHECK(query_fse_block(fse_raw + 1) == 0);
            memcpy(&qfb, fse_raw + 1, sizeof(qfb));
            CHECK(qfb.Flags == 0);

            // Set via hAdapter-only (zero LUID), verify Blocked == 1 and Reserved == 0.
            sfb.AdapterLuid.LowPart = 0;
            sfb.AdapterLuid.HighPart = 0;
            sfb.hAdapter = info.handle;
            sfb.Flags = 1u;
            memcpy(fse_raw + 1, &sfb, sizeof(sfb));
            CHECK(set_fse_block(fse_raw + 1) == 0);

            qfb.AdapterLuid = info.luid;
            qfb.hAdapter = info.handle;
            qfb.VidPnSourceId = 0;
            qfb.Flags = 0xfffffffeU;
            memcpy(fse_raw + 1, &qfb, sizeof(qfb));
            CHECK(query_fse_block(fse_raw + 1) == 0);
            memcpy(&qfb, fse_raw + 1, sizeof(qfb));
            CHECK(qfb.Flags == 1u);

            // Clear block and verify 0.
            sfb.AdapterLuid = info.luid;
            sfb.hAdapter = 0;
            sfb.Flags = 0;
            memcpy(fse_raw + 1, &sfb, sizeof(sfb));
            CHECK(set_fse_block(fse_raw + 1) == 0);
            CHECK(query_fse_block(fse_raw + 1) == 0);
            memcpy(&qfb, fse_raw + 1, sizeof(qfb));
            CHECK(qfb.Flags == 0);
        }
        CHECK(fse_raw[0] == 0x5a && fse_raw[21] == 0x5a);

        // 3. Create device, resources, and sync objects for bundle + present private data tests.
        CreateDeviceDesc dev_desc;
        memset(&dev_desc, 0, sizeof(dev_desc));
        dev_desc.adapter = info.handle;
        CHECK(create_device(&dev_desc) == 0 && dev_desc.device != 0);

        void *page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(page != NULL);
        memset(page, 0x42, 4096);

        UINT res_nt = 0, alloc_nt = 0;
        UINT res_priv = 0, alloc_priv = 0;
        UINT sync_nt = 0, sync_priv = 0;
        volatile UINT64 *cpu_nt = NULL;
        volatile UINT64 *cpu_priv = NULL;
        CHECK(make_resource(create_alloc2, dev_desc.device, page, 1, &res_nt, &alloc_nt) == 0);
        CHECK(make_resource(create_alloc2, dev_desc.device, page, 0, &res_priv, &alloc_priv) == 0);
        CHECK(make_fence(create_sync2, dev_desc.device, 23, 1, &sync_nt, &cpu_nt) == 0);
        CHECK(make_fence(create_sync2, dev_desc.device, 7, 0, &sync_priv, &cpu_priv) == 0);

        // 4. NtGdiDdDDICreateBundleObject / NtGdiDdDDIExtractBundleObject.
        UINT bad_objs[2] = {res_nt, res_priv};
        UINT good_objs[2] = {res_nt, sync_nt};
        CreateBundleObjectDesc cb;
        memset(&cb, 0, sizeof(cb));
        cb.cObjects = 2;
        cb.phObjects = bad_objs;
        cb.dwBundleDesiredAccess = 1;
        CHECK(create_bundle(&cb) == INVALID_PARAM && cb.hNtBundleHandle == NULL);

        UINT bad_syncs[2] = {res_nt, sync_priv};
        cb.phObjects = bad_syncs;
        CHECK(create_bundle(&cb) == INVALID_PARAM && cb.hNtBundleHandle == NULL);

        cb.phObjects = good_objs;
        cb.dwBundleDesiredAccess = 0;
        CHECK(create_bundle(&cb) == ACCESS_DENIED_ST);
        cb.dwBundleDesiredAccess = 1;
        cb.cObjects = 0;
        CHECK(create_bundle(&cb) == INVALID_PARAM);
        cb.cObjects = 17;
        CHECK(create_bundle(&cb) == INVALID_PARAM);

        static WCHAR bundle_name_buf[] = L"\\BaseNamedObjects\\ZeroKmtDeviceBundle";
        static WCHAR item_name_buf[] = L"\\BaseNamedObjects\\ZeroKmtDeviceBundleItem0";
        GuestUnicodeString bundle_us = {
            (USHORT)(wcslen(bundle_name_buf) * sizeof(WCHAR)),
            (USHORT)(wcslen(bundle_name_buf) * sizeof(WCHAR)),
            0,
            bundle_name_buf
        };
        GuestObjectAttributes bundle_oa = {48, 0, NULL, &bundle_us, 0x40, 0, NULL, NULL};

        GuestUnicodeString item_us = {
            (USHORT)(wcslen(item_name_buf) * sizeof(WCHAR)),
            (USHORT)(wcslen(item_name_buf) * sizeof(WCHAR)),
            0,
            item_name_buf
        };
        GuestObjectAttributes item_oa = {48, 0, NULL, &item_us, 0x40, 0, NULL, NULL};
        GuestObjectAttributes *item_oas[2] = {&item_oa, NULL};

        BYTE cb_raw[50];
        memset(cb_raw, 0xee, sizeof(cb_raw));
        cb.cObjects = 2;
        cb.phObjects = good_objs;
        cb.ppObjectAttributes = item_oas;
        cb.pBundleObjectAttributes = &bundle_oa;
        cb.dwBundleDesiredAccess = 1;
        cb.hNtBundleHandle = NULL;
        memcpy(cb_raw + 1, &cb, sizeof(cb));
        CHECK(create_bundle(cb_raw + 1) == 0);
        memcpy(&cb, cb_raw + 1, sizeof(cb));
        CHECK(cb.hNtBundleHandle != NULL);
        CHECK(cb_raw[0] == 0xee && cb_raw[49] == 0xee);
        HANDLE h_bundle = cb.hNtBundleHandle;

        // Duplicate bundle name fails with NAME_COLLISION.
        cb.hNtBundleHandle = NULL;
        CHECK(create_bundle(&cb) == NAME_COLLISION_ST && cb.hNtBundleHandle == NULL);

        // Extract validation: wrong count, excessive access, invalid handle, overlapping output.
        DWORD bad_access[2] = {1, 2};
        DWORD ok_access[2] = {1, 1};
        HANDLE out_handles[2] = {NULL, NULL};

        ExtractBundleObjectDesc eb = {h_bundle, 1, ok_access, out_handles};
        CHECK(extract_bundle(&eb) == INVALID_PARAM);
        eb.cObjects = 2;
        eb.pdwDesiredAccess = bad_access;
        CHECK(extract_bundle(&eb) == ACCESS_DENIED_ST && out_handles[0] == NULL && out_handles[1] == NULL);
        eb.pdwDesiredAccess = ok_access;
        eb.hNtBundleHandle = (HANDLE)(ULONG_PTR)0xdeadbeef;
        CHECK(extract_bundle(&eb) == INVALID_HANDLE_ST);
        eb.hNtBundleHandle = h_bundle;
        eb.phNtHandles = (HANDLE *)&eb;
        CHECK(extract_bundle(&eb) == INVALID_PARAM);

        // Unaligned successful extraction.
        BYTE eb_raw[34];
        memset(eb_raw, 0x44, sizeof(eb_raw));
        eb.phNtHandles = out_handles;
        memcpy(eb_raw + 1, &eb, sizeof(eb));
        CHECK(extract_bundle(eb_raw + 1) == 0);
        CHECK(eb_raw[0] == 0x44 && eb_raw[33] == 0x44);
        CHECK(out_handles[0] != NULL && out_handles[1] != NULL && out_handles[0] != out_handles[1]);

        // Extracting from a non-bundle NT handle fails with TYPE_MISMATCH.
        eb.hNtBundleHandle = out_handles[0];
        CHECK(extract_bundle(&eb) == TYPE_MISMATCH_ST);

        // Extracted resource NT handle works with NtGdiDdDDIGetSharedResourceAdapterLuid.
        SharedResourceAdapterLuidDesc luid_desc = {0, out_handles[0], {0, 0}};
        CHECK(get_shared_luid(&luid_desc) == 0);
        CHECK(luid_desc.AdapterLuid.LowPart == info.luid.LowPart &&
              luid_desc.AdapterLuid.HighPart == info.luid.HighPart);

        // Extracted sync NT handle works with NtGdiDdDDIOpenSyncObjectFromNtHandle2.
        BYTE open_sync[88];
        memset(open_sync, 0, sizeof(open_sync));
        memcpy(open_sync + 0, &out_handles[1], 8);
        memcpy(open_sync + 8, &dev_desc.device, 4);
        CHECK(open_sync_nt2(open_sync) == 0);
        UINT opened_sync = 0;
        volatile UINT64 *opened_cpu = NULL;
        memcpy(&opened_sync, open_sync + 16, 4);
        memcpy(&opened_cpu, open_sync + 24, 8);
        CHECK(opened_sync != 0 && opened_cpu != NULL && *opened_cpu == 23);

        // Named bundle item is discoverable via OpenNtHandleFromName while bundle lives.
        OpenNtHandleFromNameDesc on = {1, &item_oa, NULL};
        CHECK(open_nt_name(&on) == 0 && on.hNtHandle != NULL);
        CHECK(CloseHandle(on.hNtHandle));

        // Disabling shared access on resource blocks bundle extraction atomically.
        ConfigureSharedResourceDesc cfg = {dev_desc.device, res_nt, 0, GetCurrentProcess(), 0};
        CHECK(configure_shared(&cfg) == 0);
        HANDLE blocked_out[2] = {NULL, NULL};
        eb.hNtBundleHandle = h_bundle;
        eb.phNtHandles = blocked_out;
        CHECK(extract_bundle(&eb) == ACCESS_DENIED_ST && blocked_out[0] == NULL && blocked_out[1] == NULL);
        cfg.AllowAccess = 1;
        CHECK(configure_shared(&cfg) == 0);

        // Closing bundle keeps extracted handles alive; closing all unregisters both names.
        CHECK(CloseHandle(h_bundle));
        CHECK(get_shared_luid(&luid_desc) == 0);
        CHECK(CloseHandle(out_handles[0]));
        CHECK(CloseHandle(out_handles[1]));
        on.hNtHandle = NULL;
        CHECK(open_nt_name(&on) == NAME_NOT_FOUND_ST);

        // Recreating the named bundle succeeds once all handles are closed.
        cb.hNtBundleHandle = NULL;
        CHECK(create_bundle(&cb) == 0 && cb.hNtBundleHandle != NULL);
        CHECK(CloseHandle(cb.hNtBundleHandle));

        // Destroy sync objects before marking the device as error (which clears device syncs).
        CHECK(destroy_sync(&opened_sync) == 0);
        CHECK(destroy_sync(&sync_nt) == 0);
        CHECK(destroy_sync(&sync_priv) == 0);

        // 5. NtGdiDdDDIGetResourcePresentPrivateDriverData.
        BYTE priv_raw[18];
        memset(priv_raw, 0x99, sizeof(priv_raw));
        BYTE data_buf[32];
        memset(data_buf, 0x77, sizeof(data_buf));

        GetResourcePresentPrivateDriverDataDesc gpd = {0, 0, NULL};
        memcpy(priv_raw + 1, &gpd, sizeof(gpd));
        CHECK(get_res_present_priv(priv_raw + 1) == INVALID_PARAM);

        // Allocation handle (not resource handle) rejected.
        gpd.hResource = alloc_priv;
        memcpy(priv_raw + 1, &gpd, sizeof(gpd));
        CHECK(get_res_present_priv(priv_raw + 1) == INVALID_PARAM);

        // Nonzero size with NULL or overlapping buffer rejected.
        gpd.hResource = res_priv;
        gpd.PrivateDriverDataSize = 16;
        gpd.pPrivateDriverData = NULL;
        memcpy(priv_raw + 1, &gpd, sizeof(gpd));
        CHECK(get_res_present_priv(priv_raw + 1) == INVALID_PARAM);
        gpd.pPrivateDriverData = priv_raw + 1;
        memcpy(priv_raw + 1, &gpd, sizeof(gpd));
        CHECK(get_res_present_priv(priv_raw + 1) == INVALID_PARAM);

        // Zero-capacity probes return STATUS_INVALID_BUFFER_SIZE.
        gpd.PrivateDriverDataSize = 0;
        gpd.pPrivateDriverData = NULL;
        memcpy(priv_raw + 1, &gpd, sizeof(gpd));
        CHECK(get_res_present_priv(priv_raw + 1) == (LONG)0xc0000206);
        memcpy(&gpd, priv_raw + 1, sizeof(gpd));
        CHECK(gpd.PrivateDriverDataSize == 0);

        // Valid resource: writable buffer reports 0 bytes and leaves buffer untouched.
        gpd.PrivateDriverDataSize = sizeof(data_buf);
        gpd.pPrivateDriverData = data_buf;
        memcpy(priv_raw + 1, &gpd, sizeof(gpd));
        CHECK(get_res_present_priv(priv_raw + 1) == 0);
        memcpy(&gpd, priv_raw + 1, sizeof(gpd));
        CHECK(gpd.PrivateDriverDataSize == 0);
        for (size_t i = 0; i < sizeof(data_buf); i++) {
            CHECK(data_buf[i] == 0x77);
        }

        // Device marked error -> STATUS_DEVICE_REMOVED; after destroy -> STATUS_INVALID_PARAMETER.
        UINT err_pkt[2] = {dev_desc.device, 0x80000006u};
        CHECK(mark_error(err_pkt) == 0);
        gpd.PrivateDriverDataSize = 0;
        gpd.pPrivateDriverData = NULL;
        memcpy(priv_raw + 1, &gpd, sizeof(gpd));
        CHECK(get_res_present_priv(priv_raw + 1) == DEVICE_REMOVED_ST);

        UINT drop_priv[6] = {dev_desc.device, res_priv, 0, 0, 0, 0};
        UINT drop_nt[6] = {dev_desc.device, res_nt, 0, 0, 0, 0};
        CHECK(destroy_alloc2(drop_priv) == 0);
        CHECK(get_res_present_priv(priv_raw + 1) == INVALID_PARAM);
        CHECK(priv_raw[0] == 0x99 && priv_raw[17] == 0x99);

        CHECK(destroy_alloc2(drop_nt) == 0);
        CHECK(VirtualFree(page, 0, MEM_RELEASE));
        CHECK(destroy_device(&dev_desc.device) == 0);
        CHECK(close_adapter(&info.handle) == 0);
    }

    // Re-verify last-error preservation across direct win32u syscalls.
    SetLastError(0x7474);
    CHECK(set_fse_block(NULL) == INVALID_PARAM);
    CHECK(query_fse_block(NULL) == INVALID_PARAM);
    CHECK(create_bundle(NULL) == INVALID_PARAM);
    CHECK(extract_bundle(NULL) == INVALID_PARAM);
    CHECK(get_res_present_priv(NULL) == INVALID_PARAM);
    CHECK(GetLastError() == 0x7474);

    puts("PASS zero_kmt_device");
    return 0;
}
