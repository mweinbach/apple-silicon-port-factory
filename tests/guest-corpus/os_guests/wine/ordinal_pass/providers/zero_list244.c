// Dynamic Win64 guest test for windows.storage.dll ordinal-only export:
//   - #911 UpdateAutoListInitFromTopViewDesc
//     (3-arg Win64 ABI: ITopViewDescription*, IShellItem*, AUTOLISTINIT*)
//
// Exercises:
//   - Ordinal-only resolution on windows.storage.dll (#911 present, named absent)
//   - Exact retail 0xB0-byte AUTOLISTINIT layout & untouched-field preservation
//   - Unaligned AUTOLISTINIT buffer (+3 offset) with surrounding canaries
//   - Replacement & cleanup of pre-existing rgpkStackBy, rgSortColumns, and pStackByData
//   - Unstacked & optional getter failure semantics matching retail 0x0d1580
//   - TopViewDescription_GetGroupByProperty + ShouldSuppressGrouping (LibraryFolder,
//     Library + HasModifiedLocations VARIANT_FALSE vs VARIANT_TRUE) + live #851/#823 interop
//   - Negative null/corrupt pointers, 0x4000 PAGE_NOACCESS guard straddling & exact fit,
//     hostile GetSortColumns count > 4 rollback, mid-callback vtable tampering,
//     post-callback VirtualProtect(PAGE_NOACCESS) rollback, and recursive reentrancy bound.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#ifndef S_OK
#define S_OK ((HRESULT)0L)
#endif
#ifndef E_NOTIMPL
#define E_NOTIMPL ((HRESULT)0x80004001L)
#endif
#ifndef E_NOINTERFACE
#define E_NOINTERFACE ((HRESULT)0x80004002L)
#endif
#ifndef E_POINTER
#define E_POINTER ((HRESULT)0x80004003L)
#endif
#ifndef E_FAIL
#define E_FAIL ((HRESULT)0x80004005L)
#endif
#ifndef E_INVALIDARG
#define E_INVALIDARG ((HRESULT)0x80070057L)
#endif

typedef struct {
    GUID  fmtid;
    DWORD pid;
} propkey_t;

typedef struct {
    propkey_t propkey;
    int32_t   direction;
} sortcolumn_t;

typedef struct {
    GUID ftid;
    GUID tvid;
} topviewkey_t;

typedef struct {
    LPWSTR       pszParsingName;      // +0x00
    LPWSTR       pszDisplayName;      // +0x08
    GUID         ftid;                // +0x10
    DWORD        dwAutoListFlags;     // +0x20
    DWORD        dwFolderFlags;       // +0x24
    DWORD        dwTaskFlags;         // +0x28
    DWORD        flvmViewMode;        // +0x2c
    int32_t      iIconSize;           // +0x30
    DWORD        flvmStackViewMode;   // +0x34
    int32_t      iStackIconSize;      // +0x38
    propkey_t    pkGroupBy;           // +0x3c
    BOOL         fGroupAscending;     // +0x50
    UINT         cStackBy;            // +0x54
    propkey_t   *rgpkStackBy;         // +0x58
    UINT         cSortColumns;        // +0x60
    UINT         pad64;               // +0x64
    sortcolumn_t *rgSortColumns;      // +0x68
    void        *pVisibleInList;      // +0x70
    void        *pSubQueries;         // +0x78
    void        *pScope;              // +0x80
    void        *pShellItemArray;     // +0x88
    void        *pCondition;          // +0x90
    void        *pRelevanceProps;     // +0x98
    UINT         cGroupSubsetRows;    // +0xa0
    UINT         padA4;               // +0xa4
    void        *pStackByData;        // +0xa8
} autolistinit_t;                     // size = 0xb0

typedef struct {
    uint16_t vt;
    uint16_t wReserved1;
    uint16_t wReserved2;
    uint16_t wReserved3;
    union {
        int16_t  boolVal;
        uint64_t u64;
    } u;
    uint64_t extra;
} propvar_t;

typedef HRESULT (WINAPI *pfn_update_ali)(void *ptvd, void *psi, void *pali);
typedef HRESULT (WINAPI *pfn_get_tvd)(const topviewkey_t *ptvk, const GUID *riid, void **ppv);
typedef void *  (WINAPI *pfn_co_task_alloc)(size_t cb);
typedef void    (WINAPI *pfn_co_task_free)(void *pv);
typedef ULONG   (WINAPI *pfn_com_release)(void *obj);

typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_del_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_itop_view_desc = {
    0xFE812157u, 0x522Cu, 0x46CBu, {0x8D, 0x53, 0x6E, 0xFE, 0x3D, 0xCE, 0x2C, 0x46}};
static const GUID k_topviewid_by_folder = {
    0x82BA0782u, 0x5B7Au, 0x4569u, {0xB5, 0xD7, 0xEC, 0x83, 0x08, 0x5F, 0x08, 0xCC}};
static const GUID k_bhid_sfobject = {
    0x3981E224u, 0xF559u, 0x11D3u, {0x8E, 0x3A, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_iid_ilib_desc = {
    0x86187C37u, 0xE662u, 0x4D1Eu, {0xA1, 0x22, 0x74, 0x78, 0x67, 0x6D, 0x7E, 0x6E}};
static const GUID k_iid_inamed_prop_store = {
    0x71604B0Fu, 0x97B0u, 0x4764u, {0x85, 0x77, 0x2F, 0x13, 0xE9, 0x8A, 0x14, 0x22}};

static const propkey_t k_pk_null = {
    {0x00000000u, 0x0000u, 0x0000u, {0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00}}, 0u};
static const propkey_t k_pk_search_loc = {
    {0x23620678u, 0xCCD4u, 0x47C0u, {0x99, 0x63, 0x95, 0xA8, 0x40, 0x56, 0x78, 0xA3}}, 100u};
static const propkey_t k_pk_item_name = {
    {0xB725F130u, 0x47EFu, 0x101Au, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}}, 10u};
static const propkey_t k_pk_size = {
    {0xB725F130u, 0x47EFu, 0x101Au, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}}, 12u};
static const propkey_t k_pk_item_date = {
    {0xF7DB74B4u, 0x4287u, 0x4103u, {0xAF, 0xBA, 0xF1, 0xB1, 0x3D, 0xCD, 0x75, 0xCF}}, 100u};

static const GUID k_tv_other = {
    0xA2440001u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x24, 0x41}};
static const GUID k_ft_libfolder = {
    0xE2440001u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x24, 0x41}};
static const GUID k_ft_lib = {
    0xE2440002u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x24, 0x42}};
static const GUID k_ft_live = {
    0xE2440003u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x24, 0x43}};
static const GUID k_tv_live = {
    0xA2440003u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x24, 0x43}};

static DWORD g_non_exec_sentinel = 0xDEADBEEFu;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static int pkey_eq(const propkey_t *a, const propkey_t *b) {
    return a && b && guid_eq(&a->fmtid, &b->fmtid) && a->pid == b->pid;
}

static ULONG release_com(void *obj) {
    void **vtbl = *(void ***)obj;
    pfn_com_release rel = (pfn_com_release)vtbl[2];
    return rel(obj);
}

// ---------------------------------------------------------------------------
// Guest COM object: tracked IUnknown (categorizer data)
// ---------------------------------------------------------------------------

typedef struct guest_unk {
    void **vtbl;
    LONG   refs;
    LONG   releases;
} guest_unk;

static HRESULT WINAPI gunk_qi(guest_unk *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (guid_eq(riid, &k_iid_iunknown)) {
        self->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gunk_addref(guest_unk *self) {
    return (ULONG)(++self->refs);
}

static ULONG WINAPI gunk_release(guest_unk *self) {
    self->releases++;
    if (self->refs > 0) self->refs--;
    return (ULONG)self->refs;
}

static void *g_unk_vtbl[3] = {
    (void *)gunk_qi,
    (void *)gunk_addref,
    (void *)gunk_release,
};

static void init_guest_unk(guest_unk *u) {
    memset(u, 0, sizeof(*u));
    u->vtbl = g_unk_vtbl;
    u->refs = 1;
}

// ---------------------------------------------------------------------------
// Guest COM objects for ShouldSuppressGrouping:
//   IShellItem -> ILibraryDescription -> INamedPropertyStore
// ---------------------------------------------------------------------------

typedef struct guest_nps {
    void  **vtbl;
    LONG    refs;
    LONG    releases;
    int     has_modified;
    int     get_named_calls;
} guest_nps;

static HRESULT WINAPI gnps_qi(guest_nps *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (riid && (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_inamed_prop_store))) {
        self->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gnps_addref(guest_nps *self) { return (ULONG)(++self->refs); }

static ULONG WINAPI gnps_release(guest_nps *self) {
    self->releases++;
    if (self->refs > 0) self->refs--;
    return (ULONG)self->refs;
}

static HRESULT WINAPI gnps_get_named(guest_nps *self, LPCWSTR name, propvar_t *pv) {
    self->get_named_calls++;
    if (!name || !pv) return E_POINTER;
    memset(pv, 0, sizeof(*pv));
    if (wcscmp(name, L"HasModifiedLocations") == 0) {
        pv->vt = 11u; // VT_BOOL
        pv->u.boolVal = self->has_modified ? (int16_t)-1 : (int16_t)0;
        return S_OK;
    }
    return S_OK;
}

static void *g_nps_vtbl[4] = {
    (void *)gnps_qi,
    (void *)gnps_addref,
    (void *)gnps_release,
    (void *)gnps_get_named,
};

typedef struct guest_libdesc {
    void     **vtbl;
    LONG       refs;
    LONG       releases;
    guest_nps *bag;
    int        get_bag_calls;
} guest_libdesc;

static HRESULT WINAPI gld_qi(guest_libdesc *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (riid && (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_ilib_desc))) {
        self->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gld_addref(guest_libdesc *self) { return (ULONG)(++self->refs); }

static ULONG WINAPI gld_release(guest_libdesc *self) {
    self->releases++;
    if (self->refs > 0) self->refs--;
    return (ULONG)self->refs;
}

static HRESULT WINAPI gld_notimpl(void *self) { (void)self; return E_NOTIMPL; }

static HRESULT WINAPI gld_get_prop_bag(guest_libdesc *self, DWORD mode, const GUID *riid, void **ppv) {
    (void)mode;
    self->get_bag_calls++;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (self->bag && riid && guid_eq(riid, &k_iid_inamed_prop_store)) {
        self->bag->refs++;
        *ppv = self->bag;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static void *g_libdesc_vtbl[13] = {
    (void *)gld_qi,           // 0
    (void *)gld_addref,       // 1
    (void *)gld_release,      // 2
    (void *)gld_notimpl,      // 3
    (void *)gld_notimpl,      // 4
    (void *)gld_notimpl,      // 5
    (void *)gld_notimpl,      // 6
    (void *)gld_notimpl,      // 7
    (void *)gld_notimpl,      // 8
    (void *)gld_notimpl,      // 9
    (void *)gld_notimpl,      // 10
    (void *)gld_notimpl,      // 11
    (void *)gld_get_prop_bag, // 12 (+0x60)
};

typedef struct guest_shellitem {
    void          **vtbl;
    LONG            refs;
    guest_libdesc  *lib;
    int             bind_calls;
} guest_shellitem;

static HRESULT WINAPI gsi_qi(guest_shellitem *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (riid && guid_eq(riid, &k_iid_iunknown)) {
        self->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gsi_addref(guest_shellitem *self) { return (ULONG)(++self->refs); }
static ULONG WINAPI gsi_release(guest_shellitem *self) {
    if (self->refs > 0) self->refs--;
    return (ULONG)self->refs;
}

static HRESULT WINAPI gsi_bind(
    guest_shellitem *self,
    void *pbc,
    const GUID *bhid,
    const GUID *riid,
    void **ppv)
{
    (void)pbc;
    self->bind_calls++;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (self->lib && bhid && riid &&
        guid_eq(bhid, &k_bhid_sfobject) &&
        guid_eq(riid, &k_iid_ilib_desc)) {
        self->lib->refs++;
        *ppv = self->lib;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static void *g_si_vtbl[4] = {
    (void *)gsi_qi,
    (void *)gsi_addref,
    (void *)gsi_release,
    (void *)gsi_bind,
};

// ---------------------------------------------------------------------------
// Guest COM object: mutable ITopViewDescription
// ---------------------------------------------------------------------------

typedef struct guest_tvd {
    void        *vtbl_storage[22];
    void       **vtbl;
    LONG         refs;
    DWORD        icon_size;
    HRESULT      hr_icon;
    DWORD        view_mode;
    HRESULT      hr_vm;
    propkey_t    group_by;
    BOOL         group_asc;
    HRESULT      hr_gb;
    GUID         tvid;
    GUID         ftid;
    int          has_stack;
    propkey_t    stack_by;
    guest_unk   *cat_obj;
    HRESULT      hr_cat;
    sortcolumn_t sort_cols[4];
    UINT         sort_count;
    UINT         sort_count_override;
    HRESULT      hr_sort;
    DWORD        ff_mask;
    DWORD        ff_flags;
    HRESULT      hr_ff;
    int          tamper_cat_slot_on_stack;
    void        *protect_page_on_sort;
    pfn_update_ali reenter_fn;
    void        *reenter_pali;
    int          reenter_hits;
} guest_tvd;

static HRESULT WINAPI gtvd_qi(guest_tvd *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (riid && (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_itop_view_desc))) {
        self->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gtvd_addref(guest_tvd *self) { return (ULONG)(++self->refs); }
static ULONG WINAPI gtvd_release(guest_tvd *self) {
    if (self->refs > 0) self->refs--;
    return (ULONG)self->refs;
}
static HRESULT WINAPI gtvd_notimpl(void *self) { (void)self; return E_NOTIMPL; }

static HRESULT WINAPI gtvd_get_group_by(guest_tvd *self, propkey_t *pk, BOOL *asc) {
    if (self->hr_gb >= 0) {
        *pk = self->group_by;
        *asc = self->group_asc;
    }
    return self->hr_gb;
}

static HRESULT WINAPI gtvd_get_view_mode(guest_tvd *self, DWORD *vm) {
    if (self->hr_vm >= 0) *vm = self->view_mode;
    return self->hr_vm;
}

static HRESULT WINAPI gtvd_get_icon_size(guest_tvd *self, DWORD *sz) {
    if (self->reenter_fn && self->reenter_pali) {
        self->reenter_hits++;
        if (self->reenter_fn(&self->vtbl, NULL, self->reenter_pali) != E_FAIL)
            self->reenter_hits = -1;
    }
    if (self->hr_icon >= 0) *sz = self->icon_size;
    return self->hr_icon;
}

static HRESULT WINAPI gtvd_get_folder_flags(guest_tvd *self, DWORD *mask, DWORD *flags) {
    if (self->hr_ff >= 0) {
        *mask = self->ff_mask;
        *flags = self->ff_flags;
    }
    return self->hr_ff;
}

static HRESULT WINAPI gtvd_get_sort_cols(
    guest_tvd *self,
    sortcolumn_t *cols,
    UINT cap,
    UINT *out_count)
{
    if (self->protect_page_on_sort) {
        DWORD old = 0;
        VirtualProtect(self->protect_page_on_sort, PAGE_STRIDE, PAGE_NOACCESS, &old);
    }
    if (self->hr_sort < 0) return self->hr_sort;
    UINT n = self->sort_count < cap ? self->sort_count : cap;
    for (UINT i = 0; i < n; i++) {
        cols[i] = self->sort_cols[i];
    }
    *out_count = self->sort_count_override ? self->sort_count_override : n;
    return self->hr_sort;
}

static HRESULT WINAPI gtvd_get_tvid(guest_tvd *self, GUID *out) {
    *out = self->tvid;
    return S_OK;
}

static HRESULT WINAPI gtvd_get_ftid(guest_tvd *self, GUID *out) {
    *out = self->ftid;
    return S_OK;
}

static HRESULT WINAPI gtvd_get_stack_by(guest_tvd *self, propkey_t *out) {
    if (self->tamper_cat_slot_on_stack) {
        self->vtbl_storage[21] = (void *)&g_non_exec_sentinel;
    }
    if (!self->has_stack) return E_FAIL;
    *out = self->stack_by;
    return S_OK;
}

static HRESULT WINAPI gtvd_get_cat_data(guest_tvd *self, const GUID *riid, void **ppv) {
    *ppv = NULL;
    if (self->hr_cat < 0) return self->hr_cat;
    if (!riid || !guid_eq(riid, &k_iid_iunknown)) return E_NOINTERFACE;
    if (self->cat_obj) {
        self->cat_obj->refs++;
        *ppv = self->cat_obj;
        return S_OK;
    }
    return E_FAIL;
}

// Note: COM `this` pointer points at `&tvd.vtbl`, so adjust to enclosing struct.
#define TVD_SELF(ptr) ((guest_tvd *)((uint8_t *)(ptr) - offsetof(guest_tvd, vtbl)))

static HRESULT WINAPI th_qi(void *p, const GUID *r, void **o) { return gtvd_qi(TVD_SELF(p), r, o); }
static ULONG   WINAPI th_ar(void *p) { return gtvd_addref(TVD_SELF(p)); }
static ULONG   WINAPI th_rl(void *p) { return gtvd_release(TVD_SELF(p)); }
static HRESULT WINAPI th_gb(void *p, propkey_t *k, BOOL *a) { return gtvd_get_group_by(TVD_SELF(p), k, a); }
static HRESULT WINAPI th_vm(void *p, DWORD *v) { return gtvd_get_view_mode(TVD_SELF(p), v); }
static HRESULT WINAPI th_is(void *p, DWORD *s) { return gtvd_get_icon_size(TVD_SELF(p), s); }
static HRESULT WINAPI th_ff(void *p, DWORD *m, DWORD *f) { return gtvd_get_folder_flags(TVD_SELF(p), m, f); }
static HRESULT WINAPI th_sc(void *p, sortcolumn_t *c, UINT n, UINT *o) { return gtvd_get_sort_cols(TVD_SELF(p), c, n, o); }
static HRESULT WINAPI th_tv(void *p, GUID *g) { return gtvd_get_tvid(TVD_SELF(p), g); }
static HRESULT WINAPI th_ft(void *p, GUID *g) { return gtvd_get_ftid(TVD_SELF(p), g); }
static HRESULT WINAPI th_sb(void *p, propkey_t *k) { return gtvd_get_stack_by(TVD_SELF(p), k); }
static HRESULT WINAPI th_cd(void *p, const GUID *r, void **o) { return gtvd_get_cat_data(TVD_SELF(p), r, o); }

static void init_guest_tvd(guest_tvd *t) {
    memset(t, 0, sizeof(*t));
    for (int i = 0; i < 22; i++) t->vtbl_storage[i] = (void *)gtvd_notimpl;
    t->vtbl_storage[0]  = (void *)th_qi;
    t->vtbl_storage[1]  = (void *)th_ar;
    t->vtbl_storage[2]  = (void *)th_rl;
    t->vtbl_storage[4]  = (void *)th_gb;
    t->vtbl_storage[5]  = (void *)th_vm;
    t->vtbl_storage[6]  = (void *)th_is;
    t->vtbl_storage[7]  = (void *)th_ff;
    t->vtbl_storage[8]  = (void *)th_sc;
    t->vtbl_storage[11] = (void *)th_tv;
    t->vtbl_storage[12] = (void *)th_ft;
    t->vtbl_storage[19] = (void *)th_sb;
    t->vtbl_storage[21] = (void *)th_cd;
    t->vtbl = t->vtbl_storage;
    t->refs = 1;
    t->icon_size = 48u;
    t->hr_icon = S_OK;
    t->view_mode = 4u;
    t->hr_vm = S_OK;
    t->group_by = k_pk_item_date;
    t->group_asc = FALSE;
    t->hr_gb = S_OK;
    t->tvid = k_tv_other;
    t->has_stack = 1;
    t->stack_by = k_pk_item_name;
    t->hr_cat = S_OK;
    t->sort_cols[0].propkey = k_pk_item_name;
    t->sort_cols[0].direction = 1;
    t->sort_cols[1].propkey = k_pk_size;
    t->sort_cols[1].direction = -1;
    t->sort_count = 2u;
    t->hr_sort = S_OK;
    t->ff_mask = 0x00020005u;
    t->ff_flags = 0x00020001u;
    t->hr_ff = S_OK;
}

static int set_reg_sz(
    pfn_reg_create_w rcreate,
    pfn_reg_set_w rset,
    pfn_reg_close rclose,
    HKEY root,
    LPCWSTR subkey,
    LPCWSTR name,
    LPCWSTR val)
{
    HKEY hk = NULL;
    if (rcreate(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, NULL) != 0 || !hk) {
        return 0;
    }
    DWORD cb = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    LONG rc = rset(hk, name, 0, REG_SZ, (const BYTE *)val, cb);
    rclose(hk);
    return rc == 0;
}

static int set_reg_dw(
    pfn_reg_create_w rcreate,
    pfn_reg_set_w rset,
    pfn_reg_close rclose,
    HKEY root,
    LPCWSTR subkey,
    LPCWSTR name,
    DWORD val)
{
    HKEY hk = NULL;
    if (rcreate(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, NULL) != 0 || !hk) {
        return 0;
    }
    LONG rc = rset(hk, name, 0, REG_DWORD, (const BYTE *)&val, sizeof(DWORD));
    rclose(hk);
    return rc == 0;
}

int main(void) {
    // 1. Verify exact retail 0xB0-byte AUTOLISTINIT layout offsets.
    CHECK(sizeof(propkey_t) == 20u);
    CHECK(sizeof(sortcolumn_t) == 24u);
    CHECK(sizeof(autolistinit_t) == 0xB0u);
    CHECK(offsetof(autolistinit_t, dwFolderFlags) == 0x24u);
    CHECK(offsetof(autolistinit_t, flvmViewMode) == 0x2Cu);
    CHECK(offsetof(autolistinit_t, iIconSize) == 0x30u);
    CHECK(offsetof(autolistinit_t, flvmStackViewMode) == 0x34u);
    CHECK(offsetof(autolistinit_t, iStackIconSize) == 0x38u);
    CHECK(offsetof(autolistinit_t, pkGroupBy) == 0x3Cu);
    CHECK(offsetof(autolistinit_t, fGroupAscending) == 0x50u);
    CHECK(offsetof(autolistinit_t, cStackBy) == 0x54u);
    CHECK(offsetof(autolistinit_t, rgpkStackBy) == 0x58u);
    CHECK(offsetof(autolistinit_t, cSortColumns) == 0x60u);
    CHECK(offsetof(autolistinit_t, rgSortColumns) == 0x68u);
    CHECK(offsetof(autolistinit_t, pStackByData) == 0xA8u);

    HMODULE hws = LoadLibraryW(L"windows.storage.dll");
    CHECK(hws != NULL);
    HMODULE hole = LoadLibraryW(L"ole32.dll");
    CHECK(hole != NULL);

    pfn_update_ali update_ali =
        (pfn_update_ali)GetProcAddress(hws, (LPCSTR)(uintptr_t)911);
    CHECK(update_ali != NULL);
    // Retail ordinal-only export: named lookup must fail.
    CHECK(GetProcAddress(hws, "UpdateAutoListInitFromTopViewDesc") == NULL);

    pfn_co_task_alloc co_alloc = (pfn_co_task_alloc)GetProcAddress(hole, "CoTaskMemAlloc");
    pfn_co_task_free co_free = (pfn_co_task_free)GetProcAddress(hole, "CoTaskMemFree");
    CHECK(co_alloc != NULL && co_free != NULL);

    // 2. Full positive update on unaligned (+3) buffer with pre-existing owned fields & canaries.
    uint8_t unaligned_buf[sizeof(autolistinit_t) + 16];
    memset(unaligned_buf, 0xA5, sizeof(unaligned_buf));
    uint8_t *ali_bytes = unaligned_buf + 3;
    memset(ali_bytes, 0x5C, sizeof(autolistinit_t));

    autolistinit_t seed;
    memcpy(&seed, ali_bytes, sizeof(seed));
    seed.dwFolderFlags = 0x00F00004u;
    seed.cStackBy = 3u;
    seed.rgpkStackBy = (propkey_t *)co_alloc(sizeof(propkey_t));
    CHECK(seed.rgpkStackBy != NULL);
    seed.cSortColumns = 1u;
    seed.rgSortColumns = (sortcolumn_t *)co_alloc(sizeof(sortcolumn_t));
    CHECK(seed.rgSortColumns != NULL);
    guest_unk old_cat, new_cat;
    init_guest_unk(&old_cat);
    init_guest_unk(&new_cat);
    new_cat.refs = 0; // factory AddRefs on handoff
    seed.pStackByData = &old_cat;
    memcpy(ali_bytes, &seed, sizeof(seed));

    guest_tvd tvd;
    init_guest_tvd(&tvd);
    tvd.cat_obj = &new_cat;

    CHECK(update_ali(&tvd.vtbl, NULL, ali_bytes) == S_OK);
    CHECK(old_cat.refs == 0 && old_cat.releases == 1);
    CHECK(new_cat.refs == 1 && new_cat.releases == 0);
    for (int i = 0; i < 3; i++) CHECK(unaligned_buf[i] == 0xA5);
    for (int i = 0; i < 13; i++) CHECK(unaligned_buf[3 + sizeof(autolistinit_t) + i] == 0xA5);

    autolistinit_t out;
    memcpy(&out, ali_bytes, sizeof(out));
    CHECK((uintptr_t)out.pszParsingName == (uintptr_t)0x5C5C5C5C5C5C5C5Cull);
    CHECK((uintptr_t)out.pVisibleInList == (uintptr_t)0x5C5C5C5C5C5C5C5Cull);
    CHECK(out.cGroupSubsetRows == 0x5C5C5C5Cu);
    CHECK(out.iIconSize == 48);
    CHECK(out.flvmViewMode == 4u);
    CHECK(out.flvmStackViewMode == 4u);
    CHECK(out.iStackIconSize == 48);
    CHECK(pkey_eq(&out.pkGroupBy, &k_pk_item_date));
    CHECK(out.fGroupAscending == FALSE);
    CHECK(out.cStackBy == 1u);
    CHECK(out.rgpkStackBy != NULL);
    CHECK(pkey_eq(&out.rgpkStackBy[0], &k_pk_item_name));
    CHECK(out.cSortColumns == 2u);
    CHECK(out.rgSortColumns != NULL);
    CHECK(pkey_eq(&out.rgSortColumns[0].propkey, &k_pk_item_name));
    CHECK(out.rgSortColumns[0].direction == 1);
    CHECK(pkey_eq(&out.rgSortColumns[1].propkey, &k_pk_size));
    CHECK(out.rgSortColumns[1].direction == -1);
    CHECK(out.dwFolderFlags == 0x00F20001u);
    CHECK(out.pStackByData == &new_cat);

    co_free(out.rgpkStackBy);
    co_free(out.rgSortColumns);
    CHECK(release_com(out.pStackByData) == 0u);
    CHECK(new_cat.refs == 0 && new_cat.releases == 1);

    // 3. Unstacked + optional getter failures match retail behavior.
    guest_tvd tvd_opt;
    init_guest_tvd(&tvd_opt);
    tvd_opt.hr_icon = E_FAIL;
    tvd_opt.hr_vm = E_FAIL;
    tvd_opt.has_stack = 0;
    tvd_opt.hr_sort = E_FAIL;
    tvd_opt.hr_ff = E_FAIL;

    autolistinit_t ali_opt;
    memset(&ali_opt, 0, sizeof(ali_opt));
    ali_opt.dwFolderFlags = 0x13572468u;
    ali_opt.flvmViewMode = 7u;
    ali_opt.iIconSize = 99;
    ali_opt.flvmStackViewMode = 3u;
    ali_opt.iStackIconSize = 64;
    CHECK(update_ali(&tvd_opt.vtbl, NULL, &ali_opt) == S_OK);
    CHECK(ali_opt.iIconSize == 0);
    CHECK(ali_opt.flvmViewMode == 7u);
    CHECK(ali_opt.flvmStackViewMode == 3u);
    CHECK(ali_opt.iStackIconSize == 64);
    CHECK(ali_opt.cStackBy == 0u && ali_opt.rgpkStackBy == NULL && ali_opt.pStackByData == NULL);
    CHECK(ali_opt.cSortColumns == 0u && ali_opt.rgSortColumns == NULL);
    CHECK(ali_opt.dwFolderFlags == 0x13572468u);

    // 4. Non-NULL IShellItem path: non-suppressed view, plus LibraryFolder / Library
    //    HasModifiedLocations suppression and live #851/#823 integration when exported.
    guest_nps nps;
    memset(&nps, 0, sizeof(nps));
    nps.vtbl = g_nps_vtbl;
    guest_libdesc libdesc;
    memset(&libdesc, 0, sizeof(libdesc));
    libdesc.vtbl = g_libdesc_vtbl;
    libdesc.bag = &nps;
    guest_shellitem si;
    memset(&si, 0, sizeof(si));
    si.vtbl = g_si_vtbl;
    si.refs = 1;
    si.lib = &libdesc;

    guest_tvd tvd_si;
    init_guest_tvd(&tvd_si);
    tvd_si.has_stack = 0;
    tvd_si.sort_count = 0;
    autolistinit_t ali_si;
    memset(&ali_si, 0, sizeof(ali_si));
    CHECK(update_ali(&tvd_si.vtbl, &si, &ali_si) == S_OK);
    CHECK(pkey_eq(&ali_si.pkGroupBy, &k_pk_item_date));
    CHECK(ali_si.fGroupAscending == FALSE);
    CHECK(si.bind_calls == 0);

    CHECK(GetProcAddress(hws, (LPCSTR)(uintptr_t)823) != NULL);
    {
        HMODULE hadv = LoadLibraryW(L"advapi32.dll");
        CHECK(hadv != NULL);
        pfn_reg_create_w rcreate = (pfn_reg_create_w)GetProcAddress(hadv, "RegCreateKeyExW");
        pfn_reg_set_w rset = (pfn_reg_set_w)GetProcAddress(hadv, "RegSetValueExW");
        pfn_reg_del_tree_w rdel = (pfn_reg_del_tree_w)GetProcAddress(hadv, "RegDeleteTreeW");
        pfn_reg_close rclose = (pfn_reg_close)GetProcAddress(hadv, "RegCloseKey");
        CHECK(rcreate && rset && rdel && rclose);

        LPCWSTR k_lf_path =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\"
            L"{E2440001-1111-2222-3333-444444442441}";
        LPCWSTR k_lib_path =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\"
            L"{E2440002-1111-2222-3333-444444442442}";
        LPCWSTR k_live_ft =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\"
            L"{E2440003-1111-2222-3333-444444442443}";
        LPCWSTR k_live_tv =
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\"
            L"{E2440003-1111-2222-3333-444444442443}\\TopViews\\"
            L"{A2440003-1111-2222-3333-444444442443}";

        CHECK(set_reg_sz(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_lf_path,
                         L"CanonicalName", L"Documents.LibraryFolder"));
        CHECK(set_reg_sz(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_lib_path,
                         L"CanonicalName", L"Documents.Library"));

        // 4a. LibraryFolder canonical name suppresses grouping unconditionally.
        tvd_si.tvid = k_topviewid_by_folder;
        tvd_si.group_by = k_pk_search_loc;
        tvd_si.group_asc = FALSE;
        tvd_si.ftid = k_ft_libfolder;
        memset(&ali_si, 0, sizeof(ali_si));
        CHECK(update_ali(&tvd_si.vtbl, &si, &ali_si) == S_OK);
        CHECK(pkey_eq(&ali_si.pkGroupBy, &k_pk_null));
        CHECK(ali_si.fGroupAscending == TRUE);
        CHECK(si.bind_calls == 0);

        // 4b. Library canonical name + HasModifiedLocations == VARIANT_FALSE suppresses grouping.
        tvd_si.ftid = k_ft_lib;
        nps.has_modified = 0;
        memset(&ali_si, 0, sizeof(ali_si));
        CHECK(update_ali(&tvd_si.vtbl, &si, &ali_si) == S_OK);
        CHECK(pkey_eq(&ali_si.pkGroupBy, &k_pk_null));
        CHECK(ali_si.fGroupAscending == TRUE);
        CHECK(si.bind_calls == 1 && libdesc.get_bag_calls == 1 && nps.get_named_calls == 1);
        CHECK(libdesc.refs == 0 && nps.refs == 0);

        // 4c. Library canonical name + HasModifiedLocations == VARIANT_TRUE preserves grouping.
        nps.has_modified = 1;
        memset(&ali_si, 0, sizeof(ali_si));
        CHECK(update_ali(&tvd_si.vtbl, &si, &ali_si) == S_OK);
        CHECK(pkey_eq(&ali_si.pkGroupBy, &k_pk_search_loc));
        CHECK(ali_si.fGroupAscending == FALSE);
        CHECK(si.bind_calls == 2 && libdesc.get_bag_calls == 2 && nps.get_named_calls == 2);
        CHECK(libdesc.refs == 0 && nps.refs == 0);

        // 4d. Live #851 SHGetTopViewDescription -> #911 UpdateAutoListInitFromTopViewDesc.
        pfn_get_tvd get_tvd = (pfn_get_tvd)GetProcAddress(hws, (LPCSTR)(uintptr_t)851);
        CHECK(get_tvd != NULL);
        {
            CHECK(set_reg_sz(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_live_ft,
                             L"CanonicalName", L"List244.Live"));
            CHECK(set_reg_sz(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_live_tv,
                             L"Name", L"List244LiveView"));
            topviewkey_t tvk = { k_ft_live, k_tv_live };
            void *real_tvd = NULL;
            CHECK(get_tvd(&tvk, &k_iid_itop_view_desc, &real_tvd) == S_OK && real_tvd);
            // The live getters write UINT_MAX before failing for absent properties.
            autolistinit_t ali_live = {0};
            ali_live.flvmViewMode = 7u;
            ali_live.iIconSize = 99;
            CHECK(update_ali(real_tvd, NULL, &ali_live) == S_OK);
            CHECK(ali_live.flvmViewMode == 7u && ali_live.iIconSize == 0);
            CHECK(!ali_live.rgpkStackBy && !ali_live.rgSortColumns && !ali_live.pStackByData);
            release_com(real_tvd);
            real_tvd = NULL;

            CHECK(set_reg_dw(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_live_tv,
                             L"LogicalViewMode", 1u));
            CHECK(set_reg_dw(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_live_tv,
                             L"IconSize", 64u));
            CHECK(set_reg_dw(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_live_tv,
                             L"HideFileNames", 1u));
            CHECK(set_reg_sz(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_live_tv,
                             L"StackBy", L"System.DateModified"));
            CHECK(set_reg_dw(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_live_tv,
                             L"DateCategorizerInfo", 2u));
            CHECK(set_reg_sz(rcreate, rset, rclose, HKEY_LOCAL_MACHINE, k_live_tv,
                             L"SortByList", L"prop:-System.DateModified;+System.ItemNameDisplay"));

            CHECK(get_tvd(&tvk, &k_iid_itop_view_desc, &real_tvd) == S_OK);
            CHECK(real_tvd != NULL);

            memset(&ali_live, 0, sizeof(ali_live));
            CHECK(update_ali(real_tvd, NULL, real_tvd) == E_POINTER);
            CHECK(update_ali(real_tvd, NULL, &ali_live) == S_OK);
            CHECK(ali_live.flvmViewMode == 1u);
            CHECK(ali_live.iIconSize == 64);
            CHECK(ali_live.flvmStackViewMode == 1u);
            CHECK(ali_live.iStackIconSize == 64);
            CHECK(ali_live.cStackBy == 1u && ali_live.rgpkStackBy != NULL);
            CHECK(ali_live.pStackByData != NULL);
            CHECK(update_ali(real_tvd, NULL, ali_live.pStackByData) == E_POINTER);
            CHECK(ali_live.cSortColumns == 2u && ali_live.rgSortColumns != NULL);
            CHECK(ali_live.rgSortColumns[0].direction == -1);
            CHECK(ali_live.rgSortColumns[1].direction == 1);
            CHECK((ali_live.dwFolderFlags & 0x00020000u) == 0x00020000u);

            co_free(ali_live.rgpkStackBy);
            co_free(ali_live.rgSortColumns);
            CHECK(release_com(ali_live.pStackByData) == 0u);
            release_com(real_tvd);
        }

        rdel(HKEY_LOCAL_MACHINE, k_lf_path);
        rdel(HKEY_LOCAL_MACHINE, k_lib_path);
        rdel(HKEY_LOCAL_MACHINE, k_live_ft);
    }

    // 5. Negative checks: null args, PAGE_NOACCESS 0x4000 guard straddling & exact fit.
    uint8_t *region = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    guest_tvd tvd_neg;
    init_guest_tvd(&tvd_neg);
    tvd_neg.cat_obj = NULL;
    tvd_neg.hr_cat = E_FAIL;

    CHECK(update_ali(NULL, NULL, region) == E_POINTER);
    CHECK(update_ali(&tvd_neg.vtbl, NULL, NULL) == E_POINTER);
    CHECK(update_ali(&tvd_neg.vtbl, NULL, region + PAGE_STRIDE - (sizeof(autolistinit_t) - 1u))
          == E_POINTER);

    uint8_t *exact = region + PAGE_STRIDE - sizeof(autolistinit_t);
    memset(exact, 0, sizeof(autolistinit_t));
    CHECK(update_ali(&tvd_neg.vtbl, NULL, exact) == S_OK);
    autolistinit_t exact_out;
    memcpy(&exact_out, exact, sizeof(exact_out));
    CHECK(exact_out.cStackBy == 1u && exact_out.rgpkStackBy != NULL);
    CHECK(exact_out.cSortColumns == 2u && exact_out.rgSortColumns != NULL);
    co_free(exact_out.rgpkStackBy);
    co_free(exact_out.rgSortColumns);

    // 6. Hostile GetSortColumns count > 4 rejected with full rollback & zero leaks.
    guest_unk cat_rb;
    init_guest_unk(&cat_rb);
    cat_rb.refs = 0;
    guest_tvd tvd_rb;
    init_guest_tvd(&tvd_rb);
    tvd_rb.cat_obj = &cat_rb;
    tvd_rb.sort_count_override = 5u;

    autolistinit_t ali_rb;
    memset(&ali_rb, 0, sizeof(ali_rb));
    CHECK(update_ali(&tvd_rb.vtbl, NULL, &ali_rb) == E_INVALIDARG);
    CHECK(cat_rb.refs == 0 && cat_rb.releases == 1);
    CHECK(ali_rb.pStackByData == NULL && ali_rb.rgpkStackBy == NULL && ali_rb.cStackBy == 0u);
    CHECK(ali_rb.rgSortColumns == NULL && ali_rb.cSortColumns == 0u);

    // 7. Mid-call vtable tampering rejected via callback revalidation.
    guest_tvd tvd_tamper;
    init_guest_tvd(&tvd_tamper);
    tvd_tamper.tamper_cat_slot_on_stack = 1;
    autolistinit_t ali_tamper;
    memset(&ali_tamper, 0, sizeof(ali_tamper));
    CHECK(update_ali(&tvd_tamper.vtbl, NULL, &ali_tamper) == E_POINTER);
    CHECK(ali_tamper.rgpkStackBy == NULL && ali_tamper.cStackBy == 0u);

    // 8. Post-callback PAGE_NOACCESS invalidation of pali rolls back categorizer without crash.
    guest_unk cat_inv;
    init_guest_unk(&cat_inv);
    cat_inv.refs = 0;
    guest_tvd tvd_inv;
    init_guest_tvd(&tvd_inv);
    tvd_inv.cat_obj = &cat_inv;
    tvd_inv.protect_page_on_sort = region;
    memset(region, 0, sizeof(autolistinit_t));
    CHECK(update_ali(&tvd_inv.vtbl, NULL, region) == E_POINTER);
    CHECK(cat_inv.refs == 0 && cat_inv.releases == 1);
    CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READWRITE, &old_prot) != 0);

    // 9. Reject overlapping recursive updates before they touch owned arrays.
    autolistinit_t ali_re;
    memset(&ali_re, 0, sizeof(ali_re));
    guest_tvd tvd_re;
    init_guest_tvd(&tvd_re);
    tvd_re.has_stack = 0;
    tvd_re.sort_count = 0;
    tvd_re.reenter_fn = update_ali;
    tvd_re.reenter_pali = &ali_re;
    CHECK(update_ali(&tvd_re.vtbl, NULL, &ali_re) == S_OK);
    CHECK(tvd_re.reenter_hits == 1);

    CHECK(VirtualFree(region, 0, MEM_RELEASE) != 0);
    puts("PASS zero_list244");
    return 0;
}
