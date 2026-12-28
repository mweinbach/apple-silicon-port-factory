// Win64 guest test for win32u D3DKMT hybrid query value cache, named NT bundle
// open, and FlipManager shared-resource adapter-LUID syscalls:
//   - NtGdiDdDDICacheHybridQueryValue
//   - NtGdiDdDDIGetCachedHybridQueryValue
//   - NtGdiDdDDIOpenBundleObjectNtHandleFromName
//   - NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG (WINAPI *KmtFn)(void *);
typedef LONG (WINAPI *ShareObjectsFn)(UINT, const UINT *, const void *, DWORD, HANDLE *);

#define INVALID_PARAM     ((LONG)0xc000000d)
#define INVALID_HANDLE_ST ((LONG)0xc0000008)
#define ACCESS_DENIED_ST  ((LONG)0xc0000022)
#define TYPE_MISMATCH_ST  ((LONG)0xc0000024)
#define NAME_NOT_FOUND_ST ((LONG)0xc0000034)

#define OBJ_INHERIT          0x00000002u
#define OBJ_CASE_INSENSITIVE 0x00000040u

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
    UINT32 State;
    LUID AdapterLuid;
    BOOL bUserPreferenceQuery;
    UINT32 QueryType;
} HybridQueryListDesc;

typedef struct {
    DWORD dwDesiredAccess;
    GuestObjectAttributes *pObjAttrib;
    HANDLE hNtHandle;
} OpenBundleNameDesc;

typedef struct {
    UINT hGlobalShare;
    HANDLE hNtHandle;
    LUID AdapterLuid;
} SharedResourceAdapterLuidDesc;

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
    UINT hDevice;
    UINT hResource;
    BYTE IsDwm;
    HANDLE hProcess;
    BYTE AllowAccess;
} ConfigureSharedResourceDesc;

_Static_assert(sizeof(GuestUnicodeString) == 16, "UNICODE_STRING size");
_Static_assert(sizeof(GuestObjectAttributes) == 48, "OBJECT_ATTRIBUTES size");

_Static_assert(sizeof(HybridQueryListDesc) == 20, "D3DKMT_HYBRID_LIST size");
_Static_assert(offsetof(HybridQueryListDesc, State) == 0, "HYBRID_LIST State offset");
_Static_assert(offsetof(HybridQueryListDesc, AdapterLuid) == 4, "HYBRID_LIST AdapterLuid offset");
_Static_assert(offsetof(HybridQueryListDesc, bUserPreferenceQuery) == 12, "HYBRID_LIST bUserPreferenceQuery offset");
_Static_assert(offsetof(HybridQueryListDesc, QueryType) == 16, "HYBRID_LIST QueryType offset");

_Static_assert(sizeof(OpenBundleNameDesc) == 24, "D3DKMT_OPENBUNDLEOBJECTNTHANDLEFROMNAME size");
_Static_assert(offsetof(OpenBundleNameDesc, dwDesiredAccess) == 0, "OPENBUNDLE access offset");
_Static_assert(offsetof(OpenBundleNameDesc, pObjAttrib) == 8, "OPENBUNDLE pObjAttrib offset");
_Static_assert(offsetof(OpenBundleNameDesc, hNtHandle) == 16, "OPENBUNDLE hNtHandle offset");

_Static_assert(sizeof(SharedResourceAdapterLuidDesc) == 24, "D3DKMT_GETSHAREDRESOURCEADAPTERLUID size");
_Static_assert(offsetof(SharedResourceAdapterLuidDesc, hGlobalShare) == 0, "LUID hGlobalShare offset");
_Static_assert(offsetof(SharedResourceAdapterLuidDesc, hNtHandle) == 8, "LUID hNtHandle offset");
_Static_assert(offsetof(SharedResourceAdapterLuidDesc, AdapterLuid) == 16, "LUID AdapterLuid offset");

_Static_assert(sizeof(CreateBundleObjectDesc) == 48, "D3DKMT_CREATEBUNDLEOBJECT size");
_Static_assert(sizeof(ExtractBundleObjectDesc) == 32, "D3DKMT_EXTRACTBUNDLEOBJECT size");
_Static_assert(sizeof(ConfigureSharedResourceDesc) == 32, "D3DKMT_CONFIGURESHAREDRESOURCE size");

static void init_oa(GuestUnicodeString *us, GuestObjectAttributes *oa, WCHAR *name, ULONG attrs) {
    size_t len = wcslen(name) * sizeof(WCHAR);
    memset(us, 0, sizeof(*us));
    us->Length = (USHORT)len;
    us->MaximumLength = (USHORT)len;
    us->Buffer = name;
    memset(oa, 0, sizeof(*oa));
    oa->Length = sizeof(*oa);
    oa->ObjectName = us;
    oa->Attributes = attrs;
}

static int make_resource(KmtFn create_alloc2, UINT device, void *page, int nt_shared,
                          UINT *out_res, UINT *out_global) {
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
    UINT flags = nt_shared ? (0x10000u | 0x20u | 1u | 2u | 0x40u) : (0x10000u | 0x20u | 1u | 2u);
    memcpy(desc + 56, &flags, 4);
    CHECK(create_alloc2(desc) == 0);
    memcpy(out_res, desc + 4, 4);
    memcpy(out_global, desc + 8, 4);
    CHECK(*out_res != 0);
    return 0;
}

static int make_nt_fence(KmtFn create_sync2, UINT device, UINT64 initial,
                          UINT *out_sync, volatile UINT64 **out_cpu) {
    BYTE buf[96];
    memset(buf, 0, sizeof(buf));
    memcpy(buf + 0, &device, 4);
    UINT ty = 5;
    memcpy(buf + 8, &ty, 4);
    UINT flags = 3u; // Shared | NtSecuritySharing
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
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);
    CHECK(is_port_builtin(win32u));

    KmtFn cache_hybrid = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICacheHybridQueryValue");
    KmtFn get_hybrid = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIGetCachedHybridQueryValue");
    KmtFn open_bundle_name = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIOpenBundleObjectNtHandleFromName");
    KmtFn get_luid_fm = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager");
    CHECK(cache_hybrid && get_hybrid && open_bundle_name && get_luid_fm);

    KmtFn enum2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIEnumAdapters2");
    KmtFn close_adapter = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICloseAdapter");
    KmtFn create_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateDevice");
    KmtFn destroy_device = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIDestroyDevice");
    KmtFn create_alloc2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateAllocation2");
    KmtFn create_sync2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateSynchronizationObject2");
    KmtFn open_sync_nt2 = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIOpenSyncObjectFromNtHandle2");
    KmtFn create_bundle = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDICreateBundleObject");
    KmtFn extract_bundle = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIExtractBundleObject");
    KmtFn get_luid_std = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIGetSharedResourceAdapterLuid");
    KmtFn configure_shared = (KmtFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIConfigureSharedResource");
    ShareObjectsFn share_objects = (ShareObjectsFn)(void *)GetProcAddress(win32u, "NtGdiDdDDIShareObjects");
    CHECK(enum2 && close_adapter && create_device && destroy_device);
    CHECK(create_alloc2 && create_sync2 && open_sync_nt2);
    CHECK(create_bundle && extract_bundle && get_luid_std && configure_shared && share_objects);

    // 1. Null and unmapped pointer validation across all 4 exports (LastError preserved).
    SetLastError(0x7474);
    CHECK(cache_hybrid(NULL) == INVALID_PARAM);
    CHECK(get_hybrid(NULL) == INVALID_PARAM);
    CHECK(open_bundle_name(NULL) == INVALID_PARAM);
    CHECK(get_luid_fm(NULL) == INVALID_PARAM);
    CHECK(cache_hybrid((void *)(uintptr_t)0x1000) == INVALID_PARAM);
    CHECK(get_hybrid((void *)(uintptr_t)0x1000) == INVALID_PARAM);
    CHECK(open_bundle_name((void *)(uintptr_t)0x1000) == INVALID_PARAM);
    CHECK(get_luid_fm((void *)(uintptr_t)0x1000) == INVALID_PARAM);
    CHECK(GetLastError() == 0x7474);

    // Enumerate the live guest adapter.
    AdapterInfo info;
    memset(&info, 0, sizeof(info));
    EnumAdapters2Desc ea = {1, &info};
    CHECK(enum2(&ea) == 0);

    // 2. NtGdiDdDDICacheHybridQueryValue & NtGdiDdDDIGetCachedHybridQueryValue.
    {
        BYTE raw[sizeof(HybridQueryListDesc) + 2];
        memset(raw, 0xa5, sizeof(raw));

        // Negative: QueryType 0 with zero or bogus LUID leaves State intact.
        HybridQueryListDesc hq;
        hq.State = 0x55551111u;
        hq.AdapterLuid.LowPart = 0;
        hq.AdapterLuid.HighPart = 0;
        hq.bUserPreferenceQuery = TRUE;
        hq.QueryType = 0;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(cache_hybrid(raw + 1) == INVALID_PARAM);
        CHECK(get_hybrid(raw + 1) == INVALID_PARAM);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 0x55551111u);

        hq.AdapterLuid.LowPart = info.luid.LowPart ^ 0x12345678u;
        hq.AdapterLuid.HighPart = info.luid.HighPart;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(cache_hybrid(raw + 1) == INVALID_PARAM);
        CHECK(get_hybrid(raw + 1) == INVALID_PARAM);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 0x55551111u);

        // Positive: QueryType 1 & 2 per-process write-once slots (independent of AdapterLuid).
        hq.State = 0xaaaa0001u;
        hq.AdapterLuid.LowPart = 0;
        hq.AdapterLuid.HighPart = 0;
        hq.bUserPreferenceQuery = 0x13572468;
        hq.QueryType = 1;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(get_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 0u);
        CHECK(hq.bUserPreferenceQuery == 0x13572468);

        // Caching 0 keeps slot 1 eligible; first non-zero value sticks.
        hq.State = 0u;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(cache_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 0u);

        hq.State = 2u;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(cache_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 2u);

        hq.State = 7u;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(cache_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 2u);

        hq.State = 0xffffffffu;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(get_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 2u);

        // Slot 2 is independent of slot 1.
        hq.State = 0xbbbb0002u;
        hq.QueryType = 2;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(get_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 0u);

        hq.State = 3u;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(cache_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 3u);

        hq.State = 9u;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(cache_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 3u);

        // QueryType >= 3 contract from dxgkrnl.sys: STATUS_SUCCESS, Cache echoes input, Get returns 0.
        hq.State = 0x42u;
        hq.QueryType = 3;
        memcpy(raw + 1, &hq, sizeof(hq));
        CHECK(cache_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 0x42u);

        CHECK(get_hybrid(raw + 1) == 0);
        memcpy(&hq, raw + 1, sizeof(hq));
        CHECK(hq.State == 0u);

        // Positive: QueryType 0 on live adapter LUID.
        if (ea.count > 0 && (info.luid.LowPart != 0 || info.luid.HighPart != 0)) {
            hq.State = 0xcccc0000u;
            hq.AdapterLuid = info.luid;
            hq.bUserPreferenceQuery = 0x0badf00d;
            hq.QueryType = 0;
            memcpy(raw + 1, &hq, sizeof(hq));
            CHECK(get_hybrid(raw + 1) == 0);
            memcpy(&hq, raw + 1, sizeof(hq));
            CHECK(hq.State == 0u);
            CHECK(hq.AdapterLuid.LowPart == info.luid.LowPart);
            CHECK(hq.AdapterLuid.HighPart == info.luid.HighPart);
            CHECK(hq.bUserPreferenceQuery == 0x0badf00d);

            hq.State = 4u;
            memcpy(raw + 1, &hq, sizeof(hq));
            CHECK(cache_hybrid(raw + 1) == 0);
            memcpy(&hq, raw + 1, sizeof(hq));
            CHECK(hq.State == 4u);

            hq.State = 11u;
            memcpy(raw + 1, &hq, sizeof(hq));
            CHECK(cache_hybrid(raw + 1) == 0);
            memcpy(&hq, raw + 1, sizeof(hq));
            CHECK(hq.State == 4u);

            hq.State = 0u;
            memcpy(raw + 1, &hq, sizeof(hq));
            CHECK(get_hybrid(raw + 1) == 0);
            memcpy(&hq, raw + 1, sizeof(hq));
            CHECK(hq.State == 4u);
        }

        // Read-only writeback slot rejected; readable-only tail across RW->RO boundary succeeds.
        BYTE *pages = (BYTE *)VirtualAlloc(NULL, 32768, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        BYTE *tail = pages + 16384; // distinct host page even on Apple Silicon
        hq.State = 5u;
        hq.AdapterLuid = info.luid;
        hq.bUserPreferenceQuery = 0;
        hq.QueryType = 1;
        memcpy(tail + 64, &hq, sizeof(hq));
        hq.State = 0u;
        memcpy(tail - 4, &hq, sizeof(hq));
        DWORD old_prot = 0;
        CHECK(VirtualProtect(tail, 4096, PAGE_READONLY, &old_prot));
        CHECK(cache_hybrid(tail + 64) == INVALID_PARAM);
        CHECK(get_hybrid(tail + 64) == INVALID_PARAM);
        CHECK(get_hybrid(tail - 4) == 0);
        UINT32 got_state = 0;
        memcpy(&got_state, tail - 4, sizeof(got_state));
        CHECK(got_state == 2u);

        CHECK(VirtualProtect(tail, 4096, PAGE_READWRITE, &old_prot));
        memcpy(tail - 2, &hq, sizeof(hq));
        CHECK(VirtualProtect(tail, 4096, PAGE_READONLY, &old_prot));
        CHECK(cache_hybrid(tail - 2) == INVALID_PARAM);
        CHECK(get_hybrid(tail - 2) == INVALID_PARAM);
        CHECK(VirtualProtect(tail, 4096, PAGE_READWRITE, &old_prot));
        CHECK(VirtualFree(pages, 0, MEM_RELEASE));

        CHECK(raw[0] == 0xa5 && raw[sizeof(raw) - 1] == 0xa5);
    }

    // 3. NtGdiDdDDIOpenBundleObjectNtHandleFromName &
    //    NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager on real KMT objects.
    if (ea.count > 0 && info.handle != 0) {
        CreateDeviceDesc cd;
        memset(&cd, 0, sizeof(cd));
        cd.adapter = info.handle;
        CHECK(create_device(&cd) == 0);
        CHECK(cd.device != 0);

        void *sysmem = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(sysmem != NULL);
        memset(sysmem, 0x77, 4096);

        UINT res_nt = 0, dummy_global = 0;
        UINT res_global = 0, h_global = 0;
        CHECK(make_resource(create_alloc2, cd.device, sysmem, 1, &res_nt, &dummy_global) == 0);
        CHECK(make_resource(create_alloc2, cd.device, sysmem, 0, &res_global, &h_global) == 0);
        CHECK(dummy_global == 0 && h_global != 0);

        UINT sync_nt = 0;
        volatile UINT64 *fence_cpu = NULL;
        CHECK(make_nt_fence(create_sync2, cd.device, 57ULL, &sync_nt, &fence_cpu) == 0);

        WCHAR bundle_name[] = L"\\BaseNamedObjects\\ZeroKstats74Bundle";
        WCHAR bundle_name_lower[] = L"\\BaseNamedObjects\\zerokstats74bundle";
        WCHAR item_name[] = L"\\BaseNamedObjects\\ZeroKstats74ItemRes";
        WCHAR missing_name[] = L"\\BaseNamedObjects\\ZeroKstats74Missing";
        WCHAR event_obj_name[] = L"\\BaseNamedObjects\\ZeroKstats74Event";

        GuestUnicodeString bundle_us, bundle_lower_us, item_us, missing_us, event_us;
        GuestObjectAttributes bundle_oa, bundle_lower_oa, item_oa, missing_oa, event_oa;
        init_oa(&bundle_us, &bundle_oa, bundle_name, OBJ_CASE_INSENSITIVE);
        init_oa(&bundle_lower_us, &bundle_lower_oa, bundle_name_lower,
                OBJ_CASE_INSENSITIVE | OBJ_INHERIT);
        init_oa(&item_us, &item_oa, item_name, OBJ_CASE_INSENSITIVE);
        init_oa(&missing_us, &missing_oa, missing_name, OBJ_CASE_INSENSITIVE);
        init_oa(&event_us, &event_oa, event_obj_name, OBJ_CASE_INSENSITIVE);

        HANDLE h_ev = CreateEventW(NULL, TRUE, FALSE, L"ZeroKstats74Event");
        CHECK(h_ev != NULL);

        UINT bundle_objs[2] = {res_nt, sync_nt};
        GuestObjectAttributes *item_oas[2] = {&item_oa, NULL};
        CreateBundleObjectDesc cb;
        memset(&cb, 0, sizeof(cb));
        cb.cObjects = 2;
        cb.phObjects = bundle_objs;
        cb.ppObjectAttributes = item_oas;
        cb.pBundleObjectAttributes = &bundle_oa;
        cb.dwBundleDesiredAccess = 1u;
        CHECK(create_bundle(&cb) == 0);
        HANDLE h_bundle_orig = cb.hNtBundleHandle;
        CHECK(h_bundle_orig != NULL);

        // Odd-aligned OpenBundleObjectNtHandleFromName buffer with guard bytes.
        BYTE open_raw[sizeof(OpenBundleNameDesc) + 2];
        memset(open_raw, 0x5a, sizeof(open_raw));
        HANDLE sentinel = (HANDLE)(uintptr_t)0x12345678u;

        // Negative: NULL pObjAttrib, unnamed OA, missing name, wrong object types, bad access.
        OpenBundleNameDesc ob;
        ob.dwDesiredAccess = 1u;
        ob.pObjAttrib = NULL;
        ob.hNtHandle = sentinel;
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == INVALID_PARAM);
        memcpy(&ob, open_raw + 1, sizeof(ob));
        CHECK(ob.hNtHandle == sentinel);

        GuestObjectAttributes unnamed_oa;
        memset(&unnamed_oa, 0, sizeof(unnamed_oa));
        unnamed_oa.Length = sizeof(unnamed_oa);
        unnamed_oa.Attributes = OBJ_CASE_INSENSITIVE;
        ob.pObjAttrib = &unnamed_oa;
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == INVALID_PARAM);

        ob.pObjAttrib = &missing_oa;
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == NAME_NOT_FOUND_ST);
        memcpy(&ob, open_raw + 1, sizeof(ob));
        CHECK(ob.hNtHandle == sentinel);

        ob.pObjAttrib = &item_oa;
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == TYPE_MISMATCH_ST);

        ob.pObjAttrib = &event_oa;
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == TYPE_MISMATCH_ST);

        ob.dwDesiredAccess = 0u;
        ob.pObjAttrib = &bundle_lower_oa;
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == ACCESS_DENIED_ST);

        ob.dwDesiredAccess = 0x01000000u; // ACCESS_SYSTEM_SECURITY
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == ACCESS_DENIED_ST);
        memcpy(&ob, open_raw + 1, sizeof(ob));
        CHECK(ob.hNtHandle == sentinel);

        // Positive: case-insensitive open with OBJ_INHERIT.
        ob.dwDesiredAccess = 1u;
        ob.pObjAttrib = &bundle_lower_oa;
        ob.hNtHandle = NULL;
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == 0);
        memcpy(&ob, open_raw + 1, sizeof(ob));
        HANDLE h_bundle_opened = ob.hNtHandle;
        CHECK(h_bundle_opened != NULL && h_bundle_opened != h_bundle_orig);

        DWORD hflags = 0;
        CHECK(GetHandleInformation(h_bundle_opened, &hflags));
        CHECK((hflags & HANDLE_FLAG_INHERIT) != 0);

        // Close original bundle handle; opened handle keeps bundle alive and extractable.
        CHECK(CloseHandle(h_bundle_orig));

        HANDLE extracted[2] = {NULL, NULL};
        DWORD desired[2] = {1u, 1u};
        ExtractBundleObjectDesc eb;
        eb.hNtBundleHandle = h_bundle_opened;
        eb.cObjects = 2;
        eb.pdwDesiredAccess = desired;
        eb.phNtHandles = extracted;
        CHECK(extract_bundle(&eb) == 0);
        HANDLE h_res_nt = extracted[0];
        HANDLE h_sync_nt = extracted[1];
        CHECK(h_res_nt != NULL && h_sync_nt != NULL && h_res_nt != h_sync_nt);

        // Verify extracted sync handle observes the live monitored fence value.
        BYTE open_sync[88];
        memset(open_sync, 0, sizeof(open_sync));
        memcpy(open_sync + 0, &h_sync_nt, 8);
        memcpy(open_sync + 8, &cd.device, 4);
        CHECK(open_sync_nt2(open_sync) == 0);
        volatile UINT64 *opened_cpu = NULL;
        memcpy(&opened_cpu, open_sync + 24, 8);
        CHECK(opened_cpu != NULL && *opened_cpu == 57ULL && *fence_cpu == 57ULL);

        // NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager: negative and positive checks.
        BYTE luid_raw[sizeof(SharedResourceAdapterLuidDesc) + 2];
        memset(luid_raw, 0xc3, sizeof(luid_raw));

        SharedResourceAdapterLuidDesc ld;
        memset(&ld, 0, sizeof(ld));
        ld.AdapterLuid.LowPart = 0x99999999u;
        ld.AdapterLuid.HighPart = 0x11111111;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == INVALID_PARAM);
        memcpy(&ld, luid_raw + 1, sizeof(ld));
        CHECK(ld.AdapterLuid.LowPart == 0x99999999u);

        // Both handles supplied -> INVALID_PARAM.
        ld.hGlobalShare = h_global;
        ld.hNtHandle = h_res_nt;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == INVALID_PARAM);

        // Unknown global share handle -> INVALID_PARAM.
        ld.hGlobalShare = 0xdeadbeefu;
        ld.hNtHandle = NULL;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == INVALID_PARAM);

        // Invalid NT handle -> INVALID_HANDLE.
        ld.hGlobalShare = 0;
        ld.hNtHandle = (HANDLE)(uintptr_t)0xdeadbeefu;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == INVALID_HANDLE_ST);

        // Wrong NT handle types (sync, bundle, event) -> TYPE_MISMATCH.
        ld.hNtHandle = h_sync_nt;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == TYPE_MISMATCH_ST);

        ld.hNtHandle = h_bundle_opened;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == TYPE_MISMATCH_ST);

        ld.hNtHandle = h_ev;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == TYPE_MISMATCH_ST);

        // Positive via extracted NT resource handle; matches GetSharedResourceAdapterLuid.
        ld.hGlobalShare = 0;
        ld.hNtHandle = h_res_nt;
        ld.AdapterLuid.LowPart = 0;
        ld.AdapterLuid.HighPart = 0;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == 0);
        memcpy(&ld, luid_raw + 1, sizeof(ld));
        CHECK(ld.AdapterLuid.LowPart == info.luid.LowPart);
        CHECK(ld.AdapterLuid.HighPart == info.luid.HighPart);

        SharedResourceAdapterLuidDesc std_ld;
        memset(&std_ld, 0, sizeof(std_ld));
        std_ld.hNtHandle = h_res_nt;
        CHECK(get_luid_std(&std_ld) == 0);
        CHECK(ld.AdapterLuid.LowPart == std_ld.AdapterLuid.LowPart);
        CHECK(ld.AdapterLuid.HighPart == std_ld.AdapterLuid.HighPart);

        // Positive via legacy global share handle.
        ld.hGlobalShare = h_global;
        ld.hNtHandle = NULL;
        ld.AdapterLuid.LowPart = 0;
        ld.AdapterLuid.HighPart = 0;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == 0);
        memcpy(&ld, luid_raw + 1, sizeof(ld));
        CHECK(ld.AdapterLuid.LowPart == info.luid.LowPart);
        CHECK(ld.AdapterLuid.HighPart == info.luid.HighPart);

        // Positive via direct NtGdiDdDDIShareObjects handle + ConfigureSharedResource denial.
        HANDLE h_direct_nt = NULL;
        CHECK(share_objects(1, &res_nt, NULL, 1u, &h_direct_nt) == 0);
        CHECK(h_direct_nt != NULL);
        ld.hGlobalShare = 0;
        ld.hNtHandle = h_direct_nt;
        ld.AdapterLuid.LowPart = 0;
        ld.AdapterLuid.HighPart = 0;
        memcpy(luid_raw + 1, &ld, sizeof(ld));
        CHECK(get_luid_fm(luid_raw + 1) == 0);
        memcpy(&ld, luid_raw + 1, sizeof(ld));
        CHECK(ld.AdapterLuid.LowPart == info.luid.LowPart);
        CHECK(ld.AdapterLuid.HighPart == info.luid.HighPart);

        ConfigureSharedResourceDesc cfg;
        memset(&cfg, 0, sizeof(cfg));
        cfg.hDevice = cd.device;
        cfg.hResource = res_nt;
        cfg.IsDwm = 0;
        cfg.hProcess = GetCurrentProcess();
        cfg.AllowAccess = 0;
        CHECK(configure_shared(&cfg) == 0);
        CHECK(get_luid_fm(luid_raw + 1) == ACCESS_DENIED_ST);
        cfg.AllowAccess = 1;
        CHECK(configure_shared(&cfg) == 0);

        // Read-only and page-straddling output checks with valid live handles.
        BYTE *pages = (BYTE *)VirtualAlloc(NULL, 32768, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        BYTE *tail = pages + 16384;
        ob.dwDesiredAccess = 1u;
        ob.pObjAttrib = &bundle_lower_oa;
        ob.hNtHandle = NULL;
        memcpy(tail + 32, &ob, sizeof(ob));
        memcpy(tail - 16, &ob, sizeof(ob));
        ld.hGlobalShare = 0;
        ld.hNtHandle = h_res_nt;
        ld.AdapterLuid.LowPart = 0;
        ld.AdapterLuid.HighPart = 0;
        memcpy(tail + 64, &ld, sizeof(ld));
        DWORD old_prot = 0;
        CHECK(VirtualProtect(tail, 4096, PAGE_READONLY, &old_prot));
        CHECK(open_bundle_name(tail + 32) == INVALID_PARAM);
        CHECK(open_bundle_name(tail - 16) == INVALID_PARAM);
        // Write valid FlipManager input header in RW page0; output AdapterLuid lies in RO page1.
        memcpy(tail - 16, &ld, 16);
        CHECK(get_luid_fm(tail + 64) == INVALID_PARAM);
        CHECK(get_luid_fm(tail - 16) == INVALID_PARAM);
        CHECK(VirtualProtect(tail, 4096, PAGE_READWRITE, &old_prot));
        CHECK(VirtualFree(pages, 0, MEM_RELEASE));

        // Closing the last bundle handle unregisters the bundle name.
        CHECK(CloseHandle(h_bundle_opened));
        ob.dwDesiredAccess = 1u;
        ob.pObjAttrib = &bundle_lower_oa;
        ob.hNtHandle = sentinel;
        memcpy(open_raw + 1, &ob, sizeof(ob));
        CHECK(open_bundle_name(open_raw + 1) == NAME_NOT_FOUND_ST);
        memcpy(&ob, open_raw + 1, sizeof(ob));
        CHECK(ob.hNtHandle == sentinel);

        CHECK(CloseHandle(h_direct_nt));
        CHECK(CloseHandle(h_res_nt));
        CHECK(CloseHandle(h_sync_nt));
        CHECK(CloseHandle(h_ev));
        CHECK(destroy_device(&cd.device) == 0);
        CHECK(VirtualFree(sysmem, 0, MEM_RELEASE));
        CHECK(close_adapter(&info.handle) == 0);

        CHECK(open_raw[0] == 0x5a && open_raw[sizeof(open_raw) - 1] == 0x5a);
        CHECK(luid_raw[0] == 0xc3 && luid_raw[sizeof(luid_raw) - 1] == 0xc3);
    }

    SetLastError(0x7474);
    CHECK(cache_hybrid(NULL) == INVALID_PARAM);
    CHECK(get_hybrid(NULL) == INVALID_PARAM);
    CHECK(open_bundle_name(NULL) == INVALID_PARAM);
    CHECK(get_luid_fm(NULL) == INVALID_PARAM);
    CHECK(GetLastError() == 0x7474);

    puts("PASS zero_kstats74");
    return 0;
}
