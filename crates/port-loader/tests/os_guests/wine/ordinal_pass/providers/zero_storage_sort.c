// Dynamic Win64 guest checks for windows.storage.dll sort-column array and
// FS-folder slow-column exports: CreateSortColumnArray,
// STORAGE_CreateSortColumnArrayFromListDesc, and CFSFolder_AdjustForSlowColumn.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define HR_UNEXPECTED ((HRESULT)0x8000FFFFL)
#define SHCOLSTATE_SLOW_DEFAULT_OR 0x00020060u

typedef struct {
    GUID fmtid;
    DWORD pid;
} raw_pkey;

typedef struct {
    raw_pkey propkey;
    int direction;
} raw_sort_column;

typedef char assert_raw_pkey_size[(sizeof(raw_pkey) == 20) ? 1 : -1];
typedef char assert_raw_sort_column_size[(sizeof(raw_sort_column) == 24) ? 1 : -1];

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static int sc_eq(const raw_sort_column *a, const raw_sort_column *b) {
    return memcmp(a, b, sizeof(raw_sort_column)) == 0;
}

// Verified IIDs from windows.storage.dll .rdata & propsys.idl.
static const GUID k_iid_iunknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_isort_property_array = {
    0x7C063B2E, 0x1D24, 0x40B4, {0xAC, 0x0B, 0xD3, 0x49, 0xA6, 0xDB, 0xF7, 0x79}};
static const GUID k_iid_isort_column_array = {
    0x6DFC60FB, 0xF2E9, 0x459B, {0xBE, 0xB5, 0x28, 0x8F, 0x1A, 0x7C, 0x7D, 0x54}};
static const GUID k_iid_isort_column_array_init = {
    0xE70C4A71, 0xA5A1, 0x40F2, {0x84, 0xEB, 0x9A, 0x90, 0x81, 0xE2, 0x46, 0xA9}};
static const GUID k_iid_iproperty_description = {
    0x6F79D558, 0x3E96, 0x4549, {0xA1, 0xD1, 0x7D, 0x75, 0xD2, 0x28, 0x88, 0x14}};
static const GUID k_iid_iproperty_description_list = {
    0x1F9FC1D0, 0xC39B, 0x4B26, {0x81, 0x7F, 0x01, 0x19, 0x67, 0xD3, 0x44, 0x0E}};
static const GUID k_iid_bogus = {
    0x11111111, 0x2222, 0x3333, {0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55}};

// Standard property keys.
static const raw_pkey k_pkey_item_name_display = {
    {0xB725F130, 0x47EF, 0x101A, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}}, 10};
static const raw_pkey k_pkey_size = {
    {0xB725F130, 0x47EF, 0x101A, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}}, 12};
static const raw_pkey k_pkey_date_modified = {
    {0xB725F130, 0x47EF, 0x101A, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}}, 14};
static const raw_pkey k_pkey_title = {
    {0xF29F85E0, 0x4FF9, 0x1068, {0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9}}, 2};
static const raw_pkey k_pkey_storage_provider_status = {
    {0xFCEFF153, 0xE839, 0x4CF3, {0xA9, 0xE7, 0xEA, 0x22, 0x83, 0x20, 0x94, 0xB8}}, 103};

// Export function pointer types.
typedef HRESULT (WINAPI *pfn_create_sort_column_array)(
    UINT, const raw_sort_column *, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_create_sort_from_list_desc)(void *, void **);
typedef void (WINAPI *pfn_adjust_for_slow_column)(void *, UINT, DWORD *);
typedef HRESULT (WINAPI *pfn_ps_get_pdl_from_string)(LPCWSTR, const GUID *, void **);

// Minimal explicit COM vtable definitions.
typedef struct unk_iface unk_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(unk_iface *, const GUID *, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(unk_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(unk_iface *);
} unk_vtbl;
struct unk_iface { const unk_vtbl *lpVtbl; };

typedef struct sca_iface sca_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(sca_iface *, const GUID *, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(sca_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(sca_iface *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(sca_iface *, UINT *);
    HRESULT (STDMETHODCALLTYPE *GetAt)(sca_iface *, UINT, raw_sort_column *);
    HRESULT (STDMETHODCALLTYPE *GetSortType)(sca_iface *, UINT *);
} sca_vtbl;
struct sca_iface { const sca_vtbl *lpVtbl; };

typedef struct sca_init_iface sca_init_iface;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(sca_init_iface *, const GUID *, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(sca_init_iface *);
    ULONG (STDMETHODCALLTYPE *Release)(sca_init_iface *);
    HRESULT (STDMETHODCALLTYPE *Initialize)(
        sca_init_iface *, UINT, const raw_sort_column *, UINT);
} sca_init_vtbl;
struct sca_init_iface { const sca_init_vtbl *lpVtbl; };

// --- Guest COM object: IListDescription (slot 7 = GetSortColumn) ---

typedef struct guest_list_desc guest_list_desc;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_list_desc *, const GUID *, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_list_desc *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_list_desc *);
    HRESULT (STDMETHODCALLTYPE *Slot3)(guest_list_desc *);
    HRESULT (STDMETHODCALLTYPE *Slot4)(guest_list_desc *);
    HRESULT (STDMETHODCALLTYPE *Slot5)(guest_list_desc *);
    HRESULT (STDMETHODCALLTYPE *Slot6)(guest_list_desc *);
    HRESULT (STDMETHODCALLTYPE *GetSortColumn)(
        guest_list_desc *, UINT, raw_pkey *, int *);
} guest_list_desc_vtbl;
struct guest_list_desc {
    const guest_list_desc_vtbl *lpVtbl;
    LONG refs;
    UINT calls;
    BOOL infinite;
    UINT count;
    raw_sort_column cols[5];
};

static HRESULT STDMETHODCALLTYPE gld_qi(guest_list_desc *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE gld_addref(guest_list_desc *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG STDMETHODCALLTYPE gld_release(guest_list_desc *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT STDMETHODCALLTYPE gld_unused(guest_list_desc *self) {
    (void)self;
    return E_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gld_get_sort_column(
    guest_list_desc *self,
    UINT idx,
    raw_pkey *pkey,
    int *dir
) {
    self->calls++;
    if (self->infinite) {
        *pkey = k_pkey_item_name_display;
        *dir = 1;
        return S_OK;
    }
    if (idx >= self->count) {
        return E_FAIL;
    }
    *pkey = self->cols[idx].propkey;
    *dir = self->cols[idx].direction;
    return S_OK;
}

static const guest_list_desc_vtbl k_gld_vtbl = {
    gld_qi, gld_addref, gld_release,
    gld_unused, gld_unused, gld_unused, gld_unused,
    gld_get_sort_column,
};

// --- Guest COM objects: IPropertyDescription & IPropertyDescriptionList ---

typedef struct guest_prop_desc guest_prop_desc;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_prop_desc *, const GUID *, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_prop_desc *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_prop_desc *);
    HRESULT (STDMETHODCALLTYPE *GetPropertyKey)(guest_prop_desc *, raw_pkey *);
} guest_prop_desc_vtbl;
struct guest_prop_desc {
    const guest_prop_desc_vtbl *lpVtbl;
    LONG refs;
    UINT releases;
    raw_pkey key;
    BOOL fail_key;
};

static HRESULT STDMETHODCALLTYPE gpd_qi(guest_prop_desc *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iproperty_description)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE gpd_addref(guest_prop_desc *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG STDMETHODCALLTYPE gpd_release(guest_prop_desc *self) {
    self->releases++;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT STDMETHODCALLTYPE gpd_get_property_key(guest_prop_desc *self, raw_pkey *out) {
    if (self->fail_key) return E_FAIL;
    *out = self->key;
    return S_OK;
}

static const guest_prop_desc_vtbl k_gpd_vtbl = {
    gpd_qi, gpd_addref, gpd_release, gpd_get_property_key,
};

typedef struct guest_pdl guest_pdl;
typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(guest_pdl *, const GUID *, void **);
    ULONG (STDMETHODCALLTYPE *AddRef)(guest_pdl *);
    ULONG (STDMETHODCALLTYPE *Release)(guest_pdl *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(guest_pdl *, UINT *);
    HRESULT (STDMETHODCALLTYPE *GetAt)(guest_pdl *, UINT, const GUID *, void **);
} guest_pdl_vtbl;
struct guest_pdl {
    const guest_pdl_vtbl *lpVtbl;
    LONG refs;
    guest_prop_desc *desc;
    BOOL fail_at;
    BOOL write_on_fail;
    BOOL saw_pd_iid;
};

static HRESULT STDMETHODCALLTYPE gpdl_qi(guest_pdl *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iproperty_description_list)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE gpdl_addref(guest_pdl *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG STDMETHODCALLTYPE gpdl_release(guest_pdl *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT STDMETHODCALLTYPE gpdl_get_count(guest_pdl *self, UINT *pc) {
    (void)self;
    if (!pc) return E_POINTER;
    *pc = 1;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE gpdl_get_at(
    guest_pdl *self,
    UINT idx,
    const GUID *riid,
    void **ppv
) {
    (void)idx;
    if (!ppv) return E_POINTER;
    self->saw_pd_iid = guid_eq(riid, &k_iid_iproperty_description);
    if (self->fail_at) {
        if (self->write_on_fail && self->desc) {
            InterlockedIncrement(&self->desc->refs);
            *ppv = self->desc;
        } else {
            *ppv = NULL;
        }
        return E_FAIL;
    }
    InterlockedIncrement(&self->desc->refs);
    *ppv = self->desc;
    return S_OK;
}

static const guest_pdl_vtbl k_gpdl_vtbl = {
    gpdl_qi, gpdl_addref, gpdl_release, gpdl_get_count, gpdl_get_at,
};

static const unsigned char k_non_exec_rodata[16] = {
    0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3,
    0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3, 0xC3,
};

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE ps = LoadLibraryW(L"propsys.dll");
    CHECK(ws && ps);

    pfn_create_sort_column_array p_create_sca =
        (pfn_create_sort_column_array)(void *)GetProcAddress(ws, "CreateSortColumnArray");
    pfn_create_sort_from_list_desc p_from_ld =
        (pfn_create_sort_from_list_desc)(void *)GetProcAddress(
            ws, "STORAGE_CreateSortColumnArrayFromListDesc");
    pfn_adjust_for_slow_column p_adjust_slow =
        (pfn_adjust_for_slow_column)(void *)GetProcAddress(ws, "CFSFolder_AdjustForSlowColumn");
    pfn_ps_get_pdl_from_string p_get_pdl =
        (pfn_ps_get_pdl_from_string)(void *)GetProcAddress(
            ps, "PSGetPropertyDescriptionListFromString");
    CHECK(p_create_sca && p_from_ld && p_adjust_slow && p_get_pdl);

    // 1. CreateSortColumnArray: unaligned input/output, COM identity, blocked 32-byte IID,
    //    ISortColumnArrayInit re-initialization, and negative cases.
    raw_sort_column cols4[4] = {
        {k_pkey_item_name_display, 1},
        {k_pkey_size, -1},
        {k_pkey_date_modified, -1},
        {k_pkey_title, 1},
    };
    unsigned char in_raw[2 + sizeof(raw_sort_column) * 2];
    memset(in_raw, 0x5A, sizeof(in_raw));
    memcpy(in_raw + 1, &cols4[0], sizeof(raw_sort_column));
    memcpy(in_raw + 1 + sizeof(raw_sort_column), &cols4[1], sizeof(raw_sort_column));

    unsigned char out_raw[2 + sizeof(void *)];
    memset(out_raw, 0xA5, sizeof(out_raw));
    CHECK(p_create_sca(
        1,
        (const raw_sort_column *)(in_raw + 1),
        2,
        &k_iid_isort_column_array,
        (void **)(out_raw + 1)) == S_OK);
    CHECK(out_raw[0] == 0xA5 && out_raw[sizeof(out_raw) - 1] == 0xA5);

    sca_iface *sca = NULL;
    memcpy(&sca, out_raw + 1, sizeof(sca));
    CHECK(sca != NULL);

    // Unaligned GetCount & GetSortType.
    unsigned char u32_raw[6];
    memset(u32_raw, 0x3C, sizeof(u32_raw));
    UINT got_u32 = 0;
    CHECK(sca->lpVtbl->GetCount(sca, (UINT *)(u32_raw + 1)) == S_OK);
    CHECK(u32_raw[0] == 0x3C && u32_raw[5] == 0x3C);
    memcpy(&got_u32, u32_raw + 1, sizeof(got_u32));
    CHECK(got_u32 == 2);

    CHECK(sca->lpVtbl->GetSortType(sca, (UINT *)(u32_raw + 1)) == S_OK);
    CHECK(u32_raw[0] == 0x3C && u32_raw[5] == 0x3C);
    memcpy(&got_u32, u32_raw + 1, sizeof(got_u32));
    CHECK(got_u32 == 1);

    // Unaligned GetAt for valid and out-of-range indices.
    unsigned char col_raw[2 + sizeof(raw_sort_column)];
    memset(col_raw, 0xCC, sizeof(col_raw));
    raw_sort_column got_col;
    raw_sort_column zero_col;
    memset(&zero_col, 0, sizeof(zero_col));

    CHECK(sca->lpVtbl->GetAt(sca, 0, (raw_sort_column *)(col_raw + 1)) == S_OK);
    CHECK(col_raw[0] == 0xCC && col_raw[sizeof(col_raw) - 1] == 0xCC);
    memcpy(&got_col, col_raw + 1, sizeof(got_col));
    CHECK(sc_eq(&got_col, &cols4[0]));

    CHECK(sca->lpVtbl->GetAt(sca, 1, (raw_sort_column *)(col_raw + 1)) == S_OK);
    memcpy(&got_col, col_raw + 1, sizeof(got_col));
    CHECK(sc_eq(&got_col, &cols4[1]));

    CHECK(sca->lpVtbl->GetAt(sca, 2, (raw_sort_column *)(col_raw + 1)) == HR_UNEXPECTED);
    CHECK(col_raw[0] == 0xCC && col_raw[sizeof(col_raw) - 1] == 0xCC);
    memcpy(&got_col, col_raw + 1, sizeof(got_col));
    CHECK(sc_eq(&got_col, &zero_col));

    // COM identity + blocked IID_ISortPropertyArray once initialized from SORTCOLUMN.
    unk_iface *unk1 = NULL;
    unk_iface *unk2 = NULL;
    sca_init_iface *sca_init = NULL;
    void *blocked = (void *)(UINT_PTR)1;
    CHECK(sca->lpVtbl->QueryInterface(sca, &k_iid_iunknown, (void **)&unk1) == S_OK && unk1);
    CHECK(sca->lpVtbl->QueryInterface(
        sca, &k_iid_isort_column_array_init, (void **)&sca_init) == S_OK && sca_init);
    CHECK(sca_init->lpVtbl->QueryInterface(sca_init, &k_iid_iunknown, (void **)&unk2) == S_OK);
    CHECK(unk1 == unk2);
    CHECK(sca->lpVtbl->QueryInterface(sca, &k_iid_isort_property_array, &blocked) == E_NOINTERFACE);
    CHECK(blocked == NULL);

    // ISortColumnArrayInit::Initialize updates to 4 columns; rejecting 5 preserves state.
    CHECK(sca_init->lpVtbl->Initialize(sca_init, 2, cols4, 4) == S_OK);
    CHECK(sca_init->lpVtbl->Initialize(sca_init, 9, cols4, 5) == HR_UNEXPECTED);
    UINT cnt = 0, stype = 0;
    CHECK(sca->lpVtbl->GetCount(sca, &cnt) == S_OK && cnt == 4);
    CHECK(sca->lpVtbl->GetSortType(sca, &stype) == S_OK && stype == 2);
    CHECK(sca->lpVtbl->GetAt(sca, 3, &got_col) == S_OK && sc_eq(&got_col, &cols4[3]));

    CHECK(sca->lpVtbl->GetCount(sca, NULL) == E_POINTER);
    CHECK(sca->lpVtbl->GetAt(sca, 0, NULL) == E_POINTER);
    CHECK(sca->lpVtbl->GetSortType(sca, NULL) == E_POINTER);

    CHECK(unk2->lpVtbl->Release(unk2) == 3);
    CHECK(unk1->lpVtbl->Release(unk1) == 2);
    CHECK(sca_init->lpVtbl->Release(sca_init) == 1);
    CHECK(sca->lpVtbl->Release(sca) == 0);

    // Zero-column array with NULL rgSortColumns.
    sca_iface *empty_sca = NULL;
    CHECK(p_create_sca(3, NULL, 0, &k_iid_isort_column_array, (void **)&empty_sca) == S_OK);
    CHECK(empty_sca != NULL);
    CHECK(empty_sca->lpVtbl->GetCount(empty_sca, &cnt) == S_OK && cnt == 0);
    CHECK(empty_sca->lpVtbl->GetSortType(empty_sca, &stype) == S_OK && stype == 3);
    CHECK(empty_sca->lpVtbl->Release(empty_sca) == 0);

    // Negative constructor paths.
    void *neg_out = (void *)(UINT_PTR)1;
    CHECK(p_create_sca(0, NULL, 0, &k_iid_isort_column_array, NULL) == E_POINTER);
    CHECK(p_create_sca(0, NULL, 0, NULL, &neg_out) == E_POINTER && neg_out == NULL);
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_create_sca(0, cols4, 5, &k_iid_isort_column_array, &neg_out) == HR_UNEXPECTED);
    CHECK(neg_out == NULL);
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_create_sca(0, NULL, 1, &k_iid_isort_column_array, &neg_out) == E_INVALIDARG);
    CHECK(neg_out == NULL);
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_create_sca(0, cols4, 1, &k_iid_bogus, &neg_out) == E_NOINTERFACE && neg_out == NULL);

    // 2. STORAGE_CreateSortColumnArrayFromListDesc: guest IListDescription callbacks,
    //    unaligned out pointer, count validation, infinite-loop bound, and exec-slot checks.
    guest_list_desc gld;
    memset(&gld, 0, sizeof(gld));
    gld.lpVtbl = &k_gld_vtbl;
    gld.refs = 1;
    gld.count = 3;
    gld.cols[0] = cols4[0];
    gld.cols[1] = cols4[1];
    gld.cols[2] = cols4[2];
    gld.cols[3] = cols4[3];
    gld.cols[4].propkey = k_pkey_storage_provider_status;
    gld.cols[4].direction = 1;

    memset(out_raw, 0x6B, sizeof(out_raw));
    CHECK(p_from_ld(&gld, (void **)(out_raw + 1)) == S_OK);
    CHECK(out_raw[0] == 0x6B && out_raw[sizeof(out_raw) - 1] == 0x6B);
    CHECK(gld.calls == 4 && gld.refs == 1);
    sca = NULL;
    memcpy(&sca, out_raw + 1, sizeof(sca));
    CHECK(sca != NULL);
    CHECK(sca->lpVtbl->GetCount(sca, &cnt) == S_OK && cnt == 3);
    CHECK(sca->lpVtbl->GetSortType(sca, &stype) == S_OK && stype == 0);
    for (UINT i = 0; i < 3; i++) {
        CHECK(sca->lpVtbl->GetAt(sca, i, &got_col) == S_OK && sc_eq(&got_col, &gld.cols[i]));
    }
    CHECK(sca->lpVtbl->Release(sca) == 0);

    // 0 columns -> E_INVALIDARG.
    gld.count = 0;
    gld.calls = 0;
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_from_ld(&gld, &neg_out) == E_INVALIDARG && neg_out == NULL && gld.calls == 1);

    // 5 columns -> E_UNEXPECTED.
    gld.count = 5;
    gld.calls = 0;
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_from_ld(&gld, &neg_out) == HR_UNEXPECTED && neg_out == NULL && gld.calls == 6);

    // Always-succeeding callback terminates cleanly at scan cap -> E_UNEXPECTED.
    gld.infinite = TRUE;
    gld.calls = 0;
    neg_out = (void *)(UINT_PTR)1;
    CHECK(p_from_ld(&gld, &neg_out) == HR_UNEXPECTED && neg_out == NULL && gld.calls == 64);

    // Null / invalid / non-executable vtable slot checks.
    CHECK(p_from_ld(NULL, &neg_out) == E_INVALIDARG && neg_out == NULL);
    CHECK(p_from_ld(&gld, NULL) == E_POINTER);

    void *null_slot_vtbl[8] = {0};
    void *bad_null_obj = null_slot_vtbl;
    CHECK(p_from_ld(&bad_null_obj, &neg_out) == E_NOTIMPL && neg_out == NULL);

    void *rodata_slot_vtbl[8] = {0};
    rodata_slot_vtbl[7] = (void *)(UINT_PTR)k_non_exec_rodata;
    void *bad_rodata_obj = rodata_slot_vtbl;
    CHECK(p_from_ld(&bad_rodata_obj, &neg_out) == E_POINTER && neg_out == NULL);

    unsigned char stack_non_exec[16];
    memset(stack_non_exec, 0xC3, sizeof(stack_non_exec));
    void *stack_slot_vtbl[8] = {0};
    stack_slot_vtbl[7] = (void *)stack_non_exec;
    void *bad_stack_obj = stack_slot_vtbl;
    CHECK(p_from_ld(&bad_stack_obj, &neg_out) == E_POINTER && neg_out == NULL);

    // 3. CFSFolder_AdjustForSlowColumn: real propsys.dll provider + guest callbacks + safety.
    unk_iface *pdl = NULL;
    CHECK(p_get_pdl(
        L"prop:System.ItemNameDisplay;System.PercentFull;System.Title;System.Size",
        &k_iid_iproperty_description_list,
        (void **)&pdl) == S_OK && pdl != NULL);

    // Elem 0: System.ItemNameDisplay (fast FS table -> +0x0).
    DWORD cs_flags = 0x1;
    p_adjust_slow(pdl, 0, &cs_flags);
    CHECK(cs_flags == 0x1);

    // Elem 1: System.PercentFull (slow FS table -> +0x20).
    cs_flags = 0x1;
    p_adjust_slow(pdl, 1, &cs_flags);
    CHECK(cs_flags == 0x21);

    // Elem 2: System.Title (not in FS tables -> +0x20060), unaligned output buffer.
    unsigned char flags_raw[6];
    memset(flags_raw, 0x7D, sizeof(flags_raw));
    cs_flags = 0x1;
    memcpy(flags_raw + 1, &cs_flags, sizeof(cs_flags));
    p_adjust_slow(pdl, 2, (DWORD *)(flags_raw + 1));
    CHECK(flags_raw[0] == 0x7D && flags_raw[5] == 0x7D);
    memcpy(&cs_flags, flags_raw + 1, sizeof(cs_flags));
    CHECK(cs_flags == (0x1u | SHCOLSTATE_SLOW_DEFAULT_OR));

    // Elem 3: System.Size (fast FS table -> +0x0).
    cs_flags = 0x4;
    p_adjust_slow(pdl, 3, &cs_flags);
    CHECK(cs_flags == 0x4);

    // Elem 4: out-of-range -> untouched.
    cs_flags = 0x8;
    p_adjust_slow(pdl, 4, &cs_flags);
    CHECK(cs_flags == 0x8);

    CHECK(pdl->lpVtbl->Release(pdl) == 0);

    // Guest IPropertyDescriptionList + IPropertyDescription: bit-31 StorageProvider key & lifetimes.
    guest_prop_desc gpd = {&k_gpd_vtbl, 0, 0, k_pkey_storage_provider_status, FALSE};
    guest_pdl gpdl = {&k_gpdl_vtbl, 1, &gpd, FALSE, FALSE, FALSE};
    cs_flags = 0x1;
    p_adjust_slow(&gpdl, 0, &cs_flags);
    CHECK(gpdl.saw_pd_iid && cs_flags == 0x80000021u && gpd.refs == 0 && gpd.releases == 1);

    // Failing GetPropertyKey preserves flags and still releases IPropertyDescription.
    gpd.fail_key = TRUE;
    gpd.releases = 0;
    cs_flags = 0x11;
    p_adjust_slow(&gpdl, 0, &cs_flags);
    CHECK(cs_flags == 0x11 && gpd.refs == 0 && gpd.releases == 1);

    // Failing GetAt that still wrote ppd releases it safely.
    gpdl.fail_at = TRUE;
    gpdl.write_on_fail = TRUE;
    gpd.releases = 0;
    cs_flags = 0x22;
    p_adjust_slow(&gpdl, 0, &cs_flags);
    CHECK(cs_flags == 0x22 && gpd.refs == 0 && gpd.releases == 1);

    // Null & non-executable slot rejection.
    p_adjust_slow(NULL, 0, &cs_flags);
    CHECK(cs_flags == 0x22);
    p_adjust_slow(&gpdl, 0, NULL);

    void *bad_pdl_vtbl[5] = {0};
    bad_pdl_vtbl[4] = (void *)(UINT_PTR)k_non_exec_rodata;
    void *bad_pdl_obj = bad_pdl_vtbl;
    p_adjust_slow(&bad_pdl_obj, 0, &cs_flags);
    CHECK(cs_flags == 0x22);

    void *bad_pd_vtbl[4] = {0};
    bad_pd_vtbl[2] = (void *)(UINT_PTR)gpd_release;
    bad_pd_vtbl[3] = (void *)(UINT_PTR)stack_non_exec;
    gpd.lpVtbl = (const guest_prop_desc_vtbl *)bad_pd_vtbl;
    gpd.fail_key = FALSE;
    gpd.releases = 0;
    gpdl.fail_at = FALSE;
    p_adjust_slow(&gpdl, 0, &cs_flags);
    CHECK(cs_flags == 0x22 && gpd.refs == 0 && gpd.releases == 1);

    puts("PASS zero_storage_sort");
    return 0;
}
