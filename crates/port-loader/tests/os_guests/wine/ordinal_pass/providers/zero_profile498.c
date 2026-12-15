// Verified Win64 dynamic guest fixture for windows.storage.dll #127
// CPrivateProfileCache_Save(void) (Win11 26100.863 RVA 0x334830 ->
// CPrivateProfileCache::_SaveSharedMemCache RVA 0x2a1978 ->
// CPrivateProfileCache::EnumINIFilesCB RVA 0x2cffd0).
//
// Exercises:
// - Named & ordinal #127 resolution of windows.storage!CPrivateProfileCache_Save
//   and Global_WindowsStorage_esServerMode.
// - Genuine in-proc COM class registration via CoRegisterClassObject
//   (CLSCTX_INPROC_SERVER | REGCLS_MULTIPLEUSE) for CLSID_MemoryMappedCacheMgr
//   ({1f486a52-3cb1-48fd-8f50-b8dc300d9f9d}) / IID_IMemoryMappedCacheMgr
//   ({ecf31d61-e474-453c-bee7-de68e441c6d0}).
// - Empty-cache early exit and esServerMode != 3 mode gate (0, 1, 2, 4).
// - Real HeapAlloc-backed main heap + subheap sharing a common base with 8B
//   aligned allocations, slot-by-slot COM verification, readback on Commit
//   (cache slot 6), and byte-for-byte wire verification against a disposable
//   ASCII desktop.ini under guest FOLDERID_Profile read via
//   SHGetSetFolderCustomSettings(FCS_READ).
// - Callback failure unwind & refcount balance across CreateInstance, manager
//   slot 3, cache slot 5, heap slot 7, and cache slot 6.
// - Reentry from Commit (FCS_READ + nested CPrivateProfileCache_Save) without
//   deadlock, corruption, or refcount leaks.
// - Invalidation after replacing desktop.ini on disk (+ SHGlobalCounter
//   0x2f bump), re-read via FCS_READ, and updated V2 wire commit + deletion
//   invalidation and cleanup preserving all user files.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define Z_CLSCTX_INPROC_SERVER      1u
#define Z_REGCLS_MULTIPLEUSE        1u
#define Z_COINIT_APARTMENTTHREADED  2u
#define Z_FCS_READ                  1u
#define Z_FCSM_INFOTIP              0x04u
#define Z_ORD_SAVE                  127u
#define Z_ORD_SHGC_INC              131u
#define Z_GC_PRIVATE_PROFILE_CACHE  0x2Fu
#define Z_CACHE_VERSION             1u
#define Z_CACHE_SAVE_FLAGS          0x0Au
#define Z_ENTRY_STRIDE_ALLOC        0x9F8u
#define Z_HDR_BYTES                 0x20u
#define Z_ITEM_BYTES                0x20u
#define Z_SUBHEAP_PER_ENTRY         0x7D0u
#define Z_HEAP_SLOTS                2

#ifndef CLASS_E_NOAGGREGATION
#define CLASS_E_NOAGGREGATION ((HRESULT)0x80040110L)
#endif
#ifndef E_ACCESSDENIED
#define E_ACCESSDENIED ((HRESULT)0x80070005L)
#endif

// Win64 SHFOLDERCUSTOMSETTINGS (pack 8, 104 bytes).
typedef struct {
    DWORD  dwSize;
    DWORD  dwMask;
    void  *pvid;
    LPWSTR pszWebViewTemplate;
    DWORD  cchWebViewTemplate;
    LPWSTR pszWebViewTemplateVersion;
    LPWSTR pszInfoTip;
    DWORD  cchInfoTip;
    GUID  *pclsid;
    DWORD  dwFlags;
    LPWSTR pszIconFile;
    DWORD  cchIconFile;
    int    iIconIndex;
    LPWSTR pszLogo;
    DWORD  cchLogo;
} z_shfcs_t;

typedef char z_check_shfcs_size[(sizeof(z_shfcs_t) == 104) ? 1 : -1];

typedef void    (WINAPI *pfn_cache_save_t)(void);
typedef DWORD * (WINAPI *pfn_server_mode_t)(void);
typedef HRESULT (WINAPI *pfn_sh_get_known_folder_path_t)(const GUID *, DWORD, HANDLE, PWSTR *);
typedef HRESULT (WINAPI *pfn_sh_get_set_fcs_t)(z_shfcs_t *, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *pfn_co_init_ex_t)(void *, DWORD);
typedef void    (WINAPI *pfn_co_uninit_t)(void);
typedef HRESULT (WINAPI *pfn_co_reg_class_t)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_co_revoke_class_t)(DWORD);
typedef void    (WINAPI *pfn_co_task_mem_free_t)(void *);
typedef LONG    (WINAPI *pfn_sh_gc_inc_t)(DWORD);

static const GUID k_iid_unknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_iid_class_factory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID k_clsid_cache_mgr = {
    0x1F486A52u, 0x3CB1u, 0x48FDu, {0x8F, 0x50, 0xB8, 0xDC, 0x30, 0x0D, 0x9F, 0x9D}
};
static const GUID k_iid_cache_mgr = {
    0xECF31D61u, 0xE474u, 0x453Cu, {0xBE, 0xE7, 0xDE, 0x68, 0xE4, 0x41, 0xC6, 0xD0}
};
static const GUID k_guid_private_profile_cache = {
    0xAFBF9F1Au, 0x8EE8u, 0x4C77u, {0xAF, 0x34, 0xC6, 0x47, 0xE3, 0x7C, 0xA0, 0xD9}
};
static const GUID k_folderid_profile = {
    0x5E6C858Fu, 0x0E22u, 0x4760u, {0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73}
};

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint64_t rd_u64(const uint8_t *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static WCHAR ascii_lower_w(WCHAR c) {
    return (c >= L'A' && c <= L'Z') ? (WCHAR)(c + (L'a' - L'A')) : c;
}

static int wcs_ieq(const WCHAR *a, const WCHAR *b) {
    if (!a || !b) return 0;
    while (*a && *b) {
        if (ascii_lower_w(*a) != ascii_lower_w(*b)) return 0;
        a++;
        b++;
    }
    return *a == 0 && *b == 0;
}

// -----------------------------------------------------------------------------
// Static COM objects (IClassFactory, IMemoryMappedCacheMgr, IMemoryMappedCache,
// main IMemoryMappedHeap + paired subheap pool backed by HeapAlloc).
// All custom vtable slots return HRESULT.
// -----------------------------------------------------------------------------

typedef struct z_heap_s z_heap_t;
typedef struct z_subheap_s z_subheap_t;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *CreateInstance)(void *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(void *, BOOL);
} z_cf_vtbl_t;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *OpenCache)(void *, const GUID *, uint32_t, uint32_t, uint64_t, uint32_t *, void **);
    HRESULT (WINAPI *Slot4)(void *);
    HRESULT (WINAPI *Slot5)(void *);
} z_mgr_vtbl_t;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Slot3)(void *);
    HRESULT (WINAPI *Slot4)(void *);
    HRESULT (WINAPI *BeginWrite)(void *, uint32_t, void **);
    HRESULT (WINAPI *Commit)(void *, void *);
} z_cache_vtbl_t;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Alloc)(void *, uint32_t, uint32_t *);
    HRESULT (WINAPI *Slot4)(void *);
    HRESULT (WINAPI *GetBase)(void *, void **);
    HRESULT (WINAPI *Slot6)(void *);
    HRESULT (WINAPI *CreateSubHeap)(void *, uint32_t, void **);
} z_heap_vtbl_t;

struct z_subheap_s {
    const z_heap_vtbl_t *lpVtbl;
    LONG      ref;
    z_heap_t *owner;
    uint8_t  *base;
    uint32_t  start;
    uint32_t  cursor;
    uint32_t  limit;
    uint32_t  alloc_calls;
    uint32_t  base_calls;
};

struct z_heap_s {
    const z_heap_vtbl_t *lpVtbl;
    LONG         ref;
    int          in_use;
    int          slot_idx;
    uint8_t     *base;
    uint32_t     cap;
    uint32_t     req_cb;
    uint32_t     cursor;
    uint32_t     alloc_calls;
    uint32_t     base_calls;
    uint32_t     subheap_calls;
    uint32_t     subheap_req_cb;
    z_subheap_t *sub;
};

typedef struct {
    const z_cf_vtbl_t *lpVtbl;
    LONG ref;
} z_cf_t;

typedef struct {
    const z_mgr_vtbl_t *lpVtbl;
    LONG ref;
} z_mgr_t;

typedef struct {
    const z_cache_vtbl_t *lpVtbl;
    LONG ref;
} z_cache_t;

typedef struct {
    int      valid;
    int      found_target;
    int      wire_ok;
    uint32_t hdr_version;
    uint32_t hdr_count;
    uint32_t hdr_items_off;
    uint32_t hdr_cap;
    uint32_t item_path_off;
    uint64_t item_lastwrite;
    uint32_t item_size;
    uint32_t item_unicode;
    uint32_t item_cb_data;
    uint32_t item_data_off;
    uint32_t heap_req_cb;
    uint32_t heap_alloc_calls;
    uint32_t heap_base_calls;
    uint32_t heap_subheap_calls;
    uint32_t heap_subheap_cb;
    uint32_t sub_alloc_calls;
    uint32_t sub_base_calls;
    uint32_t sub_start;
    uint32_t sub_cursor;
    uint32_t sub_limit;
    int      same_base;
} z_commit_snap_t;

// Global test state & hooks.
static pfn_cache_save_t     g_pSave = NULL;
static pfn_sh_get_set_fcs_t g_pSHGetSetFCS = NULL;
static WCHAR                g_dir_path[MAX_PATH];
static WCHAR                g_ini_path[MAX_PATH];
static uint8_t              g_exp_disk_bytes[512];
static uint32_t             g_exp_disk_size = 0;
static uint64_t             g_exp_disk_ft = 0;
static const WCHAR         *g_exp_tip_w = NULL;

static uint32_t g_create_calls = 0;
static uint32_t g_create_iid_ok = 0;
static uint32_t g_mgr_open_calls = 0;
static uint32_t g_mgr_args_ok = 0;
static uint32_t g_cache_begin_calls = 0;
static uint32_t g_commit_calls = 0;
static uint32_t g_heap_alloc_total = 0;
static uint32_t g_subheap_alloc_total = 0;
static int g_revoke_backing;
static DWORD *g_change_mode;
static pfn_co_revoke_class_t g_revoke;
static pfn_co_reg_class_t g_reregister;
static DWORD g_cookie;
static int g_bad_offset;
static const char *g_replace_ini;
static int g_replaced;
static int write_ini_and_record(const char *, uint64_t);
static uint32_t g_subheap_create_total = 0;

static HRESULT g_fail_create_hr = S_OK;
static HRESULT g_fail_open_hr = S_OK;
static HRESULT g_fail_begin_hr = S_OK;
static HRESULT g_fail_subheap_hr = S_OK;
static HRESULT g_fail_commit_hr = S_OK;

static int g_reenter_armed = 0;
static int g_reenter_fired = 0;
static int g_reenter_read_ok = 0;
static int g_outer_post_reenter_ok = 0;
static int g_inner_commit_ok = 0;

static z_commit_snap_t g_snap[Z_HEAP_SLOTS];

static z_cf_t      g_cf;
static z_mgr_t     g_mgr;
static z_cache_t   g_cache;
static z_heap_t    g_heaps[Z_HEAP_SLOTS];
static z_subheap_t g_subheaps[Z_HEAP_SLOTS];

static void reset_stats(void) {
    g_create_calls = 0;
    g_create_iid_ok = 0;
    g_mgr_open_calls = 0;
    g_mgr_args_ok = 0;
    g_cache_begin_calls = 0;
    g_commit_calls = 0;
    g_heap_alloc_total = 0;
    g_subheap_alloc_total = 0;
    g_revoke_backing = 0;
    g_change_mode = NULL;
    g_revoke = NULL;
    g_reregister = NULL;
    g_bad_offset = 0;
    g_replace_ini = NULL;
    g_replaced = 0;
    g_subheap_create_total = 0;
    g_fail_create_hr = S_OK;
    g_fail_open_hr = S_OK;
    g_fail_begin_hr = S_OK;
    g_fail_subheap_hr = S_OK;
    g_fail_commit_hr = S_OK;
    g_reenter_armed = 0;
    g_reenter_fired = 0;
    g_reenter_read_ok = 0;
    g_outer_post_reenter_ok = 0;
    g_inner_commit_ok = 0;
    memset(g_snap, 0, sizeof(g_snap));
}

static void maybe_free_heap_slot(z_heap_t *h) {
    if (!h || !h->in_use) return;
    if (h->ref == 0 && h->sub->ref == 0) {
        if (h->base) {
            HeapFree(GetProcessHeap(), 0, h->base);
            h->base = NULL;
        }
        h->sub->base = NULL;
        h->in_use = 0;
    }
}

static int verify_wire_buffer(const z_heap_t *h, z_commit_snap_t *out) {
    memset(out, 0, sizeof(*out));
    if (!h || !h->base || h->cursor < Z_HDR_BYTES) return 0;

    const uint8_t *base = h->base;
    uint32_t ver = rd_u32(base + 0u);
    uint32_t cnt = rd_u32(base + 4u);
    uint32_t items_off = rd_u32(base + 8u);
    uint32_t cap = rd_u32(base + 12u);

    out->hdr_version = ver;
    out->hdr_count = cnt;
    out->hdr_items_off = items_off;
    out->hdr_cap = cap;
    out->heap_req_cb = h->req_cb;
    out->heap_alloc_calls = h->alloc_calls;
    out->heap_base_calls = h->base_calls;
    out->heap_subheap_calls = h->subheap_calls;
    out->heap_subheap_cb = h->subheap_req_cb;
    out->sub_alloc_calls = h->sub->alloc_calls;
    out->sub_base_calls = h->sub->base_calls;
    out->sub_start = h->sub->start;
    out->sub_cursor = h->sub->cursor;
    out->sub_limit = h->sub->limit;
    out->same_base = (h->sub->base == h->base) ? 1 : 0;

    if (ver != Z_CACHE_VERSION) return 0;
    if (cnt == 0u || cnt > cap) return 0;
    if (h->req_cb < Z_HDR_BYTES + Z_ENTRY_STRIDE_ALLOC) return 0;
    if (((h->req_cb - Z_HDR_BYTES) % Z_ENTRY_STRIDE_ALLOC) != 0u) return 0;
    if (cap != (h->req_cb - Z_HDR_BYTES) / Z_ENTRY_STRIDE_ALLOC) return 0;
    if (h->subheap_req_cb != cap * Z_SUBHEAP_PER_ENTRY) return 0;
    if (items_off == 0xFFFFFFFFu || (items_off & 7u) != 0u || items_off < Z_HDR_BYTES) return 0;
    if ((uint64_t)items_off + (uint64_t)cap * Z_ITEM_BYTES > (uint64_t)h->cursor) return 0;

    for (uint32_t i = 0; i < cnt; i++) {
        const uint8_t *it = base + items_off + i * Z_ITEM_BYTES;
        uint32_t path_off = rd_u32(it + 0u);
        uint64_t lw = rd_u64(it + 4u);
        uint32_t sz = rd_u32(it + 12u);
        uint32_t uni = rd_u32(it + 16u);
        uint32_t cb_data = rd_u32(it + 20u);
        uint32_t data_off = rd_u32(it + 24u);

        if (path_off == 0xFFFFFFFFu || (path_off & 7u) != 0u) return 0;
        if (path_off >= h->cursor) return 0;
        // Ensure path lies in main heap (outside subheap range).
        if (path_off >= h->sub->start && path_off < h->sub->limit) return 0;

        // Bound-checked UTF-16Z scan.
        uint32_t max_wchars = (h->cursor - path_off) / 2u;
        const WCHAR *wpath = (const WCHAR *)(const void *)(base + path_off);
        uint32_t wlen = 0;
        while (wlen < max_wchars && wpath[wlen] != 0) wlen++;
        if (wlen == max_wchars) return 0;

        if (data_off == 0xFFFFFFFFu || (data_off & 7u) != 0u) return 0;
        if (cb_data != sz + 2u) return 0;
        if (data_off < h->sub->start || (uint64_t)data_off + cb_data > h->sub->cursor) return 0;

        if (wcs_ieq(wpath, g_ini_path)) {
            out->found_target = 1;
            out->item_path_off = path_off;
            out->item_lastwrite = lw;
            out->item_size = sz;
            out->item_unicode = uni;
            out->item_cb_data = cb_data;
            out->item_data_off = data_off;

            int bytes_match = (sz == g_exp_disk_size) &&
                              (lw == g_exp_disk_ft) &&
                              (uni == 0u) &&
                              (cb_data == g_exp_disk_size + 2u) &&
                              (memcmp(base + data_off, g_exp_disk_bytes, g_exp_disk_size) == 0) &&
                              (base[data_off + g_exp_disk_size] == 0x00u) &&
                              (base[data_off + g_exp_disk_size + 1u] == 0x00u);
            out->wire_ok = bytes_match ? 1 : 0;
        }
    }
    out->valid = 1;
    return 1;
}

static HRESULT WINAPI stub_notimpl(void *self) {
    (void)self;
    return E_NOTIMPL;
}

// --- IClassFactory ---
static HRESULT WINAPI cf_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown) || guid_eq(riid, &k_iid_class_factory)) {
        InterlockedIncrement(&((z_cf_t *)self)->ref);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI cf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((z_cf_t *)self)->ref);
}

static ULONG WINAPI cf_release(void *self) {
    return (ULONG)InterlockedDecrement(&((z_cf_t *)self)->ref);
}

static HRESULT WINAPI cf_create_instance(void *self, void *outer, const GUID *riid, void **ppv) {
    (void)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (outer) return CLASS_E_NOAGGREGATION;
    g_create_calls++;
    if (guid_eq(riid, &k_iid_cache_mgr)) g_create_iid_ok++;
    if (g_fail_create_hr != S_OK) return g_fail_create_hr;
    if (guid_eq(riid, &k_iid_cache_mgr) || guid_eq(riid, &k_iid_unknown)) {
        InterlockedIncrement(&g_mgr.ref);
        *ppv = &g_mgr;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static HRESULT WINAPI cf_lock_server(void *self, BOOL lock) {
    (void)self;
    (void)lock;
    return S_OK;
}

static const z_cf_vtbl_t k_cf_vtbl = {
    cf_qi, cf_addref, cf_release, cf_create_instance, cf_lock_server
};

// --- IMemoryMappedCacheMgr ---
static HRESULT WINAPI mgr_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown) || guid_eq(riid, &k_iid_cache_mgr)) {
        InterlockedIncrement(&((z_mgr_t *)self)->ref);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mgr_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((z_mgr_t *)self)->ref);
}

static ULONG WINAPI mgr_release(void *self) {
    return (ULONG)InterlockedDecrement(&((z_mgr_t *)self)->ref);
}

static HRESULT WINAPI mgr_open_cache(
    void *self,
    const GUID *cache_guid,
    uint32_t version,
    uint32_t flags,
    uint64_t reserved,
    uint32_t *out_status,
    void **out_cache)
{
    (void)self;
    if (!out_cache) return E_POINTER;
    *out_cache = NULL;
    // _LoadSharedMemCache on Windows opens with flags 0x15; reject non-save opens cleanly.
    if (flags != Z_CACHE_SAVE_FLAGS) {
        return E_FAIL;
    }
    g_mgr_open_calls++;
    if (guid_eq(cache_guid, &k_guid_private_profile_cache) &&
        version == Z_CACHE_VERSION &&
        flags == Z_CACHE_SAVE_FLAGS &&
        reserved == 0u &&
        out_status != NULL) {
        g_mgr_args_ok++;
    }
    if (g_fail_open_hr != S_OK) return g_fail_open_hr;
    if (out_status) *out_status = 0u;
    InterlockedIncrement(&g_cache.ref);
    *out_cache = &g_cache;
    return S_OK;
}

static const z_mgr_vtbl_t k_mgr_vtbl = {
    mgr_qi, mgr_addref, mgr_release, mgr_open_cache, stub_notimpl, stub_notimpl
};

// --- IMemoryMappedHeap (main heap & subheap) ---
static HRESULT WINAPI heap_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown)) {
        InterlockedIncrement(&((z_heap_t *)self)->ref);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI heap_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((z_heap_t *)self)->ref);
}

static ULONG WINAPI heap_release(void *self) {
    z_heap_t *h = (z_heap_t *)self;
    LONG r = InterlockedDecrement(&h->ref);
    if (r == 0) maybe_free_heap_slot(h);
    return (ULONG)r;
}

static HRESULT WINAPI heap_alloc(void *self, uint32_t cb, uint32_t *out_off) {
    z_heap_t *h = (z_heap_t *)self;
    if (!out_off) return E_POINTER;
    *out_off = 0xFFFFFFFFu;
    if (!h->base || cb > 0x10000000u) return E_OUTOFMEMORY;
    uint32_t step = (cb == 0u) ? 8u : ((cb + 7u) & ~7u);
    if (h->cursor > h->cap || step > h->cap - h->cursor) return E_OUTOFMEMORY;
    *out_off = h->cursor;
    h->cursor += step;
    h->alloc_calls++;
    g_heap_alloc_total++;
    return S_OK;
}

static HRESULT WINAPI heap_get_base(void *self, void **out_base) {
    z_heap_t *h = (z_heap_t *)self;
    if (!out_base) return E_POINTER;
    *out_base = h->base;
    h->base_calls++;
    return h->base ? S_OK : E_FAIL;
}

static HRESULT WINAPI heap_create_subheap(void *self, uint32_t cb, void **out_subheap) {
    z_heap_t *h = (z_heap_t *)self;
    if (!out_subheap) return E_POINTER;
    *out_subheap = NULL;
    h->subheap_calls++;
    h->subheap_req_cb = cb;
    g_subheap_create_total++;
    if (g_fail_subheap_hr != S_OK) return g_fail_subheap_hr;
    if (!h->base || cb > 0x10000000u) return E_OUTOFMEMORY;
    uint32_t step = (cb == 0u) ? 8u : ((cb + 7u) & ~7u);
    if (h->cursor > h->cap || step > h->cap - h->cursor) return E_OUTOFMEMORY;

    z_subheap_t *sub = h->sub;
    sub->base = h->base;
    sub->start = h->cursor;
    sub->cursor = h->cursor;
    sub->limit = h->cursor + step;
    sub->alloc_calls = 0;
    sub->base_calls = 0;
    h->cursor += step;

    InterlockedIncrement(&sub->ref);
    *out_subheap = sub;
    return S_OK;
}

static HRESULT WINAPI subheap_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown)) {
        InterlockedIncrement(&((z_subheap_t *)self)->ref);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI subheap_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((z_subheap_t *)self)->ref);
}

static ULONG WINAPI subheap_release(void *self) {
    z_subheap_t *s = (z_subheap_t *)self;
    LONG r = InterlockedDecrement(&s->ref);
    if (r == 0) maybe_free_heap_slot(s->owner);
    return (ULONG)r;
}

static HRESULT WINAPI subheap_alloc(void *self, uint32_t cb, uint32_t *out_off) {
    z_subheap_t *s = (z_subheap_t *)self;
    if (!out_off) return E_POINTER;
    *out_off = 0xFFFFFFFFu;
    if (!s->base || cb > 0x10000000u) return E_OUTOFMEMORY;
    uint32_t step = (cb == 0u) ? 8u : ((cb + 7u) & ~7u);
    if (s->cursor > s->limit || step > s->limit - s->cursor) return E_OUTOFMEMORY;
    *out_off = s->cursor;
    s->cursor += step;
    s->alloc_calls++;
    g_subheap_alloc_total++;
    if (g_bad_offset) *out_off = g_bad_offset == 1 ? 0 : 0xffffffffu;
    if (g_change_mode) *g_change_mode = 1;
    if (g_revoke && g_revoke(g_cookie) == S_OK) {
        g_revoke = NULL;
        g_cookie = 0;
        if (g_reregister && g_reregister(&k_clsid_cache_mgr, &g_cf, Z_CLSCTX_INPROC_SERVER,
                                       Z_REGCLS_MULTIPLEUSE, &g_cookie) != S_OK) return E_FAIL;
    }
    if (g_replace_ini) g_replaced = write_ini_and_record(g_replace_ini, g_exp_disk_ft + 20000000ULL);
    if (g_revoke_backing) {
        if (!HeapFree(GetProcessHeap(), 0, s->base)) return E_FAIL;
        s->owner->base = s->base = NULL;
        g_revoke_backing = 2;
    }
    return S_OK;
}

static HRESULT WINAPI subheap_get_base(void *self, void **out_base) {
    z_subheap_t *s = (z_subheap_t *)self;
    if (!out_base) return E_POINTER;
    *out_base = s->base;
    s->base_calls++;
    return s->base ? S_OK : E_FAIL;
}

static HRESULT WINAPI subheap_create_subheap(void *self, uint32_t cb, void **out_subheap) {
    (void)self;
    (void)cb;
    if (out_subheap) *out_subheap = NULL;
    return E_NOTIMPL;
}

static const z_heap_vtbl_t k_heap_vtbl = {
    heap_qi, heap_addref, heap_release, heap_alloc, stub_notimpl,
    heap_get_base, stub_notimpl, heap_create_subheap
};

static const z_heap_vtbl_t k_subheap_vtbl = {
    subheap_qi, subheap_addref, subheap_release, subheap_alloc, stub_notimpl,
    subheap_get_base, stub_notimpl, subheap_create_subheap
};

// --- IMemoryMappedCache ---
static HRESULT WINAPI cache_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_unknown)) {
        InterlockedIncrement(&((z_cache_t *)self)->ref);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI cache_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((z_cache_t *)self)->ref);
}

static ULONG WINAPI cache_release(void *self) {
    return (ULONG)InterlockedDecrement(&((z_cache_t *)self)->ref);
}

static HRESULT WINAPI cache_begin_write(void *self, uint32_t cb, void **out_heap) {
    (void)self;
    if (!out_heap) return E_POINTER;
    *out_heap = NULL;
    g_cache_begin_calls++;
    if (g_fail_begin_hr != S_OK) return g_fail_begin_hr;

    z_heap_t *h = NULL;
    for (int i = 0; i < Z_HEAP_SLOTS; i++) {
        if (!g_heaps[i].in_use) {
            h = &g_heaps[i];
            break;
        }
    }
    if (!h) return E_OUTOFMEMORY;

    uint32_t alloc_cap = cb;
    uint8_t *buf = (uint8_t *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, alloc_cap);
    if (!buf) return E_OUTOFMEMORY;

    h->in_use = 1;
    h->base = buf;
    h->cap = alloc_cap;
    h->req_cb = cb;
    h->cursor = 0;
    h->alloc_calls = 0;
    h->base_calls = 0;
    h->subheap_calls = 0;
    h->subheap_req_cb = 0;
    h->sub->base = NULL;
    h->sub->start = 0;
    h->sub->cursor = 0;
    h->sub->limit = 0;
    h->sub->alloc_calls = 0;
    h->sub->base_calls = 0;

    InterlockedIncrement(&h->ref);
    *out_heap = h;
    return S_OK;
}

static HRESULT WINAPI cache_commit(void *self, void *heap_ptr) {
    (void)self;
    g_commit_calls++;
    z_heap_t *h = NULL;
    for (int i = 0; i < Z_HEAP_SLOTS; i++) {
        if (heap_ptr == (void *)&g_heaps[i] && g_heaps[i].in_use) {
            h = &g_heaps[i];
            break;
        }
    }
    if (!h) return E_INVALIDARG;

    z_commit_snap_t *snap = &g_snap[h->slot_idx];
    verify_wire_buffer(h, snap);

    if (h->slot_idx == 1 && snap->valid && snap->found_target && snap->wire_ok) {
        g_inner_commit_ok = 1;
    }

    if (g_reenter_armed && h->slot_idx == 0) {
        g_reenter_armed = 0;
        g_reenter_fired = 1;

        // Reenter FCS_READ while inside Commit to prove cache lock is not held.
        WCHAR tip[128];
        memset(tip, 0, sizeof(tip));
        z_shfcs_t fcs;
        memset(&fcs, 0, sizeof(fcs));
        fcs.dwSize = (DWORD)sizeof(fcs);
        fcs.dwMask = Z_FCSM_INFOTIP;
        fcs.pszInfoTip = tip;
        fcs.cchInfoTip = 128u;
        if (g_pSHGetSetFCS(&fcs, g_dir_path, Z_FCS_READ) == S_OK &&
            (fcs.dwMask & Z_FCSM_INFOTIP) != 0u &&
            g_exp_tip_w != NULL &&
            wcscmp(tip, g_exp_tip_w) == 0) {
            g_reenter_read_ok = 1;
        }

        // Reenter CPrivateProfileCache_Save itself.
        g_pSave();

        // Confirm outer slot 0 buffer survived reentrant save intact.
        z_commit_snap_t after;
        if (verify_wire_buffer(h, &after) && after.valid && after.found_target && after.wire_ok) {
            g_outer_post_reenter_ok = 1;
        }
    }

    return g_fail_commit_hr;
}

static const z_cache_vtbl_t k_cache_vtbl = {
    cache_qi, cache_addref, cache_release, stub_notimpl, stub_notimpl,
    cache_begin_write, cache_commit
};

// -----------------------------------------------------------------------------
// File & verification helpers
// -----------------------------------------------------------------------------

static int write_ini_and_record(const char *ascii_text, uint64_t forced_ft) {
    size_t len = strlen(ascii_text);
    if (len == 0 || len >= sizeof(g_exp_disk_bytes)) return 0;

    SetFileAttributesW(g_ini_path, FILE_ATTRIBUTE_NORMAL);
    (void)DeleteFileW(g_ini_path);

    HANDLE hf = CreateFileW(
        g_ini_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return 0;

    DWORD written = 0;
    BOOL ok = WriteFile(hf, ascii_text, (DWORD)len, &written, NULL);
    if (ok && written == (DWORD)len && forced_ft != 0u) {
        FILETIME ft;
        ft.dwLowDateTime = (DWORD)(forced_ft & 0xFFFFFFFFu);
        ft.dwHighDateTime = (DWORD)(forced_ft >> 32);
        ok = SetFileTime(hf, NULL, NULL, &ft);
    }
    CloseHandle(hf);
    if (!ok || written != (DWORD)len) return 0;

    WIN32_FILE_ATTRIBUTE_DATA fad;
    memset(&fad, 0, sizeof(fad));
    if (!GetFileAttributesExW(g_ini_path, GetFileExInfoStandard, &fad)) return 0;
    if (fad.nFileSizeHigh != 0u || fad.nFileSizeLow != (DWORD)len) return 0;

    HANDLE hr = CreateFileW(
        g_ini_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hr == INVALID_HANDLE_VALUE) return 0;
    DWORD got = 0;
    ok = ReadFile(hr, g_exp_disk_bytes, (DWORD)len, &got, NULL);
    CloseHandle(hr);
    if (!ok || got != (DWORD)len) return 0;
    if (memcmp(g_exp_disk_bytes, ascii_text, len) != 0) return 0;
    // The shared reader expects the parsed buffer. Both fixtures consist of
    // one section and one InfoTip pair. The LF in each CRLF remains intact.
    static const char prefix[] = "[.ShellClassInfo]\r\nInfoTip=";
    static const char parsed[] = "[.ShellClassInfo\0\0\nInfoTip\0";
    if (len < sizeof(prefix) + 1 || memcmp(ascii_text, prefix, sizeof(prefix) - 1)
        || memcmp(ascii_text + len - 2, "\r\n", 2)) return 0;
    memcpy(g_exp_disk_bytes, parsed, sizeof(parsed) - 1);
    g_exp_disk_bytes[len - 2] = 0;

    g_exp_disk_size = (uint32_t)len;
    g_exp_disk_ft = ((uint64_t)fad.ftLastWriteTime.dwHighDateTime << 32) |
                    (uint64_t)fad.ftLastWriteTime.dwLowDateTime;
    return 1;
}

static int all_com_refs_zero(void) {
    if (g_mgr.ref != 0 || g_cache.ref != 0) return 0;
    for (int i = 0; i < Z_HEAP_SLOTS; i++) {
        if (g_heaps[i].ref != 0 || g_subheaps[i].ref != 0 || g_heaps[i].in_use != 0) return 0;
    }
    return 1;
}

int main(void) {
    // Initialize static COM objects.
    g_cf.lpVtbl = &k_cf_vtbl;
    g_cf.ref = 1;
    g_mgr.lpVtbl = &k_mgr_vtbl;
    g_mgr.ref = 0;
    g_cache.lpVtbl = &k_cache_vtbl;
    g_cache.ref = 0;
    for (int i = 0; i < Z_HEAP_SLOTS; i++) {
        g_heaps[i].lpVtbl = &k_heap_vtbl;
        g_heaps[i].slot_idx = i;
        g_heaps[i].sub = &g_subheaps[i];
        g_subheaps[i].lpVtbl = &k_subheap_vtbl;
        g_subheaps[i].owner = &g_heaps[i];
    }

    HMODULE h_ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE h_sh = LoadLibraryW(L"shell32.dll");
    HMODULE h_ole = LoadLibraryW(L"ole32.dll");
    HMODULE h_shcore = LoadLibraryW(L"shcore.dll");
    CHECK(h_ws && h_sh && h_ole && h_shcore);

    pfn_cache_save_t pSaveByName =
        (pfn_cache_save_t)(void *)GetProcAddress(h_ws, "CPrivateProfileCache_Save");
    pfn_cache_save_t pSaveByOrd =
        (pfn_cache_save_t)(void *)GetProcAddress(h_ws, MAKEINTRESOURCEA(Z_ORD_SAVE));
    CHECK(pSaveByName != NULL && pSaveByOrd != NULL && (void *)pSaveByName == (void *)pSaveByOrd);
    g_pSave = pSaveByName;

    pfn_server_mode_t pServerMode =
        (pfn_server_mode_t)(void *)GetProcAddress(h_ws, "Global_WindowsStorage_esServerMode");
    pfn_sh_get_known_folder_path_t pGetKnownFolderPath =
        (pfn_sh_get_known_folder_path_t)(void *)GetProcAddress(h_sh, "SHGetKnownFolderPath");
    pfn_sh_get_set_fcs_t pSHGetSetFCS =
        (pfn_sh_get_set_fcs_t)(void *)GetProcAddress(h_sh, "SHGetSetFolderCustomSettings");
    pfn_co_init_ex_t pCoInitEx =
        (pfn_co_init_ex_t)(void *)GetProcAddress(h_ole, "CoInitializeEx");
    pfn_co_uninit_t pCoUninit =
        (pfn_co_uninit_t)(void *)GetProcAddress(h_ole, "CoUninitialize");
    pfn_co_reg_class_t pCoRegClass =
        (pfn_co_reg_class_t)(void *)GetProcAddress(h_ole, "CoRegisterClassObject");
    pfn_co_revoke_class_t pCoRevokeClass =
        (pfn_co_revoke_class_t)(void *)GetProcAddress(h_ole, "CoRevokeClassObject");
    pfn_co_task_mem_free_t pCoTaskMemFree =
        (pfn_co_task_mem_free_t)(void *)GetProcAddress(h_ole, "CoTaskMemFree");
    pfn_sh_gc_inc_t pSHGCInc =
        (pfn_sh_gc_inc_t)(void *)GetProcAddress(h_shcore, MAKEINTRESOURCEA(Z_ORD_SHGC_INC));
    CHECK(pServerMode && pGetKnownFolderPath && pSHGetSetFCS &&
          pCoInitEx && pCoUninit && pCoRegClass && pCoRevokeClass &&
          pCoTaskMemFree && pSHGCInc);
    g_pSHGetSetFCS = pSHGetSetFCS;

    DWORD *mode_cell = pServerMode();
    CHECK(mode_cell != NULL);
    DWORD orig_mode = *mode_cell;

    HRESULT hr_com = pCoInitEx(NULL, Z_COINIT_APARTMENTTHREADED);
    CHECK(SUCCEEDED(hr_com));

    DWORD reg_cookie = 0;
    CHECK(pCoRegClass(
        &k_clsid_cache_mgr, &g_cf, Z_CLSCTX_INPROC_SERVER, Z_REGCLS_MULTIPLEUSE, &reg_cookie) == S_OK);
    CHECK(reg_cookie != 0u);

    // 1. Empty disk cache: mode == 3 must return early before CoCreateInstance.
    reset_stats();
    *mode_cell = 3u;
    g_pSave();
    CHECK(g_create_calls == 0u && g_mgr_open_calls == 0u && g_commit_calls == 0u);
    CHECK(all_com_refs_zero());

    // 2. Dynamically create disposable directory under guest FOLDERID_Profile.
    PWSTR profile_dir = NULL;
    CHECK(pGetKnownFolderPath(&k_folderid_profile, 0u, NULL, &profile_dir) == S_OK);
    CHECK(profile_dir != NULL && profile_dir[0] != 0);

    size_t plen = wcslen(profile_dir);
    while (plen > 0 && (profile_dir[plen - 1] == L'\\' || profile_dir[plen - 1] == L'/')) {
        plen--;
    }
    CHECK(plen > 0 && plen < MAX_PATH - 48);

    WCHAR profile_clean[MAX_PATH];
    memcpy(profile_clean, profile_dir, plen * sizeof(WCHAR));
    profile_clean[plen] = 0;
    pCoTaskMemFree(profile_dir);

    int dn = swprintf(
        g_dir_path, MAX_PATH, L"%ls\\zp498_%lu_%lu",
        profile_clean, (unsigned long)GetCurrentProcessId(), (unsigned long)GetTickCount());
    CHECK(dn > 0 && dn < MAX_PATH - 16);
    int in = swprintf(g_ini_path, MAX_PATH, L"%ls\\desktop.ini", g_dir_path);
    CHECK(in > 0 && in < MAX_PATH);
    CHECK(CreateDirectoryW(g_dir_path, NULL));

    // Write small manually-crafted ASCII desktop.ini (V1) and read via FCS_READ.
    static const char k_ini_v1[] = "[.ShellClassInfo]\r\nInfoTip=ProfileCache498Alpha\r\n";
    g_exp_tip_w = L"ProfileCache498Alpha";
    CHECK(write_ini_and_record(k_ini_v1, 0u));
    uint64_t ft1 = g_exp_disk_ft;
    uint32_t sz1 = g_exp_disk_size;

    WCHAR tip_buf[128];
    memset(tip_buf, 0, sizeof(tip_buf));
    z_shfcs_t fcs;
    memset(&fcs, 0, sizeof(fcs));
    fcs.dwSize = (DWORD)sizeof(fcs);
    fcs.dwMask = Z_FCSM_INFOTIP;
    fcs.pszInfoTip = tip_buf;
    fcs.cchInfoTip = 128u;
    CHECK(pSHGetSetFCS(&fcs, g_dir_path, Z_FCS_READ) == S_OK);
    CHECK((fcs.dwMask & Z_FCSM_INFOTIP) != 0u);
    CHECK(wcscmp(tip_buf, L"ProfileCache498Alpha") == 0);

    // 3. Mode gate: esServerMode != 3 (0, 1, 2, 4) must skip COM entirely.
    static const DWORD k_skip_modes[] = {0u, 1u, 2u, 4u};
    for (size_t i = 0; i < sizeof(k_skip_modes) / sizeof(k_skip_modes[0]); i++) {
        reset_stats();
        *mode_cell = k_skip_modes[i];
        g_pSave();
        CHECK(g_create_calls == 0u && g_mgr_open_calls == 0u &&
              g_cache_begin_calls == 0u && g_commit_calls == 0u);
        CHECK(all_com_refs_zero());
    }

    // 4. Positive save (esServerMode == 3): full COM sequence + wire vs disk.
    reset_stats();
    *mode_cell = 3u;
    g_pSave();
    CHECK(g_create_calls == 1u && g_create_iid_ok == 1u);
    CHECK(g_mgr_open_calls == 1u && g_mgr_args_ok == 1u);
    CHECK(g_cache_begin_calls == 1u && g_commit_calls == 1u);
    CHECK(g_snap[0].valid == 1 && g_snap[0].found_target == 1 && g_snap[0].wire_ok == 1);
    CHECK(g_snap[0].hdr_version == Z_CACHE_VERSION);
    CHECK(g_snap[0].hdr_count >= 1u && g_snap[0].hdr_count <= g_snap[0].hdr_cap);
    CHECK(g_snap[0].same_base == 1);
    CHECK(g_snap[0].heap_alloc_calls >= 3u && g_snap[0].sub_alloc_calls >= 1u);
    CHECK(g_snap[0].heap_base_calls >= 1u && g_snap[0].heap_subheap_calls == 1u);
    CHECK(g_snap[0].item_size == sz1 && g_snap[0].item_lastwrite == ft1);
    CHECK(g_snap[0].item_unicode == 0u && g_snap[0].item_cb_data == sz1 + 2u);
    CHECK(all_com_refs_zero());

    // 5. Callback failure unwind paths: every COM boundary releases cleanly.
    reset_stats();
    g_fail_create_hr = E_FAIL;
    g_pSave();
    CHECK(g_create_calls == 1u && g_mgr_open_calls == 0u && g_commit_calls == 0u);
    CHECK(all_com_refs_zero());

    reset_stats();
    g_fail_open_hr = E_ACCESSDENIED;
    g_pSave();
    CHECK(g_mgr_open_calls == 1u && g_cache_begin_calls == 0u && g_commit_calls == 0u);
    CHECK(all_com_refs_zero());

    reset_stats();
    g_fail_begin_hr = E_OUTOFMEMORY;
    g_pSave();
    CHECK(g_cache_begin_calls == 1u && g_heap_alloc_total == 0u && g_commit_calls == 0u);
    CHECK(all_com_refs_zero());

    reset_stats();
    g_fail_subheap_hr = E_OUTOFMEMORY;
    g_pSave();
    CHECK(g_subheap_create_total == 1u && g_subheap_alloc_total == 0u && g_commit_calls == 0u);
    CHECK(all_com_refs_zero());

    reset_stats();
    g_revoke_backing = 1;
    g_pSave();
    CHECK(g_revoke_backing == 2 && g_commit_calls == 0u && all_com_refs_zero());

    for (int i = 1; i <= 2; i++) {
        reset_stats();
        g_bad_offset = i;
        g_pSave();
        CHECK(g_subheap_alloc_total == 1 && g_commit_calls == 0 && all_com_refs_zero());
    }

    // Revoke the authorization inside the final allocation callback.
    reset_stats();
    g_change_mode = mode_cell;
    g_pSave();
    CHECK(*mode_cell == 1 && g_commit_calls == 0 && all_com_refs_zero());
    *mode_cell = 3;
    reset_stats();
    g_cookie = reg_cookie;
    g_revoke = pCoRevokeClass;
    g_pSave();
    CHECK(!g_cookie && !g_commit_calls && all_com_refs_zero() && g_cf.ref == 1);
    CHECK(pCoRegClass(&k_clsid_cache_mgr, &g_cf, Z_CLSCTX_INPROC_SERVER,
                      Z_REGCLS_MULTIPLEUSE, &reg_cookie) == S_OK);

    // Reusing the same factory pointer cannot revive an older registration.
    reset_stats();
    g_cookie = reg_cookie;
    g_revoke = pCoRevokeClass;
    g_reregister = pCoRegClass;
    g_pSave();
    CHECK(g_cookie && g_cookie != reg_cookie && !g_commit_calls && all_com_refs_zero());
    reg_cookie = g_cookie;

    reset_stats();
    g_fail_commit_hr = E_FAIL;
    g_pSave();
    CHECK(g_commit_calls == 1u && g_snap[0].found_target == 1 && g_snap[0].wire_ok == 1);
    CHECK(all_com_refs_zero());

    // 6. Reentry inside Commit (FCS_READ + nested CPrivateProfileCache_Save).
    reset_stats();
    g_reenter_armed = 1;
    g_pSave();
    CHECK(g_reenter_fired == 1);
    CHECK(g_reenter_read_ok == 1);
    CHECK(g_outer_post_reenter_ok == 1);
    CHECK(g_snap[0].found_target == 1 && g_snap[0].wire_ok == 1);
    CHECK(g_commit_calls == 1u && g_inner_commit_ok == 0);
    CHECK(all_com_refs_zero());

    // 7. Invalidation after file replacement: replace desktop.ini with V2
    //    (distinct size + advanced FILETIME) and bump global cache counter 0x2f.
    static const char k_ini_v2[] = "[.ShellClassInfo]\r\nInfoTip=ProfileCache498BetaUpdated\r\n";
    g_exp_tip_w = L"ProfileCache498BetaUpdated";
    // Replace the source during the last guest allocation. Even before
    // counter invalidation, the writer must abandon the stale snapshot.
    reset_stats();
    g_replace_ini = k_ini_v2;
    g_pSave();
    CHECK(g_replaced && !g_commit_calls && all_com_refs_zero());
    CHECK(g_exp_disk_size != sz1 && g_exp_disk_ft != ft1);
    (void)pSHGCInc(Z_GC_PRIVATE_PROFILE_CACHE);

    // Save before re-reading must not commit stale V1 for our replaced file.
    reset_stats();
    g_pSave();
    CHECK(g_snap[0].found_target == 0);
    CHECK(all_com_refs_zero());

    // Re-read replaced V2 via FCS_READ, then save and verify V2 wire vs disk.
    memset(tip_buf, 0, sizeof(tip_buf));
    memset(&fcs, 0, sizeof(fcs));
    fcs.dwSize = (DWORD)sizeof(fcs);
    fcs.dwMask = Z_FCSM_INFOTIP;
    fcs.pszInfoTip = tip_buf;
    fcs.cchInfoTip = 128u;
    CHECK(pSHGetSetFCS(&fcs, g_dir_path, Z_FCS_READ) == S_OK);
    CHECK((fcs.dwMask & Z_FCSM_INFOTIP) != 0u);
    CHECK(wcscmp(tip_buf, L"ProfileCache498BetaUpdated") == 0);

    reset_stats();
    g_pSave();
    CHECK(g_commit_calls == 1u);
    CHECK(g_snap[0].valid == 1 && g_snap[0].found_target == 1 && g_snap[0].wire_ok == 1);
    CHECK(g_snap[0].item_size == g_exp_disk_size && g_snap[0].item_lastwrite == g_exp_disk_ft);
    CHECK(g_snap[0].item_unicode == 0u && g_snap[0].item_cb_data == g_exp_disk_size + 2u);
    CHECK(all_com_refs_zero());

    // Delete disposable desktop.ini + invalidate -> must not serialize deleted file.
    SetFileAttributesW(g_ini_path, FILE_ATTRIBUTE_NORMAL);
    CHECK(DeleteFileW(g_ini_path));
    (void)pSHGCInc(Z_GC_PRIVATE_PROFILE_CACHE);

    reset_stats();
    g_pSave();
    CHECK(g_snap[0].found_target == 0);
    CHECK(all_com_refs_zero());

    // Cleanup: restore mode, revoke class object, remove disposable dir only.
    *mode_cell = orig_mode;
    CHECK(pCoRevokeClass(reg_cookie) == S_OK);
    CHECK(RemoveDirectoryW(g_dir_path));
    pCoUninit();

    puts("PASS zero_profile498");
    return 0;
}
