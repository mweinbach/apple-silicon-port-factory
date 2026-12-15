// Win64 guest test for msxml3.dll ordinal #11 (SetDocumentRowset ->
// Document::SetExternalRowset / ExternalRowset::ExternalRowset / shutdown).
//
// Retail evidence (msxml3.dll x64 SP1GDR):
//   ord #11 RVA 0x6e120 -> Document::SetExternalRowset RVA 0x84250..0x84323
//   ExternalRowset::ExternalRowset RVA 0x9b0d0, ExternalRowset::shutdown RVA 0x9b540
//   DBBINDING[2] Win64 layout (pshpack8, sizeof == 0x58):
//     [0].obValue (+0x08) = 4, [0].obStatus (+0x18) = 0,
//     [1].obValue (+0x60) = 16, [1].obStatus (+0x70) = 8.
#include "check.h"
#include <stddef.h>

#define G_VARIANT_TRUE            ((short)-1)
#define G_VARIANT_FALSE           ((short)0)

#define G_DBACCESSOR_ROWDATA      2u
#define G_DBPART_VALUE            1u
#define G_DBPART_STATUS           4u
#define G_DBMEMOWNER_CLIENTOWNED  0u
#define G_DBTYPE_UI4              19u
#define G_DBTYPE_BYTES            128u
#define G_DBBINDSTATUS_OK         0u

#define G_DB_E_BADACCESSORHANDLE  ((HRESULT)0x80040E00L)
#define G_DB_E_BADBINDINFO        ((HRESULT)0x80040E08L)
#define G_DB_E_ERRORSOCCURRED     ((HRESULT)0x80040E21L)

static const GUID kIID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kIID_IClassFactory =
    {0x00000001, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID kCLSID_DOMDocument30 =
    {0xf5078f32, 0xc551, 0x11d3, {0x89, 0xb9, 0x00, 0x00, 0xf8, 0x1f, 0xe2, 0x21}};
static const GUID kIID_IXMLDOMDocument =
    {0x2933bf81, 0x7b36, 0x11d2, {0xb2, 0x0e, 0x00, 0xc0, 0x4f, 0x98, 0x3e, 0x60}};

static const GUID kIID_IRowset =
    {0x0c733a7c, 0x2a1c, 0x11ce, {0xad, 0xe5, 0x00, 0xaa, 0x00, 0x44, 0x77, 0x3d}};
static const GUID kIID_IRowsetChange =
    {0x0c733a05, 0x2a1c, 0x11ce, {0xad, 0xe5, 0x00, 0xaa, 0x00, 0x44, 0x77, 0x3d}};
static const GUID kIID_IRowsetIndex =
    {0x0c733a82, 0x2a1c, 0x11ce, {0xad, 0xe5, 0x00, 0xaa, 0x00, 0x44, 0x77, 0x3d}};
static const GUID kIID_IAccessor =
    {0x0c733a8c, 0x2a1c, 0x11ce, {0xad, 0xe5, 0x00, 0xaa, 0x00, 0x44, 0x77, 0x3d}};

/* Independent Win64 OLE DB types and DBBINDING layout (oledb.h pshpack8). */
typedef ULONGLONG DBORDINAL64;
typedef ULONGLONG DBBYTEOFFSET64;
typedef ULONGLONG DBLENGTH64;
typedef ULONGLONG DBCOUNTITEM64;
typedef LONGLONG  DBROWOFFSET64;
typedef LONGLONG  DBROWCOUNT64;
typedef ULONG_PTR HACCESSOR64;
typedef ULONG_PTR HROW64;
typedef ULONG_PTR HCHAPTER64;
typedef DWORD     DBPART64;
typedef DWORD     DBMEMOWNER64;
typedef DWORD     DBPARAMIO64;
typedef WORD      DBTYPE64;
typedef DWORD     DBACCESSORFLAGS64;
typedef DWORD     DBBINDSTATUS64;
typedef ULONG     DBREFCOUNT64;
typedef DWORD     DBROWSTATUS64;
typedef DWORD     DBROWOPTIONS64;
typedef DWORD     DBSEEK64;
typedef DWORD     DBRANGE64;

typedef struct tagDBBINDING64 {
    DBORDINAL64    iOrdinal;
    DBBYTEOFFSET64 obValue;
    DBBYTEOFFSET64 obLength;
    DBBYTEOFFSET64 obStatus;
    void          *pTypeInfo;
    void          *pObject;
    void          *pBindExt;
    DBPART64       dwPart;
    DBMEMOWNER64   dwMemOwner;
    DBPARAMIO64    eParamIO;
    DBLENGTH64     cbMaxLen;
    DWORD          dwFlags;
    DBTYPE64       wType;
    BYTE           bPrecision;
    BYTE           bScale;
} DBBINDING64;

_Static_assert(sizeof(DBBINDING64) == 0x58, "Win64 DBBINDING must be 88 (0x58) bytes");
_Static_assert(sizeof(DBBINDING64[2]) == 0xb0, "DBBINDING[2] must be 176 (0xb0) bytes");
_Static_assert(offsetof(DBBINDING64, iOrdinal)   == 0x00, "iOrdinal offset");
_Static_assert(offsetof(DBBINDING64, obValue)    == 0x08, "obValue offset");
_Static_assert(offsetof(DBBINDING64, obLength)   == 0x10, "obLength offset");
_Static_assert(offsetof(DBBINDING64, obStatus)   == 0x18, "obStatus offset");
_Static_assert(offsetof(DBBINDING64, pTypeInfo)  == 0x20, "pTypeInfo offset");
_Static_assert(offsetof(DBBINDING64, pObject)    == 0x28, "pObject offset");
_Static_assert(offsetof(DBBINDING64, pBindExt)   == 0x30, "pBindExt offset");
_Static_assert(offsetof(DBBINDING64, dwPart)     == 0x38, "dwPart offset");
_Static_assert(offsetof(DBBINDING64, dwMemOwner) == 0x3c, "dwMemOwner offset");
_Static_assert(offsetof(DBBINDING64, eParamIO)   == 0x40, "eParamIO offset");
_Static_assert(offsetof(DBBINDING64, cbMaxLen)   == 0x48, "cbMaxLen offset");
_Static_assert(offsetof(DBBINDING64, dwFlags)    == 0x50, "dwFlags offset");
_Static_assert(offsetof(DBBINDING64, wType)      == 0x54, "wType offset");
_Static_assert(offsetof(DBBINDING64, bPrecision) == 0x56, "bPrecision offset");
_Static_assert(offsetof(DBBINDING64, bScale)     == 0x57, "bScale offset");
_Static_assert(sizeof(DBBINDING64) + offsetof(DBBINDING64, obValue)  == 0x60, "b[1].obValue");
_Static_assert(sizeof(DBBINDING64) + offsetof(DBBINDING64, obStatus) == 0x70, "b[1].obStatus");

/* COM interface declarations (MSXML3 + OLE DB). */
typedef struct IUnknown64 IUnknown64;
typedef struct IUnknownVtbl64 {
    HRESULT (WINAPI *QueryInterface)(IUnknown64 *This, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(IUnknown64 *This);
    ULONG   (WINAPI *Release)(IUnknown64 *This);
} IUnknownVtbl64;
struct IUnknown64 {
    const IUnknownVtbl64 *lpVtbl;
};

typedef struct IClassFactory64 IClassFactory64;
typedef struct IClassFactoryVtbl64 {
    HRESULT (WINAPI *QueryInterface)(IClassFactory64 *This, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(IClassFactory64 *This);
    ULONG   (WINAPI *Release)(IClassFactory64 *This);
    HRESULT (WINAPI *CreateInstance)(IClassFactory64 *This, void *outer, const GUID *riid, void **ppv);
    HRESULT (WINAPI *LockServer)(IClassFactory64 *This, BOOL lock);
} IClassFactoryVtbl64;
struct IClassFactory64 {
    const IClassFactoryVtbl64 *lpVtbl;
};

typedef struct IXMLDOMDocument64 IXMLDOMDocument64;
typedef struct IXMLDOMDocumentVtbl64 {
    HRESULT (WINAPI *QueryInterface)(IXMLDOMDocument64 *This, const GUID *riid, void **ppv); /* 0 */
    ULONG   (WINAPI *AddRef)(IXMLDOMDocument64 *This);                                       /* 1 */
    ULONG   (WINAPI *Release)(IXMLDOMDocument64 *This);                                      /* 2 */
    void *pad_3_12[10];                                                                      /* 3..12 */
    HRESULT (WINAPI *get_firstChild)(IXMLDOMDocument64 *This, void **ppOut);                 /* 13 */
    void *pad_14_20[7];                                                                      /* 14..20 */
    HRESULT (WINAPI *appendChild)(IXMLDOMDocument64 *This, void *newNode, void **ppOut);     /* 21 */
    HRESULT (WINAPI *hasChildNodes)(IXMLDOMDocument64 *This, short *pBool);                  /* 22 */
    void *pad_23_44[22];                                                                     /* 23..44 */
    HRESULT (WINAPI *get_documentElement)(IXMLDOMDocument64 *This, void **ppElem);           /* 45 */
    void *pad_46;                                                                            /* 46 */
    HRESULT (WINAPI *createElement)(IXMLDOMDocument64 *This, const WCHAR *tag, void **ppEl); /* 47 */
    void *pad_48_64[17];                                                                     /* 48..64 */
    HRESULT (WINAPI *loadXML)(IXMLDOMDocument64 *This, const WCHAR *bstrXml, short *pOk);    /* 65 */
} IXMLDOMDocumentVtbl64;
struct IXMLDOMDocument64 {
    const IXMLDOMDocumentVtbl64 *lpVtbl;
};

typedef struct IXMLDOMNode64 IXMLDOMNode64;
typedef struct IXMLDOMNodeVtbl64 {
    HRESULT (WINAPI *QueryInterface)(IXMLDOMNode64 *This, const GUID *riid, void **ppv); /* 0 */
    ULONG   (WINAPI *AddRef)(IXMLDOMNode64 *This);                                       /* 1 */
    ULONG   (WINAPI *Release)(IXMLDOMNode64 *This);                                      /* 2 */
    void *pad_3_6[4];                                                                    /* 3..6 */
    HRESULT (WINAPI *get_nodeName)(IXMLDOMNode64 *This, WCHAR **ppName);                 /* 7 */
} IXMLDOMNodeVtbl64;
struct IXMLDOMNode64 {
    const IXMLDOMNodeVtbl64 *lpVtbl;
};

_Static_assert(offsetof(IXMLDOMNodeVtbl64, get_nodeName)             == 7u * sizeof(void *),  "slot 7");
_Static_assert(offsetof(IXMLDOMDocumentVtbl64, get_firstChild)      == 13u * sizeof(void *), "slot 13");
_Static_assert(offsetof(IXMLDOMDocumentVtbl64, appendChild)         == 21u * sizeof(void *), "slot 21");
_Static_assert(offsetof(IXMLDOMDocumentVtbl64, hasChildNodes)       == 22u * sizeof(void *), "slot 22");
_Static_assert(offsetof(IXMLDOMDocumentVtbl64, get_documentElement) == 45u * sizeof(void *), "slot 45");
_Static_assert(offsetof(IXMLDOMDocumentVtbl64, createElement)       == 47u * sizeof(void *), "slot 47");
_Static_assert(offsetof(IXMLDOMDocumentVtbl64, loadXML)             == 65u * sizeof(void *), "slot 65");

typedef struct IRowset64 IRowset64;
typedef struct IRowsetVtbl64 {
    HRESULT (WINAPI *QueryInterface)(IRowset64 *This, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(IRowset64 *This);
    ULONG   (WINAPI *Release)(IRowset64 *This);
    HRESULT (WINAPI *AddRefRows)(IRowset64 *This, DBCOUNTITEM64 cRows, const HROW64 *rghRows,
                                 DBREFCOUNT64 *rgRefCounts, DBROWSTATUS64 *rgRowStatus);
    HRESULT (WINAPI *GetData)(IRowset64 *This, HROW64 hRow, HACCESSOR64 hAccessor, void *pData);
    HRESULT (WINAPI *GetNextRows)(IRowset64 *This, HCHAPTER64 hReserved, DBROWOFFSET64 lRowsOffset,
                                  DBROWCOUNT64 cRows, DBCOUNTITEM64 *pcRowsObtained, HROW64 **prghRows);
    HRESULT (WINAPI *ReleaseRows)(IRowset64 *This, DBCOUNTITEM64 cRows, const HROW64 *rghRows,
                                  DBROWOPTIONS64 *rgRowOptions, DBREFCOUNT64 *rgRefCounts,
                                  DBROWSTATUS64 *rgRowStatus);
    HRESULT (WINAPI *RestartPosition)(IRowset64 *This, HCHAPTER64 hReserved);
} IRowsetVtbl64;
struct IRowset64 {
    const IRowsetVtbl64 *lpVtbl;
};

typedef struct IRowsetChange64 IRowsetChange64;
typedef struct IRowsetChangeVtbl64 {
    HRESULT (WINAPI *QueryInterface)(IRowsetChange64 *This, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(IRowsetChange64 *This);
    ULONG   (WINAPI *Release)(IRowsetChange64 *This);
    HRESULT (WINAPI *DeleteRows)(IRowsetChange64 *This, HCHAPTER64 hReserved, DBCOUNTITEM64 cRows,
                                 const HROW64 *rghRows, DBROWSTATUS64 *rgRowStatus);
    HRESULT (WINAPI *SetData)(IRowsetChange64 *This, HROW64 hRow, HACCESSOR64 hAccessor, void *pData);
    HRESULT (WINAPI *InsertRow)(IRowsetChange64 *This, HCHAPTER64 hReserved, HACCESSOR64 hAccessor,
                                void *pData, HROW64 *phRow);
} IRowsetChangeVtbl64;
struct IRowsetChange64 {
    const IRowsetChangeVtbl64 *lpVtbl;
};

typedef struct IRowsetIndex64 IRowsetIndex64;
typedef struct IRowsetIndexVtbl64 {
    HRESULT (WINAPI *QueryInterface)(IRowsetIndex64 *This, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(IRowsetIndex64 *This);
    ULONG   (WINAPI *Release)(IRowsetIndex64 *This);
    HRESULT (WINAPI *GetIndexInfo)(IRowsetIndex64 *This, DBORDINAL64 *pcKeyColumns,
                                   void **prgIndexColumnDesc, ULONG *pcIndexPropertySets,
                                   void **prgIndexPropertySets);
    HRESULT (WINAPI *Seek)(IRowsetIndex64 *This, HACCESSOR64 hAccessor, DBORDINAL64 cKeyValues,
                           void *pData, DBSEEK64 dwSeekOptions);
    HRESULT (WINAPI *SetRange)(IRowsetIndex64 *This, HACCESSOR64 hAccessor,
                               DBORDINAL64 cStartKeyColumns, void *pStartData,
                               DBORDINAL64 cEndKeyColumns, void *pEndData,
                               DBRANGE64 dwRangeOptions);
} IRowsetIndexVtbl64;
struct IRowsetIndex64 {
    const IRowsetIndexVtbl64 *lpVtbl;
};

typedef struct IAccessor64 IAccessor64;
typedef struct IAccessorVtbl64 {
    HRESULT (WINAPI *QueryInterface)(IAccessor64 *This, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(IAccessor64 *This);
    ULONG   (WINAPI *Release)(IAccessor64 *This);
    HRESULT (WINAPI *AddRefAccessor)(IAccessor64 *This, HACCESSOR64 hAccessor, DBREFCOUNT64 *pcRefCount);
    HRESULT (WINAPI *CreateAccessor)(IAccessor64 *This, DBACCESSORFLAGS64 dwAccessorFlags,
                                     DBCOUNTITEM64 cBindings, const DBBINDING64 *rgBindings,
                                     DBLENGTH64 cbRowSize, HACCESSOR64 *phAccessor,
                                     DBBINDSTATUS64 *rgStatus);
    HRESULT (WINAPI *GetBindings)(IAccessor64 *This, HACCESSOR64 hAccessor,
                                  DBACCESSORFLAGS64 *pdwAccessorFlags, DBCOUNTITEM64 *pcBindings,
                                  DBBINDING64 **prgBindings);
    HRESULT (WINAPI *ReleaseAccessor)(IAccessor64 *This, HACCESSOR64 hAccessor, DBREFCOUNT64 *pcRefCount);
} IAccessorVtbl64;
struct IAccessor64 {
    const IAccessorVtbl64 *lpVtbl;
};

_Static_assert(sizeof(IRowsetVtbl64) == 8u * sizeof(void *), "IRowset vtbl size");
_Static_assert(sizeof(IRowsetChangeVtbl64) == 6u * sizeof(void *), "IRowsetChange vtbl size");
_Static_assert(sizeof(IRowsetIndexVtbl64) == 6u * sizeof(void *), "IRowsetIndex vtbl size");
_Static_assert(sizeof(IAccessorVtbl64) == 7u * sizeof(void *), "IAccessor vtbl size");
_Static_assert(offsetof(IAccessorVtbl64, CreateAccessor)  == 4u * sizeof(void *), "IAccessor slot 4");
_Static_assert(offsetof(IAccessorVtbl64, ReleaseAccessor) == 6u * sizeof(void *), "IAccessor slot 6");

typedef HRESULT (WINAPI *DllGetClassObjectFn)(const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *SetDocumentRowsetFn)(void *, void *, DBBINDING64 *);
typedef WCHAR  *(WINAPI *SysAllocStringFn)(const WCHAR *);
typedef void    (WINAPI *SysFreeStringFn)(WCHAR *);

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static uint64_t read_u64_at(const void *base, size_t off) {
    uint64_t v = 0;
    memcpy(&v, (const BYTE *)base + off, sizeof(v));
    return v;
}

/* Genuine in-memory multi-interface guest COM rowset object. */
typedef struct GuestAccessorSlot {
    int               in_use;
    HACCESSOR64       handle;
    DBACCESSORFLAGS64 flags;
    DBCOUNTITEM64     binding_count;
    DBLENGTH64        cb_row_size;
    DBREFCOUNT64      refcount;
    DBBINDING64       bindings[2];
} GuestAccessorSlot;

typedef struct CreateAccessorRecord {
    DBACCESSORFLAGS64  flags;
    DBCOUNTITEM64      c_bindings;
    const DBBINDING64 *rg_bindings;
    DBLENGTH64         cb_row_size;
    DBBINDSTATUS64    *rg_status;
    DBBYTEOFFSET64     b0_ob_value;
    DBBYTEOFFSET64     b0_ob_status;
    DBBYTEOFFSET64     b1_ob_value;
    DBBYTEOFFSET64     b1_ob_status;
} CreateAccessorRecord;

typedef enum CreateReentryAction {
    REENTRY_NONE = 0,
    REENTRY_RELOAD_DOC = 1,
    REENTRY_RELEASE_DOC = 2,
    REENTRY_HEAP_REALLOC_BINDINGS = 3,
    REENTRY_HEAP_FREE_BINDINGS = 4,
    REENTRY_VIRTUAL_FREE_BINDINGS = 5,
} CreateReentryAction;

typedef struct GuestRowset {
    IRowset64            rowset_iface;
    IRowsetChange64      change_iface;
    IRowsetIndex64       index_iface;
    IAccessor64          accessor_iface;

    LONG                 refs;
    LONG                 rowset_refs;
    LONG                 change_refs;
    LONG                 index_refs;
    LONG                 accessor_refs;
    int                  destroyed;
    int                  ref_underflow;

    int                  expose_change;
    int                  expose_index;
    int                  expose_accessor;
    int                  fail_create_on_call;
    HRESULT              fail_create_hr;

    int                  reentry_on_call;
    CreateReentryAction  reentry_action;
    IXMLDOMDocument64   *reentry_doc;
    SysAllocStringFn     reentry_alloc_bstr;
    SysFreeStringFn      reentry_free_bstr;
    const WCHAR         *reentry_xml;
    void                *reentry_bindings;
    int                  reentry_fired;
    HRESULT              reentry_hr;
    short                reentry_bool;
    ULONG                reentry_release_ret;
    BOOL                 reentry_free_ok;
    void                *reentry_realloc_ptr;
    void                *reentry_remapped_ptr;

    int                  qi_unknown_calls;
    int                  qi_rowset_calls;
    int                  qi_change_calls;
    int                  qi_index_calls;
    int                  qi_accessor_calls;
    int                  qi_other_calls;

    int                  create_accessor_calls;
    int                  release_accessor_calls;
    int                  valid_release_accessor_calls;
    int                  bad_accessor_state;
    int                  unexpected_paging_calls;

    ULONG                next_handle_seq;
    int                  live_accessors;
    GuestAccessorSlot    accessors[8];

    CreateAccessorRecord create_log[8];
    HACCESSOR64          created_handles[8];
    int                  created_count;
    HACCESSOR64          released_handles[8];
    int                  released_count;
} GuestRowset;

static GuestRowset *rs_from_rowset(IRowset64 *p) {
    return (GuestRowset *)((BYTE *)p - offsetof(GuestRowset, rowset_iface));
}
static GuestRowset *rs_from_change(IRowsetChange64 *p) {
    return (GuestRowset *)((BYTE *)p - offsetof(GuestRowset, change_iface));
}
static GuestRowset *rs_from_index(IRowsetIndex64 *p) {
    return (GuestRowset *)((BYTE *)p - offsetof(GuestRowset, index_iface));
}
static GuestRowset *rs_from_accessor(IAccessor64 *p) {
    return (GuestRowset *)((BYTE *)p - offsetof(GuestRowset, accessor_iface));
}

static HRESULT guest_qi_common(GuestRowset *self, const GUID *riid, void **ppv) {
    if (ppv == NULL) {
        return E_POINTER;
    }
    *ppv = NULL;
    if (riid == NULL) {
        return E_INVALIDARG;
    }
    if (guid_eq(riid, &kIID_IUnknown)) {
        self->qi_unknown_calls++;
        self->rowset_refs++;
        self->refs++;
        *ppv = &self->rowset_iface;
        return S_OK;
    }
    if (guid_eq(riid, &kIID_IRowset)) {
        self->qi_rowset_calls++;
        self->rowset_refs++;
        self->refs++;
        *ppv = &self->rowset_iface;
        return S_OK;
    }
    if (guid_eq(riid, &kIID_IRowsetChange)) {
        self->qi_change_calls++;
        if (!self->expose_change) {
            return E_NOINTERFACE;
        }
        self->change_refs++;
        self->refs++;
        *ppv = &self->change_iface;
        return S_OK;
    }
    if (guid_eq(riid, &kIID_IRowsetIndex)) {
        self->qi_index_calls++;
        if (!self->expose_index) {
            return E_NOINTERFACE;
        }
        self->index_refs++;
        self->refs++;
        *ppv = &self->index_iface;
        return S_OK;
    }
    if (guid_eq(riid, &kIID_IAccessor)) {
        self->qi_accessor_calls++;
        if (!self->expose_accessor) {
            return E_NOINTERFACE;
        }
        self->accessor_refs++;
        self->refs++;
        *ppv = &self->accessor_iface;
        return S_OK;
    }
    self->qi_other_calls++;
    return E_NOINTERFACE;
}

static ULONG guest_addref_slot(GuestRowset *self, LONG *iface_refs) {
    (*iface_refs)++;
    self->refs++;
    return (ULONG)self->refs;
}

static ULONG guest_release_slot(GuestRowset *self, LONG *iface_refs) {
    if (*iface_refs <= 0 || self->refs <= 0) {
        self->ref_underflow = 1;
        return 0;
    }
    (*iface_refs)--;
    self->refs--;
    if (self->refs == 0) {
        self->destroyed = 1;
    }
    return (ULONG)self->refs;
}

/* IRowset implementation */
static HRESULT WINAPI gr_rowset_qi(IRowset64 *This, const GUID *riid, void **ppv) {
    return guest_qi_common(rs_from_rowset(This), riid, ppv);
}
static ULONG WINAPI gr_rowset_addref(IRowset64 *This) {
    GuestRowset *s = rs_from_rowset(This);
    return guest_addref_slot(s, &s->rowset_refs);
}
static ULONG WINAPI gr_rowset_release(IRowset64 *This) {
    GuestRowset *s = rs_from_rowset(This);
    return guest_release_slot(s, &s->rowset_refs);
}
static HRESULT WINAPI gr_rowset_addref_rows(
    IRowset64 *This, DBCOUNTITEM64 cRows, const HROW64 *rghRows,
    DBREFCOUNT64 *rgRefCounts, DBROWSTATUS64 *rgRowStatus) {
    (void)cRows; (void)rghRows; (void)rgRefCounts; (void)rgRowStatus;
    rs_from_rowset(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}
static HRESULT WINAPI gr_rowset_get_data(
    IRowset64 *This, HROW64 hRow, HACCESSOR64 hAccessor, void *pData) {
    (void)hRow; (void)hAccessor; (void)pData;
    rs_from_rowset(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}
static HRESULT WINAPI gr_rowset_get_next_rows(
    IRowset64 *This, HCHAPTER64 hReserved, DBROWOFFSET64 lRowsOffset,
    DBROWCOUNT64 cRows, DBCOUNTITEM64 *pcRowsObtained, HROW64 **prghRows) {
    (void)hReserved; (void)lRowsOffset; (void)cRows;
    if (pcRowsObtained) *pcRowsObtained = 0;
    if (prghRows) *prghRows = NULL;
    rs_from_rowset(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}
static HRESULT WINAPI gr_rowset_release_rows(
    IRowset64 *This, DBCOUNTITEM64 cRows, const HROW64 *rghRows,
    DBROWOPTIONS64 *rgRowOptions, DBREFCOUNT64 *rgRefCounts, DBROWSTATUS64 *rgRowStatus) {
    (void)cRows; (void)rghRows; (void)rgRowOptions; (void)rgRefCounts; (void)rgRowStatus;
    rs_from_rowset(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}
static HRESULT WINAPI gr_rowset_restart_position(IRowset64 *This, HCHAPTER64 hReserved) {
    (void)hReserved;
    rs_from_rowset(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}

/* IRowsetChange implementation */
static HRESULT WINAPI gr_change_qi(IRowsetChange64 *This, const GUID *riid, void **ppv) {
    return guest_qi_common(rs_from_change(This), riid, ppv);
}
static ULONG WINAPI gr_change_addref(IRowsetChange64 *This) {
    GuestRowset *s = rs_from_change(This);
    return guest_addref_slot(s, &s->change_refs);
}
static ULONG WINAPI gr_change_release(IRowsetChange64 *This) {
    GuestRowset *s = rs_from_change(This);
    return guest_release_slot(s, &s->change_refs);
}
static HRESULT WINAPI gr_change_delete_rows(
    IRowsetChange64 *This, HCHAPTER64 hReserved, DBCOUNTITEM64 cRows,
    const HROW64 *rghRows, DBROWSTATUS64 *rgRowStatus) {
    (void)hReserved; (void)cRows; (void)rghRows; (void)rgRowStatus;
    rs_from_change(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}
static HRESULT WINAPI gr_change_set_data(
    IRowsetChange64 *This, HROW64 hRow, HACCESSOR64 hAccessor, void *pData) {
    (void)hRow; (void)hAccessor; (void)pData;
    rs_from_change(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}
static HRESULT WINAPI gr_change_insert_row(
    IRowsetChange64 *This, HCHAPTER64 hReserved, HACCESSOR64 hAccessor,
    void *pData, HROW64 *phRow) {
    (void)hReserved; (void)hAccessor; (void)pData;
    if (phRow) *phRow = 0;
    rs_from_change(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}

/* IRowsetIndex implementation */
static HRESULT WINAPI gr_index_qi(IRowsetIndex64 *This, const GUID *riid, void **ppv) {
    return guest_qi_common(rs_from_index(This), riid, ppv);
}
static ULONG WINAPI gr_index_addref(IRowsetIndex64 *This) {
    GuestRowset *s = rs_from_index(This);
    return guest_addref_slot(s, &s->index_refs);
}
static ULONG WINAPI gr_index_release(IRowsetIndex64 *This) {
    GuestRowset *s = rs_from_index(This);
    return guest_release_slot(s, &s->index_refs);
}
static HRESULT WINAPI gr_index_get_index_info(
    IRowsetIndex64 *This, DBORDINAL64 *pcKeyColumns, void **prgIndexColumnDesc,
    ULONG *pcIndexPropertySets, void **prgIndexPropertySets) {
    if (pcKeyColumns) *pcKeyColumns = 0;
    if (prgIndexColumnDesc) *prgIndexColumnDesc = NULL;
    if (pcIndexPropertySets) *pcIndexPropertySets = 0;
    if (prgIndexPropertySets) *prgIndexPropertySets = NULL;
    rs_from_index(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}
static HRESULT WINAPI gr_index_seek(
    IRowsetIndex64 *This, HACCESSOR64 hAccessor, DBORDINAL64 cKeyValues,
    void *pData, DBSEEK64 dwSeekOptions) {
    (void)hAccessor; (void)cKeyValues; (void)pData; (void)dwSeekOptions;
    rs_from_index(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}
static HRESULT WINAPI gr_index_set_range(
    IRowsetIndex64 *This, HACCESSOR64 hAccessor, DBORDINAL64 cStartKeyColumns,
    void *pStartData, DBORDINAL64 cEndKeyColumns, void *pEndData, DBRANGE64 dwRangeOptions) {
    (void)hAccessor; (void)cStartKeyColumns; (void)pStartData;
    (void)cEndKeyColumns; (void)pEndData; (void)dwRangeOptions;
    rs_from_index(This)->unexpected_paging_calls++;
    return E_NOTIMPL;
}

/* IAccessor implementation */
static HRESULT WINAPI gr_acc_qi(IAccessor64 *This, const GUID *riid, void **ppv) {
    return guest_qi_common(rs_from_accessor(This), riid, ppv);
}
static ULONG WINAPI gr_acc_addref(IAccessor64 *This) {
    GuestRowset *s = rs_from_accessor(This);
    return guest_addref_slot(s, &s->accessor_refs);
}
static ULONG WINAPI gr_acc_release(IAccessor64 *This) {
    GuestRowset *s = rs_from_accessor(This);
    return guest_release_slot(s, &s->accessor_refs);
}
static HRESULT WINAPI gr_acc_addref_accessor(
    IAccessor64 *This, HACCESSOR64 hAccessor, DBREFCOUNT64 *pcRefCount) {
    GuestRowset *s = rs_from_accessor(This);
    if (s->accessor_refs <= 0) {
        s->bad_accessor_state = 1;
    }
    for (int i = 0; i < 8; i++) {
        if (s->accessors[i].in_use && s->accessors[i].handle == hAccessor) {
            s->accessors[i].refcount++;
            if (pcRefCount) *pcRefCount = s->accessors[i].refcount;
            return S_OK;
        }
    }
    if (pcRefCount) *pcRefCount = 0;
    return G_DB_E_BADACCESSORHANDLE;
}
static void run_create_reentry(GuestRowset *s) {
    s->reentry_fired++;
    switch (s->reentry_action) {
    case REENTRY_RELOAD_DOC: {
        WCHAR *bstr = s->reentry_alloc_bstr(s->reentry_xml);
        if (bstr == NULL) {
            s->reentry_hr = E_OUTOFMEMORY;
            s->reentry_bool = G_VARIANT_FALSE;
            return;
        }
        short ok = G_VARIANT_FALSE;
        s->reentry_hr = s->reentry_doc->lpVtbl->loadXML(s->reentry_doc, bstr, &ok);
        s->reentry_free_bstr(bstr);
        s->reentry_bool = ok;
        break;
    }
    case REENTRY_RELEASE_DOC:
        s->reentry_release_ret = s->reentry_doc->lpVtbl->Release(s->reentry_doc);
        break;
    case REENTRY_HEAP_REALLOC_BINDINGS:
        s->reentry_realloc_ptr =
            HeapReAlloc(GetProcessHeap(), 0, s->reentry_bindings, 8u * sizeof(DBBINDING64));
        break;
    case REENTRY_HEAP_FREE_BINDINGS:
        s->reentry_free_ok = HeapFree(GetProcessHeap(), 0, s->reentry_bindings);
        break;
    case REENTRY_VIRTUAL_FREE_BINDINGS: {
        DBBINDING64 saved[2];
        memcpy(saved, s->reentry_bindings, sizeof(saved));
        s->reentry_free_ok = VirtualFree(s->reentry_bindings, 0, MEM_RELEASE);
        if (s->reentry_free_ok) {
            void *remapped = VirtualAlloc(
                s->reentry_bindings, 0x1000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            if (remapped != NULL) {
                if (remapped == s->reentry_bindings) {
                    memcpy(remapped, saved, sizeof(saved));
                }
                s->reentry_remapped_ptr = remapped;
            }
        }
        break;
    }
    case REENTRY_NONE:
    default:
        break;
    }
}

static HRESULT WINAPI gr_acc_create_accessor(
    IAccessor64 *This, DBACCESSORFLAGS64 dwAccessorFlags, DBCOUNTITEM64 cBindings,
    const DBBINDING64 *rgBindings, DBLENGTH64 cbRowSize, HACCESSOR64 *phAccessor,
    DBBINDSTATUS64 *rgStatus) {
    GuestRowset *s = rs_from_accessor(This);
    if (s->accessor_refs <= 0) {
        s->bad_accessor_state = 1;
    }
    if (phAccessor == NULL) {
        return E_INVALIDARG;
    }
    *phAccessor = 0;
    if (rgBindings == NULL || cBindings == 0 || cBindings > 2) {
        return E_INVALIDARG;
    }

    int call_idx = s->create_accessor_calls++;
    if (call_idx < 8) {
        CreateAccessorRecord *rec = &s->create_log[call_idx];
        rec->flags = dwAccessorFlags;
        rec->c_bindings = cBindings;
        rec->rg_bindings = rgBindings;
        rec->cb_row_size = cbRowSize;
        rec->rg_status = rgStatus;
        rec->b0_ob_value = rgBindings[0].obValue;
        rec->b0_ob_status = rgBindings[0].obStatus;
        if (cBindings >= 2) {
            rec->b1_ob_value = rgBindings[1].obValue;
            rec->b1_ob_status = rgBindings[1].obStatus;
        }
    }

    if (rgStatus != NULL) {
        for (DBCOUNTITEM64 i = 0; i < cBindings; i++) {
            rgStatus[i] = G_DBBINDSTATUS_OK;
        }
    }

    if (s->fail_create_on_call != 0 && s->create_accessor_calls == s->fail_create_on_call) {
        return s->fail_create_hr;
    }

    for (int i = 0; i < 8; i++) {
        if (!s->accessors[i].in_use) {
            HACCESSOR64 h = (HACCESSOR64)(0x4100u + (++s->next_handle_seq));
            s->accessors[i].in_use = 1;
            s->accessors[i].handle = h;
            s->accessors[i].flags = dwAccessorFlags;
            s->accessors[i].binding_count = cBindings;
            s->accessors[i].cb_row_size = cbRowSize;
            s->accessors[i].refcount = 1;
            memcpy(s->accessors[i].bindings, rgBindings, (size_t)cBindings * sizeof(DBBINDING64));
            s->live_accessors++;
            if (s->created_count < 8) {
                s->created_handles[s->created_count++] = h;
            }
            *phAccessor = h;
            if (s->reentry_on_call != 0 && s->create_accessor_calls == s->reentry_on_call) {
                run_create_reentry(s);
            }
            return S_OK;
        }
    }
    return E_OUTOFMEMORY;
}
static HRESULT WINAPI gr_acc_get_bindings(
    IAccessor64 *This, HACCESSOR64 hAccessor, DBACCESSORFLAGS64 *pdwAccessorFlags,
    DBCOUNTITEM64 *pcBindings, DBBINDING64 **prgBindings) {
    GuestRowset *s = rs_from_accessor(This);
    if (s->accessor_refs <= 0) {
        s->bad_accessor_state = 1;
    }
    if (pdwAccessorFlags) *pdwAccessorFlags = 0;
    if (pcBindings) *pcBindings = 0;
    if (prgBindings) *prgBindings = NULL;
    for (int i = 0; i < 8; i++) {
        if (s->accessors[i].in_use && s->accessors[i].handle == hAccessor) {
            if (pdwAccessorFlags) *pdwAccessorFlags = s->accessors[i].flags;
            if (pcBindings) *pcBindings = s->accessors[i].binding_count;
            return E_NOTIMPL;
        }
    }
    return G_DB_E_BADACCESSORHANDLE;
}
static HRESULT WINAPI gr_acc_release_accessor(
    IAccessor64 *This, HACCESSOR64 hAccessor, DBREFCOUNT64 *pcRefCount) {
    GuestRowset *s = rs_from_accessor(This);
    if (s->accessor_refs <= 0) {
        s->bad_accessor_state = 1;
    }
    s->release_accessor_calls++;
    if (hAccessor == 0) {
        if (pcRefCount) *pcRefCount = 0;
        return G_DB_E_BADACCESSORHANDLE;
    }
    for (int i = 0; i < 8; i++) {
        if (s->accessors[i].in_use && s->accessors[i].handle == hAccessor) {
            s->accessors[i].refcount--;
            if (pcRefCount) *pcRefCount = s->accessors[i].refcount;
            if (s->accessors[i].refcount == 0) {
                s->accessors[i].in_use = 0;
                s->live_accessors--;
                s->valid_release_accessor_calls++;
                if (s->released_count < 8) {
                    s->released_handles[s->released_count++] = hAccessor;
                }
            }
            return S_OK;
        }
    }
    if (pcRefCount) *pcRefCount = 0;
    return G_DB_E_BADACCESSORHANDLE;
}

static const IRowsetVtbl64 kGuestRowsetVtbl = {
    gr_rowset_qi,
    gr_rowset_addref,
    gr_rowset_release,
    gr_rowset_addref_rows,
    gr_rowset_get_data,
    gr_rowset_get_next_rows,
    gr_rowset_release_rows,
    gr_rowset_restart_position,
};

static const IRowsetChangeVtbl64 kGuestRowsetChangeVtbl = {
    gr_change_qi,
    gr_change_addref,
    gr_change_release,
    gr_change_delete_rows,
    gr_change_set_data,
    gr_change_insert_row,
};

static const IRowsetIndexVtbl64 kGuestRowsetIndexVtbl = {
    gr_index_qi,
    gr_index_addref,
    gr_index_release,
    gr_index_get_index_info,
    gr_index_seek,
    gr_index_set_range,
};

static const IAccessorVtbl64 kGuestAccessorVtbl = {
    gr_acc_qi,
    gr_acc_addref,
    gr_acc_release,
    gr_acc_addref_accessor,
    gr_acc_create_accessor,
    gr_acc_get_bindings,
    gr_acc_release_accessor,
};

static void rowset_init(
    GuestRowset *rs, int expose_change, int expose_index, int expose_accessor,
    int fail_call, HRESULT fail_hr) {
    memset(rs, 0, sizeof(*rs));
    rs->rowset_iface.lpVtbl = &kGuestRowsetVtbl;
    rs->change_iface.lpVtbl = &kGuestRowsetChangeVtbl;
    rs->index_iface.lpVtbl = &kGuestRowsetIndexVtbl;
    rs->accessor_iface.lpVtbl = &kGuestAccessorVtbl;
    rs->refs = 1;
    rs->rowset_refs = 1;
    rs->expose_change = expose_change;
    rs->expose_index = expose_index;
    rs->expose_accessor = expose_accessor;
    rs->fail_create_on_call = fail_call;
    rs->fail_create_hr = fail_hr;
}

static int handle_was_released(const GuestRowset *rs, HACCESSOR64 h) {
    for (int i = 0; i < rs->released_count; i++) {
        if (rs->released_handles[i] == h) {
            return 1;
        }
    }
    return 0;
}

static void init_bindings(DBBINDING64 b[2]) {
    memset(b, 0, 2u * sizeof(DBBINDING64));

    b[0].iOrdinal = 1u;
    b[0].obValue = 0x1111222233334444ULL;
    b[0].obLength = 0x123456789abcdef0ULL;
    b[0].obStatus = 0x5555666677778888ULL;
    b[0].dwPart = G_DBPART_VALUE | G_DBPART_STATUS;
    b[0].dwMemOwner = G_DBMEMOWNER_CLIENTOWNED;
    b[0].cbMaxLen = 4u;
    b[0].wType = G_DBTYPE_UI4;
    b[0].bPrecision = 10u;
    b[0].bScale = 2u;

    b[1].iOrdinal = 2u;
    b[1].obValue = 0x9999aaaabbbbccccULL;
    b[1].obLength = 0x0fedcba987654321ULL;
    b[1].obStatus = 0xddddeeeeffff0001ULL;
    b[1].dwPart = G_DBPART_VALUE | G_DBPART_STATUS;
    b[1].dwMemOwner = G_DBMEMOWNER_CLIENTOWNED;
    b[1].cbMaxLen = 0x1f50u;
    b[1].wType = G_DBTYPE_BYTES;
    b[1].bPrecision = 7u;
    b[1].bScale = 3u;
}

static int check_bindings_mutated(const DBBINDING64 b[2], const DBBINDING64 orig[2]) {
    CHECK(b[0].obStatus == 0u);
    CHECK(b[0].obValue == 4u);
    CHECK(b[1].obStatus == 8u);
    CHECK(b[1].obValue == 16u);
    CHECK(read_u64_at(b, 0x18u) == 0u);
    CHECK(read_u64_at(b, 0x08u) == 4u);
    CHECK(read_u64_at(b, 0x70u) == 8u);
    CHECK(read_u64_at(b, 0x60u) == 16u);

    DBBINDING64 expected[2];
    memcpy(expected, orig, sizeof(expected));
    expected[0].obStatus = 0u;
    expected[0].obValue = 4u;
    expected[1].obStatus = 8u;
    expected[1].obValue = 16u;
    CHECK(memcmp(b, expected, sizeof(expected)) == 0);
    return 0;
}

static int load_sample_xml(
    IXMLDOMDocument64 *doc, SysAllocStringFn alloc_bstr, SysFreeStringFn free_bstr,
    const WCHAR *xml) {
    WCHAR *bstr = alloc_bstr(xml);
    CHECK(bstr != NULL);
    short ok = G_VARIANT_FALSE;
    HRESULT hr = doc->lpVtbl->loadXML(doc, bstr, &ok);
    free_bstr(bstr);
    CHECK(hr == S_OK && ok == G_VARIANT_TRUE);
    return 0;
}

static int check_doc_populated(IXMLDOMDocument64 *doc) {
    short has = G_VARIANT_FALSE;
    CHECK(doc->lpVtbl->hasChildNodes(doc, &has) == S_OK && has == G_VARIANT_TRUE);

    IUnknown64 *elem = NULL;
    CHECK(doc->lpVtbl->get_documentElement(doc, (void **)&elem) == S_OK && elem != NULL);
    elem->lpVtbl->Release(elem);

    IUnknown64 *child = NULL;
    CHECK(doc->lpVtbl->get_firstChild(doc, (void **)&child) == S_OK && child != NULL);
    child->lpVtbl->Release(child);
    return 0;
}

static int check_doc_empty(IXMLDOMDocument64 *doc) {
    short has = G_VARIANT_TRUE;
    CHECK(doc->lpVtbl->hasChildNodes(doc, &has) == S_FALSE && has == G_VARIANT_FALSE);

    IUnknown64 *elem = (IUnknown64 *)(uintptr_t)0x1u;
    CHECK(doc->lpVtbl->get_documentElement(doc, (void **)&elem) == S_FALSE && elem == NULL);

    IUnknown64 *child = (IUnknown64 *)(uintptr_t)0x1u;
    CHECK(doc->lpVtbl->get_firstChild(doc, (void **)&child) == S_FALSE && child == NULL);
    return 0;
}

static int check_doc_root_name(
    IXMLDOMDocument64 *doc, SysFreeStringFn free_bstr, const WCHAR *expected) {
    IXMLDOMNode64 *elem = NULL;
    CHECK(doc->lpVtbl->get_documentElement(doc, (void **)&elem) == S_OK && elem != NULL);
    WCHAR *name = NULL;
    HRESULT hr = elem->lpVtbl->get_nodeName(elem, &name);
    elem->lpVtbl->Release(elem);
    CHECK(hr == S_OK && name != NULL);
    int matched = (wcscmp(name, expected) == 0);
    free_bstr(name);
    CHECK(matched);
    return 0;
}

static int check_rowset_attached(const GuestRowset *rs) {
    CHECK(rs->refs == 5);
    CHECK(rs->rowset_refs == 2 && rs->change_refs == 1 &&
          rs->index_refs == 1 && rs->accessor_refs == 1);
    CHECK(rs->create_accessor_calls == 2 && rs->created_count == 2);
    CHECK(rs->created_handles[0] != 0 && rs->created_handles[1] != 0 &&
          rs->created_handles[0] != rs->created_handles[1]);
    CHECK(rs->live_accessors == 2 && rs->valid_release_accessor_calls == 0);
    CHECK(rs->ref_underflow == 0 && rs->bad_accessor_state == 0 &&
          rs->unexpected_paging_calls == 0);
    return 0;
}

static int check_rowset_cleaned_up(
    const GuestRowset *rs, int expected_calls, int expected_created) {
    CHECK(rs->create_accessor_calls == expected_calls);
    CHECK(rs->created_count == expected_created);
    for (int i = 0; i < expected_created; i++) {
        CHECK(rs->created_handles[i] != 0);
        CHECK(handle_was_released(rs, rs->created_handles[i]));
    }
    if (expected_created >= 2) {
        CHECK(rs->created_handles[0] != rs->created_handles[1]);
    }
    CHECK(rs->live_accessors == 0);
    CHECK(rs->valid_release_accessor_calls == expected_created);
    CHECK(rs->refs == 1 && rs->rowset_refs == 1 && rs->change_refs == 0 &&
          rs->index_refs == 0 && rs->accessor_refs == 0);
    CHECK(rs->ref_underflow == 0 && rs->bad_accessor_state == 0 &&
          rs->unexpected_paging_calls == 0);
    return 0;
}

static int check_create_log_both(const GuestRowset *rs, const DBBINDING64 *expected_bindings) {
    CHECK(rs->create_log[0].flags == G_DBACCESSOR_ROWDATA && rs->create_log[0].c_bindings == 2u &&
          rs->create_log[0].rg_bindings == expected_bindings &&
          rs->create_log[0].cb_row_size == 0u && rs->create_log[0].rg_status == NULL);
    CHECK(rs->create_log[0].b0_ob_status == 0u && rs->create_log[0].b0_ob_value == 4u &&
          rs->create_log[0].b1_ob_status == 8u && rs->create_log[0].b1_ob_value == 16u);
    CHECK(rs->create_log[1].flags == G_DBACCESSOR_ROWDATA && rs->create_log[1].c_bindings == 1u &&
          rs->create_log[1].rg_bindings == expected_bindings &&
          rs->create_log[1].cb_row_size == 0u && rs->create_log[1].rg_status == NULL);
    CHECK(rs->create_log[1].b0_ob_status == 0u && rs->create_log[1].b0_ob_value == 4u);
    return 0;
}

int main(void) {
    /* 0. Runtime DBBINDING[2] byte-offset verification. */
    DBBINDING64 probe[2];
    const BYTE *base = (const BYTE *)probe;
    CHECK((size_t)((const BYTE *)&probe[0].obValue  - base) == 0x08u);
    CHECK((size_t)((const BYTE *)&probe[0].obStatus - base) == 0x18u);
    CHECK((size_t)((const BYTE *)&probe[1].obValue  - base) == 0x60u);
    CHECK((size_t)((const BYTE *)&probe[1].obStatus - base) == 0x70u);

    /* 1. Load msxml3.dll & oleaut32.dll and activate DOMDocument30 without registration. */
    HMODULE msxml3 = LoadLibraryW(L"msxml3.dll");
    HMODULE oleaut32 = LoadLibraryW(L"oleaut32.dll");
    CHECK(msxml3 != NULL && oleaut32 != NULL);

    DllGetClassObjectFn pDllGetClassObject =
        (DllGetClassObjectFn)(void *)GetProcAddress(msxml3, "DllGetClassObject");
    SetDocumentRowsetFn pSetDocumentRowset =
        (SetDocumentRowsetFn)(void *)GetProcAddress(msxml3, MAKEINTRESOURCEA(11));
    SysAllocStringFn pSysAllocString =
        (SysAllocStringFn)(void *)GetProcAddress(oleaut32, "SysAllocString");
    SysFreeStringFn pSysFreeString =
        (SysFreeStringFn)(void *)GetProcAddress(oleaut32, "SysFreeString");
    CHECK(pDllGetClassObject != NULL && pSetDocumentRowset != NULL);
    CHECK(pSysAllocString != NULL && pSysFreeString != NULL);
    CHECK((void *)pSetDocumentRowset != (void *)pDllGetClassObject);

    IClassFactory64 *cf = NULL;
    CHECK(pDllGetClassObject(&kCLSID_DOMDocument30, &kIID_IClassFactory, (void **)&cf) == S_OK);
    CHECK(cf != NULL);

    IXMLDOMDocument64 *doc = NULL;
    CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &kIID_IXMLDOMDocument, (void **)&doc) == S_OK);
    CHECK(doc != NULL);

    /* Sanity-check our guest rowset COM identity across all four interfaces. */
    {
        GuestRowset self_rs;
        rowset_init(&self_rs, 1, 1, 1, 0, S_OK);
        IAccessor64 *acc = NULL;
        IUnknown64 *unk0 = NULL;
        IUnknown64 *unk1 = NULL;
        CHECK(self_rs.rowset_iface.lpVtbl->QueryInterface(
                  &self_rs.rowset_iface, &kIID_IAccessor, (void **)&acc) == S_OK);
        CHECK(acc == &self_rs.accessor_iface);
        CHECK(self_rs.rowset_iface.lpVtbl->QueryInterface(
                  &self_rs.rowset_iface, &kIID_IUnknown, (void **)&unk0) == S_OK);
        CHECK(acc->lpVtbl->QueryInterface(acc, &kIID_IUnknown, (void **)&unk1) == S_OK);
        CHECK(unk0 == unk1 && (void *)unk0 == (void *)&self_rs.rowset_iface);
        CHECK(self_rs.refs == 4);
        unk1->lpVtbl->Release(unk1);
        unk0->lpVtbl->Release(unk0);
        acc->lpVtbl->Release(acc);
        CHECK(self_rs.refs == 1 && self_rs.rowset_refs == 1 && self_rs.accessor_refs == 0);
        CHECK(self_rs.rowset_iface.lpVtbl->Release(&self_rs.rowset_iface) == 0);
        CHECK(self_rs.destroyed == 1 && self_rs.ref_underflow == 0);
    }

    /* Populate document before negative checks to confirm failed calls never reset it. */
    CHECK(load_sample_xml(doc, pSysAllocString, pSysFreeString,
                          L"<root><item>before</item></root>") == 0);
    CHECK(check_doc_populated(doc) == 0);

    /* 2. Null and non-document argument validation. */
    {
        GuestRowset rs;
        DBBINDING64 b[2], orig[2];
        rowset_init(&rs, 1, 1, 1, 0, S_OK);
        init_bindings(b);
        memcpy(orig, b, sizeof(orig));

        CHECK(FAILED(pSetDocumentRowset(NULL, &rs.rowset_iface, b)));
        CHECK(rs.refs == 1 && rs.create_accessor_calls == 0 && memcmp(b, orig, sizeof(orig)) == 0);

        CHECK(FAILED(pSetDocumentRowset(doc, NULL, b)));
        CHECK(memcmp(b, orig, sizeof(orig)) == 0);
        CHECK(check_doc_populated(doc) == 0);

        CHECK(FAILED(pSetDocumentRowset(doc, &rs.rowset_iface, NULL)));
        CHECK(rs.refs == 1 && rs.rowset_refs == 1 && rs.change_refs == 0 &&
              rs.index_refs == 0 && rs.accessor_refs == 0);
        CHECK(rs.create_accessor_calls == 0 && rs.live_accessors == 0);
        CHECK(check_doc_populated(doc) == 0);

        IUnknown64 *elem = NULL;
        CHECK(doc->lpVtbl->get_documentElement(doc, (void **)&elem) == S_OK && elem != NULL);
        CHECK(FAILED(pSetDocumentRowset(elem, &rs.rowset_iface, b)));
        elem->lpVtbl->Release(elem);
        CHECK(rs.refs == 1 && rs.create_accessor_calls == 0 && memcmp(b, orig, sizeof(orig)) == 0);
        CHECK(check_doc_populated(doc) == 0);

        CHECK(FAILED(pSetDocumentRowset(&rs.rowset_iface, &rs.rowset_iface, b)));
        CHECK(rs.refs == 1 && rs.create_accessor_calls == 0 && memcmp(b, orig, sizeof(orig)) == 0);
        CHECK(rs.ref_underflow == 0 && rs.unexpected_paging_calls == 0);
    }

    /* Unsupported bindings must fail before invoking the provider. */
    for (int bad = 0; bad < 7; ++bad) {
        GuestRowset rs;
        DBBINDING64 b[2], orig[2];
        rowset_init(&rs, 1, 1, 1, 0, S_OK);
        init_bindings(b);
        switch (bad) {
        case 0: b[0].pTypeInfo = (void *)(uintptr_t)0x1000u; break;
        case 1: b[1].pObject = (void *)(uintptr_t)0x2000u; break;
        case 2: b[0].pBindExt = (void *)(uintptr_t)0x3000u; break;
        case 3: b[1].eParamIO = 2u; break;
        case 4: b[0].dwFlags = 0x55aa1001u; break;
        case 5: b[1].cbMaxLen++; break;
        case 6: b[0].dwPart |= 2u; break;
        }
        memcpy(orig, b, sizeof(orig));
        CHECK(pSetDocumentRowset(doc, &rs.rowset_iface, b) == G_DB_E_BADBINDINFO);
        CHECK(!rs.qi_change_calls && !rs.create_accessor_calls && rs.refs == 1);
        CHECK(!memcmp(orig, b, sizeof(orig)) && check_doc_populated(doc) == 0);
    }

    /* 3. Missing each mandatory OLE DB interface must fail with E_NOINTERFACE,
     *    balance all COM refs, leave DBBINDING untouched, and not reset the document. */
    for (int missing = 0; missing < 3; missing++) {
        GuestRowset rs;
        DBBINDING64 b[2], orig[2];
        rowset_init(&rs, missing != 0, missing != 1, missing != 2, 0, S_OK);
        init_bindings(b);
        memcpy(orig, b, sizeof(orig));

        HRESULT hr = pSetDocumentRowset(doc, &rs.rowset_iface, b);
        CHECK(hr == E_NOINTERFACE);
        if (missing == 0) CHECK(rs.qi_change_calls >= 1);
        if (missing == 1) CHECK(rs.qi_index_calls >= 1);
        if (missing == 2) CHECK(rs.qi_accessor_calls >= 1);
        CHECK(rs.create_accessor_calls == 0);
        CHECK(rs.live_accessors == 0);
        CHECK(rs.refs == 1 && rs.rowset_refs == 1 && rs.change_refs == 0 &&
              rs.index_refs == 0 && rs.accessor_refs == 0);
        CHECK(rs.ref_underflow == 0 && rs.bad_accessor_state == 0 && rs.unexpected_paging_calls == 0);
        CHECK(memcmp(b, orig, sizeof(orig)) == 0);
        CHECK(check_doc_populated(doc) == 0);
    }

    /* 4a. Failure on first CreateAccessor call (row accessor): propagates HRESULT,
     *     releases all 4 COM refs, leaves no live accessors, does not reset document. */
    {
        GuestRowset rs;
        DBBINDING64 b[2], orig[2];
        rowset_init(&rs, 1, 1, 1, 1, G_DB_E_BADBINDINFO);
        init_bindings(b);
        memcpy(orig, b, sizeof(orig));

        HRESULT hr = pSetDocumentRowset(doc, &rs.rowset_iface, b);
        CHECK(hr == G_DB_E_BADBINDINFO);
        CHECK(check_bindings_mutated(b, orig) == 0);
        CHECK(rs.create_accessor_calls == 1);
        CHECK(rs.create_log[0].flags == G_DBACCESSOR_ROWDATA);
        CHECK(rs.create_log[0].c_bindings == 2u);
        CHECK(rs.create_log[0].rg_bindings == b);
        CHECK(rs.create_log[0].cb_row_size == 0u);
        CHECK(rs.create_log[0].rg_status == NULL);
        CHECK(rs.create_log[0].b0_ob_status == 0u && rs.create_log[0].b0_ob_value == 4u);
        CHECK(rs.create_log[0].b1_ob_status == 8u && rs.create_log[0].b1_ob_value == 16u);
        CHECK(rs.created_count == 0 && rs.valid_release_accessor_calls == 0 && rs.live_accessors == 0);
        CHECK(rs.refs == 1 && rs.rowset_refs == 1 && rs.change_refs == 0 &&
              rs.index_refs == 0 && rs.accessor_refs == 0);
        CHECK(rs.ref_underflow == 0 && rs.bad_accessor_state == 0 && rs.unexpected_paging_calls == 0);
        CHECK(check_doc_populated(doc) == 0);
    }

    /* 4b. Failure on second CreateAccessor call (key accessor): propagates HRESULT,
     *     MUST release the already-created first accessor handle, balance all 4 COM refs,
     *     and leave the document unreset. */
    {
        GuestRowset rs;
        DBBINDING64 b[2], orig[2];
        rowset_init(&rs, 1, 1, 1, 2, G_DB_E_ERRORSOCCURRED);
        init_bindings(b);
        memcpy(orig, b, sizeof(orig));

        HRESULT hr = pSetDocumentRowset(doc, &rs.rowset_iface, b);
        CHECK(hr == G_DB_E_ERRORSOCCURRED);
        CHECK(check_bindings_mutated(b, orig) == 0);
        CHECK(rs.create_accessor_calls == 2);
        CHECK(rs.create_log[0].flags == G_DBACCESSOR_ROWDATA && rs.create_log[0].c_bindings == 2u);
        CHECK(rs.create_log[0].rg_bindings == b && rs.create_log[0].cb_row_size == 0u &&
              rs.create_log[0].rg_status == NULL);
        CHECK(rs.create_log[1].flags == G_DBACCESSOR_ROWDATA && rs.create_log[1].c_bindings == 1u);
        CHECK(rs.create_log[1].rg_bindings == b && rs.create_log[1].cb_row_size == 0u &&
              rs.create_log[1].rg_status == NULL);
        CHECK(rs.create_log[1].b0_ob_status == 0u && rs.create_log[1].b0_ob_value == 4u);
        CHECK(rs.created_count == 1 && rs.created_handles[0] != 0);
        CHECK(rs.valid_release_accessor_calls == 1);
        CHECK(handle_was_released(&rs, rs.created_handles[0]));
        CHECK(rs.live_accessors == 0);
        CHECK(rs.refs == 1 && rs.rowset_refs == 1 && rs.change_refs == 0 &&
              rs.index_refs == 0 && rs.accessor_refs == 0);
        CHECK(rs.ref_underflow == 0 && rs.bad_accessor_state == 0 && rs.unexpected_paging_calls == 0);
        CHECK(check_doc_populated(doc) == 0);
    }

    /* 5. Full success path: attaches rowset, mutates DBBINDING[2], creates both accessors,
     *    holds all 4 COM interfaces, and resets the document root node. */
    GuestRowset rs1;
    DBBINDING64 b1[2], orig1[2];
    rowset_init(&rs1, 1, 1, 1, 0, S_OK);
    init_bindings(b1);
    memcpy(orig1, b1, sizeof(orig1));

    CHECK(pSetDocumentRowset(doc, &rs1.rowset_iface, b1) == S_OK);
    CHECK(check_bindings_mutated(b1, orig1) == 0);
    CHECK(rs1.qi_change_calls >= 1 && rs1.qi_index_calls >= 1 && rs1.qi_accessor_calls >= 1);
    CHECK(rs1.refs == 5);
    CHECK(rs1.rowset_refs == 2 && rs1.change_refs == 1 &&
          rs1.index_refs == 1 && rs1.accessor_refs == 1);
    CHECK(rs1.create_accessor_calls == 2);
    CHECK(rs1.create_log[0].flags == G_DBACCESSOR_ROWDATA && rs1.create_log[0].c_bindings == 2u &&
          rs1.create_log[0].rg_bindings == b1 && rs1.create_log[0].cb_row_size == 0u &&
          rs1.create_log[0].rg_status == NULL);
    CHECK(rs1.create_log[0].b0_ob_status == 0u && rs1.create_log[0].b0_ob_value == 4u &&
          rs1.create_log[0].b1_ob_status == 8u && rs1.create_log[0].b1_ob_value == 16u);
    CHECK(rs1.create_log[1].flags == G_DBACCESSOR_ROWDATA && rs1.create_log[1].c_bindings == 1u &&
          rs1.create_log[1].rg_bindings == b1 && rs1.create_log[1].cb_row_size == 0u &&
          rs1.create_log[1].rg_status == NULL);
    CHECK(rs1.create_log[1].b0_ob_status == 0u && rs1.create_log[1].b0_ob_value == 4u);
    CHECK(rs1.created_count == 2 && rs1.created_handles[0] != 0 &&
          rs1.created_handles[1] != 0 && rs1.created_handles[0] != rs1.created_handles[1]);
    CHECK(rs1.live_accessors == 2 && rs1.valid_release_accessor_calls == 0);
    CHECK(rs1.ref_underflow == 0 && rs1.bad_accessor_state == 0 && rs1.unexpected_paging_calls == 0);
    CHECK(check_doc_empty(doc) == 0);

    /* Append a fresh root element to the reset document (no serialization/paging). */
    {
        WCHAR *tag = pSysAllocString(L"after");
        CHECK(tag != NULL);
        IUnknown64 *el = NULL;
        CHECK(doc->lpVtbl->createElement(doc, tag, (void **)&el) == S_OK && el != NULL);
        pSysFreeString(tag);
        CHECK(doc->lpVtbl->appendChild(doc, el, NULL) == S_OK);
        el->lpVtbl->Release(el);
        CHECK(check_doc_populated(doc) == 0);
        CHECK(rs1.refs == 5 && rs1.live_accessors == 2);
    }

    /* A failing SetDocumentRowset on a document that already has rs1 must not tear down rs1
     * or reset the document. */
    {
        GuestRowset rs_fail;
        DBBINDING64 bf[2];
        rowset_init(&rs_fail, 1, 1, 1, 2, G_DB_E_ERRORSOCCURRED);
        init_bindings(bf);
        CHECK(pSetDocumentRowset(doc, &rs_fail.rowset_iface, bf) == G_DB_E_ERRORSOCCURRED);
        CHECK(check_rowset_cleaned_up(&rs_fail, 2, 1) == 0);
        CHECK(check_rowset_attached(&rs1) == 0);
        CHECK(check_doc_populated(doc) == 0);
        CHECK(check_doc_root_name(doc, pSysFreeString, L"after") == 0);
        CHECK(rs_fail.rowset_iface.lpVtbl->Release(&rs_fail.rowset_iface) == 0 &&
              rs_fail.destroyed == 1 && rs_fail.ref_underflow == 0);
    }

    /* 5b. Reentrant document reload inside CreateAccessor (call 1): must fail with E_FAIL,
     *     release both created accessors and all 4 COM refs, keep the reloaded document
     *     contents, and preserve the previously attached rowset rs1. */
    {
        GuestRowset rs_reload;
        DBBINDING64 br[2], orig_r[2];
        rowset_init(&rs_reload, 1, 1, 1, 0, S_OK);
        rs_reload.reentry_on_call = 1;
        rs_reload.reentry_action = REENTRY_RELOAD_DOC;
        rs_reload.reentry_doc = doc;
        rs_reload.reentry_alloc_bstr = pSysAllocString;
        rs_reload.reentry_free_bstr = pSysFreeString;
        rs_reload.reentry_xml = L"<reloaded><item>kept</item></reloaded>";
        init_bindings(br);
        memcpy(orig_r, br, sizeof(orig_r));

        CHECK(pSetDocumentRowset(doc, &rs_reload.rowset_iface, br) == E_FAIL);
        CHECK(rs_reload.reentry_fired == 1);
        CHECK(rs_reload.reentry_hr == S_OK && rs_reload.reentry_bool == G_VARIANT_TRUE);
        CHECK(check_bindings_mutated(br, orig_r) == 0);
        CHECK(check_create_log_both(&rs_reload, br) == 0);
        CHECK(check_rowset_cleaned_up(&rs_reload, 2, 2) == 0);
        CHECK(check_doc_populated(doc) == 0);
        CHECK(check_doc_root_name(doc, pSysFreeString, L"reloaded") == 0);
        CHECK(check_rowset_attached(&rs1) == 0);
        CHECK(rs_reload.rowset_iface.lpVtbl->Release(&rs_reload.rowset_iface) == 0 &&
              rs_reload.destroyed == 1 && rs_reload.ref_underflow == 0);
    }

    /* 5c. Binding reallocation (HeapReAlloc) during CreateAccessor:
     *     - On call 1 (row accessor): fails with E_POINTER before call 2, releases the first
     *       accessor and all 4 COM refs, and preserves rs1 and the reloaded document.
     *     - On call 2 (key accessor): fails with E_POINTER after call 2, releases both
     *       accessors and all 4 COM refs, and preserves rs1 and the reloaded document. */
    {
        HANDLE heap = GetProcessHeap();
        CHECK(heap != NULL);

        GuestRowset rs_realloc1;
        DBBINDING64 *bh1 = (DBBINDING64 *)HeapAlloc(heap, 0, 2u * sizeof(DBBINDING64));
        CHECK(bh1 != NULL);
        rowset_init(&rs_realloc1, 1, 1, 1, 0, S_OK);
        rs_realloc1.reentry_on_call = 1;
        rs_realloc1.reentry_action = REENTRY_HEAP_REALLOC_BINDINGS;
        rs_realloc1.reentry_bindings = bh1;
        init_bindings(bh1);

        CHECK(pSetDocumentRowset(doc, &rs_realloc1.rowset_iface, bh1) == E_POINTER);
        CHECK(rs_realloc1.reentry_fired == 1 && rs_realloc1.reentry_realloc_ptr != NULL);
        CHECK(rs_realloc1.create_log[0].flags == G_DBACCESSOR_ROWDATA &&
              rs_realloc1.create_log[0].c_bindings == 2u &&
              rs_realloc1.create_log[0].rg_bindings == bh1 &&
              rs_realloc1.create_log[0].cb_row_size == 0u &&
              rs_realloc1.create_log[0].rg_status == NULL);
        CHECK(rs_realloc1.create_log[0].b0_ob_status == 0u &&
              rs_realloc1.create_log[0].b0_ob_value == 4u &&
              rs_realloc1.create_log[0].b1_ob_status == 8u &&
              rs_realloc1.create_log[0].b1_ob_value == 16u);
        CHECK(check_rowset_cleaned_up(&rs_realloc1, 1, 1) == 0);
        CHECK(check_rowset_attached(&rs1) == 0);
        CHECK(check_doc_populated(doc) == 0);
        CHECK(check_doc_root_name(doc, pSysFreeString, L"reloaded") == 0);
        CHECK(HeapFree(heap, 0, rs_realloc1.reentry_realloc_ptr) != 0);
        CHECK(rs_realloc1.rowset_iface.lpVtbl->Release(&rs_realloc1.rowset_iface) == 0 &&
              rs_realloc1.destroyed == 1 && rs_realloc1.ref_underflow == 0);

        GuestRowset rs_realloc2;
        DBBINDING64 *bh2 = (DBBINDING64 *)HeapAlloc(heap, 0, 2u * sizeof(DBBINDING64));
        CHECK(bh2 != NULL);
        rowset_init(&rs_realloc2, 1, 1, 1, 0, S_OK);
        rs_realloc2.reentry_on_call = 2;
        rs_realloc2.reentry_action = REENTRY_HEAP_REALLOC_BINDINGS;
        rs_realloc2.reentry_bindings = bh2;
        init_bindings(bh2);

        CHECK(pSetDocumentRowset(doc, &rs_realloc2.rowset_iface, bh2) == E_POINTER);
        CHECK(rs_realloc2.reentry_fired == 1 && rs_realloc2.reentry_realloc_ptr != NULL);
        CHECK(check_create_log_both(&rs_realloc2, bh2) == 0);
        CHECK(check_rowset_cleaned_up(&rs_realloc2, 2, 2) == 0);
        CHECK(check_rowset_attached(&rs1) == 0);
        CHECK(check_doc_populated(doc) == 0);
        CHECK(check_doc_root_name(doc, pSysFreeString, L"reloaded") == 0);
        CHECK(HeapFree(heap, 0, rs_realloc2.reentry_realloc_ptr) != 0);
        CHECK(rs_realloc2.rowset_iface.lpVtbl->Release(&rs_realloc2.rowset_iface) == 0 &&
              rs_realloc2.destroyed == 1 && rs_realloc2.ref_underflow == 0);
    }

    /* 5d. Binding retirement during CreateAccessor (call 2) via HeapFree and VirtualFree
     *     (with same-address remap attempt): must fail with E_POINTER, release both accessors
     *     and all 4 COM refs, and preserve rs1 and the reloaded document. */
    {
        HANDLE heap = GetProcessHeap();
        CHECK(heap != NULL);

        GuestRowset rs_hfree;
        DBBINDING64 *bh = (DBBINDING64 *)HeapAlloc(heap, 0, 2u * sizeof(DBBINDING64));
        CHECK(bh != NULL);
        rowset_init(&rs_hfree, 1, 1, 1, 0, S_OK);
        rs_hfree.reentry_on_call = 2;
        rs_hfree.reentry_action = REENTRY_HEAP_FREE_BINDINGS;
        rs_hfree.reentry_bindings = bh;
        init_bindings(bh);

        CHECK(pSetDocumentRowset(doc, &rs_hfree.rowset_iface, bh) == E_POINTER);
        CHECK(rs_hfree.reentry_fired == 1 && rs_hfree.reentry_free_ok != 0);
        CHECK(check_create_log_both(&rs_hfree, bh) == 0);
        CHECK(check_rowset_cleaned_up(&rs_hfree, 2, 2) == 0);
        CHECK(check_rowset_attached(&rs1) == 0);
        CHECK(check_doc_populated(doc) == 0);
        CHECK(check_doc_root_name(doc, pSysFreeString, L"reloaded") == 0);
        CHECK(rs_hfree.rowset_iface.lpVtbl->Release(&rs_hfree.rowset_iface) == 0 &&
              rs_hfree.destroyed == 1 && rs_hfree.ref_underflow == 0);

        GuestRowset rs_vfree;
        DBBINDING64 *bv = (DBBINDING64 *)VirtualAlloc(
            NULL, 0x1000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(bv != NULL);
        rowset_init(&rs_vfree, 1, 1, 1, 0, S_OK);
        rs_vfree.reentry_on_call = 2;
        rs_vfree.reentry_action = REENTRY_VIRTUAL_FREE_BINDINGS;
        rs_vfree.reentry_bindings = bv;
        init_bindings(bv);

        CHECK(pSetDocumentRowset(doc, &rs_vfree.rowset_iface, bv) == E_POINTER);
        CHECK(rs_vfree.reentry_fired == 1 && rs_vfree.reentry_free_ok != 0);
        CHECK(check_create_log_both(&rs_vfree, bv) == 0);
        CHECK(check_rowset_cleaned_up(&rs_vfree, 2, 2) == 0);
        CHECK(check_rowset_attached(&rs1) == 0);
        CHECK(check_doc_populated(doc) == 0);
        CHECK(check_doc_root_name(doc, pSysFreeString, L"reloaded") == 0);
        if (rs_vfree.reentry_remapped_ptr != NULL) {
            CHECK(VirtualFree(rs_vfree.reentry_remapped_ptr, 0, MEM_RELEASE) != 0);
        }
        CHECK(rs_vfree.rowset_iface.lpVtbl->Release(&rs_vfree.rowset_iface) == 0 &&
              rs_vfree.destroyed == 1 && rs_vfree.ref_underflow == 0);
    }

    /* 5e. Final document wrapper Release inside CreateAccessor (call 2):
     *     - Sole document wrapper: fails with E_FAIL, releases both accessors and all 4 COM
     *       refs on the candidate rowset, and cleanly shuts down the previous attachment once
     *       the pinned document drops.
     *     - Document wrapper released while a child element wrapper keeps the document alive:
     *       fails with E_FAIL, tears down the candidate rowset, preserves the previous
     *       attachment until the child element wrapper is released, then shuts it down cleanly. */
    {
        IXMLDOMDocument64 *doc_rel = NULL;
        CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &kIID_IXMLDOMDocument, (void **)&doc_rel) == S_OK);
        CHECK(doc_rel != NULL);

        GuestRowset rs_prev, rs_rel;
        DBBINDING64 bp[2], br[2], orig_r[2];
        rowset_init(&rs_prev, 1, 1, 1, 0, S_OK);
        init_bindings(bp);
        CHECK(pSetDocumentRowset(doc_rel, &rs_prev.rowset_iface, bp) == S_OK);
        CHECK(check_rowset_attached(&rs_prev) == 0);

        rowset_init(&rs_rel, 1, 1, 1, 0, S_OK);
        rs_rel.reentry_on_call = 2;
        rs_rel.reentry_action = REENTRY_RELEASE_DOC;
        rs_rel.reentry_doc = doc_rel;
        init_bindings(br);
        memcpy(orig_r, br, sizeof(orig_r));

        HRESULT hr = pSetDocumentRowset(doc_rel, &rs_rel.rowset_iface, br);
        doc_rel = NULL;
        CHECK(hr == E_FAIL);
        CHECK(rs_rel.reentry_fired == 1 && rs_rel.reentry_release_ret == 0);
        CHECK(check_bindings_mutated(br, orig_r) == 0);
        CHECK(check_create_log_both(&rs_rel, br) == 0);
        CHECK(check_rowset_cleaned_up(&rs_rel, 2, 2) == 0);
        CHECK(check_rowset_cleaned_up(&rs_prev, 2, 2) == 0);
        CHECK(rs_rel.rowset_iface.lpVtbl->Release(&rs_rel.rowset_iface) == 0 &&
              rs_rel.destroyed == 1 && rs_rel.ref_underflow == 0);
        CHECK(rs_prev.rowset_iface.lpVtbl->Release(&rs_prev.rowset_iface) == 0 &&
              rs_prev.destroyed == 1 && rs_prev.ref_underflow == 0);
    }

    {
        IXMLDOMDocument64 *doc_rel = NULL;
        CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &kIID_IXMLDOMDocument, (void **)&doc_rel) == S_OK);
        CHECK(doc_rel != NULL);

        GuestRowset rs_prev, rs_rel;
        DBBINDING64 bp[2], br[2], orig_r[2];
        rowset_init(&rs_prev, 1, 1, 1, 0, S_OK);
        init_bindings(bp);
        CHECK(pSetDocumentRowset(doc_rel, &rs_prev.rowset_iface, bp) == S_OK);
        CHECK(check_rowset_attached(&rs_prev) == 0);

        WCHAR *tag = pSysAllocString(L"keepalive");
        CHECK(tag != NULL);
        IUnknown64 *el = NULL;
        CHECK(doc_rel->lpVtbl->createElement(doc_rel, tag, (void **)&el) == S_OK && el != NULL);
        pSysFreeString(tag);
        CHECK(doc_rel->lpVtbl->appendChild(doc_rel, el, NULL) == S_OK);

        rowset_init(&rs_rel, 1, 1, 1, 0, S_OK);
        rs_rel.reentry_on_call = 2;
        rs_rel.reentry_action = REENTRY_RELEASE_DOC;
        rs_rel.reentry_doc = doc_rel;
        init_bindings(br);
        memcpy(orig_r, br, sizeof(orig_r));

        HRESULT hr = pSetDocumentRowset(doc_rel, &rs_rel.rowset_iface, br);
        doc_rel = NULL;
        CHECK(hr == E_FAIL);
        CHECK(rs_rel.reentry_fired == 1 && rs_rel.reentry_release_ret == 0);
        CHECK(check_bindings_mutated(br, orig_r) == 0);
        CHECK(check_create_log_both(&rs_rel, br) == 0);
        CHECK(check_rowset_cleaned_up(&rs_rel, 2, 2) == 0);
        CHECK(check_rowset_attached(&rs_prev) == 0);

        CHECK(el->lpVtbl->Release(el) == 0);
        el = NULL;
        CHECK(check_rowset_cleaned_up(&rs_prev, 2, 2) == 0);
        CHECK(rs_rel.rowset_iface.lpVtbl->Release(&rs_rel.rowset_iface) == 0 &&
              rs_rel.destroyed == 1 && rs_rel.ref_underflow == 0);
        CHECK(rs_prev.rowset_iface.lpVtbl->Release(&rs_prev.rowset_iface) == 0 &&
              rs_prev.destroyed == 1 && rs_prev.ref_underflow == 0);
    }

    /* 6. Replacing rs1 with rs2 (passing IUnknown* obtained via QI on doc):
     *    shuts down rs1 (releases both accessors & all 4 COM refs), attaches rs2, resets doc. */
    GuestRowset rs2;
    DBBINDING64 b2[2], orig2[2];
    rowset_init(&rs2, 1, 1, 1, 0, S_OK);
    init_bindings(b2);
    memcpy(orig2, b2, sizeof(orig2));

    IUnknown64 *doc_unk = NULL;
    CHECK(doc->lpVtbl->QueryInterface(doc, &kIID_IUnknown, (void **)&doc_unk) == S_OK);
    CHECK(doc_unk != NULL);
    CHECK(pSetDocumentRowset(doc_unk, &rs2.rowset_iface, b2) == S_OK);
    doc_unk->lpVtbl->Release(doc_unk);
    doc_unk = NULL;

    CHECK(rs1.live_accessors == 0 && rs1.valid_release_accessor_calls == 2);
    CHECK(handle_was_released(&rs1, rs1.created_handles[0]));
    CHECK(handle_was_released(&rs1, rs1.created_handles[1]));
    CHECK(rs1.refs == 1 && rs1.rowset_refs == 1 && rs1.change_refs == 0 &&
          rs1.index_refs == 0 && rs1.accessor_refs == 0);
    CHECK(rs1.ref_underflow == 0 && rs1.bad_accessor_state == 0 && rs1.unexpected_paging_calls == 0);

    CHECK(check_bindings_mutated(b2, orig2) == 0);
    CHECK(rs2.refs == 5 && rs2.rowset_refs == 2 && rs2.change_refs == 1 &&
          rs2.index_refs == 1 && rs2.accessor_refs == 1);
    CHECK(rs2.create_accessor_calls == 2 && rs2.live_accessors == 2);
    CHECK(check_doc_empty(doc) == 0);

    /* 7. Releasing the document triggers ExternalRowset shutdown on rs2:
     *    releases both accessors and all 4 COM interfaces. */
    CHECK(doc->lpVtbl->Release(doc) == 0);
    doc = NULL;

    CHECK(rs2.live_accessors == 0 && rs2.valid_release_accessor_calls == 2);
    CHECK(handle_was_released(&rs2, rs2.created_handles[0]));
    CHECK(handle_was_released(&rs2, rs2.created_handles[1]));
    CHECK(rs2.refs == 1 && rs2.rowset_refs == 1 && rs2.change_refs == 0 &&
          rs2.index_refs == 0 && rs2.accessor_refs == 0);
    CHECK(rs2.ref_underflow == 0 && rs2.bad_accessor_state == 0 && rs2.unexpected_paging_calls == 0);

    /* Final caller release of both guest rowsets and class factory. */
    CHECK(rs1.rowset_iface.lpVtbl->Release(&rs1.rowset_iface) == 0 && rs1.destroyed == 1);
    CHECK(rs2.rowset_iface.lpVtbl->Release(&rs2.rowset_iface) == 0 && rs2.destroyed == 1);
    CHECK(rs1.ref_underflow == 0 && rs2.ref_underflow == 0);
    cf->lpVtbl->Release(cf);
    cf = NULL;

    puts("PASS zero_rowset662");
    return 0;
}
