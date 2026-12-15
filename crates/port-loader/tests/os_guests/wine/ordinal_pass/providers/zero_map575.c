// Dynamic Win64 guest test for WBEM EVENT_MAP_INFO resolution via:
//   - tdh.dll!TdhpGetEventMapInfoWBEM(
//         WCHAR *mapName, SIZE_T lenInWcharsExclNul,
//         EVENT_MAP_INFO **map, ULONG *size) -> ULONG
//   - tdh.dll!TdhGetEventMapInformation(
//         PEVENT_RECORD pEvent, PWSTR pMapName,
//         PEVENT_MAP_INFO pBuffer, ULONG *pBufferSize) -> ULONG
//   - tdh.dll!TdhFormatProperty(
//         PTRACE_EVENT_INFO EventInfo, PEVENT_MAP_INFO MapInfo,
//         ULONG PointerSize, USHORT PropertyInType, USHORT PropertyOutType,
//         USHORT PropertyLength, USHORT UserDataLength, PBYTE UserData,
//         PULONG BufferSize, PWCHAR Buffer, PUSHORT UserDataConsumed) -> ULONG
//
// Targets WDK 16299 km/wmicore.mof root\wmi class definitions and property qualifiers:
//   1. MSStorageDriver_FailurePredictStatus.Reason
//      GUID {78ebc102-4cf9-11d2-ba4a-00a0c9062910} (L8364), uint32
//      ValueMap {"0", "255"}, Values {"Unknown", "Test - Not a failure"}
//   2. RegisteredGuids.GuidType
//      GUID {e3dff7bd-3915-11d2-9103-00c04fb998a2} (L9617), uint32
//      ValueMap {"0", "1", "2", "3"},
//      Values {"Trace Control Guid", "Trace Guid", "Data Guid", "Event Guid"}
//
// Cross-checks class definitions, CIM_UINT32 property types, and ValueMap/Values
// property qualifiers via WMI COM (IWbemLocator -> IWbemServices -> IWbemClassObject
// -> IWbemQualifierSet) without querying or inventing any instances.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define Z_PAGE_STRIDE                       0x4000u

#define Z_EVENT_HEADER_FLAG_CLASSIC_HEADER  0x0100u
#define Z_EVENTMAP_INFO_FLAG_MANIFEST_VALUEMAP 1u
#define Z_EVENTMAP_INFO_FLAG_MANIFEST_BITMAP   2u
#define Z_EVENTMAP_INFO_FLAG_WBEM_VALUEMAP     8u
#define Z_EVENTMAP_INFO_FLAG_WBEM_BITMAP       16u
#define Z_EVENTMAP_ENTRY_VALUETYPE_ULONG       0u
#define Z_EVENTMAP_ENTRY_VALUETYPE_STRING      1u

#define Z_ERROR_SUCCESS                     0u
#define Z_ERROR_NOT_SUPPORTED               50u
#define Z_ERROR_INVALID_PARAMETER           87u
#define Z_ERROR_BUFFER_OVERFLOW             111u
#define Z_ERROR_INSUFFICIENT_BUFFER         122u
#define Z_ERROR_NOACCESS                    998u
#define Z_ERROR_NOT_FOUND                   1168u
#define Z_ERROR_EVT_INVALID_EVENT_DATA      15005u

#define Z_TDH_INTYPE_NULL                   0u
#define Z_TDH_INTYPE_UNICODESTRING          1u
#define Z_TDH_INTYPE_UINT8                  4u
#define Z_TDH_INTYPE_UINT16                 6u
#define Z_TDH_INTYPE_INT32                  7u
#define Z_TDH_INTYPE_UINT32                 8u
#define Z_TDH_INTYPE_UINT64                 10u
#define Z_TDH_INTYPE_HEXINT32               20u
#define Z_TDH_OUTTYPE_NULL                  0u

#define Z_COINIT_MULTITHREADED              0x0u
#define Z_CLSCTX_INPROC_SERVER              0x1u
#define Z_RPC_E_CHANGED_MODE                ((HRESULT)0x80010106L)

#define Z_RPC_C_AUTHN_WINNT                 10u
#define Z_RPC_C_AUTHZ_NONE                  0u
#define Z_RPC_C_AUTHN_LEVEL_CALL            3u
#define Z_RPC_C_IMP_LEVEL_IMPERSONATE       3u
#define Z_EOAC_NONE                         0u

#define Z_WBEM_FLAG_USE_AMENDED_QUALIFIERS  0x00020000L
#define Z_WBEM_GENUS_CLASS                  1L
#define Z_WBEM_E_NOT_FOUND                  ((HRESULT)0x80041002L)
#define Z_CIM_UINT32                        19L

#define Z_VT_I4                             3u
#define Z_VT_BSTR                           8u
#define Z_VT_ARRAY                          0x2000u

#define Z_MAX_MAP_BYTES                     512u

typedef struct {
    USHORT    Id;
    UCHAR     Version;
    UCHAR     Channel;
    UCHAR     Level;
    UCHAR     Opcode;
    USHORT    Task;
    ULONGLONG Keyword;
} Z_EVENT_DESCRIPTOR;

typedef struct {
    USHORT             Size;
    USHORT             HeaderType;
    USHORT             Flags;
    USHORT             EventProperty;
    ULONG              ThreadId;
    ULONG              ProcessId;
    LONGLONG           TimeStamp;
    GUID               ProviderId;
    Z_EVENT_DESCRIPTOR EventDescriptor;
    ULONG              KernelTime;
    ULONG              UserTime;
    GUID               ActivityId;
} Z_EVENT_HEADER;

typedef struct {
    UCHAR  ProcessorNumber;
    UCHAR  Alignment;
    USHORT LoggerId;
} Z_ETW_BUFFER_CONTEXT;

typedef struct {
    Z_EVENT_HEADER       EventHeader;
    Z_ETW_BUFFER_CONTEXT BufferContext;
    USHORT               ExtendedDataCount;
    USHORT               UserDataLength;
    void                *ExtendedData;
    void                *UserData;
    void                *UserContext;
} Z_EVENT_RECORD;

typedef struct {
    ULONG OutputOffset;
    union {
        ULONG Value;
        ULONG InputOffset;
    };
} Z_EVENT_MAP_ENTRY;

typedef struct {
    ULONG NameOffset;
    ULONG Flag;
    ULONG EntryCount;
    union {
        ULONG MapEntryValueType;
        ULONG FormatStringOffset;
    };
    Z_EVENT_MAP_ENTRY MapEntryArray[1];
} Z_EVENT_MAP_INFO;

typedef struct {
    WORD     vt;
    WORD     wReserved1;
    WORD     wReserved2;
    WORD     wReserved3;
    uint64_t data0;
    uint64_t data1;
} Z_VARIANT;

_Static_assert(sizeof(Z_EVENT_DESCRIPTOR) == 16u, "EVENT_DESCRIPTOR size");
_Static_assert(sizeof(Z_EVENT_HEADER) == 80u, "EVENT_HEADER size");
_Static_assert(offsetof(Z_EVENT_HEADER, Flags) == 4u, "EVENT_HEADER.Flags offset");
_Static_assert(offsetof(Z_EVENT_HEADER, ProviderId) == 24u, "EVENT_HEADER.ProviderId offset");
_Static_assert(sizeof(Z_ETW_BUFFER_CONTEXT) == 4u, "ETW_BUFFER_CONTEXT size");
_Static_assert(sizeof(Z_EVENT_RECORD) == 112u, "EVENT_RECORD size");
_Static_assert(sizeof(Z_EVENT_MAP_ENTRY) == 8u, "EVENT_MAP_ENTRY size");
_Static_assert(offsetof(Z_EVENT_MAP_ENTRY, OutputOffset) == 0u, "OutputOffset offset");
_Static_assert(offsetof(Z_EVENT_MAP_ENTRY, Value) == 4u, "Value offset");
_Static_assert(sizeof(Z_EVENT_MAP_INFO) == 24u, "EVENT_MAP_INFO size");
_Static_assert(offsetof(Z_EVENT_MAP_INFO, NameOffset) == 0u, "NameOffset offset");
_Static_assert(offsetof(Z_EVENT_MAP_INFO, Flag) == 4u, "Flag offset");
_Static_assert(offsetof(Z_EVENT_MAP_INFO, EntryCount) == 8u, "EntryCount offset");
_Static_assert(offsetof(Z_EVENT_MAP_INFO, MapEntryValueType) == 12u, "MapEntryValueType offset");
_Static_assert(offsetof(Z_EVENT_MAP_INFO, MapEntryArray) == 16u, "MapEntryArray offset");
_Static_assert(sizeof(Z_VARIANT) == 24u, "VARIANT size");
_Static_assert(sizeof(USHORT) == 2u, "USHORT size");

/* TDH dynamic function types */
typedef ULONG (WINAPI *PFN_TdhpGetEventMapInfoWBEM)(
    WCHAR *mapName,
    SIZE_T lenInWcharsExclNul,
    Z_EVENT_MAP_INFO **map,
    ULONG *size);

typedef ULONG (WINAPI *PFN_TdhGetEventMapInformation)(
    const Z_EVENT_RECORD *pEvent,
    WCHAR *pMapName,
    Z_EVENT_MAP_INFO *pBuffer,
    ULONG *pBufferSize);

typedef ULONG (WINAPI *PFN_TdhFormatProperty)(
    const void *pEventInfo,
    const Z_EVENT_MAP_INFO *pMapInfo,
    ULONG PointerSize,
    USHORT PropertyInType,
    USHORT PropertyOutType,
    USHORT PropertyLength,
    USHORT UserDataLength,
    const BYTE *UserData,
    ULONG *BufferSize,
    WCHAR *Buffer,
    USHORT *UserDataConsumed);

/* COM & OLEAUT dynamic function types */
typedef HRESULT (WINAPI *PFN_CoInitializeEx)(void *pvReserved, DWORD dwCoInit);
typedef void    (WINAPI *PFN_CoUninitialize)(void);
typedef HRESULT (WINAPI *PFN_CoCreateInstance)(
    const GUID *rclsid, void *pUnkOuter, DWORD dwClsContext, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *PFN_CoSetProxyBlanket)(
    void *pProxy, DWORD dwAuthnSvc, DWORD dwAuthzSvc, WCHAR *pServerPrincName,
    DWORD dwAuthnLevel, DWORD dwImpLevel, void *pAuthInfo, DWORD dwCapabilities);

typedef WCHAR * (WINAPI *PFN_SysAllocString)(const WCHAR *psz);
typedef void    (WINAPI *PFN_SysFreeString)(WCHAR *bstr);
typedef void    (WINAPI *PFN_VariantInit)(Z_VARIANT *pvarg);
typedef HRESULT (WINAPI *PFN_VariantClear)(Z_VARIANT *pvarg);
typedef HRESULT (WINAPI *PFN_SafeArrayGetVartype)(void *psa, WORD *pvt);
typedef HRESULT (WINAPI *PFN_SafeArrayGetLBound)(void *psa, UINT nDim, LONG *plLbound);
typedef HRESULT (WINAPI *PFN_SafeArrayGetUBound)(void *psa, UINT nDim, LONG *plUbound);
typedef HRESULT (WINAPI *PFN_SafeArrayGetElement)(void *psa, const LONG *rgIndices, void *pv);

/* WMI COM vtable method types */
typedef ULONG   (WINAPI *PFN_Unk_Release)(void *This);
typedef HRESULT (WINAPI *PFN_Locator_ConnectServer)(
    void *This, WCHAR *strNetworkResource, WCHAR *strUser, WCHAR *strPassword,
    WCHAR *strLocale, LONG lSecurityFlags, WCHAR *strAuthority, void *pCtx,
    void **ppNamespace);
typedef HRESULT (WINAPI *PFN_Services_GetObject)(
    void *This, WCHAR *strObjectPath, LONG lFlags, void *pCtx,
    void **ppObject, void **ppCallResult);
typedef HRESULT (WINAPI *PFN_ClassObj_Get)(
    void *This, LPCWSTR wszName, LONG lFlags, Z_VARIANT *pVal,
    LONG *pType, LONG *plFlavor);
typedef HRESULT (WINAPI *PFN_ClassObj_GetPropertyQualifierSet)(
    void *This, LPCWSTR wszProperty, void **ppQualSet);
typedef HRESULT (WINAPI *PFN_QualSet_Get)(
    void *This, LPCWSTR wszName, LONG lFlags, Z_VARIANT *pVal, LONG *plFlavor);

static const GUID kCLSID_WbemLocator = {
    0x4590f811u, 0x1d3au, 0x11d0u,
    { 0x89u, 0x1fu, 0x00u, 0xaau, 0x00u, 0x4bu, 0x2eu, 0x24u }
};

static const GUID kIID_IWbemLocator = {
    0xdc12a687u, 0x737fu, 0x11cfu,
    { 0x88u, 0x4du, 0x00u, 0xaau, 0x00u, 0x4bu, 0x2eu, 0x24u }
};

/* WDK 16299 km/wmicore.mof L8367: MSStorageDriver_FailurePredictStatus */
static const GUID kGuidFailurePredictStatus = {
    0x78ebc102u, 0x4cf9u, 0x11d2u,
    { 0xbau, 0x4au, 0x00u, 0xa0u, 0xc9u, 0x06u, 0x29u, 0x10u }
};

/* WDK 16299 km/wmicore.mof L9618: RegisteredGuids */
static const GUID kGuidRegisteredGuids = {
    0xe3dff7bdu, 0x3915u, 0x11d2u,
    { 0x91u, 0x03u, 0x00u, 0xc0u, 0x4fu, 0xb9u, 0x98u, 0xa2u }
};

/* Unregistered synthetic GUID for non-classic negative check */
static const GUID kGuidUnregistered575 = {
    0x57501122u, 0x3344u, 0x5566u,
    { 0x77u, 0x88u, 0x99u, 0xaau, 0xbbu, 0xccu, 0xddu, 0xeeu }
};

typedef struct {
    const WCHAR *class_name;
    const WCHAR *prop_name;
    const WCHAR *map_name;
    GUID         class_guid;
    ULONG        entry_count;
    const ULONG *values;
    const WCHAR *const *value_map_strs;
    const WCHAR *const *labels;
    ULONG        expected_size;
} MAP_SPEC;

static const ULONG kReasonValues[2] = { 0u, 255u };
static const WCHAR *const kReasonValueMapStrs[2] = { L"0", L"255" };
static const WCHAR *const kReasonLabels[2] = { L"Unknown", L"Test - Not a failure" };

static const ULONG kGuidTypeValues[4] = { 0u, 1u, 2u, 3u };
static const WCHAR *const kGuidTypeValueMapStrs[4] = { L"0", L"1", L"2", L"3" };
static const WCHAR *const kGuidTypeLabels[4] = {
    L"Trace Control Guid",
    L"Trace Guid",
    L"Data Guid",
    L"Event Guid"
};

static const MAP_SPEC kSpecs[2] = {
    {
        L"MSStorageDriver_FailurePredictStatus",
        L"Reason",
        L"MSStorageDriver_FailurePredictStatus.Reason",
        /* 16 + 8*2 = 32; + (43+1)*2=88 -> 120; + (7+1)*2=16 -> 136; + (20+1)*2=42 -> 178 */
        { 0x78ebc102u, 0x4cf9u, 0x11d2u, { 0xbau, 0x4au, 0x00u, 0xa0u, 0xc9u, 0x06u, 0x29u, 0x10u } },
        2u,
        kReasonValues,
        kReasonValueMapStrs,
        kReasonLabels,
        178u
    },
    {
        L"RegisteredGuids",
        L"GuidType",
        L"RegisteredGuids.GuidType",
        /* 16 + 8*4 = 48; + (24+1)*2=50 -> 98; + 38 -> 136; + 22 -> 158; + 20 -> 178; + 22 -> 200 */
        { 0xe3dff7bdu, 0x3915u, 0x11d2u, { 0x91u, 0x03u, 0x00u, 0xc0u, 0x4fu, 0xb9u, 0x98u, 0xa2u } },
        4u,
        kGuidTypeValues,
        kGuidTypeValueMapStrs,
        kGuidTypeLabels,
        200u
    }
};

static uint32_t rd_u32(const BYTE *p) {
    uint32_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32(BYTE *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static int verify_fill(const BYTE *buf, size_t len, BYTE expected) {
    for (size_t i = 0u; i < len; i++) {
        if (buf[i] != expected) {
            return 0;
        }
    }
    return 1;
}

static int verify_wide_at(const BYTE *base, ULONG total_size, ULONG offset, const WCHAR *expected) {
    size_t want_chars = wcslen(expected);
    size_t want_bytes = (want_chars + 1u) * sizeof(WCHAR);
    if (offset > total_size || want_bytes > (size_t)(total_size - offset)) {
        return 0;
    }
    for (size_t i = 0u; i <= want_chars; i++) {
        uint16_t got = 0u;
        memcpy(&got, base + offset + i * sizeof(WCHAR), sizeof(got));
        if (got != (uint16_t)expected[i]) {
            return 0;
        }
    }
    return 1;
}

static int verify_event_map_blob(
    const BYTE *raw,
    ULONG actual_size,
    const WCHAR *expected_name,
    const MAP_SPEC *spec
) {
    ULONG n = spec->entry_count;
    ULONG expected_name_off = 16u + 8u * n;
    if (actual_size != spec->expected_size) {
        return 0;
    }

    ULONG name_off = rd_u32(raw + 0u);
    ULONG flag = rd_u32(raw + 4u);
    ULONG entry_count = rd_u32(raw + 8u);
    ULONG val_type = rd_u32(raw + 12u);

    if (name_off != expected_name_off) return 0;
    if (flag != Z_EVENTMAP_INFO_FLAG_WBEM_VALUEMAP) return 0;
    if (entry_count != n) return 0;
    if (val_type != Z_EVENTMAP_ENTRY_VALUETYPE_ULONG) return 0;

    /* String pool starts at NameOffset: mapName first, then each label in entry order. */
    ULONG cursor = expected_name_off;
    if (!verify_wide_at(raw, actual_size, cursor, expected_name)) {
        return 0;
    }
    cursor += (ULONG)((wcslen(expected_name) + 1u) * sizeof(WCHAR));

    for (ULONG i = 0u; i < n; i++) {
        ULONG out_off = rd_u32(raw + 16u + i * 8u);
        ULONG val = rd_u32(raw + 16u + i * 8u + 4u);
        if (out_off != cursor) return 0;
        if (val != spec->values[i]) return 0;
        if (!verify_wide_at(raw, actual_size, out_off, spec->labels[i])) return 0;
        cursor += (ULONG)((wcslen(spec->labels[i]) + 1u) * sizeof(WCHAR));
    }

    return cursor == actual_size;
}

static void init_classic_record(Z_EVENT_RECORD *rec, const GUID *provider_guid, USHORT flags) {
    memset(rec, 0, sizeof(*rec));
    rec->EventHeader.Size = (USHORT)sizeof(Z_EVENT_HEADER);
    rec->EventHeader.Flags = flags;
    rec->EventHeader.ProviderId = *provider_guid;
}

static void *com_slot(void *obj, size_t idx) {
    void **vtbl = *(void ***)obj;
    return vtbl[idx];
}

static void com_release(void *obj) {
    if (obj != NULL) {
        PFN_Unk_Release rel = (PFN_Unk_Release)com_slot(obj, 2u);
        rel(obj);
    }
}

static int verify_bstr_safearray(
    void *psa,
    ULONG expected_count,
    const WCHAR *const *expected_strs,
    PFN_SafeArrayGetVartype pGetVt,
    PFN_SafeArrayGetLBound pGetLB,
    PFN_SafeArrayGetUBound pGetUB,
    PFN_SafeArrayGetElement pGetElem,
    PFN_SysFreeString pSysFreeString
) {
    if (psa == NULL) return 0;
    WORD elem_vt = 0u;
    if (FAILED(pGetVt(psa, &elem_vt)) || elem_vt != Z_VT_BSTR) {
        return 0;
    }
    LONG lb = -1, ub = -1;
    if (FAILED(pGetLB(psa, 1u, &lb)) || FAILED(pGetUB(psa, 1u, &ub))) {
        return 0;
    }
    if (lb != 0L || ub < lb || (ULONG)(ub - lb + 1L) != expected_count) {
        return 0;
    }
    for (ULONG i = 0u; i < expected_count; i++) {
        LONG idx = (LONG)i;
        WCHAR *elem = NULL;
        if (FAILED(pGetElem(psa, &idx, &elem)) || elem == NULL) {
            return 0;
        }
        int match = (wcscmp(elem, expected_strs[i]) == 0);
        pSysFreeString(elem);
        if (!match) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    CHECK(sizeof(void *) == 8u && sizeof(ULONG) == 4u && sizeof(SIZE_T) == 8u);
    CHECK(memcmp(&kSpecs[0].class_guid, &kGuidFailurePredictStatus, sizeof(GUID)) == 0);
    CHECK(memcmp(&kSpecs[1].class_guid, &kGuidRegisteredGuids, sizeof(GUID)) == 0);

    HMODULE tdh = LoadLibraryW(L"tdh.dll");
    CHECK(tdh != NULL);

    PFN_TdhpGetEventMapInfoWBEM pGetMapWBEM =
        (PFN_TdhpGetEventMapInfoWBEM)(void *)GetProcAddress(tdh, "TdhpGetEventMapInfoWBEM");
    PFN_TdhGetEventMapInformation pGetMapInfo =
        (PFN_TdhGetEventMapInformation)(void *)GetProcAddress(tdh, "TdhGetEventMapInformation");
    PFN_TdhFormatProperty pFormatProp =
        (PFN_TdhFormatProperty)(void *)GetProcAddress(tdh, "TdhFormatProperty");
    CHECK(pGetMapWBEM != NULL && pGetMapInfo != NULL && pFormatProp != NULL);
    CHECK((void *)pGetMapWBEM != (void *)pGetMapInfo);
    CHECK((void *)pFormatProp != (void *)pGetMapWBEM && (void *)pFormatProp != (void *)pGetMapInfo);

    HANDLE heap = GetProcessHeap();
    CHECK(heap != NULL);

    BYTE wbem_snaps[2][Z_MAX_MAP_BYTES];
    ULONG wbem_sizes[2] = { 0u, 0u };
    memset(wbem_snaps, 0, sizeof(wbem_snaps));

    /* 1. Direct TdhpGetEventMapInfoWBEM on both Class.Property strings. */
    for (size_t s = 0u; s < 2u; s++) {
        const MAP_SPEC *spec = &kSpecs[s];
        WCHAR writable_name[128];
        SIZE_T len = wcslen(spec->map_name);
        CHECK(len < 120u);
        wcscpy(writable_name, spec->map_name);

        Z_EVENT_MAP_INFO *map_ptr = (Z_EVENT_MAP_INFO *)(uintptr_t)0xDEADBEEFCAFEBABEULL;
        ULONG map_size = 0x57501111u;
        ULONG st = pGetMapWBEM(writable_name, len, &map_ptr, &map_size);
        CHECK(st == Z_ERROR_SUCCESS);
        CHECK(wcscmp(writable_name, spec->map_name) == 0);
        CHECK(map_ptr != NULL && (uintptr_t)map_ptr != 0xDEADBEEFCAFEBABEULL);
        CHECK(map_size == spec->expected_size && map_size <= Z_MAX_MAP_BYTES);

        /* Direct struct field checks + exact packed layout verification. */
        CHECK(map_ptr->NameOffset == 16u + 8u * spec->entry_count);
        CHECK(map_ptr->Flag == Z_EVENTMAP_INFO_FLAG_WBEM_VALUEMAP);
        CHECK(map_ptr->EntryCount == spec->entry_count);
        CHECK(map_ptr->MapEntryValueType == Z_EVENTMAP_ENTRY_VALUETYPE_ULONG);
        CHECK(verify_event_map_blob((const BYTE *)map_ptr, map_size, spec->map_name, spec));

        memcpy(wbem_snaps[s], map_ptr, map_size);
        wbem_sizes[s] = map_size;

        CHECK(HeapFree(heap, 0u, map_ptr) != FALSE);
    }

    /* Case-insensitive WMI lookup preserves caller's mapName in NameOffset string pool. */
    {
        WCHAR lower_name[] = L"registeredguids.guidtype";
        Z_EVENT_MAP_INFO *map_ptr = NULL;
        ULONG map_size = 0u;
        ULONG st = pGetMapWBEM(lower_name, wcslen(lower_name), &map_ptr, &map_size);
        CHECK(st == Z_ERROR_SUCCESS);
        CHECK(wcscmp(lower_name, L"registeredguids.guidtype") == 0);
        CHECK(map_ptr != NULL && map_size == kSpecs[1].expected_size);
        CHECK(verify_event_map_blob((const BYTE *)map_ptr, map_size, L"registeredguids.guidtype", &kSpecs[1]));
        CHECK(HeapFree(heap, 0u, map_ptr) != FALSE);
    }

    /* 2. TdhpGetEventMapInfoWBEM negative / missing cases -> 1168, no mutation. */
    {
        const WCHAR *missing_cases[] = {
            L"",
            L"a",
            L"ab",
            L"a.",
            L"NoDotMapName",
            L"RegisteredGuids",
            L"RegisteredGuids.",
            L" RegisteredGuids . GuidType ",
            L"RegisteredGuids.GuidType\t",
            L"NoSuchWmiClass575.Reason",
            L"MSStorageDriver_FailurePredictStatus.NoSuchProp575",
            L"RegisteredGuids.NoSuchProp575",
        };
        for (size_t i = 0u; i < sizeof(missing_cases) / sizeof(missing_cases[0]); i++) {
            WCHAR buf[128];
            wcscpy(buf, missing_cases[i]);
            SIZE_T len = wcslen(buf);

            Z_EVENT_MAP_INFO *sentinel_ptr = (Z_EVENT_MAP_INFO *)(uintptr_t)(0x57500000ULL + i * 16u);
            Z_EVENT_MAP_INFO *out_ptr = sentinel_ptr;
            ULONG sentinel_sz = 0x5750A000u + (ULONG)i;
            ULONG out_sz = sentinel_sz;

            ULONG st = pGetMapWBEM(buf, len, &out_ptr, &out_sz);
            CHECK(st == Z_ERROR_NOT_FOUND);
            CHECK(pGetMapWBEM(buf, len + 5, &out_ptr, &out_sz) == Z_ERROR_NOT_FOUND);
            CHECK(out_ptr == sentinel_ptr);
            CHECK(out_sz == sentinel_sz);
            CHECK(wcscmp(buf, missing_cases[i]) == 0);
        }
    }

    /* 3. Public TdhGetEventMapInformation with EVENT_HEADER_FLAG_CLASSIC_HEADER (0x100):
     *    size probe (122), too-small buffer (122, no mutation), exact copy, oversized copy,
     *    unaligned (+1) copy, and repeat call. */
    for (size_t s = 0u; s < 2u; s++) {
        const MAP_SPEC *spec = &kSpecs[s];
        Z_EVENT_RECORD rec;
        init_classic_record(&rec, &spec->class_guid, Z_EVENT_HEADER_FLAG_CLASSIC_HEADER);

        WCHAR name_buf[128];
        wcscpy(name_buf, spec->map_name);

        /* 3a. NULL buffer size probe -> ERROR_INSUFFICIENT_BUFFER (122). */
        ULONG probed = 0u;
        CHECK(pGetMapInfo(&rec, name_buf, NULL, &probed) == Z_ERROR_INSUFFICIENT_BUFFER);
        CHECK(probed == spec->expected_size);
        CHECK(wcscmp(name_buf, spec->map_name) == 0);

        /* 3b. Undersized buffers (16 and expected_size - 1) -> 122, no output mutation. */
        BYTE small_buf[Z_MAX_MAP_BYTES];
        memset(small_buf, 0xCC, sizeof(small_buf));
        ULONG cap = 16u;
        CHECK(pGetMapInfo(&rec, name_buf, (Z_EVENT_MAP_INFO *)small_buf, &cap) == Z_ERROR_INSUFFICIENT_BUFFER);
        CHECK(cap == spec->expected_size);
        CHECK(verify_fill(small_buf, sizeof(small_buf), 0xCCu));

        cap = spec->expected_size - 1u;
        CHECK(pGetMapInfo(&rec, name_buf, (Z_EVENT_MAP_INFO *)small_buf, &cap) == Z_ERROR_INSUFFICIENT_BUFFER);
        CHECK(cap == spec->expected_size);
        CHECK(verify_fill(small_buf, sizeof(small_buf), 0xCCu));

        /* 3c. Exact-size copy with leading and trailing canaries. */
        BYTE wrapped[32u + Z_MAX_MAP_BYTES + 32u];
        memset(wrapped, 0xA5, sizeof(wrapped));
        BYTE *out = wrapped + 32u;
        cap = spec->expected_size;
        CHECK(pGetMapInfo(&rec, name_buf, (Z_EVENT_MAP_INFO *)out, &cap) == Z_ERROR_SUCCESS);
        CHECK(cap == spec->expected_size);
        CHECK(wcscmp(name_buf, spec->map_name) == 0);
        CHECK(verify_fill(wrapped, 32u, 0xA5u));
        CHECK(verify_fill(out + spec->expected_size, sizeof(wrapped) - 32u - spec->expected_size, 0xA5u));
        CHECK(verify_event_map_blob(out, cap, spec->map_name, spec));
        CHECK(cap == wbem_sizes[s] && memcmp(out, wbem_snaps[s], cap) == 0);

        /* 3d. Oversized buffer returns exact required byte count and leaves tail intact. */
        memset(wrapped, 0x5A, sizeof(wrapped));
        cap = spec->expected_size + 64u;
        CHECK(pGetMapInfo(&rec, name_buf, (Z_EVENT_MAP_INFO *)out, &cap) == Z_ERROR_SUCCESS);
        CHECK(cap == spec->expected_size);
        CHECK(verify_fill(wrapped, 32u, 0x5Au));
        CHECK(verify_fill(out + spec->expected_size, sizeof(wrapped) - 32u - spec->expected_size, 0x5Au));
        CHECK(memcmp(out, wbem_snaps[s], cap) == 0);

        /* 3e. Unaligned (+1) output buffer copy. */
        BYTE odd_buf[16u + 1u + Z_MAX_MAP_BYTES + 16u];
        memset(odd_buf, 0x3C, sizeof(odd_buf));
        BYTE *odd_out = odd_buf + 17u;
        CHECK((((uintptr_t)odd_out) & 7u) == 1u);
        cap = spec->expected_size;
        CHECK(pGetMapInfo(&rec, name_buf, (Z_EVENT_MAP_INFO *)odd_out, &cap) == Z_ERROR_SUCCESS);
        CHECK(cap == spec->expected_size);
        CHECK(verify_fill(odd_buf, 17u, 0x3Cu));
        CHECK(verify_fill(odd_out + spec->expected_size, sizeof(odd_buf) - 17u - spec->expected_size, 0x3Cu));
        CHECK(memcmp(odd_out, wbem_snaps[s], cap) == 0);

        /* 3f. Repeat probe + copy (exercises TDH cache hit path). */
        probed = 0u;
        CHECK(pGetMapInfo(&rec, name_buf, NULL, &probed) == Z_ERROR_INSUFFICIENT_BUFFER);
        CHECK(probed == spec->expected_size);
        memset(small_buf, 0x77, sizeof(small_buf));
        cap = probed;
        CHECK(pGetMapInfo(&rec, name_buf, (Z_EVENT_MAP_INFO *)small_buf, &cap) == Z_ERROR_SUCCESS);
        CHECK(cap == spec->expected_size);
        CHECK(memcmp(small_buf, wbem_snaps[s], cap) == 0);
    }

    /* 4. Public TdhGetEventMapInformation negative cases:
     *    missing maps -> 1168 (no mutation), non-classic unregistered -> 1168,
     *    invalid arguments -> 87 (no mutation). */
    {
        Z_EVENT_RECORD classic_rec;
        init_classic_record(&classic_rec, &kGuidRegisteredGuids, Z_EVENT_HEADER_FLAG_CLASSIC_HEADER);

        const WCHAR *missing_public[] = {
            L"RegisteredGuids.GuidType\t\n",
            L"NoDotMapName",
            L"NoSuchWmiClass575.Reason",
            L"MSStorageDriver_FailurePredictStatus.NoSuchProp575",
            L"RegisteredGuids.NoSuchProp575",
        };
        BYTE intact[256];
        for (size_t i = 0u; i < sizeof(missing_public) / sizeof(missing_public[0]); i++) {
            WCHAR mname[128];
            wcscpy(mname, missing_public[i]);

            ULONG sz0 = 0u;
            CHECK(pGetMapInfo(&classic_rec, mname, NULL, &sz0) == Z_ERROR_NOT_FOUND);
            CHECK(sz0 == 0u);
            CHECK(wcscmp(mname, missing_public[i]) == 0);

            memset(intact, 0xDD, sizeof(intact));
            ULONG sz_buf = (ULONG)sizeof(intact);
            CHECK(pGetMapInfo(&classic_rec, mname, (Z_EVENT_MAP_INFO *)intact, &sz_buf) == Z_ERROR_NOT_FOUND);
            CHECK(sz_buf == (ULONG)sizeof(intact));
            CHECK(verify_fill(intact, sizeof(intact), 0xDDu));
            CHECK(wcscmp(mname, missing_public[i]) == 0);
        }

        /* Without EVENT_HEADER_FLAG_CLASSIC_HEADER (0x100) on an unregistered provider GUID -> 1168. */
        Z_EVENT_RECORD non_classic;
        init_classic_record(&non_classic, &kGuidUnregistered575, 0u);
        WCHAR valid_name[] = L"RegisteredGuids.GuidType";
        memset(intact, 0xEE, sizeof(intact));
        ULONG sz_nc = (ULONG)sizeof(intact);
        CHECK(pGetMapInfo(&non_classic, valid_name, (Z_EVENT_MAP_INFO *)intact, &sz_nc) == Z_ERROR_NOT_FOUND);
        CHECK(sz_nc == (ULONG)sizeof(intact));
        CHECK(verify_fill(intact, sizeof(intact), 0xEEu));

        /* Parameter validation -> ERROR_INVALID_PARAMETER (87), no mutation. */
        ULONG sz_bad = 64u;
        CHECK(pGetMapInfo(NULL, valid_name, NULL, &sz_bad) == Z_ERROR_INVALID_PARAMETER);
        CHECK(sz_bad == 64u);
        CHECK(pGetMapInfo(&classic_rec, NULL, NULL, &sz_bad) == Z_ERROR_INVALID_PARAMETER);
        CHECK(sz_bad == 64u);
        CHECK(pGetMapInfo(&classic_rec, valid_name, (Z_EVENT_MAP_INFO *)intact, NULL) == Z_ERROR_INVALID_PARAMETER);
        CHECK(verify_fill(intact, sizeof(intact), 0xEEu));
        CHECK(pGetMapInfo(&classic_rec, valid_name, NULL, &sz_bad) == Z_ERROR_INVALID_PARAMETER);
        CHECK(sz_bad == 64u);
        sz_bad = 0u;
        CHECK(pGetMapInfo(&classic_rec, valid_name, (Z_EVENT_MAP_INFO *)intact, &sz_bad) == Z_ERROR_INVALID_PARAMETER);
        CHECK(sz_bad == 0u && verify_fill(intact, sizeof(intact), 0xEEu));
    }

    /* 5. Guard-page flush boundaries (0x4000 stride, PAGE_NOACCESS) verify zero over-read / over-write. */
    {
        BYTE *pages = (BYTE *)VirtualAlloc(
            NULL, Z_PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        BYTE *guard = pages + Z_PAGE_STRIDE;
        DWORD old_prot = 0u;
        CHECK(VirtualProtect(guard, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);

        for (size_t s = 0u; s < 2u; s++) {
            const MAP_SPEC *spec = &kSpecs[s];
            SIZE_T chars = wcslen(spec->map_name);
            size_t name_bytes = (chars + 1u) * sizeof(WCHAR);

            WCHAR *flush_name = (WCHAR *)(void *)(guard - name_bytes);
            memcpy(flush_name, spec->map_name, name_bytes);

            Z_EVENT_MAP_INFO *map_ptr = NULL;
            ULONG map_size = 0u;
            CHECK(pGetMapWBEM(flush_name, chars, &map_ptr, &map_size) == Z_ERROR_SUCCESS);
            CHECK(map_ptr != NULL && map_size == spec->expected_size);
            CHECK(memcmp(map_ptr, wbem_snaps[s], map_size) == 0);
            CHECK(HeapFree(heap, 0u, map_ptr) != FALSE);

            Z_EVENT_RECORD *flush_rec = (Z_EVENT_RECORD *)(void *)(guard - sizeof(Z_EVENT_RECORD));
            init_classic_record(flush_rec, &spec->class_guid, Z_EVENT_HEADER_FLAG_CLASSIC_HEADER);
            WCHAR tmp_name[128];
            wcscpy(tmp_name, spec->map_name);
            ULONG probed = 0u;
            CHECK(pGetMapInfo(flush_rec, tmp_name, NULL, &probed) == Z_ERROR_INSUFFICIENT_BUFFER);
            CHECK(probed == spec->expected_size);

            BYTE *flush_out = guard - spec->expected_size;
            memset(flush_out, 0x99, spec->expected_size);
            Z_EVENT_RECORD rec;
            init_classic_record(&rec, &spec->class_guid, Z_EVENT_HEADER_FLAG_CLASSIC_HEADER);
            ULONG cap = spec->expected_size;
            CHECK(pGetMapInfo(&rec, tmp_name, (Z_EVENT_MAP_INFO *)flush_out, &cap) == Z_ERROR_SUCCESS);
            CHECK(cap == spec->expected_size);
            CHECK(memcmp(flush_out, wbem_snaps[s], cap) == 0);
        }

        CHECK(VirtualFree(pages, 0u, MEM_RELEASE) != FALSE);
    }

    /* 6. WMI COM readback cross-check (root\wmi class definitions + property qualifiers only). */
    {
        HMODULE ole32 = LoadLibraryW(L"ole32.dll");
        HMODULE oleaut32 = LoadLibraryW(L"oleaut32.dll");
        CHECK(ole32 != NULL && oleaut32 != NULL);

        PFN_CoInitializeEx pCoInitializeEx =
            (PFN_CoInitializeEx)(void *)GetProcAddress(ole32, "CoInitializeEx");
        PFN_CoUninitialize pCoUninitialize =
            (PFN_CoUninitialize)(void *)GetProcAddress(ole32, "CoUninitialize");
        PFN_CoCreateInstance pCoCreateInstance =
            (PFN_CoCreateInstance)(void *)GetProcAddress(ole32, "CoCreateInstance");
        PFN_CoSetProxyBlanket pCoSetProxyBlanket =
            (PFN_CoSetProxyBlanket)(void *)GetProcAddress(ole32, "CoSetProxyBlanket");

        PFN_SysAllocString pSysAllocString =
            (PFN_SysAllocString)(void *)GetProcAddress(oleaut32, "SysAllocString");
        PFN_SysFreeString pSysFreeString =
            (PFN_SysFreeString)(void *)GetProcAddress(oleaut32, "SysFreeString");
        PFN_VariantInit pVariantInit =
            (PFN_VariantInit)(void *)GetProcAddress(oleaut32, "VariantInit");
        PFN_VariantClear pVariantClear =
            (PFN_VariantClear)(void *)GetProcAddress(oleaut32, "VariantClear");
        PFN_SafeArrayGetVartype pSafeArrayGetVartype =
            (PFN_SafeArrayGetVartype)(void *)GetProcAddress(oleaut32, "SafeArrayGetVartype");
        PFN_SafeArrayGetLBound pSafeArrayGetLBound =
            (PFN_SafeArrayGetLBound)(void *)GetProcAddress(oleaut32, "SafeArrayGetLBound");
        PFN_SafeArrayGetUBound pSafeArrayGetUBound =
            (PFN_SafeArrayGetUBound)(void *)GetProcAddress(oleaut32, "SafeArrayGetUBound");
        PFN_SafeArrayGetElement pSafeArrayGetElement =
            (PFN_SafeArrayGetElement)(void *)GetProcAddress(oleaut32, "SafeArrayGetElement");

        CHECK(pCoInitializeEx && pCoUninitialize && pCoCreateInstance && pCoSetProxyBlanket);
        CHECK(pSysAllocString && pSysFreeString && pVariantInit && pVariantClear);
        CHECK(pSafeArrayGetVartype && pSafeArrayGetLBound && pSafeArrayGetUBound && pSafeArrayGetElement);

        HRESULT hr_co = pCoInitializeEx(NULL, Z_COINIT_MULTITHREADED);
        CHECK(SUCCEEDED(hr_co) || hr_co == Z_RPC_E_CHANGED_MODE);

        void *locator = NULL;
        HRESULT hr = pCoCreateInstance(
            &kCLSID_WbemLocator, NULL, Z_CLSCTX_INPROC_SERVER, &kIID_IWbemLocator, &locator);
        CHECK(SUCCEEDED(hr) && locator != NULL);

        WCHAR *bstr_ns = pSysAllocString(L"root\\wmi");
        CHECK(bstr_ns != NULL);

        void *services = NULL;
        PFN_Locator_ConnectServer fn_connect = (PFN_Locator_ConnectServer)com_slot(locator, 3u);
        hr = fn_connect(locator, bstr_ns, NULL, NULL, NULL, 0L, NULL, NULL, &services);
        pSysFreeString(bstr_ns);
        CHECK(SUCCEEDED(hr) && services != NULL);

        hr = pCoSetProxyBlanket(
            services,
            Z_RPC_C_AUTHN_WINNT,
            Z_RPC_C_AUTHZ_NONE,
            NULL,
            Z_RPC_C_AUTHN_LEVEL_CALL,
            Z_RPC_C_IMP_LEVEL_IMPERSONATE,
            NULL,
            Z_EOAC_NONE);
        CHECK(SUCCEEDED(hr));

        PFN_Services_GetObject fn_get_object = (PFN_Services_GetObject)com_slot(services, 6u);

        for (size_t s = 0u; s < 2u; s++) {
            const MAP_SPEC *spec = &kSpecs[s];
            WCHAR *bstr_cls = pSysAllocString(spec->class_name);
            CHECK(bstr_cls != NULL);

            void *cls_obj = NULL;
            hr = fn_get_object(
                services, bstr_cls, Z_WBEM_FLAG_USE_AMENDED_QUALIFIERS, NULL, &cls_obj, NULL);
            pSysFreeString(bstr_cls);
            CHECK(SUCCEEDED(hr) && cls_obj != NULL);

            PFN_ClassObj_Get fn_co_get = (PFN_ClassObj_Get)com_slot(cls_obj, 4u);
            PFN_ClassObj_GetPropertyQualifierSet fn_co_get_pqs =
                (PFN_ClassObj_GetPropertyQualifierSet)com_slot(cls_obj, 11u);

            /* Confirm object is a class definition (__GENUS == WBEM_GENUS_CLASS). */
            Z_VARIANT v_genus;
            pVariantInit(&v_genus);
            hr = fn_co_get(cls_obj, L"__GENUS", 0L, &v_genus, NULL, NULL);
            CHECK(SUCCEEDED(hr));
            CHECK(v_genus.vt == Z_VT_I4 && (LONG)(uint32_t)v_genus.data0 == Z_WBEM_GENUS_CLASS);
            CHECK(SUCCEEDED(pVariantClear(&v_genus)));

            /* Confirm property exists on the class definition with CIM_UINT32 type. */
            LONG cim_type = 0L;
            hr = fn_co_get(cls_obj, spec->prop_name, 0L, NULL, &cim_type, NULL);
            CHECK(SUCCEEDED(hr) && cim_type == Z_CIM_UINT32);

            /* Read back ValueMap and Values property qualifiers and cross-check with TDH blob. */
            void *qset = NULL;
            hr = fn_co_get_pqs(cls_obj, spec->prop_name, &qset);
            CHECK(SUCCEEDED(hr) && qset != NULL);

            PFN_QualSet_Get fn_qs_get = (PFN_QualSet_Get)com_slot(qset, 3u);

            Z_VARIANT v_map;
            pVariantInit(&v_map);
            hr = fn_qs_get(qset, L"ValueMap", 0L, &v_map, NULL);
            CHECK(SUCCEEDED(hr) && v_map.vt == (WORD)(Z_VT_ARRAY | Z_VT_BSTR));
            void *psa_map = (void *)(uintptr_t)v_map.data0;
            CHECK(verify_bstr_safearray(
                psa_map, spec->entry_count, spec->value_map_strs,
                pSafeArrayGetVartype, pSafeArrayGetLBound, pSafeArrayGetUBound,
                pSafeArrayGetElement, pSysFreeString));

            Z_VARIANT v_vals;
            pVariantInit(&v_vals);
            hr = fn_qs_get(qset, L"Values", 0L, &v_vals, NULL);
            CHECK(SUCCEEDED(hr) && v_vals.vt == (WORD)(Z_VT_ARRAY | Z_VT_BSTR));
            void *psa_vals = (void *)(uintptr_t)v_vals.data0;
            CHECK(verify_bstr_safearray(
                psa_vals, spec->entry_count, spec->labels,
                pSafeArrayGetVartype, pSafeArrayGetLBound, pSafeArrayGetUBound,
                pSafeArrayGetElement, pSysFreeString));

            /* Cross-check every WMI qualifier pair against the TDH EVENT_MAP_INFO snapshot. */
            const BYTE *tdh_raw = wbem_snaps[s];
            CHECK(rd_u32(tdh_raw + 8u) == spec->entry_count);
            for (ULONG i = 0u; i < spec->entry_count; i++) {
                LONG idx = (LONG)i;
                WCHAR *b_num = NULL;
                WCHAR *b_lbl = NULL;
                CHECK(SUCCEEDED(pSafeArrayGetElement(psa_map, &idx, &b_num)) && b_num != NULL);
                CHECK(SUCCEEDED(pSafeArrayGetElement(psa_vals, &idx, &b_lbl)) && b_lbl != NULL);

                WCHAR *endp = NULL;
                ULONG parsed = (ULONG)wcstoul(b_num, &endp, 0);
                CHECK(endp != NULL && endp != b_num && *endp == L'\0');
                ULONG tdh_out_off = rd_u32(tdh_raw + 16u + i * 8u);
                ULONG tdh_val = rd_u32(tdh_raw + 16u + i * 8u + 4u);
                CHECK(parsed == tdh_val);
                CHECK(verify_wide_at(tdh_raw, wbem_sizes[s], tdh_out_off, b_lbl));

                pSysFreeString(b_num);
                pSysFreeString(b_lbl);
            }

            CHECK(SUCCEEDED(pVariantClear(&v_vals)));
            CHECK(SUCCEEDED(pVariantClear(&v_map)));

            /* Missing property qualifier set on valid class -> WBEM_E_NOT_FOUND. */
            void *missing_qset = (void *)(uintptr_t)0x5750BBBBu;
            hr = fn_co_get_pqs(cls_obj, L"NoSuchProp575", &missing_qset);
            CHECK(hr == Z_WBEM_E_NOT_FOUND);

            com_release(qset);
            com_release(cls_obj);
        }

        /* Missing class definition in root\wmi -> WBEM_E_NOT_FOUND. */
        {
            WCHAR *bstr_missing = pSysAllocString(L"NoSuchWmiClass575");
            CHECK(bstr_missing != NULL);
            void *missing_cls = NULL;
            hr = fn_get_object(
                services, bstr_missing, Z_WBEM_FLAG_USE_AMENDED_QUALIFIERS, NULL, &missing_cls, NULL);
            pSysFreeString(bstr_missing);
            CHECK(hr == Z_WBEM_E_NOT_FOUND && missing_cls == NULL);
        }

        com_release(services);
        com_release(locator);
        if (SUCCEEDED(hr_co)) {
            pCoUninitialize();
        }
        CHECK(FreeLibrary(oleaut32) != FALSE);
        CHECK(FreeLibrary(ole32) != FALSE);
    }

    /* 7. Direct TdhFormatProperty consumption of copied numeric event maps:
     *    - copy after TdhpGetEventMapInfoWBEM + poison/HeapFree original -> readback
     *    - short output size (NULL and non-NULL) leaves UserDataConsumed & Buffer unchanged
     *    - all supported unsigned/hex widths (UINT8/UINT16/UINT32/HEXINT32)
     *    - unsupported values, unsupported InTypes, short UserDataLength, malformed maps
     *    - truncated process-heap maps (header, entry array, mid-label, NUL terminator)
     *    - PAGE_NOACCESS / PAGE_READONLY guard boundaries and aliased output rejection. */
    {
        static const struct {
            USHORT in_type;
            USHORT width;
        } kFmtTypes[4] = {
            { Z_TDH_INTYPE_UINT8,    1u },
            { Z_TDH_INTYPE_UINT16,   2u },
            { Z_TDH_INTYPE_UINT32,   4u },
            { Z_TDH_INTYPE_HEXINT32, 4u },
        };

        BYTE fmt_tei[136];
        memset(fmt_tei, 0, sizeof(fmt_tei));
        wr_u32(fmt_tei + 0x30u, 1u); /* DecodingSourceWbem */

        /* 7a. Fresh WBEM map -> copy to stack/heap/unaligned -> poison & free original -> readback. */
        for (size_t s = 0u; s < 2u; s++) {
            const MAP_SPEC *spec = &kSpecs[s];
            memcpy(fmt_tei, &spec->class_guid, sizeof(GUID));

            WCHAR wname[128];
            SIZE_T wlen = wcslen(spec->map_name);
            wcscpy(wname, spec->map_name);

            Z_EVENT_MAP_INFO *orig_map = NULL;
            ULONG orig_size = 0u;
            CHECK(pGetMapWBEM(wname, wlen, &orig_map, &orig_size) == Z_ERROR_SUCCESS);
            CHECK(orig_map != NULL && orig_size == spec->expected_size);

            BYTE copied_stack[Z_MAX_MAP_BYTES];
            memcpy(copied_stack, orig_map, orig_size);

            _Alignas(16) BYTE odd_map_buf[16u + 1u + Z_MAX_MAP_BYTES];
            BYTE *copied_odd = odd_map_buf + 17u;
            CHECK((((uintptr_t)copied_odd) & 7u) == 1u);
            memcpy(copied_odd, orig_map, orig_size);

            BYTE *copied_heap = (BYTE *)HeapAlloc(heap, 0u, orig_size);
            CHECK(copied_heap != NULL);
            memcpy(copied_heap, orig_map, orig_size);

            /* Poison and free the original map before any TdhFormatProperty call. */
            memset(orig_map, 0xFE, orig_size);
            CHECK(HeapFree(heap, 0u, orig_map) != FALSE);

            /* Also obtain an independent copy via public TdhGetEventMapInformation. */
            Z_EVENT_RECORD rec;
            init_classic_record(&rec, &spec->class_guid, Z_EVENT_HEADER_FLAG_CLASSIC_HEADER);
            BYTE copied_public[Z_MAX_MAP_BYTES];
            ULONG pub_sz = sizeof(copied_public);
            CHECK(pGetMapInfo(&rec, wname, (Z_EVENT_MAP_INFO *)(void *)copied_public, &pub_sz) == Z_ERROR_SUCCESS);
            CHECK(pub_sz == orig_size);

            const BYTE *map_copies[4] = {
                copied_stack,
                copied_heap,
                copied_odd,
                copied_public,
            };

            for (ULONG i = 0u; i < spec->entry_count; i++) {
                ULONG val = spec->values[i];
                const WCHAR *want = spec->labels[i];
                ULONG want_bytes = (ULONG)((wcslen(want) + 1u) * sizeof(WCHAR));
                CHECK(want_bytes >= 4u && want_bytes < 120u);

                for (size_t t = 0u; t < 4u; t++) {
                    const Z_EVENT_MAP_INFO *m = (const Z_EVENT_MAP_INFO *)(const void *)map_copies[t];
                    USHORT in_type = kFmtTypes[t].in_type;
                    USHORT width = kFmtTypes[t].width;

                    /* Trailing non-zero sentinel bytes verify smaller widths read only width bytes. */
                    BYTE payload[4] = { 0xA5u, 0x5Au, 0xC3u, 0x3Cu };
                    if (width == 1u) {
                        payload[0] = (BYTE)(val & 0xFFu);
                    } else if (width == 2u) {
                        payload[0] = (BYTE)(val & 0xFFu);
                        payload[1] = (BYTE)((val >> 8u) & 0xFFu);
                    } else {
                        wr_u32(payload, val);
                    }

                    /* NULL buffer size probe -> 122, required bytes returned, consumed unchanged. */
                    ULONG sz = 0u;
                    USHORT cons_sentinel = (USHORT)(0x5700u + (USHORT)(i * 8u + t));
                    USHORT cons = cons_sentinel;
                    CHECK(pFormatProp(
                        fmt_tei, m, 8u, in_type, Z_TDH_OUTTYPE_NULL,
                        width, 4u, payload, &sz, NULL, &cons) == Z_ERROR_INSUFFICIENT_BUFFER);
                    CHECK(sz == want_bytes);
                    CHECK(cons == cons_sentinel);

                    /* A non-NULL buffer needs a nonzero capacity even on a size probe. */
                    const ULONG short_caps[4] = { 0u, 2u, want_bytes - 2u, want_bytes - 1u };
                    for (size_t c = 0u; c < 4u; c++) {
                        BYTE short_out[128];
                        memset(short_out, 0xCC, sizeof(short_out));
                        sz = short_caps[c];
                        cons = (USHORT)(0x57A0u + (USHORT)c);
                        CHECK(pFormatProp(
                            fmt_tei, m, 8u, in_type, Z_TDH_OUTTYPE_NULL,
                            width, width, payload, &sz,
                            (WCHAR *)(void *)short_out, &cons) ==
                            (short_caps[c] ? Z_ERROR_INSUFFICIENT_BUFFER : Z_ERROR_INVALID_PARAMETER));
                        CHECK(sz == (short_caps[c] ? want_bytes : 0u));
                        CHECK(cons == (USHORT)(0x57A0u + (USHORT)c));
                        CHECK(verify_fill(short_out, sizeof(short_out), 0xCCu));
                    }

                    /* Exact-size output with leading/trailing canaries. */
                    BYTE out_wrap[16u + 128u + 16u];
                    memset(out_wrap, 0xA5, sizeof(out_wrap));
                    BYTE *out_dst = out_wrap + 16u;
                    sz = want_bytes;
                    cons = 0xFFFFu;
                    CHECK(pFormatProp(
                        fmt_tei, m, 8u, in_type, Z_TDH_OUTTYPE_NULL,
                        width, 4u, payload, &sz,
                        (WCHAR *)(void *)out_dst, &cons) == Z_ERROR_SUCCESS);
                    CHECK(sz == want_bytes && cons == width);
                    CHECK(verify_wide_at(out_dst, sz, 0u, want));
                    CHECK(verify_fill(out_wrap, 16u, 0xA5u));
                    CHECK(verify_fill(out_dst + want_bytes, sizeof(out_wrap) - 16u - want_bytes, 0xA5u));

                    /* Oversized output returns exact byte count and leaves tail untouched. */
                    memset(out_wrap, 0x5A, sizeof(out_wrap));
                    sz = want_bytes + 32u;
                    cons = 0xBEEFu;
                    CHECK(pFormatProp(
                        fmt_tei, m, 8u, in_type, Z_TDH_OUTTYPE_NULL,
                        width, width, payload, &sz,
                        (WCHAR *)(void *)out_dst, &cons) == Z_ERROR_SUCCESS);
                    CHECK(sz == want_bytes && cons == width);
                    CHECK(verify_wide_at(out_dst, sz, 0u, want));
                    CHECK(verify_fill(out_wrap, 16u, 0x5Au));
                    CHECK(verify_fill(out_dst + want_bytes, sizeof(out_wrap) - 16u - want_bytes, 0x5Au));

                    /* Odd-aligned (+1) output buffer readback. */
                    if (t == 0u) {
                        _Alignas(16) BYTE odd_out_wrap[16u + 1u + 128u + 16u];
                        memset(odd_out_wrap, 0x3C, sizeof(odd_out_wrap));
                        BYTE *odd_dst = odd_out_wrap + 17u;
                        CHECK((((uintptr_t)odd_dst) & 7u) == 1u);
                        sz = want_bytes;
                        cons = 0x1234u;
                        CHECK(pFormatProp(
                            fmt_tei, m, 8u, in_type, Z_TDH_OUTTYPE_NULL,
                            width, width, payload, &sz,
                            (WCHAR *)(void *)odd_dst, &cons) == Z_ERROR_SUCCESS);
                        CHECK(sz == want_bytes && cons == width);
                        CHECK(verify_wide_at(odd_dst, sz, 0u, want));
                        CHECK(verify_fill(odd_out_wrap, 17u, 0x3Cu));
                        CHECK(verify_fill(
                            odd_dst + want_bytes, sizeof(odd_out_wrap) - 17u - want_bytes, 0x3Cu));
                    }
                }
            }

            CHECK(HeapFree(heap, 0u, copied_heap) != FALSE);
        }

        /* 7b. Unsupported values, unsupported InTypes, short UserDataLength, invalid params,
         *     and malformed copied map headers/entries (all leave outputs untouched). */
        {
            const Z_EVENT_MAP_INFO *map0 = (const Z_EVENT_MAP_INFO *)(const void *)wbem_snaps[0];
            const Z_EVENT_MAP_INFO *map1 = (const Z_EVENT_MAP_INFO *)(const void *)wbem_snaps[1];
            BYTE untouched[128];
            memset(untouched, 0xDD, sizeof(untouched));
            WCHAR *u_out = (WCHAR *)(void *)untouched;

            /* Unmatched values on Reason ({0, 255}) and GuidType ({0..3}) -> 15005. */
            static const struct {
                size_t spec_idx;
                USHORT in_type;
                USHORT width;
                ULONG  val;
            } kUnmatched[] = {
                { 0u, Z_TDH_INTYPE_UINT8,    1u, 1u },
                { 0u, Z_TDH_INTYPE_UINT8,    1u, 254u },
                { 0u, Z_TDH_INTYPE_UINT16,   2u, 256u },
                { 0u, Z_TDH_INTYPE_UINT32,   4u, 0x100u },
                { 0u, Z_TDH_INTYPE_HEXINT32, 4u, 0xFFFFFFFFu },
                { 1u, Z_TDH_INTYPE_UINT8,    1u, 4u },
                { 1u, Z_TDH_INTYPE_UINT8,    1u, 255u },
                { 1u, Z_TDH_INTYPE_UINT16,   2u, 0x0102u },
                { 1u, Z_TDH_INTYPE_UINT32,   4u, 4u },
                { 1u, Z_TDH_INTYPE_UINT32,   4u, 0x00010000u },
            };
            for (size_t i = 0u; i < sizeof(kUnmatched) / sizeof(kUnmatched[0]); i++) {
                const Z_EVENT_MAP_INFO *m = (kUnmatched[i].spec_idx == 0u) ? map0 : map1;
                BYTE raw4[4];
                wr_u32(raw4, kUnmatched[i].val);
                ULONG sz = sizeof(untouched);
                USHORT cons = 0x57B0u;
                CHECK(pFormatProp(
                    fmt_tei, m, 8u, kUnmatched[i].in_type, Z_TDH_OUTTYPE_NULL,
                    kUnmatched[i].width, kUnmatched[i].width, raw4,
                    &sz, u_out, &cons) == Z_ERROR_EVT_INVALID_EVENT_DATA);
                CHECK(sz == sizeof(untouched) && cons == 0x57B0u);
                CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));
            }

            /* Unsupported PropertyInType -> ERROR_NOT_SUPPORTED (50). */
            static const USHORT kBadInTypes[4] = {
                Z_TDH_INTYPE_NULL,
                Z_TDH_INTYPE_UNICODESTRING,
                Z_TDH_INTYPE_INT32,
                Z_TDH_INTYPE_UINT64,
            };
            BYTE zero8[8];
            memset(zero8, 0, sizeof(zero8));
            for (size_t i = 0u; i < 4u; i++) {
                ULONG sz = sizeof(untouched);
                USHORT cons = 0x57B1u;
                CHECK(pFormatProp(
                    fmt_tei, map1, 8u, kBadInTypes[i], Z_TDH_OUTTYPE_NULL,
                    4u, 8u, zero8, &sz, u_out, &cons) == Z_ERROR_NOT_SUPPORTED);
                CHECK(sz == sizeof(untouched) && cons == 0x57B1u);
                CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));
            }

            /* Zero length fails validation before the per-type width check. */
            static const struct {
                USHORT in_type;
                USHORT width;
                USHORT short_len;
            } kShortData[4] = {
                { Z_TDH_INTYPE_UINT8,    1u, 0u },
                { Z_TDH_INTYPE_UINT16,   2u, 1u },
                { Z_TDH_INTYPE_UINT32,   4u, 3u },
                { Z_TDH_INTYPE_HEXINT32, 4u, 2u },
            };
            for (size_t i = 0u; i < 4u; i++) {
                ULONG sz = sizeof(untouched);
                USHORT cons = 0x57B2u;
                CHECK(pFormatProp(
                    fmt_tei, map1, 8u, kShortData[i].in_type, Z_TDH_OUTTYPE_NULL,
                    kShortData[i].width, kShortData[i].short_len, zero8,
                    &sz, u_out, &cons) ==
                    (kShortData[i].short_len ? Z_ERROR_BUFFER_OVERFLOW : Z_ERROR_INVALID_PARAMETER));
                CHECK(sz == sizeof(untouched) && cons == 0x57B2u);
                CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));
            }

            /* Common checks run before scalar and map dispatch. */
            {
                BYTE v2[4];
                wr_u32(v2, 2u);
                ULONG sz = sizeof(untouched);
                USHORT cons = 0x57B3u;

                CHECK(pFormatProp(
                    fmt_tei, map1, 8u, Z_TDH_INTYPE_UINT32, Z_TDH_OUTTYPE_NULL,
                    4u, 4u, v2, NULL, u_out, &cons) == Z_ERROR_INVALID_PARAMETER);
                CHECK(cons == 0x57B3u && verify_fill(untouched, sizeof(untouched), 0xDDu));

                CHECK(pFormatProp(
                    fmt_tei, map1, 8u, Z_TDH_INTYPE_UINT32, Z_TDH_OUTTYPE_NULL,
                    4u, 4u, v2, &sz, u_out, NULL) == Z_ERROR_INVALID_PARAMETER);
                CHECK(sz == sizeof(untouched) && verify_fill(untouched, sizeof(untouched), 0xDDu));

                sz = 64u;
                CHECK(pFormatProp(
                    fmt_tei, map1, 8u, Z_TDH_INTYPE_UINT32, Z_TDH_OUTTYPE_NULL,
                    4u, 4u, v2, &sz, NULL, &cons) == Z_ERROR_INVALID_PARAMETER);
                CHECK(sz == 64u && cons == 0x57B3u);

                sz = sizeof(untouched);
                CHECK(pFormatProp(
                    fmt_tei, map1, 8u, Z_TDH_INTYPE_UINT32, Z_TDH_OUTTYPE_NULL,
                    4u, 4u, NULL, &sz, u_out, &cons) == Z_ERROR_INVALID_PARAMETER);
                for (int mapped = 0; mapped < 2; ++mapped) {
                    const Z_EVENT_MAP_INFO *m = mapped ? map1 : NULL;
                    CHECK(pFormatProp(NULL, m, 8u, Z_TDH_INTYPE_UINT32, 0, 4u, 4u,
                                      v2, &sz, u_out, &cons) == Z_ERROR_INVALID_PARAMETER);
                    CHECK(pFormatProp(fmt_tei, m, 6u, Z_TDH_INTYPE_UINT32, 0, 4u, 4u,
                                      v2, &sz, u_out, &cons) == Z_ERROR_INVALID_PARAMETER);
                    wr_u32(fmt_tei + 0x30u, 2u);
                    CHECK(pFormatProp(fmt_tei, m, 4u, Z_TDH_INTYPE_UINT32, 0, 4u, 4u,
                                      v2, &sz, u_out, &cons) == Z_ERROR_NOT_SUPPORTED);
                    CHECK(pFormatProp(fmt_tei, m, 4u, Z_TDH_INTYPE_INT32, 0, 4u, 0u,
                                      NULL, &sz, u_out, &cons) == Z_ERROR_INVALID_PARAMETER);
                    wr_u32(fmt_tei + 0x30u, 1u);
                }
                CHECK(sz == sizeof(untouched) && cons == 0x57B3u);
                CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));
            }

            /* Unsupported map flags/value types and malformed entry counts/offsets on copied maps. */
            {
                BYTE bad_map[Z_MAX_MAP_BYTES];
                BYTE v2 = 2u;
                ULONG sz;
                USHORT cons;

                const ULONG bad_flags[3] = {
                    Z_EVENTMAP_INFO_FLAG_MANIFEST_VALUEMAP,
                    Z_EVENTMAP_INFO_FLAG_MANIFEST_BITMAP,
                    Z_EVENTMAP_INFO_FLAG_WBEM_BITMAP,
                };
                for (size_t i = 0u; i < 3u; i++) {
                    memcpy(bad_map, wbem_snaps[1], wbem_sizes[1]);
                    wr_u32(bad_map + 4u, bad_flags[i]);
                    sz = sizeof(untouched);
                    cons = 0x57B4u;
                    CHECK(pFormatProp(
                        fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)bad_map,
                        8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                        1u, 1u, &v2, &sz, u_out, &cons) == Z_ERROR_NOT_SUPPORTED);
                    CHECK(sz == sizeof(untouched) && cons == 0x57B4u);
                    CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));
                }

                /* String-valued map entries -> ERROR_NOT_SUPPORTED (50). */
                memcpy(bad_map, wbem_snaps[1], wbem_sizes[1]);
                wr_u32(bad_map + 12u, Z_EVENTMAP_ENTRY_VALUETYPE_STRING);
                sz = sizeof(untouched);
                cons = 0x57B5u;
                CHECK(pFormatProp(
                    fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)bad_map,
                    8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, u_out, &cons) == Z_ERROR_NOT_SUPPORTED);
                CHECK(sz == sizeof(untouched) && cons == 0x57B5u);
                CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));

                /* EntryCount > 4096 -> ERROR_INVALID_PARAMETER (87). */
                memcpy(bad_map, wbem_snaps[1], wbem_sizes[1]);
                wr_u32(bad_map + 8u, 4097u);
                sz = sizeof(untouched);
                cons = 0x57B6u;
                CHECK(pFormatProp(
                    fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)bad_map,
                    8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, u_out, &cons) == Z_ERROR_INVALID_PARAMETER);
                CHECK(sz == sizeof(untouched) && cons == 0x57B6u);
                CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));

                /* EntryCount == 0 -> ERROR_EVT_INVALID_EVENT_DATA (15005). */
                memcpy(bad_map, wbem_snaps[1], wbem_sizes[1]);
                wr_u32(bad_map + 8u, 0u);
                sz = sizeof(untouched);
                cons = 0x57B7u;
                CHECK(pFormatProp(
                    fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)bad_map,
                    8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, u_out, &cons) == Z_ERROR_EVT_INVALID_EVENT_DATA);
                CHECK(sz == sizeof(untouched) && cons == 0x57B7u);
                CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));

                /* Invalid OutputOffset on entry 2 (too small < 48, odd 159, too large > 1 MiB) -> 15005. */
                const ULONG bad_offsets[3] = { 46u, 159u, 0x100002u };
                for (size_t i = 0u; i < 3u; i++) {
                    memcpy(bad_map, wbem_snaps[1], wbem_sizes[1]);
                    wr_u32(bad_map + 16u + 2u * 8u, bad_offsets[i]);
                    sz = sizeof(untouched);
                    cons = 0x57B8u;
                    CHECK(pFormatProp(
                        fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)bad_map,
                        8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                        1u, 1u, &v2, &sz, u_out, &cons) == Z_ERROR_EVT_INVALID_EVENT_DATA);
                    CHECK(sz == sizeof(untouched) && cons == 0x57B8u);
                    CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));
                }

                /* Unterminated label (> 1024 WCHARs without NUL) -> 15005. */
                BYTE long_map[24u + 1025u * sizeof(WCHAR)];
                memset(long_map, 0, sizeof(long_map));
                wr_u32(long_map + 0u, 24u);
                wr_u32(long_map + 4u, Z_EVENTMAP_INFO_FLAG_WBEM_VALUEMAP);
                wr_u32(long_map + 8u, 1u);
                wr_u32(long_map + 12u, Z_EVENTMAP_ENTRY_VALUETYPE_ULONG);
                wr_u32(long_map + 16u, 24u);
                wr_u32(long_map + 20u, 7u);
                for (size_t k = 0u; k < 1025u; k++) {
                    uint16_t ch = (uint16_t)L'A';
                    memcpy(long_map + 24u + k * sizeof(WCHAR), &ch, sizeof(ch));
                }
                BYTE v7 = 7u;
                sz = sizeof(untouched);
                cons = 0x57B9u;
                CHECK(pFormatProp(
                    fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)long_map,
                    8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v7, &sz, u_out, &cons) == Z_ERROR_EVT_INVALID_EVENT_DATA);
                CHECK(sz == sizeof(untouched) && cons == 0x57B9u);
                CHECK(verify_fill(untouched, sizeof(untouched), 0xDDu));
            }
        }

        /* 7c. Truncated process-heap maps (bounds-checked against HeapSize / allocation extent). */
        {
            /* RegisteredGuids.GuidType (200 bytes):
             *   header [0..16), 4 entries [16..48), mapName [48..98),
             *   val 0 "Trace Control Guid" [98..136), val 1 "Trace Guid" [136..158),
             *   val 2 "Data Guid" [158..178), val 3 "Event Guid" [178..200). */
            static const struct {
                ULONG trunc_len;
                BYTE  val;
                ULONG want_status;
                const WCHAR *want_label;
                ULONG want_bytes;
            } kHeapCases[] = {
                { 12u,  2u, Z_ERROR_NOACCESS, NULL,                  0u },
                { 32u,  0u, Z_ERROR_NOACCESS, NULL,                  0u },
                { 166u, 2u, Z_ERROR_NOACCESS, NULL,                  0u },
                { 166u, 0u, Z_ERROR_SUCCESS,  L"Trace Control Guid", 38u },
                { 198u, 3u, Z_ERROR_NOACCESS, NULL,                  0u },
                { 199u, 3u, Z_ERROR_NOACCESS, NULL,                  0u },
                { 200u, 3u, Z_ERROR_SUCCESS,  L"Event Guid",         22u },
            };

            for (size_t i = 0u; i < sizeof(kHeapCases) / sizeof(kHeapCases[0]); i++) {
                ULONG n = kHeapCases[i].trunc_len;
                CHECK(n <= wbem_sizes[1]);
                BYTE *hmap = (BYTE *)HeapAlloc(heap, 0u, n);
                CHECK(hmap != NULL);
                memcpy(hmap, wbem_snaps[1], n);

                BYTE out_buf[128];
                memset(out_buf, 0xCC, sizeof(out_buf));
                ULONG sz = sizeof(out_buf);
                USHORT cons = 0x57C0u;
                BYTE v = kHeapCases[i].val;

                ULONG st = pFormatProp(
                    fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)hmap,
                    8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v, &sz, (WCHAR *)(void *)out_buf, &cons);
                CHECK(st == kHeapCases[i].want_status);
                if (kHeapCases[i].want_status == Z_ERROR_SUCCESS) {
                    CHECK(sz == kHeapCases[i].want_bytes && cons == 1u);
                    CHECK(verify_wide_at(out_buf, sz, 0u, kHeapCases[i].want_label));
                } else {
                    CHECK(sz == sizeof(out_buf) && cons == 0x57C0u);
                    CHECK(verify_fill(out_buf, sizeof(out_buf), 0xCCu));
                }

                CHECK(HeapFree(heap, 0u, hmap) != FALSE);
            }
        }

        /* 7d. Guard-page boundaries (PAGE_NOACCESS & PAGE_READONLY) and aliased outputs. */
        {
            BYTE *pages = (BYTE *)VirtualAlloc(
                NULL, Z_PAGE_STRIDE * 4u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            CHECK(pages != NULL);
            BYTE *guard_rw = pages + Z_PAGE_STRIDE;
            BYTE *ro_page  = pages + Z_PAGE_STRIDE * 2u;
            BYTE *guard_ro = pages + Z_PAGE_STRIDE * 3u;

            /* Seed read-only page before protecting it. */
            BYTE *ro_flush_map = guard_ro - wbem_sizes[1];
            memcpy(ro_flush_map, wbem_snaps[1], wbem_sizes[1]);
            ULONG *ro_sz_zero = (ULONG *)(void *)(ro_page + 0u);
            ULONG *ro_sz_full = (ULONG *)(void *)(ro_page + 16u);
            WCHAR *ro_buf     = (WCHAR *)(void *)(ro_page + 64u);
            USHORT *ro_cons   = (USHORT *)(void *)(ro_page + 160u);
            *ro_sz_zero = 0u;
            *ro_sz_full = 64u;
            memset(ro_buf, 0xBB, 64u);
            *ro_cons = 0x57D0u;

            DWORD old_prot = 0u;
            CHECK(VirtualProtect(guard_rw, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);
            CHECK(VirtualProtect(ro_page,  Z_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);
            CHECK(VirtualProtect(guard_ro, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);

            BYTE v2 = 2u;
            BYTE v3 = 3u;
            BYTE out_ok[128];

            /* Read-only flush copied map against PAGE_NOACCESS succeeds on last entry. */
            {
                memset(out_ok, 0xEE, sizeof(out_ok));
                ULONG sz = sizeof(out_ok);
                USHORT cons = 0x57D1u;
                CHECK(pFormatProp(
                    fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)ro_flush_map,
                    8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v3, &sz, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_SUCCESS);
                CHECK(sz == 22u && cons == 1u);
                CHECK(verify_wide_at(out_ok, sz, 0u, L"Event Guid"));
            }

            /* Flush RW copied maps for both specs (last entry ends at guard_rw - 1). */
            for (size_t s = 0u; s < 2u; s++) {
                const MAP_SPEC *spec = &kSpecs[s];
                BYTE *flush_map = guard_rw - wbem_sizes[s];
                memcpy(flush_map, wbem_snaps[s], wbem_sizes[s]);
                ULONG last_idx = spec->entry_count - 1u;
                BYTE last_val = (BYTE)(spec->values[last_idx] & 0xFFu);
                const WCHAR *want = spec->labels[last_idx];
                ULONG want_bytes = (ULONG)((wcslen(want) + 1u) * sizeof(WCHAR));

                memset(out_ok, 0xEE, sizeof(out_ok));
                ULONG sz = sizeof(out_ok);
                USHORT cons = 0x57D2u;
                CHECK(pFormatProp(
                    fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)flush_map,
                    8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &last_val, &sz, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_SUCCESS);
                CHECK(sz == want_bytes && cons == 1u);
                CHECK(verify_wide_at(out_ok, sz, 0u, want));
            }

            /* Guard-truncated copied maps (header, entry array, last label NUL, and guard ptr) -> 998. */
            {
                const struct {
                    ULONG len;
                    BYTE  val;
                } kGuardTrunc[3] = {
                    { 12u,  2u },
                    { 32u,  0u },
                    { 198u, 3u },
                };
                for (size_t i = 0u; i < 3u; i++) {
                    BYTE *tmap = guard_rw - kGuardTrunc[i].len;
                    memcpy(tmap, wbem_snaps[1], kGuardTrunc[i].len);
                    memset(out_ok, 0xCC, sizeof(out_ok));
                    ULONG sz = sizeof(out_ok);
                    USHORT cons = 0x57D3u;
                    BYTE v = kGuardTrunc[i].val;
                    CHECK(pFormatProp(
                        fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)tmap,
                        8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                        1u, 1u, &v, &sz, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_NOACCESS);
                    CHECK(sz == sizeof(out_ok) && cons == 0x57D3u);
                    CHECK(verify_fill(out_ok, sizeof(out_ok), 0xCCu));
                }

                memset(out_ok, 0xCC, sizeof(out_ok));
                ULONG sz = sizeof(out_ok);
                USHORT cons = 0x57D4u;
                CHECK(pFormatProp(
                    fmt_tei, (const Z_EVENT_MAP_INFO *)(const void *)guard_rw,
                    8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_NOACCESS);
                CHECK(sz == sizeof(out_ok) && cons == 0x57D4u);
                CHECK(verify_fill(out_ok, sizeof(out_ok), 0xCCu));
            }

            /* UserData flush valid and guard straddle checks. */
            {
                const Z_EVENT_MAP_INFO *m1 = (const Z_EVENT_MAP_INFO *)(const void *)ro_flush_map;
                for (size_t t = 0u; t < 4u; t++) {
                    USHORT w = kFmtTypes[t].width;
                    BYTE *flush_data = guard_rw - w;
                    memset(flush_data, 0, w);
                    flush_data[0] = 2u;

                    memset(out_ok, 0xEE, sizeof(out_ok));
                    ULONG sz = sizeof(out_ok);
                    USHORT cons = 0x57D5u;
                    CHECK(pFormatProp(
                        fmt_tei, m1, 8u, kFmtTypes[t].in_type, Z_TDH_OUTTYPE_NULL,
                        w, w, flush_data, &sz, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_SUCCESS);
                    CHECK(sz == 20u && cons == w);
                    CHECK(verify_wide_at(out_ok, sz, 0u, L"Data Guid"));
                }

                BYTE *straddle_data = guard_rw - 2u;
                straddle_data[0] = 2u;
                straddle_data[1] = 0u;
                memset(out_ok, 0xCC, sizeof(out_ok));
                ULONG sz = sizeof(out_ok);
                USHORT cons = 0x57D6u;
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT32, Z_TDH_OUTTYPE_NULL,
                    4u, 4u, straddle_data, &sz, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_NOACCESS);
                CHECK(sz == sizeof(out_ok) && cons == 0x57D6u);
                CHECK(verify_fill(out_ok, sizeof(out_ok), 0xCCu));

                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, guard_rw, &sz, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_NOACCESS);
                CHECK(sz == sizeof(out_ok) && cons == 0x57D6u);
                CHECK(verify_fill(out_ok, sizeof(out_ok), 0xCCu));
            }

            /* Output Buffer, BufferSize, and UserDataConsumed flush, guard-straddle, and RO checks. */
            {
                const Z_EVENT_MAP_INFO *m1 = (const Z_EVENT_MAP_INFO *)(const void *)ro_flush_map;

                /* Flush valid output Buffer (20 bytes for "Data Guid\0"). */
                BYTE *flush_out = guard_rw - 20u;
                memset(flush_out, 0x99, 20u);
                ULONG sz = 20u;
                USHORT cons = 0x57D7u;
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, (WCHAR *)(void *)flush_out, &cons) == Z_ERROR_SUCCESS);
                CHECK(sz == 20u && cons == 1u);
                CHECK(verify_wide_at(flush_out, 20u, 0u, L"Data Guid"));

                /* Straddling output Buffer (only 18 bytes before guard, cap=20) -> 998, size & cons untouched. */
                BYTE *bad_out = guard_rw - 18u;
                memset(bad_out, 0xCC, 18u);
                sz = 20u;
                cons = 0x57D8u;
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, (WCHAR *)(void *)bad_out, &cons) == Z_ERROR_NOACCESS);
                CHECK(sz == 20u && cons == 0x57D8u && verify_fill(bad_out, 18u, 0xCCu));

                /* Read-only output Buffer -> 998, size & cons untouched. */
                sz = 64u;
                cons = 0x57D9u;
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, ro_buf, &cons) == Z_ERROR_NOACCESS);
                CHECK(sz == 64u && cons == 0x57D9u);
                CHECK(verify_fill((const BYTE *)(const void *)ro_buf, 64u, 0xBBu));

                /* Flush valid BufferSize (probe + full), straddling BufferSize, and read-only BufferSize. */
                ULONG *flush_sz = (ULONG *)(void *)(guard_rw - sizeof(ULONG));
                *flush_sz = 0u;
                cons = 0x57DAu;
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, flush_sz, NULL, &cons) == Z_ERROR_INSUFFICIENT_BUFFER);
                CHECK(*flush_sz == 20u && cons == 0x57DAu);

                memset(out_ok, 0xEE, sizeof(out_ok));
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, flush_sz, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_SUCCESS);
                CHECK(*flush_sz == 20u && cons == 1u);
                CHECK(verify_wide_at(out_ok, 20u, 0u, L"Data Guid"));

                memset(out_ok, 0xCC, sizeof(out_ok));
                cons = 0x57DBu;
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, (ULONG *)(void *)(guard_rw - 2u),
                    (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_NOACCESS);
                CHECK(cons == 0x57DBu && verify_fill(out_ok, sizeof(out_ok), 0xCCu));

                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, ro_sz_zero, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_NOACCESS);
                CHECK(cons == 0x57DBu && verify_fill(out_ok, sizeof(out_ok), 0xCCu));

                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, ro_sz_full, (WCHAR *)(void *)out_ok, &cons) == Z_ERROR_NOACCESS);
                CHECK(cons == 0x57DBu && verify_fill(out_ok, sizeof(out_ok), 0xCCu));

                /* Flush valid UserDataConsumed, straddling UserDataConsumed, and read-only UserDataConsumed. */
                USHORT *flush_cons = (USHORT *)(void *)(guard_rw - sizeof(USHORT));
                *flush_cons = 0x57DCu;
                memset(out_ok, 0xEE, sizeof(out_ok));
                sz = sizeof(out_ok);
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, (WCHAR *)(void *)out_ok, flush_cons) == Z_ERROR_SUCCESS);
                CHECK(sz == 20u && *flush_cons == 1u);
                CHECK(verify_wide_at(out_ok, 20u, 0u, L"Data Guid"));

                memset(out_ok, 0xCC, sizeof(out_ok));
                sz = sizeof(out_ok);
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, (WCHAR *)(void *)out_ok,
                    (USHORT *)(void *)(guard_rw - 1u)) == Z_ERROR_NOACCESS);
                CHECK(sz == sizeof(out_ok) && verify_fill(out_ok, sizeof(out_ok), 0xCCu));

                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, (WCHAR *)(void *)out_ok, ro_cons) == Z_ERROR_NOACCESS);
                CHECK(sz == sizeof(out_ok) && verify_fill(out_ok, sizeof(out_ok), 0xCCu));

                /* Aliased output ranges rejected atomically with ERROR_NOACCESS (998). */
                uint64_t alias_backing[8];
                BYTE *alias_buf = (BYTE *)(void *)alias_backing;
                memset(alias_buf, 0xCC, sizeof(alias_backing));
                wr_u32(alias_buf, 64u);
                cons = 0x57DDu;
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, (ULONG *)(void *)alias_buf,
                    (WCHAR *)(void *)alias_buf, &cons) == Z_ERROR_NOACCESS);
                CHECK(rd_u32(alias_buf) == 64u && cons == 0x57DDu);
                CHECK(verify_fill(alias_buf + 4u, sizeof(alias_backing) - 4u, 0xCCu));

                memset(alias_buf, 0xCC, sizeof(alias_backing));
                sz = 64u;
                CHECK(pFormatProp(
                    fmt_tei, m1, 8u, Z_TDH_INTYPE_UINT8, Z_TDH_OUTTYPE_NULL,
                    1u, 1u, &v2, &sz, (WCHAR *)(void *)alias_buf,
                    (USHORT *)(void *)(alias_buf + 4u)) == Z_ERROR_NOACCESS);
                CHECK(sz == 64u && verify_fill(alias_buf, sizeof(alias_backing), 0xCCu));
            }

            CHECK(VirtualFree(pages, 0u, MEM_RELEASE) != FALSE);
        }
    }

    CHECK(FreeLibrary(tdh) != FALSE);

    puts("PASS zero_map575");
    return 0;
}
