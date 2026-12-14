// Dynamic Win64 guest checks for windows.storage.dll:
// - CRegFolder_CreateInstance (Win11 #130, RVA 0x2765A0)
// - CRegFolder_CreateAndInit  (Win11 #129, RVA 0x243980)
// - CViewSettings_CreateInstance (Win11 #143, RVA 0x1D2200)
// - GetInfoForFileInUse       (Win11 #945, RVA 0x3EE8D0, named + ordinal #945)
// (CPrivateProfileCache_Save #127 is intentionally omitted: Explorer-only
//  void internal shared-memory cache routine with no guest-local positive route.)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_GUARD_STRIDE                  0x4000u
#define G_KEY_READ_WRITE                0x0002001Fu

#define G_S_OK                          ((HRESULT)0x00000000L)
#define G_S_FALSE                       ((HRESULT)0x00000001L)
#define G_E_NOTIMPL                     ((HRESULT)0x80004001L)
#define G_E_NOINTERFACE                 ((HRESULT)0x80004002L)
#define G_E_POINTER                     ((HRESULT)0x80004003L)
#define G_E_FAIL                        ((HRESULT)0x80004005L)
#define G_E_UNEXPECTED                  ((HRESULT)0x8000FFFFL)
#define G_E_INVALIDARG                  ((HRESULT)0x80070057L)
#define G_INTSAFE_E_ARITHMETIC_OVERFLOW ((HRESULT)0x80070216L)

#define G_SHCONTF_FOLDERS               0x0020u
#define G_SHGDN_FORPARSING              0x8000u
#define G_FLVM_DETAILS                  1
#define G_FLVM_ICONS                    3
#define G_FLVM_LIST                     4
#define G_VSCE_VIEWMODE                 0x0001u
#define G_VSCE_ICONSIZE                 0x0002u
#define G_VSCE_FOLDERFLAGS              0x0010u
#define G_CM_MASK_WIDTH                 0x0001u
#define G_CM_MASK_NAME                  0x0008u
#define G_CM_MASK_STATE                 0x0010u
#define G_CM_STATE_VISIBLE              0x0001u
#define G_CM_ENUM_VISIBLE               2u
#define G_FUT_GENERIC                   2u
#define G_OF_CAP_CANSWITCHTO            1u
#define G_ROTFLAGS_KEEPALIVE            1u

typedef struct G_PROPERTYKEY {
    GUID fmtid;
    DWORD pid;
} G_PROPERTYKEY;

typedef struct G_CM_COLUMNINFO {
    DWORD cbSize;
    DWORD dwMask;
    DWORD dwState;
    UINT uWidth;
    UINT uDefaultWidth;
    UINT uIdealWidth;
    WCHAR wszName[80];
} G_CM_COLUMNINFO;

typedef struct G_REQREGITEM {
    const GUID *pclsid;
    UINT uNameID;
    UINT _pad0;
    LPCWSTR pszIconFile;
    int iDefIcon;
    BYTE bOrder;
    BYTE _pad1[3];
    DWORD dwAttributes;
    DWORD _pad2;
    LPCWSTR pszPolicy;
} G_REQREGITEM;

typedef struct G_REGITEMSINFO {
    LPCWSTR pszRegPath;
    void *pfnCreate;
    BYTE bFlags;
    BYTE _pad0[3];
    int iOrder;
    DWORD dwSortAttrib;
    int iReqItems;
    const G_REQREGITEM *pReqItems;
    DWORD dwFlags;
    DWORD _pad1;
    LPCWSTR pszPrefix;
    DWORD cbPadding;
    BYTE bFlagsLegacy;
    BYTE _pad2[3];
    const GUID *pRequiredDelegates;
    DWORD cRequiredDelegates;
    DWORD _pad3;
} G_REGITEMSINFO;

typedef struct G_VARIANT {
    WORD vt;
    WORD wReserved1;
    WORD wReserved2;
    WORD wReserved3;
    uint64_t val0;
    uint64_t val1;
} G_VARIANT;

typedef char assert_cm_columninfo_size[(sizeof(G_CM_COLUMNINFO) == 0xB8) ? 1 : -1];
typedef char assert_reqregitem_size[(sizeof(G_REQREGITEM) == 0x30) ? 1 : -1];
typedef char assert_regitemsinfo_size[(sizeof(G_REGITEMSINFO) == 0x50) ? 1 : -1];
typedef char assert_variant_size[(sizeof(G_VARIANT) == 24) ? 1 : -1];

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishellfolder = {
    0x000214E6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishellfolder2 = {
    0x93F2F68Cu, 0x1D1Bu, 0x11D3u, {0xA3, 0x0E, 0x00, 0xC0, 0x4F, 0x79, 0xAB, 0xD1}};
static const GUID k_iid_iregitemfolder = {
    0x94727DE2u, 0xB2EDu, 0x41B5u, {0x9E, 0xB5, 0x09, 0x39, 0xEA, 0x9D, 0x0E, 0xFC}};
static const GUID k_iid_iviewsettings = {
    0x782E7A6Eu, 0x99A8u, 0x46E8u, {0xBB, 0x94, 0x89, 0x6E, 0xDE, 0x4F, 0x22, 0xE2}};
static const GUID k_iid_icolumnmanager = {
    0xD8EC27BBu, 0x3F3Bu, 0x4042u, {0xB1, 0x0A, 0x4A, 0xCF, 0xD9, 0x24, 0xD4, 0x53}};
static const GUID k_iid_iobjectwithsite = {
    0xFC4801A3u, 0x2BA9u, 0x11CFu, {0xA2, 0x29, 0x00, 0xAA, 0x00, 0x3D, 0x73, 0x52}};
static const GUID k_iid_iobjectprovider = {
    0xA6087428u, 0x3BE3u, 0x4D73u, {0xB3, 0x08, 0x7C, 0x04, 0xA5, 0x40, 0xBF, 0x1A}};
static const GUID k_iid_ipersistfolder = {
    0x000214EAu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iviewsettingseventsink = {
    0xC9020956u, 0xE1B1u, 0x4AE2u, {0xA1, 0xC1, 0xF7, 0x4D, 0x58, 0x25, 0xEC, 0x01}};
static const GUID k_iid_ipropertykeystore = {
    0x75BD59AAu, 0xF23Bu, 0x4963u, {0xAB, 0xA4, 0x0B, 0x35, 0x57, 0x52, 0xA9, 0x1B}};
static const GUID k_iid_isortcolumnarray = {
    0x6DFC60FBu, 0xF2E9u, 0x459Bu, {0xBE, 0xB5, 0x28, 0x8F, 0x1A, 0x7C, 0x7D, 0x54}};
static const GUID k_iid_ipropertybag = {
    0x55272A00u, 0x42CBu, 0x11CEu, {0x81, 0x35, 0x00, 0xAA, 0x00, 0x4B, 0xB8, 0x51}};
static const GUID k_oid_propertyinfo = {
    0x94987089u, 0x9AE7u, 0x4590u, {0x88, 0x57, 0xDC, 0x05, 0x1D, 0xA5, 0xC7, 0x47}};
static const GUID k_iid_ishellitem = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ifileisinuse = {
    0x64A1CBF0u, 0x3A1Au, 0x4461u, {0x91, 0x58, 0x37, 0x69, 0x69, 0x69, 0x39, 0x50}};
static const GUID k_iid_ioleobject = {
    0x00000112u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iolewindow = {
    0x00000114u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};

static const G_PROPERTYKEY k_pkey_name = {
    {0xB725F130u, 0x47EFu, 0x101Au, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}}, 10u};

typedef HRESULT (WINAPI *pfn_CRegFolder_CreateInstance)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_CRegFolder_CreateAndInit)(const G_REGITEMSINFO *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_CViewSettings_CreateInstance)(void *, void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_GetInfoForFileInUse)(void *, void **);

typedef LONG    (WINAPI *pfn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *pfn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *pfn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *pfn_RegCloseKey)(HKEY);

typedef HRESULT (WINAPI *pfn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *pfn_CoUninitialize)(void);
typedef void    (WINAPI *pfn_CoTaskMemFree)(void *);
typedef void *  (WINAPI *pfn_CoTaskMemAlloc)(size_t);
typedef HRESULT (WINAPI *pfn_GetRunningObjectTable)(DWORD, void **);
typedef HRESULT (WINAPI *pfn_CreateFileMoniker)(LPCWSTR, void **);
typedef HRESULT (WINAPI *pfn_SHCreateItemFromParsingName)(LPCWSTR, void *, const GUID *, void **);
typedef void    (WINAPI *pfn_ILFree)(void *);
typedef void *  (WINAPI *pfn_ILClone)(const void *);

static pfn_CoTaskMemAlloc g_CoTaskMemAlloc = NULL;
static pfn_CoTaskMemFree g_CoTaskMemFree = NULL;
static pfn_ILClone g_ILClone = NULL;

static inline void **vtbl_of(void *obj) { return *(void ***)obj; }

static HRESULT call_qi(void *o, const GUID *iid, void **out) {
    return ((HRESULT (WINAPI *)(void *, const GUID *, void **))vtbl_of(o)[0])(o, iid, out);
}
static ULONG call_addref(void *o) {
    return ((ULONG (WINAPI *)(void *))vtbl_of(o)[1])(o);
}
static ULONG call_release(void *o) {
    return ((ULONG (WINAPI *)(void *))vtbl_of(o)[2])(o);
}

static int reg_write_sz(
    pfn_RegCreateKeyExW pCreate, pfn_RegSetValueExW pSet, pfn_RegCloseKey pClose,
    HKEY hive, LPCWSTR sub, LPCWSTR name, LPCWSTR val
) {
    HKEY hk = NULL;
    if (pCreate(hive, sub, 0u, NULL, 0u, G_KEY_READ_WRITE, NULL, &hk, NULL) != ERROR_SUCCESS)
        return 0;
    DWORD cb = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    LONG rc = pSet(hk, name, 0u, REG_SZ, (const BYTE *)val, cb);
    pClose(hk);
    return rc == ERROR_SUCCESS;
}

static int reg_write_dword(
    pfn_RegCreateKeyExW pCreate, pfn_RegSetValueExW pSet, pfn_RegCloseKey pClose,
    HKEY hive, LPCWSTR sub, LPCWSTR name, DWORD val
) {
    HKEY hk = NULL;
    if (pCreate(hive, sub, 0u, NULL, 0u, G_KEY_READ_WRITE, NULL, &hk, NULL) != ERROR_SUCCESS)
        return 0;
    LONG rc = pSet(hk, name, 0u, REG_DWORD, (const BYTE *)&val, sizeof(DWORD));
    pClose(hk);
    return rc == ERROR_SUCCESS;
}

// ---------------------------------------------------------------------------
// Guest outer IShellFolder2 for CRegFolder aggregation tests
// ---------------------------------------------------------------------------

typedef struct guest_outer_folder {
    void **vtbl;
    LONG refs;
    int expose_sf2;
    int parse_calls;
    void *inner_unk;
} guest_outer_folder;

static HRESULT WINAPI outer_qi(void *self, const GUID *riid, void **ppv) {
    guest_outer_folder *o = (guest_outer_folder *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_POINTER;
    if (memcmp(riid, &k_iid_iunknown, sizeof(GUID)) == 0 ||
        (o->expose_sf2 && (memcmp(riid, &k_iid_ishellfolder, sizeof(GUID)) == 0 ||
                           memcmp(riid, &k_iid_ishellfolder2, sizeof(GUID)) == 0))) {
        o->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI outer_addref(void *self) {
    return (ULONG)(++((guest_outer_folder *)self)->refs);
}
static ULONG WINAPI outer_release(void *self) {
    return (ULONG)(--((guest_outer_folder *)self)->refs);
}
static HRESULT WINAPI outer_parse(
    void *self, void *hwnd, void *pbc, LPWSTR name, DWORD *eaten, void **ppidl, DWORD *attr
) {
    guest_outer_folder *o = (guest_outer_folder *)self;
    (void)hwnd; (void)pbc; (void)name; (void)eaten; (void)attr;
    o->parse_calls++;
    static const BYTE sample[6] = {4, 0, 0x32, 0x01, 0, 0};
    *ppidl = g_ILClone(sample);
    return *ppidl ? G_S_OK : G_E_FAIL;
}
static HRESULT WINAPI outer_enum(void *self, void *hwnd, DWORD flags, void **ppenum) {
    (void)self; (void)hwnd; (void)flags;
    *ppenum = NULL;
    return G_S_FALSE;
}
static HRESULT WINAPI outer_notimpl(void *self) {
    (void)self;
    return G_E_NOTIMPL;
}

static void *g_outer_vtbl[20] = {
    (void *)outer_qi, (void *)outer_addref, (void *)outer_release,
    (void *)outer_parse, (void *)outer_enum,
    (void *)outer_notimpl, (void *)outer_notimpl, (void *)outer_notimpl,
    (void *)outer_notimpl, (void *)outer_notimpl, (void *)outer_notimpl,
    (void *)outer_notimpl, (void *)outer_notimpl, (void *)outer_notimpl,
    (void *)outer_notimpl, (void *)outer_notimpl, (void *)outer_notimpl,
    (void *)outer_notimpl, (void *)outer_notimpl, (void *)outer_notimpl
};

// ---------------------------------------------------------------------------
// Guest reentrant IViewSettingsEventSink + IPropertyBag for CViewSettings tests
// ---------------------------------------------------------------------------

typedef struct guest_vs_sink {
    void **vtbl;
    LONG refs;
    int calls;
    DWORD last_flags;
    int reentered_mode;
    void *vs_ptr;
} guest_vs_sink;

static HRESULT WINAPI sink_qi(void *self, const GUID *riid, void **ppv) {
    guest_vs_sink *s = (guest_vs_sink *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (riid && (memcmp(riid, &k_iid_iunknown, sizeof(GUID)) == 0 ||
                 memcmp(riid, &k_iid_iviewsettingseventsink, sizeof(GUID)) == 0)) {
        s->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI sink_addref(void *self) { return (ULONG)(++((guest_vs_sink *)self)->refs); }
static ULONG WINAPI sink_release(void *self) { return (ULONG)(--((guest_vs_sink *)self)->refs); }
static HRESULT WINAPI sink_on_change(void *self, DWORD flags) {
    guest_vs_sink *s = (guest_vs_sink *)self;
    s->calls++;
    s->last_flags = flags;
    if (s->vs_ptr) {
        int mode = -1;
        typedef HRESULT (WINAPI *pfn_get_mode)(void *, int *);
        if (((pfn_get_mode)vtbl_of(s->vs_ptr)[5])(s->vs_ptr, &mode) == G_S_OK) {
            s->reentered_mode = mode;
        }
    }
    return G_S_OK;
}
static void *g_sink_vtbl[4] = {
    (void *)sink_qi, (void *)sink_addref, (void *)sink_release, (void *)sink_on_change
};

typedef struct guest_prop_bag {
    void **vtbl;
    LONG refs;
    DWORD logical_mode;
    DWORD fflags;
    DWORD icon_size;
    int has_lvm;
    int has_fflags;
    int has_icon;
} guest_prop_bag;

static HRESULT WINAPI bag_qi(void *self, const GUID *riid, void **ppv) {
    guest_prop_bag *b = (guest_prop_bag *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (riid && (memcmp(riid, &k_iid_iunknown, sizeof(GUID)) == 0 ||
                 memcmp(riid, &k_iid_ipropertybag, sizeof(GUID)) == 0)) {
        b->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI bag_addref(void *self) { return (ULONG)(++((guest_prop_bag *)self)->refs); }
static ULONG WINAPI bag_release(void *self) { return (ULONG)(--((guest_prop_bag *)self)->refs); }
static HRESULT WINAPI bag_read(void *self, LPCWSTR name, G_VARIANT *var, void *errlog) {
    guest_prop_bag *b = (guest_prop_bag *)self;
    (void)errlog;
    if (!name || !var) return G_E_POINTER;
    var->vt = 19u; // VT_UI4
    if (wcscmp(name, L"LogicalViewMode") == 0 && b->has_lvm) {
        var->val0 = b->logical_mode;
        return G_S_OK;
    }
    if (wcscmp(name, L"FFlags") == 0 && b->has_fflags) {
        var->val0 = b->fflags;
        return G_S_OK;
    }
    if (wcscmp(name, L"IconSize") == 0 && b->has_icon) {
        var->val0 = b->icon_size;
        return G_S_OK;
    }
    return G_E_INVALIDARG;
}
static HRESULT WINAPI bag_write(void *self, LPCWSTR name, const G_VARIANT *var) {
    guest_prop_bag *b = (guest_prop_bag *)self;
    if (!name || !var) return G_E_POINTER;
    if (wcscmp(name, L"LogicalViewMode") == 0) {
        b->logical_mode = (DWORD)var->val0;
        b->has_lvm = 1;
    } else if (wcscmp(name, L"FFlags") == 0) {
        b->fflags = (DWORD)var->val0;
        b->has_fflags = 1;
    } else if (wcscmp(name, L"IconSize") == 0) {
        b->icon_size = (DWORD)var->val0;
        b->has_icon = 1;
    }
    return G_S_OK;
}
static void *g_bag_vtbl[5] = {
    (void *)bag_qi, (void *)bag_addref, (void *)bag_release, (void *)bag_read, (void *)bag_write
};

// ---------------------------------------------------------------------------
// Guest IFileIsInUse and IOleObject+IOleWindow for GetInfoForFileInUse tests
// ---------------------------------------------------------------------------

typedef struct guest_direct_fiu {
    void **vtbl;
    LONG refs;
} guest_direct_fiu;

static HRESULT WINAPI dfiu_qi(void *self, const GUID *riid, void **ppv) {
    guest_direct_fiu *d = (guest_direct_fiu *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (riid && (memcmp(riid, &k_iid_iunknown, sizeof(GUID)) == 0 ||
                 memcmp(riid, &k_iid_ifileisinuse, sizeof(GUID)) == 0)) {
        d->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI dfiu_addref(void *self) { return (ULONG)(++((guest_direct_fiu *)self)->refs); }
static ULONG WINAPI dfiu_release(void *self) { return (ULONG)(--((guest_direct_fiu *)self)->refs); }
static HRESULT WINAPI dfiu_get_app(void *self, LPWSTR *out) {
    (void)self;
    static const WCHAR k_name[] = L"GuestDirectApp";
    WCHAR *buf = (WCHAR *)g_CoTaskMemAlloc(sizeof(k_name));
    if (!buf) return G_E_FAIL;
    memcpy(buf, k_name, sizeof(k_name));
    *out = buf;
    return G_S_OK;
}
static HRESULT WINAPI dfiu_get_usage(void *self, DWORD *pfut) { (void)self; *pfut = 1u; return G_S_OK; }
static HRESULT WINAPI dfiu_get_caps(void *self, DWORD *pcaps) { (void)self; *pcaps = 3u; return G_S_OK; }
static HRESULT WINAPI dfiu_get_hwnd(void *self, HWND *phwnd) { (void)self; *phwnd = (HWND)(uintptr_t)0x2468u; return G_S_OK; }
static HRESULT WINAPI dfiu_close(void *self) { (void)self; return G_S_OK; }
static void *g_dfiu_vtbl[8] = {
    (void *)dfiu_qi, (void *)dfiu_addref, (void *)dfiu_release,
    (void *)dfiu_get_app, (void *)dfiu_get_usage, (void *)dfiu_get_caps,
    (void *)dfiu_get_hwnd, (void *)dfiu_close
};

typedef struct guest_ole_obj {
    void **vtbl_ole;
    void **vtbl_win;
    LONG refs;
    GUID clsid;
    HWND hwnd;
} guest_ole_obj;

static HRESULT WINAPI gole_qi(void *self, const GUID *riid, void **ppv) {
    guest_ole_obj *o = (guest_ole_obj *)self;
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_POINTER;
    if (memcmp(riid, &k_iid_iunknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &k_iid_ioleobject, sizeof(GUID)) == 0) {
        o->refs++;
        *ppv = &o->vtbl_ole;
        return G_S_OK;
    }
    if (memcmp(riid, &k_iid_iolewindow, sizeof(GUID)) == 0) {
        o->refs++;
        *ppv = &o->vtbl_win;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}
static ULONG WINAPI gole_addref(void *self) { return (ULONG)(++((guest_ole_obj *)self)->refs); }
static ULONG WINAPI gole_release(void *self) { return (ULONG)(--((guest_ole_obj *)self)->refs); }
static HRESULT WINAPI gole_get_clsid(void *self, GUID *out) {
    *out = ((guest_ole_obj *)self)->clsid;
    return G_S_OK;
}
static HRESULT WINAPI gole_notimpl(void *self) { (void)self; return G_E_NOTIMPL; }

static HRESULT WINAPI gwin_qi(void *self, const GUID *riid, void **ppv) {
    guest_ole_obj *o = (guest_ole_obj *)((BYTE *)self - offsetof(guest_ole_obj, vtbl_win));
    return gole_qi(o, riid, ppv);
}
static ULONG WINAPI gwin_addref(void *self) {
    guest_ole_obj *o = (guest_ole_obj *)((BYTE *)self - offsetof(guest_ole_obj, vtbl_win));
    return gole_addref(o);
}
static ULONG WINAPI gwin_release(void *self) {
    guest_ole_obj *o = (guest_ole_obj *)((BYTE *)self - offsetof(guest_ole_obj, vtbl_win));
    return gole_release(o);
}
static HRESULT WINAPI gwin_get_window(void *self, HWND *phwnd) {
    guest_ole_obj *o = (guest_ole_obj *)((BYTE *)self - offsetof(guest_ole_obj, vtbl_win));
    *phwnd = o->hwnd;
    return G_S_OK;
}

static void *g_ole_vtbl[16] = {
    (void *)gole_qi, (void *)gole_addref, (void *)gole_release,
    (void *)gole_notimpl, (void *)gole_notimpl, (void *)gole_notimpl,
    (void *)gole_notimpl, (void *)gole_notimpl, (void *)gole_notimpl,
    (void *)gole_notimpl, (void *)gole_notimpl, (void *)gole_notimpl,
    (void *)gole_notimpl, (void *)gole_notimpl, (void *)gole_notimpl,
    (void *)gole_get_clsid
};
static void *g_win_vtbl[4] = {
    (void *)gwin_qi, (void *)gwin_addref, (void *)gwin_release, (void *)gwin_get_window
};

int main(void) {
    HMODULE storage = LoadLibraryW(L"windows.storage.dll");
    HMODULE advapi  = LoadLibraryW(L"advapi32.dll");
    HMODULE ole32   = LoadLibraryW(L"ole32.dll");
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    CHECK(storage && advapi && ole32 && shell32);

    GET(storage, pfn_CRegFolder_CreateInstance, CRegFolder_CreateInstance);
    GET(storage, pfn_CRegFolder_CreateAndInit, CRegFolder_CreateAndInit);
    GET(storage, pfn_CViewSettings_CreateInstance, CViewSettings_CreateInstance);
    GET(storage, pfn_GetInfoForFileInUse, GetInfoForFileInUse);
    pfn_GetInfoForFileInUse pGetInfoOrd945 =
        (pfn_GetInfoForFileInUse)(void *)GetProcAddress(storage, MAKEINTRESOURCEA(945));
    CHECK(pGetInfoOrd945 != NULL && pGetInfoOrd945 == pGetInfoForFileInUse);

    GET(advapi, pfn_RegCreateKeyExW, RegCreateKeyExW);
    GET(advapi, pfn_RegSetValueExW, RegSetValueExW);
    GET(advapi, pfn_RegDeleteTreeW, RegDeleteTreeW);
    GET(advapi, pfn_RegCloseKey, RegCloseKey);

    GET(ole32, pfn_CoInitializeEx, CoInitializeEx);
    GET(ole32, pfn_CoUninitialize, CoUninitialize);
    GET(ole32, pfn_CoTaskMemAlloc, CoTaskMemAlloc);
    GET(ole32, pfn_CoTaskMemFree, CoTaskMemFree);
    GET(ole32, pfn_GetRunningObjectTable, GetRunningObjectTable);
    GET(ole32, pfn_CreateFileMoniker, CreateFileMoniker);

    GET(shell32, pfn_SHCreateItemFromParsingName, SHCreateItemFromParsingName);
    GET(shell32, pfn_ILFree, ILFree);
    GET(shell32, pfn_ILClone, ILClone);
    g_CoTaskMemAlloc = pCoTaskMemAlloc;
    g_CoTaskMemFree  = pCoTaskMemFree;
    g_ILClone        = pILClone;

    // Two-page guard allocation (0x4000 stride): page 0 RW, page 1 NOACCESS.
    BYTE *guard_pages = (BYTE *)VirtualAlloc(
        NULL, G_GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0u;
    BYTE *boundary = guard_pages + G_GUARD_STRIDE;
    CHECK(VirtualProtect(boundary, G_GUARD_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // =========================================================================
    // Section A: CRegFolder_CreateInstance & CRegFolder_CreateAndInit
    // =========================================================================
    LPCWSTR reg_root = L"Software\\PortFactoryGuestTest\\ZeroFiles124";
    LPCWSTR ns_path  = L"Software\\PortFactoryGuestTest\\ZeroFiles124\\RegNS";
    LPCWSTR clsid_reg_key = L"Software\\Classes\\CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF11}";
    pRegDeleteTreeW(HKEY_CURRENT_USER, reg_root);
    pRegDeleteTreeW(HKEY_CURRENT_USER, clsid_reg_key);

    void *out = (void *)(uintptr_t)0x1234u;
    CHECK(pCRegFolder_CreateInstance(NULL, &k_iid_iunknown, NULL) == G_E_POINTER);
    CHECK(pCRegFolder_CreateInstance(NULL, &k_iid_iunknown, (void **)(void *)(boundary - 4)) == G_E_POINTER);
    CHECK(pCRegFolder_CreateInstance(NULL, (const GUID *)(const void *)(boundary - 8), &out) == G_E_POINTER);
    CHECK(out == NULL);
    CHECK(pCRegFolder_CreateInstance(NULL, &k_iid_iunknown, &out) == G_E_FAIL);

    guest_outer_folder outer_bad = { g_outer_vtbl, 1, 0, 0, NULL };
    CHECK(pCRegFolder_CreateInstance(&outer_bad, &k_iid_iunknown, &out) == G_E_NOINTERFACE);
    CHECK(outer_bad.refs == 1);

    guest_outer_folder outer = { g_outer_vtbl, 1, 1, 0, NULL };
    CHECK(pCRegFolder_CreateInstance(&outer, &k_iid_ishellfolder2, &out) == G_E_FAIL);

    static const GUID k_clsid_reg = {
        0x11223344u, 0x5566u, 0x7788u, {0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x11}};
    static const GUID k_clsid_req = {
        0x22334455u, 0x6677u, 0x8899u, {0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x02, 0x22}};

    CHECK(reg_write_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_CURRENT_USER,
        L"Software\\PortFactoryGuestTest\\ZeroFiles124\\RegNS\\{11223344-5566-7788-99AA-BBCCDDEEFF11}",
        NULL, L"GuestNSItem"));
    CHECK(reg_write_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_CURRENT_USER, clsid_reg_key, NULL, L"GuestFriendlyRegItem"));
    CHECK(reg_write_dword(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_CURRENT_USER,
        L"Software\\Classes\\CLSID\\{11223344-5566-7788-99AA-BBCCDDEEFF11}\\ShellFolder",
        L"Attributes", 0x20000044u));

    G_REQREGITEM req_item;
    memset(&req_item, 0, sizeof(req_item));
    req_item.pclsid = &k_clsid_req;
    req_item.bOrder = 0x30u;
    req_item.dwAttributes = 0x20000008u;

    G_REGITEMSINFO rii;
    memset(&rii, 0, sizeof(rii));
    rii.pszRegPath = ns_path;
    rii.bFlags = 0x1Fu;
    rii.iOrder = 1;
    rii.iReqItems = 1;
    rii.pReqItems = &req_item;
    rii.dwFlags = 3u; // invalid per retail 0x18012F842
    rii.pszPrefix = L"::";

    CHECK(pCRegFolder_CreateAndInit(&rii, &outer, &k_iid_iunknown, &out) == G_E_INVALIDARG);
    CHECK(pCRegFolder_CreateAndInit((const G_REGITEMSINFO *)(const void *)(boundary - 16), &outer, &k_iid_iunknown, &out) == G_E_POINTER);

    rii.dwFlags = 1u;
    rii.iReqItems = -1;
    CHECK(pCRegFolder_CreateAndInit(&rii, &outer, &k_iid_iunknown, &out) == G_INTSAFE_E_ARITHMETIC_OVERFLOW);
    rii.iReqItems = 1;

    // Unsupported custom creator callback & required delegates must be rejected honestly.
    rii.pfnCreate = (void *)(uintptr_t)outer_notimpl;
    CHECK(pCRegFolder_CreateAndInit(&rii, &outer, &k_iid_iunknown, &out) == G_E_NOTIMPL && out == NULL);
    rii.pfnCreate = NULL;
    rii.cRequiredDelegates = 1u;
    rii.pRequiredDelegates = (const GUID *)(const void *)(boundary - 8);
    CHECK(pCRegFolder_CreateAndInit(&rii, &outer, &k_iid_iunknown, &out) == G_E_POINTER && out == NULL);
    rii.pRequiredDelegates = &k_clsid_req;
    CHECK(pCRegFolder_CreateAndInit(&rii, &outer, &k_iid_iunknown, &out) == G_E_NOTIMPL && out == NULL);
    rii.pRequiredDelegates = NULL;
    rii.cRequiredDelegates = 0u;

    // Positive unaligned creation.
    BYTE unaligned[96];
    memset(unaligned, 0, sizeof(unaligned));
    memcpy(unaligned + 1, &k_iid_iunknown, sizeof(GUID));
    CHECK(pCRegFolder_CreateAndInit(
        &rii, &outer,
        (const GUID *)(const void *)(unaligned + 1),
        (void **)(void *)(unaligned + 19)) == G_S_OK);
    void *rf_inner = NULL;
    memcpy(&rf_inner, unaligned + 19, sizeof(void *));
    CHECK(rf_inner != NULL && outer.refs == 1);

    void *rf_sf2 = NULL;
    CHECK(call_qi(rf_inner, &k_iid_ishellfolder2, &rf_sf2) == G_S_OK);
    CHECK(rf_sf2 != NULL && outer.refs == 2);

    // EnumObjects -> yields req_item + registry item IDLREGITEMs.
    typedef HRESULT (WINAPI *pfn_sf_enum)(void *, void *, DWORD, void **);
    typedef HRESULT (WINAPI *pfn_enum_next)(void *, DWORD, void **, DWORD *);
    typedef HRESULT (WINAPI *pfn_sf_get_name)(void *, const void *, DWORD, void *);
    typedef HRESULT (WINAPI *pfn_sf_get_attr)(void *, UINT, const void **, DWORD *);
    typedef HRESULT (WINAPI *pfn_sf_cmp)(void *, intptr_t, const void *, const void *);
    typedef HRESULT (WINAPI *pfn_sf_parse)(void *, void *, void *, LPWSTR, DWORD *, void **, DWORD *);

    void *rf_enum = NULL;
    CHECK(((pfn_sf_enum)vtbl_of(rf_sf2)[4])(rf_sf2, NULL, G_SHCONTF_FOLDERS, &rf_enum) == G_S_OK);
    void *pidls[4] = {NULL, NULL, NULL, NULL};
    DWORD fetched = 0u;
    CHECK(((pfn_enum_next)vtbl_of(rf_enum)[3])(rf_enum, 4u, pidls, &fetched) == G_S_FALSE);
    CHECK(fetched == 2u && pidls[0] != NULL && pidls[1] != NULL);
    CHECK(*(const WORD *)pidls[0] == 0x14u && ((const BYTE *)pidls[0])[2] == 0x1Fu && ((const BYTE *)pidls[0])[3] == 0x30u);
    CHECK(memcmp((const BYTE *)pidls[0] + 4, &k_clsid_req, sizeof(GUID)) == 0);
    CHECK(memcmp((const BYTE *)pidls[1] + 4, &k_clsid_reg, sizeof(GUID)) == 0);

    BYTE strret[272];
    memset(strret, 0, sizeof(strret));
    CHECK(((pfn_sf_get_name)vtbl_of(rf_sf2)[11])(rf_sf2, pidls[1], 0u, strret) == G_S_OK);
    LPWSTR disp_name = NULL;
    memcpy(&disp_name, strret + 8, sizeof(LPWSTR));
    CHECK(disp_name != NULL && wcscmp(disp_name, L"GuestFriendlyRegItem") == 0);
    pCoTaskMemFree(disp_name);

    DWORD attrs = 0xFFFFFFFFu;
    const void *p1 = pidls[1];
    CHECK(((pfn_sf_get_attr)vtbl_of(rf_sf2)[9])(rf_sf2, 1u, &p1, &attrs) == G_S_OK);
    CHECK(attrs == 0x20000044u);

    CHECK(((pfn_sf_cmp)vtbl_of(rf_sf2)[7])(rf_sf2, 0, pidls[0], pidls[0]) == 0);
    CHECK(((pfn_sf_cmp)vtbl_of(rf_sf2)[7])(rf_sf2, 0, pidls[0], pidls[1]) == 0x0000FFFF);

    WCHAR parse_reg[] = L"::{11223344-5566-7788-99AA-BBCCDDEEFF11}";
    void *parsed = NULL;
    DWORD eaten = 0u;
    CHECK(((pfn_sf_parse)vtbl_of(rf_sf2)[3])(rf_sf2, NULL, NULL, parse_reg, &eaten, &parsed, NULL) == G_S_OK);
    CHECK(parsed != NULL && ((pfn_sf_cmp)vtbl_of(rf_sf2)[7])(rf_sf2, 0, parsed, pidls[1]) == 0);
    pILFree(parsed);

    WCHAR parse_plain[] = L"delegate_me.txt";
    void *parsed_outer = NULL;
    CHECK(((pfn_sf_parse)vtbl_of(rf_sf2)[3])(rf_sf2, NULL, NULL, parse_plain, NULL, &parsed_outer, NULL) == G_S_OK);
    CHECK(outer.parse_calls == 1 && parsed_outer != NULL);
    pILFree(parsed_outer);

    pILFree(pidls[0]);
    pILFree(pidls[1]);
    CHECK(call_release(rf_enum) == 0u);

    // Also test CRegFolder_CreateInstance + IRegItemFolder::Initialize + FirstShotQI +
    // unsupported SetDelegateCreator + forged header rejection.
    void *rf_inner2 = NULL;
    CHECK(pCRegFolder_CreateInstance(&outer, &k_iid_iunknown, &rf_inner2) == G_S_OK);
    void *rf_reg = NULL;
    CHECK(call_qi(rf_inner2, &k_iid_iregitemfolder, &rf_reg) == G_S_OK);
    CHECK(((HRESULT (WINAPI *)(void *, const G_REGITEMSINFO *))vtbl_of(rf_reg)[3])(rf_reg, &rii) == G_S_OK);
    CHECK(((HRESULT (WINAPI *)(void *, void *))vtbl_of(rf_reg)[5])(rf_reg, &outer_bad) == G_E_NOTIMPL);
    CHECK(outer_bad.refs == 1);
    void *fsqi_sf = NULL;
    CHECK(((HRESULT (WINAPI *)(void *, const GUID *, void **))vtbl_of(rf_reg)[4])(rf_reg, &k_iid_ishellfolder, &fsqi_sf) == G_S_OK);
    CHECK(fsqi_sf != NULL);

    // Forged stack copy of CRegFolder header must be rejected.
    void *forged_rf[5];
    memcpy(forged_rf, rf_inner2, sizeof(forged_rf));
    void *forged_out = (void *)(uintptr_t)1u;
    CHECK(call_addref(&forged_rf[0]) == 0u);
    CHECK(call_release(&forged_rf[0]) == 0u);
    CHECK(call_qi(&forged_rf[0], &k_iid_iunknown, &forged_out) == G_E_POINTER && forged_out == NULL);
    CHECK(call_addref(&forged_rf[1]) == 0u);
    CHECK(call_release(&forged_rf[1]) == 0u);

    CHECK(call_release(fsqi_sf) == 3u);
    CHECK(call_release(rf_reg) == 2u);
    CHECK(call_release(rf_inner2) == 0u);

    CHECK(call_release(rf_sf2) == 1u);
    CHECK(call_release(rf_inner) == 0u);
    CHECK(outer.refs == 1);

    // =========================================================================
    // Section B: CViewSettings_CreateInstance
    // =========================================================================
    void *vs = NULL;
    CHECK(pCViewSettings_CreateInstance(NULL, NULL, NULL, &k_iid_iviewsettings, NULL) == G_E_POINTER);
    CHECK(pCViewSettings_CreateInstance(NULL, NULL, NULL, &k_iid_iviewsettings, (void **)(void *)(boundary - 4)) == G_E_POINTER);
    CHECK(pCViewSettings_CreateInstance(NULL, NULL, NULL, (const GUID *)(const void *)(boundary - 8), &vs) == G_E_POINTER);
    // Reject unsupported psfvcb / pif delegates and non-IShellFolder2 psf.
    CHECK(pCViewSettings_CreateInstance(NULL, &outer, NULL, &k_iid_iviewsettings, &vs) == G_E_NOTIMPL && vs == NULL);
    CHECK(pCViewSettings_CreateInstance(NULL, NULL, &outer, &k_iid_iviewsettings, &vs) == G_E_NOTIMPL && vs == NULL);
    CHECK(outer.refs == 1);
    CHECK(pCViewSettings_CreateInstance(&outer_bad, NULL, NULL, &k_iid_iviewsettings, &vs) == G_E_NOINTERFACE && vs == NULL);
    CHECK(outer_bad.refs == 1);
    CHECK(pCViewSettings_CreateInstance(NULL, NULL, NULL, &k_iid_iviewsettings, &vs) == G_S_OK);
    CHECK(vs != NULL);

    void *cm = NULL, *site = NULL, *prov = NULL, *pers = NULL;
    CHECK(call_qi(vs, &k_iid_icolumnmanager, &cm) == G_S_OK);
    CHECK(call_qi(vs, &k_iid_iobjectwithsite, &site) == G_S_OK);
    CHECK(call_qi(vs, &k_iid_iobjectprovider, &prov) == G_S_OK);
    CHECK(call_qi(vs, &k_iid_ipersistfolder, &pers) == G_S_OK);

    GUID dummy_clsid;
    CHECK(((HRESULT (WINAPI *)(void *, GUID *))vtbl_of(pers)[3])(pers, &dummy_clsid) == G_E_NOTIMPL);

    // Reentrant event sink + batching.
    guest_vs_sink sink = { g_sink_vtbl, 1, 0, 0u, -1, vs };
    DWORD cookie = 0u;
    CHECK(((HRESULT (WINAPI *)(void *, void *, DWORD *))vtbl_of(vs)[38])(vs, &sink, &cookie) == G_S_OK);
    CHECK(cookie != 0u && sink.refs == 2);
    CHECK(((HRESULT (WINAPI *)(void *))vtbl_of(vs)[40])(vs) == G_S_OK); // BeginBatchChange
    CHECK(((HRESULT (WINAPI *)(void *, int, UINT))vtbl_of(vs)[7])(vs, G_FLVM_ICONS, 64u) == G_S_OK);
    CHECK(((HRESULT (WINAPI *)(void *, DWORD, DWORD))vtbl_of(vs)[9])(vs, 3u, 1u) == G_S_OK);
    CHECK(sink.calls == 0);
    CHECK(((HRESULT (WINAPI *)(void *))vtbl_of(vs)[41])(vs) == G_S_OK); // EndBatchChange
    CHECK(sink.calls == 1);
    CHECK(sink.last_flags == (G_VSCE_VIEWMODE | G_VSCE_ICONSIZE | G_VSCE_FOLDERFLAGS));
    CHECK(sink.reentered_mode == G_FLVM_ICONS);

    // IColumnManager: cbSize validation (`E_UNEXPECTED`), GetColumnCount, GetColumnInfo.
    G_CM_COLUMNINFO ci;
    memset(&ci, 0, sizeof(ci));
    ci.cbSize = 4u;
    CHECK(((HRESULT (WINAPI *)(void *, const G_PROPERTYKEY *, G_CM_COLUMNINFO *))vtbl_of(cm)[4])(cm, &k_pkey_name, &ci) == G_E_UNEXPECTED);
    UINT col_cnt = 0u;
    CHECK(((HRESULT (WINAPI *)(void *, DWORD, UINT *))vtbl_of(cm)[5])(cm, G_CM_ENUM_VISIBLE, &col_cnt) == G_S_OK);
    CHECK(col_cnt == 4u);
    ci.cbSize = (DWORD)sizeof(G_CM_COLUMNINFO);
    ci.dwMask = G_CM_MASK_WIDTH | G_CM_MASK_NAME | G_CM_MASK_STATE;
    CHECK(((HRESULT (WINAPI *)(void *, const G_PROPERTYKEY *, G_CM_COLUMNINFO *))vtbl_of(cm)[4])(cm, &k_pkey_name, &ci) == G_S_OK);
    CHECK(ci.uWidth == 240u && ci.dwState == G_CM_STATE_VISIBLE && wcscmp(ci.wszName, L"Name") == 0);

    // PropertyBag save / reload round-trip through IObjectWithSite.
    guest_prop_bag bag = { g_bag_vtbl, 1, 0u, 0u, 0u, 0, 0, 0 };
    CHECK(((HRESULT (WINAPI *)(void *, void *))vtbl_of(site)[3])(site, &bag) == G_S_OK);
    CHECK(bag.refs == 2);
    CHECK(((HRESULT (WINAPI *)(void *))vtbl_of(vs)[36])(vs) == G_S_OK); // SaveViewSettings
    CHECK(((HRESULT (WINAPI *)(void *, int, UINT))vtbl_of(vs)[7])(vs, G_FLVM_LIST, 24u) == G_S_OK);
    CHECK(((HRESULT (WINAPI *)(void *))vtbl_of(vs)[37])(vs) == G_S_OK); // ReloadViewSettings
    int mode = 0;
    UINT icon_sz = 0u;
    CHECK(((HRESULT (WINAPI *)(void *, int *))vtbl_of(vs)[5])(vs, &mode) == G_S_OK && mode == G_FLVM_ICONS);
    CHECK(((HRESULT (WINAPI *)(void *, UINT *))vtbl_of(vs)[6])(vs, &icon_sz) == G_S_OK && icon_sz == 64u);

    // GetColumns (IPropertyKeyStore) + GetSortColumns (ISortColumnArray) + QueryObject.
    void *ks = NULL;
    CHECK(((HRESULT (WINAPI *)(void *, DWORD, const GUID *, void **))vtbl_of(vs)[15])(vs, 1u, &k_iid_ipropertykeystore, &ks) == G_S_OK);
    int ks_cnt = 0;
    CHECK(((HRESULT (WINAPI *)(void *, int *))vtbl_of(ks)[3])(ks, &ks_cnt) == G_S_OK && ks_cnt == 4);
    CHECK(call_release(ks) == 0u);

    void *sca = NULL;
    CHECK(((HRESULT (WINAPI *)(void *, const GUID *, void **))vtbl_of(vs)[10])(vs, &k_iid_isortcolumnarray, &sca) == G_S_OK);
    DWORD sc_cnt = 0u;
    CHECK(((HRESULT (WINAPI *)(void *, DWORD *))vtbl_of(sca)[3])(sca, &sc_cnt) == G_S_OK && sc_cnt == 1u);
    CHECK(call_release(sca) == 1u);

    void *prov_vs = NULL;
    CHECK(((HRESULT (WINAPI *)(void *, const GUID *, const GUID *, void **))vtbl_of(prov)[3])(
        prov, &k_oid_propertyinfo, &k_iid_iviewsettings, &prov_vs) == G_S_OK);
    CHECK(call_release(prov_vs) == 5u);

    // Forged stack copy of CViewSettings header must be rejected.
    void *forged_vs[5];
    memcpy(forged_vs, site, sizeof(forged_vs));
    int forged_mode = -1;
    CHECK(call_addref(&forged_vs[0]) == 0u);
    CHECK(call_release(&forged_vs[0]) == 0u);
    CHECK(((HRESULT (WINAPI *)(void *, int *))vtbl_of(&forged_vs[1])[5])(&forged_vs[1], &forged_mode) == G_E_POINTER);

    CHECK(((HRESULT (WINAPI *)(void *, DWORD))vtbl_of(vs)[39])(vs, cookie) == G_S_OK);
    CHECK(sink.refs == 1);
    CHECK(call_release(pers) == 4u);
    CHECK(call_release(prov) == 3u);
    CHECK(call_release(site) == 2u);
    CHECK(call_release(cm) == 1u);
    CHECK(call_release(vs) == 0u);
    CHECK(bag.refs == 1);

    // =========================================================================
    // Section C: GetInfoForFileInUse (#945)
    // =========================================================================
    CHECK(pCoInitializeEx(NULL, 0u) >= 0);

    void *fiu = NULL;
    CHECK(pGetInfoForFileInUse(NULL, NULL) == G_E_POINTER);
    CHECK(pGetInfoForFileInUse(NULL, (void **)(void *)(boundary - 4)) == G_E_POINTER);
    CHECK(pGetInfoForFileInUse(NULL, &fiu) == G_E_INVALIDARG);
    CHECK(pGetInfoForFileInUse((void *)(uintptr_t)0x1234u, &fiu) == G_E_POINTER);

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0u && tlen < MAX_PATH - 40u);
    WCHAR test_file[MAX_PATH];
    swprintf(test_file, MAX_PATH, L"%lszero_files124_inuse.txt", temp_dir);
    HANDLE hf = CreateFileW(
        test_file, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0u;
    CHECK(WriteFile(hf, "files124", 8u, &written, NULL) == TRUE);
    CloseHandle(hf);

    void *psi = NULL;
    CHECK(pSHCreateItemFromParsingName(test_file, NULL, &k_iid_ishellitem, &psi) == G_S_OK);
    CHECK(psi != NULL);

    void *rot = NULL;
    void *mk = NULL;
    CHECK(pGetRunningObjectTable(0u, &rot) == G_S_OK);
    CHECK(pCreateFileMoniker(test_file, &mk) == G_S_OK);

    typedef HRESULT (WINAPI *pfn_rot_register)(void *, DWORD, void *, void *, DWORD *);
    typedef HRESULT (WINAPI *pfn_rot_revoke)(void *, DWORD);
    typedef HRESULT (WINAPI *pfn_fiu_app)(void *, LPWSTR *);
    typedef HRESULT (WINAPI *pfn_fiu_u32)(void *, DWORD *);
    typedef HRESULT (WINAPI *pfn_fiu_hwnd)(void *, HWND *);
    typedef HRESULT (WINAPI *pfn_fiu_close)(void *);

    // Route 1: Direct IFileIsInUse registered in ROT.
    guest_direct_fiu direct = { g_dfiu_vtbl, 1 };
    DWORD rot_cookie1 = 0u;
    CHECK(((pfn_rot_register)vtbl_of(rot)[3])(rot, G_ROTFLAGS_KEEPALIVE, &direct, mk, &rot_cookie1) == G_S_OK);
    CHECK(pGetInfoOrd945(psi, &fiu) == G_S_OK && fiu != NULL);
    LPWSTR app_w = NULL;
    CHECK(((pfn_fiu_app)vtbl_of(fiu)[3])(fiu, &app_w) == G_S_OK);
    CHECK(app_w != NULL && wcscmp(app_w, L"GuestDirectApp") == 0);
    pCoTaskMemFree(app_w);
    CHECK(call_release(fiu) == 2u);
    CHECK(((pfn_rot_revoke)vtbl_of(rot)[4])(rot, rot_cookie1) == G_S_OK);
    CHECK(direct.refs == 1);

    // Route 2: IOleObject + IOleWindow in ROT -> CFileInUseWrapper + guest registry.
    static const GUID k_ole_clsid = {
        0x33445566u, 0x7788u, 0x99AAu, {0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00, 0x12, 0x41}};
    LPCWSTR ole_clsid_reg = L"Software\\Classes\\CLSID\\{33445566-7788-99AA-BBCC-DDEEFF001241}";
    LPCWSTR ole_progid_reg = L"Software\\Classes\\ZeroFiles124.Doc";
    LPCWSTR ole_app_reg = L"Software\\Classes\\Applications\\zfiles124.exe";
    WCHAR editor[MAX_PATH], command[MAX_PATH + 16];
    swprintf(editor, MAX_PATH, L"%lszfiles124.exe", temp_dir);
    swprintf(command, MAX_PATH + 16, L"\"%ls\" \"%%1\"", editor);
    hf = CreateFileW(editor, GENERIC_WRITE, FILE_SHARE_READ, NULL, CREATE_NEW,
                     FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    CHECK(CloseHandle(hf));
    pRegDeleteTreeW(HKEY_CURRENT_USER, ole_clsid_reg);
    pRegDeleteTreeW(HKEY_CURRENT_USER, ole_progid_reg);
    pRegDeleteTreeW(HKEY_CURRENT_USER, ole_app_reg);

    CHECK(reg_write_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_CURRENT_USER,
        L"Software\\Classes\\CLSID\\{33445566-7788-99AA-BBCC-DDEEFF001241}\\ProgID",
        NULL, L"ZeroFiles124.Doc"));
    CHECK(reg_write_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_CURRENT_USER,
        L"Software\\Classes\\ZeroFiles124.Doc\\shell\\open\\command",
        NULL, command));
    CHECK(reg_write_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_CURRENT_USER, ole_app_reg, L"FriendlyAppName", L"ZeroFiles124 App"));

    guest_ole_obj gole = { g_ole_vtbl, g_win_vtbl, 1, k_ole_clsid, (HWND)(uintptr_t)0x7788u };
    DWORD rot_cookie2 = 0u;
    CHECK(((pfn_rot_register)vtbl_of(rot)[3])(rot, G_ROTFLAGS_KEEPALIVE, &gole, mk, &rot_cookie2) == G_S_OK);
    void *wrap_fiu = NULL;
    CHECK(pGetInfoForFileInUse(psi, &wrap_fiu) == G_S_OK && wrap_fiu != NULL);
    app_w = NULL;
    CHECK(((pfn_fiu_app)vtbl_of(wrap_fiu)[3])(wrap_fiu, &app_w) == G_S_OK);
    CHECK(app_w != NULL && wcscmp(app_w, L"ZeroFiles124 App") == 0);
    pCoTaskMemFree(app_w);
    DWORD usage = 0u, caps = 0u;
    HWND sw_hwnd = NULL;
    CHECK(((pfn_fiu_u32)vtbl_of(wrap_fiu)[4])(wrap_fiu, &usage) == G_S_OK && usage == G_FUT_GENERIC);
    CHECK(((pfn_fiu_u32)vtbl_of(wrap_fiu)[5])(wrap_fiu, &caps) == G_S_OK && caps == G_OF_CAP_CANSWITCHTO);
    CHECK(((pfn_fiu_hwnd)vtbl_of(wrap_fiu)[6])(wrap_fiu, &sw_hwnd) == G_S_OK && sw_hwnd == (HWND)(uintptr_t)0x7788u);
    CHECK(((pfn_fiu_close)vtbl_of(wrap_fiu)[7])(wrap_fiu) == G_E_UNEXPECTED);
    CHECK(call_release(wrap_fiu) == 0u);
    CHECK(((pfn_rot_revoke)vtbl_of(rot)[4])(rot, rot_cookie2) == G_S_OK);
    CHECK(gole.refs == 1);

    // Route 3: Unrelated ROT file must NOT false-match; falls back to Restart Manager (no invented app name).
    WCHAR other_file[MAX_PATH];
    swprintf(other_file, MAX_PATH, L"%lszero_files124_other.txt", temp_dir);
    void *mk_other = NULL;
    CHECK(pCreateFileMoniker(other_file, &mk_other) == G_S_OK && mk_other != NULL);
    DWORD rot_cookie_other = 0u;
    CHECK(((pfn_rot_register)vtbl_of(rot)[3])(rot, G_ROTFLAGS_KEEPALIVE, &direct, mk_other, &rot_cookie_other) == G_S_OK);

    void *rm_fiu = NULL;
    CHECK(pGetInfoForFileInUse(psi, &rm_fiu) == G_S_OK && rm_fiu != NULL);
    app_w = (LPWSTR)(uintptr_t)1u;
    CHECK(((pfn_fiu_app)vtbl_of(rm_fiu)[3])(rm_fiu, &app_w) == G_E_FAIL && app_w == NULL);
    usage = 0u;
    caps = 99u;
    sw_hwnd = (HWND)(uintptr_t)1u;
    CHECK(((pfn_fiu_u32)vtbl_of(rm_fiu)[4])(rm_fiu, &usage) == G_S_OK && usage == G_FUT_GENERIC);
    CHECK(((pfn_fiu_u32)vtbl_of(rm_fiu)[5])(rm_fiu, &caps) == G_S_OK && caps == 0u);
    CHECK(((pfn_fiu_hwnd)vtbl_of(rm_fiu)[6])(rm_fiu, &sw_hwnd) == G_E_NOTIMPL && sw_hwnd == NULL);
    CHECK(((pfn_fiu_close)vtbl_of(rm_fiu)[7])(rm_fiu) == G_E_NOTIMPL);

    // Forged stack copy of CFileInUseRestartManager header must be rejected.
    void *forged_rm[2] = { *(void **)rm_fiu, NULL };
    DWORD forged_usage = 0u;
    CHECK(call_addref(forged_rm) == 0u);
    CHECK(call_release(forged_rm) == 0u);
    CHECK(((pfn_fiu_u32)vtbl_of(forged_rm)[4])(forged_rm, &forged_usage) == G_E_POINTER);

    CHECK(call_release(rm_fiu) == 0u);
    CHECK(((pfn_rot_revoke)vtbl_of(rot)[4])(rot, rot_cookie_other) == G_S_OK);
    CHECK(direct.refs == 1);
    CHECK(call_release(mk_other) == 0u);

    CHECK(call_release(mk) == 0u);
    call_release(rot); // The process owns the table after our reference is released.
    CHECK(call_release(psi) == 0u);
    DeleteFileW(test_file);
    CHECK(DeleteFileW(editor));
    pCoUninitialize();

    // Cleanup all isolated registry fixtures and guard pages.
    pRegDeleteTreeW(HKEY_CURRENT_USER, reg_root);
    pRegDeleteTreeW(HKEY_CURRENT_USER, clsid_reg_key);
    pRegDeleteTreeW(HKEY_CURRENT_USER, ole_clsid_reg);
    pRegDeleteTreeW(HKEY_CURRENT_USER, ole_progid_reg);
    pRegDeleteTreeW(HKEY_CURRENT_USER, ole_app_reg);
    CHECK(VirtualFree(guard_pages, 0u, MEM_RELEASE) == TRUE);

    CHECK(FreeLibrary(shell32) == TRUE);
    CHECK(FreeLibrary(ole32) == TRUE);
    CHECK(FreeLibrary(advapi) == TRUE);
    CHECK(FreeLibrary(storage) == TRUE);
    puts("PASS zero_files124");
    return 0;
}
