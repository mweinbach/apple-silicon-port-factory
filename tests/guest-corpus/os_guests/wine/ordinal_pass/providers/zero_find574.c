// Verified Win64 dynamic guest test for tdh.dll!TdhpFindMatchClassFromWBEM:
//   ULONG WINAPI TdhpFindMatchClassFromWBEM(
//       IWbemServices *svc, ULONG ptrSize, const GUID *eventGuid,
//       UCHAR version, ULONG *count, PTRACE_EVENT_INFO **list, ULONG *size)
//
// Retail AMD64 tdh.dll reference:
//   - Win10 10.0.18362.329 RVA 0x7b70 / Win11 10.0.26100 RVA 0x239d0:
//     * count == NULL || size == NULL -> ERROR_INVALID_PARAMETER (87);
//       otherwise writes *count = 0 on entry before WBEM traversal.
//     * Never AddRefs or Releases caller-supplied non-NULL IWbemServices *svc.
//     * Calls svc slot 12 CreateClassEnum(BSTR, 0x20001, NULL, &ppEnum) across
//       "EventTrace" -> provider __CLASS -> matched category __CLASS.
//     * Enumerates via IEnumWbemClassObject slot 4 Next(-1, 1, &obj, &ret),
//       queries IWbemClassObject slot 3 GetQualifierSet, slot 4 Get("__CLASS"),
//       slot 12 Clone, and slot 7 GetNames("WmiDataId", 3, VT_I4(1), &psa),
//       and IWbemQualifierSet slot 3 Get (Guid, EventVersion, DisplayName,
//       EventType scalar VT_I2, EventTypeName).
//     * Misses: 0xC007FF00 (no GUID match), 0xC007FF01 (GUID matched, wrong
//       EventVersion), 1168 (ERROR_NOT_FOUND) on COM / empty-event errors.
//     * Success: GetProcessHeap() block = [PTRACE_EVENT_INFO array] + 8-byte-
//       aligned TRACE_EVENT_INFO (0x88 base for 0 properties + UTF-16Z names),
//       consumed directly by tdh.dll!TdhpGetBestTraceEventInfoWBEM and freed
//       with HeapFree(GetProcessHeap(), 0, *list).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define Z_PAGE_STRIDE              0x4000u

#define Z_ERR_SUCCESS              0u
#define Z_ERR_INVALID_PARAM        87u
#define Z_ERR_NOT_FOUND            1168u
#define Z_ERR_MISS_NO_GUID         0xC007FF00u
#define Z_ERR_MISS_WRONG_VER       0xC007FF01u

#define Z_S_OK                     ((HRESULT)0L)
#define Z_S_FALSE                  ((HRESULT)1L)
#define Z_E_NOTIMPL                ((HRESULT)0x80004001L)
#define Z_E_FAIL                   ((HRESULT)0x80004005L)
#define Z_E_OUTOFMEMORY            ((HRESULT)0x8007000EL)
#define Z_WBEM_E_FAILED            ((HRESULT)0x80041001L)
#define Z_WBEM_E_NOT_FOUND         ((HRESULT)0x80041002L)

#define Z_VT_EMPTY                 0u
#define Z_VT_NULL                  1u
#define Z_VT_I2                    2u
#define Z_VT_I4                    3u
#define Z_VT_BSTR                  8u

#define Z_WBEM_CREATE_FLAGS        0x20001L
#define Z_WBEM_GETNAMES_FLAGS      3L
#define Z_DECODING_SOURCE_WBEM     1u

#define Z_TEI_HDR_SIZE             0x70u
#define Z_TEI_BASE_SIZE            0x88u

#define Z_MOF_SLOTS_OFFSET         0x18u
#define Z_MOF_SLOT_SIZE            24u
#define Z_MOF_VERSION_COUNT        256u
#define Z_MOF_FULL_SIZE            (Z_MOF_SLOTS_OFFSET + Z_MOF_VERSION_COUNT * Z_MOF_SLOT_SIZE)

#define Z_MAX_ENUMS                32u
#define Z_MAX_CLASSES              64u
#define Z_MAX_QUALS                64u
#define Z_MAX_CREATE_LOG           16u
#define Z_MAX_ENUM_ITEMS           8u

typedef WCHAR *Z_BSTR;

typedef struct {
    WORD  vt;
    WORD  wReserved1;
    WORD  wReserved2;
    WORD  wReserved3;
    union {
        SHORT     iVal;
        LONG      lVal;
        Z_BSTR    bstrVal;
        void     *parray;
        ULONGLONG raw;
    } u;
    ULONGLONG pad;
} Z_VARIANT;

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
    GUID               ProviderGuid;
    GUID               EventGuid;
    Z_EVENT_DESCRIPTOR EventDescriptor;
    ULONG              DecodingSource;
    ULONG              ProviderNameOffset;
    ULONG              LevelNameOffset;
    ULONG              ChannelNameOffset;
    ULONG              KeywordsNameOffset;
    ULONG              TaskNameOffset;
    ULONG              OpcodeNameOffset;
    ULONG              EventMessageOffset;
    ULONG              ProviderMessageOffset;
    ULONG              BinaryXMLOffset;
    ULONG              BinaryXMLSize;
    ULONG              EventNameOffset;
    ULONG              EventAttributesOffset;
    ULONG              PropertyCount;
    ULONG              TopLevelPropertyCount;
    ULONG              Flags;
} Z_TRACE_EVENT_INFO_HDR;

_Static_assert(sizeof(void *) == 8u, "Win64 pointer size");
_Static_assert(sizeof(Z_VARIANT) == 24u, "Win64 VARIANT size");
_Static_assert(offsetof(Z_VARIANT, u) == 8u, "Win64 VARIANT payload offset");
_Static_assert(sizeof(Z_EVENT_DESCRIPTOR) == 16u, "EVENT_DESCRIPTOR size");
_Static_assert(sizeof(Z_TRACE_EVENT_INFO_HDR) == Z_TEI_HDR_SIZE, "TRACE_EVENT_INFO hdr size");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, ProviderGuid) == 0x00u, "ProviderGuid +0");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, EventGuid) == 0x10u, "EventGuid +16");
_Static_assert(
    offsetof(Z_TRACE_EVENT_INFO_HDR, EventDescriptor) + offsetof(Z_EVENT_DESCRIPTOR, Version) == 0x22u,
    "Version +0x22");
_Static_assert(
    offsetof(Z_TRACE_EVENT_INFO_HDR, EventDescriptor) + offsetof(Z_EVENT_DESCRIPTOR, Opcode) == 0x25u,
    "Opcode +0x25");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, DecodingSource) == 0x30u, "DecodingSource +0x30");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, ProviderNameOffset) == 0x34u, "ProviderName +0x34");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, TaskNameOffset) == 0x44u, "TaskName +0x44");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, OpcodeNameOffset) == 0x48u, "OpcodeName +0x48");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, PropertyCount) == 0x64u, "PropertyCount +0x64");
_Static_assert(offsetof(Z_TRACE_EVENT_INFO_HDR, TopLevelPropertyCount) == 0x68u, "TopLevelPropertyCount +0x68");

/* Dynamic imports from oleaut32.dll and tdh.dll (no extra static link libs needed). */
typedef Z_BSTR  (WINAPI *PFN_SysAllocString)(LPCWSTR psz);
typedef UINT    (WINAPI *PFN_SysStringLen)(Z_BSTR bstr);
typedef void    (WINAPI *PFN_SysFreeString)(Z_BSTR bstr);
typedef void   *(WINAPI *PFN_SafeArrayCreateVector)(WORD vt, LONG lLbound, ULONG cElements);
typedef HRESULT (WINAPI *PFN_SafeArrayDestroyData)(void *psa);
typedef HRESULT (WINAPI *PFN_SafeArrayDestroy)(void *psa);

typedef ULONG (WINAPI *PFN_TdhpFindMatchClassFromWBEM)(
    void *svc,
    ULONG ptrSize,
    const GUID *eventGuid,
    UCHAR version,
    ULONG *count,
    void ***list,
    ULONG *size);
typedef LONG (WINAPI *PFN_TdhpGetBestTraceEventInfoWBEM)(
    const void *mof,
    UCHAR opcode,
    UCHAR version);

static PFN_SysAllocString        g_SysAllocString        = NULL;
static PFN_SysStringLen          g_SysStringLen          = NULL;
static PFN_SysFreeString         g_SysFreeString         = NULL;
static PFN_SafeArrayCreateVector g_SafeArrayCreateVector = NULL;
static PFN_SafeArrayDestroyData  g_SafeArrayDestroyData  = NULL;
static PFN_SafeArrayDestroy      g_SafeArrayDestroy      = NULL;

/* Forward declarations for guest COM objects. */
typedef struct Z_WbemServices Z_WbemServices;
typedef struct Z_WbemEnum     Z_WbemEnum;
typedef struct Z_WbemClass    Z_WbemClass;
typedef struct Z_WbemQualSet  Z_WbemQualSet;
typedef struct Z_MockWbem     Z_MockWbem;

typedef HRESULT (WINAPI *PFN_TrapSlot)(void *self);

typedef struct {
    HRESULT (WINAPI *QueryInterface)(Z_WbemServices *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_WbemServices *self);
    ULONG   (WINAPI *Release)(Z_WbemServices *self);
    PFN_TrapSlot slot3;
    PFN_TrapSlot slot4;
    PFN_TrapSlot slot5;
    PFN_TrapSlot slot6;
    PFN_TrapSlot slot7;
    PFN_TrapSlot slot8;
    PFN_TrapSlot slot9;
    PFN_TrapSlot slot10;
    PFN_TrapSlot slot11;
    HRESULT (WINAPI *CreateClassEnum)(
        Z_WbemServices *self,
        Z_BSTR strSuperclass,
        LONG lFlags,
        void *pCtx,
        Z_WbemEnum **ppEnum);
    PFN_TrapSlot slot13;
    PFN_TrapSlot slot14;
    PFN_TrapSlot slot15;
} Z_IWbemServicesVtbl;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(Z_WbemEnum *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_WbemEnum *self);
    ULONG   (WINAPI *Release)(Z_WbemEnum *self);
    PFN_TrapSlot Reset;
    HRESULT (WINAPI *Next)(
        Z_WbemEnum *self,
        LONG lTimeout,
        ULONG uCount,
        Z_WbemClass **apObjects,
        ULONG *puReturned);
    PFN_TrapSlot NextAsync;
    PFN_TrapSlot Clone;
    PFN_TrapSlot Skip;
} Z_IEnumWbemClassObjectVtbl;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(Z_WbemClass *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_WbemClass *self);
    ULONG   (WINAPI *Release)(Z_WbemClass *self);
    HRESULT (WINAPI *GetQualifierSet)(Z_WbemClass *self, Z_WbemQualSet **ppQualSet);
    HRESULT (WINAPI *Get)(
        Z_WbemClass *self,
        LPCWSTR wszName,
        LONG lFlags,
        Z_VARIANT *pVal,
        LONG *pType,
        LONG *plFlavor);
    PFN_TrapSlot Put;
    PFN_TrapSlot Delete;
    HRESULT (WINAPI *GetNames)(
        Z_WbemClass *self,
        LPCWSTR wszQualifierName,
        LONG lFlags,
        Z_VARIANT *pQualifierVal,
        void **pNames);
    PFN_TrapSlot BeginEnumeration;
    PFN_TrapSlot Next;
    PFN_TrapSlot EndEnumeration;
    PFN_TrapSlot GetPropertyQualifierSet;
    HRESULT (WINAPI *Clone)(Z_WbemClass *self, Z_WbemClass **ppCopy);
    PFN_TrapSlot slot13;
    PFN_TrapSlot slot14;
    PFN_TrapSlot slot15;
} Z_IWbemClassObjectVtbl;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(Z_WbemQualSet *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_WbemQualSet *self);
    ULONG   (WINAPI *Release)(Z_WbemQualSet *self);
    HRESULT (WINAPI *Get)(
        Z_WbemQualSet *self,
        LPCWSTR wszName,
        LONG lFlags,
        Z_VARIANT *pVal,
        LONG *plFlavor);
    PFN_TrapSlot slot4;
    PFN_TrapSlot slot5;
    PFN_TrapSlot slot6;
} Z_IWbemQualifierSetVtbl;

_Static_assert(offsetof(Z_IWbemServicesVtbl, CreateClassEnum) == 12u * 8u, "svc slot 12");
_Static_assert(offsetof(Z_IEnumWbemClassObjectVtbl, Next) == 4u * 8u, "enum slot 4");
_Static_assert(offsetof(Z_IWbemClassObjectVtbl, GetQualifierSet) == 3u * 8u, "class slot 3");
_Static_assert(offsetof(Z_IWbemClassObjectVtbl, Get) == 4u * 8u, "class slot 4");
_Static_assert(offsetof(Z_IWbemClassObjectVtbl, GetNames) == 7u * 8u, "class slot 7");
_Static_assert(offsetof(Z_IWbemClassObjectVtbl, Clone) == 12u * 8u, "class slot 12");
_Static_assert(offsetof(Z_IWbemQualifierSetVtbl, Get) == 3u * 8u, "qual slot 3");

enum {
    Z_KIND_PROVIDER = 1,
    Z_KIND_CATEGORY = 2,
    Z_KIND_EVENT    = 3
};

enum {
    Z_GETNAMES_EMPTY_SA = 0,
    Z_GETNAMES_NOT_FOUND = 1,
    Z_GETNAMES_DATADELETED_EMPTY_SA = 2
};

enum {
    Z_FAIL_NONE = 0,
    Z_FAIL_CREATE_EVENTTRACE,
    Z_FAIL_PROV_NEXT,
    Z_FAIL_PROV_NEXT_BAD_COUNT,
    Z_FAIL_PROV_GETQUAL,
    Z_FAIL_PROV_GUID,
    Z_FAIL_PROV_GETCLASS,
    Z_FAIL_CREATE_PROV,
    Z_FAIL_CAT_NEXT,
    Z_FAIL_CAT_GUID,
    Z_FAIL_CREATE_CAT,
    Z_FAIL_EVENT_EMPTY,
    Z_FAIL_EVENT_TYPE,
    Z_FAIL_EVENT_CLONE
};

enum {
    Z_REVOKE_NONE = 0,
    Z_REVOKE_PROTECT_RO,
    Z_REVOKE_VIRTUAL_FREE
};

typedef struct {
    int            kind;
    const WCHAR   *class_name;
    const WCHAR   *guid_str;
    int            has_version;
    SHORT          event_version;
    int            version_i4_overflow;
    LPCWSTR        numeric_text;
    const WCHAR   *display_name;
    int            display_vt_null;
    int            has_event_type;
    SHORT          event_type;
    const WCHAR   *event_type_name;
    int            event_type_name_vt_null;
    int            get_names_mode;
} Z_ClassSpec;

typedef struct {
    const WCHAR   *superclass;
    ULONG          item_count;
    Z_ClassSpec    items[Z_MAX_ENUM_ITEMS];
} Z_EnumTable;

struct Z_WbemServices {
    const Z_IWbemServicesVtbl *lpVtbl;
    Z_MockWbem                *ctx;
};

struct Z_WbemEnum {
    const Z_IEnumWbemClassObjectVtbl *lpVtbl;
    Z_MockWbem                       *ctx;
    ULONG                             refcount;
    ULONG                             next_idx;
    ULONG                             item_count;
    int                               enum_level; /* 1=prov, 2=cat, 3=event */
    Z_ClassSpec                       items[Z_MAX_ENUM_ITEMS];
};

struct Z_WbemClass {
    const Z_IWbemClassObjectVtbl *lpVtbl;
    Z_MockWbem                   *ctx;
    ULONG                         refcount;
    int                           is_clone;
    Z_ClassSpec                   spec;
};

struct Z_WbemQualSet {
    const Z_IWbemQualifierSetVtbl *lpVtbl;
    Z_MockWbem                    *ctx;
    ULONG                          refcount;
    Z_ClassSpec                    spec;
};

struct Z_MockWbem {
    Z_WbemServices svc;

    ULONG          table_count;
    Z_EnumTable    tables[8];

    ULONG          enum_count;
    Z_WbemEnum     enums[Z_MAX_ENUMS];

    ULONG          class_count;
    Z_WbemClass    classes[Z_MAX_CLASSES];

    ULONG          qual_count;
    Z_WbemQualSet  quals[Z_MAX_QUALS];

    /* Call counters and audit flags. */
    ULONG          svc_addref;
    ULONG          svc_release;
    ULONG          create_calls;
    WCHAR          create_log[Z_MAX_CREATE_LOG][64];
    ULONG          enum_next_calls;
    ULONG          enum_release_calls;
    ULONG          class_getqual_calls;
    ULONG          class_get_calls;
    ULONG          class_clone_calls;
    ULONG          class_getnames_calls;
    ULONG          class_release_calls;
    ULONG          qual_get_calls;
    ULONG          qual_release_calls;

    ULONG          unexpected_calls;
    ULONG          bad_args;
    ULONG          over_release;

    /* Fault injection and callback revocation hooks. */
    int            fail_mode;
    int            revoke_mode;
    void          *revoke_page;
    ULONG          revoke_fired;
};

static Z_MockWbem *g_active_trap_ctx = NULL;

static HRESULT WINAPI trap_slot(void *self) {
    (void)self;
    if (g_active_trap_ctx) {
        g_active_trap_ctx->unexpected_calls++;
    }
    return Z_E_NOTIMPL;
}

static void wr_ptr(void *dst, const void *ptr) {
    memcpy(dst, &ptr, sizeof(ptr));
}

static void wr_u32(void *dst, DWORD val) {
    memcpy(dst, &val, sizeof(val));
}

static uint16_t rd_u16(const BYTE *p) {
    uint16_t v;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint32_t rd_u32(const BYTE *p) {
    uint32_t v;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint64_t rd_u64(const BYTE *p) {
    uint64_t v;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int valid_bstr(Z_BSTR s) {
    if (!s) return 0;
    size_t len = wcslen(s);
    return g_SysStringLen(s) == (UINT)len;
}

static void set_mof_slot(BYTE *mof_base, UCHAR version, void **events, ULONG count, ULONG buf_size) {
    BYTE *slot = mof_base + Z_MOF_SLOTS_OFFSET + (size_t)version * Z_MOF_SLOT_SIZE;
    wr_ptr(slot + 0u, events);
    wr_u32(slot + 8u, count);
    wr_u32(slot + 12u, buf_size);
    wr_u32(slot + 16u, 0u);
    wr_u32(slot + 20u, 0u);
}

/* Forward vtable declarations. */
static const Z_IWbemServicesVtbl        g_svc_vtbl;
static const Z_IEnumWbemClassObjectVtbl g_enum_vtbl;
static const Z_IWbemClassObjectVtbl     g_class_vtbl;
static const Z_IWbemQualifierSetVtbl    g_qual_vtbl;

/* --- IWbemQualifierSet --- */
static HRESULT WINAPI qual_qi(Z_WbemQualSet *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (ppv) *ppv = NULL;
    self->ctx->unexpected_calls++;
    return Z_E_NOTIMPL;
}

static ULONG WINAPI qual_addref(Z_WbemQualSet *self) {
    return ++self->refcount;
}

static ULONG WINAPI qual_release(Z_WbemQualSet *self) {
    self->ctx->qual_release_calls++;
    if (self->refcount == 0u) {
        self->ctx->over_release++;
        return 0u;
    }
    return --self->refcount;
}

static HRESULT WINAPI qual_get(
    Z_WbemQualSet *self,
    LPCWSTR wszName,
    LONG lFlags,
    Z_VARIANT *pVal,
    LONG *plFlavor
) {
    Z_MockWbem *ctx = self->ctx;
    ctx->qual_get_calls++;
    if (!wszName || !pVal || lFlags != 0L) {
        ctx->bad_args++;
        return Z_E_FAIL;
    }
    if (plFlavor) *plFlavor = 0L;
    memset(pVal, 0, sizeof(*pVal));

    if (wcscmp(wszName, L"Guid") == 0) {
        if (self->spec.kind == Z_KIND_PROVIDER && ctx->fail_mode == Z_FAIL_PROV_GUID) {
            return Z_WBEM_E_NOT_FOUND;
        }
        if (self->spec.kind == Z_KIND_CATEGORY && ctx->fail_mode == Z_FAIL_CAT_GUID) {
            return Z_WBEM_E_NOT_FOUND;
        }
        if (!self->spec.guid_str) return Z_WBEM_E_NOT_FOUND;
        Z_BSTR b = g_SysAllocString(self->spec.guid_str);
        if (!b) return Z_E_OUTOFMEMORY;
        pVal->vt = Z_VT_BSTR;
        pVal->u.bstrVal = b;
        return Z_S_OK;
    }

    if (self->spec.numeric_text &&
        (wcscmp(wszName, L"EventVersion") == 0 || wcscmp(wszName, L"EventType") == 0)) {
        pVal->vt = Z_VT_BSTR;
        pVal->u.bstrVal = g_SysAllocString(self->spec.numeric_text);
        return pVal->u.bstrVal ? Z_S_OK : Z_E_OUTOFMEMORY;
    }
    if (wcscmp(wszName, L"EventVersion") == 0) {
        if (self->spec.kind != Z_KIND_CATEGORY || !self->spec.has_version) {
            return Z_WBEM_E_NOT_FOUND;
        }
        if (self->spec.version_i4_overflow) {
            pVal->vt = Z_VT_I4;
            pVal->u.lVal = 70000L;
            return Z_S_OK;
        }
        pVal->vt = Z_VT_I2;
        pVal->u.iVal = self->spec.event_version;
        return Z_S_OK;
    }

    if (wcscmp(wszName, L"DisplayName") == 0) {
        if (self->spec.kind != Z_KIND_CATEGORY) {
            return Z_WBEM_E_NOT_FOUND;
        }
        if (self->spec.display_vt_null) {
            pVal->vt = Z_VT_NULL;
            return Z_S_OK;
        }
        if (!self->spec.display_name) {
            return Z_WBEM_E_NOT_FOUND;
        }
        Z_BSTR b = g_SysAllocString(self->spec.display_name);
        if (!b) return Z_E_OUTOFMEMORY;
        pVal->vt = Z_VT_BSTR;
        pVal->u.bstrVal = b;
        return Z_S_OK;
    }

    if (wcscmp(wszName, L"EventType") == 0) {
        if (self->spec.kind != Z_KIND_EVENT || ctx->fail_mode == Z_FAIL_EVENT_TYPE ||
            !self->spec.has_event_type) {
            return Z_WBEM_E_NOT_FOUND;
        }
        pVal->vt = Z_VT_I2;
        pVal->u.iVal = self->spec.event_type;
        return Z_S_OK;
    }

    if (wcscmp(wszName, L"EventTypeName") == 0) {
        if (self->spec.kind != Z_KIND_EVENT) {
            return Z_WBEM_E_NOT_FOUND;
        }
        if (self->spec.event_type_name_vt_null) {
            pVal->vt = Z_VT_NULL;
            return Z_S_OK;
        }
        if (!self->spec.event_type_name) {
            return Z_WBEM_E_NOT_FOUND;
        }
        Z_BSTR b = g_SysAllocString(self->spec.event_type_name);
        if (!b) return Z_E_OUTOFMEMORY;
        pVal->vt = Z_VT_BSTR;
        pVal->u.bstrVal = b;
        return Z_S_OK;
    }

    return Z_WBEM_E_NOT_FOUND;
}

static const Z_IWbemQualifierSetVtbl g_qual_vtbl = {
    qual_qi,
    qual_addref,
    qual_release,
    qual_get,
    trap_slot,
    trap_slot,
    trap_slot
};

/* --- IWbemClassObject --- */
static HRESULT WINAPI class_qi(Z_WbemClass *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (ppv) *ppv = NULL;
    self->ctx->unexpected_calls++;
    return Z_E_NOTIMPL;
}

static ULONG WINAPI class_addref(Z_WbemClass *self) {
    return ++self->refcount;
}

static ULONG WINAPI class_release(Z_WbemClass *self) {
    self->ctx->class_release_calls++;
    if (self->refcount == 0u) {
        self->ctx->over_release++;
        return 0u;
    }
    return --self->refcount;
}

static HRESULT WINAPI class_get_qual_set(Z_WbemClass *self, Z_WbemQualSet **ppQualSet) {
    Z_MockWbem *ctx = self->ctx;
    ctx->class_getqual_calls++;
    if (!ppQualSet) {
        ctx->bad_args++;
        return Z_E_FAIL;
    }
    *ppQualSet = NULL;
    if (self->spec.kind == Z_KIND_PROVIDER && ctx->fail_mode == Z_FAIL_PROV_GETQUAL) {
        return Z_E_FAIL;
    }
    if (ctx->qual_count >= Z_MAX_QUALS) {
        return Z_E_OUTOFMEMORY;
    }
    Z_WbemQualSet *q = &ctx->quals[ctx->qual_count++];
    memset(q, 0, sizeof(*q));
    q->lpVtbl = &g_qual_vtbl;
    q->ctx = ctx;
    q->refcount = 1u;
    q->spec = self->spec;
    *ppQualSet = q;
    return Z_S_OK;
}

static HRESULT WINAPI class_get(
    Z_WbemClass *self,
    LPCWSTR wszName,
    LONG lFlags,
    Z_VARIANT *pVal,
    LONG *pType,
    LONG *plFlavor
) {
    Z_MockWbem *ctx = self->ctx;
    ctx->class_get_calls++;
    if (!wszName || !pVal || lFlags != 0L) {
        ctx->bad_args++;
        return Z_E_FAIL;
    }
    if (pType) *pType = 8L; /* CIM_STRING */
    if (plFlavor) *plFlavor = 0L;
    memset(pVal, 0, sizeof(*pVal));

    if (wcscmp(wszName, L"__CLASS") == 0) {
        if (self->spec.kind == Z_KIND_PROVIDER && ctx->fail_mode == Z_FAIL_PROV_GETCLASS) {
            return Z_E_FAIL;
        }
        if (!self->spec.class_name) return Z_WBEM_E_NOT_FOUND;
        Z_BSTR b = g_SysAllocString(self->spec.class_name);
        if (!b) return Z_E_OUTOFMEMORY;
        pVal->vt = Z_VT_BSTR;
        pVal->u.bstrVal = b;
        return Z_S_OK;
    }

    return Z_WBEM_E_NOT_FOUND;
}

static HRESULT WINAPI class_get_names(
    Z_WbemClass *self,
    LPCWSTR wszQualifierName,
    LONG lFlags,
    Z_VARIANT *pQualifierVal,
    void **pNames
) {
    Z_MockWbem *ctx = self->ctx;
    ctx->class_getnames_calls++;

    if (!wszQualifierName || wcscmp(wszQualifierName, L"WmiDataId") != 0 ||
        lFlags != Z_WBEM_GETNAMES_FLAGS ||
        !pQualifierVal || pQualifierVal->vt != Z_VT_I4 || pQualifierVal->u.lVal != 1L ||
        !pNames) {
        ctx->bad_args++;
        if (pNames) *pNames = NULL;
        return Z_E_FAIL;
    }

    *pNames = NULL;

    /* Optional revocation hook triggered inside guest COM callback before result publish. */
    if (ctx->revoke_mode == Z_REVOKE_PROTECT_RO && ctx->revoke_page != NULL) {
        DWORD old_prot = 0u;
        if (VirtualProtect(ctx->revoke_page, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE) {
            ctx->revoke_fired++;
        }
    } else if (ctx->revoke_mode == Z_REVOKE_VIRTUAL_FREE && ctx->revoke_page != NULL) {
        if (VirtualFree(ctx->revoke_page, 0u, MEM_RELEASE) != FALSE) {
            ctx->revoke_page = NULL;
            ctx->revoke_fired++;
        }
    }

    if (self->spec.get_names_mode == Z_GETNAMES_EMPTY_SA) {
        void *psa = g_SafeArrayCreateVector(Z_VT_BSTR, 0L, 0u);
        if (!psa) return Z_E_OUTOFMEMORY;
        *pNames = psa;
        return Z_S_OK;
    }
    if (self->spec.get_names_mode == Z_GETNAMES_DATADELETED_EMPTY_SA) {
        void *psa = g_SafeArrayCreateVector(Z_VT_BSTR, 0L, 0u);
        if (!psa) return Z_E_OUTOFMEMORY;
        if (g_SafeArrayDestroyData(psa) != Z_S_OK) {
            g_SafeArrayDestroy(psa);
            return Z_E_FAIL;
        }
        *pNames = psa;
        return Z_S_OK;
    }

    return Z_WBEM_E_NOT_FOUND;
}

static HRESULT WINAPI class_clone(Z_WbemClass *self, Z_WbemClass **ppCopy) {
    Z_MockWbem *ctx = self->ctx;
    ctx->class_clone_calls++;
    if (!ppCopy) {
        ctx->bad_args++;
        return Z_E_FAIL;
    }
    *ppCopy = NULL;
    if (ctx->fail_mode == Z_FAIL_EVENT_CLONE) {
        return Z_E_FAIL;
    }
    if (ctx->class_count >= Z_MAX_CLASSES) {
        return Z_E_OUTOFMEMORY;
    }
    Z_WbemClass *c = &ctx->classes[ctx->class_count++];
    memset(c, 0, sizeof(*c));
    c->lpVtbl = &g_class_vtbl;
    c->ctx = ctx;
    c->refcount = 1u;
    c->is_clone = 1;
    c->spec = self->spec;
    *ppCopy = c;
    return Z_S_OK;
}

static const Z_IWbemClassObjectVtbl g_class_vtbl = {
    class_qi,
    class_addref,
    class_release,
    class_get_qual_set,
    class_get,
    trap_slot,
    trap_slot,
    class_get_names,
    trap_slot,
    trap_slot,
    trap_slot,
    trap_slot,
    class_clone,
    trap_slot,
    trap_slot,
    trap_slot
};

/* --- IEnumWbemClassObject --- */
static HRESULT WINAPI enum_qi(Z_WbemEnum *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (ppv) *ppv = NULL;
    self->ctx->unexpected_calls++;
    return Z_E_NOTIMPL;
}

static ULONG WINAPI enum_addref(Z_WbemEnum *self) {
    return ++self->refcount;
}

static ULONG WINAPI enum_release(Z_WbemEnum *self) {
    self->ctx->enum_release_calls++;
    if (self->refcount == 0u) {
        self->ctx->over_release++;
        return 0u;
    }
    return --self->refcount;
}

static HRESULT WINAPI enum_next(
    Z_WbemEnum *self,
    LONG lTimeout,
    ULONG uCount,
    Z_WbemClass **apObjects,
    ULONG *puReturned
) {
    Z_MockWbem *ctx = self->ctx;
    ctx->enum_next_calls++;

    if (lTimeout != -1L || uCount != 1u || !apObjects || !puReturned) {
        ctx->bad_args++;
        if (puReturned) *puReturned = 0u;
        return Z_E_FAIL;
    }

    *apObjects = NULL;
    *puReturned = 0u;

    if (self->enum_level == 1 && ctx->fail_mode == Z_FAIL_PROV_NEXT) {
        return Z_WBEM_E_FAILED;
    }
    if (self->enum_level == 1 && ctx->fail_mode == Z_FAIL_PROV_NEXT_BAD_COUNT) {
        *puReturned = 2u;
        return Z_S_OK;
    }
    if (self->enum_level == 2 && ctx->fail_mode == Z_FAIL_CAT_NEXT) {
        return Z_E_FAIL;
    }
    if (self->enum_level == 3 && ctx->fail_mode == Z_FAIL_EVENT_EMPTY) {
        return Z_S_FALSE;
    }

    if (self->next_idx >= self->item_count) {
        return Z_S_FALSE;
    }
    if (ctx->class_count >= Z_MAX_CLASSES) {
        return Z_E_OUTOFMEMORY;
    }

    Z_WbemClass *c = &ctx->classes[ctx->class_count++];
    memset(c, 0, sizeof(*c));
    c->lpVtbl = &g_class_vtbl;
    c->ctx = ctx;
    c->refcount = 1u;
    c->is_clone = 0;
    c->spec = self->items[self->next_idx++];

    *apObjects = c;
    *puReturned = 1u;
    return Z_S_OK;
}

static const Z_IEnumWbemClassObjectVtbl g_enum_vtbl = {
    enum_qi,
    enum_addref,
    enum_release,
    trap_slot,
    enum_next,
    trap_slot,
    trap_slot,
    trap_slot
};

/* --- IWbemServices --- */
static HRESULT WINAPI svc_qi(Z_WbemServices *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (ppv) *ppv = NULL;
    self->ctx->unexpected_calls++;
    return Z_E_NOTIMPL;
}

static ULONG WINAPI svc_addref(Z_WbemServices *self) {
    self->ctx->svc_addref++;
    return 2u;
}

static ULONG WINAPI svc_release(Z_WbemServices *self) {
    self->ctx->svc_release++;
    return 1u;
}

static HRESULT WINAPI svc_create_class_enum(
    Z_WbemServices *self,
    Z_BSTR strSuperclass,
    LONG lFlags,
    void *pCtx,
    Z_WbemEnum **ppEnum
) {
    Z_MockWbem *ctx = self->ctx;
    if (ppEnum) *ppEnum = NULL;

    if (!valid_bstr(strSuperclass) || lFlags != Z_WBEM_CREATE_FLAGS || pCtx != NULL || !ppEnum) {
        ctx->bad_args++;
        return Z_E_FAIL;
    }

    if (ctx->create_calls < Z_MAX_CREATE_LOG) {
        wcsncpy(ctx->create_log[ctx->create_calls], strSuperclass, 63u);
        ctx->create_log[ctx->create_calls][63u] = L'\0';
    }
    ctx->create_calls++;

    int level = 0;
    if (wcscmp(strSuperclass, L"EventTrace") == 0) {
        level = 1;
        if (ctx->fail_mode == Z_FAIL_CREATE_EVENTTRACE) return Z_E_FAIL;
    } else if (ctx->create_calls >= 2u) {
        /* Determine level from matching table item kind (or fallback). */
        level = 2;
    }

    const Z_EnumTable *found = NULL;
    for (ULONG i = 0u; i < ctx->table_count; i++) {
        if (wcscmp(ctx->tables[i].superclass, strSuperclass) == 0) {
            found = &ctx->tables[i];
            if (found->item_count > 0u) {
                level = found->items[0].kind;
            }
            break;
        }
    }

    if (level == 2 && ctx->fail_mode == Z_FAIL_CREATE_PROV) return Z_E_FAIL;
    if (level == 3 && ctx->fail_mode == Z_FAIL_CREATE_CAT) return Z_E_FAIL;

    if (ctx->enum_count >= Z_MAX_ENUMS) {
        return Z_E_OUTOFMEMORY;
    }

    Z_WbemEnum *en = &ctx->enums[ctx->enum_count++];
    memset(en, 0, sizeof(*en));
    en->lpVtbl = &g_enum_vtbl;
    en->ctx = ctx;
    en->refcount = 1u;
    en->next_idx = 0u;
    en->enum_level = level;
    if (found) {
        en->item_count = found->item_count;
        for (ULONG j = 0u; j < found->item_count; j++) {
            en->items[j] = found->items[j];
        }
    }

    *ppEnum = en;
    return Z_S_OK;
}

static const Z_IWbemServicesVtbl g_svc_vtbl = {
    svc_qi,
    svc_addref,
    svc_release,
    trap_slot,
    trap_slot,
    trap_slot,
    trap_slot,
    trap_slot,
    trap_slot,
    trap_slot,
    trap_slot,
    trap_slot,
    svc_create_class_enum,
    trap_slot,
    trap_slot,
    trap_slot
};

static void mock_init(Z_MockWbem *ctx) {
    memset(ctx, 0, sizeof(*ctx));
    ctx->svc.lpVtbl = &g_svc_vtbl;
    ctx->svc.ctx = ctx;
    g_active_trap_ctx = ctx;
}

static Z_EnumTable *mock_add_table(Z_MockWbem *ctx, const WCHAR *superclass) {
    Z_EnumTable *t = &ctx->tables[ctx->table_count++];
    memset(t, 0, sizeof(*t));
    t->superclass = superclass;
    return t;
}

static void table_add_provider(Z_EnumTable *t, const WCHAR *cls, const WCHAR *guid) {
    Z_ClassSpec *s = &t->items[t->item_count++];
    memset(s, 0, sizeof(*s));
    s->kind = Z_KIND_PROVIDER;
    s->class_name = cls;
    s->guid_str = guid;
}

static void table_add_category(
    Z_EnumTable *t,
    const WCHAR *cls,
    const WCHAR *guid,
    SHORT version,
    const WCHAR *display_name
) {
    Z_ClassSpec *s = &t->items[t->item_count++];
    memset(s, 0, sizeof(*s));
    s->kind = Z_KIND_CATEGORY;
    s->class_name = cls;
    s->guid_str = guid;
    s->has_version = 1;
    s->event_version = version;
    s->display_name = display_name;
}

static void table_add_event(
    Z_EnumTable *t,
    const WCHAR *cls,
    SHORT opcode,
    const WCHAR *opcode_name,
    int get_names_mode
) {
    Z_ClassSpec *s = &t->items[t->item_count++];
    memset(s, 0, sizeof(*s));
    s->kind = Z_KIND_EVENT;
    s->class_name = cls;
    s->has_event_type = 1;
    s->event_type = opcode;
    s->event_type_name = opcode_name;
    s->get_names_mode = get_names_mode;
}

static int mock_verify_clean(const Z_MockWbem *ctx) {
    if (ctx->svc_addref != 0u || ctx->svc_release != 0u) return 0;
    if (ctx->unexpected_calls != 0u || ctx->bad_args != 0u || ctx->over_release != 0u) return 0;
    for (ULONG i = 0u; i < ctx->enum_count; i++) {
        if (ctx->enums[i].refcount != 0u) return 0;
    }
    for (ULONG i = 0u; i < ctx->class_count; i++) {
        if (ctx->classes[i].refcount != 0u) return 0;
    }
    for (ULONG i = 0u; i < ctx->qual_count; i++) {
        if (ctx->quals[i].refcount != 0u) return 0;
    }
    return 1;
}

/* Build standard two-provider / two-category / single-event WBEM tree. */
static const GUID kProvAlphaGuid = {
    0x11111111u, 0x2222u, 0x3333u,
    { 0x44u, 0x44u, 0x55u, 0x55u, 0x55u, 0x55u, 0x55u, 0x55u }
};
static const GUID kProvBetaGuid = {
    0x22222222u, 0x3333u, 0x4444u,
    { 0x55u, 0x55u, 0x66u, 0x66u, 0x66u, 0x66u, 0x66u, 0x66u }
};
static const GUID kSoloProvGuid = {
    0x33333333u, 0x4444u, 0x5555u,
    { 0x66u, 0x66u, 0x77u, 0x77u, 0x77u, 0x77u, 0x77u, 0x77u }
};
static const GUID kTargetGuid = {
    0x57401122u, 0x3344u, 0x5566u,
    { 0x77u, 0x88u, 0x99u, 0xAAu, 0xBBu, 0xCCu, 0xDDu, 0xEEu }
};
static const GUID kHighGuid = {
    0x57409988u, 0x7766u, 0x5544u,
    { 0x33u, 0x22u, 0x11u, 0x00u, 0xFFu, 0xEEu, 0xDDu, 0xCCu }
};
static const GUID kMissingGuid = {
    0xDEADBEEFu, 0x5740u, 0x1234u,
    { 0x01u, 0x02u, 0x03u, 0x04u, 0x05u, 0x06u, 0x07u, 0x08u }
};

static void setup_multi_tree(Z_MockWbem *ctx, int get_names_mode) {
    mock_init(ctx);
    (void)kProvAlphaGuid;

    Z_EnumTable *et = mock_add_table(ctx, L"EventTrace");
    table_add_provider(et, L"ProvAlpha", L"{11111111-2222-3333-4444-555555555555}");
    table_add_provider(et, L"ProvBeta",  L"{22222222-3333-4444-5555-666666666666}");

    Z_EnumTable *pa = mock_add_table(ctx, L"ProvAlpha");
    table_add_category(pa, L"CatAlpha0", L"{AAAAAAAA-1111-2222-3333-444444444444}", 3, L"WrongGuid");
    table_add_category(pa, L"CatAlpha1", L"{57401122-3344-5566-7788-99AABBCCDDEE}", 1, L"WrongVer1");

    Z_EnumTable *pb = mock_add_table(ctx, L"ProvBeta");
    table_add_category(pb, L"CatBeta0", L"57401122-3344-5566-7788-99aabbccddee",   2, L"WrongVer2");
    table_add_category(pb, L"CatBeta1", L"{57401122-3344-5566-7788-99aabbccddee}", 3, L"BetaTask");

    Z_EnumTable *cb = mock_add_table(ctx, L"CatBeta1");
    table_add_event(cb, L"EvtBeta1", 42, L"OpFortyTwo", get_names_mode);
}

static void setup_solo_tree(
    Z_MockWbem *ctx,
    const WCHAR *cat_guid,
    SHORT version,
    const WCHAR *display_name,
    SHORT opcode,
    const WCHAR *opcode_name,
    int get_names_mode
) {
    mock_init(ctx);
    Z_EnumTable *et = mock_add_table(ctx, L"EventTrace");
    table_add_provider(et, L"SoloProv", L"{33333333-4444-5555-6666-777777777777}");

    Z_EnumTable *sp = mock_add_table(ctx, L"SoloProv");
    table_add_category(sp, L"SoloCat", cat_guid, version, display_name);

    Z_EnumTable *sc = mock_add_table(ctx, L"SoloCat");
    table_add_event(sc, L"SoloEvt", opcode, opcode_name, get_names_mode);
}

static int check_tei_metadata(
    void **list,
    ULONG count,
    ULONG size,
    const GUID *expected_prov,
    const GUID *expected_ev,
    UCHAR expected_ver,
    UCHAR expected_op,
    const WCHAR *expected_prov_name,
    const WCHAR *expected_task_name,
    const WCHAR *expected_op_name
) {
    if (count != 1u || list == NULL || (size & 7u) != 0u) return 0;

    const BYTE *block = (const BYTE *)(const void *)list;
    const BYTE *tei = (const BYTE *)list[0];
    if (tei != block + 8u) return 0;

    ULONG prov_bytes = expected_prov_name ? (ULONG)((wcslen(expected_prov_name) + 1u) * 2u) : 0u;
    ULONG task_bytes = expected_task_name ? (ULONG)((wcslen(expected_task_name) + 1u) * 2u) : 0u;
    ULONG op_bytes   = expected_op_name   ? (ULONG)((wcslen(expected_op_name) + 1u) * 2u)   : 0u;
    ULONG raw_tei    = Z_TEI_BASE_SIZE + prov_bytes + task_bytes + op_bytes;
    ULONG aligned    = (raw_tei + 7u) & ~7u;
    ULONG total      = 8u + aligned;
    if (size != total) return 0;

    if (memcmp(tei + 0x00u, expected_prov, sizeof(GUID)) != 0) return 0;
    if (memcmp(tei + 0x10u, expected_ev, sizeof(GUID)) != 0) return 0;
    if (rd_u16(tei + 0x20u) != 0u) return 0;
    if (tei[0x22u] != expected_ver) return 0;
    if (tei[0x23u] != 0u || tei[0x24u] != 0u) return 0;
    if (tei[0x25u] != expected_op) return 0;
    if (rd_u16(tei + 0x26u) != 0u || rd_u64(tei + 0x28u) != 0u) return 0;
    if (rd_u32(tei + 0x30u) != Z_DECODING_SOURCE_WBEM) return 0;

    ULONG cur = Z_TEI_BASE_SIZE;
    ULONG prov_off = rd_u32(tei + 0x34u);
    if (expected_prov_name) {
        if (prov_off != cur) return 0;
        if (memcmp(tei + prov_off, expected_prov_name, prov_bytes) != 0) return 0;
        cur += prov_bytes;
    } else if (prov_off != 0u) {
        return 0;
    }

    if (rd_u32(tei + 0x38u) != 0u || rd_u32(tei + 0x3Cu) != 0u || rd_u32(tei + 0x40u) != 0u) {
        return 0;
    }

    ULONG task_off = rd_u32(tei + 0x44u);
    if (expected_task_name) {
        if (task_off != cur) return 0;
        if (memcmp(tei + task_off, expected_task_name, task_bytes) != 0) return 0;
        cur += task_bytes;
    } else if (task_off != 0u) {
        return 0;
    }

    ULONG op_off = rd_u32(tei + 0x48u);
    if (expected_op_name) {
        if (op_off != cur) return 0;
        if (memcmp(tei + op_off, expected_op_name, op_bytes) != 0) return 0;
    } else if (op_off != 0u) {
        return 0;
    }

    if (rd_u32(tei + 0x4Cu) != 0u || rd_u32(tei + 0x50u) != 0u ||
        rd_u32(tei + 0x54u) != 0u || rd_u32(tei + 0x58u) != 0u ||
        rd_u32(tei + 0x5Cu) != 0u || rd_u32(tei + 0x60u) != 0u ||
        rd_u32(tei + 0x64u) != 0u || rd_u32(tei + 0x68u) != 0u ||
        rd_u32(tei + 0x6Cu) != 0u) {
        return 0;
    }

    return 1;
}

int main(void) {
    HMODULE oleaut = LoadLibraryW(L"oleaut32.dll");
    CHECK(oleaut != NULL);
    g_SysAllocString =
        (PFN_SysAllocString)(void *)GetProcAddress(oleaut, "SysAllocString");
    g_SysStringLen =
        (PFN_SysStringLen)(void *)GetProcAddress(oleaut, "SysStringLen");
    g_SysFreeString =
        (PFN_SysFreeString)(void *)GetProcAddress(oleaut, "SysFreeString");
    g_SafeArrayCreateVector =
        (PFN_SafeArrayCreateVector)(void *)GetProcAddress(oleaut, "SafeArrayCreateVector");
    g_SafeArrayDestroyData =
        (PFN_SafeArrayDestroyData)(void *)GetProcAddress(oleaut, "SafeArrayDestroyData");
    g_SafeArrayDestroy =
        (PFN_SafeArrayDestroy)(void *)GetProcAddress(oleaut, "SafeArrayDestroy");
    CHECK(g_SysAllocString && g_SysStringLen && g_SysFreeString &&
          g_SafeArrayCreateVector && g_SafeArrayDestroyData && g_SafeArrayDestroy);

    HMODULE tdh = LoadLibraryW(L"tdh.dll");
    CHECK(tdh != NULL);
    PFN_TdhpFindMatchClassFromWBEM pFind =
        (PFN_TdhpFindMatchClassFromWBEM)(void *)GetProcAddress(tdh, "TdhpFindMatchClassFromWBEM");
    PFN_TdhpGetBestTraceEventInfoWBEM pBest =
        (PFN_TdhpGetBestTraceEventInfoWBEM)(void *)GetProcAddress(tdh, "TdhpGetBestTraceEventInfoWBEM");
    CHECK(pFind != NULL && pBest != NULL && (void *)pFind != (void *)pBest);

    static Z_MockWbem mock;
    static BYTE mof[Z_MOF_FULL_SIZE];
    HANDLE proc_heap = GetProcessHeap();
    CHECK(proc_heap != NULL);

    /* 1. Parameter validation: NULL count or NULL size -> ERROR_INVALID_PARAMETER (87),
     *    before touching *count or calling svc. */
    {
        setup_multi_tree(&mock, Z_GETNAMES_EMPTY_SA);
        ULONG count = 0x57401111u;
        void **list = (void **)(uintptr_t)0x57402222u;
        ULONG size  = 0x57403333u;

        CHECK(pFind(&mock.svc, 8u, &kTargetGuid, 3u, NULL, &list, &size) == Z_ERR_INVALID_PARAM);
        CHECK(list == (void **)(uintptr_t)0x57402222u && size == 0x57403333u);
        CHECK(mock.create_calls == 0u && mock_verify_clean(&mock));

        CHECK(pFind(&mock.svc, 8u, &kTargetGuid, 3u, &count, &list, NULL) == Z_ERR_INVALID_PARAM);
        CHECK(count == 0x57401111u && list == (void **)(uintptr_t)0x57402222u);
        CHECK(mock.create_calls == 0u && mock_verify_clean(&mock));

        CHECK(pFind(&mock.svc, 8u, &kTargetGuid, 3u, NULL, &list, NULL) == Z_ERR_INVALID_PARAM);
        CHECK(mock.create_calls == 0u && mock_verify_clean(&mock));
    }

    /* 2. Multi-provider / multi-category traversal with empty SAFEARRAY from GetNames,
     *    full metadata readback, 8-byte alignment check, TdhpGetBestTraceEventInfoWBEM
     *    consumer verification, and HeapFree. */
    {
        setup_multi_tree(&mock, Z_GETNAMES_EMPTY_SA);
        ULONG count = 0xDEADBEEFu;
        void **list = (void **)(uintptr_t)0x12345678u;
        ULONG size  = 0xCAFEBABEu;

        ULONG rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, &count, &list, &size);
        CHECK(rc == Z_ERR_SUCCESS);
        CHECK(mock_verify_clean(&mock));

        /* Traversed EventTrace -> ProvAlpha (skipped) -> ProvBeta -> CatBeta1. */
        CHECK(mock.create_calls == 4u);
        CHECK(wcscmp(mock.create_log[0], L"EventTrace") == 0);
        CHECK(wcscmp(mock.create_log[1], L"ProvAlpha") == 0);
        CHECK(wcscmp(mock.create_log[2], L"ProvBeta") == 0);
        CHECK(wcscmp(mock.create_log[3], L"CatBeta1") == 0);
        CHECK(mock.class_clone_calls == 1u);
        CHECK(mock.class_getnames_calls == 1u);
        CHECK(mock.enum_count == 4u && mock.enum_release_calls == 4u);

        CHECK(check_tei_metadata(
            list, count, size,
            &kProvBetaGuid, &kTargetGuid,
            3u, 42u,
            L"ProvBeta", L"BetaTask", L"OpFortyTwo"));

        /* Verify TdhpGetBestTraceEventInfoWBEM consumes the exact heap array output. */
        memset(mof, 0, sizeof(mof));
        set_mof_slot(mof, 3u, list, count, size);
        CHECK(pBest(mof, 42u, 3u) == 0L);
        CHECK(pBest(mof, 41u, 3u) == -1L);
        CHECK(pBest(mof, 42u, 2u) == -1L);
        CHECK(pBest(mof, 42u, 0u) == -1L);

        SIZE_T hs = HeapSize(proc_heap, 0u, list);
        CHECK(hs != (SIZE_T)-1 && hs >= (SIZE_T)size);
        CHECK(HeapFree(proc_heap, 0u, list) != FALSE);
    }

    /* 3. Single-provider exact 3 CreateClassEnum calls (EventTrace, SoloProv, SoloCat),
     *    unbraced category GUID, high-bit version (200) & EventType (197), optional
     *    DisplayName & EventTypeName absent, GetNames returning WBEM_E_NOT_FOUND,
     *    ptrSize = 4, consumed via TdhpGetBestTraceEventInfoWBEM. */
    {
        setup_solo_tree(
            &mock,
            L"57409988-7766-5544-3322-1100ffeeddcc",
            200,
            NULL,
            197,
            NULL,
            Z_GETNAMES_NOT_FOUND);
        ULONG count = 77u;
        void **list = NULL;
        ULONG size  = 0u;

        ULONG rc = pFind(&mock.svc, 4u, &kHighGuid, 200u, &count, &list, &size);
        CHECK(rc == Z_ERR_SUCCESS);
        CHECK(mock_verify_clean(&mock));

        CHECK(mock.create_calls == 3u);
        CHECK(wcscmp(mock.create_log[0], L"EventTrace") == 0);
        CHECK(wcscmp(mock.create_log[1], L"SoloProv") == 0);
        CHECK(wcscmp(mock.create_log[2], L"SoloCat") == 0);
        CHECK(mock.class_clone_calls == 1u);
        CHECK(mock.class_getnames_calls == 1u);
        CHECK(mock.enum_count == 3u && mock.enum_release_calls == 3u);

        CHECK(check_tei_metadata(
            list, count, size,
            &kSoloProvGuid, &kHighGuid,
            200u, 197u,
            L"SoloProv", NULL, NULL));

        memset(mof, 0, sizeof(mof));
        set_mof_slot(mof, 200u, list, count, size);
        CHECK(pBest(mof, 197u, 200u) == 0L);
        CHECK(pBest(mof, 196u, 200u) == -1L);
        CHECK(pBest(mof, 197u, 199u) == -1L);

        CHECK(HeapFree(proc_heap, 0u, list) != FALSE);
    }

    /* 4. Zero version (0) and zero EventType (0) with DisplayName present & EventTypeName absent. */
    {
        setup_solo_tree(
            &mock,
            L"{57409988-7766-5544-3322-1100FFEEDDCC}",
            0,
            L"ZeroTask",
            0,
            NULL,
            Z_GETNAMES_EMPTY_SA);
        ULONG count = 99u;
        void **list = NULL;
        ULONG size  = 0u;

        ULONG rc = pFind(&mock.svc, 8u, &kHighGuid, 0u, &count, &list, &size);
        CHECK(rc == Z_ERR_SUCCESS);
        CHECK(mock_verify_clean(&mock));
        CHECK(mock.create_calls == 3u);

        CHECK(check_tei_metadata(
            list, count, size,
            &kSoloProvGuid, &kHighGuid,
            0u, 0u,
            L"SoloProv", L"ZeroTask", NULL));

        memset(mof, 0, sizeof(mof));
        set_mof_slot(mof, 0u, list, count, size);
        CHECK(pBest(mof, 0u, 0u) == 0L);
        CHECK(pBest(mof, 1u, 0u) == -1L);

        CHECK(HeapFree(proc_heap, 0u, list) != FALSE);
    }

    /* 5. Miss error codes: 0xC007FF00 (no GUID match) and 0xC007FF01 (GUID matched, wrong version),
     *    verifying *count = 0 on entry and full COM cleanup. */
    {
        /* 5a. Empty EventTrace enumeration -> 0xC007FF00. */
        mock_init(&mock);
        mock_add_table(&mock, L"EventTrace");
        ULONG count = 0x5740AAAAu;
        void **list = (void **)(uintptr_t)0x5740BBBBu;
        ULONG size  = 0x5740CCCCu;

        CHECK(pFind(&mock.svc, 8u, &kTargetGuid, 3u, &count, &list, &size) == Z_ERR_MISS_NO_GUID);
        CHECK(count == 0u);
        CHECK(list == (void **)(uintptr_t)0x5740BBBBu && size == 0x5740CCCCu);
        CHECK(mock.create_calls == 1u && mock_verify_clean(&mock));

        mock_init(&mock);
        mock_add_table(&mock, L"EventTrace");
        count = 123;
        CHECK(pFind(&mock.svc, 0u, &kTargetGuid, 3u, &count, NULL, &size) == Z_ERR_MISS_NO_GUID);
        CHECK(count == 0u && size == 0x5740CCCCu);
        CHECK(mock.create_calls == 1u && mock_verify_clean(&mock));

        /* 5b. Populated providers/categories, none match kMissingGuid -> 0xC007FF00. */
        setup_multi_tree(&mock, Z_GETNAMES_EMPTY_SA);
        count = 0x5740DDDDu;
        list = (void **)(uintptr_t)0x5740EEEEu;
        size = 0x5740FFFFu;
        CHECK(pFind(&mock.svc, 8u, &kMissingGuid, 3u, &count, &list, &size) == Z_ERR_MISS_NO_GUID);
        CHECK(count == 0u);
        CHECK(list == (void **)(uintptr_t)0x5740EEEEu && size == 0x5740FFFFu);
        CHECK(mock.create_calls == 3u && mock_verify_clean(&mock));

        /* 5c. GUID matched on ProvAlpha/ProvBeta, but requested version 9 not found -> 0xC007FF01. */
        setup_multi_tree(&mock, Z_GETNAMES_EMPTY_SA);
        count = 0x13579BDFu;
        list = (void **)(uintptr_t)0x2468ACE0u;
        size = 0x11223344u;
        CHECK(pFind(&mock.svc, 8u, &kTargetGuid, 9u, &count, &list, &size) == Z_ERR_MISS_WRONG_VER);
        CHECK(count == 0u);
        CHECK(list == (void **)(uintptr_t)0x2468ACE0u && size == 0x11223344u);
        CHECK(mock.create_calls == 3u && mock_verify_clean(&mock));

        /* 5d. GUID match on first provider stays sticky across non-matching second provider -> 0xC007FF01. */
        mock_init(&mock);
        Z_EnumTable *et = mock_add_table(&mock, L"EventTrace");
        table_add_provider(et, L"P1", L"{11111111-2222-3333-4444-555555555555}");
        table_add_provider(et, L"P2", L"{22222222-3333-4444-5555-666666666666}");
        Z_EnumTable *p1 = mock_add_table(&mock, L"P1");
        table_add_category(p1, L"C1", L"{57401122-3344-5566-7788-99AABBCCDDEE}", 1, L"T1");
        Z_EnumTable *p2 = mock_add_table(&mock, L"P2");
        table_add_category(p2, L"C2", L"{AAAAAAAA-1111-2222-3333-444444444444}", 2, L"T2");
        count = 42u;
        CHECK(pFind(&mock.svc, 8u, &kTargetGuid, 2u, &count, &list, &size) == Z_ERR_MISS_WRONG_VER);
        CHECK(count == 0u && mock_verify_clean(&mock));
    }

    /* 6. COM failure matrix -> ERROR_NOT_FOUND (1168), *count == 0, balanced COM cleanup. */
    {
        const int fail_modes[] = {
            Z_FAIL_CREATE_EVENTTRACE,
            Z_FAIL_PROV_NEXT,
            Z_FAIL_PROV_NEXT_BAD_COUNT,
            Z_FAIL_PROV_GETQUAL,
            Z_FAIL_PROV_GUID,
            Z_FAIL_PROV_GETCLASS,
            Z_FAIL_CREATE_PROV,
            Z_FAIL_CAT_NEXT,
            Z_FAIL_CAT_GUID,
            Z_FAIL_CREATE_CAT,
            Z_FAIL_EVENT_EMPTY,
            Z_FAIL_EVENT_TYPE,
            Z_FAIL_EVENT_CLONE
        };
        for (size_t i = 0u; i < sizeof(fail_modes) / sizeof(fail_modes[0]); i++) {
            setup_solo_tree(
                &mock,
                L"{57401122-3344-5566-7788-99AABBCCDDEE}",
                3,
                L"SoloTask",
                7,
                L"SoloOp",
                Z_GETNAMES_EMPTY_SA);
            mock.fail_mode = fail_modes[i];
            ULONG count = 0x57400000u + (ULONG)i;
            void **list = (void **)(uintptr_t)0x57409999u;
            ULONG size  = 0x57408888u;

            ULONG rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, &count, &list, &size);
            CHECK(rc == Z_ERR_NOT_FOUND);
            CHECK(count == 0u);
            CHECK(list == (void **)(uintptr_t)0x57409999u && size == 0x57408888u);
            CHECK(mock_verify_clean(&mock));
        }
    }

    /* 7. Revoked output pages via guest COM callback (VirtualProtect PAGE_READONLY and
     *    VirtualFree MEM_RELEASE during GetNames), plus NULL list guard. */
    {
        /* 7a. Output page made PAGE_READONLY inside GetNames callback before publish. */
        BYTE *out_page = (BYTE *)VirtualAlloc(
            NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(out_page != NULL);

        ULONG  *out_count = (ULONG *)(void *)(out_page + 0x00u);
        void ***out_list  = (void ***)(void *)(out_page + 0x10u);
        ULONG  *out_size  = (ULONG *)(void *)(out_page + 0x20u);

        *out_count = 0x55555555u;
        *out_list  = (void **)(uintptr_t)0x5740DEADu;
        *out_size  = 0x66666666u;

        setup_solo_tree(
            &mock,
            L"{57401122-3344-5566-7788-99AABBCCDDEE}",
            3,
            L"RevokeTask",
            11,
            L"RevokeOp",
            Z_GETNAMES_NOT_FOUND);
        mock.revoke_mode = Z_REVOKE_PROTECT_RO;
        mock.revoke_page = out_page;

        ULONG rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, out_count, out_list, out_size);
        CHECK(mock.revoke_fired == 1u);
        CHECK(rc != Z_ERR_SUCCESS);
        CHECK(*out_count == 0u);
        CHECK(*out_list == (void **)(uintptr_t)0x5740DEADu);
        CHECK(*out_size == 0x66666666u);
        CHECK(mock_verify_clean(&mock));

        DWORD old_prot = 0u;
        CHECK(VirtualProtect(out_page, Z_PAGE_STRIDE, PAGE_READWRITE, &old_prot) != FALSE);

        /* 7b. Output page unmapped via VirtualFree inside GetNames callback before publish. */
        *out_count = 0x77777777u;
        *out_list  = (void **)(uintptr_t)0x5740BEEFu;
        *out_size  = 0x88888888u;

        setup_solo_tree(
            &mock,
            L"{57401122-3344-5566-7788-99AABBCCDDEE}",
            3,
            L"FreeTask",
            12,
            L"FreeOp",
            Z_GETNAMES_EMPTY_SA);
        mock.revoke_mode = Z_REVOKE_VIRTUAL_FREE;
        mock.revoke_page = out_page;

        rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, out_count, out_list, out_size);
        CHECK(mock.revoke_fired == 1u);
        CHECK(rc != Z_ERR_SUCCESS);
        CHECK(mock_verify_clean(&mock));

        /* 7c. Pre-revoked PAGE_READONLY output page at entry fails cleanly without crashing. */
        BYTE *ro_page = (BYTE *)VirtualAlloc(
            NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_page != NULL);
        ULONG  *ro_count = (ULONG *)(void *)(ro_page + 0x00u);
        void ***ro_list  = (void ***)(void *)(ro_page + 0x10u);
        ULONG  *ro_size  = (ULONG *)(void *)(ro_page + 0x20u);
        *ro_count = 0x12340001u;
        *ro_list  = (void **)(uintptr_t)0x12340002u;
        *ro_size  = 0x12340003u;
        CHECK(VirtualProtect(ro_page, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);

        setup_solo_tree(
            &mock,
            L"{57401122-3344-5566-7788-99AABBCCDDEE}",
            3,
            L"RoTask",
            13,
            L"RoOp",
            Z_GETNAMES_NOT_FOUND);
        rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, ro_count, ro_list, ro_size);
        CHECK(rc != Z_ERR_SUCCESS);
        CHECK(*ro_count == 0x12340001u);
        CHECK(*ro_list == (void **)(uintptr_t)0x12340002u);
        CHECK(*ro_size == 0x12340003u);
        CHECK(mock_verify_clean(&mock));
        CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE) != FALSE);

        /* 7d. NULL list pointer when a match exists fails cleanly with balanced COM cleanup. */
        setup_solo_tree(
            &mock,
            L"{57401122-3344-5566-7788-99AABBCCDDEE}",
            3,
            L"NullListTask",
            14,
            L"NullListOp",
            Z_GETNAMES_NOT_FOUND);
        ULONG count = 123u;
        ULONG size  = 456u;
        rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, &count, NULL, &size);
        CHECK(rc != Z_ERR_SUCCESS);
        CHECK(mock_verify_clean(&mock));
    }

    /* 8. Regressions: optional DisplayName/EventTypeName VT_NULL, FADF_DATADELETED empty
     *    SAFEARRAY from GetNames, and overflowing/mismatched EventVersion categories. */
    {
        /* 8a. DisplayName=VT_NULL, EventTypeName=VT_NULL, and FADF_DATADELETED empty SAFEARRAY. */
        setup_solo_tree(
            &mock,
            L"{57401122-3344-5566-7788-99AABBCCDDEE}",
            3,
            NULL,
            21,
            NULL,
            Z_GETNAMES_DATADELETED_EMPTY_SA);
        mock.tables[1].items[0].display_vt_null = 1;
        mock.tables[2].items[0].event_type_name_vt_null = 1;

        ULONG count = 99u;
        void **list = NULL;
        ULONG size  = 0u;
        ULONG rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, &count, &list, &size);
        CHECK(rc == Z_ERR_SUCCESS);
        CHECK(mock_verify_clean(&mock));
        CHECK(check_tei_metadata(
            list, count, size,
            &kSoloProvGuid, &kTargetGuid,
            3u, 21u,
            L"SoloProv", NULL, NULL));
        CHECK(HeapFree(proc_heap, 0u, list) != FALSE);

        /* 8b. Overflowing VT_I4(70000) EventVersion on first category is skipped, matching
         *     the second category on the same provider. */
        mock_init(&mock);
        Z_EnumTable *et = mock_add_table(&mock, L"EventTrace");
        table_add_provider(et, L"SoloProv", L"{33333333-4444-5555-6666-777777777777}");
        Z_EnumTable *sp = mock_add_table(&mock, L"SoloProv");
        table_add_category(sp, L"BadVerCat", L"{57401122-3344-5566-7788-99AABBCCDDEE}", 0, L"Skip");
        sp->items[0].version_i4_overflow = 1;
        table_add_category(sp, L"GoodVerCat", L"{57401122-3344-5566-7788-99AABBCCDDEE}", 3, L"GoodTask");
        Z_EnumTable *gc = mock_add_table(&mock, L"GoodVerCat");
        table_add_event(gc, L"GoodEvt", 33, L"GoodOp", Z_GETNAMES_EMPTY_SA);
        /* Both qualifiers undergo VT_I2 conversion. Opcode uses the low byte. */
        sp->items[1].numeric_text = L" 003 ";
        gc->items[0].numeric_text = L"289";

        count = 55u;
        list = NULL;
        size = 0u;
        rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, &count, &list, &size);
        CHECK(rc == Z_ERR_SUCCESS);
        CHECK(mock_verify_clean(&mock));
        CHECK(check_tei_metadata(
            list, count, size,
            &kSoloProvGuid, &kTargetGuid,
            3u, 33u,
            L"SoloProv", L"GoodTask", L"GoodOp"));
        CHECK(HeapFree(proc_heap, 0u, list) != FALSE);

        /* 8c. Only an overflowing VT_I4(70000) EventVersion category matches GUID ->
         *     0xC007FF01 (version miss), not 1168 (ERROR_NOT_FOUND). */
        mock_init(&mock);
        et = mock_add_table(&mock, L"EventTrace");
        table_add_provider(et, L"SoloProv", L"{33333333-4444-5555-6666-777777777777}");
        sp = mock_add_table(&mock, L"SoloProv");
        table_add_category(sp, L"BadVerCat", L"{57401122-3344-5566-7788-99AABBCCDDEE}", 0, L"Skip");
        sp->items[0].version_i4_overflow = 1;

        count = 66u;
        list = (void **)(uintptr_t)0x57407777u;
        size = 0x57406666u;
        rc = pFind(&mock.svc, 8u, &kTargetGuid, 3u, &count, &list, &size);
        CHECK(rc == Z_ERR_MISS_WRONG_VER);
        CHECK(count == 0u);
        CHECK(list == (void **)(uintptr_t)0x57407777u && size == 0x57406666u);
        CHECK(mock_verify_clean(&mock));
    }

    CHECK(FreeLibrary(tdh) != FALSE);
    CHECK(FreeLibrary(oleaut) != FALSE);
    puts("PASS zero_find574");
    return 0;
}
