// Dynamic Win64 guest checks for windows.storage.dll named-only export
// STORAGE_FillResultWithNullForKeys:
//   HRESULT WINAPI STORAGE_FillResultWithNullForKeys(
//       IQueryResult *pqr, IPropertyKeyStore *ppks, int fOverwrite);
//
// Verified AMD64 windows.storage.dll 10.0.10240.16384 (PDB 327062DA...1,
// #180 RVA 0x40f490 -> 0x993f8, cold 0x2363c8):
//   - Named-only export (no ordinal #180 / #550 in windows.storage.dll).
//   - No QueryInterface / AddRef / Release calls on pqr or ppks.
//   - hr = ppks->GetKeyCount(&n) (slot 3); if (hr < 0) return hr.
//   - For i in 0..n: if ppks->GetKeyAt(i, &key) (slot 4) >= 0, call
//     pqr->SetValue(&key, &vt_null_24b) (slot 6, ignoring HRESULT) whenever
//     fOverwrite == 1 || pqr->GetState(&key, &st) (slot 8) < 0 || st == PSC_DIRTY(2).
//   - Return hr.
//
// Exercises:
//   - Genuine guest positive via PSCreateMemoryPropertyStore(IID_IPropertyStoreCache)
//     and propsys.dll ordinal #408 (PSCreatePropertyKeyStore), overwrite/dirty/state
//     preservation, exact fOverwrite == 1 semantics, and empty key store.
//   - Custom x86-64 guest COM objects: zero QI/AddRef/Release, GetKeyCount failure
//     and S_FALSE preservation, GetKeyAt failure skip, SetValue HRESULT ignored,
//     fOverwrite == 1 skipping slot 8, const input buffer mutation isolation,
//     negative/bounded counts.
//   - Guest negative checks: NULL, PAGE_NOACCESS, PAGE_GUARD, short heap block,
//     NULL vtable, non-executable slot pointers, NULL required slots.
//   - Callback revocation (HeapFree + ABA reuse, VirtualProtect PAGE_NOACCESS,
//     vtable swap) and bounded reentrancy.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define K448_S_OK                   ((HRESULT)0x00000000L)
#define K448_S_FALSE                ((HRESULT)0x00000001L)
#define K448_E_NOTIMPL              ((HRESULT)0x80004001L)
#define K448_E_POINTER              ((HRESULT)0x80004003L)
#define K448_E_FAIL                 ((HRESULT)0x80004005L)
#define K448_E_UNEXPECTED           ((HRESULT)0x8000FFFFL)
#define K448_TYPE_E_ELEMENTNOTFOUND ((HRESULT)0x8002802BL)
#define K448_STG_E_ACCESSDENIED     ((HRESULT)0x80030005L)
#define K448_E_INVALIDARG           ((HRESULT)0x80070057L)

#define K448_PSC_NORMAL             0u
#define K448_PSC_NOTINSOURCE        1u
#define K448_PSC_DIRTY              2u
#define K448_PSC_READONLY           3u

#define K448_VT_NULL                1u
#define K448_VT_UI4                 19u

#define K448_PAGE_STRIDE            0x4000u
#define K448_MAX_REENTRANCY_DEPTH   8u

typedef struct {
    GUID  fmtid;
    DWORD pid;
} K448_PROPERTYKEY;

typedef struct {
    uint16_t vt;
    uint16_t wReserved1;
    uint16_t wReserved2;
    uint16_t wReserved3;
    uint64_t val_lo;
    uint64_t val_hi;
} K448_PROPVARIANT;

_Static_assert(sizeof(GUID) == 16u, "GUID size");
_Static_assert(sizeof(K448_PROPERTYKEY) == 20u, "PROPERTYKEY size");
_Static_assert(offsetof(K448_PROPERTYKEY, pid) == 16u, "PROPERTYKEY pid offset");
_Static_assert(sizeof(K448_PROPVARIANT) == 24u, "PROPVARIANT size");
_Static_assert(offsetof(K448_PROPVARIANT, val_lo) == 8u, "PROPVARIANT payload offset");

typedef struct K448_PropStoreCache K448_PropStoreCache;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(K448_PropStoreCache *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(K448_PropStoreCache *);
    ULONG   (WINAPI *Release)(K448_PropStoreCache *);
    HRESULT (WINAPI *GetCount)(K448_PropStoreCache *, DWORD *);
    HRESULT (WINAPI *GetAt)(K448_PropStoreCache *, DWORD, K448_PROPERTYKEY *);
    HRESULT (WINAPI *GetValue)(K448_PropStoreCache *, const K448_PROPERTYKEY *, K448_PROPVARIANT *);
    HRESULT (WINAPI *SetValue)(K448_PropStoreCache *, const K448_PROPERTYKEY *, const K448_PROPVARIANT *);
    HRESULT (WINAPI *Commit)(K448_PropStoreCache *);
    HRESULT (WINAPI *GetState)(K448_PropStoreCache *, const K448_PROPERTYKEY *, DWORD *);
    HRESULT (WINAPI *GetValueAndState)(
        K448_PropStoreCache *, const K448_PROPERTYKEY *, K448_PROPVARIANT *, DWORD *);
    HRESULT (WINAPI *SetState)(K448_PropStoreCache *, const K448_PROPERTYKEY *, DWORD);
    HRESULT (WINAPI *SetValueAndState)(
        K448_PropStoreCache *, const K448_PROPERTYKEY *, const K448_PROPVARIANT *, DWORD);
} K448_PropStoreCacheVtbl;

struct K448_PropStoreCache {
    const K448_PropStoreCacheVtbl *lpVtbl;
};

_Static_assert(offsetof(K448_PropStoreCacheVtbl, SetValue) == 6u * sizeof(void *), "slot 6");
_Static_assert(offsetof(K448_PropStoreCacheVtbl, GetState) == 8u * sizeof(void *), "slot 8");
_Static_assert(offsetof(K448_PropStoreCacheVtbl, SetValueAndState) == 11u * sizeof(void *), "slot 11");

typedef struct K448_PropKeyStore K448_PropKeyStore;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(K448_PropKeyStore *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(K448_PropKeyStore *);
    ULONG   (WINAPI *Release)(K448_PropKeyStore *);
    HRESULT (WINAPI *GetKeyCount)(K448_PropKeyStore *, int *);
    HRESULT (WINAPI *GetKeyAt)(K448_PropKeyStore *, int, K448_PROPERTYKEY *);
    HRESULT (WINAPI *AppendKey)(K448_PropKeyStore *, const K448_PROPERTYKEY *);
    HRESULT (WINAPI *DeleteKey)(K448_PropKeyStore *, int);
    HRESULT (WINAPI *IsKeyInStore)(K448_PropKeyStore *, const K448_PROPERTYKEY *);
    HRESULT (WINAPI *RemoveKey)(K448_PropKeyStore *, const K448_PROPERTYKEY *);
    HRESULT (WINAPI *SetKeys)(K448_PropKeyStore *, const K448_PROPERTYKEY *, int);
} K448_PropKeyStoreVtbl;

struct K448_PropKeyStore {
    const K448_PropKeyStoreVtbl *lpVtbl;
};

_Static_assert(offsetof(K448_PropKeyStoreVtbl, GetKeyCount) == 3u * sizeof(void *), "slot 3");
_Static_assert(offsetof(K448_PropKeyStoreVtbl, GetKeyAt) == 4u * sizeof(void *), "slot 4");

typedef HRESULT (WINAPI *fn_fill_null)(void *pqr, void *ppks, int fOverwrite);
typedef HRESULT (WINAPI *fn_create_mem_store)(const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *fn_create_key_store)(
    const K448_PROPERTYKEY *rgkeys, UINT cKeys, const GUID *riid, void **ppv);

static const GUID kIID_IPropertyStoreCache = {
    0x3017056du, 0x9a91u, 0x4e90u,
    { 0x93u, 0x7du, 0x74u, 0x6cu, 0x72u, 0xabu, 0xbfu, 0x4fu }
};
static const GUID kIID_IPropertyKeyStore = {
    0x75bd59aau, 0xf23bu, 0x4963u,
    { 0xabu, 0xa4u, 0x0bu, 0x35u, 0x57u, 0x52u, 0xa9u, 0x1bu }
};
static const GUID kTestFmtId = {
    0xa1b2c3d4u, 0x1122u, 0x3344u,
    { 0x55u, 0x66u, 0x77u, 0x88u, 0x99u, 0xaau, 0xbbu, 0xccu }
};

static const uint8_t kExpectedVtNullBytes[24] = {
    (uint8_t)K448_VT_NULL, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
    0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u,
    0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u
};

static K448_PROPERTYKEY make_key(DWORD pid) {
    K448_PROPERTYKEY k;
    k.fmtid = kTestFmtId;
    k.pid = pid;
    return k;
}

static K448_PROPVARIANT make_ui4(uint32_t v) {
    K448_PROPVARIANT pv;
    memset(&pv, 0, sizeof(pv));
    pv.vt = K448_VT_UI4;
    pv.val_lo = (uint64_t)v;
    return pv;
}

static int is_exact_vt_null(const K448_PROPVARIANT *pv) {
    return memcmp(pv, kExpectedVtNullBytes, sizeof(kExpectedVtNullBytes)) == 0;
}

static int is_exact_ui4(const K448_PROPVARIANT *pv, uint32_t expected) {
    return pv->vt == K448_VT_UI4
        && pv->wReserved1 == 0u
        && pv->wReserved2 == 0u
        && pv->wReserved3 == 0u
        && pv->val_lo == (uint64_t)expected
        && pv->val_hi == 0u;
}

// ---------------------------------------------------------------------------
// Custom guest COM fixtures (x86-64 callbacks)
// ---------------------------------------------------------------------------

typedef struct GuestKeyStore GuestKeyStore;
typedef struct GuestResult GuestResult;

struct GuestKeyStore {
    const K448_PropKeyStoreVtbl *lpVtbl;
    HRESULT count_hr;
    int count_val;
    K448_PROPERTYKEY keys[4];
    int fail_index;
    DWORD qi_or_ref_calls;
    DWORD get_count_calls;
    DWORD get_key_at_calls;
    DWORD alt_called;
    void *revoke_target_pqr;
    int revoke_via_heap_aba;
    void *aba_reused_block;
    fn_fill_null reenter_fn;
    void *reenter_pqr;
    HRESULT reenter_last_hr;
    DWORD reenter_count;
};

struct GuestResult {
    const K448_PropStoreCacheVtbl *lpVtbl;
    DWORD qi_or_ref_calls;
    DWORD get_state_calls;
    DWORD set_value_calls;
    HRESULT set_value_hr;
    int corrupt_inputs;
    int all_null_pv_exact;
    DWORD set_pids[8];
    size_t set_pid_count;
    int protect_self_in_get_state;
    GuestKeyStore *swap_ks_vtbl_in_set_value;
    const K448_PropKeyStoreVtbl *alt_ks_vtbl;
};

static const K448_PropStoreCacheVtbl g_guest_res_vtbl;

static HRESULT WINAPI gks_qi(K448_PropKeyStore *iface, const GUID *riid, void **ppv) {
    GuestKeyStore *self = (GuestKeyStore *)iface;
    (void)riid;
    self->qi_or_ref_calls++;
    if (ppv) {
        *ppv = NULL;
    }
    return K448_E_NOTIMPL;
}

static ULONG WINAPI gks_addref(K448_PropKeyStore *iface) {
    GuestKeyStore *self = (GuestKeyStore *)iface;
    self->qi_or_ref_calls++;
    return 1u;
}

static ULONG WINAPI gks_release(K448_PropKeyStore *iface) {
    GuestKeyStore *self = (GuestKeyStore *)iface;
    self->qi_or_ref_calls++;
    return 1u;
}

static HRESULT WINAPI gks_get_key_count(K448_PropKeyStore *iface, int *out_count) {
    GuestKeyStore *self = (GuestKeyStore *)iface;
    self->get_count_calls++;
    if (self->reenter_fn != NULL && self->reenter_pqr != NULL) {
        self->reenter_count++;
        HRESULT nested = self->reenter_fn(self->reenter_pqr, self, 1);
        self->reenter_last_hr = nested;
        return nested;
    }
    *out_count = self->count_val;
    return self->count_hr;
}

static HRESULT WINAPI gks_get_key_at(
    K448_PropKeyStore *iface, int index, K448_PROPERTYKEY *out_key
) {
    GuestKeyStore *self = (GuestKeyStore *)iface;
    self->get_key_at_calls++;
    if (self->revoke_via_heap_aba && self->revoke_target_pqr != NULL) {
        HANDLE heap = GetProcessHeap();
        void *victim = self->revoke_target_pqr;
        self->revoke_target_pqr = NULL;
        (void)HeapFree(heap, 0u, victim);
        GuestResult *reused = (GuestResult *)HeapAlloc(heap, HEAP_ZERO_MEMORY, sizeof(GuestResult));
        if (reused != NULL) {
            reused->lpVtbl = &g_guest_res_vtbl;
            reused->all_null_pv_exact = 1;
            self->aba_reused_block = reused;
        }
    }
    if (index == self->fail_index || index < 0 || index >= 4) {
        return K448_E_FAIL;
    }
    *out_key = self->keys[index];
    return K448_S_OK;
}

static const K448_PropKeyStoreVtbl g_guest_ks_vtbl = {
    gks_qi,
    gks_addref,
    gks_release,
    gks_get_key_count,
    gks_get_key_at,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL
};

static HRESULT WINAPI gks_alt_get_key_at(
    K448_PropKeyStore *iface, int index, K448_PROPERTYKEY *out_key
) {
    GuestKeyStore *self = (GuestKeyStore *)iface;
    (void)index;
    (void)out_key;
    self->alt_called++;
    return K448_E_FAIL;
}

static const K448_PropKeyStoreVtbl g_guest_ks_alt_vtbl = {
    gks_qi,
    gks_addref,
    gks_release,
    gks_get_key_count,
    gks_alt_get_key_at,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL
};

static HRESULT WINAPI gres_qi(K448_PropStoreCache *iface, const GUID *riid, void **ppv) {
    GuestResult *self = (GuestResult *)iface;
    (void)riid;
    self->qi_or_ref_calls++;
    if (ppv) {
        *ppv = NULL;
    }
    return K448_E_NOTIMPL;
}

static ULONG WINAPI gres_addref(K448_PropStoreCache *iface) {
    GuestResult *self = (GuestResult *)iface;
    self->qi_or_ref_calls++;
    return 1u;
}

static ULONG WINAPI gres_release(K448_PropStoreCache *iface) {
    GuestResult *self = (GuestResult *)iface;
    self->qi_or_ref_calls++;
    return 1u;
}

static HRESULT WINAPI gres_set_value(
    K448_PropStoreCache *iface,
    const K448_PROPERTYKEY *pkey,
    const K448_PROPVARIANT *ppropvar
) {
    GuestResult *self = (GuestResult *)iface;
    self->set_value_calls++;
    if (!is_exact_vt_null(ppropvar)) {
        self->all_null_pv_exact = 0;
    }
    if (self->set_pid_count < 8u) {
        self->set_pids[self->set_pid_count++] = pkey->pid;
    }
    if (self->corrupt_inputs) {
        // Hostile callback writes through const pointers; subsequent iterations must stay pristine.
        memset((void *)(uintptr_t)ppropvar, 0xCC, sizeof(K448_PROPVARIANT));
        ((K448_PROPERTYKEY *)(uintptr_t)pkey)->pid = 0xDEADBEEFu;
    }
    if (self->swap_ks_vtbl_in_set_value != NULL) {
        self->swap_ks_vtbl_in_set_value->lpVtbl = self->alt_ks_vtbl;
        self->swap_ks_vtbl_in_set_value = NULL;
    }
    return self->set_value_hr;
}

static HRESULT WINAPI gres_get_state(
    K448_PropStoreCache *iface,
    const K448_PROPERTYKEY *pkey,
    DWORD *pstate
) {
    GuestResult *self = (GuestResult *)iface;
    self->get_state_calls++;
    DWORD pid = pkey->pid;
    if (self->corrupt_inputs) {
        // Hostile GetState mutates *pkey; SetValue must still see the original key.
        ((K448_PROPERTYKEY *)(uintptr_t)pkey)->pid = 0xBAD00000u;
    }
    if (self->protect_self_in_get_state) {
        DWORD old_prot = 0u;
        self->protect_self_in_get_state = 0;
        (void)VirtualProtect(self, K448_PAGE_STRIDE, PAGE_NOACCESS, &old_prot);
        *pstate = K448_PSC_DIRTY;
        return K448_S_OK;
    }
    if (pid == 100u) {
        *pstate = K448_PSC_DIRTY;
        return K448_S_OK;
    }
    if (pid == 200u) {
        *pstate = K448_PSC_NORMAL;
        return K448_S_OK;
    }
    return K448_TYPE_E_ELEMENTNOTFOUND;
}

static const K448_PropStoreCacheVtbl g_guest_res_vtbl = {
    gres_qi,
    gres_addref,
    gres_release,
    NULL,
    NULL,
    NULL,
    gres_set_value,
    NULL,
    gres_get_state,
    NULL,
    NULL,
    NULL
};

static const K448_PropStoreCacheVtbl g_guest_res_no_slot8_vtbl = {
    gres_qi,
    gres_addref,
    gres_release,
    NULL,
    NULL,
    NULL,
    gres_set_value,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL
};

static void init_guest_ks(GuestKeyStore *ks, HRESULT count_hr, int count_val) {
    memset(ks, 0, sizeof(*ks));
    ks->lpVtbl = &g_guest_ks_vtbl;
    ks->count_hr = count_hr;
    ks->count_val = count_val;
    ks->keys[0] = make_key(100u);
    ks->keys[1] = make_key(200u);
    ks->keys[2] = make_key(300u);
    ks->keys[3] = make_key(400u);
    ks->fail_index = -1;
}

static void init_guest_res(GuestResult *res) {
    memset(res, 0, sizeof(*res));
    res->lpVtbl = &g_guest_res_vtbl;
    res->set_value_hr = K448_S_OK;
    res->all_null_pv_exact = 1;
}

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE ps = LoadLibraryW(L"propsys.dll");
    CHECK(ws != NULL && ps != NULL);

    // Named-only export in windows.storage.dll (no ordinal #180 / #550).
    fn_fill_null p_fill =
        (fn_fill_null)(void *)GetProcAddress(ws, "STORAGE_FillResultWithNullForKeys");
    CHECK(p_fill != NULL);
    CHECK(GetProcAddress(ws, MAKEINTRESOURCEA(180)) == NULL);
    CHECK(GetProcAddress(ws, MAKEINTRESOURCEA(550)) == NULL);

    fn_create_mem_store p_create_store =
        (fn_create_mem_store)(void *)GetProcAddress(ps, "PSCreateMemoryPropertyStore");
    fn_create_key_store p_create_keys =
        (fn_create_key_store)(void *)GetProcAddress(ps, MAKEINTRESOURCEA(408));
    CHECK(p_create_store != NULL && p_create_keys != NULL);

    // 1. Genuine guest positive: PSCreateMemoryPropertyStore(IID_IPropertyStoreCache)
    //    + propsys.dll #408 (PSCreatePropertyKeyStore).
    K448_PropStoreCache *store = NULL;
    CHECK(p_create_store(&kIID_IPropertyStoreCache, (void **)&store) == K448_S_OK);
    CHECK(store != NULL);

    const K448_PROPERTYKEY k_missing = make_key(10u);
    const K448_PROPERTYKEY k_normal = make_key(20u);
    const K448_PROPERTYKEY k_dirty = make_key(30u);
    const K448_PROPERTYKEY k_notinsource = make_key(40u);
    const K448_PROPERTYKEY k_readonly = make_key(50u);
    const K448_PROPERTYKEY k_extra = make_key(60u);

    K448_PROPVARIANT pv_normal = make_ui4(101u);
    K448_PROPVARIANT pv_dirty = make_ui4(202u);
    K448_PROPVARIANT pv_notinsource = make_ui4(303u);
    K448_PROPVARIANT pv_readonly = make_ui4(404u);
    K448_PROPVARIANT pv_extra = make_ui4(505u);

    CHECK(store->lpVtbl->SetValueAndState(store, &k_normal, &pv_normal, K448_PSC_NORMAL) == K448_S_OK);
    CHECK(store->lpVtbl->SetValueAndState(store, &k_dirty, &pv_dirty, K448_PSC_DIRTY) == K448_S_OK);
    CHECK(store->lpVtbl->SetValueAndState(store, &k_notinsource, &pv_notinsource, K448_PSC_NOTINSOURCE) == K448_S_OK);
    CHECK(store->lpVtbl->SetValueAndState(store, &k_readonly, &pv_readonly, K448_PSC_READONLY) == K448_S_OK);
    CHECK(store->lpVtbl->SetValueAndState(store, &k_extra, &pv_extra, K448_PSC_DIRTY) == K448_S_OK);

    const K448_PROPERTYKEY key_list[5] = {
        k_missing, k_normal, k_dirty, k_notinsource, k_readonly
    };
    K448_PropKeyStore *real_ks = NULL;
    CHECK(p_create_keys(key_list, 5u, &kIID_IPropertyKeyStore, (void **)&real_ks) == K448_S_OK);
    CHECK(real_ks != NULL);

    // 1a. fOverwrite == 0: fills missing (GetState < 0) and PSC_DIRTY (2), preserves others.
    CHECK(p_fill(store, real_ks, 0) == K448_S_OK);

    K448_PROPVARIANT got;
    DWORD st = 0xFFFFFFFFu;

    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_missing, &got) == K448_S_OK);
    CHECK(is_exact_vt_null(&got));
    CHECK(store->lpVtbl->GetState(store, &k_missing, &st) == K448_S_OK && st == K448_PSC_NORMAL);

    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_dirty, &got) == K448_S_OK);
    CHECK(is_exact_vt_null(&got));
    CHECK(store->lpVtbl->GetState(store, &k_dirty, &st) == K448_S_OK && st == K448_PSC_DIRTY);

    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_normal, &got) == K448_S_OK);
    CHECK(is_exact_ui4(&got, 101u));
    CHECK(store->lpVtbl->GetState(store, &k_normal, &st) == K448_S_OK && st == K448_PSC_NORMAL);

    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_notinsource, &got) == K448_S_OK);
    CHECK(is_exact_ui4(&got, 303u));
    CHECK(store->lpVtbl->GetState(store, &k_notinsource, &st) == K448_S_OK && st == K448_PSC_NOTINSOURCE);

    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_readonly, &got) == K448_S_OK);
    CHECK(is_exact_ui4(&got, 404u));
    CHECK(store->lpVtbl->GetState(store, &k_readonly, &st) == K448_S_OK && st == K448_PSC_READONLY);

    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_extra, &got) == K448_S_OK);
    CHECK(is_exact_ui4(&got, 505u));
    CHECK(store->lpVtbl->GetState(store, &k_extra, &st) == K448_S_OK && st == K448_PSC_DIRTY);

    // 1b. Non-1 truthy fOverwrite (2 and -1) must NOT force overwrite (exact == 1 check).
    CHECK(p_fill(store, real_ks, 2) == K448_S_OK);
    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_normal, &got) == K448_S_OK && is_exact_ui4(&got, 101u));
    CHECK(store->lpVtbl->GetValue(store, &k_notinsource, &got) == K448_S_OK && is_exact_ui4(&got, 303u));
    CHECK(store->lpVtbl->GetValue(store, &k_readonly, &got) == K448_S_OK && is_exact_ui4(&got, 404u));

    CHECK(p_fill(store, real_ks, -1) == K448_S_OK);
    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_normal, &got) == K448_S_OK && is_exact_ui4(&got, 101u));

    // 1c. fOverwrite == 1 overwrites every listed key with exact VT_NULL; unlisted k_extra intact.
    CHECK(p_fill(store, real_ks, 1) == K448_S_OK);
    for (size_t i = 0u; i < 5u; ++i) {
        memset(&got, 0xAA, sizeof(got));
        CHECK(store->lpVtbl->GetValue(store, &key_list[i], &got) == K448_S_OK);
        CHECK(is_exact_vt_null(&got));
    }
    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_extra, &got) == K448_S_OK && is_exact_ui4(&got, 505u));

    // 1d. Empty key store is a no-op returning S_OK.
    K448_PropKeyStore *empty_ks = NULL;
    CHECK(p_create_keys(NULL, 0u, &kIID_IPropertyKeyStore, (void **)&empty_ks) == K448_S_OK);
    CHECK(empty_ks != NULL);
    CHECK(p_fill(store, empty_ks, 0) == K448_S_OK);
    CHECK(p_fill(store, empty_ks, 1) == K448_S_OK);
    memset(&got, 0xAA, sizeof(got));
    CHECK(store->lpVtbl->GetValue(store, &k_extra, &got) == K448_S_OK && is_exact_ui4(&got, 505u));

    // 2. Guest COM fixtures: no QI, hr preservation, GetKeyAt skip, SetValue hr ignored,
    //    const-input mutation isolation, fOverwrite == 1 skipping slot 8, count bounds.
    {
        GuestKeyStore gks;
        GuestResult gres;

        // 2a. GetKeyCount failure returns immediately with zero loop calls.
        init_guest_ks(&gks, K448_E_FAIL, 3);
        init_guest_res(&gres);
        CHECK(p_fill(&gres, &gks, 0) == K448_E_FAIL);
        CHECK(gks.get_count_calls == 1u);
        CHECK(gks.get_key_at_calls == 0u);
        CHECK(gres.get_state_calls == 0u);
        CHECK(gres.set_value_calls == 0u);
        CHECK(gks.qi_or_ref_calls == 0u && gres.qi_or_ref_calls == 0u);

        // 2b. GetKeyCount S_FALSE preserved, index 1 GetKeyAt fails, SetValue returns
        //     STG_E_ACCESSDENIED (ignored), hostile callbacks corrupt const inputs.
        init_guest_ks(&gks, K448_S_FALSE, 4);
        gks.fail_index = 1;
        init_guest_res(&gres);
        gres.set_value_hr = K448_STG_E_ACCESSDENIED;
        gres.corrupt_inputs = 1;
        CHECK(p_fill(&gres, &gks, 0) == K448_S_FALSE);
        CHECK(gks.qi_or_ref_calls == 0u && gres.qi_or_ref_calls == 0u);
        CHECK(gks.get_key_at_calls == 4u);
        CHECK(gres.get_state_calls == 3u);
        CHECK(gres.set_value_calls == 3u);
        CHECK(gres.all_null_pv_exact == 1);
        CHECK(gres.set_pid_count == 3u);
        CHECK(gres.set_pids[0] == 100u && gres.set_pids[1] == 300u && gres.set_pids[2] == 400u);

        // 2c. fOverwrite == 1 skips slot 8 completely (works even when slot 8 == NULL).
        init_guest_ks(&gks, K448_S_OK, 2);
        init_guest_res(&gres);
        gres.lpVtbl = &g_guest_res_no_slot8_vtbl;
        CHECK(p_fill(&gres, &gks, 1) == K448_S_OK);
        CHECK(gres.get_state_calls == 0u);
        CHECK(gres.set_value_calls == 2u);
        CHECK(gres.set_pid_count == 2u && gres.set_pids[0] == 100u && gres.set_pids[1] == 200u);
        CHECK(p_fill(&gres, &gks, 0) == K448_E_NOTIMPL);

        // 2d. Negative count -> 0 iterations; excessive count -> bounded E_INVALIDARG.
        init_guest_ks(&gks, K448_S_OK, -7);
        init_guest_res(&gres);
        CHECK(p_fill(&gres, &gks, 0) == K448_S_OK);
        CHECK(gks.get_key_at_calls == 0u);

        init_guest_ks(&gks, K448_S_OK, 0x7FFFFFFF);
        CHECK(p_fill(&gres, &gks, 0) == K448_E_INVALIDARG);
        CHECK(gks.get_key_at_calls == 0u);
    }

    // 3. Guest negative checks: NULL, PAGE_NOACCESS, PAGE_GUARD, short heap, bad vtables.
    {
        CHECK(p_fill(NULL, real_ks, 0) == K448_E_POINTER);
        CHECK(p_fill(store, NULL, 0) == K448_E_POINTER);
        CHECK(p_fill(NULL, NULL, 1) == K448_E_POINTER);

        void *noaccess = VirtualAlloc(NULL, K448_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
        CHECK(noaccess != NULL);
        CHECK(p_fill(noaccess, real_ks, 0) == K448_E_POINTER);
        CHECK(p_fill(store, noaccess, 0) == K448_E_POINTER);

        DWORD old_prot = 0u;
        CHECK(VirtualProtect(noaccess, K448_PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
        CHECK(p_fill(noaccess, real_ks, 0) == K448_E_POINTER);
        CHECK(p_fill(store, noaccess, 0) == K448_E_POINTER);
        CHECK(VirtualFree(noaccess, 0u, MEM_RELEASE));

        HANDLE heap = GetProcessHeap();
        void *tiny = HeapAlloc(heap, 0u, 4u);
        CHECK(tiny != NULL);
        CHECK(p_fill(tiny, real_ks, 0) == K448_E_POINTER);
        CHECK(p_fill(store, tiny, 0) == K448_E_POINTER);
        CHECK(HeapFree(heap, 0u, tiny));

        void *null_vtbl_obj = NULL;
        CHECK(p_fill(&null_vtbl_obj, real_ks, 0) == K448_E_POINTER);
        CHECK(p_fill(store, &null_vtbl_obj, 0) == K448_E_POINTER);

        uint64_t stack_data = 0x12345678ULL;
        void *bad_vtbl[9] = {
            NULL, NULL, NULL,
            &stack_data, &stack_data, NULL,
            &stack_data, NULL, &stack_data
        };
        void *bad_obj = (void *)bad_vtbl;
        CHECK(p_fill(&bad_obj, real_ks, 1) == K448_E_POINTER);
        CHECK(p_fill(store, &bad_obj, 0) == K448_E_POINTER);

        void *null_slots[9] = { NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL };
        void *null_slot_obj = (void *)null_slots;
        CHECK(p_fill(&null_slot_obj, real_ks, 1) == K448_E_NOTIMPL);
        CHECK(p_fill(store, &null_slot_obj, 0) == K448_E_NOTIMPL);
    }

    // 4. Guest callback revocation (HeapFree + ABA reuse, VirtualProtect, vtable swap)
    //    and bounded reentrancy.
    {
        HANDLE heap = GetProcessHeap();

        // 4a. GetKeyAt frees heap-allocated pqr + immediate live ABA reuse -> E_POINTER.
        GuestResult *pqr_heap = (GuestResult *)HeapAlloc(heap, 0u, sizeof(GuestResult));
        CHECK(pqr_heap != NULL);
        init_guest_res(pqr_heap);
        GuestKeyStore gks_aba;
        init_guest_ks(&gks_aba, K448_S_OK, 2);
        gks_aba.revoke_target_pqr = pqr_heap;
        gks_aba.revoke_via_heap_aba = 1;
        CHECK(p_fill(pqr_heap, &gks_aba, 0) == K448_E_POINTER);
        CHECK(gks_aba.get_key_at_calls == 1u);
        if (gks_aba.aba_reused_block != NULL) {
            GuestResult *reused = (GuestResult *)gks_aba.aba_reused_block;
            CHECK(reused->get_state_calls == 0u && reused->set_value_calls == 0u);
            CHECK(HeapFree(heap, 0u, gks_aba.aba_reused_block));
        }

        // 4b. GetState reprotects VirtualAlloc'd pqr PAGE_NOACCESS -> SetValue caught.
        GuestResult *pqr_vm = (GuestResult *)VirtualAlloc(
            NULL, K448_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(pqr_vm != NULL);
        init_guest_res(pqr_vm);
        pqr_vm->protect_self_in_get_state = 1;
        GuestKeyStore gks_vm;
        init_guest_ks(&gks_vm, K448_S_OK, 1);
        CHECK(p_fill(pqr_vm, &gks_vm, 0) == K448_E_POINTER);
        DWORD old_prot = 0u;
        CHECK(VirtualProtect(pqr_vm, K448_PAGE_STRIDE, PAGE_READWRITE, &old_prot));
        CHECK(pqr_vm->get_state_calls == 1u && pqr_vm->set_value_calls == 0u);
        CHECK(VirtualFree(pqr_vm, 0u, MEM_RELEASE));

        // 4c. SetValue swaps ppks->lpVtbl -> next GetKeyAt caught by MethodWatch.
        GuestKeyStore gks_swap;
        GuestResult gres_swap;
        init_guest_ks(&gks_swap, K448_S_OK, 2);
        init_guest_res(&gres_swap);
        gres_swap.swap_ks_vtbl_in_set_value = &gks_swap;
        gres_swap.alt_ks_vtbl = &g_guest_ks_alt_vtbl;
        CHECK(p_fill(&gres_swap, &gks_swap, 1) == K448_E_POINTER);
        CHECK(gks_swap.get_key_at_calls == 1u && gks_swap.alt_called == 0u && gres_swap.set_value_calls == 1u);

        // 4d. Unbounded reentrancy hits MAX_REENTRANCY_DEPTH cleanly with E_UNEXPECTED.
        GuestKeyStore gks_rec;
        GuestResult gres_rec;
        init_guest_ks(&gks_rec, K448_S_OK, 1);
        init_guest_res(&gres_rec);
        gks_rec.reenter_fn = p_fill;
        gks_rec.reenter_pqr = &gres_rec;
        CHECK(p_fill(&gres_rec, &gks_rec, 1) == K448_E_UNEXPECTED);
        CHECK(gks_rec.reenter_count == K448_MAX_REENTRANCY_DEPTH);
        CHECK(gks_rec.reenter_last_hr == K448_E_UNEXPECTED);

        // Depth counter recovered cleanly; normal call succeeds again.
        CHECK(p_fill(store, empty_ks, 0) == K448_S_OK);
    }

    CHECK(empty_ks->lpVtbl->Release(empty_ks) == 0u);
    CHECK(real_ks->lpVtbl->Release(real_ks) == 0u);
    CHECK(store->lpVtbl->Release(store) == 0u);
    CHECK(FreeLibrary(ps));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_keys448");
    return 0;
}
